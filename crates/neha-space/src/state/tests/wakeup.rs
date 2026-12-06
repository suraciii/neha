//! WakeupState equivalence with the full State projection.
//!
//! Standing Work IDs are single-use: production creates them with `Id::new()`
//! and command retries are idempotent. These tests never synthesize a
//! remove/re-add of one ID; that path would require retaining unbounded firing
//! history in WakeupState and is outside the record's ID contract.

use neha::record::{GroupRole, StandingOutcome};
use neha::time::Timestamp;

use super::*;
use crate::commit::CommitPlan;
use crate::state::WakeupState;

fn assert_wakeup_matches(state: &State, wakeup: &WakeupState, now: Timestamp) {
    assert_eq!(
        wakeup.next_wakeup_at(now),
        crate::standing::next_wakeup_at(state, now),
        "wakeup differs at {now}"
    );
}

fn standing_work(
    work: Id,
    bot: Id,
    conversation: Id,
    creator: Id,
    name: &str,
) -> serde_json::Value {
    serde_json::json!({
        "work": work,
        "bot": bot,
        "conversation": conversation,
        "creator": creator,
        "name": name,
        "trigger": {"kind": "schedule", "every_seconds": 300},
        "prompt": "do it",
        "time_zone": "UTC",
    })
}

#[test]
fn group_grant_metadata_controls_later_work_pauses() {
    let (mut state, owner, bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut state, member, 1);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            2,
        ))
        .unwrap();
    for (seq, principal) in [
        (3, serde_json::json!({"kind": "user", "id": member})),
        (4, serde_json::json!({"kind": "bot", "id": bot})),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "principal": principal,
                    "role": "post",
                }),
                seq,
            ))
            .unwrap();
    }
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            member,
            standing_work(work, bot, group, member, "daily"),
            5,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(&state);
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let events = [
        event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "everyone"},
                "role": "post",
            }),
            6,
        ),
        event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
            }),
            7,
        ),
        event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
                "role": "post",
            }),
            8,
        ),
        event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "everyone"},
            }),
            9,
        ),
        event(
            EventKind::GroupMemberRemoved,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "removed_by": owner,
            }),
            10,
        ),
    ];
    for event in events {
        state.apply(&event).unwrap();
        wakeup.apply_event(&event).unwrap();
        assert_wakeup_matches(&state, &wakeup, event.at);
    }
    assert!(state.standing_work[&work].paused);
    assert_eq!(state.groups[&group].everyone, None);
    assert_eq!(
        state.group_role(group, owner),
        Some(GroupRole::Manage),
        "the Group Owner still holds the implicit role"
    );
}

#[test]
fn user_removal_drops_private_expiries_but_keeps_group_history() {
    let (mut state, owner, bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut state, member, 1);
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            2,
        ))
        .unwrap();
    let private_chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            chat_created(private_chat, member, bot),
            3,
        ))
        .unwrap();
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            4,
        ))
        .unwrap();
    for (seq, principal) in [
        (5, serde_json::json!({"kind": "user", "id": member})),
        (6, serde_json::json!({"kind": "bot", "id": bot})),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "principal": principal,
                    "role": "post",
                }),
                seq,
            ))
            .unwrap();
    }

    let private_run = Id::new();
    start_run(&mut state, bot, member, private_chat, private_run, 7);
    let private_expiry = Timestamp::from_microseconds(100_000_000).unwrap();
    let approval = Id::new();
    let mut requested = approval_requested(
        private_chat,
        bot,
        state.bots[&bot].computer,
        member,
        private_run,
        approval,
    );
    requested["expires_at"] = serde_json::json!(private_expiry);
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            member,
            requested,
            9,
        ))
        .unwrap();

    let group_run = Id::new();
    start_run(&mut state, bot, member, group, group_run, 10);
    let question = Id::new();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            member,
            serde_json::json!({
                "message": question,
                "chat": group,
                "text": "Continue?",
                "run": group_run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            12,
        ))
        .unwrap();
    let group_expiry = Timestamp::from_microseconds(200_000_000).unwrap();
    state
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            member,
            serde_json::json!({
                "question": question,
                "message": question,
                "run": group_run,
                "chat": group,
                "bot": bot,
                "acting": member,
                "step": 1,
                "index": 0,
                "call": "question",
                "input": {"text": "Continue?"},
                "expires_at": group_expiry,
            }),
            13,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(&state);
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let removed = event(
        EventKind::UserRemoved,
        Author::User(member),
        serde_json::json!({"user": member, "owner": owner}),
        14,
    );
    let mut planned = state.clone();
    let plan = CommitPlan::build(
        &planned,
        Seq::from_i64(removed.seq.as_i64() - 1).unwrap(),
        vec![removed.clone()],
        &wakeup,
        removed.at,
    )
    .unwrap();
    plan.apply(
        Seq::from_i64(removed.seq.as_i64() - 1).unwrap(),
        &mut planned,
        &mut wakeup,
    )
    .unwrap();
    state.apply(&removed).unwrap();
    assert_eq!(planned, state);
    assert!(!state.runs.contains_key(&private_run));
    assert!(state.runs.contains_key(&group_run));
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(Timestamp::UNIX_EPOCH),
        Some(group_expiry)
    );
}

#[test]
fn a_late_decision_can_revive_a_terminal_run_without_losing_later_expiries() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    start_run(&mut state, bot, owner, chat, run, 4);
    let first = Id::new();
    let mut requested = approval_requested(chat, bot, state.bots[&bot].computer, owner, run, first);
    requested["expires_at"] = serde_json::json!(Timestamp::from_microseconds(100_000_000).unwrap());
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            requested,
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            7,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(&state);
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let decided = acted_event(
        EventKind::ApprovalDecided,
        Author::User(owner),
        owner,
        approval_decided(run, first, true, owner),
        8,
    );
    let mut planned = state.clone();
    let plan = CommitPlan::build(
        &planned,
        Seq::from_i64(decided.seq.as_i64() - 1).unwrap(),
        vec![decided.clone()],
        &wakeup,
        decided.at,
    )
    .unwrap();
    plan.apply(
        Seq::from_i64(decided.seq.as_i64() - 1).unwrap(),
        &mut planned,
        &mut wakeup,
    )
    .unwrap();
    state.apply(&decided).unwrap();
    assert_eq!(planned, state);
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let second = Id::new();
    let expiry = Timestamp::from_microseconds(200_000_000).unwrap();
    let mut requested =
        approval_requested(chat, bot, state.bots[&bot].computer, owner, run, second);
    requested["expires_at"] = serde_json::json!(expiry);
    let requested = acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        requested,
        9,
    );
    let plan = CommitPlan::build(
        &planned,
        Seq::from_i64(requested.seq.as_i64() - 1).unwrap(),
        vec![requested.clone()],
        &wakeup,
        requested.at,
    )
    .unwrap();
    plan.apply(
        Seq::from_i64(requested.seq.as_i64() - 1).unwrap(),
        &mut planned,
        &mut wakeup,
    )
    .unwrap();
    state.apply(&requested).unwrap();
    assert_eq!(planned, state);
    assert_wakeup_matches(&state, &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(wakeup.next_wakeup_at(Timestamp::UNIX_EPOCH), Some(expiry));
}

#[test]
fn a_seeded_two_hundred_event_commit_sequence_matches_full_wakeups() {
    let (base, owner, bot, chat) = vault_state();
    let work = Id::new();
    let mut expected = base.clone();
    expected
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            owner,
            standing_work(work, bot, chat, owner, "daily"),
            4,
        ))
        .unwrap();
    let mut actual = expected.clone();
    let mut wakeup = WakeupState::from_state(&expected);
    let mut seed = 0x5eed_u64;
    let mut clock = 1_000_000_i64;
    let mut takeover = Id::new();
    let mut question = Id::new();

    for (seq, index) in (5_i64..205).zip(0..200) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let cycle = index / 25;
        let step = index % 25;
        let event = match step {
            0 => {
                let run = Id::new();
                let scheduled = expected.standing_work[&work].next_due.unwrap();
                let mut data = run_data(chat, bot, run);
                data["origin"] = serde_json::json!("standing_work");
                data["standing_work"] = serde_json::json!(work);
                data["standing_scheduled_at"] = serde_json::json!(scheduled);
                acted_event(EventKind::RunQueued, Author::Bot(bot), owner, data, seq)
            }
            1 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Queued)
                    .unwrap()
                    .id;
                let scheduled = expected.runs[&run].standing_scheduled_at.unwrap();
                acted_event(
                    EventKind::StandingWorkFired,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "work": work,
                        "scheduled_at": scheduled,
                        "outcome": StandingOutcome::Started { run, check: None },
                    }),
                    seq,
                )
            }
            2 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Queued)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            3 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                let approval = Id::new();
                let mut data = approval_requested(
                    chat,
                    bot,
                    expected.bots[&bot].computer,
                    owner,
                    run,
                    approval,
                );
                data["expires_at"] =
                    serde_json::json!(Timestamp::from_microseconds(clock + 5_000_000).unwrap());
                acted_event(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    owner,
                    data,
                    seq,
                )
            }
            4 => {
                let approval = expected.approvals.last().unwrap().approval;
                let run = expected.approvals.last().unwrap().run;
                acted_event(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    owner,
                    approval_decided(run, approval, true, owner),
                    seq,
                )
            }
            5 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                let request = Id::new();
                let mut data = vault_requested(
                    request,
                    run,
                    chat,
                    bot,
                    owner,
                    &format!("cycle-{cycle}-{}", seed % 997),
                    None,
                );
                data["expires_at"] =
                    serde_json::json!(Timestamp::from_microseconds(clock + 5_000_000).unwrap());
                acted_event(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    owner,
                    data,
                    seq,
                )
            }
            6 => {
                let request = expected
                    .vault_requests
                    .values()
                    .find(|request| request.pending())
                    .unwrap()
                    .request;
                let name = expected.vault_requests[&request].name.clone();
                acted_event(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    owner,
                    vault_saved(request, owner, &name, VaultBots::All, Some(request), None),
                    seq,
                )
            }
            7 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::VaultAnswered,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "step": 1,
                        "call": "call-1",
                        "answer": format!("saved {}", seed % 13),
                    }),
                    seq,
                )
            }
            8 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                question = Id::new();
                acted_event(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "message": question,
                        "chat": chat,
                        "text": format!("Continue {cycle}?"),
                        "run": run,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": format!("Continue {cycle}?")},
                        },
                    }),
                    seq,
                )
            }
            9 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                let mut data = serde_json::json!({
                    "question": question,
                    "message": question,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-1",
                    "input": {"text": format!("Continue {cycle}?")},
                });
                data["expires_at"] =
                    serde_json::json!(Timestamp::from_microseconds(clock + 5_000_000).unwrap());
                acted_event(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    owner,
                    data,
                    seq,
                )
            }
            10 => {
                let view = &expected.questions[&question];
                acted_event(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    owner,
                    serde_json::json!({
                        "question": question,
                        "run": view.run,
                        "user": owner,
                        "message": null,
                        "decision": {"kind": "skipped"},
                    }),
                    seq,
                )
            }
            11 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.standing_work == Some(work) && run.status == RunStatus::Running)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    owner,
                    run_finished(run, "succeeded"),
                    seq,
                )
            }
            12 => acted_event(
                EventKind::StandingWorkUpdated,
                Author::Bot(bot),
                owner,
                serde_json::json!({"work": work, "paused": true}),
                seq,
            ),
            13 => acted_event(
                EventKind::StandingWorkUpdated,
                Author::Bot(bot),
                owner,
                serde_json::json!({"work": work, "paused": false}),
                seq,
            ),
            14 => event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("message {cycle} {}", seed % 997),
                }),
                seq,
            ),
            15 => {
                let run = Id::new();
                acted_event(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            16 => {
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.standing_work.is_none() && run.status == RunStatus::Queued)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            17 => {
                takeover = Id::new();
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.standing_work.is_none() && run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunWaiting,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "reason": "takeover",
                        "text": "Take control, then give it back.",
                        "request": takeover,
                    }),
                    seq,
                )
            }
            18 => {
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Waiting)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunWaiting,
                    Author::User(owner),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "reason": "control",
                        "text": null,
                        "answer": "take_control",
                        "request": takeover,
                    }),
                    seq,
                )
            }
            19 => {
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Waiting)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunResumed,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "reason": "takeover_accepted",
                        "instruction": AFTER_CONTROL_NOTE,
                    }),
                    seq,
                )
            }
            20 => {
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.standing_work.is_none() && run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    owner,
                    run_finished(run, "succeeded"),
                    seq,
                )
            }
            21 => acted_event(
                EventKind::StandingWorkFired,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "scheduled_at": Timestamp::from_microseconds(clock).unwrap(),
                    "manual": true,
                    "outcome": StandingOutcome::Skipped {
                        reason: neha::record::StandingSkipReason::Throttled,
                    },
                }),
                seq,
            ),
            22 => acted_event(
                EventKind::StandingWorkFingerprint,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "fingerprint": format!("{:064x}", seed),
                }),
                seq,
            ),
            23 => acted_event(
                EventKind::StandingWorkUpdated,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "name": format!("daily {cycle} {}", seed % 101),
                }),
                seq,
            ),
            _ => event(
                EventKind::SpaceUpdated,
                Author::User(owner),
                serde_json::json!({
                    "welcome_bot": seed & 1 == 0,
                    "standing_work_paused": false,
                }),
                seq,
            ),
        };
        let mut event = event;
        event.seq = Seq::from_i64(seq).unwrap();
        event.at = Timestamp::from_microseconds(clock).unwrap();
        expected.apply(&event).unwrap();
        let base_seq = Seq::from_i64(seq - 1).unwrap();
        let plan =
            CommitPlan::build(&actual, base_seq, vec![event.clone()], &wakeup, event.at).unwrap();
        plan.apply(base_seq, &mut actual, &mut wakeup).unwrap();
        assert_eq!(actual, expected, "event {index} at {}", event.kind.as_str());
        for now in [
            Timestamp::UNIX_EPOCH,
            event.at,
            Timestamp::from_microseconds(clock + 24 * 60 * 60 * 1_000_000).unwrap(),
        ] {
            assert_wakeup_matches(&expected, &wakeup, now);
        }
        clock += 1_000_000;
    }
    let rebuilt = WakeupState::from_state(&expected);
    for now in [
        Timestamp::UNIX_EPOCH,
        Timestamp::from_microseconds(clock).unwrap(),
        Timestamp::from_microseconds(clock + 24 * 60 * 60 * 1_000_000).unwrap(),
    ] {
        assert_wakeup_matches(&expected, &rebuilt, now);
        assert_eq!(rebuilt.next_wakeup_at(now), wakeup.next_wakeup_at(now));
    }
}
