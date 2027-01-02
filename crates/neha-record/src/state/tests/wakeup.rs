//! WakeupState equivalence with the full State projection.
//!
//! The production command path creates Automation IDs with `Id::new()` and
//! relies on never reusing them. One test documents that the legacy reducer
//! accepts a synthetic remove/re-add while WakeupState does not promise
//! equivalence for that out-of-contract path.

use neha::record::{AutomationOutcome, GroupRole};
use neha::time::Timestamp;

use super::*;
use crate::commit::{CommitPlan, CommitPlanError};
use crate::state::WakeupState;

fn assert_wakeup_matches(state: &State, wakeup: &WakeupState, now: Timestamp) {
    assert_eq!(
        wakeup.next_wakeup_at(state, now),
        crate::state::schedule::next_wakeup_at(state, now),
        "wakeup differs at {now}"
    );
}

fn apply_commit(state: &mut ReplayState, wakeup: &mut WakeupState, event: Event) {
    apply_commit_replay(state, wakeup, event);
}

fn assert_wakeup_matches_replay(state: &ReplayState, wakeup: &WakeupState, now: Timestamp) {
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), now),
        crate::state::schedule::next_wakeup_at_with_cold(state.hot(), state.cold(), now),
        "wakeup differs at {now}"
    );
}

fn apply_commit_replay(state: &mut ReplayState, wakeup: &mut WakeupState, event: Event) {
    let base_seq = Seq::from_i64(event.seq.as_i64() - 1).unwrap();
    let mut planned = state.clone();
    let snapshot = state.cold_snapshot();
    let plan = CommitPlan::build_with_snapshot(
        state.hot(),
        base_seq,
        vec![event.clone()],
        wakeup,
        event.at,
        Some(snapshot),
    )
    .unwrap();
    let cold_delta = plan.cold_delta().clone();
    plan.apply(base_seq, &mut planned, wakeup).unwrap();
    planned.apply_cold_delta(&cold_delta, event.seq);
    state.apply(&event).unwrap();
    assert_eq!(planned, *state);
    assert_wakeup_matches_replay(state, wakeup, event.at);
}

fn automation(work: Id, bot: Id, conversation: Id, creator: Id, name: &str) -> serde_json::Value {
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

fn manual_firing(work: Id, bot: Id, owner: Id, at: Timestamp, seq: i64) -> Event {
    let mut event = acted_event(
        EventKind::AutomationFired,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "work": work,
            "scheduled_at": at,
            "manual": true,
            "outcome": AutomationOutcome::Skipped {
                reason: neha::record::AutomationSkipReason::Throttled,
                detail: None,
            },
        }),
        seq,
    );
    event.at = at;
    event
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
            EventKind::AutomationAdded,
            Author::Bot(bot),
            member,
            automation(work, bot, group, member, "daily"),
            5,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_wakeup_matches(state.hot(), &wakeup, Timestamp::UNIX_EPOCH);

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
        wakeup
            .apply_event(&event, state.hot(), state.cold())
            .unwrap();
        assert_wakeup_matches(state.hot(), &wakeup, event.at);
    }
    assert!(state.automation[&work].paused);
    assert_eq!(state.groups[&group].everyone, None);
    assert_eq!(
        state.group_role(group, owner),
        Some(GroupRole::Manage),
        "the Group Owner still holds the implicit role"
    );
}

#[test]
fn user_removal_drops_private_expiries_but_keeps_group_history() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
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
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let removed = event(
        EventKind::UserRemoved,
        Author::User(member),
        serde_json::json!({"user": member, "owner": owner}),
        14,
    );
    apply_commit_replay(&mut state, &mut wakeup, removed);
    assert!(!state.runs.contains_key(&private_run));
    assert!(state.runs.contains_key(&group_run));
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(group_expiry)
    );
}

#[test]
fn a_legacy_run_without_chat_metadata_survives_user_removal() {
    let (mut state, owner, bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut state, member, 1);
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let run = Id::new();
    let unknown_chat = Id::new();
    let started = acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        member,
        run_data(unknown_chat, bot, run),
        2,
    );
    state.apply(&started).unwrap();
    wakeup
        .apply_event(&started, state.hot(), state.cold())
        .unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);

    let removed = event(
        EventKind::UserRemoved,
        Author::User(member),
        serde_json::json!({"user": member, "owner": owner}),
        3,
    );
    apply_commit(&mut state, &mut wakeup, removed);
    assert!(state.runs.contains_key(&run));
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);
}

#[test]
fn a_legacy_run_without_chat_metadata_matches_bot_deletion() {
    let (mut state, owner, bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut state, member, 1);
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let run = Id::new();
    let unknown_chat = Id::new();
    let started = acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        member,
        run_data(unknown_chat, bot, run),
        2,
    );
    state.apply(&started).unwrap();
    wakeup
        .apply_event(&started, state.hot(), state.cold())
        .unwrap();

    let deleted = event(
        EventKind::BotDeleted,
        Author::User(owner),
        serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        3,
    );
    let before = state.clone();
    let direct_error = state.apply(&deleted).unwrap_err();
    assert_eq!(state, before);
    assert_eq!(
        CommitPlan::build_with_snapshot(
            before.hot(),
            Seq::from_i64(2).unwrap(),
            vec![deleted],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(before.cold_snapshot()),
        ),
        Err(CommitPlanError::Event {
            kind: EventKind::BotDeleted,
            seq: Seq::from_i64(3).unwrap(),
            message: direct_error,
        })
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);

    apply_commit(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            member,
            run_finished(run, "succeeded"),
            3,
        ),
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);
    apply_commit(
        &mut state,
        &mut wakeup,
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            4,
        ),
    );
    assert!(!state.bots.contains_key(&bot));
    assert!(!state.runs.contains_key(&run));
}

#[test]
fn bot_deletion_removes_a_foreign_bot_run_from_its_known_private_chat() {
    let (mut state, owner, bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut state, member, 1);
    let deleted_bot = a_bot(&mut state, owner, 2);
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": deleted_bot, "access": {"kind": "everyone"}}),
            4,
        ))
        .unwrap();
    let private_chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            chat_created(private_chat, member, deleted_bot),
            5,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let run = Id::new();
    let started = acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        member,
        run_data(private_chat, bot, run),
        6,
    );
    state.apply(&started).unwrap();
    wakeup
        .apply_event(&started, state.hot(), state.cold())
        .unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);

    apply_commit(
        &mut state,
        &mut wakeup,
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({
                "bot": deleted_bot,
                "deleted_by": owner,
                "groups": [],
            }),
            7,
        ),
    );
    assert!(!state.chats.contains_key(&private_chat));
    assert!(!state.runs.contains_key(&run));
}

#[test]
fn a_late_decision_can_revive_a_terminal_run_without_losing_later_expiries() {
    let (mut state, owner, bot, chat) = replay_vault_state();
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
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let decided = acted_event(
        EventKind::ApprovalDecided,
        Author::User(owner),
        owner,
        approval_decided(run, first, true, owner),
        8,
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);
    apply_commit_replay(&mut state, &mut wakeup, decided);
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);

    let takeover = Id::new();
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Take control, then give it back.",
                "request": takeover,
            }),
            9,
        ),
    );
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Take control, then give it back.",
                "answer": "not_now",
                "request": takeover,
            }),
            10,
        ),
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request_declined",
                "instruction": CONTROL_REQUEST_DECLINED_NOTE,
            }),
            11,
        ),
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);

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
        12,
    );
    apply_commit_replay(&mut state, &mut wakeup, requested);
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(expiry)
    );
}

#[test]
fn a_late_vault_save_revives_the_run_and_allows_a_wait() {
    let (state, owner, bot, chat) = vault_state();
    let mut state = state;
    let run = Id::new();
    let request = Id::new();
    start_run(&mut state, bot, owner, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "attended", None),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            6,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(&state, state.cold()).unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);

    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "attended",
                VaultBots::All,
                Some(request),
                None,
            ),
            7,
        ),
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Running);
    assert_eq!(state.runs[&run].vault_request, None);

    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Take control, then give it back.",
                "request": Id::new(),
            }),
            8,
        ),
    );
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "saved",
            }),
            9,
        ),
    );
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn an_active_vault_answer_clears_request_metadata_without_an_expiry() {
    let (state, owner, bot, chat) = vault_state();
    let mut state = state;
    let run = Id::new();
    let request = Id::new();
    start_run(&mut state, bot, owner, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "attended", None),
            5,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(&state, state.cold()).unwrap();
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "attended",
                VaultBots::All,
                Some(request),
                None,
            ),
            6,
        ),
    );
    assert_eq!(state.runs[&run].vault_request, Some(request));
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Take control, then give it back.",
                "request": Id::new(),
            }),
            7,
        ),
    );
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "saved",
            }),
            8,
        ),
    );
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn a_denied_late_approval_keeps_the_run_terminal_and_rejects_a_wait() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    let approval = Id::new();
    start_run(&mut state, bot, owner, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            approval_requested(chat, bot, state.bots[&bot].computer, owner, run, approval),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            6,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(run, approval, false, owner),
            7,
        ),
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);

    let waiting = acted_event(
        EventKind::RunWaiting,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "reason": "control_request",
            "text": "Too late.",
            "request": Id::new(),
        }),
        8,
    );
    let before = state.clone();
    let direct_error = state.apply(&waiting).unwrap_err();
    assert_eq!(state, before);
    assert_eq!(
        CommitPlan::build_with_snapshot(
            before.hot(),
            Seq::from_i64(7).unwrap(),
            vec![waiting],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(before.cold_snapshot()),
        ),
        Err(CommitPlanError::Event {
            kind: EventKind::RunWaiting,
            seq: Seq::from_i64(8).unwrap(),
            message: direct_error,
        })
    );
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);
}

#[test]
fn a_late_question_decision_cannot_revive_a_terminal_run() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let question = Id::new();
    start_run(&mut state, bot, owner, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": question,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": question,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "question",
                "input": {"text": "Continue?"},
            }),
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
    let wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);
    let decided = acted_event(
        EventKind::QuestionDecided,
        Author::User(owner),
        owner,
        serde_json::json!({
            "question": question,
            "run": run,
            "user": owner,
            "message": null,
            "decision": {"kind": "skipped"},
        }),
        8,
    );
    let direct_error = state.clone().apply(&decided).unwrap_err();
    assert_eq!(
        CommitPlan::build_with_snapshot(
            state.hot(),
            Seq::from_i64(7).unwrap(),
            vec![decided],
            &wakeup,
            Timestamp::UNIX_EPOCH,
            Some(state.cold_snapshot()),
        ),
        Err(CommitPlanError::Event {
            kind: EventKind::QuestionDecided,
            seq: Seq::from_i64(8).unwrap(),
            message: direct_error,
        })
    );
}

#[test]
fn paused_and_done_work_bound_manual_occurrences_and_resume_equivalently() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let recurring = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(recurring, bot, chat, owner, "recurring"),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            owner,
            serde_json::json!({"work": recurring, "paused": true}),
            5,
        ))
        .unwrap();

    let one_time = Id::new();
    let due = Timestamp::from_microseconds(1_000_000).unwrap();
    let mut data = automation(one_time, bot, chat, owner, "once");
    data["trigger"] = serde_json::json!({"kind": "schedule", "at": due});
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            data,
            6,
        ))
        .unwrap();
    let run = Id::new();
    let mut queued = run_data(chat, bot, run);
    queued["origin"] = serde_json::json!("automation");
    queued["automation"] = serde_json::json!(one_time);
    queued["automation_scheduled_at"] = serde_json::json!(due);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            queued,
            7,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::AutomationFired,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": one_time,
                "scheduled_at": due,
                "outcome": AutomationOutcome::Started { run, check: None },
            }),
            8,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            9,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            10,
        ))
        .unwrap();
    let active = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(active, bot, chat, owner, "active"),
            11,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert!(state.automation[&one_time].done);

    // The full equivalence check walks every handled occurrence of a schedule,
    // so running it after all 3,000 firings is quadratic. Sample it at the
    // start, periodically, and once at the end; the cheap bound check still
    // runs after every firing.
    let mut last_at = Timestamp::UNIX_EPOCH;
    let mut seq = 12_i64;
    for index in 0..1_000_i64 {
        let clock = 300_000_000 + index * 300_000_000;
        for work in [active, recurring, one_time] {
            let mut event = acted_event(
                EventKind::AutomationFired,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "scheduled_at": Timestamp::from_microseconds(clock).unwrap(),
                    "manual": true,
                    "outcome": AutomationOutcome::Skipped {
                        reason: neha::record::AutomationSkipReason::Throttled,
                        detail: None,
                    },
                }),
                seq,
            );
            event.at = Timestamp::from_microseconds(clock).unwrap();
            state.apply(&event).unwrap();
            wakeup
                .apply_event(&event, state.hot(), state.cold())
                .unwrap();
            assert!(wakeup.occurrence_count(work) <= 1);
            if index < 5 || index % 20 == 0 {
                assert_wakeup_matches_replay(&state, &wakeup, event.at);
            }
            last_at = event.at;
            seq += 1;
        }
    }
    assert_wakeup_matches_replay(&state, &wakeup, last_at);
    assert_eq!(wakeup.occurrence_count(active), 1);
    assert_eq!(wakeup.occurrence_count(recurring), 0);
    assert_eq!(wakeup.occurrence_count(one_time), 0);

    let mut resumed = acted_event(
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        owner,
        serde_json::json!({"work": recurring, "paused": false}),
        seq,
    );
    let clock = 300_000_000 + 1_000 * 300_000_000;
    resumed.at = Timestamp::from_microseconds(clock).unwrap();
    state.apply(&resumed).unwrap();
    wakeup
        .apply_event(&resumed, state.hot(), state.cold())
        .unwrap();
    assert_eq!(wakeup.occurrence_count(recurring), 0);
    assert_wakeup_matches_replay(&state, &wakeup, resumed.at);
}

#[test]
fn non_aligned_and_mixed_manual_occurrences_do_not_consume_capacity() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(work, bot, chat, owner, "manual"),
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    for (index, seq) in (0..1_000_i64).zip(5_i64..) {
        let at = if index % 2 == 0 {
            (index + 1) * 1_000_000
        } else {
            300_000_000 + (index / 2) * 300_000_000
        };
        let event = manual_firing(
            work,
            bot,
            owner,
            Timestamp::from_microseconds(at).unwrap(),
            seq,
        );
        state.apply(&event).unwrap();
        wakeup
            .apply_event(&event, state.hot(), state.cold())
            .unwrap();
        assert_wakeup_matches_replay(&state, &wakeup, event.at);
    }
    assert_eq!(wakeup.occurrence_count(work), 1);
}

#[test]
fn reachable_interval_capacity_rejects_without_changing_the_base() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(work, bot, chat, owner, "capacity"),
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    for index in 0..256_i64 {
        let event = manual_firing(
            work,
            bot,
            owner,
            Timestamp::from_microseconds(300_000_000 + index * 600_000_000).unwrap(),
            5 + index,
        );
        state.apply(&event).unwrap();
        wakeup
            .apply_event(&event, state.hot(), state.cold())
            .unwrap();
    }
    assert_eq!(wakeup.occurrence_count(work), 256);
    let overflow = manual_firing(
        work,
        bot,
        owner,
        Timestamp::from_microseconds(300_000_000 + 256 * 600_000_000).unwrap(),
        261,
    );
    let before = state.clone();
    assert_eq!(
        CommitPlan::build(
            &before,
            Seq::from_i64(260).unwrap(),
            vec![overflow],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        ),
        Err(CommitPlanError::Wakeup {
            kind: EventKind::AutomationFired,
            seq: Seq::from_i64(261).unwrap(),
            message: "Automation occurrence metadata exceeds its bounded interval capacity"
                .to_owned(),
        })
    );
    assert_eq!(state, before);
    assert_eq!(wakeup.occurrence_count(work), 256);
}

#[test]
fn a_quiet_run_queued_before_its_work_is_backfilled_on_add() {
    let (mut state, owner, bot, chat) = vault_state();
    let work = Id::new();
    let run = Id::new();
    let due = Timestamp::from_microseconds(300_000_000).unwrap();
    let mut queued = run_data(chat, bot, run);
    queued["origin"] = serde_json::json!("automation");
    queued["automation"] = serde_json::json!(work);
    queued["automation_scheduled_at"] = serde_json::json!(due);
    queued["quiet"] = serde_json::json!(true);
    let queued = acted_event(EventKind::RunQueued, Author::Bot(bot), owner, queued, 4);
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    state.apply(&queued).unwrap();
    wakeup
        .apply_event(&queued, state.hot(), state.cold())
        .unwrap();
    let added = acted_event(
        EventKind::AutomationAdded,
        Author::Bot(bot),
        owner,
        automation(work, bot, chat, owner, "backfill"),
        5,
    );
    apply_commit(&mut state, &mut wakeup, added);
    assert_eq!(wakeup.occurrence_count(work), 1);
    assert_wakeup_matches(state.hot(), &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(Timestamp::from_microseconds(600_000_000).unwrap())
    );
}

#[test]
fn a_terminal_quiet_run_queued_before_its_work_is_backfilled_on_add() {
    let (mut state, owner, bot, chat) = vault_state();
    let work = Id::new();
    let run = Id::new();
    let due = Timestamp::from_microseconds(300_000_000).unwrap();
    let mut queued = run_data(chat, bot, run);
    queued["origin"] = serde_json::json!("automation");
    queued["automation"] = serde_json::json!(work);
    queued["automation_scheduled_at"] = serde_json::json!(due);
    queued["quiet"] = serde_json::json!(true);
    let queued = acted_event(EventKind::RunQueued, Author::Bot(bot), owner, queued, 4);
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    state.apply(&queued).unwrap();
    wakeup
        .apply_event(&queued, state.hot(), state.cold())
        .unwrap();
    assert_eq!(wakeup.orphan_quiet_count(), 1);

    let finished = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        run_finished(run, "succeeded"),
        5,
    );
    state.apply(&finished).unwrap();
    wakeup
        .apply_event(&finished, state.hot(), state.cold())
        .unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Succeeded);
    assert_eq!(wakeup.orphan_quiet_count(), 1);

    let added = acted_event(
        EventKind::AutomationAdded,
        Author::Bot(bot),
        owner,
        automation(work, bot, chat, owner, "backfill-terminal"),
        6,
    );
    apply_commit(&mut state, &mut wakeup, added);
    assert_eq!(wakeup.orphan_quiet_count(), 0);
    assert_eq!(wakeup.occurrence_count(work), 1);
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(Timestamp::from_microseconds(600_000_000).unwrap())
    );
}

#[test]
fn pausing_keeps_future_quiet_occurrences_for_an_unchanged_resume_due() {
    let (mut state, owner, bot, chat) = vault_state();
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(work, bot, chat, owner, "pause-resume"),
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let run = Id::new();
    let due = Timestamp::from_microseconds(300_000_000).unwrap();
    let mut queued = run_data(chat, bot, run);
    queued["origin"] = serde_json::json!("automation");
    queued["automation"] = serde_json::json!(work);
    queued["automation_scheduled_at"] = serde_json::json!(due);
    queued["quiet"] = serde_json::json!(true);
    let queued = acted_event(EventKind::RunQueued, Author::Bot(bot), owner, queued, 5);
    state.apply(&queued).unwrap();
    wakeup
        .apply_event(&queued, state.hot(), state.cold())
        .unwrap();
    for (seq, paused) in [(6, true), (7, false)] {
        let event = acted_event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            owner,
            serde_json::json!({"work": work, "paused": paused}),
            seq,
        );
        state.apply(&event).unwrap();
        wakeup
            .apply_event(&event, state.hot(), state.cold())
            .unwrap();
    }
    assert_eq!(wakeup.occurrence_count(work), 1);
    assert_wakeup_matches(state.hot(), &wakeup, Timestamp::UNIX_EPOCH);
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(Timestamp::from_microseconds(600_000_000).unwrap())
    );
}

#[test]
fn synthetic_automation_id_reuse_is_outside_the_cache_contract() {
    let (mut state, owner, bot, chat) = vault_state();
    let work = Id::new();
    let data = automation(work, bot, chat, owner, "single-use");
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let removed = acted_event(
        EventKind::AutomationRemoved,
        Author::Bot(bot),
        owner,
        serde_json::json!({"work": work}),
        5,
    );
    state.apply(&removed).unwrap();
    wakeup
        .apply_event(&removed, state.hot(), state.cold())
        .unwrap();

    let reused = acted_event(EventKind::AutomationAdded, Author::Bot(bot), owner, data, 6);
    state.apply(&reused).unwrap();
    assert!(
        state.automation.contains_key(&work),
        "the legacy reducer itself checks only current existence"
    );
    // Production never reuses an Automation ID. The legacy reducer accepts
    // this synthetic path, but WakeupState intentionally does not preserve the
    // removed work's unbounded history or claim runtime reuse detection.
    wakeup
        .apply_event(&reused, state.hot(), state.cold())
        .unwrap();
    assert_eq!(wakeup.occurrence_count(work), 0);
}

#[test]
fn a_seeded_two_hundred_event_commit_sequence_matches_full_wakeups() {
    let (base, owner, bot, chat) = vault_state();
    let mut expected = base;
    let work = Id::new();
    expected
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(work, bot, chat, owner, "daily"),
            4,
        ))
        .unwrap();
    let mut actual = expected.clone();
    let mut wakeup = WakeupState::from_state(&expected, expected.cold()).unwrap();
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
                let scheduled = expected.automation[&work].next_due.unwrap();
                let mut data = run_data(chat, bot, run);
                data["origin"] = serde_json::json!("automation");
                data["automation"] = serde_json::json!(work);
                data["automation_scheduled_at"] = serde_json::json!(scheduled);
                acted_event(EventKind::RunQueued, Author::Bot(bot), owner, data, seq)
            }
            1 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
                    .unwrap()
                    .id;
                let scheduled = expected.runs[&run].automation_scheduled_at.unwrap();
                acted_event(
                    EventKind::AutomationFired,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "work": work,
                        "scheduled_at": scheduled,
                        "outcome": AutomationOutcome::Started { run, check: None },
                    }),
                    seq,
                )
            }
            2 => {
                let run = expected
                    .runs
                    .values()
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                let (approval, run) = expected
                    .cold()
                    .approvals_iter()
                    .filter(|approval| approval.decided.is_none())
                    .max_by_key(|approval| approval.seq)
                    .map(|approval| (approval.approval, approval.run))
                    .expect("the cycle requested an approval");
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                    .cold()
                    .vault_requests_iter()
                    .find(|request| request.pending())
                    .unwrap()
                    .request;
                let name = expected
                    .cold()
                    .vault_request_value(&request)
                    .unwrap()
                    .name
                    .clone();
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                    .find(|run| run.automation == Some(work) && run.status == RunStatus::Running)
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
                EventKind::AutomationUpdated,
                Author::Bot(bot),
                owner,
                serde_json::json!({"work": work, "paused": true}),
                seq,
            ),
            13 => acted_event(
                EventKind::AutomationUpdated,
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
                    .filter(|run| run.automation.is_none() && run.status == RunStatus::Queued)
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
                    .filter(|run| run.automation.is_none() && run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunWaiting,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "run": run,
                        "reason": "control_request",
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
                        "reason": "control_request_accepted",
                        "instruction": AFTER_CONTROL_NOTE,
                    }),
                    seq,
                )
            }
            20 => {
                let run = expected
                    .runs
                    .values()
                    .filter(|run| run.automation.is_none() && run.status == RunStatus::Running)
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
                EventKind::AutomationFired,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "scheduled_at": Timestamp::from_microseconds(clock).unwrap(),
                    "manual": true,
                    "outcome": AutomationOutcome::Skipped {
                        reason: neha::record::AutomationSkipReason::Throttled,
                        detail: None,
                    },
                }),
                seq,
            ),
            22 => acted_event(
                EventKind::AutomationFingerprint,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "work": work,
                    "fingerprint": format!("{:064x}", seed),
                }),
                seq,
            ),
            23 => acted_event(
                EventKind::AutomationUpdated,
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
                    "automations_paused": false,
                }),
                seq,
            ),
        };
        let mut event = event;
        event.seq = Seq::from_i64(seq).unwrap();
        event.at = Timestamp::from_microseconds(clock).unwrap();
        expected.apply(&event).unwrap();
        let base_seq = Seq::from_i64(seq - 1).unwrap();
        let snapshot = actual.cold_snapshot();
        let plan = CommitPlan::build_with_snapshot(
            actual.hot(),
            base_seq,
            vec![event.clone()],
            &wakeup,
            event.at,
            Some(snapshot),
        )
        .unwrap();
        let cold_delta = plan.cold_delta().clone();
        plan.apply(base_seq, &mut actual, &mut wakeup).unwrap();
        actual.apply_cold_delta(&cold_delta, event.seq);
        assert_eq!(actual, expected, "event {index} at {}", event.kind.as_str());
        for now in [
            Timestamp::UNIX_EPOCH,
            event.at,
            Timestamp::from_microseconds(clock + 24 * 60 * 60 * 1_000_000).unwrap(),
        ] {
            assert_wakeup_matches_replay(&expected, &wakeup, now);
        }
        clock += 1_000_000;
    }
    let rebuilt = WakeupState::from_state(&expected, expected.cold()).unwrap();
    for now in [
        Timestamp::UNIX_EPOCH,
        Timestamp::from_microseconds(clock).unwrap(),
        Timestamp::from_microseconds(clock + 24 * 60 * 60 * 1_000_000).unwrap(),
    ] {
        assert_wakeup_matches_replay(&expected, &rebuilt, now);
        assert_eq!(
            rebuilt.next_wakeup_at(expected.hot(), now),
            wakeup.next_wakeup_at(expected.hot(), now)
        );
    }
}

#[test]
fn next_automation_wake_omits_expiries_and_matches_standing_schedule() {
    let (mut state, owner, bot, private_chat) = replay_vault_state();
    let work = Id::new();
    let work_payload = automation(work, bot, private_chat, owner, "Check");
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            work_payload,
            1,
        ))
        .unwrap();
    let expected_standing = WakeupState::from_state(state.hot(), state.cold())
        .unwrap()
        .next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH)
        .expect("standing schedule has a next wakeup");
    let run = Id::new();
    start_run(&mut state, bot, owner, private_chat, run, 2);
    let earlier_expiry =
        Timestamp::from_microseconds(expected_standing.as_microseconds() - 10_000_000).unwrap();
    let approval = Id::new();
    let mut requested = approval_requested(
        private_chat,
        bot,
        state.bots[&bot].computer,
        owner,
        run,
        approval,
    );
    requested["expires_at"] = serde_json::json!(earlier_expiry);
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            requested,
            4,
        ))
        .unwrap();
    let wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_eq!(
        wakeup.next_wakeup_at(state.hot(), Timestamp::UNIX_EPOCH),
        Some(earlier_expiry),
        "global wakeup includes the earlier Approval expiry"
    );
    assert_eq!(
        wakeup.next_automation_wake(state.hot(), Timestamp::UNIX_EPOCH),
        Some(expected_standing),
        "standing wakeup omits Approval expiries and keeps the Standing schedule"
    );
}

#[test]
fn affects_event_matches_every_event_kind_exhaustively_and_non_wakeup_plans_skip_wakeup_mutation() {
    // Exhaustive match over every EventKind with no wildcard: adding a new
    // EventKind forces explicit wakeup and occurrence-cache classification here.
    for &kind in EventKind::ALL {
        let (expected_durable_wakeup, expected_cache_mutation) = match kind {
            EventKind::SpaceUpdated
            | EventKind::AutomationAdded
            | EventKind::AutomationUpdated
            | EventKind::AutomationRemoved
            | EventKind::AutomationFired
            | EventKind::RunQueued
            | EventKind::RunWaiting
            | EventKind::RunResumed
            | EventKind::RunFinished
            | EventKind::BotDeleted
            | EventKind::BoardDeleted
            | EventKind::UserRemoved
            | EventKind::ApprovalRequested
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::VaultRequested
            | EventKind::VaultSaved
            | EventKind::VaultRequestGranted
            | EventKind::VaultDeclined
            | EventKind::VaultAnswered
            | EventKind::CredentialExpired => (true, true),
            EventKind::AutomationFingerprint
            | EventKind::AutomationAutoPaused
            | EventKind::AutomationStopped
            | EventKind::GroupDeleted
            | EventKind::GroupMemberRemoved
            | EventKind::GroupGrantRevoked
            | EventKind::QuestionRequested
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
            | EventKind::RunStarted => (true, false),
            EventKind::ChatCreated
            | EventKind::GroupCreated
            | EventKind::GroupGrantSet
            | EventKind::UserJoined
            | EventKind::UserUpdated
            | EventKind::UserTransferred
            | EventKind::InvitationChanged
            | EventKind::SpaceQuotasUpdated
            | EventKind::SpaceLimitsUpdated
            | EventKind::ProviderAdded
            | EventKind::ProviderUpdated
            | EventKind::ProviderModelsUpdated
            | EventKind::ProviderKeyReplaced
            | EventKind::ProviderRemoved
            | EventKind::BotCreated
            | EventKind::BotMoved
            | EventKind::BotUpdated
            | EventKind::BotRenamed
            | EventKind::BotAccessChanged
            | EventKind::ComputerCreated
            | EventKind::ComputerUpdated
            | EventKind::ComputerRenamed
            | EventKind::ComputerDeleted
            | EventKind::ComputerGrantAdded
            | EventKind::ComputerGrantRemoved
            | EventKind::LocalExecutionPolicySet
            | EventKind::ComputerAppGrantSet
            | EventKind::ComputerAppGrantRevoked
            | EventKind::ComputerAppForegroundPolicySet
            | EventKind::GroupMemberAdded
            | EventKind::GroupBotSubscriptionSet
            | EventKind::GroupStateChanged
            | EventKind::GroupBoardSet
            | EventKind::GroupCanvasSaved
            | EventKind::GroupUpdated
            | EventKind::GroupArchived
            | EventKind::ThreadArchived
            | EventKind::UserApprovalMode
            | EventKind::TaskCreated
            | EventKind::TaskUpdated
            | EventKind::TaskStateChanged
            | EventKind::BoardCreated
            | EventKind::BoardUpdated
            | EventKind::BoardGrantSet
            | EventKind::BoardGrantRevoked
            | EventKind::BoardArchived
            | EventKind::BoardCanvasSaved
            | EventKind::MessageAdded
            | EventKind::FileAdded
            | EventKind::FileDeleted
            | EventKind::PageCreated
            | EventKind::PageSaved
            | EventKind::PageRenamed
            | EventKind::PageAccessChanged
            | EventKind::PageDeleted
            | EventKind::PageTransferred
            | EventKind::PageArchived
            | EventKind::RunContext
            | EventKind::RunAccess
            | EventKind::RunStep
            | EventKind::ActionStarted
            | EventKind::ActionFinished
            | EventKind::RunReply
            | EventKind::RunSteered
            | EventKind::SubagentAnswered
            | EventKind::RuleAdded
            | EventKind::RuleRemoved
            | EventKind::SkillAdded
            | EventKind::SkillUpdated
            | EventKind::SkillRemoved
            | EventKind::BotSkillEnabled
            | EventKind::BotSkillDisabled
            | EventKind::McpServerAdded
            | EventKind::McpServerUpdated
            | EventKind::McpServerRemoved
            | EventKind::McpServerAuthRequired
            | EventKind::McpOAuthClientSet
            | EventKind::McpOAuthClientCleared
            | EventKind::BotMcpEnabled
            | EventKind::BotMcpDisabled
            | EventKind::PluginInstalled
            | EventKind::PluginUpdated
            | EventKind::PluginRemoved
            | EventKind::PluginEnabled
            | EventKind::PluginDisabled
            | EventKind::PluginReported
            | EventKind::MemoryAdded
            | EventKind::MemoryRemoved
            | EventKind::MemoryAnswered
            | EventKind::ChatCompacted
            | EventKind::RunPlanned
            | EventKind::PlanUpdated
            | EventKind::VaultRemoved
            | EventKind::VaultUsed
            | EventKind::VaultUpdated
            | EventKind::ScreenControl
            | EventKind::NotificationMuted
            | EventKind::SummonAdded
            | EventKind::SummonDismissed
            | EventKind::UserInFlightMode
            | EventKind::UserWebSearchSet
            | EventKind::UserPrimaryBotSet
            | EventKind::ApprovalExceptionAdded
            | EventKind::ApprovalExceptionRemoved
            | EventKind::ApprovalExceptionToggled
            | EventKind::LabsFlagSet
            | EventKind::PagePublicLinkEnabled
            | EventKind::PagePublicLinkRevoked
            | EventKind::BotTemplateLinkPublished
            | EventKind::BotTemplateLinkRevoked
            | EventKind::SpaceReviewModel => (false, false),
        };
        assert_eq!(
            crate::state::wakeup::event_affects_wakeup(kind),
            expected_durable_wakeup,
            "event_affects_wakeup mismatch for {kind:?}"
        );
        assert_eq!(
            WakeupState::affects_event(kind),
            expected_cache_mutation,
            "WakeupState::affects_event mismatch for {kind:?}"
        );
        // For every non-mutating kind, `apply_event` must return Ok(()) without
        // decoding or mutating WakeupState even on an empty payload.
        if !expected_cache_mutation {
            let mut wakeup = WakeupState::default();
            let probe = Event {
                seq: Seq::from_i64(1).unwrap(),
                kind,
                version: neha::record::KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author: Author::User(Id::new()),
                acting: None,
                command: None,
                data: serde_json::json!({}),
            };
            assert!(
                wakeup
                    .apply_event(
                        &probe,
                        &State::default(),
                        &crate::state::ColdStore::complete(),
                    )
                    .is_ok(),
                "non-mutating kind {kind:?} must short-circuit in apply_event"
            );
            assert_eq!(wakeup, WakeupState::default());
        }
    }

    // Verify a non-wakeup CommitPlan skips WakeupState mutation and preserves
    // the exact next_wakeup_at deadline.
    let (mut state, owner, bot, chat) = replay_vault_state();
    let due = Timestamp::from_microseconds(5_000_000).unwrap();
    let work = Id::new();
    let mut work_data = automation(work, bot, chat, owner, "once");
    work_data["trigger"] = serde_json::json!({"kind": "schedule", "at": due});
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            work_data,
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    let expected_before = wakeup.clone();
    let msg_event = event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": Id::new(), "chat": chat, "text": "hello"}),
        5,
    );
    let plan = CommitPlan::build(
        state.hot(),
        Seq::from_i64(4).unwrap(),
        vec![msg_event],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    assert!(!plan.wakeup_affected());
    assert_eq!(plan.next_wakeup_at(), Some(due));
    plan.apply(Seq::from_i64(4).unwrap(), &mut state, &mut wakeup)
        .unwrap();
    assert_eq!(wakeup, expected_before);

    // An ApprovalRequested event updates WakeupState's pending_expiries index
    // and computes the earlier expiry in CommitPlan.
    let run = Id::new();
    start_run(&mut state, bot, owner, chat, run, 6);
    let earlier_expiry = Timestamp::from_microseconds(2_000_000).unwrap();
    let approval = Id::new();
    let mut requested =
        approval_requested(chat, bot, state.bots[&bot].computer, owner, run, approval);
    requested["expires_at"] = serde_json::json!(earlier_expiry);
    let approval_event = acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        requested,
        8,
    );
    let snapshot = state.cold_snapshot();
    let mut planned = state.clone();
    let plan = CommitPlan::build_with_snapshot(
        state.hot(),
        Seq::from_i64(7).unwrap(),
        vec![approval_event.clone()],
        &wakeup,
        Timestamp::UNIX_EPOCH,
        Some(snapshot),
    )
    .unwrap();
    assert!(plan.wakeup_affected());
    assert_eq!(plan.next_wakeup_at(), Some(earlier_expiry));
    let cold_delta = plan.cold_delta().clone();
    plan.apply(Seq::from_i64(7).unwrap(), &mut planned, &mut wakeup)
        .unwrap();
    planned.apply_cold_delta(&cold_delta, approval_event.seq);
    state.apply(&approval_event).unwrap();
    assert_eq!(planned, state);
    assert_ne!(wakeup, expected_before);
    assert_wakeup_matches_replay(&state, &wakeup, Timestamp::UNIX_EPOCH);
}

#[test]
fn one_time_automation_fired_preserves_occurrence_until_done() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let work = Id::new();
    let due = Timestamp::from_microseconds(300_000_000).unwrap();
    let before_due = Timestamp::from_microseconds(100_000_000).unwrap();
    let mut work_data = automation(work, bot, chat, owner, "once");
    work_data["trigger"] = serde_json::json!({"kind": "schedule", "at": due});
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            work_data,
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_eq!(wakeup.next_wakeup_at(state.hot(), before_due), Some(due));

    let run = Id::new();
    let mut queued = run_data(chat, bot, run);
    queued["origin"] = serde_json::json!("automation");
    queued["automation"] = serde_json::json!(work);
    queued["automation_scheduled_at"] = serde_json::json!(due);
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(EventKind::RunQueued, Author::Bot(bot), owner, queued, 5),
    );
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::AutomationFired,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": work,
                "scheduled_at": due,
                "outcome": AutomationOutcome::Started { run, check: None },
            }),
            6,
        ),
    );
    assert!(!state.automation[&work].done);
    assert_eq!(state.automation[&work].next_due, None);
    assert_eq!(wakeup.occurrence_count(work), 1);
    assert_eq!(
        wakeup,
        WakeupState::from_state(state.hot(), state.cold()).unwrap()
    );

    // Start the run so no queued stale-run deadline obscures the schedule check.
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            7,
        ),
    );

    // Resuming the work before `due` recomputes `next_due = Some(due)` while
    // `!work.done`; WakeupState must still treat `due` as handled and match
    // `automation::next_wakeup_at` (None).
    let mut unpause_work = acted_event(
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        owner,
        serde_json::json!({"work": work, "paused": false}),
        8,
    );
    unpause_work.at = before_due;
    apply_commit_replay(&mut state, &mut wakeup, unpause_work);
    assert_eq!(state.automation[&work].next_due, Some(due));
    assert_eq!(wakeup.next_wakeup_at(state.hot(), before_due), None);
    assert_wakeup_matches_replay(&state, &wakeup, before_due);
    assert_eq!(
        wakeup,
        WakeupState::from_state(state.hot(), state.cold()).unwrap()
    );

    // Same invariant across a Space-wide automations_paused toggle before `due`.
    let mut pause_space = event(
        EventKind::SpaceUpdated,
        Author::User(owner),
        serde_json::json!({"welcome_bot": false, "automations_paused": true}),
        9,
    );
    pause_space.at = before_due;
    apply_commit_replay(&mut state, &mut wakeup, pause_space);
    let mut resume_space = event(
        EventKind::SpaceUpdated,
        Author::User(owner),
        serde_json::json!({"welcome_bot": false, "automations_paused": false}),
        10,
    );
    resume_space.at = before_due;
    apply_commit_replay(&mut state, &mut wakeup, resume_space);
    assert_eq!(state.automation[&work].next_due, Some(due));
    assert_eq!(wakeup.next_wakeup_at(state.hot(), before_due), None);
    assert_wakeup_matches_replay(&state, &wakeup, before_due);
    assert_eq!(
        wakeup,
        WakeupState::from_state(state.hot(), state.cold()).unwrap()
    );

    // Once the started Run finishes, the one-time work is `done` and its
    // occurrence metadata is pruned cleanly.
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            11,
        ),
    );
    assert!(state.automation[&work].done);
    assert_eq!(wakeup.occurrence_count(work), 0);
    assert_eq!(
        wakeup,
        WakeupState::from_state(state.hot(), state.cold()).unwrap()
    );
}

#[test]
fn paused_recurring_work_rebuilt_from_state_preserves_future_occurrences() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let work = Id::new();
    let future_due = Timestamp::from_microseconds(300_000_000).unwrap();
    let next_due = Timestamp::from_microseconds(600_000_000).unwrap();
    let before_due = Timestamp::from_microseconds(100_000_000).unwrap();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            automation(work, bot, chat, owner, "recurring"),
            4,
        ))
        .unwrap();
    let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();

    // Record a future throttled/manual firing at `future_due`, then pause.
    let mut fired = manual_firing(work, bot, owner, future_due, 5);
    fired.at = Timestamp::UNIX_EPOCH;
    apply_commit_replay(&mut state, &mut wakeup, fired);
    apply_commit_replay(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            owner,
            serde_json::json!({"work": work, "paused": true}),
            6,
        ),
    );
    assert!(state.automation[&work].paused);
    assert_eq!(state.automation[&work].next_due, None);

    // Cold reopen while paused rebuilds WakeupState from State/projections.
    let mut rebuilt = WakeupState::from_state(state.hot(), state.cold()).unwrap();
    assert_eq!(rebuilt.occurrence_count(work), 1);

    // Unpausing at `UNIX_EPOCH` recomputes `next_due = Some(future_due)`;
    // the rebuilt WakeupState must skip `future_due` and wake at `next_due`,
    // matching `automation::next_wakeup_at`.
    let resumed = acted_event(
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        owner,
        serde_json::json!({"work": work, "paused": false}),
        7,
    );
    apply_commit_replay(&mut state, &mut rebuilt, resumed);
    assert_eq!(
        rebuilt.next_wakeup_at(state.hot(), before_due),
        Some(next_due)
    );
    assert_wakeup_matches_replay(&state, &rebuilt, before_due);
}
