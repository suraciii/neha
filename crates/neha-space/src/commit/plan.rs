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
        Self::build_inner(base, expected_seq, events, wakeup, now, false)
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
        Self::build_inner(base, expected_seq, events, wakeup, now, true)
    }

    fn build_inner(
        base: &State,
        expected_seq: Seq,
        events: Vec<Event>,
        wakeup: &WakeupState,
        now: Timestamp,
        replay: bool,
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

        let mut overlay = OverlayState::new(base, ReadSet::all());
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
        let mut entity_mutations =
            EntityMaterializer::mutations(&state_delta, base).map_err(|error| {
                CommitPlanError::Entity {
                    message: error.to_string(),
                }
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
        let projection_mutations = ProjectionPlanner::mutations(base, &state_delta, &events)
            .map_err(|error| CommitPlanError::Projection {
                message: error.to_string(),
            })?;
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

    /// Returns the coalesced thirteen-table projection writes for this batch.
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
    use neha::record::{Author, KIND_VERSION};

    use super::*;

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
            EventKind::SpaceInvitationChanged,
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
}
