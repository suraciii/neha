//! Pre-commit validation for one contiguous event batch.
//!
//! Building a plan runs the sole reducer against an overlay over the committed
//! State. The plan owns the events, the touched StateDelta, the small wakeup
//! cache, and canonical SQL mutations. Applying it after COMMIT applies only
//! the precomputed touched delta and swaps the cache. It never clones or
//! materializes the full State.
//!
//! `ProjectedStore` maps capacity errors to an explicit pre-commit refusal,
//! serializes post-COMMIT apply and watermark advancement under its write lock,
//! and uses the append's assigned timestamp as the `next_wakeup_at` clock.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Event, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::projection::{ProjectionBase, ProjectionMutation, ProjectionPlanner};
use crate::state::cold_read::ColdReadBatch;
use crate::state::{
    Change, ColdDelta, ColdSnapshot, ColdStore, OverlayState, ReadSet, RunView, State, StateDelta,
    WakeupState, apply_event,
};

/// Compact routing facts for a Run whose terminal state may leave Hot
/// `State::runs` in the commit before live WebSocket fanout runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRoutingMeta {
    pub chat: Id,
    pub acting: Id,
    pub computer: Option<Id>,
    pub thread_id: Option<Id>,
    pub subagent_title: Option<String>,
}

/// Compact routing facts for an Approval whose card may be evicted on commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalRoutingMeta {
    pub chat: Id,
    pub run: Id,
    pub acting: Id,
}

/// Compact routing facts for a Question whose card may be evicted on commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestionRoutingMeta {
    pub chat: Id,
    pub acting: Id,
}

/// Compact routing facts for a Vault request touched by a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultRequestRoutingMeta {
    pub chat: Id,
    pub acting: Id,
}

/// Compact routing facts for a Task touched by a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskRoutingMeta {
    pub group: Id,
}

/// Compact routing facts for a Page touched by a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageRoutingMeta {
    pub owner: Id,
    pub access: neha::record::PageAccess,
    pub source_chat: Id,
    pub read_only: bool,
}

/// Routing facts captured while building one [`CommitPlan`] so live fanout and
/// WebSocket visibility still route events whose Run, Task, Page, or Card
/// leaves Hot state in the commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitRoutingMeta {
    pub runs: HashMap<Id, RunRoutingMeta>,
    pub approvals: HashMap<Id, ApprovalRoutingMeta>,
    pub questions: HashMap<Id, QuestionRoutingMeta>,
    pub vault_requests: HashMap<Id, VaultRequestRoutingMeta>,
    pub tasks: HashMap<Id, TaskRoutingMeta>,
    pub pages: HashMap<Id, PageRoutingMeta>,
}

impl CommitRoutingMeta {
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
            && self.approvals.is_empty()
            && self.questions.is_empty()
            && self.vault_requests.is_empty()
            && self.tasks.is_empty()
            && self.pages.is_empty()
    }
}

/// A validated event batch, its touched StateDelta, and post-commit wakeup cache.
#[derive(Debug, PartialEq)]
pub struct CommitPlan {
    expected_seq: Seq,
    events: Arc<[Event]>,
    state_delta: StateDelta,
    cold_delta: ColdDelta,
    projection_mutations: Vec<ProjectionMutation>,
    wakeup: Option<WakeupState>,
    wakeup_affected: bool,
    next_wakeup_at: Option<Timestamp>,
    routing_meta: Option<Arc<CommitRoutingMeta>>,
    /// The Bot folder names reserved after this batch when Bot membership
    /// changed (or at genesis `Seq::ZERO`). `None` on routine commits so
    /// hot appends avoid cloning, JSON-serializing, and upserting `meta`.
    used_bot_workspace_dirs: Option<std::collections::BTreeSet<String>>,
    /// The Bot folder names reserved per Computer after this batch, captured
    /// beside the flat list so both `meta` keys stay in step on one write.
    used_bot_workspace_dirs_by_computer:
        Option<std::collections::BTreeMap<Id, std::collections::BTreeSet<String>>>,
    /// The last Bot that reserved each folder on a Computer after this batch,
    /// captured beside the folder maps so a move or deletion keeps its owner.
    used_bot_workspace_dir_owners_by_computer:
        Option<std::collections::BTreeMap<Id, std::collections::BTreeMap<String, Id>>>,
    /// The cursor at which the per-Computer folder maps above are complete.
    /// N-1 writers do not advance it, so its absence or lag proves that flat
    /// names may have history the maps cannot reconstruct.
    used_bot_workspace_dirs_complete_seq: Option<Seq>,
}

struct PlanProjectionBase<'a> {
    state: &'a State,
}

impl ProjectionBase for PlanProjectionBase<'_> {
    fn state(&self) -> &State {
        self.state
    }

    fn run(&self, id: &Id) -> Option<&RunView> {
        self.state.runs.get(id)
    }

    fn screenshot_generation(&self, id: &Id) -> Option<&u64> {
        self.state.screenshot_generations.get(id)
    }

    fn is_threaded_container(&self, group: &Id) -> bool {
        crate::state::StateAccess::is_threaded_container(self.state, *group)
    }

    fn chat(&self, id: &Id) -> Option<&crate::state::ChatView> {
        self.state.chats.get(id)
    }

    fn group(&self, id: &Id) -> Option<&crate::state::GroupView> {
        self.state.groups.get(id)
    }

    fn board(&self, id: &Id) -> Option<&crate::state::BoardView> {
        self.state.boards.get(id)
    }

    fn chat_run_failed(&self, id: &Id) -> bool {
        self.state.chat_runs.get(id).is_some_and(|runs| runs.failed)
    }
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn build(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            false,
            None,
            None,
            true,
        )
    }

    /// Validates a contiguous batch over a complete Hot State and an optional
    /// cold snapshot instead of a cold read batch.
    pub fn build_with_snapshot(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        snapshot: Option<ColdSnapshot>,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            false,
            None,
            snapshot,
            true,
        )
    }

    /// Validates a replay batch after unknown presentation records were
    /// skipped. Authority sequences only need to be strictly increasing. The
    /// caller must separately prove physical record continuity so every gap is
    /// a skipped presentation row, not a missing authority event.
    pub fn build_replay(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            true,
            None,
            None,
            true,
        )
    }

    /// Validates a replay batch over a cold-evicted Hot `State`, using one
    /// cold read batch to satisfy historical point-reads without retaining
    /// cold history in RAM across batches.
    pub fn build_replay_with_cold_read(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        cold_read: Option<ColdReadBatch>,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            true,
            cold_read,
            None,
            true,
        )
    }

    /// Validates a contiguous batch over a State that may not carry every
    /// historical File, using the cold rows one projection snapshot read.
    ///
    /// The snapshot's watermark must equal `expected_seq`. A mismatch is
    /// [`CommitPlanError::StaleColdRead`] before the reducer reads or changes
    /// anything, so the caller can read again at the new cursor. `None`
    /// keeps the production behavior: every historical key is readable because
    /// the complete State is resident.
    pub fn build_with_cold_read(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        cold_read: Option<ColdReadBatch>,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            false,
            cold_read,
            None,
            true,
        )
    }

    /// Validates a production append batch for the store that owns the
    /// open/repair lifecycle of the Bot folder maps.
    ///
    /// The completeness cursor always advances with the commit, while the
    /// three maps are captured only when the store has not yet repaired them
    /// after opening or the batch can move a reserved folder.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_live_with_cold_read(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        cold_read: Option<ColdReadBatch>,
        repair_workspace_dirs: bool,
    ) -> Result<Self, CommitPlanError> {
        Self::build_inner(
            base,
            expected_seq,
            events,
            wakeup,
            now,
            false,
            cold_read,
            None,
            repair_workspace_dirs,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_inner(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        replay: bool,
        cold_read: Option<ColdReadBatch>,
        snapshot: Option<ColdSnapshot>,
        repair_workspace_dirs: bool,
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

        let (has_cold_read, cold_snapshot, read_set) = match cold_read {
            Some(batch) => {
                // A stale snapshot is refused on every base. Comparing only the
                // observed watermark would let a request built at seq 5 be
                // accepted once the base reached 6: the snapshot has no rows
                // for the record position the batch now reads.
                if batch.stale || batch.watermark != expected_seq {
                    return Err(CommitPlanError::StaleColdRead {
                        expected: expected_seq,
                        cold_read: batch.watermark,
                    });
                }
                (true, Some(batch.cold), batch.read_set)
            }
            None => (false, snapshot, ReadSet::all()),
        };
        if !has_cold_read
            && let Some(snapshot) = &cold_snapshot
            && snapshot.watermark != expected_seq
        {
            return Err(CommitPlanError::StaleColdRead {
                expected: expected_seq,
                cold_read: snapshot.watermark,
            });
        }
        // A rejected batch discards the whole overlay and cold store, so the
        // per-event rollback checkpoints would only clone the growing batch.
        let mut overlay = OverlayState::new(base).with_event_checkpoints(false);
        let mut cold = match (has_cold_read, cold_snapshot) {
            (true, Some(snapshot)) => ColdStore::from_cold_read_snapshot(snapshot, read_set),
            (false, Some(snapshot)) => ColdStore::from_snapshot(snapshot, read_set),
            (_, None) => ColdStore::complete(),
        }
        .with_event_checkpoints(false);
        let mutates_wakeup = events
            .iter()
            .any(|event| WakeupState::affects_event(event.kind));
        let wakeup_affected = events
            .iter()
            .any(|event| crate::state::wakeup::event_affects_wakeup(event.kind));
        let mut next_wakeup = mutates_wakeup.then(|| wakeup.clone());
        for event in &events {
            apply_event(&mut overlay, &mut cold, event).map_err(|message| {
                CommitPlanError::Event {
                    kind: event.kind,
                    seq: event.seq,
                    message,
                }
            })?;
            if let Some(next_wakeup) = next_wakeup.as_mut() {
                next_wakeup
                    .apply_event(event, &overlay, &cold)
                    .map_err(|message| CommitPlanError::Wakeup {
                        kind: event.kind,
                        seq: event.seq,
                        message,
                    })?;
            }
        }
        let next_wakeup_at = next_wakeup
            .as_ref()
            .unwrap_or(wakeup)
            .next_wakeup_at(&overlay, now);
        // A new Pod may follow an N-1 writer that only updated the flat list,
        // so the first commit after opening repairs the maps and every commit
        // advances the completeness cursor. Routine commits that cannot move
        // a reserved folder leave the maps alone: cloning and re-serializing
        // them on every Message or RunStep would buy nothing.
        let capture_workspace_dirs = repair_workspace_dirs
            || events.iter().any(|event| {
                matches!(
                    event.kind,
                    EventKind::BotCreated
                        | EventKind::BotUpdated
                        | EventKind::BotMoved
                        | EventKind::BotDeleted
                        | EventKind::ComputerDeleted
                )
            });
        let (
            used_bot_workspace_dirs,
            used_bot_workspace_dirs_by_computer,
            used_bot_workspace_dir_owners_by_computer,
        ) = if capture_workspace_dirs {
            (
                Some(crate::state::StateCollections::used_bot_workspace_dirs(
                    &overlay,
                )),
                Some(crate::state::StateCollections::used_bot_workspace_dirs_by_computer(&overlay)),
                Some(
                    crate::state::StateCollections::used_bot_workspace_dir_owners_by_computer(
                        &overlay,
                    ),
                ),
            )
        } else {
            (None, None, None)
        };
        let used_bot_workspace_dirs_complete_seq =
            Some(events.last().map_or(expected_seq, |event| event.seq));
        let state_delta = overlay.into_delta();
        let cold_base = cold.base_arc();
        let cold_delta = cold.into_delta();
        let routing_meta =
            capture_routing_meta(base, &cold_base, &state_delta, &cold_delta, &events);
        let run_scopes = crate::projection::run_scopes(&base.chats, &events).map_err(|error| {
            CommitPlanError::Projection {
                message: error.to_string(),
            }
        })?;
        let projection_base = PlanProjectionBase { state: base };
        let mut projection_mutations = ProjectionPlanner::mutations(
            &projection_base,
            &state_delta,
            &cold_base,
            &cold_delta,
            &events,
            &run_scopes,
        )
        .map_err(|error| CommitPlanError::Projection {
            message: error.to_string(),
        })?;
        if expected_seq == Seq::ZERO
            && !projection_mutations
                .iter()
                .any(|mutation| matches!(mutation, ProjectionMutation::SpaceSettingsUpsert(_)))
        {
            projection_mutations.push(ProjectionMutation::SpaceSettingsUpsert(Box::new(
                crate::projection::SpaceSettingsRow::from_state(base, Seq::ZERO).map_err(
                    |error| CommitPlanError::Projection {
                        message: error.to_string(),
                    },
                )?,
            )));
        }
        Ok(Self {
            expected_seq,
            events: events.into(),
            state_delta,
            cold_delta,
            projection_mutations,
            wakeup: next_wakeup,
            wakeup_affected,
            next_wakeup_at,
            routing_meta,
            used_bot_workspace_dirs,
            used_bot_workspace_dirs_by_computer,
            used_bot_workspace_dir_owners_by_computer,
            used_bot_workspace_dirs_complete_seq,
        })
    }

    /// Returns the base State's last applied sequence.
    #[cfg(any(test, feature = "test-support"))]
    pub const fn expected_seq(&self) -> Seq {
        self.expected_seq
    }

    /// Returns the validated events in commit order.
    #[cfg(any(test, feature = "test-support"))]
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Returns the owned touched-state delta computed during validation.
    #[cfg(any(test, feature = "test-support"))]
    pub const fn state_delta(&self) -> &StateDelta {
        &self.state_delta
    }

    /// Returns the coalesced cold writes computed during validation.
    pub const fn cold_delta(&self) -> &ColdDelta {
        &self.cold_delta
    }

    /// Returns the coalesced canonical SQL writes for this batch.
    pub fn projection_mutations(&self) -> &[ProjectionMutation] {
        &self.projection_mutations
    }

    /// Returns whether any event in this batch can change durable wakeup state.
    pub const fn wakeup_affected(&self) -> bool {
        self.wakeup_affected
    }

    /// Returns the wakeup deadline computed for `now` during the build.
    pub const fn next_wakeup_at(&self) -> Option<Timestamp> {
        self.next_wakeup_at
    }

    /// Returns pre-eviction routing facts for live WebSocket fanout, when this
    /// commit touched or referenced any Run, Approval, Question, or Vault request.
    pub fn routing_meta(&self) -> Option<Arc<CommitRoutingMeta>> {
        self.routing_meta.clone()
    }

    /// Returns the Bot folder names reserved after this batch.
    pub fn used_bot_workspace_dirs(&self) -> Option<&std::collections::BTreeSet<String>> {
        self.used_bot_workspace_dirs.as_ref()
    }

    /// Returns the Bot folder names reserved per Computer after this batch.
    pub fn used_bot_workspace_dirs_by_computer(
        &self,
    ) -> Option<&std::collections::BTreeMap<Id, std::collections::BTreeSet<String>>> {
        self.used_bot_workspace_dirs_by_computer.as_ref()
    }

    /// Returns the last Bot that reserved each folder on a Computer after
    /// this batch.
    pub fn used_bot_workspace_dir_owners_by_computer(
        &self,
    ) -> Option<&std::collections::BTreeMap<Id, std::collections::BTreeMap<String, Id>>> {
        self.used_bot_workspace_dir_owners_by_computer.as_ref()
    }

    /// Returns the cursor at which the per-Computer folder maps are complete.
    /// N-1 writers cannot advance this marker.
    pub fn used_bot_workspace_dirs_complete_seq(&self) -> Option<Seq> {
        self.used_bot_workspace_dirs_complete_seq
    }

    /// Applies a validated plan after COMMIT and replaces the wakeup cache.
    ///
    /// Only the precomputed touched delta is applied. The base sequence check
    /// is the remaining guard against applying a plan to a different State.
    pub fn apply(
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
        if let Some(next_wakeup) = self.wakeup {
            *wakeup = next_wakeup;
        }
        Ok(())
    }
}

fn capture_routing_meta(
    base: &State,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    events: &[Event],
) -> Option<Arc<CommitRoutingMeta>> {
    let mut meta = CommitRoutingMeta::default();
    let run_meta = |run: &RunView| RunRoutingMeta {
        chat: run.chat,
        acting: run.acting,
        computer: run.computer,
        thread_id: run.thread_id.or_else(|| {
            cold_base
                .messages
                .get_first(run.message, run.chat)
                .and_then(|message| message.thread_id)
        }),
        subagent_title: run.subagent_title.clone(),
    };

    for (id, change) in &delta.runs.changes {
        match change {
            Change::Upsert(touch) => {
                meta.runs.insert(*id, run_meta(&touch.value));
            }
            Change::Delete { .. } => {
                if let Some(run) = base
                    .runs
                    .get(id)
                    .or_else(|| cold_base.terminal_runs.get(id))
                {
                    meta.runs.insert(*id, run_meta(run));
                }
            }
            Change::Evict(touch) => {
                meta.runs.insert(*id, run_meta(&touch.value));
            }
        }
    }
    for (id, change) in &cold_delta.approvals.changes {
        match change {
            Change::Upsert(touch) => {
                meta.approvals.insert(
                    *id,
                    ApprovalRoutingMeta {
                        chat: touch.value.chat,
                        run: touch.value.run,
                        acting: touch.value.acting,
                    },
                );
            }
            Change::Delete { .. } | Change::Evict(_) => {
                if let Some(approval) = cold_base.approvals.get(id) {
                    meta.approvals.insert(
                        *id,
                        ApprovalRoutingMeta {
                            chat: approval.chat,
                            run: approval.run,
                            acting: approval.acting,
                        },
                    );
                }
            }
        }
    }
    for (id, change) in &delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                meta.questions.insert(
                    *id,
                    QuestionRoutingMeta {
                        chat: touch.value.chat,
                        acting: touch.value.acting,
                    },
                );
            }
            Change::Delete { .. } => {
                if let Some(question) = base
                    .questions
                    .get(id)
                    .or_else(|| cold_base.questions.get(id))
                {
                    meta.questions.insert(
                        *id,
                        QuestionRoutingMeta {
                            chat: question.chat,
                            acting: question.acting,
                        },
                    );
                }
            }
            Change::Evict(touch) => {
                meta.questions.insert(
                    *id,
                    QuestionRoutingMeta {
                        chat: touch.value.chat,
                        acting: touch.value.acting,
                    },
                );
            }
        }
    }
    for (id, change) in &cold_delta.vault_requests.changes {
        match change {
            Change::Upsert(touch) => {
                meta.vault_requests.insert(
                    *id,
                    VaultRequestRoutingMeta {
                        chat: touch.value.chat,
                        acting: touch.value.acting,
                    },
                );
            }
            Change::Delete { .. } | Change::Evict(_) => {
                if let Some(request) = cold_base.vault_requests.get(id) {
                    meta.vault_requests.insert(
                        *id,
                        VaultRequestRoutingMeta {
                            chat: request.chat,
                            acting: request.acting,
                        },
                    );
                }
            }
        }
    }
    for (id, change) in &cold_delta.tasks.changes {
        match change {
            Change::Upsert(touch) => {
                meta.tasks.insert(
                    *id,
                    TaskRoutingMeta {
                        group: touch.value.group,
                    },
                );
            }
            Change::Delete { .. } | Change::Evict(_) => {
                if let Some(task) = cold_base.tasks.get(id) {
                    meta.tasks
                        .insert(*id, TaskRoutingMeta { group: task.group });
                }
            }
        }
    }
    for (id, change) in &cold_delta.pages.changes {
        match change {
            Change::Upsert(touch) => {
                meta.pages.insert(
                    *id,
                    PageRoutingMeta {
                        owner: touch.value.view.owner,
                        access: touch.value.view.access.clone(),
                        source_chat: touch.value.view.chat,
                        read_only: touch.value.view.read_only,
                    },
                );
            }
            Change::Delete { .. } | Change::Evict(_) => {
                if let Some(acl) = cold_base.page_acls.get(id) {
                    meta.pages.insert(
                        *id,
                        PageRoutingMeta {
                            owner: acl.owner,
                            access: acl.access.clone(),
                            source_chat: acl.source_chat,
                            read_only: acl.read_only,
                        },
                    );
                }
            }
        }
    }
    for (id, change) in &cold_delta.page_acls.changes {
        if meta.pages.contains_key(id) {
            continue;
        }
        match change {
            Change::Upsert(touch) => {
                meta.pages.insert(
                    *id,
                    PageRoutingMeta {
                        owner: touch.value.owner,
                        access: touch.value.access.clone(),
                        source_chat: touch.value.source_chat,
                        read_only: touch.value.read_only,
                    },
                );
            }
            Change::Delete { .. } | Change::Evict(_) => {
                if let Some(acl) = cold_base.page_acls.get(id) {
                    meta.pages.insert(
                        *id,
                        PageRoutingMeta {
                            owner: acl.owner,
                            access: acl.access.clone(),
                            source_chat: acl.source_chat,
                            read_only: acl.read_only,
                        },
                    );
                }
            }
        }
    }
    for event in events {
        if let Some(run_id) = event
            .data
            .get("run")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
            && !meta.runs.contains_key(&run_id)
            && let Some(run) = base
                .runs
                .get(&run_id)
                .or_else(|| cold_base.terminal_runs.get(&run_id))
        {
            meta.runs.insert(run_id, run_meta(run));
        }
        if let Some(approval_id) = event
            .data
            .get("approval")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
            && !meta.approvals.contains_key(&approval_id)
            && let Some(approval) = cold_base.approvals.get(&approval_id)
        {
            meta.approvals.insert(
                approval_id,
                ApprovalRoutingMeta {
                    chat: approval.chat,
                    run: approval.run,
                    acting: approval.acting,
                },
            );
        }
        if let Some(request_id) = event
            .data
            .get("request")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
            && !meta.vault_requests.contains_key(&request_id)
            && let Some(request) = cold_base.vault_requests.get(&request_id)
        {
            meta.vault_requests.insert(
                request_id,
                VaultRequestRoutingMeta {
                    chat: request.chat,
                    acting: request.acting,
                },
            );
        }
        if let Some(task_id) = event
            .data
            .get("task")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
            && !meta.tasks.contains_key(&task_id)
            && let Some(task) = cold_base.tasks.get(&task_id)
        {
            meta.tasks
                .insert(task_id, TaskRoutingMeta { group: task.group });
        }
        if let Some(page_id) = event
            .data
            .get("page")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
            && !meta.pages.contains_key(&page_id)
            && let Some(acl) = cold_base.page_acls.get(&page_id)
        {
            meta.pages.insert(
                page_id,
                PageRoutingMeta {
                    owner: acl.owner,
                    access: acl.access.clone(),
                    source_chat: acl.source_chat,
                    read_only: acl.read_only,
                },
            );
        }
    }

    (!meta.is_empty()).then(|| Arc::new(meta))
}

/// A pre-commit validation or post-commit apply failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitPlanError {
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
    /// The cold-read projection snapshot is not at the plan's base sequence.
    #[error("the cold read is at sequence {cold_read}, but the plan expects {expected}")]
    StaleColdRead {
        /// The base sequence the plan validated.
        expected: Seq,
        /// The cursor the cold-read projection snapshot carried.
        cold_read: Seq,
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
    /// Projection materialization rejected an unrepresentable read-model row.
    #[error("projection materialization failed: {message}")]
    Projection { message: String },
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, KIND_VERSION};

    use super::*;
    use std::collections::BTreeSet;

    use crate::projection::RunScope;
    use crate::state::cold_read::ColdReadRequest;
    use crate::state::overlay::probes;
    use crate::state::{
        Change, ChatStatus, ChatView, ColdSnapshot, FileLog, FileView, RunStatus, StateCollections,
    };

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
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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
        assert_eq!(
            wakeup,
            WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap()
        );
    }

    #[test]
    fn a_rejected_prefix_discards_the_overlay_and_wakeup_clone() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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
        assert_eq!(
            wakeup,
            WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap()
        );
    }

    #[test]
    fn apply_matches_direct_reduction_and_swaps_the_small_cache() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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
        assert_eq!(
            applied_wakeup,
            WakeupState::from_state(&direct, &crate::state::ColdStore::complete()).unwrap()
        );
    }

    #[test]
    fn apply_rejects_an_advanced_or_lagging_base_without_mutating_it() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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
    fn build_rejects_duplicate_entity_ids_before_sql() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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
        assert!(matches!(error, CommitPlanError::Projection { .. }));
        assert_eq!(direct.mcps.len(), 2);
        assert_eq!(base, State::default());
    }

    #[test]
    fn a_stale_snapshot_cannot_be_reused_after_the_base_catches_up() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let user = Id::new();
        // The reader observed cursor 6 while the request expected 5.
        let batch = ColdReadBatch::stale(at(6), ReadSet::default());
        // The base has since reached the observed cursor. The snapshot still
        // describes a different record position and must stay refused.
        let error = CommitPlan::build_with_cold_read(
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
            CommitPlanError::StaleColdRead {
                expected: at(6),
                cold_read: at(6),
            }
        );
    }

    #[test]
    fn replay_build_allows_presentation_gaps_but_requires_increasing_sequences() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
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

    fn acted_event(
        kind: EventKind,
        author: Author,
        acting: Id,
        seq: i64,
        data: serde_json::Value,
    ) -> Event {
        Event {
            acting: Some(acting),
            ..event(kind, author, seq, data)
        }
    }

    fn run_queued(bot: Id, acting: Id, chat: Id, run: Id, seq: i64) -> Event {
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            acting,
            seq,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
                "settles_command": true,
            }),
        )
    }

    fn run_started(bot: Id, acting: Id, chat: Id, run: Id, seq: i64) -> Event {
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            acting,
            seq,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
    }

    fn run_finished(bot: Id, acting: Id, run: Id, seq: i64) -> Event {
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            acting,
            seq,
            serde_json::json!({"run": run, "status": "succeeded"}),
        )
    }

    fn group_created(owner: Id, group: Id, seq: i64) -> Event {
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            seq,
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        )
    }

    fn group_grant(owner: Id, group: Id, principal: serde_json::Value, seq: i64) -> Event {
        event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            seq,
            serde_json::json!({"group": group, "principal": principal, "role": "post"}),
        )
    }

    fn bot_access_everyone(owner: Id, bot: Id, seq: i64) -> Event {
        event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            seq,
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
        )
    }

    fn draft_of(event: &Event) -> EventDraft {
        EventDraft::new(event.kind, event.author, event.data.clone())
    }

    /// Orders a derived mutation list for comparison. The materializers emit
    /// per-entity changes by walking hash maps, so two equal plans need not
    /// list independent entities in the same order.
    fn sorted_debug<T: std::fmt::Debug>(items: &[T]) -> Vec<String> {
        let mut items = items
            .iter()
            .map(|item| format!("{item:?}"))
            .collect::<Vec<_>>();
        items.sort_unstable();
        items
    }

    /// Builds one batch's cold read from its cascade draft and the typed ids a
    /// projection read would return for each scope.
    fn cascade_batch(
        base: &State,
        expected: Seq,
        draft: &EventDraft,
        run_ids: &[(RunScope, BTreeSet<Id>)],
        active_run_ids: &[(RunScope, BTreeSet<Id>)],
    ) -> ColdReadBatch {
        let request = ColdReadRequest::for_batch(base, expected, std::slice::from_ref(draft));
        ColdReadBatch::new(expected, request.read_set)
            .with_run_ids(run_ids.iter().cloned())
            .with_active_run_ids(active_run_ids.iter().cloned())
    }

    fn apply_all(base: &mut State, events: &[Event]) {
        for event in events {
            apply_event(base, &mut crate::state::ColdStore::complete(), event).unwrap();
        }
    }

    /// Replays setup events and restores terminal Runs into Hot state,
    /// modeling a snapshot written before the reducer evicted them.
    fn apply_all_legacy_terminal_runs(base: &mut State, events: &[Event]) {
        let mut replay = crate::state::ReplayState::default();
        for event in events {
            replay.apply(event).unwrap();
        }
        *base = replay.hot().clone();
        for run in replay.cold().terminal_runs_iter() {
            base.runs.insert(run.id, run.clone());
        }
    }

    #[test]
    fn a_stale_cold_read_batch_is_refused_before_the_reducer_runs() {
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let user = Id::new();
        let batch = ColdReadBatch::new(at(6), ReadSet::default());
        let error = CommitPlan::build_with_cold_read(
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
            CommitPlanError::StaleColdRead {
                expected: at(5),
                cold_read: at(6),
            }
        );
        assert_eq!(base, State::default());
    }

    #[test]
    fn production_build_reads_every_historical_entity() {
        let owner = Id::new();
        let group = Id::new();
        let root = Id::new();
        let root_event = event(
            EventKind::MessageAdded,
            Author::User(owner),
            3,
            serde_json::json!({"message": root, "chat": group, "text": "root"}),
        );
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            group_created(owner, group, 2),
            root_event,
        ] {
            replay.apply(&event).unwrap();
        }
        let base = replay.hot().clone();
        let snapshot = replay.cold_snapshot();
        let reply = message(owner, group, None, Some(root), 4);
        let wakeup = WakeupState::from_state(&base, replay.cold()).unwrap();

        CommitPlan::build_with_snapshot(
            &base,
            at(3),
            vec![reply.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(snapshot.clone()),
        )
        .unwrap();

        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            reply.data.clone(),
        );
        let request = ColdReadRequest::for_batch(&base, at(3), &[draft]);
        let batch = ColdReadBatch::new(at(3), request.read_set).with_cold(ColdSnapshot {
            messages: snapshot.messages.clone(),
            ..ColdSnapshot::new(at(3))
        });
        let error = CommitPlan::build_with_cold_read(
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
                    if message.contains("reducer read set omitted group_threads")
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
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            carried.data.clone(),
        );
        let request = ColdReadRequest::for_batch(&base, at(4), &[draft]);
        assert!(request.read_set.allows_file(file, chat));

        // The projection has no row for the requested File: the read is
        // allowed, so the point read reports it absent rather than unloaded.
        let missing = ColdReadBatch::new(at(4), request.read_set);
        let error = CommitPlan::build_with_cold_read(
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
        let unloaded = ColdReadBatch::new(at(4), ReadSet::default());
        let error = CommitPlan::build_with_cold_read(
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
                    last_message_preview: None,
                },
            );
        }
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let carried = message(Id::new(), chat_b, Some(file), None, 3);
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(Id::new()),
            carried.data.clone(),
        );
        let request = ColdReadRequest::for_batch(&base, at(2), &[draft]);
        let batch = ColdReadBatch::new(at(2), request.read_set).with_cold(ColdSnapshot {
            files: FileLog::from_complete([file_view(chat_a, file)]),
            ..ColdSnapshot::new(at(2))
        });
        let error = CommitPlan::build_with_cold_read(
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
        CommitPlan::build_with_cold_read(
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
    fn a_user_removal_removes_the_files_cold_read_for_its_chats() {
        let owner = Id::new();
        let member = Id::new();
        let (computer, bot) = (Id::new(), Id::new());
        let (chat, file) = (Id::new(), Id::new());
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            joined_with_role(member, 2, false),
            computer_created(owner, computer, 3),
            bot_created(owner, bot, computer, chat, 4),
        ] {
            replay.apply(&event).unwrap();
        }
        replay.hot_mut().bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
        for event in [
            chat_created(member, chat, member, bot, 5),
            file_added(member, file, chat, 6),
        ] {
            replay.apply(&event).unwrap();
        }
        let base = replay.hot().clone();
        let snapshot = replay.cold_snapshot();
        assert!(snapshot.files.get(chat, file).is_some());
        let wakeup = WakeupState::from_state(&base, replay.cold()).unwrap();
        let removed = event(
            EventKind::UserRemoved,
            Author::User(member),
            7,
            serde_json::json!({"user": member, "owner": owner}),
        );
        let draft = EventDraft::new(
            EventKind::UserRemoved,
            Author::User(member),
            removed.data.clone(),
        );
        let request = ColdReadRequest::for_batch(&base, at(6), &[draft]);
        assert!(request.file_scopes.contains(&chat));
        let scope = crate::projection::RunScope::Chats(vec![chat]);
        let run_ids = [(scope.clone(), std::collections::BTreeSet::new())];

        // Without the File rows the cascade removes no File row through the
        // File mutations.
        let empty =
            ColdReadBatch::new(at(6), request.read_set.clone()).with_run_ids(run_ids.clone());
        let with_empty = CommitPlan::build_with_cold_read(
            &base,
            at(6),
            vec![removed.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(empty),
        )
        .unwrap();
        assert!(
            !with_empty
                .projection_mutations()
                .iter()
                .any(|mutation| matches!(
                    mutation,
                    crate::projection::ProjectionMutation::FileDelete(_)
                        | crate::projection::ProjectionMutation::FileScopeDelete { .. }
                ))
        );

        // The cold-read File rows produce the per-File projection deletes.
        let cold_read = ColdReadBatch::new(at(6), request.read_set)
            .with_run_ids(run_ids)
            .with_cold(ColdSnapshot {
                files: snapshot.files.clone(),
                ..ColdSnapshot::new(at(6))
            });
        let plan = CommitPlan::build_with_cold_read(
            &base,
            at(6),
            vec![removed],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(cold_read),
        )
        .unwrap();
        assert!(plan.projection_mutations().iter().any(|mutation| matches!(
            mutation,
            crate::projection::ProjectionMutation::FileDelete(id) if *id == file
        )));
        assert!(plan.projection_mutations().iter().any(|mutation| matches!(
            mutation,
            crate::projection::ProjectionMutation::FileScopeDelete { chat_id, file_id }
                if *chat_id == chat && *file_id == file
        )));
        assert!(plan.cold_delta().files.changes.contains_key(&(file, chat)));
        let mut cold = snapshot.clone();
        plan.cold_delta().apply_to(&mut cold);
        assert!(cold.files.get(chat, file).is_none());
        let mut applied = base.clone();
        let mut applied_wakeup = wakeup;
        plan.apply(at(6), &mut applied, &mut applied_wakeup)
            .unwrap();
        assert!(!applied.chats.contains_key(&chat));
    }

    /// Records the billing ledger the old cascade deletion cleared.
    fn seed_run_usage(state: &mut State, run: Id) {
        use neha::usage::Usage;
        state.record_run_reply_usage(run, 1, Some(Usage::default()));
    }

    /// Asserts a deleted Run left no billing ledger entry behind.
    fn assert_run_usage_cleared(state: &State, run: Id) {
        assert!(state.run_usage_ledger(&run).is_none());
    }

    #[test]
    fn a_partial_hot_bot_deletion_matches_the_complete_cascade() {
        let owner = Id::new();
        let (bot, other_bot) = (Id::new(), Id::new());
        let (computer, other_computer, home) = (Id::new(), Id::new(), Id::new());
        let (chat, other_chat) = (Id::new(), Id::new());
        let (removed_run, kept_run) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all_legacy_terminal_runs(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                computer_created(owner, other_computer, 4),
                bot_created(owner, other_bot, other_computer, Id::new(), 5),
                chat_created(owner, chat, owner, bot, 7),
                chat_created(owner, other_chat, owner, other_bot, 8),
                run_queued(bot, owner, chat, removed_run, 9),
                run_started(bot, owner, chat, removed_run, 10),
                run_finished(bot, owner, removed_run, 11),
                run_queued(other_bot, owner, other_chat, kept_run, 12),
            ],
        );
        seed_run_usage(&mut base, removed_run);
        seed_run_usage(&mut base, kept_run);
        let expected = at(12);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            13,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        );
        let draft = EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            event.data.clone(),
        );

        // The complete Hot path reaches the Runs through the resident history.
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            vec![event.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        // A partial Hot State still carries the unrelated Run only; the
        // cold read names the Run the deletion removes.
        let mut partial = base.clone();
        partial.runs.retain(|run, _| *run != removed_run);
        let request = ColdReadRequest::for_batch(&partial, expected, &[draft]);
        assert_eq!(
            request.run_scopes,
            vec![RunScope::Bot {
                bot,
                chats: vec![chat],
            }]
        );
        let scope = request.run_scopes[0].clone();
        let batch = ColdReadBatch::new(expected, request.read_set)
            .with_run_ids([(scope.clone(), BTreeSet::from([removed_run]))])
            .with_active_run_ids([(scope, BTreeSet::new())]);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();
        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        let delta = partial_plan.state_delta();
        assert!(delta.run_usage.changes.iter().any(|(key, change)| {
            *key == removed_run && matches!(change, Change::Delete { .. })
        }));
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.runs.contains_key(&removed_run));
        assert_eq!(
            applied.runs.get(&kept_run).map(|run| run.status),
            Some(RunStatus::Queued)
        );
        assert!(!applied.chats.contains_key(&chat));
        assert_run_usage_cleared(&applied, removed_run);
        // The unrelated Run keeps its ledger entry.
        assert!(applied.run_usage_ledger(&kept_run).is_some());
        assert!(applied.chat_runs_index(&chat).is_none());
    }

    #[test]
    fn a_partial_hot_user_removal_matches_the_complete_cascade() {
        let owner = Id::new();
        let member = Id::new();
        let (bot, other_bot) = (Id::new(), Id::new());
        let (computer, other_computer, home) = (Id::new(), Id::new(), Id::new());
        let (chat, other_chat) = (Id::new(), Id::new());
        let (removed_run, kept_run) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all_legacy_terminal_runs(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                joined_with_role(member, 2, false),
                computer_created(owner, computer, 3),
                bot_created(owner, bot, computer, home, 4),
                bot_access_everyone(owner, bot, 5),
                chat_created(member, chat, member, bot, 6),
                computer_created(owner, other_computer, 7),
                bot_created(owner, other_bot, other_computer, Id::new(), 8),
                chat_created(owner, other_chat, owner, other_bot, 9),
                run_queued(bot, member, chat, removed_run, 10),
                run_started(bot, member, chat, removed_run, 11),
                run_finished(bot, member, removed_run, 12),
                run_queued(other_bot, owner, other_chat, kept_run, 13),
            ],
        );
        seed_run_usage(&mut base, removed_run);
        seed_run_usage(&mut base, kept_run);
        let expected = at(13);
        let event = event(
            EventKind::UserRemoved,
            Author::User(member),
            14,
            serde_json::json!({"user": member, "owner": owner}),
        );
        let draft = draft_of(&event);
        let scope = RunScope::Chats(vec![chat]);
        let run_ids = [(scope.clone(), BTreeSet::from([removed_run]))];
        let active_run_ids: [(RunScope, BTreeSet<Id>); 0] = [];

        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            vec![event.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut partial = base.clone();
        partial.runs.retain(|run, _| *run != removed_run);
        let batch = cascade_batch(&partial, expected, &draft, &run_ids, &active_run_ids);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();

        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.chats.contains_key(&chat));
        assert!(!applied.runs.contains_key(&removed_run));
        assert_run_usage_cleared(&applied, removed_run);
        assert!(applied.runs.contains_key(&kept_run));
        assert!(applied.run_usage_ledger(&kept_run).is_some());
        assert!(!applied.chat_runs.contains_key(&chat));
    }

    #[test]
    fn a_cold_read_bot_deletion_refuses_the_bots_active_private_run() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, home, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                chat_created(owner, chat, owner, bot, 4),
                run_queued(bot, owner, chat, run, 5),
                run_started(bot, owner, chat, run, 6),
            ],
        );
        let expected = at(6);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            7,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        );
        let draft = draft_of(&event);
        let scope = RunScope::Bot {
            bot,
            chats: vec![chat],
        };
        let run_ids = [(scope.clone(), BTreeSet::from([run]))];
        let active_run_ids = [(scope, BTreeSet::from([run]))];
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let error = CommitPlan::build(
            &base,
            expected,
            vec![event.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. } if message.contains("active Runs")
            ),
            "{error:?}"
        );

        let mut partial = base.clone();
        partial.runs.clear();
        let batch = cascade_batch(&partial, expected, &draft, &run_ids, &active_run_ids);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let error = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. } if message.contains("active Runs")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_cold_read_bot_deletion_refuses_the_bots_active_group_run() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, home, group) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                group_created(owner, group, 4),
                group_grant(
                    owner,
                    group,
                    serde_json::json!({"kind": "bot", "id": bot}),
                    5,
                ),
                run_queued(bot, owner, group, run, 6),
                run_started(bot, owner, group, run, 7),
            ],
        );
        let expected = at(7);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            8,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": [group]}),
        );
        let draft = draft_of(&event);
        let scope = RunScope::Bot {
            bot,
            chats: Vec::new(),
        };
        let run_ids = [(scope.clone(), BTreeSet::from([run]))];
        let active_run_ids = [(scope, BTreeSet::from([run]))];

        let mut partial = base.clone();
        partial.runs.clear();
        let batch = cascade_batch(&partial, expected, &draft, &run_ids, &active_run_ids);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let error = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. } if message.contains("active Runs")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_cold_read_bot_deletion_refuses_an_active_subagent_run_beside_the_chat() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, home, chat) = (Id::new(), Id::new(), Id::new());
        let (parent, child) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                chat_created(owner, chat, owner, bot, 4),
                run_queued(bot, owner, chat, parent, 5),
                run_started(bot, owner, chat, parent, 6),
                run_finished(bot, owner, parent, 7),
                acted_event(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    owner,
                    8,
                    serde_json::json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": Id::new(),
                        "subagent_title": "Research",
                        "subagent_parent": parent,
                    }),
                ),
            ],
        );
        let expected = at(8);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            9,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        );
        let draft = draft_of(&event);
        let scope = RunScope::Bot {
            bot,
            chats: vec![chat],
        };
        let run_ids = [(scope.clone(), BTreeSet::from([parent, child]))];
        let active_run_ids = [(scope, BTreeSet::from([child]))];

        let mut partial = base.clone();
        partial.runs.clear();
        let batch = cascade_batch(&partial, expected, &draft, &run_ids, &active_run_ids);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let error = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. } if message.contains("active Runs")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_cascade_without_its_cold_read_run_scope_fails_closed() {
        let owner = Id::new();
        let bot = Id::new();
        let (computer, home, chat) = (Id::new(), Id::new(), Id::new());
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                chat_created(owner, chat, owner, bot, 4),
            ],
        );
        let expected = at(4);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            5,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        );
        let draft = draft_of(&event);
        let batch = cascade_batch(&base, expected, &draft, &[], &[]);
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let error = CommitPlan::build_with_cold_read(
            &base,
            expected,
            vec![event],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CommitPlanError::Event { ref message, .. } if message.contains("omitted the Run scope")
            ),
            "{error:?}"
        );
    }

    /// One batch may carry several cascades. The typed Runs stay keyed by
    /// scope, so an earlier deletion never takes a later deletion's Runs (and
    /// stamps their tombstones with the wrong event sequence).
    #[test]
    fn a_partial_hot_batch_with_two_cascades_matches_the_complete_cascade() {
        let owner = Id::new();
        let (first_bot, second_bot) = (Id::new(), Id::new());
        let (first_computer, second_computer) = (Id::new(), Id::new());
        let (first_chat, second_chat) = (Id::new(), Id::new());
        let (first_run, second_run) = (Id::new(), Id::new());
        let mut base = State::default();
        apply_all_legacy_terminal_runs(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, first_computer, 2),
                bot_created(owner, first_bot, first_computer, Id::new(), 3),
                computer_created(owner, second_computer, 4),
                bot_created(owner, second_bot, second_computer, Id::new(), 5),
                chat_created(owner, first_chat, owner, first_bot, 6),
                chat_created(owner, second_chat, owner, second_bot, 7),
                run_queued(first_bot, owner, first_chat, first_run, 8),
                run_started(first_bot, owner, first_chat, first_run, 9),
                run_finished(first_bot, owner, first_run, 10),
                run_queued(second_bot, owner, second_chat, second_run, 11),
                run_started(second_bot, owner, second_chat, second_run, 12),
                run_finished(second_bot, owner, second_run, 13),
            ],
        );
        seed_run_usage(&mut base, first_run);
        seed_run_usage(&mut base, second_run);
        let expected = at(13);
        let events = vec![
            event(
                EventKind::BotDeleted,
                Author::User(owner),
                14,
                serde_json::json!({"bot": first_bot, "deleted_by": owner, "groups": []}),
            ),
            event(
                EventKind::BotDeleted,
                Author::User(owner),
                15,
                serde_json::json!({"bot": second_bot, "deleted_by": owner, "groups": []}),
            ),
        ];
        let drafts = events.iter().map(draft_of).collect::<Vec<_>>();
        let first_scope = RunScope::Bot {
            bot: first_bot,
            chats: vec![first_chat],
        };
        let second_scope = RunScope::Bot {
            bot: second_bot,
            chats: vec![second_chat],
        };
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            events.clone(),
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut partial = base.clone();
        partial
            .runs
            .retain(|run, _| *run != first_run && *run != second_run);
        let request = ColdReadRequest::for_batch(&partial, expected, &drafts);
        assert_eq!(
            request.run_scopes,
            vec![first_scope.clone(), second_scope.clone()]
        );
        let batch = ColdReadBatch::new(expected, request.read_set)
            .with_run_ids([
                (first_scope.clone(), BTreeSet::from([first_run])),
                (second_scope.clone(), BTreeSet::from([second_run])),
            ])
            .with_active_run_ids([
                (first_scope, BTreeSet::new()),
                (second_scope, BTreeSet::new()),
            ]);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            events,
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();

        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        let delta = partial_plan.state_delta();
        for (run, stamped) in [(first_run, at(14)), (second_run, at(15))] {
            assert!(
                delta.runs.changes.iter().any(|(known, change)| {
                    *known == run && matches!(change, Change::Delete { seq } if *seq == stamped)
                }),
                "the Run {run} keeps its own event's tombstone"
            );
        }
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.runs.contains_key(&first_run));
        assert!(!applied.runs.contains_key(&second_run));
        assert!(!applied.chats.contains_key(&first_chat));
        assert!(!applied.chats.contains_key(&second_chat));
    }

    /// Two cascade scopes in one batch may name the same Run: a Bot deletion
    /// removes it by `bot_id`, a later Bot deletion removes its Chat. The first
    /// event owns the tombstone; a repetition must not restamp it.
    #[test]
    fn overlapping_cascade_scopes_keep_the_first_deletion_sequence() {
        let owner = Id::new();
        let (first_bot, second_bot) = (Id::new(), Id::new());
        let (first_computer, second_computer) = (Id::new(), Id::new());
        let chat = Id::new();
        let run = Id::new();
        let mut base = State::default();
        apply_all_legacy_terminal_runs(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, first_computer, 2),
                bot_created(owner, first_bot, first_computer, Id::new(), 3),
                computer_created(owner, second_computer, 4),
                bot_created(owner, second_bot, second_computer, Id::new(), 5),
                chat_created(owner, chat, owner, second_bot, 6),
                // A legacy start with no queue event names its own Bot, which
                // need not be the Chat's Bot.
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(first_bot),
                    owner,
                    7,
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": first_bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                ),
                run_finished(first_bot, owner, run, 8),
            ],
        );
        seed_run_usage(&mut base, run);
        let expected = at(8);
        let events = vec![
            event(
                EventKind::BotDeleted,
                Author::User(owner),
                9,
                serde_json::json!({"bot": first_bot, "deleted_by": owner, "groups": []}),
            ),
            event(
                EventKind::BotDeleted,
                Author::User(owner),
                10,
                serde_json::json!({"bot": second_bot, "deleted_by": owner, "groups": []}),
            ),
        ];
        let drafts = events.iter().map(draft_of).collect::<Vec<_>>();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            events.clone(),
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut partial = base.clone();
        partial.runs.remove(&run);
        let request = ColdReadRequest::for_batch(&partial, expected, &drafts);
        assert_eq!(
            request.run_scopes,
            vec![
                RunScope::Bot {
                    bot: first_bot,
                    chats: Vec::new(),
                },
                RunScope::Bot {
                    bot: second_bot,
                    chats: vec![chat],
                },
            ]
        );
        let first_scope = request.run_scopes[0].clone();
        let second_scope = request.run_scopes[1].clone();
        let batch = ColdReadBatch::new(expected, request.read_set)
            .with_run_ids([
                (first_scope.clone(), BTreeSet::from([run])),
                (second_scope.clone(), BTreeSet::from([run])),
            ])
            .with_active_run_ids([
                (first_scope, BTreeSet::new()),
                (second_scope, BTreeSet::new()),
            ]);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            events,
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();

        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        // The first Bot deletion removed the Run; the later one repeated it.
        let delta = partial_plan.state_delta();
        assert!(delta.runs.changes.iter().any(|(known, change)| {
            *known == run && matches!(change, Change::Delete { seq } if *seq == at(9))
        }));
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.runs.contains_key(&run));
        assert!(!applied.chats.contains_key(&chat));
        assert_run_usage_cleared(&applied, run);
    }

    /// The complete-State guard only refuses the Bot's own active Runs, so a
    /// foreign Bot's active Run in the deleted Bot's private Chat is removed
    /// with the Chat. The cold read guard must keep that acceptance.
    #[test]
    fn a_cold_read_bot_deletion_accepts_a_foreign_active_run_in_its_chat() {
        let owner = Id::new();
        let (bot, foreign_bot) = (Id::new(), Id::new());
        let (computer, foreign_computer, home) = (Id::new(), Id::new(), Id::new());
        let chat = Id::new();
        let foreign_run = Id::new();
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, home, 3),
                computer_created(owner, foreign_computer, 4),
                bot_created(owner, foreign_bot, foreign_computer, Id::new(), 5),
                bot_access_everyone(owner, foreign_bot, 6),
                chat_created(owner, chat, owner, bot, 7),
                // A record this version wrote before it queued Runs holds only
                // the start event, and that event never checked the Chat's
                // Bot, so a foreign Bot's Run can live in this Chat.
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(foreign_bot),
                    owner,
                    8,
                    serde_json::json!({
                        "run": foreign_run,
                        "chat": chat,
                        "bot": foreign_bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                ),
            ],
        );
        seed_run_usage(&mut base, foreign_run);
        let expected = at(8);
        let event = event(
            EventKind::BotDeleted,
            Author::User(owner),
            9,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        );
        let draft = draft_of(&event);
        let scope = RunScope::Bot {
            bot,
            chats: vec![chat],
        };
        let run_ids = [(scope.clone(), BTreeSet::from([foreign_run]))];
        let active_run_ids = [(scope, BTreeSet::new())];

        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            vec![event.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let mut partial = base.clone();
        partial.runs.retain(|run, _| *run != foreign_run);
        let batch = cascade_batch(&partial, expected, &draft, &run_ids, &active_run_ids);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            vec![event],
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();

        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.chats.contains_key(&chat));
        assert!(!applied.runs.contains_key(&foreign_run));
        assert_run_usage_cleared(&applied, foreign_run);
    }

    /// A User removal earlier in the batch may delete the Chat that holds a
    /// Bot's active Run. The Bot deletion that follows must see the overlay's
    /// tombstone, not the pre-batch active set, and commit like a complete Hot.
    #[test]
    fn a_cold_read_batch_can_delete_a_bot_after_a_user_removal_removed_its_run() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let (computer, home, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut base = State::default();
        apply_all(
            &mut base,
            &[
                joined_with_role(owner, 1, true),
                joined_with_role(member, 2, false),
                computer_created(owner, computer, 3),
                bot_created(owner, bot, computer, home, 4),
                bot_access_everyone(owner, bot, 5),
                chat_created(member, chat, member, bot, 6),
                run_queued(bot, member, chat, run, 7),
                run_started(bot, member, chat, run, 8),
            ],
        );
        seed_run_usage(&mut base, run);
        let expected = at(8);
        let events = vec![
            event(
                EventKind::UserRemoved,
                Author::User(member),
                9,
                serde_json::json!({"user": member, "owner": owner}),
            ),
            event(
                EventKind::BotDeleted,
                Author::User(owner),
                10,
                serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
        ];
        let drafts = events.iter().map(draft_of).collect::<Vec<_>>();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let complete_plan = CommitPlan::build(
            &base,
            expected,
            events.clone(),
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut partial = base.clone();
        partial.runs.clear();
        let request = ColdReadRequest::for_batch(&partial, expected, &drafts);
        assert_eq!(
            request.run_scopes,
            vec![
                RunScope::Chats(vec![chat]),
                RunScope::Bot {
                    bot,
                    chats: Vec::new(),
                },
            ]
        );
        let chat_scope = request.run_scopes[0].clone();
        let bot_scope = request.run_scopes[1].clone();
        let batch = ColdReadBatch::new(expected, request.read_set)
            .with_run_ids([
                (chat_scope, BTreeSet::from([run])),
                (bot_scope.clone(), BTreeSet::from([run])),
            ])
            // The projection named the Run as active when the batch began.
            .with_active_run_ids([(bot_scope, BTreeSet::from([run]))]);
        let partial_wakeup =
            WakeupState::from_state(&partial, &crate::state::ColdStore::complete()).unwrap();
        let partial_plan = CommitPlan::build_with_cold_read(
            &partial,
            expected,
            events,
            &partial_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(batch),
        )
        .unwrap();

        assert_eq!(
            sorted_debug(partial_plan.projection_mutations()),
            sorted_debug(complete_plan.projection_mutations())
        );
        // The User removal removed the Run first; the Bot deletion repeated it.
        let delta = partial_plan.state_delta();
        assert!(delta.runs.changes.iter().any(|(known, change)| {
            *known == run && matches!(change, Change::Delete { seq } if *seq == at(9))
        }));
        let mut complete = base;
        let mut complete_wakeup = wakeup;
        complete_plan
            .apply(expected, &mut complete, &mut complete_wakeup)
            .unwrap();
        let mut applied = partial.clone();
        let mut applied_wakeup = partial_wakeup;
        partial_plan
            .apply(expected, &mut applied, &mut applied_wakeup)
            .unwrap();

        assert_eq!(applied, complete);
        assert!(!applied.chats.contains_key(&chat));
        assert!(!applied.runs.contains_key(&run));
        assert!(!applied.bots.contains_key(&bot));
        assert_run_usage_cleared(&applied, run);
    }
    #[test]
    fn run_finished_evicts_run_and_questions_without_a_sql_run_delete() {
        let owner = Id::new();
        let (computer, home, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (run, question, card) = (Id::new(), Id::new(), Id::new());
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            computer_created(owner, computer, 2),
            bot_created(owner, bot, computer, home, 3),
            chat_created(owner, chat, owner, bot, 4),
            run_queued(bot, owner, chat, run, 5),
            run_started(bot, owner, chat, run, 6),
        ] {
            replay.apply(&event).unwrap();
        }
        let added = acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            7,
            serde_json::json!({
                "message": card,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
        );
        replay.apply(&added).unwrap();
        let asked = acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            8,
            serde_json::json!({
                "question": question,
                "message": card,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "question-call",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
        );
        replay.apply(&asked).unwrap();
        assert!(replay.hot().questions.contains_key(&question));

        let expected = at(8);
        let wakeup = WakeupState::from_state(replay.hot(), replay.cold()).unwrap();
        let finished = run_finished(bot, owner, run, 9);
        let plan = CommitPlan::build_with_snapshot(
            replay.hot(),
            expected,
            vec![finished.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(replay.cold_snapshot()),
        )
        .unwrap();
        let mutations = plan.projection_mutations();
        assert!(mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::RunUpsert(row)
                if row.run_id == run.to_string() && row.status == "succeeded"
        )));
        assert!(!mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::RunDelete { run_id, .. } if *run_id == run
        )));
        assert!(mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::ActiveRunDelete(id) if *id == run
        )));
        assert!(mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::QuestionUpsert(row)
                if row.question_id == question.to_string() && row.closed == 1
        )));
        let routing = plan
            .routing_meta()
            .expect("routing meta for evicted entities");
        assert_eq!(routing.runs[&run].chat, chat);
        assert_eq!(routing.runs[&run].acting, owner);
        assert_eq!(routing.questions[&question].chat, chat);
        assert_eq!(routing.questions[&question].acting, owner);

        let mut cold = replay.cold_snapshot();
        plan.cold_delta().apply_to(&mut cold);
        assert!(cold.terminal_runs.contains_key(&run));
        assert!(
            cold.questions
                .get(&question)
                .is_some_and(|question| question.closed)
        );
        let mut hot = replay.hot().clone();
        let mut plan_wakeup = wakeup;
        plan.apply(expected, &mut hot, &mut plan_wakeup).unwrap();
        assert!(!hot.runs.contains_key(&run));
        assert!(!hot.questions.contains_key(&question));
        assert!(!hot.run_activity.contains_key(&run));
        assert_run_usage_cleared(&hot, run);

        let mut direct = replay;
        direct.apply(&finished).unwrap();
        assert_eq!(direct.hot(), &hot);
        assert_eq!(
            direct.cold().terminal_run_value(&run),
            cold.terminal_runs.get(&run)
        );
        assert_eq!(
            direct.cold().question_value(&question),
            cold.questions.get(&question)
        );
    }
    #[test]
    fn run_finished_skips_unchanged_decided_question_upsert() {
        let owner = Id::new();
        let (computer, home, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (run, decided, pending) = (Id::new(), Id::new(), Id::new());
        let (decided_card, pending_card) = (Id::new(), Id::new());
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            computer_created(owner, computer, 2),
            bot_created(owner, bot, computer, home, 3),
            chat_created(owner, chat, owner, bot, 4),
            run_queued(bot, owner, chat, run, 5),
            run_started(bot, owner, chat, run, 6),
        ] {
            replay.apply(&event).unwrap();
        }
        let ask = |question: Id, card: Id, step: u32, seq: i64| {
            vec![
                acted_event(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    owner,
                    seq,
                    serde_json::json!({
                        "message": card,
                        "chat": chat,
                        "text": "Continue?",
                        "run": run,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Continue?"},
                        },
                    }),
                ),
                acted_event(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    owner,
                    seq + 1,
                    serde_json::json!({
                        "question": question,
                        "message": card,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": step,
                        "index": 0,
                        "call": format!("call-{step}"),
                        "input": {"text": "Continue?"},
                        "expires_at": null,
                    }),
                ),
            ]
        };
        for event in ask(decided, decided_card, 1, 7) {
            replay.apply(&event).unwrap();
        }
        replay
            .apply(&acted_event(
                EventKind::QuestionDecided,
                Author::User(owner),
                owner,
                9,
                serde_json::json!({
                    "question": decided,
                    "run": run,
                    "user": owner,
                    "message": null,
                    "decision": {"kind": "skipped"},
                }),
            ))
            .unwrap();
        for event in ask(pending, pending_card, 2, 10) {
            replay.apply(&event).unwrap();
        }
        assert!(replay.hot().questions.contains_key(&decided));
        assert!(replay.hot().questions.contains_key(&pending));

        let expected = at(11);
        let wakeup = WakeupState::from_state(replay.hot(), replay.cold()).unwrap();
        let finished = run_finished(bot, owner, run, 12);
        let plan = CommitPlan::build_with_snapshot(
            replay.hot(),
            expected,
            vec![finished],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(replay.cold_snapshot()),
        )
        .unwrap();
        let mutations = plan.projection_mutations();
        assert!(
            !mutations.iter().any(|mutation| matches!(
                mutation,
                ProjectionMutation::QuestionUpsert(row)
                    if row.question_id == decided.to_string()
            )),
            "an unchanged decided Question must not be rewritten by RunFinished"
        );
        assert!(mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::QuestionUpsert(row)
                if row.question_id == pending.to_string() && row.closed == 1
        )));
        assert!(!mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::QuestionDelete(id) if *id == decided || *id == pending
        )));
        assert!(
            plan.state_delta()
                .questions
                .changes
                .iter()
                .any(|(id, change)| *id == decided && matches!(change, Change::Evict(_)))
        );
        assert!(
            plan.cold_delta()
                .questions
                .changes
                .iter()
                .any(|(id, change)| *id == decided && matches!(change, Change::Upsert(_)))
        );
        let mut cold = replay.cold_snapshot();
        plan.cold_delta().apply_to(&mut cold);
        assert_eq!(
            cold.questions.get(&decided),
            replay.hot().questions.get(&decided)
        );
        assert!(
            cold.questions
                .get(&pending)
                .is_some_and(|question| question.closed)
        );
    }

    #[test]
    fn same_batch_decide_and_finish_keeps_answer_app_context_on_question_row() {
        let owner = Id::new();
        let (computer, home, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (run, question, card, answer) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            computer_created(owner, computer, 2),
            bot_created(owner, bot, computer, home, 3),
            chat_created(owner, chat, owner, bot, 4),
            run_queued(bot, owner, chat, run, 5),
            run_started(bot, owner, chat, run, 6),
            acted_event(
                EventKind::MessageAdded,
                Author::Bot(bot),
                owner,
                7,
                serde_json::json!({
                    "message": card,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            ),
            acted_event(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                owner,
                8,
                serde_json::json!({
                    "question": question,
                    "message": card,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "question-call",
                    "input": {"text": "Continue?"},
                    "expires_at": null,
                }),
            ),
        ] {
            replay.apply(&event).unwrap();
        }
        assert!(replay.hot().questions.contains_key(&question));

        let expected = at(8);
        let wakeup = WakeupState::from_state(replay.hot(), replay.cold()).unwrap();
        let decide_events = || {
            vec![
                acted_event(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    owner,
                    9,
                    serde_json::json!({
                        "message": answer,
                        "chat": chat,
                        "text": "yes",
                        "run": run,
                        "app_context": [{
                            "message": card,
                            "text": "Edited the diagram.",
                        }],
                    }),
                ),
                acted_event(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    owner,
                    10,
                    serde_json::json!({
                        "question": question,
                        "run": run,
                        "user": owner,
                        "message": answer,
                        "decision": {"kind": "answered", "text": "yes"},
                    }),
                ),
            ]
        };
        let question_row = |plan: &CommitPlan| {
            plan.projection_mutations()
                .iter()
                .find_map(|mutation| match mutation {
                    ProjectionMutation::QuestionUpsert(row)
                        if row.question_id == question.to_string() =>
                    {
                        Some((**row).clone())
                    }
                    _ => None,
                })
                .expect("the decided Question writes a row")
        };

        let decide_plan = CommitPlan::build_with_snapshot(
            replay.hot(),
            expected,
            decide_events(),
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(replay.cold_snapshot()),
        )
        .unwrap();
        let decide_row = question_row(&decide_plan);
        assert_eq!(decide_row.answer_app_context_seq, Some(at(9).as_i64()));
        assert!(
            decide_row
                .answer_app_context_json
                .as_deref()
                .is_some_and(|json| json.contains("Edited the diagram.")),
            "the decide batch writes the answer context: {:?}",
            decide_row.answer_app_context_json
        );

        // The same decide events followed by RunFinished in one batch carry
        // the released Run steer context onto the cold Question row.
        let mut finish_events = decide_events();
        finish_events.push(run_finished(bot, owner, run, 11));
        let finish_plan = CommitPlan::build_with_snapshot(
            replay.hot(),
            expected,
            finish_events,
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(replay.cold_snapshot()),
        )
        .unwrap();
        let finish_row = question_row(&finish_plan);
        assert_eq!(
            finish_row, decide_row,
            "decide+finish in one batch must write the same Question row as a decide-only batch"
        );

        // The answer Message may already be committed before the decide and
        // finish batch; then the batch's cold snapshot carries the context.
        let mut events = decide_events();
        let answer_event = events.remove(0);
        let mut loaded = replay.clone();
        loaded.apply(&answer_event).unwrap();
        let loaded_wakeup = WakeupState::from_state(loaded.hot(), loaded.cold()).unwrap();
        let mut partial = decide_events();
        partial.remove(0);
        partial.push(run_finished(bot, owner, run, 11));
        let loaded_plan = CommitPlan::build_with_snapshot(
            loaded.hot(),
            at(9),
            partial,
            &loaded_wakeup,
            Timestamp::UNIX_EPOCH,
            Some(loaded.cold_snapshot()),
        )
        .unwrap();
        assert_eq!(
            question_row(&loaded_plan),
            decide_row,
            "decide+finish must keep the context of a loaded answer Message"
        );
    }

    #[test]
    fn same_batch_answer_id_reuse_keeps_the_earliest_message_in_the_questions_chat() {
        let owner = Id::new();
        let (computer, home, bot, chat, other_chat) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let (run, question, card, answer) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut replay = crate::state::ReplayState::default();
        for event in [
            joined_with_role(owner, 1, true),
            computer_created(owner, computer, 2),
            bot_created(owner, bot, computer, home, 3),
            chat_created(owner, chat, owner, bot, 4),
            run_queued(bot, owner, chat, run, 5),
            run_started(bot, owner, chat, run, 6),
            acted_event(
                EventKind::MessageAdded,
                Author::Bot(bot),
                owner,
                7,
                serde_json::json!({
                    "message": card,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            ),
            acted_event(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                owner,
                8,
                serde_json::json!({
                    "question": question,
                    "message": card,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "question-call",
                    "input": {"text": "Continue?"},
                    "expires_at": null,
                }),
            ),
        ] {
            replay.apply(&event).unwrap();
        }
        // A second private Chat with the same Bot is refused; reuse the
        // Message identity in a Group instead.
        replay
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                9,
                serde_json::json!({
                    "group": other_chat,
                    "owner": owner,
                    "name": "Other",
                }),
            ))
            .unwrap();
        let expected = at(9);
        let wakeup = WakeupState::from_state(replay.hot(), replay.cold()).unwrap();

        let answer_message = |at: i64, chat: Id, text: &str| {
            acted_event(
                EventKind::MessageAdded,
                Author::User(owner),
                owner,
                at,
                serde_json::json!({
                    "message": answer,
                    "chat": chat,
                    "text": "yes",
                    "run": run,
                    "app_context": [{"message": card, "text": text}],
                }),
            )
        };
        let question_row = |events: Vec<Event>| {
            let plan = CommitPlan::build_with_snapshot(
                replay.hot(),
                expected,
                events,
                &wakeup,
                Timestamp::UNIX_EPOCH,
                Some(replay.cold_snapshot()),
            )
            .unwrap();
            plan.projection_mutations()
                .iter()
                .find_map(|mutation| match mutation {
                    ProjectionMutation::QuestionUpsert(row)
                        if row.question_id == question.to_string() =>
                    {
                        Some((**row).clone())
                    }
                    _ => None,
                })
                .expect("the decided Question writes a row")
        };
        let decide = acted_event(
            EventKind::QuestionDecided,
            Author::User(owner),
            owner,
            12,
            serde_json::json!({
                "question": question,
                "run": run,
                "user": owner,
                "message": answer,
                "decision": {"kind": "answered", "text": "yes"},
            }),
        );

        // The same Message identity appears twice in the Question's Chat in
        // one batch: the row reads the earliest cursor, like ColdStore.
        let duplicate = question_row(vec![
            answer_message(10, chat, "first-answer"),
            answer_message(11, chat, "second-answer"),
            decide.clone(),
            run_finished(bot, owner, run, 13),
        ]);
        assert_eq!(duplicate.answer_app_context_seq, Some(at(10).as_i64()));
        let duplicate_context = duplicate
            .answer_app_context_json
            .as_deref()
            .expect("the duplicate answer keeps its context");
        assert!(duplicate_context.contains("first-answer"));
        assert!(!duplicate_context.contains("second-answer"));

        // The identity also appears in another Chat later in the same batch:
        // the Question still reads the Message in its own Chat.
        let cross_chat = question_row(vec![
            answer_message(10, chat, "question-chat-answer"),
            answer_message(11, other_chat, "other-chat-answer"),
            decide,
            run_finished(bot, owner, run, 13),
        ]);
        assert_eq!(cross_chat.answer_app_context_seq, Some(at(10).as_i64()));
        assert!(
            cross_chat
                .answer_app_context_json
                .as_deref()
                .is_some_and(|context| context.contains("question-chat-answer")),
            "the cross-Chat duplicate must not hide the answer's own context: {cross_chat:?}"
        );
    }

    #[test]
    fn creating_a_computer_persists_the_folder_maps_of_earlier_computers() {
        let owner = Id::new();
        let existing = Id::new();
        let fresh = Id::new();
        let bot = Id::new();
        let mut wakeup = WakeupState::default();
        let setup = vec![
            joined(owner, 1),
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                2,
                serde_json::json!({
                    "computer": existing,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/existing",
                    "name": "Existing",
                    "sharing": "shared",
                }),
            ),
            event(
                EventKind::BotCreated,
                Author::User(owner),
                3,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": existing,
                    "chat": Id::new(),
                    "workspace_dir": "Scout",
                }),
            ),
        ];
        let plan = CommitPlan::build(
            &State::default(),
            Seq::ZERO,
            setup,
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .expect("the setup applies");
        let mut state = State::default();
        plan.apply(Seq::ZERO, &mut state, &mut wakeup)
            .expect("the setup state applies");
        // Re-create the legacy hydration state: only the flat name survived
        // before the missing per-Computer history was expanded.
        state.used_bot_workspace_dirs_by_computer.clear();
        state.used_bot_workspace_dir_owners_by_computer.clear();
        state.reserve_legacy_bot_workspace_dirs();

        let plan = CommitPlan::build(
            &state,
            Seq::from_i64(3).unwrap(),
            vec![event(
                EventKind::ComputerCreated,
                Author::User(owner),
                4,
                serde_json::json!({
                    "computer": fresh,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/fresh",
                    "name": "Fresh",
                    "sharing": "shared",
                }),
            )],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .expect("the fresh Computer applies");
        let map = plan
            .used_bot_workspace_dirs_by_computer()
            .expect("creating a Computer persists the legacy folder maps");
        assert!(
            map.get(&existing)
                .is_some_and(|dirs| dirs.contains("scout")),
            "the established Computer keeps the expanded reservation"
        );
        assert!(
            !map.contains_key(&fresh),
            "the fresh Computer must not receive the legacy reservation"
        );
        assert_eq!(
            plan.used_bot_workspace_dirs_complete_seq(),
            Some(Seq::from_i64(4).unwrap()),
            "the append watermark advances with the committed cursor"
        );
        let owners = plan
            .used_bot_workspace_dir_owners_by_computer()
            .expect("creating a Computer persists the owner maps");
        assert_eq!(
            owners.get(&existing).and_then(|owners| owners.get("scout")),
            Some(&bot)
        );
        assert!(!owners.contains_key(&fresh));
    }

    #[test]
    fn a_bot_move_records_the_reserved_folder_on_its_target_computer() {
        let owner = Id::new();
        let from = Id::new();
        let to = Id::new();
        let bot = Id::new();
        let mut wakeup = WakeupState::default();
        let events = vec![
            joined(owner, 1),
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                2,
                serde_json::json!({
                    "computer": from,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/from",
                    "name": "From",
                    "sharing": "shared",
                }),
            ),
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                3,
                serde_json::json!({
                    "computer": to,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/to",
                    "name": "To",
                    "sharing": "shared",
                }),
            ),
            event(
                EventKind::BotCreated,
                Author::User(owner),
                4,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": from,
                    "chat": Id::new(),
                    "workspace_dir": "Scout",
                }),
            ),
        ];
        let plan = CommitPlan::build(
            &State::default(),
            Seq::ZERO,
            events,
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .expect("the creation batch applies");
        let map = plan
            .used_bot_workspace_dirs_by_computer()
            .expect("a Bot creation captures the per-Computer map");
        assert!(map.get(&from).is_some_and(|dirs| dirs.contains("scout")));
        assert!(!map.contains_key(&to));
        let mut state = State::default();
        plan.apply(Seq::ZERO, &mut state, &mut wakeup)
            .expect("the plan applies");

        let cursor = Seq::from_i64(4).expect("sequence fits");
        let plan = CommitPlan::build(
            &state,
            cursor,
            vec![event(
                EventKind::BotMoved,
                Author::User(owner),
                5,
                serde_json::json!({"bot": bot, "from": from, "to": to}),
            )],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .expect("the move batch applies");
        let map = plan
            .used_bot_workspace_dirs_by_computer()
            .expect("a Bot move captures the per-Computer map");
        assert!(
            map.get(&to).is_some_and(|dirs| dirs.contains("scout")),
            "the target Computer reserves the Bot's locked folder"
        );
        assert!(plan.used_bot_workspace_dirs().is_some());

        // A rejected batch never leaks its reserved folder into the base.
        let error = CommitPlan::build(
            &state,
            cursor,
            vec![event(
                EventKind::BotMoved,
                Author::User(owner),
                5,
                serde_json::json!({"bot": bot, "from": Id::new(), "to": to}),
            )],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        );
        assert!(error.is_err());
        assert!(
            !state
                .used_bot_workspace_dirs_by_computer
                .get(&to)
                .is_some_and(|dirs| dirs.contains("scout"))
        );
    }

    #[test]
    fn a_large_batch_clones_no_per_event_rollback_checkpoint() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let setup = CommitPlan::build(
            &base,
            Seq::ZERO,
            vec![
                joined(owner, 1),
                computer_created(owner, computer, 2),
                bot_created(owner, bot, computer, chat, 3),
                chat_created(owner, chat, owner, bot, 4),
            ],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let mut state = base;
        let mut wakeup = wakeup;
        setup.apply(Seq::ZERO, &mut state, &mut wakeup).unwrap();
        let events = (0..256)
            .map(|index| message(owner, chat, None, None, 5 + index))
            .collect::<Vec<_>>();
        probes::reset();
        let plan =
            CommitPlan::build(&state, at(4), events, &wakeup, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(
            probes::checkpoint_calls(),
            0,
            "a rejected batch discards the whole overlay and cold store, so per-event checkpoints only clone the growing batch"
        );
        assert_eq!(
            plan.projection_mutations()
                .iter()
                .filter(|mutation| matches!(mutation, ProjectionMutation::MessageUpsert(_)))
                .count(),
            256
        );
    }

    #[test]
    fn a_live_plan_skips_folder_maps_on_a_routine_batch_and_captures_a_bot_move() {
        let owner = Id::new();
        let computer = Id::new();
        let target = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let base = State::default();
        let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
        let setup = CommitPlan::build(
            &base,
            Seq::ZERO,
            vec![
                joined(owner, 1),
                computer_created(owner, computer, 2),
                computer_created(owner, target, 3),
                event(
                    EventKind::BotCreated,
                    Author::User(owner),
                    4,
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                        "workspace_dir": "Scout",
                    }),
                ),
                chat_created(owner, chat, owner, bot, 5),
            ],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let mut state = base;
        let mut wakeup = wakeup;
        setup.apply(Seq::ZERO, &mut state, &mut wakeup).unwrap();

        let routine = CommitPlan::build_live_with_cold_read(
            &state,
            at(5),
            vec![message(owner, chat, None, None, 6)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            routine.used_bot_workspace_dirs(),
            None,
            "a Message commit cannot move a reserved folder"
        );
        assert_eq!(routine.used_bot_workspace_dirs_by_computer(), None);
        assert_eq!(routine.used_bot_workspace_dir_owners_by_computer(), None);
        assert_eq!(
            routine.used_bot_workspace_dirs_complete_seq(),
            Some(at(6)),
            "every commit still advances the folder-map completeness cursor"
        );

        let repair = CommitPlan::build_live_with_cold_read(
            &state,
            at(5),
            vec![message(owner, chat, None, None, 6)],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            None,
            true,
        )
        .unwrap();
        assert!(
            repair.used_bot_workspace_dirs().is_some(),
            "the first commit after open repairs the maps whatever the batch"
        );

        let moved = CommitPlan::build_live_with_cold_read(
            &state,
            at(5),
            vec![event(
                EventKind::BotMoved,
                Author::User(owner),
                6,
                serde_json::json!({"bot": bot, "from": computer, "to": target}),
            )],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            None,
            false,
        )
        .unwrap();
        let by_computer = moved
            .used_bot_workspace_dirs_by_computer()
            .expect("a Bot move captures the folder maps");
        assert!(
            by_computer
                .get(&target)
                .is_some_and(|directories| directories.contains("scout")),
            "the target Computer reserves the moved Bot's folder"
        );
        assert_eq!(moved.used_bot_workspace_dirs_complete_seq(), Some(at(6)));
    }
}
