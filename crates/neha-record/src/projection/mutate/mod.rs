//! Derives coalesced projection rows from touched after-images and events.

use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::record::{
    ActionFinished, ActionStarted, BoardDeleted, Compacted, Event, GroupCreated, RunFinished,
    StandingWorkFired,
};
use neha::seq::Seq;
use serde::Serialize;
use thiserror::Error;

use crate::state::{
    BoardView, Change, ChatView, ColdDelta, ColdSnapshot, GroupView, RunView, State, StateDelta,
};

use super::*;

mod cold;
mod hot;

/// A projection invariant or row-serialization failure. Rejection happens
/// before any append SQL is written.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ProjectionMaterializeError {
    #[error("duplicate projection primary key {key:?}")]
    Duplicate { key: ProjectionRowKey },
    #[error("projection JSON could not be built: {0}")]
    Json(String),
    #[error("projection integer {value} does not fit BIGINT")]
    Integer { value: u64 },
    #[error("event {kind:?} at sequence {seq} could not be projected: {message}")]
    Event {
        kind: neha::record::EventKind,
        seq: Seq,
        message: String,
    },
}

pub struct ProjectionPlanner;

/// The State surface used by the projection planner.
///
/// `state(&self)` supports the transitional entity-to-table cutover before
/// `ProjectionBase` is retired in schema 53; the remaining point-read accessors
/// keep projection planning O(delta) and testable against large base histories.
pub trait ProjectionBase {
    fn state(&self) -> &State;
    fn run(&self, id: &Id) -> Option<&RunView>;
    fn screenshot_generation(&self, id: &Id) -> Option<&u64>;
    fn is_threaded_container(&self, group: &Id) -> bool;
    fn chat(&self, id: &Id) -> Option<&ChatView>;
    fn group(&self, id: &Id) -> Option<&GroupView>;
    fn board(&self, id: &Id) -> Option<&BoardView>;
    fn chat_run_failed(&self, id: &Id) -> bool;
}

impl ProjectionBase for State {
    fn state(&self) -> &State {
        self
    }

    fn run(&self, id: &Id) -> Option<&RunView> {
        self.runs.get(id)
    }

    fn screenshot_generation(&self, id: &Id) -> Option<&u64> {
        self.screenshot_generations.get(id)
    }

    fn is_threaded_container(&self, group: &Id) -> bool {
        crate::state::StateAccess::is_threaded_container(self, *group)
    }

    fn chat(&self, id: &Id) -> Option<&ChatView> {
        self.chats.get(id)
    }

    fn group(&self, id: &Id) -> Option<&GroupView> {
        self.groups.get(id)
    }

    fn board(&self, id: &Id) -> Option<&BoardView> {
        self.boards.get(id)
    }

    fn chat_run_failed(&self, id: &Id) -> bool {
        self.chat_runs.get(id).is_some_and(|runs| runs.failed)
    }
}

impl ProjectionPlanner {
    pub fn mutations(
        base: &dyn ProjectionBase,
        delta: &StateDelta,
        cold_base: &ColdSnapshot,
        cold_delta: &ColdDelta,
        events: &[Event],
        scopes: &[RunScope],
    ) -> Result<Vec<ProjectionMutation>, ProjectionMaterializeError> {
        let mut output = MutationSet::default();
        let mut event_rows = EventRows::from_events(events)?;
        cold::collect(
            cold::ColdInputs {
                base,
                delta,
                cold_base,
                cold_delta,
                events,
                scopes,
            },
            &mut event_rows,
            &mut output,
        )?;
        hot::collect(base, delta, cold_delta, scopes, &mut output)?;
        Ok(output.finish())
    }
}

#[derive(Default)]
struct MutationSet {
    rows: BTreeMap<ProjectionRowKey, ProjectionMutation>,
    followups: BTreeMap<ProjectionRowKey, ProjectionMutation>,
    /// Mutations whose custom statements must run in batch order after every
    /// generic row write (folder reservation writes and Computer deletions).
    ordered: Vec<ProjectionMutation>,
}

impl MutationSet {
    fn upsert<T: ProjectionRow>(
        &mut self,
        row: &T,
        append_only: bool,
    ) -> Result<(), ProjectionMaterializeError> {
        let key = row.key();
        if append_only && self.rows.contains_key(&key) {
            return Err(ProjectionMaterializeError::Duplicate { key });
        }
        self.rows.insert(key, row.mutation());
        Ok(())
    }

    fn insert(&mut self, mutation: ProjectionMutation) {
        self.followups.insert(mutation.key(), mutation);
    }

    fn delete(&mut self, mutation: ProjectionMutation) {
        let key = mutation.key();
        self.rows.insert(key.clone(), mutation);
        self.followups.remove(&key);
    }

    fn remove(&mut self, key: &ProjectionRowKey) {
        self.rows.remove(key);
    }

    fn push_ordered(&mut self, mutation: ProjectionMutation) {
        self.ordered.push(mutation);
    }

    fn delete_page(&mut self, page: Id) {
        self.remove(&ProjectionRowKey::text(ProjectionTable::Pages, page));
        // The `PageDelete` statement removes the Page's public link row too, so
        // a link write queued earlier in this batch must not resurrect it.
        self.remove(&ProjectionRowKey::text(
            ProjectionTable::PagePublicLinks,
            page,
        ));
        self.discard_page_versions(page);
        self.delete(ProjectionMutation::PageDelete(page));
    }

    fn delete_page_versions(&mut self, page: Id) {
        self.discard_page_versions(page);
        self.delete(ProjectionMutation::PageVersionsDelete(page));
    }

    fn discard_page_versions(&mut self, page: Id) {
        self.rows.retain(|key, _| {
            !(key.table == ProjectionTable::PageVersions
                && key.parts.first() == Some(&ProjectionKey::Text(page.to_string())))
        });
    }

    fn delete_run(&mut self, run: Id, chat: Id, actions: Vec<Id>, refresh_status: bool) {
        self.remove(&ProjectionRowKey::text(ProjectionTable::Runs, run));
        for action in &actions {
            self.remove(&ProjectionRowKey::text(ProjectionTable::Actions, *action));
        }
        self.delete(ProjectionMutation::RunDelete {
            run_id: run,
            chat_id: chat,
            actions,
            refresh_status,
        });
    }

    fn finish(self) -> Vec<ProjectionMutation> {
        let MutationSet {
            rows,
            followups,
            ordered,
        } = self;
        let deleted = rows
            .iter()
            .filter_map(|(key, mutation)| mutation.is_delete().then_some(key.clone()))
            .collect::<BTreeSet<_>>();
        rows.into_values()
            .chain(
                followups
                    .into_iter()
                    .filter_map(|(key, mutation)| (!deleted.contains(&key)).then_some(mutation)),
            )
            .chain(ordered)
            .collect()
    }
}

#[derive(Default)]
struct EventRows {
    action_seqs: BTreeMap<Id, Seq>,
    fired: BTreeMap<(Id, i64), neha::record::Event>,
    finished_runs: BTreeSet<Id>,
    created_groups: BTreeSet<Id>,
    deleted_boards: BTreeSet<Id>,
    compactions: Vec<(neha::record::Event, Compacted)>,
}

impl EventRows {
    fn from_events(events: &[neha::record::Event]) -> Result<Self, ProjectionMaterializeError> {
        let mut rows = Self::default();
        for event in events {
            match event.kind {
                neha::record::EventKind::ActionStarted => {
                    let data: ActionStarted = decode(event)?;
                    rows.action_seqs.insert(data.action, event.seq);
                }
                neha::record::EventKind::ActionFinished => {
                    let data: ActionFinished = decode(event)?;
                    rows.action_seqs.entry(data.action).or_insert(event.seq);
                }
                neha::record::EventKind::StandingWorkFired => {
                    let data: StandingWorkFired = decode(event)?;
                    rows.fired.insert(
                        (data.work, data.scheduled_at.as_microseconds()),
                        event.clone(),
                    );
                }
                neha::record::EventKind::RunFinished => {
                    let data: RunFinished = decode(event)?;
                    rows.finished_runs.insert(data.run);
                }
                neha::record::EventKind::GroupCreated => {
                    let data: GroupCreated = decode(event)?;
                    rows.created_groups.insert(data.group);
                }
                neha::record::EventKind::BoardDeleted => {
                    let data: BoardDeleted = decode(event)?;
                    rows.deleted_boards.insert(data.board);
                }
                neha::record::EventKind::ChatCompacted => {
                    rows.compactions.push((event.clone(), decode(event)?));
                }
                _ => {}
            }
        }
        Ok(rows)
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    event: &neha::record::Event,
) -> Result<T, ProjectionMaterializeError> {
    serde_json::from_value(event.data.clone()).map_err(|error| ProjectionMaterializeError::Event {
        kind: event.kind,
        seq: event.seq,
        message: error.to_string(),
    })
}

fn text(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    encode_json(value)
}

fn scalar_text(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    let encoded = encode_json(value)?;
    serde_json::from_str(&encoded)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

fn optional_text(
    value: &Option<impl Serialize>,
) -> Result<Option<String>, ProjectionMaterializeError> {
    value.as_ref().map(text).transpose()
}

fn id(value: Option<Id>) -> Option<String> {
    value.map(|id| id.to_string())
}

fn bigint(value: u64) -> Result<i64, ProjectionMaterializeError> {
    i64::try_from(value).map_err(|_| ProjectionMaterializeError::Integer { value })
}

fn changed_value<K: Eq + std::hash::Hash, V: Clone>(
    base: Option<&V>,
    changes: &[(K, Change<V>)],
    key: &K,
) -> Option<V> {
    match changes
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => Some(touch.value.clone()),
        Some(Change::Delete { .. } | Change::Evict(_)) => None,
        None => base.cloned(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Touch;
    use neha::record::NotificationScope;

    #[test]
    fn a_false_notification_mute_projects_a_delete_instead_of_a_tombstone_row() {
        let owner = Id::new();
        let unmuted_bot = NotificationScope::Bot { bot: Id::new() };
        let unmuted_group = NotificationScope::Group { group: Id::new() };
        let seq = |value| Seq::from_i64(value).unwrap();
        let base = State::default();
        let mut delta = StateDelta::default();
        delta.notification_mutes.changes.extend([
            (
                (owner, NotificationScope::Space),
                Change::Upsert(Touch {
                    value: true,
                    seq: seq(1),
                }),
            ),
            (
                (owner, unmuted_bot),
                Change::Upsert(Touch {
                    value: false,
                    seq: seq(2),
                }),
            ),
            ((owner, unmuted_group), Change::Delete { seq: seq(3) }),
        ]);

        let mutations = ProjectionPlanner::mutations(
            &base,
            &delta,
            &ColdSnapshot::default(),
            &ColdDelta::default(),
            &[],
            &[],
        )
        .unwrap();

        assert!(
            mutations.iter().all(|mutation| !matches!(
                mutation,
                ProjectionMutation::NotificationMuteUpsert(row) if row.muted == 0
            )),
            "no notification mute row may store a false tombstone"
        );
        assert_eq!(
            mutations
                .iter()
                .filter(|mutation| matches!(
                    mutation,
                    ProjectionMutation::NotificationMuteUpsert(_)
                ))
                .count(),
            1
        );
        assert_eq!(
            mutations
                .iter()
                .filter(|mutation| matches!(
                    mutation,
                    ProjectionMutation::NotificationMuteDelete { .. }
                ))
                .count(),
            2
        );
    }
}
