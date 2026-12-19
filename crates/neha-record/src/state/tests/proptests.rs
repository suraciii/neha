//! Stateful property tests for the reducer, overlay parity, commit planning,
//! chat status consistency, and private-event audience isolation.

use neha::id::Id;
use neha::record::{Author, Event, EventKind, RunResumeReason, RunStatus, RunWaitReason};
use neha::seq::Seq;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use serde_json::json;

use crate::audience::{Audience, AudienceContext, candidate_accounts};
use crate::commit::CommitPlan;
use crate::state::{
    ChatStatus, ColdSnapshot, ColdStore, OverlayState, ReadSet, ReplayState, WakeupState,
    apply_event,
};

use super::{acted_event, chat_projection, event, message_added};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 64,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x4e65_6861_0005),
        ..ProptestConfig::default()
    }
}

#[derive(Clone, Debug)]
enum Op {
    AddMessage { chat_idx: usize },
    QueueRun { chat_idx: usize },
    StartQueuedRun { chat_idx: usize },
    WaitRunningRun { chat_idx: usize },
    ResumeWaitingRun { chat_idx: usize },
    FinishActiveRun { chat_idx: usize, outcome: u8 },
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0_usize..2).prop_map(|chat_idx| Op::AddMessage { chat_idx }),
        (0_usize..2).prop_map(|chat_idx| Op::QueueRun { chat_idx }),
        (0_usize..2).prop_map(|chat_idx| Op::StartQueuedRun { chat_idx }),
        (0_usize..2).prop_map(|chat_idx| Op::WaitRunningRun { chat_idx }),
        (0_usize..2).prop_map(|chat_idx| Op::ResumeWaitingRun { chat_idx }),
        (0_usize..2, 0_u8..3)
            .prop_map(|(chat_idx, outcome)| Op::FinishActiveRun { chat_idx, outcome }),
    ]
}

fn contains_account(audience: &Audience, account: Id) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::Accounts(set) => set.contains(&account),
        Audience::Nobody => false,
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn random_event_sequences_preserve_replay_overlay_chat_status_and_audience_isolation(
        ops in prop::collection::vec(op_strategy(), 1..=24),
    ) {
        let owner_a = Id::new();
        let owner_b = Id::new();
        let outsider = Id::new();
        let comp_a = Id::new();
        let comp_b = Id::new();
        let bot_a = Id::new();
        let bot_b = Id::new();
        let chat_a = Id::new();
        let chat_b = Id::new();

        let owners = [owner_a, owner_b];
        let bots = [bot_a, bot_b];
        let chats = [chat_a, chat_b];

        let mut history: Vec<Event> = Vec::new();
        let mut state = ReplayState::default();
        let mut seq = 0_i64;

        let push_apply = |ev: Event, state: &mut ReplayState, history: &mut Vec<Event>| {
            // Check OverlayState + CommitPlan parity at every single step.
            let before = state.clone();
            let wakeup = WakeupState::from_state(before.hot(), before.cold()).unwrap();
            let mut overlay = OverlayState::new(before.hot(), ReadSet::all());
            let mut cold = ColdStore::from_snapshot(before.cold_snapshot(), ReadSet::all());
            let direct_res = state.apply(&ev);
            let overlay_res = apply_event(&mut overlay, &mut cold, &ev);
            assert_eq!(direct_res, overlay_res);
            assert!(direct_res.is_ok(), "valid op failed: {direct_res:?}");
            assert_eq!(&overlay.materialize(), state.hot());
            let overlay_cold = cold.snapshot();
            let direct_cold = state.cold_snapshot();
            assert_eq!(overlay_cold.messages, direct_cold.messages);
            assert_eq!(overlay_cold.files, direct_cold.files);
            assert_eq!(overlay_cold.group_threads, direct_cold.group_threads);

            if ev.seq.as_i64() > 0 {
                let base_seq = Seq::from_i64(ev.seq.as_i64() - 1).unwrap();
                let cold_base = ColdSnapshot {
                    watermark: base_seq,
                    ..before.cold_snapshot()
                };
                let plan = CommitPlan::build_with_snapshot(
                    before.hot(),
                    base_seq,
                    vec![ev.clone()],
                    &wakeup,
                    ev.at,
                    Some(cold_base.clone()),
                )
                .expect("CommitPlan must accept valid event");
                let cold_delta = plan.cold_delta().clone();
                let mut planned = before.hot().clone();
                let mut planned_wakeup = wakeup;
                plan.apply(base_seq, &mut planned, &mut planned_wakeup)
                    .expect("CommitPlan apply must succeed");
                let mut planned_cold = cold_base;
                cold_delta.apply_to(&mut planned_cold);
                assert_eq!(&planned, state.hot());
                let state_cold = state.cold_snapshot();
                assert_eq!(planned_cold.messages, state_cold.messages);
                assert_eq!(planned_cold.files, state_cold.files);
                assert_eq!(
                    planned_cold.group_threads,
                    state_cold.group_threads
                );
                assert_eq!(
                    planned_wakeup,
                    WakeupState::from_state(state.hot(), state.cold()).unwrap()
                );
            }
            history.push(ev);
        };

        // Bootstrap 3 users (2 owners + 1 unrelated outsider), 2 computers, 2 private bots & 1:1 chats.
        for (user, name, admin) in [
            (owner_a, "Alice", true),
            (owner_b, "Bob", false),
            (outsider, "Outsider", false),
        ] {
            let ev = event(
                EventKind::UserJoined,
                Author::User(user),
                json!({"display_name": name, "is_admin": admin}),
                seq,
            );
            seq += 1;
            push_apply(ev, &mut state, &mut history);
        }
        for (owner, comp, bot, chat, name) in [
            (owner_a, comp_a, bot_a, chat_a, "BotA"),
            (owner_b, comp_b, bot_b, chat_b, "BotB"),
        ] {
            for (kind, data) in [
                (
                    EventKind::ComputerCreated,
                    json!({"computer": comp, "owner": owner, "kind": "managed", "workspace": "/tmp/ws"}),
                ),
                (
                    EventKind::BotCreated,
                    json!({"bot": bot, "owner": owner, "name": name, "computer": comp, "chat": chat}),
                ),
                (
                    EventKind::ChatCreated,
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ] {
                let ev = event(kind, Author::User(owner), data, seq);
                seq += 1;
                push_apply(ev, &mut state, &mut history);
            }
        }

        // Execute random valid operations and verify invariants after each step.
        let mut private_events: Vec<(Id, Event)> = Vec::new();
        for op in ops {
            let ev_with_owner: Option<(Id, Event)> = match op {
                Op::AddMessage { chat_idx } => {
                    let owner = owners[chat_idx];
                    let chat = chats[chat_idx];
                    let ev = event(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        message_added(chat, "hello", None),
                        seq,
                    );
                    Some((owner, ev))
                }
                Op::QueueRun { chat_idx } => {
                    let owner = owners[chat_idx];
                    let bot = bots[chat_idx];
                    let chat = chats[chat_idx];
                    let ev = acted_event(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        owner,
                        json!({
                            "run": Id::new(),
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                        seq,
                    );
                    Some((owner, ev))
                }
                Op::StartQueuedRun { chat_idx } => {
                    let owner = owners[chat_idx];
                    let bot = bots[chat_idx];
                    let chat = chats[chat_idx];
                    let has_running = state.runs.values().any(|r| {
                        r.chat == chat && matches!(r.status, RunStatus::Running | RunStatus::Waiting)
                    });
                    if has_running {
                        None
                    } else {
                        state
                            .active_runs(bot)
                            .into_iter()
                            .find(|r| r.chat == chat && r.status == RunStatus::Queued)
                            .map(|r| {
                                let ev = acted_event(
                                    EventKind::RunStarted,
                                    Author::Bot(bot),
                                    owner,
                                    json!({
                                        "run": r.id,
                                        "chat": chat,
                                        "bot": bot,
                                        "command": r.command,
                                        "message": r.message,
                                    }),
                                    seq,
                                );
                                (owner, ev)
                            })
                    }
                }
                Op::WaitRunningRun { chat_idx } => {
                    let owner = owners[chat_idx];
                    let bot = bots[chat_idx];
                    let chat = chats[chat_idx];
                    state
                        .active_runs(bot)
                        .into_iter()
                        .find(|r| r.chat == chat && r.status == RunStatus::Running)
                        .map(|r| {
                            let ev = acted_event(
                                EventKind::RunWaiting,
                                Author::Bot(bot),
                                owner,
                                json!({
                                    "run": r.id,
                                    "reason": RunWaitReason::Control,
                                }),
                                seq,
                            );
                            (owner, ev)
                        })
                }
                Op::ResumeWaitingRun { chat_idx } => {
                    let owner = owners[chat_idx];
                    let bot = bots[chat_idx];
                    let chat = chats[chat_idx];
                    // `State::active_runs` excludes Waiting runs; scan `state.runs`
                    // ordered by `seq` so waiting runs are deterministically resumed.
                    let mut waiting: Vec<_> = state
                        .runs
                        .values()
                        .filter(|r| r.chat == chat && r.bot == bot && r.status == RunStatus::Waiting)
                        .collect();
                    waiting.sort_by_key(|r| r.seq);
                    waiting.first().map(|r| {
                        let ev = acted_event(
                            EventKind::RunResumed,
                            Author::Bot(bot),
                            owner,
                            json!({
                                "run": r.id,
                                "reason": RunResumeReason::Control,
                                "instruction": "Control returned.",
                            }),
                            seq,
                        );
                        (owner, ev)
                    })
                }
                Op::FinishActiveRun { chat_idx, outcome } => {
                    let owner = owners[chat_idx];
                    let bot = bots[chat_idx];
                    let chat = chats[chat_idx];
                    let status = match outcome {
                        0 => "succeeded",
                        1 => "failed",
                        _ => "cancelled",
                    };
                    let mut active: Vec<_> = state
                        .runs
                        .values()
                        .filter(|r| r.chat == chat && r.bot == bot && r.status.is_active())
                        .collect();
                    active.sort_by_key(|r| r.seq);
                    active.first().map(|r| {
                        let ev = acted_event(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            owner,
                            json!({ "run": r.id, "status": status }),
                            seq,
                        );
                        (owner, ev)
                    })
                }
            };

            if let Some((owner, ev)) = ev_with_owner {
                seq += 1;
                push_apply(ev.clone(), &mut state, &mut history);
                private_events.push((owner, ev));

                // ChatStatus / active_run consistency after every event.
                for &chat in &chats {
                    let (status, active_run) = chat_projection(&state, chat);
                    let live_runs: Vec<_> = state
                        .runs
                        .values()
                        .filter(|r| r.chat == chat && r.status.is_active())
                        .collect();
                    match status {
                        ChatStatus::Working | ChatStatus::Waiting => {
                            prop_assert!(
                                active_run.is_some(),
                                "active chat status {:?} without active_run",
                                status
                            );
                            prop_assert!(!live_runs.is_empty());
                        }
                        ChatStatus::Idle | ChatStatus::Failed => {
                            prop_assert!(active_run.is_none());
                            prop_assert!(live_runs.is_empty());
                        }
                    }
                }
            }
        }

        // Full replay from seq 0 MUST match incremental state bit-for-bit.
        let mut replayed = ReplayState::default();
        for ev in &history {
            replayed.apply(ev).unwrap();
        }
        prop_assert_eq!(&state, &replayed);

        // Audience isolation: private 1:1 chat events for owner_a / owner_b MUST NEVER
        // include `outsider` or the other owner!
        let ctx = AudienceContext::FullState(&state);
        for (owner, ev) in &private_events {
            let audience = candidate_accounts(ev, &ctx);
            let other_owner = if *owner == owner_a { owner_b } else { owner_a };
            prop_assert!(
                contains_account(&audience, *owner),
                "owner missing from audience of {:?}",
                ev.kind
            );
            prop_assert!(
                !contains_account(&audience, outsider),
                "outsider leaked into private {:?} audience: {:?}",
                ev.kind,
                audience
            );
            prop_assert!(
                !contains_account(&audience, other_owner),
                "other user leaked into private {:?} audience: {:?}",
                ev.kind,
                audience
            );
        }
    }
}
