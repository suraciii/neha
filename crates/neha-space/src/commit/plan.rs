//! Pre-commit validation for one contiguous event batch.
//!
//! Building a plan runs the sole reducer against an overlay over the committed
//! State. The plan owns the events, the touched StateDelta, the small wakeup
//! cache, entity mutations, and projection rows. Applying it after COMMIT
//! applies only the precomputed touched delta and swaps the cache. It never
//! clones or materializes the full State.
//!
//! `ProjectedStore` maps capacity errors to an explicit pre-commit refusal,
//! serializes post-COMMIT apply and watermark advancement under its write lock,
//! and uses the append's assigned timestamp as the `next_wakeup_at` clock.

#![allow(dead_code)]

use std::sync::Arc;

use neha::record::{Event, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::entities::{EntityMaterializer, EntityMutation};
use crate::projection::{ProjectionMutation, ProjectionPlanner};
use crate::state::{OverlayState, ReadSet, State, StateDelta, WakeupState, apply_event};
#[cfg(test)]
use crate::store::Projection;
use crate::store::preload::PreloadBatch;

/// A validated event batch, its touched StateDelta, and post-commit wakeup cache.
#[derive(Debug, PartialEq)]
pub(crate) struct CommitPlan {
    expected_seq: Seq,
    events: Arc<[Event]>,
    state_delta: StateDelta,
    entity_mutations: Vec<EntityMutation>,
    projection_mutations: Vec<ProjectionMutation>,
    wakeup: WakeupState,
    next_wakeup_at: Option<Timestamp>,
}

impl CommitPlan {
    /// Validates a contiguous batch without changing the base State or cache.
    ///
    /// `expected_seq` is the base State's last applied sequence. The first
    /// event must carry its successor, and every later event must be contiguous.
    /// Events are reduced in order over one overlay, so later events observe
    /// earlier writes. A rejection discards the overlay and cloned wakeup cache.
    /// Duplicate positional IDs stay in `state_delta`; the entity and projection
    /// materializers reject any duplicate their primary keys cannot represent.
    pub(crate) fn build(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(base, expected_seq, events, wakeup, now, false, None)
    }

    /// Validates a replay batch after unknown presentation records were
    /// skipped. Authority sequences only need to be strictly increasing. The
    /// caller must separately prove physical record continuity so every gap is
    /// a skipped presentation row, not a missing authority event.
    pub(crate) fn build_replay(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(base, expected_seq, events, wakeup, now, true, None)
    }

    /// Validates a contiguous batch over a State that may not carry every
    /// historical File, using the Files one projection snapshot preloaded.
    ///
    /// The snapshot's watermark must equal `expected_seq`. A mismatch is
    /// [`CommitPlanError::StalePreload`] before the reducer reads or changes
    /// anything, so the caller can preload again at the new cursor. `None`
    /// keeps the production behavior: every historical key is readable because
    /// the complete State is resident.
    pub(crate) fn build_with_preload(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        preload: Option<PreloadBatch>,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(base, expected_seq, events, wakeup, now, false, preload)
    }

    fn build_inner(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        replay: bool,
        preload: Option<PreloadBatch>,
    ) -> Result<Self, CommitPlanError> {
        if events.is_empty() {
            return Err(CommitPlanError::EmptyBatch);
        }
        if replay {
            let mut previous = expected_seq;
            for event in &events {
                if event.seq <= previous {
                    return Err(CommitPlanError::NonContiguous {
                        expected: previous.next().unwrap_or(previous),
                        actual: event.seq,
                    });
                }
                previous = event.seq;
            }
        } else {
            let mut expected = expected_seq.next();
            let mut previous = expected_seq;
            for event in &events {
                let required = match expected {
                    Some(expected) => expected,
                    None => {
                        return Err(CommitPlanError::SequenceOverflow { after: previous });
                    }
                };
                if event.seq != required {
                    return Err(CommitPlanError::NonContiguous {
                        expected: required,
                        actual: event.seq,
                    });
                }
                previous = event.seq;
                expected = event.seq.next();
            }
        }

        let (read_set, preloaded_files) = match preload {
            Some(batch) => {
                // A stale snapshot is refused on every base. Comparing only the
                // observed watermark would let a request built at seq 5 be
                // accepted once the base reached 6: the snapshot has no rows
                // for the record position the batch now reads.
                if batch.stale || batch.watermark != expected_seq {
                    return Err(CommitPlanError::StalePreload {
                        expected: expected_seq,
                        preloaded: batch.watermark,
                    });
                }
                (batch.read_set, Some(batch.files))
            }
            None => (ReadSet::all(), None),
        };
        let mut overlay = OverlayState::new(base, read_set);
        if let Some(files) = preloaded_files.as_ref() {
            overlay.use_preloaded_files(files);
        }
        let mut next_wakeup = wakeup.clone();
        for event in &events {
            apply_event(&mut overlay, event).map_err(|message| CommitPlanError::Event {
                kind: event.kind,
                seq: event.seq,
                message,
            })?;
            next_wakeup
                .apply_event(event)
                .map_err(|message| CommitPlanError::Wakeup {
                    kind: event.kind,
                    seq: event.seq,
                    message,
                })?;
        }
        let next_wakeup_at = next_wakeup.next_wakeup_at(now);
        let state_delta = overlay.into_delta();
        // Both read models state the same cascade deletion, so derive it once
        // from the committed Chat map and the batch's events.
        let run_scopes = crate::projection::run_scopes(&base.chats, &events).map_err(|error| {
            CommitPlanError::Projection {
                message: error.to_string(),
            }
        })?;
        let mut entity_mutations = EntityMaterializer::mutations(&state_delta, base, &run_scopes)
            .map_err(|error| CommitPlanError::Entity {
            message: error.to_string(),
        })?;
        if expected_seq == Seq::ZERO
            && !entity_mutations
                .iter()
                .any(|mutation| mutation.kind == crate::entities::EntityKindName::SpaceSettings)
        {
            entity_mutations.push(EntityMaterializer::initial_settings(base).map_err(|error| {
                CommitPlanError::Entity {
                    message: error.to_string(),
                }
            })?);
        }
        let projection_mutations =
            ProjectionPlanner::mutations(base, &state_delta, &events, &run_scopes).map_err(
                |error| CommitPlanError::Projection {
                    message: error.to_string(),
                },
            )?;
        Ok(Self {
            expected_seq,
            events: events.into(),
            state_delta,
            entity_mutations,
            projection_mutations,
            wakeup: next_wakeup,
            next_wakeup_at,
        })
    }

    /// Returns the base State's last applied sequence.
    pub(crate) const fn expected_seq(&self) -> Seq {
        self.expected_seq
    }

    /// Returns the validated events in commit order.
    pub(crate) fn events(&self) -> &[Event] {
        &self.events
    }

    /// Returns the owned touched-state delta computed during validation.
    pub(crate) const fn state_delta(&self) -> &StateDelta {
        &self.state_delta
    }

    /// Returns the coalesced entity cache writes for this batch.
    pub(crate) fn entity_mutations(&self) -> &[EntityMutation] {
        &self.entity_mutations
    }

    /// Returns the coalesced fourteen-table projection writes for this batch.
    pub(crate) fn projection_mutations(&self) -> &[ProjectionMutation] {
        &self.projection_mutations
    }

    /// Returns the wakeup deadline computed for `now` during the build.
    pub(crate) const fn next_wakeup_at(&self) -> Option<Timestamp> {
        self.next_wakeup_at
    }

    /// Applies a validated plan after COMMIT and replaces the wakeup cache.
    ///
    /// Only the precomputed touched delta is applied. The base sequence check
    /// is the remaining guard against applying a plan to a different State.
    pub(crate) fn apply(
        self,
        current_seq: Seq,
        state: &mut State,
        wakeup: &mut WakeupState,
    ) -> Result<(), CommitPlanError> {
        if current_seq != self.expected_seq {
            return Err(CommitPlanError::BaseSeqMismatch {
                expected: self.expected_seq,
                actual: current_seq,
            });
        }
        self.state_delta.apply_to(state);
        *wakeup = self.wakeup;
        Ok(())
    }
}

/// A pre-commit validation or post-commit apply failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CommitPlanError {
    /// A commit plan must contain at least one event.
    #[error("a commit plan needs at least one event")]
    EmptyBatch,
    /// Event sequences must be contiguous from the expected first sequence.
    #[error("expected event sequence {expected}, found {actual}")]
    NonContiguous {
        /// The sequence this position required.
        expected: Seq,
        /// The sequence the event carried.
        actual: Seq,
    },
    /// The sequence space ended before the batch did.
    #[error("event sequence overflow after {after}")]
    SequenceOverflow {
        /// The last representable sequence before the overflow.
        after: Seq,
    },
    /// The State advanced after the plan was built.
    #[error("expected base sequence {expected}, found {actual}")]
    BaseSeqMismatch {
        /// The base watermark validated by the plan.
        expected: Seq,
        /// The State's current watermark.
        actual: Seq,
    },
    /// The preloaded projection snapshot is not at the plan's base sequence.
    #[error("the preload is at sequence {preloaded}, but the plan expects {expected}")]
    StalePreload {
        /// The base sequence the plan validated.
        expected: Seq,
        /// The cursor the preloaded projection snapshot carried.
        preloaded: Seq,
    },
    /// The reducer rejected an event while validating the batch.
    #[error("event {kind:?} at sequence {seq} failed projection: {message}")]
    Event {
        /// The rejected event kind.
        kind: EventKind,
        /// The rejected event sequence.
        seq: Seq,
        /// The reducer's error.
        message: String,
    },
    /// The small wakeup projection could not follow a validated event.
    #[error("event {kind:?} at sequence {seq} failed wakeup projection: {message}")]
    Wakeup {
        /// The event whose wakeup projection failed.
        kind: EventKind,
        /// The event sequence.
        seq: Seq,
        /// The cache invariant error.
        message: String,
    },
    /// Entity materialization rejected an unrepresentable cache row.
    #[error("entity materialization failed: {message}")]
    Entity { message: String },
    /// Projection materialization rejected an unrepresentable read-model row.
    #[error("projection materialization failed: {message}")]
    Projection { message: String },
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, KIND_VERSION};

    use super::*;
    use std::collections::HashSet;

    use crate::state::{ChatStatus, ChatView, FileView};
    use crate::store::preload::PreloadRequest;

    fn event(kind: EventKind, author: Author, seq: i64, data: serde_json::Value) -> Event {
        Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author,
            acting: None,
            command: None,
            data,
        }
    }

    fn joined(user: Id, seq: i64) -> Event {
        event(
            EventKind::UserJoined,
            Author::User(user),
            seq,
            serde_json::json!({"display_name": "Ada", "is_admin": false}),
        )
    }

    #[test]
    fn empty_and_non_contiguous_batches_leave_the_inputs_unchanged() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        assert_eq!(
            CommitPlan::build(
                &base,
                Seq::from_i64(4).unwrap(),
                Vec::new(),
                &wakeup,
                Timestamp::UNIX_EPOCH
            ),
            Err(CommitPlanError::EmptyBatch)
        );
        let user = Id::new();
        let events = vec![joined(user, 5), joined(user, 7)];
        assert_eq!(
            CommitPlan::build(
                &base,
                Seq::from_i64(4).unwrap(),
                events,
                &wakeup,
                Timestamp::UNIX_EPOCH,
            ),
            Err(CommitPlanError::NonContiguous {
                expected: Seq::from_i64(6).unwrap(),
                actual: Seq::from_i64(7).unwrap(),
            })
        );
        assert_eq!(
            CommitPlan::build(
                &base,
                Seq::from_i64(4).unwrap(),
                vec![joined(user, 6)],
                &wakeup,
                Timestamp::UNIX_EPOCH,
            ),
            Err(CommitPlanError::NonContiguous {
                expected: Seq::from_i64(5).unwrap(),
                actual: Seq::from_i64(6).unwrap(),
            })
        );
        assert_eq!(base, State::default());
        assert_eq!(wakeup, WakeupState::from_state(&base).unwrap());
    }

    #[test]
    fn a_rejected_prefix_discards_the_overlay_and_wakeup_clone() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        let error = CommitPlan::build(
            &base,
            Seq::ZERO,
            vec![joined(user, 1), joined(user, 2)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap_err();
        assert_eq!(
            error,
            CommitPlanError::Event {
                kind: EventKind::UserJoined,
                seq: Seq::from_i64(2).unwrap(),
                message: "a User joined the record twice".to_owned(),
            }
        );
        assert_eq!(base, State::default());
        assert_eq!(wakeup, WakeupState::from_state(&base).unwrap());
    }

    #[test]
    fn apply_matches_direct_reduction_and_swaps_the_small_cache() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        let invitation = event(
            EventKind::InvitationChanged,
            Author::User(user),
            2,
            serde_json::json!({}),
        );
        let events = vec![joined(user, 1), invitation];
        let mut direct = base.clone();
        for event in &events {
            direct.apply(event).unwrap();
        }
        let plan =
            CommitPlan::build(&base, Seq::ZERO, events, &wakeup, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(plan.expected_seq(), Seq::ZERO);
        assert_eq!(plan.events().len(), 2);

        let mut applied = base;
        let mut applied_wakeup = wakeup;
        plan.apply(Seq::ZERO, &mut applied, &mut applied_wakeup)
            .unwrap();
        assert_eq!(applied, direct);
        assert_eq!(applied_wakeup, WakeupState::from_state(&direct).unwrap());
    }

    #[test]
    fn apply_rejects_an_advanced_or_lagging_base_without_mutating_it() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        for (current, expected) in [
            (Seq::from_i64(1).unwrap(), Seq::ZERO),
            (Seq::ZERO, Seq::from_i64(1).unwrap()),
        ] {
            let plan = CommitPlan::build(
                &base,
                expected,
                vec![joined(user, expected.next().unwrap().as_i64())],
                &wakeup,
                Timestamp::UNIX_EPOCH,
            )
            .unwrap();
            let mut state = base.clone();
            let mut cache = wakeup.clone();
            assert_eq!(
                plan.apply(current, &mut state, &mut cache),
                Err(CommitPlanError::BaseSeqMismatch {
                    expected,
                    actual: current,
                })
            );
            assert_eq!(state, base);
            assert_eq!(cache, wakeup);
        }
    }

    #[test]
    fn build_source_has_no_full_state_clone_or_materialize() {
        // This source guard catches only explicit full-State clone/materialize
        // calls in `build`; it cannot see inside helpers. The test-only
        // `OverlayState::materialize` gate is the compile-time backstop.
        let source = include_str!("plan.rs");
        let start = source.find("pub(crate) fn build(").expect("build function");
        let rest = &source[start..];
        let end = rest
            .find("\n    /// Returns the base State's last applied sequence")
            .expect("end of build function");
        let build = &rest[..end];
        assert!(!build.contains("State::clone"), "{build}");
        assert!(!build.contains("base.clone"), "{build}");
        assert!(!build.contains("materialize"), "{build}");
    }

    #[test]
    fn build_rejects_duplicate_entity_ids_before_sql() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let author = Id::new();
        let server = Id::new();
        let events: Vec<_> = ["first", "second"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                event(
                    EventKind::McpServerAdded,
                    Author::User(author),
                    index as i64 + 1,
                    serde_json::json!({
                        "server": server,
                        "name": name,
                        "url": "https://example.com/mcp",
                        "scope": "space",
                        "by": author,
                    }),
                )
            })
            .collect();
        let mut direct = base.clone();
        for event in &events {
            direct.apply(event).unwrap();
        }
        let error = CommitPlan::build(
            &base,
            Seq::ZERO,
            events.clone(),
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap_err();
        assert!(matches!(error, CommitPlanError::Entity { .. }));
        assert_eq!(direct.mcps.len(), 2);
        assert_eq!(base, State::default());
    }

    #[test]
    fn a_stale_snapshot_cannot_be_reused_after_the_base_catches_up() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        // The reader observed cursor 6 while the request expected 5.
        let batch = PreloadBatch::stale(at(6), ReadSet::default());
        // The base has since reached the observed cursor. The snapshot still
        // describes a different record position and must stay refused.
        let error = CommitPlan::build_with_preload(
            &base,
            at(6),
            vec![joined(user, 7)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert_eq!(
            error,
            CommitPlanError::StalePreload {
                expected: at(6),
                preloaded: at(6),
            }
        );
    }

    #[test]
    fn replay_build_allows_presentation_gaps_but_requires_increasing_sequences() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        let other = Id::new();
        let plan = CommitPlan::build_replay(
            &base,
            Seq::ZERO,
            vec![joined(user, 3), joined(other, 5), joined(Id::new(), 8)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let mut applied = base.clone();
        let mut applied_wakeup = wakeup.clone();
        plan.apply(Seq::ZERO, &mut applied, &mut applied_wakeup)
            .unwrap();
        assert!(applied.users.contains_key(&user));
        assert!(applied.users.contains_key(&other));

        for events in [
            vec![joined(user, 3), joined(other, 3)],
            vec![joined(user, 3), joined(other, 2)],
        ] {
            assert!(matches!(
                CommitPlan::build_replay(&base, Seq::ZERO, events, &wakeup, Timestamp::UNIX_EPOCH,),
                Err(CommitPlanError::NonContiguous { .. })
            ));
        }
    }

    fn at(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn joined_with_role(user: Id, at: i64, admin: bool) -> Event {
        event(
            EventKind::UserJoined,
            Author::User(user),
            at,
            serde_json::json!({"display_name": "Ada", "is_admin": admin}),
        )
    }

    fn computer_created(owner: Id, id: Id, at: i64) -> Event {
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            at,
            serde_json::json!({
                "computer": id,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        )
    }

    fn bot_created(owner: Id, id: Id, computer: Id, home: Id, at: i64) -> Event {
        event(
            EventKind::BotCreated,
            Author::User(owner),
            at,
            serde_json::json!({
                "bot": id,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": home,
            }),
        )
    }

    fn chat_created(author: Id, id: Id, owner: Id, bot: Id, at: i64) -> Event {
        event(
            EventKind::ChatCreated,
            Author::User(author),
            at,
            serde_json::json!({"chat": id, "owner": owner, "bot": bot}),
        )
    }

    fn file_added(author: Id, id: Id, chat: Id, at: i64) -> Event {
        event(
            EventKind::FileAdded,
            Author::User(author),
            at,
            serde_json::json!({
                "file": id,
                "chat": chat,
                "name": "report.csv",
                "media_type": "text/csv",
                "size": 1,
                "sha256": "a".repeat(64),
            }),
        )
    }

    fn message(author: Id, chat: Id, file: Option<Id>, reply_to: Option<Id>, at: i64) -> Event {
        event(
            EventKind::MessageAdded,
            Author::User(author),
            at,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "hello",
                "file": file,
                "reply_to": reply_to,
            }),
        )
    }

    fn file_view(chat: Id, id: Id) -> FileView {
        FileView {
            id,
            chat,
            name: "report.csv".to_owned(),
            media_type: "text/csv".to_owned(),
            size: 1,
            sha256: "a".repeat(64),
            author: Author::User(Id::new()),
            acting: None,
            at: Timestamp::UNIX_EPOCH,
            seq: at(1),
        }
    }

    fn apply_all(base: &mut State, events: &[Event]) {
        for event in events {
            base.apply(event).unwrap();
        }
    }

    #[test]
    fn a_stale_preload_batch_is_refused_before_the_reducer_runs() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base).unwrap();
        let user = Id::new();
        let batch = PreloadBatch::new(
            at(6),
            ReadSet::default(),
            std::iter::empty::<FileView>(),
            HashSet::new(),
        );
        let error = CommitPlan::build_with_preload(
            &base,
            at(5),
            vec![joined(user, 6)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert_eq!(
            error,
            CommitPlanError::StalePreload {
                expected: at(5),
                preloaded: at(6),
            }
        );
        assert_eq!(base, State::default());
    }

    #[test]
    fn production_build_reads_every_historical_entity() {
        let owner = Id::new();
        let group = Id::new();
        let root = Id::new();
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                event(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    2,
                    serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                ),
                event(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    3,
                    serde_json::json!({"message": root, "chat": group, "text": "root"}),
                ),
            ],
        );
        let reply = message(owner, group, None, Some(root), 4);
        let wakeup = WakeupState::from_state(&base).unwrap();

        CommitPlan::build(
            &base,
            at(3),
            vec![reply.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            reply.data.clone(),
        );
        let request = PreloadRequest::for_batch(&base, at(3), &[draft]);
        let batch = PreloadBatch::new(
            at(3),
            request.read_set,
            std::iter::empty::<FileView>(),
            HashSet::new(),
        );
        let error = CommitPlan::build_with_preload(
            &base,
            at(3),
            vec![reply],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. }
                    if message.contains("reducer read set omitted Messages")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_missing_file_is_absent_not_unloaded() {
        let owner = Id::new();
        let (computer, bot) = (Id::new(), Id::new());
        let (chat, file) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, chat, 3),
                chat_created(owner, chat, owner, bot, 4),
            ],
        );
        let carried = message(owner, chat, Some(file), None, 5);
        let wakeup = WakeupState::from_state(&base).unwrap();
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            carried.data.clone(),
        );
        let request = PreloadRequest::for_batch(&base, at(4), &[draft]);
        assert!(request.read_set.allows_file(file, chat));

        // The projection has no row for the requested File: the read is
        // allowed, so the point read reports it absent rather than unloaded.
        let missing = PreloadBatch::new(
            at(4),
            request.read_set,
            std::iter::empty::<FileView>(),
            HashSet::new(),
        );
        let error = CommitPlan::build_with_preload(
            &base,
            at(4),
            vec![carried.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(missing),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. }
                    if message == "a Message's File must belong to its Chat"
            ),
            "{error:?}"
        );

        // Without the read-set entry the reducer reports the File as unloaded
        // instead of claiming it does not exist.
        let unloaded = PreloadBatch::new(
            at(4),
            ReadSet::default(),
            std::iter::empty::<FileView>(),
            HashSet::new(),
        );
        let error = CommitPlan::build_with_preload(
            &base,
            at(4),
            vec![carried],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(unloaded),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. }
                    if message.contains("reducer read set omitted Files")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_file_id_in_another_chat_does_not_satisfy_a_point_read() {
        let (chat_a, chat_b, file) = (Id::new(), Id::new(), Id::new());
        let mut base = State::default();
        for chat in [chat_a, chat_b] {
            base.chats.insert(
                chat,
                ChatView {
                    id: chat,
                    owner: Id::new(),
                    bot: Id::new(),
                    status: ChatStatus::Idle,
                    active_run: None,
                    plan: None,
                    waiting: None,
                    background: None,
                },
            );
        }
        let wakeup = WakeupState::from_state(&base).unwrap();
        let carried = message(Id::new(), chat_b, Some(file), None, 3);
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(Id::new()),
            carried.data.clone(),
        );
        let request = PreloadRequest::for_batch(&base, at(2), &[draft]);
        let batch = PreloadBatch::new(
            at(2),
            request.read_set,
            [file_view(chat_a, file)],
            HashSet::new(),
        );
        let error = CommitPlan::build_with_preload(
            &base,
            at(2),
            vec![carried],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch.clone()),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. }
                    if message == "a Message's File must belong to its Chat"
            ),
            "{error:?}"
        );

        // The same row satisfies the point read in its own Chat.
        CommitPlan::build_with_preload(
            &base,
            at(2),
            vec![message(Id::new(), chat_a, Some(file), None, 3)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();
    }

    #[test]
    fn a_partial_file_scope_never_commits_a_partial_cascade() {
        let owner = Id::new();
        let member = Id::new();
        let (computer, bot) = (Id::new(), Id::new());
        let (chat, file) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                joined_with_role(member, 2, false),
                computer_created(owner, computer, 3),
                bot_created(owner, bot, computer, chat, 4),
            ],
        );
        base.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
        apply_all(
            &mut base,
            &[
                chat_created(member, chat, member, bot, 5),
                file_added(member, file, chat, 6),
            ],
        );
        let wakeup = WakeupState::from_state(&base).unwrap();
        let removed = event(
            EventKind::UserRemoved,
            Author::User(member),
            7,
            serde_json::json!({"user": member, "owner": owner}),
        );
        let stored = base.files.get_keyed(&(file, chat)).unwrap().clone();
        let rows = [stored.clone()];

        let partial = PreloadBatch::new(at(6), ReadSet::default(), rows.clone(), HashSet::new());
        let error = CommitPlan::build_with_preload(
            &base,
            at(6),
            vec![removed.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(partial),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. }
                    if message.contains("incomplete")
            ),
            "{error:?}"
        );
        assert_eq!(base.files.get_keyed(&(file, chat)), Some(&stored));

        let complete = PreloadBatch::new(at(6), ReadSet::default(), rows, HashSet::from([chat]));
        let plan = CommitPlan::build_with_preload(
            &base,
            at(6),
            vec![removed],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(complete),
        )
        .unwrap();
        let mut applied = base.clone();
        let mut applied_wakeup = wakeup;
        plan.apply(at(6), &mut applied, &mut applied_wakeup)
            .unwrap();
        assert!(applied.files.get_keyed(&(file, chat)).is_none());
        assert!(!applied.chats.contains_key(&chat));
    }
}
