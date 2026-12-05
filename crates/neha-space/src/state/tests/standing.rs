use neha::record::{StandingOutcome, StandingSkipReason};

use super::*;

#[test]
fn a_bot_unavailable_skip_keeps_the_due_time() {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let work = Id::new();
    let mut state = State::default();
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
            reason: StandingSkipReason::BotUnavailable
        }
    );
}
