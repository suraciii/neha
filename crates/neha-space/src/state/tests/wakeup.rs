use neha::record::{GroupMemberRef, StandingOutcome, StandingSkipReason};

use super::*;
use crate::state::wakeup::WakeupState;

fn at(microseconds: i64) -> Timestamp {
    Timestamp::from_microseconds(microseconds).unwrap()
}

fn assert_parity(state: &State, wakeup: &WakeupState, now: Timestamp) {
    assert_eq!(
        wakeup.next_at(now),
        crate::standing::next_wakeup_at(state, now)
    );
}

fn apply_pair(state: &mut State, wakeup: &mut WakeupState, event: Event, now: Timestamp) {
    state.apply(&event).unwrap();
    wakeup.apply(&event).unwrap();
    assert_parity(state, wakeup, now);
}

fn standing_added(
    work: Id,
    bot: Id,
    conversation: Id,
    creator: Id,
    trigger: serde_json::Value,
    seq: i64,
) -> Event {
    acted_event(
        EventKind::StandingWorkAdded,
        Author::Bot(bot),
        creator,
        serde_json::json!({
            "work": work,
            "bot": bot,
            "conversation": conversation,
            "creator": creator,
            "name": "daily",
            "trigger": trigger,
            "prompt": "do it",
            "time_zone": "UTC"
        }),
        seq,
    )
}

fn standing_updated(work: Id, bot: Id, creator: Id, update: serde_json::Value, seq: i64) -> Event {
    let mut data = serde_json::json!({"work": work});
    data.as_object_mut()
        .unwrap()
        .extend(update.as_object().unwrap().clone());
    acted_event(
        EventKind::StandingWorkUpdated,
        Author::Bot(bot),
        creator,
        data,
        seq,
    )
}

fn standing_fired(
    work: Id,
    bot: Id,
    creator: Id,
    scheduled_at: Timestamp,
    manual: bool,
    outcome: StandingOutcome,
    seq: i64,
) -> Event {
    acted_event(
        EventKind::StandingWorkFired,
        Author::Bot(bot),
        creator,
        serde_json::json!({
            "work": work,
            "scheduled_at": scheduled_at,
            "manual": manual,
            "outcome": outcome
        }),
        seq,
    )
}

#[allow(clippy::too_many_arguments)]
fn queue_standing_run(
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    work: Id,
    scheduled_at: Timestamp,
    quiet: bool,
    seq: i64,
) -> Event {
    acted_event(
        EventKind::RunQueued,
        Author::Bot(bot),
        acting,
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
            "origin": "standing_work",
            "standing_work": work,
            "quiet": quiet,
            "standing_scheduled_at": scheduled_at
        }),
        seq,
    )
}

#[test]
fn standing_schedule_transitions_match_the_full_projection() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(100_000_000_000);
    let work = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({"kind": "schedule", "every_seconds": 300}),
            4,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(300_000_000)));

    apply_pair(
        &mut state,
        &mut wakeup,
        standing_updated(
            work,
            bot,
            owner,
            serde_json::json!({"trigger": {"kind": "schedule", "every_seconds": 600}}),
            5,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(600_000_000)));

    apply_pair(
        &mut state,
        &mut wakeup,
        standing_fired(
            work,
            bot,
            owner,
            at(600_000_000),
            false,
            StandingOutcome::Skipped {
                reason: StandingSkipReason::Throttled,
            },
            6,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(1_200_000_000)));

    let run = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        queue_standing_run(run, chat, bot, owner, work, at(0), false, 7),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_fired(
            work,
            bot,
            owner,
            at(0),
            true,
            StandingOutcome::Started { run, check: None },
            8,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(1_200_000_000)));

    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::StandingWorkAutoPaused,
            Author::Bot(bot),
            owner,
            serde_json::json!({"work": work, "failures": 5}),
            9,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    apply_pair(
        &mut state,
        &mut wakeup,
        standing_updated(work, bot, owner, serde_json::json!({"paused": false}), 10),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(1_200_000_000)));
}

#[test]
fn quiet_checks_hold_an_occurrence_until_its_firing_is_recorded() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(1_000_000_000);
    let work = Id::new();
    let run = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({
                "kind": "watch",
                "command": "true",
                "every_seconds": 300
            }),
            4,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        queue_standing_run(run, chat, bot, owner, work, at(300_000_000), true, 5),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(600_000_000)));

    apply_pair(
        &mut state,
        &mut wakeup,
        standing_fired(
            work,
            bot,
            owner,
            at(300_000_000),
            false,
            StandingOutcome::Checked { run },
            6,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            7,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(600_000_000)));
}

#[test]
fn a_terminal_quiet_check_keeps_its_slot_across_a_pause() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(1_000_000_000);
    let work = Id::new();
    let run = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({
                "kind": "watch",
                "command": "true",
                "every_seconds": 300
            }),
            4,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        queue_standing_run(run, chat, bot, owner, work, at(300_000_000), true, 5),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            6,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(600_000_000)));
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_updated(work, bot, owner, serde_json::json!({"paused": true}), 7),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_updated(work, bot, owner, serde_json::json!({"paused": false}), 8),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(600_000_000)));
}

#[test]
fn a_one_time_run_completes_its_work() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(100_000_000_000);
    let work = Id::new();
    let run = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({"kind": "schedule", "at": at(300_000_000)}),
            4,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        queue_standing_run(run, chat, bot, owner, work, at(300_000_000), false, 5),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_fired(
            work,
            bot,
            owner,
            at(300_000_000),
            false,
            StandingOutcome::Started { run, check: None },
            6,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "succeeded"),
            7,
        ),
        now,
    );
    assert!(state.standing_work[&work].done);
    assert_eq!(wakeup.next_at(now), None);
}

#[test]
fn pending_request_expiries_match_the_full_projection() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(0);
    let expires_at = at(1_000_000);
    let computer = state.bots[&bot].computer;

    let approval_run = Id::new();
    let approval = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, approval_run),
            4,
        ),
        now,
    );
    let mut requested = approval_requested(chat, bot, computer, owner, approval_run, approval);
    requested["expires_at"] = serde_json::json!(expires_at);
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, approval_run),
            5,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            requested,
            6,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(expires_at));
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::ApprovalExpired,
            Author::Bot(bot),
            owner,
            serde_json::json!({"approval": approval, "run": approval_run}),
            7,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    let vault_run = Id::new();
    let request = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, vault_run),
            8,
        ),
        now,
    );
    let mut requested = vault_requested(request, vault_run, chat, bot, owner, "wakeup-key", None);
    requested["expires_at"] = serde_json::json!(expires_at);
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            requested,
            9,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(expires_at));
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::CredentialExpired,
            Author::Bot(bot),
            owner,
            serde_json::json!({"request": request, "run": vault_run}),
            10,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    let question_run = Id::new();
    let question = Id::new();
    let message = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, question_run),
            11,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "Continue?",
                "run": question_run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"}
                }
            }),
            12,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": message,
                "run": question_run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-1",
                "input": {"text": "Continue?"},
                "expires_at": expires_at
            }),
            13,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(expires_at));
    apply_pair(
        &mut state,
        &mut wakeup,
        acted_event(
            EventKind::QuestionExpired,
            Author::Bot(bot),
            owner,
            serde_json::json!({"question": question, "run": question_run}),
            14,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);
}

#[test]
fn group_everyone_metadata_controls_work_cascades() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    let bot = a_bot(&mut state, owner, 3);
    let mut wakeup = WakeupState::capture(&state);
    let now = at(0);
    let group = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ),
        now,
    );
    for (seq, principal) in [
        (6, serde_json::json!({"kind": "user", "id": member})),
        (7, serde_json::json!({"kind": "bot", "id": bot})),
        (8, serde_json::json!({"kind": "everyone"})),
    ] {
        apply_pair(
            &mut state,
            &mut wakeup,
            event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({"group": group, "principal": principal, "role": "post"}),
                seq,
            ),
            now,
        );
    }
    let work = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            group,
            member,
            serde_json::json!({"kind": "schedule", "every_seconds": 300}),
            9,
        ),
        now,
    );
    let due = wakeup.next_at(now);
    assert!(due.is_some());

    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupMemberRemoved,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "removed_by": owner
            }),
            10,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), due);

    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot}
            }),
            11,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    apply_pair(
        &mut state,
        &mut wakeup,
        standing_updated(work, bot, member, serde_json::json!({"paused": false}), 12),
        now,
    );
    assert_eq!(wakeup.next_at(now), due);
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({"group": group, "principal": {"kind": "everyone"}}),
            13,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), due);
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
                "role": "post"
            }),
            14,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupMemberRemoved,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "removed_by": owner
            }),
            15,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);

    let members = state.groups[&group]
        .members
        .iter()
        .filter_map(|member| match member.member {
            GroupMemberRef::User { id } => Some(id),
            GroupMemberRef::Bot { .. } => None,
        })
        .collect::<Vec<_>>();
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": members,
                "was_public": false
            }),
            16,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);
}

#[test]
fn bot_deletion_removes_its_standing_work_from_the_wakeup() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(0);
    let work = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({"kind": "schedule", "every_seconds": 300}),
            4,
        ),
        now,
    );
    assert!(wakeup.next_at(now).is_some());
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            5,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);
}

#[test]
fn user_removal_drops_private_chat_run_wakeups() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ))
        .unwrap();
    a_user(&mut state, member, 2);
    let bot = a_bot(&mut state, owner, 3);
    let mut wakeup = WakeupState::capture(&state);
    let now = at(0);
    let owner_chat = Id::new();
    let member_chat = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            5,
        ),
        now,
    );
    for (seq, chat, user) in [(6, member_chat, member), (7, owner_chat, owner)] {
        apply_pair(
            &mut state,
            &mut wakeup,
            event(
                EventKind::ChatCreated,
                Author::User(user),
                serde_json::json!({"chat": chat, "owner": user, "bot": bot}),
                seq,
            ),
            now,
        );
    }
    let work = Id::new();
    let run = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            owner_chat,
            owner,
            serde_json::json!({"kind": "schedule", "at": at(300_000_000)}),
            8,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        queue_standing_run(
            run,
            member_chat,
            bot,
            member,
            work,
            at(300_000_000),
            false,
            9,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_fired(
            work,
            bot,
            owner,
            at(300_000_000),
            false,
            StandingOutcome::Started { run, check: None },
            10,
        ),
        now,
    );
    assert!(wakeup.next_at(now).is_some());
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            11,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), None);
}

#[test]
fn space_unpause_recomputes_the_due_cursor() {
    let (mut state, owner, bot, chat) = vault_state();
    let mut wakeup = WakeupState::capture(&state);
    let now = at(1_000_000_000);
    let work = Id::new();
    apply_pair(
        &mut state,
        &mut wakeup,
        standing_added(
            work,
            bot,
            chat,
            owner,
            serde_json::json!({"kind": "schedule", "every_seconds": 300}),
            4,
        ),
        now,
    );
    apply_pair(
        &mut state,
        &mut wakeup,
        event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({"welcome_bot": true, "standing_work_paused": true}),
            5,
        ),
        now,
    );
    assert_eq!(wakeup.next_at(now), Some(at(300_000_000)));

    let mut unpaused = event(
        EventKind::SpaceUpdated,
        Author::User(owner),
        serde_json::json!({"welcome_bot": true, "standing_work_paused": false}),
        6,
    );
    unpaused.at = at(600_000_000);
    apply_pair(&mut state, &mut wakeup, unpaused, now);
    assert_eq!(wakeup.next_at(now), Some(at(900_000_000)));
}

#[test]
fn wakeup_classification_includes_cascade_metadata() {
    for kind in [
        EventKind::ChatCreated,
        EventKind::GroupCreated,
        EventKind::GroupGrantSet,
        EventKind::GroupMemberRemoved,
        EventKind::GroupGrantRevoked,
        EventKind::UserRemoved,
    ] {
        assert!(
            WakeupState::affects(kind),
            "{kind:?} maintains wakeup metadata"
        );
    }
    for kind in [
        EventKind::MessageAdded,
        EventKind::PageSaved,
        EventKind::RunStep,
    ] {
        assert!(
            !WakeupState::affects(kind),
            "{kind:?} carries no wakeup metadata"
        );
    }
}
