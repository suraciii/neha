use neha::record::{StandingOutcome, StandingSkipReason};

use super::*;

#[test]
fn a_bot_unavailable_skip_keeps_the_due_time() {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let work = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, user, 1);
    bot_chat(&mut state, user, bot, chat, computer);
    let due = Timestamp::from_microseconds(300_000_000).unwrap();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": user,
                "name": "daily",
                "trigger": {"kind": "schedule", "every_seconds": 300},
                "prompt": "do it",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].next_due, Some(due));

    state
        .apply(&acted_event(
            EventKind::StandingWorkFired,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "scheduled_at": due,
                "manual": false,
                "outcome": {"kind": "skipped", "reason": "bot_unavailable"}
            }),
            5,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].next_due, Some(due));
    assert_eq!(
        state.standing_history(work, 20)[0].outcome,
        StandingOutcome::Skipped {
            reason: StandingSkipReason::BotUnavailable,
            detail: None,
        }
    );
}

#[test]
fn cold_wakeup_uses_the_database_clock_for_a_nearly_stale_run() {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let work = Id::new();
    let run = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, user, 1);
    bot_chat(&mut state, user, bot, chat, computer);
    let process_now = Timestamp::now();
    let pg_now = Timestamp::from_microseconds(process_now.as_microseconds() - 5_000_000).unwrap();
    let stale = Timestamp::from_microseconds(pg_now.as_microseconds() + 2_000_000).unwrap();
    let scheduled =
        Timestamp::from_microseconds(stale.as_microseconds() - 24 * 60 * 60 * 1_000_000).unwrap();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": user,
                "name": "once",
                "trigger": {"kind": "schedule", "at": scheduled},
                "prompt": "do it",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
                "settles_command": false,
                "origin": "standing_work",
                "standing_work": work,
                "quiet": true,
                "standing_scheduled_at": scheduled
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::StandingWorkFired,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "scheduled_at": scheduled,
                "outcome": StandingOutcome::Started { run, check: None }
            }),
            6,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].next_due, None);
    assert_eq!(
        crate::state::schedule::next_wakeup_at_including_overdue(&state, pg_now),
        Some(stale)
    );
    assert_eq!(
        crate::state::schedule::next_wakeup_at(&state, process_now),
        None
    );
}

#[test]
fn a_standing_prompt_remembers_the_user_who_last_wrote_it() {
    let creator = Id::new();
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let work = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, creator, 1);
    a_user(&mut state, owner, 2);
    bot_chat(&mut state, creator, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            creator,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": creator,
                "name": "daily",
                "trigger": {"kind": "schedule", "every_seconds": 300},
                "prompt": "create the report",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].prompt_author, Some(creator));

    // ANOTHER User may edit the work; authority follows the writer, so the
    // creator's older request no longer authorizes the new prompt.
    state
        .apply(&acted_event(
            EventKind::StandingWorkUpdated,
            Author::Bot(bot),
            owner,
            serde_json::json!({"work": work, "prompt": "owner edit"}),
            5,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].prompt_author, Some(owner));

    // The creator's own later edit restores their authority.
    state
        .apply(&acted_event(
            EventKind::StandingWorkUpdated,
            Author::Bot(bot),
            creator,
            serde_json::json!({"work": work, "prompt": "creator reset"}),
            6,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].prompt_author, Some(creator));
    assert_eq!(state.standing_work[&work].prompt, "creator reset");
}

/// Queues and starts one scheduled occurrence of a Standing Work.
fn start_scheduled_run(
    state: &mut ReplayState,
    (user, bot, chat, work): (Id, Id, Id, Id),
    run: Id,
    scheduled_at: Timestamp,
    seq: i64,
) {
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
                "settles_command": false,
                "origin": "standing_work",
                "standing_work": work,
                "quiet": false,
                "standing_scheduled_at": scheduled_at
            }),
            seq,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::StandingWorkFired,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "scheduled_at": scheduled_at,
                "outcome": StandingOutcome::Started { run, check: None }
            }),
            seq + 1,
        ))
        .unwrap();
}

#[test]
fn a_hosted_queue_busy_failure_does_not_count_against_standing_work() {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let work = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, user, 1);
    bot_chat(&mut state, user, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": user,
                "name": "daily",
                "trigger": {"kind": "schedule", "every_seconds": 300},
                "prompt": "do it",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();

    // An ordinary failure still counts and names the failed Run.
    let first = Id::new();
    start_scheduled_run(
        &mut state,
        (user, bot, chat, work),
        first,
        Timestamp::from_microseconds(300_000_000).unwrap(),
        5,
    );
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            user,
            serde_json::json!({"run": first, "status": "failed", "error": "boom"}),
            7,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].failures, 1);
    assert_eq!(state.standing_work[&work].last_failed_run, Some(first));

    // A Hosted Worker queue refusal is platform contention: it neither adds a
    // failure nor clears the previous failed Run.
    let busy = Id::new();
    start_scheduled_run(
        &mut state,
        (user, bot, chat, work),
        busy,
        Timestamp::from_microseconds(600_000_000).unwrap(),
        8,
    );
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "run": busy,
                "status": "failed",
                "error": neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL
            }),
            10,
        ))
        .unwrap();
    assert_eq!(
        state.standing_work[&work].failures, 1,
        "hosted queue contention counted as a Standing Work failure"
    );
    assert_eq!(
        state.standing_work[&work].last_failed_run,
        Some(first),
        "hosted queue contention named the failed Run"
    );

    // A success still clears the failure history, and a later busy refusal
    // leaves that cleared count alone.
    let third = Id::new();
    start_scheduled_run(
        &mut state,
        (user, bot, chat, work),
        third,
        Timestamp::from_microseconds(900_000_000).unwrap(),
        11,
    );
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            user,
            serde_json::json!({"run": third, "status": "succeeded"}),
            13,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].failures, 0);
    assert_eq!(state.standing_work[&work].last_failed_run, None);

    let fourth = Id::new();
    start_scheduled_run(
        &mut state,
        (user, bot, chat, work),
        fourth,
        Timestamp::from_microseconds(1_200_000_000).unwrap(),
        14,
    );
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            user,
            serde_json::json!({
                "run": fourth,
                "status": "failed",
                "error": neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL
            }),
            16,
        ))
        .unwrap();
    assert_eq!(state.standing_work[&work].failures, 0);
    assert_eq!(state.standing_work[&work].last_failed_run, None);
}
