#[test]
fn finish_run_builds_one_decodable_terminal_event() {
    use neha::record::Author;
    use neha::record::{EventKind, RunFinished};

    let bot = neha::id::Id::new();
    let acting = neha::id::Id::new();
    let run = neha::id::Id::new();
    let reply = neha::id::Id::new();
    let usage = neha::usage::Usage::default();
    let draft = super::finish_run(
        bot,
        acting,
        run,
        neha_record::state::RunStatus::Succeeded,
        Some(reply),
        usage,
        None,
        None,
        false,
    );

    assert_eq!(draft.kind, EventKind::RunFinished);
    assert_eq!(draft.author, Author::Bot(bot));
    assert_eq!(draft.acting, Some(acting));
    let decoded: RunFinished = serde_json::from_value(draft.data).unwrap();
    assert_eq!(decoded.run, run);
    assert_eq!(decoded.status, neha_record::state::RunStatus::Succeeded);
    assert_eq!(decoded.reply, Some(reply));
    assert_eq!(decoded.usage, Some(usage));
    assert_eq!(decoded.error, None);
}

use std::time::Duration;

use neha::record::RunOrigin;
use neha::time::Timestamp;

use super::{BudgetExceeded, exceeded_budget};
use neha::config::LimitsConfig;

#[test]
fn a_draining_computer_names_the_reason_its_run_must_stop() {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use neha::id::Id;
    use neha_record::state::{HotControlState, RunStatus, SharedState};

    let computer = Id::new();
    let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
        "id": Id::new(),
        "chat": Id::new(),
        "bot": Id::new(),
        "acting": Id::new(),
        "command": Id::new(),
        "message": Id::new(),
        "seq": "1",
        "status": "running",
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }))
    .unwrap();
    run.computer = Some(computer);
    run.status = RunStatus::Running;
    let state = SharedState::new(
        HotControlState::default(),
        std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
    );
    state.write().unwrap().runs.insert(run.id, run.clone());
    let draining = Mutex::new(HashMap::<Id, String>::new());
    let reason = |computer: Id| draining.lock().unwrap().get(&computer).cloned();

    assert_eq!(
        super::draining_refusal(reason, &state, run.id),
        None,
        "a Computer that is not draining admits its Run"
    );
    draining
        .lock()
        .unwrap()
        .insert(computer, "Hosted Computers are paused".to_owned());
    assert_eq!(
        super::draining_refusal(reason, &state, run.id).as_deref(),
        Some("Hosted Computers are paused"),
        "the refusal the Computer entered drains every Run bound to it"
    );
    draining.lock().unwrap().remove(&computer);
    assert_eq!(super::draining_refusal(reason, &state, run.id), None);
}

#[test]
fn an_ordinary_run_stops_at_its_action_limit_not_one_action_earlier() {
    let limits = LimitsConfig::default();
    assert!(
        exceeded_budget(
            RunOrigin::User,
            1_999,
            None,
            None,
            limits,
            Timestamp::UNIX_EPOCH
        )
        .is_none()
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::User,
            2_000,
            None,
            None,
            limits,
            Timestamp::UNIX_EPOCH
        ),
        Some(BudgetExceeded::Actions {
            used: 2_000,
            limit: 2_000,
        })
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::User,
            2_001,
            None,
            None,
            limits,
            Timestamp::UNIX_EPOCH
        ),
        Some(BudgetExceeded::Actions {
            used: 2_001,
            limit: 2_000,
        })
    );
}

#[test]
fn standing_work_uses_the_stricter_action_limit() {
    for (run_limit, standing_limit) in [(2, 3), (3, 2)] {
        let limits = LimitsConfig {
            run_max_actions: run_limit,
            standing_work_max_actions: standing_limit,
            ..LimitsConfig::default()
        };
        assert!(
            exceeded_budget(
                RunOrigin::StandingWork,
                1,
                None,
                None,
                limits,
                Timestamp::UNIX_EPOCH
            )
            .is_none()
        );
        assert_eq!(
            exceeded_budget(
                RunOrigin::StandingWork,
                2,
                None,
                None,
                limits,
                Timestamp::UNIX_EPOCH
            ),
            Some(BudgetExceeded::Actions { used: 2, limit: 2 })
        );
    }
}

#[test]
fn a_run_stops_at_the_exact_wall_clock_deadline() {
    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let limit = Duration::from_secs(60);
    let deadline = Timestamp::from_microseconds(
        started.as_microseconds() + i64::try_from(limit.as_micros()).unwrap(),
    )
    .unwrap();
    let before = Timestamp::from_microseconds(deadline.as_microseconds() - 1).unwrap();
    let limits = LimitsConfig {
        run_wall_clock: limit,
        ..LimitsConfig::default()
    };
    assert!(
        exceeded_budget(
            RunOrigin::User,
            0,
            Some(deadline),
            Some(started),
            limits,
            before
        )
        .is_none()
    );
    let exceeded = exceeded_budget(
        RunOrigin::User,
        0,
        Some(deadline),
        Some(started),
        limits,
        deadline,
    )
    .expect("the exact deadline is exhausted");
    assert_eq!(
        exceeded,
        BudgetExceeded::WallClock {
            elapsed: limit,
            limit,
        }
    );
    let message = exceeded.message();
    assert!(message.contains("60s elapsed"), "{message}");
    assert!(message.contains("limit: 60s"), "{message}");
}

#[test]
fn an_old_run_without_a_deadline_uses_its_recorded_start_time() {
    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let limits = LimitsConfig::default();
    let deadline =
        Timestamp::from_microseconds(started.as_microseconds() + 24 * 60 * 60 * 1_000_000).unwrap();
    let before = Timestamp::from_microseconds(deadline.as_microseconds() - 1).unwrap();
    assert!(exceeded_budget(RunOrigin::User, 0, None, Some(started), limits, before).is_none());
    let exceeded =
        exceeded_budget(RunOrigin::User, 0, None, Some(started), limits, deadline).unwrap();
    assert_eq!(
        exceeded,
        BudgetExceeded::WallClock {
            elapsed: Duration::from_secs(24 * 60 * 60),
            limit: Duration::from_secs(24 * 60 * 60),
        }
    );
}

#[test]
fn an_existing_deadline_reports_the_limit_it_was_started_with() {
    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let deadline =
        Timestamp::from_microseconds(started.as_microseconds() + 60 * 60 * 1_000_000).unwrap();
    let limits = LimitsConfig {
        run_wall_clock: Duration::from_secs(24 * 60 * 60),
        ..LimitsConfig::default()
    };
    let exceeded = exceeded_budget(
        RunOrigin::User,
        0,
        Some(deadline),
        Some(started),
        limits,
        deadline,
    )
    .unwrap();
    assert_eq!(
        exceeded,
        BudgetExceeded::WallClock {
            elapsed: Duration::from_secs(60 * 60),
            limit: Duration::from_secs(60 * 60),
        }
    );
}

#[test]
fn a_handoff_target_resolves_by_id_or_exact_name() {
    use neha::id::Id;

    use super::resolve_handoff_target;

    let source = Id::new();
    let writer = Id::new();
    let reviewer = Id::new();
    let members = vec![
        (source, "Scout".to_owned()),
        (writer, "Writer".to_owned()),
        (reviewer, "Reviewer".to_owned()),
    ];

    for target in ["Writer", "writer", "  Writer  ", "@Writer", " @writer "] {
        assert_eq!(
            resolve_handoff_target(&members, source, target).unwrap(),
            writer,
            "{target}"
        );
    }
    assert_eq!(
        resolve_handoff_target(&members, source, &writer.to_string()).unwrap(),
        writer,
        "a Bot id resolves"
    );
    // The source Bot is never a candidate, so its own name resolves to
    // nothing instead of offering a self target.
    let self_named = resolve_handoff_target(&members, source, "@Scout").unwrap_err();
    assert!(
        !self_named.contains(&source.to_string()),
        "the source is not offered as its own target: {self_named}"
    );

    let unknown = resolve_handoff_target(&members, source, "Write").unwrap_err();
    assert!(
        unknown.starts_with("Unknown Group Bot \"Write\"."),
        "{unknown}"
    );
    assert!(unknown.contains("Writer ("), "{unknown}");
    assert!(unknown.contains("Reviewer ("), "{unknown}");
    assert!(
        !unknown.contains("Scout ("),
        "the source is not offered: {unknown}"
    );

    let missing = resolve_handoff_target(&members, source, &Id::new().to_string()).unwrap_err();
    assert!(
        missing.contains("Available Bots in this Group"),
        "{missing}"
    );
}

#[test]
fn a_duplicate_handoff_name_lists_every_candidate() {
    use neha::id::Id;

    use super::resolve_handoff_target;

    let source = Id::new();
    let first = Id::new();
    let second = Id::new();
    let members = vec![
        (source, "Scout".to_owned()),
        (first, "Writer".to_owned()),
        (second, "Writer".to_owned()),
    ];
    let refused = resolve_handoff_target(&members, source, "Writer").unwrap_err();
    assert!(
        refused.starts_with("Ambiguous Group Bot \"Writer\"."),
        "{refused}"
    );
    assert!(refused.contains(&first.to_string()), "{refused}");
    assert!(refused.contains(&second.to_string()), "{refused}");
}

#[test]
fn a_handoff_name_shared_with_the_source_resolves_the_other_bot() {
    use neha::id::Id;

    use super::resolve_handoff_target;

    let source = Id::new();
    let peer = Id::new();
    let members = vec![(source, "Scout".to_owned()), (peer, "Scout".to_owned())];

    assert_eq!(
        resolve_handoff_target(&members, source, "Scout").unwrap(),
        peer,
        "the source is never a target, so its name is not ambiguous"
    );
    let unknown = resolve_handoff_target(&members, source, "Writer").unwrap_err();
    assert!(
        !unknown.contains(&source.to_string()),
        "the source is never offered: {unknown}"
    );
}
