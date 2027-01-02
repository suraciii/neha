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
        None,
        false,
    );

    assert_eq!(draft.kind, EventKind::RunFinished);
    assert_eq!(draft.author, Author::Bot(bot));
    assert_eq!(draft.acting, Some(acting));
    assert!(
        draft.data.get("error_code").is_none(),
        "a success carries no failure code: {}",
        draft.data
    );
    let decoded: RunFinished = serde_json::from_value(draft.data).unwrap();
    assert_eq!(decoded.run, run);
    assert_eq!(decoded.status, neha_record::state::RunStatus::Succeeded);
    assert_eq!(decoded.reply, Some(reply));
    assert_eq!(decoded.usage, Some(usage));
    assert_eq!(decoded.error, None);
    assert_eq!(decoded.error_code, None);
    assert_eq!(decoded.stop_cause, None);
}

#[test]
fn a_user_stopped_run_records_the_stop_cause_and_other_stops_leave_it_absent() {
    use neha::record::{RunFinished, RunStopCause};

    let (bot, acting, run) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let usage = neha::usage::Usage::default();
    let user_stop = super::finish_stopped_run(
        bot,
        acting,
        run,
        usage,
        Some(false),
        Some(false),
        false,
        Some(RunStopCause::UserStop),
    );
    assert_eq!(user_stop.version, 2, "a User Stop carries the new field");
    let decoded: RunFinished = serde_json::from_value(user_stop.data).unwrap();
    assert_eq!(decoded.status, neha_record::state::RunStatus::Cancelled);
    assert_eq!(decoded.stop_cause, Some(RunStopCause::UserStop));

    let other_stop = super::finish_stopped_run(
        bot,
        acting,
        run,
        usage,
        Some(false),
        Some(false),
        false,
        None,
    );
    assert_eq!(
        other_stop.version, 1,
        "other stops stay on the old event version"
    );
    let decoded: RunFinished = serde_json::from_value(other_stop.data).unwrap();
    assert_eq!(
        decoded.stop_cause, None,
        "a queue yield or cascade is not a User Stop"
    );
}

#[test]
fn finish_run_records_a_failure_code_and_an_old_record_still_decodes() {
    use neha::model::RunFailureCode;
    use neha::record::RunFinished;

    let bot = neha::id::Id::new();
    let acting = neha::id::Id::new();
    let run = neha::id::Id::new();
    let usage = neha::usage::Usage::default();
    let draft = super::finish_run_with_code(
        bot,
        acting,
        run,
        neha_record::state::RunStatus::Failed,
        None,
        usage,
        Some("the Provider cut the reply at its output limit".to_owned()),
        Some(RunFailureCode::Truncated),
        Some(false),
        Some(false),
        false,
    );

    assert_eq!(draft.data["error_code"], serde_json::json!("truncated"));
    let decoded: RunFinished = serde_json::from_value(draft.data.clone()).unwrap();
    assert_eq!(decoded.error_code.as_deref(), Some("truncated"));
    assert_eq!(
        decoded.error.as_deref(),
        Some("the Provider cut the reply at its output limit")
    );

    let mut legacy = draft.data;
    legacy
        .as_object_mut()
        .expect("the event data is an object")
        .remove("error_code");
    let decoded: RunFinished = serde_json::from_value(legacy).unwrap();
    assert_eq!(
        decoded.error_code, None,
        "a record written before the field existed reads as no code"
    );
    assert_eq!(
        decoded.stop_cause, None,
        "a record written before the field existed is not a User Stop"
    );
}

use std::time::Duration;

use neha::record::RunOrigin;
use neha::time::Timestamp;

use super::exceeded_budget;
use neha::config::LimitsConfig;
use neha_loop::BudgetExceeded;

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
            false,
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
            false,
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
            false,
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
fn automation_uses_the_stricter_action_limit() {
    for (run_limit, automation_limit) in [(2, 3), (3, 2)] {
        let limits = LimitsConfig {
            run_max_actions: run_limit,
            automation_max_actions: automation_limit,
            ..LimitsConfig::default()
        };
        assert!(
            exceeded_budget(
                RunOrigin::Automation,
                false,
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
                RunOrigin::Automation,
                false,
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
            false,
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
        false,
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
    assert!(
        exceeded_budget(
            RunOrigin::User,
            false,
            0,
            None,
            Some(started),
            limits,
            before
        )
        .is_none()
    );
    let exceeded = exceeded_budget(
        RunOrigin::User,
        false,
        0,
        None,
        Some(started),
        limits,
        deadline,
    )
    .unwrap();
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
        false,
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
fn budget_pressure_transitions_from_normal_to_approaching_to_final_wrap_up() {
    use neha_loop::{BudgetKind, BudgetPressure};

    use super::guards::budget_pressure;

    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let limits = LimitsConfig::default();
    let hour = 60 * 60 * 1_000_000_i64;
    let deadline = Timestamp::from_microseconds(started.as_microseconds() + hour).unwrap();

    // 50 minutes in (10 minutes remaining): still Normal.
    let at_50m =
        Timestamp::from_microseconds(started.as_microseconds() + 50 * 60 * 1_000_000).unwrap();
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            1,
            Some(deadline),
            Some(started),
            limits,
            at_50m,
        ),
        BudgetPressure::Normal
    );

    // 56 minutes in (4 minutes remaining <= 5m approaching margin): Approaching.
    let at_56m =
        Timestamp::from_microseconds(started.as_microseconds() + 56 * 60 * 1_000_000).unwrap();
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            1,
            Some(deadline),
            Some(started),
            limits,
            at_56m,
        ),
        BudgetPressure::Approaching(BudgetKind::WallClock)
    );

    // 58m30s in (90s remaining <= 120s final margin): FinalWrapUp.
    let at_58m30s =
        Timestamp::from_microseconds(started.as_microseconds() + (58 * 60 + 30) * 1_000_000)
            .unwrap();
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            1,
            Some(deadline),
            Some(started),
            limits,
            at_58m30s,
        ),
        BudgetPressure::FinalWrapUp(BudgetKind::WallClock)
    );

    // Action budget pressure: 196/200 approaching, 199/200 final wrap-up.
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            196,
            Some(deadline),
            Some(started),
            limits,
            at_50m,
        ),
        BudgetPressure::Approaching(BudgetKind::Actions)
    );
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            199,
            Some(deadline),
            Some(started),
            limits,
            at_50m,
        ),
        BudgetPressure::FinalWrapUp(BudgetKind::Actions)
    );

    // Once the wall-clock deadline is already reached, the Run is past its
    // budget and must not emit a wrap-up hint even when actions are also near
    // their cap.
    assert_eq!(
        budget_pressure(
            RunOrigin::Automation,
            false,
            199,
            Some(deadline),
            Some(started),
            limits,
            deadline,
        ),
        BudgetPressure::Normal
    );

    // Very small custom action limits (< 4) stay Normal so strict low-cap runs
    // hit their exact configured action bound.
    let tiny = LimitsConfig {
        run_max_actions: 2,
        ..LimitsConfig::default()
    };
    assert_eq!(
        budget_pressure(
            RunOrigin::User,
            false,
            1,
            Some(deadline),
            Some(started),
            tiny,
            at_50m,
        ),
        BudgetPressure::Normal
    );
}

fn budget_run_view(origin: RunOrigin) -> neha_record::state::RunView {
    let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
        "id": neha::id::Id::new(),
        "chat": neha::id::Id::new(),
        "bot": neha::id::Id::new(),
        "acting": neha::id::Id::new(),
        "command": neha::id::Id::new(),
        "message": neha::id::Id::new(),
        "seq": "1",
        "status": "running",
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }))
    .unwrap();
    run.origin = origin;
    run
}

#[test]
fn default_subagent_budgets_and_automation_lineage_layer_the_limits() {
    use super::guards::budget_limits;

    let defaults = LimitsConfig::default();
    assert_eq!(
        defaults.subagent_wall_clock,
        Duration::from_secs(24 * 60 * 60)
    );
    assert_eq!(defaults.subagent_max_actions, 1_000);

    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let hour = 60 * 60 * 1_000_000_i64;
    let day = 24 * hour;
    let day_deadline = Timestamp::from_microseconds(started.as_microseconds() + day).unwrap();
    let before_day = Timestamp::from_microseconds(day_deadline.as_microseconds() - 1).unwrap();
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            false,
            999,
            Some(day_deadline),
            Some(started),
            defaults,
            before_day,
        ),
        None
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            false,
            1_000,
            Some(day_deadline),
            Some(started),
            defaults,
            before_day,
        ),
        Some(BudgetExceeded::Actions {
            used: 1_000,
            limit: 1_000,
        })
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            false,
            0,
            Some(day_deadline),
            Some(started),
            defaults,
            before_day,
        ),
        None
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            false,
            0,
            Some(day_deadline),
            Some(started),
            defaults,
            day_deadline,
        ),
        Some(BudgetExceeded::WallClock {
            elapsed: Duration::from_secs(24 * 60 * 60),
            limit: Duration::from_secs(24 * 60 * 60),
        })
    );

    let hour_deadline = Timestamp::from_microseconds(started.as_microseconds() + hour).unwrap();
    let before_hour = Timestamp::from_microseconds(hour_deadline.as_microseconds() - 1).unwrap();
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            true,
            199,
            Some(hour_deadline),
            Some(started),
            defaults,
            before_hour,
        ),
        None
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            true,
            200,
            Some(hour_deadline),
            Some(started),
            defaults,
            before_hour,
        ),
        Some(BudgetExceeded::Actions {
            used: 200,
            limit: 200,
        })
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            true,
            0,
            Some(hour_deadline),
            Some(started),
            defaults,
            before_hour,
        ),
        None
    );
    assert_eq!(
        exceeded_budget(
            RunOrigin::Subagent,
            true,
            0,
            Some(hour_deadline),
            Some(started),
            defaults,
            hour_deadline,
        ),
        Some(BudgetExceeded::WallClock {
            elapsed: Duration::from_secs(60 * 60),
            limit: Duration::from_secs(60 * 60),
        })
    );

    // Operator-configured short values still apply to both Subagent tiers.
    let custom = LimitsConfig {
        subagent_wall_clock: Duration::from_secs(45 * 60),
        subagent_max_actions: 80,
        ..LimitsConfig::default()
    };
    assert_eq!(
        budget_limits(RunOrigin::Subagent, false, custom),
        (80, Duration::from_secs(45 * 60))
    );
    assert_eq!(
        budget_limits(RunOrigin::Subagent, true, custom),
        (80, Duration::from_secs(45 * 60))
    );
    let shorter_automation = LimitsConfig {
        automation_wall_clock: Duration::from_secs(20 * 60),
        automation_max_actions: 30,
        ..LimitsConfig::default()
    };
    assert_eq!(
        budget_limits(RunOrigin::Subagent, true, shorter_automation),
        (30, Duration::from_secs(20 * 60))
    );
}

#[test]
fn automation_lineage_distinguishes_automations_from_group_handoffs() {
    use super::guards::subagent_is_automation_derived;

    let mut state = neha_record::state::State::default();
    let parent_automation = budget_run_view(RunOrigin::Automation);
    let mut parent_schedule = budget_run_view(RunOrigin::User);
    parent_schedule.origin_automation = Some(neha::id::Id::new());
    let mut parent_watcher = budget_run_view(RunOrigin::User);
    parent_watcher.automation = Some(neha::id::Id::new());
    let mut parent_group_handoff = budget_run_view(RunOrigin::User);
    parent_group_handoff.origin_attended = false;
    let parent_board = budget_run_view(RunOrigin::BoardTask);
    let parent_user = budget_run_view(RunOrigin::User);
    for run in [
        &parent_automation,
        &parent_schedule,
        &parent_watcher,
        &parent_group_handoff,
        &parent_board,
        &parent_user,
    ] {
        state.runs.insert(run.id, run.clone());
    }

    let mut child = budget_run_view(RunOrigin::Subagent);
    child.origin_attended = false;
    assert!(!subagent_is_automation_derived(&state, &child));
    child.origin_automation = Some(neha::id::Id::new());
    assert!(subagent_is_automation_derived(&state, &child));
    child.origin_automation = None;
    child.automation = Some(neha::id::Id::new());
    assert!(subagent_is_automation_derived(&state, &child));
    child.automation = None;

    for parent in [&parent_automation, &parent_schedule, &parent_watcher] {
        child.subagent_parent = Some(parent.id);
        assert!(
            subagent_is_automation_derived(&state, &child),
            "an Automation-lineage parent tightens the Subagent"
        );
    }
    for parent in [&parent_group_handoff, &parent_board, &parent_user] {
        child.subagent_parent = Some(parent.id);
        assert!(
            !subagent_is_automation_derived(&state, &child),
            "a Group handoff or human-origin parent is not an Automation"
        );
    }
    child.subagent_parent = Some(neha::id::Id::new());
    assert!(!subagent_is_automation_derived(&state, &child));

    let mut automation = budget_run_view(RunOrigin::Automation);
    automation.origin_automation = Some(neha::id::Id::new());
    assert!(!subagent_is_automation_derived(&state, &automation));
}

#[test]
fn wall_clock_final_margin_and_pressure_windows_match_the_budget() {
    use super::guards::{budget_pressure, wall_clock_final_margin};
    use neha_loop::{BudgetKind, BudgetPressure};

    assert_eq!(
        wall_clock_final_margin(Duration::from_secs(60 * 60)),
        Duration::from_secs(120)
    );
    assert_eq!(
        wall_clock_final_margin(Duration::from_secs(24 * 60 * 60)),
        Duration::from_secs(120)
    );
    assert_eq!(
        wall_clock_final_margin(Duration::from_secs(10 * 60)),
        Duration::from_secs(30)
    );
    assert_eq!(
        wall_clock_final_margin(Duration::from_secs(40)),
        Duration::from_secs(10)
    );

    let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
    let day = 24 * 60 * 60 * 1_000_000_i64;
    let deadline = Timestamp::from_microseconds(started.as_microseconds() + day).unwrap();
    let remaining = |seconds: i64| {
        Timestamp::from_microseconds(deadline.as_microseconds() - seconds * 1_000_000).unwrap()
    };
    let limits = LimitsConfig::default();
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            0,
            Some(deadline),
            Some(started),
            limits,
            remaining(11 * 60),
        ),
        BudgetPressure::Normal
    );
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            0,
            Some(deadline),
            Some(started),
            limits,
            remaining(10 * 60),
        ),
        BudgetPressure::Approaching(BudgetKind::WallClock)
    );
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            0,
            Some(deadline),
            Some(started),
            limits,
            remaining(2 * 60),
        ),
        BudgetPressure::FinalWrapUp(BudgetKind::WallClock)
    );
    // 1,000 actions approach within 10 actions, not only 5.
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            989,
            Some(deadline),
            Some(started),
            limits,
            started,
        ),
        BudgetPressure::Normal
    );
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            990,
            Some(deadline),
            Some(started),
            limits,
            started,
        ),
        BudgetPressure::Approaching(BudgetKind::Actions)
    );
    assert_eq!(
        budget_pressure(
            RunOrigin::Subagent,
            false,
            999,
            Some(deadline),
            Some(started),
            limits,
            started,
        ),
        BudgetPressure::FinalWrapUp(BudgetKind::Actions)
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

mod space_management_boundaries {
    use std::collections::HashSet;

    use neha::id::Id;
    use neha::record::{
        ActionStatus, ApprovalMode, ComputerUpdatePolicy, LocalExecutionPolicy, RuleEffect,
    };
    use neha::role::Role;
    use neha_loop::RecordedCall as LoopCall;
    use neha_loop::tools::{
        SPACE_CREATE_BOT, SPACE_CREATE_INVITATION, SPACE_DELETE_BOT, SPACE_GRANT_COMPUTER,
        SPACE_INSTALL_MCP_URL, SPACE_MOVE_BOT, SPACE_UPDATE_BOT, SPACE_UPDATE_COMPUTER,
        space_management_call,
    };
    use neha_record::state::{
        ActionView, BotView, ChatView, ComputerView, GroupView, PluginView, RuleView, RunView,
        SkillView, State, StateCollections, UserView,
    };
    use serde_json::{Value, json};

    use super::super::answers::{
        ManagementReview, management_review_fallback, management_review_stale,
        space_management_summary,
    };
    use super::super::{
        ManagementGate, created_bots_in_run, management_gate, new_bot_initial_instructions,
        target_computer_executes_without_asking,
    };

    fn loop_call(tool: &str, arguments: Value) -> LoopCall {
        LoopCall {
            call: "call".to_owned(),
            tool: tool.to_owned(),
            server: None,
            tool_name: None,
            arguments,
            refused: None,
        }
    }

    struct Fixture {
        state: State,
        owner: Id,
        acting: Id,
        bot: Id,
        bot_view: BotView,
        run: RunView,
        computer: Id,
        hosted: Id,
    }

    fn new_fixture(private: bool) -> Fixture {
        let owner = Id::new();
        let acting = owner;
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        let hosted = Id::new();
        let mut state = State::default();
        let bot_view: BotView = serde_json::from_value(json!({
            "id": bot,
            "owner": owner,
            "name": "Neha",
            "computer": hosted,
            "chat": chat,
        }))
        .unwrap();
        state.bots.insert(bot, bot_view.clone());
        if private {
            let chat_view: ChatView = serde_json::from_value(json!({
                "id": chat,
                "owner": owner,
                "bot": bot,
            }))
            .unwrap();
            state.chats.insert(chat, chat_view);
        } else {
            let group: GroupView = serde_json::from_value(json!({
                "id": chat,
                "owner": owner,
                "name": "Team",
                "members": [],
            }))
            .unwrap();
            state.groups.insert(chat, group);
        }
        let hosted_view: ComputerView = serde_json::from_value(json!({
            "id": hosted,
            "owner": owner,
            "kind": "hosted",
            "online": true,
            "workspace": "/tmp/hosted",
            "name": "Space Computer",
            "sharing": "shared",
            "space": true,
        }))
        .unwrap();
        let local_view: ComputerView = serde_json::from_value(json!({
            "id": computer,
            "owner": owner,
            "kind": "local",
            "online": false,
            "workspace": "/tmp/local",
            "name": "pluto",
            "sharing": "shared",
            "space": false,
            "execution_policy": "ask_first",
        }))
        .unwrap();
        state.computers.insert(hosted, hosted_view);
        state.computers.insert(computer, local_view);
        state.computer_order = vec![hosted, computer];
        let run: RunView = serde_json::from_value(json!({
            "id": Id::new(),
            "chat": chat,
            "bot": bot,
            "acting": acting,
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
        state.attended_runs.insert(run.id);
        Fixture {
            state,
            owner,
            acting,
            bot,
            bot_view,
            run,
            computer,
            hosted,
        }
    }

    impl Fixture {
        fn set_policy(&mut self, policy: LocalExecutionPolicy) {
            self.state
                .computers
                .get_mut(&self.computer)
                .unwrap()
                .execution_policy = Some(policy);
        }

        fn add_bot(&mut self, owner: Id, instructions: Option<&str>) -> Id {
            let id = Id::new();
            let view: BotView = serde_json::from_value(json!({
                "id": id,
                "owner": owner,
                "name": "Bob",
                "instructions": instructions,
                "computer": self.hosted,
                "chat": Id::new(),
            }))
            .unwrap();
            self.state.bots.insert(id, view);
            id
        }

        fn add_computer(&mut self, owner: Id, kind: &str, policy: &str) -> Id {
            let id = Id::new();
            let view: ComputerView = serde_json::from_value(json!({
                "id": id,
                "owner": owner,
                "kind": kind,
                "online": false,
                "workspace": "/tmp/other",
                "name": "other",
                "sharing": "shared",
                "space": false,
                "execution_policy": policy,
            }))
            .unwrap();
            self.state.computers.insert(id, view);
            self.state.computer_order.push(id);
            id
        }

        fn add_rule(&mut self, effect: RuleEffect, tool: &str) -> Id {
            let id = Id::new();
            let view: RuleView = serde_json::from_value(json!({
                "rule": id,
                "bot": self.bot,
                "user": self.acting,
                "effect": effect,
                "tool": tool,
                "command_prefix": null,
                "path_prefix": null,
                "seq": "1",
            }))
            .unwrap();
            self.state.rules.push(view);
            id
        }

        fn set_admin(&mut self, id: Id, is_admin: bool) {
            self.state.users.insert(
                id,
                UserView {
                    id,
                    display_name: "Ada".to_owned(),
                    role: if is_admin { Role::Owner } else { Role::Member },
                    authenticator: false,
                },
            );
        }

        fn add_space_skill(&mut self, name: &str, scripted: bool) -> Id {
            let id = Id::new();
            let scripts = if scripted {
                json!([{"name": "run.sh", "sha256": "a".repeat(64)}])
            } else {
                json!([])
            };
            let view: SkillView = serde_json::from_value(json!({
                "id": id,
                "library": "space",
                "name": name,
                "description": "A skill.",
                "body": "Do the thing.",
                "scripts": scripts,
                "by": self.acting,
                "seq": "1",
            }))
            .unwrap();
            self.state.skills.push(view);
            id
        }

        fn add_installed_plugin(&mut self, name: &str, skills: &[&str], servers: &[Id]) -> Id {
            let plugin = Id::new();
            let skill_ids = skills
                .iter()
                .map(|skill| self.add_space_skill(skill, false))
                .collect::<Vec<_>>();
            let view: PluginView = serde_json::from_value(json!({
                "plugin": plugin,
                "name": name,
                "version": "1.0.0",
                "digest": "b".repeat(64),
                "source": "https://example.com/acme/plugin",
                "enabled": true,
                "servers": servers,
                "skills": skill_ids,
                "seq": "1",
            }))
            .unwrap();
            self.state.plugins.push(view);
            plugin
        }

        fn gate(&self, tool: &str, arguments: Value, created: &HashSet<Id>) -> ManagementGate {
            self.gate_with_capability(
                tool,
                arguments,
                created,
                false,
                Some(neha::computer::ComputerUpdateCapability::OneClick),
            )
        }

        fn gate_tainted(
            &self,
            tool: &str,
            arguments: Value,
            created: &HashSet<Id>,
            tainted: bool,
        ) -> ManagementGate {
            self.gate_with_capability(
                tool,
                arguments,
                created,
                tainted,
                Some(neha::computer::ComputerUpdateCapability::OneClick),
            )
        }

        fn gate_with_capability(
            &self,
            tool: &str,
            arguments: Value,
            created: &HashSet<Id>,
            tainted: bool,
            target_update_capability: Option<neha::computer::ComputerUpdateCapability>,
        ) -> ManagementGate {
            let call = loop_call(tool, arguments.clone());
            let management = space_management_call(tool, &arguments).unwrap();
            let review = ManagementReview {
                state: &self.state,
                acting: self.acting,
                run: &self.run,
                bot: &self.bot_view,
                call: &call,
                management: &management,
                created_bots: created,
                external_taint: tainted,
                cwd: None,
                target_update_capability,
            };
            management_gate(&review)
        }
    }

    fn action(
        tool: &str,
        output: String,
        status: ActionStatus,
        truncated: bool,
        server: Option<Id>,
        finished: bool,
    ) -> ActionView {
        let mut action: ActionView = serde_json::from_value(json!({
            "id": Id::new(),
            "step": 1,
            "tool": tool,
            "arguments": {},
            "status": serde_json::to_value(status).unwrap(),
            "output": output,
            "truncated": truncated,
            "omitted_bytes": 0,
            "error": null,
            "server": server,
        }))
        .unwrap();
        action.finished = finished;
        action
    }

    fn create_action(bot: Id) -> ActionView {
        action(
            SPACE_CREATE_BOT,
            json!({"bot": bot}).to_string(),
            ActionStatus::Succeeded,
            false,
            None,
            true,
        )
    }

    fn create_action_with_instructions(bot: Id, instructions: &str) -> ActionView {
        let mut action = create_action(bot);
        action.arguments = json!({"name": "Bob", "instructions": instructions});
        action.output = json!({"bot": {"id": bot, "instructions": instructions}}).to_string();
        action
    }

    fn instruction_update_action(bot: Id, instructions: Option<&str>, clear: bool) -> ActionView {
        let arguments = match (instructions, clear) {
            (Some(text), _) => json!({"bot": bot, "instructions": text}),
            (None, true) => json!({"bot": bot, "clear_instructions": true}),
            (None, false) => json!({"bot": bot}),
        };
        let mut action = action(
            SPACE_UPDATE_BOT,
            json!({"bot": bot}).to_string(),
            ActionStatus::Succeeded,
            false,
            None,
            true,
        );
        action.arguments = arguments;
        action
    }

    #[test]
    fn only_an_owned_local_computer_set_to_allow_executes_without_asking() {
        let mut fixture = new_fixture(true);
        assert!(
            !target_computer_executes_without_asking(
                &fixture.state,
                fixture.owner,
                fixture.computer
            ),
            "an Ask first Local Computer still asks"
        );
        fixture.set_policy(LocalExecutionPolicy::AskEvery);
        assert!(!target_computer_executes_without_asking(
            &fixture.state,
            fixture.owner,
            fixture.computer
        ));
        fixture.set_policy(LocalExecutionPolicy::Allow);
        assert!(target_computer_executes_without_asking(
            &fixture.state,
            fixture.owner,
            fixture.computer
        ));
        assert!(
            !target_computer_executes_without_asking(&fixture.state, Id::new(), fixture.computer),
            "another User's Local Computer never runs on this User's authority"
        );
        assert!(
            !target_computer_executes_without_asking(&fixture.state, fixture.owner, fixture.hosted),
            "a Hosted Computer runs on its own sandbox rules"
        );
        let ssh = fixture.add_computer(fixture.owner, "ssh", "allow");
        assert!(!target_computer_executes_without_asking(
            &fixture.state,
            fixture.owner,
            ssh
        ));
        assert!(!target_computer_executes_without_asking(
            &fixture.state,
            fixture.owner,
            Id::new()
        ));
    }

    #[test]
    fn created_bots_are_rebuilt_from_successful_create_results_only() {
        let first = Id::new();
        let second = Id::new();
        let mut run = new_fixture(true).run;
        run.actions = vec![
            action(
                SPACE_CREATE_BOT,
                json!({"bot": first}).to_string(),
                ActionStatus::Succeeded,
                false,
                None,
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                json!({"bot": {"id": second, "name": "Bob"}}).to_string(),
                ActionStatus::Succeeded,
                false,
                None,
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                json!({"bot": Id::new()}).to_string(),
                ActionStatus::Failed,
                false,
                None,
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                json!({"bot": Id::new()}).to_string(),
                ActionStatus::Succeeded,
                true,
                None,
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                json!({"bot": Id::new()}).to_string(),
                ActionStatus::Succeeded,
                false,
                Some(Id::new()),
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                json!({"bot": Id::new()}).to_string(),
                ActionStatus::Succeeded,
                false,
                None,
                false,
            ),
            action(
                SPACE_UPDATE_BOT,
                json!({"bot": Id::new()}).to_string(),
                ActionStatus::Succeeded,
                false,
                None,
                true,
            ),
            action(
                SPACE_CREATE_BOT,
                "not json".to_owned(),
                ActionStatus::Succeeded,
                false,
                None,
                true,
            ),
        ];
        assert_eq!(
            created_bots_in_run(&run),
            HashSet::from([first, second]),
            "a resumed Run rebuilds exactly the Bots its successful creates returned"
        );
        run.actions.clear();
        assert!(created_bots_in_run(&run).is_empty());
    }

    #[test]
    fn update_bot_instructions_is_initial_only_for_a_new_empty_bot() {
        let mut fixture = new_fixture(true);
        let new_bot = fixture.add_bot(fixture.owner, None);
        let old_bot = fixture.add_bot(fixture.owner, Some("Already set."));
        let foreign_bot = fixture.add_bot(Id::new(), None);
        fixture.run.actions = vec![
            create_action(new_bot),
            create_action_with_instructions(old_bot, "Already set."),
            create_action(foreign_bot),
        ];
        let created: HashSet<Id> = HashSet::from([new_bot, old_bot, foreign_bot]);
        let instructions = |bot: Id| {
            space_management_call(
                SPACE_UPDATE_BOT,
                &json!({"bot": bot, "instructions": "Watch disk usage."}),
            )
            .unwrap()
        };
        assert!(new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &instructions(new_bot)
        ));
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &instructions(old_bot)
            ),
            "a Bot that already has instructions is not initial"
        );
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &instructions(foreign_bot)
            ),
            "another User's Bot is never the acting User's new Bot"
        );
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &HashSet::new(),
                &fixture.run,
                &instructions(new_bot)
            ),
            "a Bot this Run did not create is an existing Bot"
        );
        let clear = space_management_call(
            SPACE_UPDATE_BOT,
            &json!({"bot": new_bot, "clear_instructions": true}),
        )
        .unwrap();
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &clear
            ),
            "clearing instructions is never an initial setting"
        );
        let rename = space_management_call(
            SPACE_UPDATE_BOT,
            &json!({"bot": new_bot, "name": "Renamed"}),
        )
        .unwrap();
        assert!(!new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &rename
        ));
    }

    #[test]
    fn an_approved_instruction_clear_does_not_reopen_initial_setup() {
        let mut fixture = new_fixture(true);
        let bot = fixture.add_bot(fixture.owner, None);
        let created = HashSet::from([bot]);
        let set_again = space_management_call(
            SPACE_UPDATE_BOT,
            &json!({"bot": bot, "instructions": "A different instruction."}),
        )
        .unwrap();

        // Created empty, initial instructions set, then approved clear: the
        // later set is a rewrite of an existing Bot.
        fixture.run.actions = vec![
            create_action(bot),
            instruction_update_action(bot, Some("Initial."), false),
            instruction_update_action(bot, None, true),
        ];
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &set_again
            ),
            "a set after an approved clear is not initial setup"
        );
        assert!(matches!(
            fixture.gate(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "instructions": "A different instruction."}),
                &created
            ),
            ManagementGate::Ask(_)
        ));

        // A Bot created with instructions does not regain initial status when
        // a later approved clear leaves it empty.
        fixture.run.actions = vec![
            create_action_with_instructions(bot, "Initial."),
            instruction_update_action(bot, None, true),
        ];
        assert!(
            !new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &set_again
            ),
            "a Bot created with instructions never regains initial setup"
        );

        // A failed instruction write does not consume the initial setting.
        fixture.run.actions = vec![create_action(bot), {
            let mut failed = instruction_update_action(bot, Some("Nope."), false);
            failed.status = ActionStatus::Failed;
            failed
        }];
        assert!(
            new_bot_initial_instructions(
                &fixture.state,
                fixture.acting,
                &created,
                &fixture.run,
                &set_again
            ),
            "a failed write leaves the Bot's first instructions available"
        );
    }

    #[test]
    fn create_bot_asks_only_when_its_target_already_runs_directly() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        for arguments in [
            json!({"name": "Bob"}),
            json!({"name": "Bob", "computer": "hosted"}),
            json!({"name": "Bob", "computer": fixture.computer}),
            json!({"name": "Bob", "computer": "local"}),
        ] {
            assert_eq!(
                fixture.gate(SPACE_CREATE_BOT, arguments.clone(), &created),
                ManagementGate::Allow,
                "a create onto a Computer that still asks runs on its own gate: {arguments}"
            );
        }

        fixture.set_policy(LocalExecutionPolicy::Allow);
        for arguments in [
            json!({"name": "Bob", "computer": fixture.computer}),
            json!({"name": "Bob", "computer": "local"}),
        ] {
            let ManagementGate::Ask(card) =
                fixture.gate(SPACE_CREATE_BOT, arguments.clone(), &created)
            else {
                panic!("an Allow Local target asks once: {arguments}");
            };
            assert!(card.lasting_scope.is_none(), "{arguments}");
            assert!(card.rule.is_none(), "{arguments}");
            assert!(!card.reviewable, "{arguments}");
        }

        // An Allow rule the User wrote never covers the Allow target card.
        fixture.add_rule(RuleEffect::Allow, SPACE_CREATE_BOT);
        let ManagementGate::Ask(card) = fixture.gate(
            SPACE_CREATE_BOT,
            json!({"name": "Bob", "computer": fixture.computer}),
            &created,
        ) else {
            panic!("the confirmation card survives a tool-wide Allow rule");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());

        // A Group and a tainted Run keep the card even onto an Ask first one.
        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        let mut group = new_fixture(false);
        group.set_policy(LocalExecutionPolicy::AskFirst);
        let ManagementGate::Ask(card) =
            group.gate(SPACE_CREATE_BOT, json!({"name": "Bob"}), &created)
        else {
            panic!("a Group raises the routine create Bot card");
        };
        assert!(!card.reviewable);
        assert!(matches!(
            fixture.gate_tainted(SPACE_CREATE_BOT, json!({"name": "Bob"}), &created, true),
            ManagementGate::Ask(_)
        ));

        // Creating on another User's Computer asks.
        let foreign = fixture.add_computer(Id::new(), "local", "allow");
        assert!(matches!(
            fixture.gate(
                SPACE_CREATE_BOT,
                json!({"name": "Bob", "computer": foreign}),
                &created
            ),
            ManagementGate::Ask(_)
        ));
        let _ = fixture.owner;
    }

    #[test]
    fn create_bot_with_instructions_is_a_hard_boundary_outside_a_clean_private_chat() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        let arguments = json!({"name": "Bob", "instructions": "Watch disk usage."});
        assert_eq!(
            fixture.gate(SPACE_CREATE_BOT, arguments.clone(), &created),
            ManagementGate::Allow,
            "a clean private Chat still allows a new Bot's initial instructions"
        );

        let mut group = new_fixture(false);
        group.add_rule(RuleEffect::Allow, SPACE_CREATE_BOT);
        let ManagementGate::Ask(card) = group.gate(SPACE_CREATE_BOT, arguments.clone(), &created)
        else {
            panic!("a Group create with instructions asks even under a tool-wide Allow rule");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());
        assert!(!card.reviewable);

        let ManagementGate::Ask(tainted) =
            fixture.gate_tainted(SPACE_CREATE_BOT, arguments.clone(), &created, true)
        else {
            panic!("a tainted create with instructions asks");
        };
        assert!(tainted.lasting_scope.is_none());
        assert!(!tainted.reviewable);

        fixture.state.attended_runs.clear();
        let ManagementGate::Ask(unattended) = fixture.gate(SPACE_CREATE_BOT, arguments, &created)
        else {
            panic!("an unattended create with instructions asks");
        };
        assert!(unattended.lasting_scope.is_none());
        assert!(!unattended.reviewable);
    }

    #[test]
    fn creating_a_bot_without_a_computer_checks_the_local_space_computer() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        // A Local Space's paired Local Computer is the owner's Space Computer.
        fixture
            .state
            .computers
            .get_mut(&fixture.hosted)
            .unwrap()
            .space = false;
        fixture
            .state
            .computers
            .get_mut(&fixture.computer)
            .unwrap()
            .space = true;
        fixture.set_policy(LocalExecutionPolicy::Allow);

        let ManagementGate::Ask(card) =
            fixture.gate(SPACE_CREATE_BOT, json!({"name": "Bob"}), &created)
        else {
            panic!("creating a Bot on an Allow Local Space Computer asks once");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());
        assert!(!card.reviewable);
        let ManagementGate::Ask(tainted_card) =
            fixture.gate_tainted(SPACE_CREATE_BOT, json!({"name": "Bob"}), &created, true)
        else {
            panic!("a tainted create on an Allow Local Space Computer asks");
        };
        assert!(!tainted_card.reviewable);

        let call = space_management_call(SPACE_CREATE_BOT, &json!({"name": "Bob"})).unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(summary.contains("\"pluto\""), "{summary}");
        assert!(
            summary.contains("set to run your Bots directly"),
            "the summary warns about the Allow target: {summary}"
        );

        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        assert_eq!(
            fixture.gate(SPACE_CREATE_BOT, json!({"name": "Bob"}), &created),
            ManagementGate::Allow,
            "a Local Space Computer that still asks needs no card"
        );
    }

    #[test]
    fn granting_or_moving_to_a_computer_that_asks_runs_unasked() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        let grant = json!({"computer": fixture.computer, "bot": fixture.bot});
        let move_bot = json!({"bot": fixture.bot, "computer": fixture.computer});
        assert_eq!(
            fixture.gate(SPACE_GRANT_COMPUTER, grant.clone(), &created),
            ManagementGate::Allow
        );
        assert_eq!(
            fixture.gate(SPACE_MOVE_BOT, move_bot.clone(), &created),
            ManagementGate::Allow
        );

        // An explicit Ask rule always wins, and the card still offers no
        // lasting answer for a binding.
        let ask = fixture.add_rule(RuleEffect::Ask, SPACE_GRANT_COMPUTER);
        let ManagementGate::Ask(card) = fixture.gate(SPACE_GRANT_COMPUTER, grant.clone(), &created)
        else {
            panic!("the explicit Ask rule asks");
        };
        assert_eq!(card.rule, Some(ask));
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);

        // Moving to an owned Allow Local Computer keeps its one confirmation
        // card even with a tool-wide Allow rule.
        fixture.set_policy(LocalExecutionPolicy::Allow);
        fixture.add_rule(RuleEffect::Allow, SPACE_MOVE_BOT);
        let ManagementGate::Ask(card) = fixture.gate(SPACE_MOVE_BOT, move_bot.clone(), &created)
        else {
            panic!("an Allow Local target keeps its confirmation card");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);

        // Removing access only tightens.
        let ungrant = json!({"computer": fixture.computer, "bot": fixture.bot});
        let ManagementGate::Ask(card) =
            fixture.gate(neha_loop::tools::SPACE_UNGRANT_COMPUTER, ungrant, &created)
        else {
            panic!("ungranting keeps its card");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);

        // Another User's Bot or Computer keeps the card.
        let other_owner = Id::new();
        let foreign_bot = fixture.add_bot(other_owner, None);
        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        assert!(matches!(
            fixture.gate(
                SPACE_GRANT_COMPUTER,
                json!({"computer": fixture.computer, "bot": foreign_bot}),
                &created
            ),
            ManagementGate::Ask(_)
        ));
        let foreign_computer = fixture.add_computer(other_owner, "local", "ask_first");
        assert!(matches!(
            fixture.gate(
                SPACE_GRANT_COMPUTER,
                json!({"computer": foreign_computer, "bot": fixture.bot}),
                &created
            ),
            ManagementGate::Ask(_)
        ));
    }

    #[test]
    fn an_ask_first_first_use_allowance_keeps_grant_and_move_guarded() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        let grant = json!({"computer": fixture.computer, "bot": fixture.bot});
        let move_bot = json!({"bot": fixture.bot, "computer": fixture.computer});
        // Without a first-use allowance the Ask first target keeps the clean
        // private-Chat shortcut.
        assert_eq!(
            fixture.gate(SPACE_GRANT_COMPUTER, grant.clone(), &created),
            ManagementGate::Allow
        );
        assert_eq!(
            fixture.gate(SPACE_MOVE_BOT, move_bot.clone(), &created),
            ManagementGate::Allow
        );

        fixture
            .state
            .first_use_allowed
            .insert((fixture.bot, fixture.acting, fixture.computer));
        for (tool, arguments) in [
            (SPACE_GRANT_COMPUTER, grant.clone()),
            (SPACE_MOVE_BOT, move_bot.clone()),
        ] {
            let call = space_management_call(tool, &arguments).unwrap();
            let ManagementGate::Ask(card) = fixture.gate(tool, arguments.clone(), &created) else {
                panic!("{tool} must ask when the Bot already runs on this Ask first Computer");
            };
            assert!(card.lasting_scope.is_none(), "{tool}");
            assert!(!card.reviewable, "{tool}");
            let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
            assert!(
                !summary.contains("set to run your Bots directly"),
                "an Ask first allowance must not read as Allow: {summary}"
            );

            let ManagementGate::Ask(tainted) =
                fixture.gate_tainted(tool, arguments.clone(), &created, true)
            else {
                panic!("{tool} in a tainted Run still asks");
            };
            assert!(tainted.lasting_scope.is_none(), "{tool}");
            assert!(!tainted.reviewable, "{tool}");

            let mut group = new_fixture(false);
            group
                .state
                .first_use_allowed
                .insert((group.bot, group.acting, group.computer));
            let group_arguments = match tool {
                SPACE_GRANT_COMPUTER => {
                    json!({"computer": group.computer, "bot": group.bot})
                }
                SPACE_MOVE_BOT => json!({"bot": group.bot, "computer": group.computer}),
                _ => unreachable!("only binding tools reach the Group subcase"),
            };
            let ManagementGate::Ask(group_card) =
                group.gate(tool, group_arguments.clone(), &created)
            else {
                panic!("{tool} in a Group still asks");
            };
            assert!(group_card.lasting_scope.is_none(), "{tool}");
            assert!(!group_card.reviewable, "{tool}");

            fixture.state.attended_runs.clear();
            let ManagementGate::Ask(unattended) = fixture.gate(tool, arguments.clone(), &created)
            else {
                panic!("{tool} unattended still asks");
            };
            assert!(unattended.lasting_scope.is_none(), "{tool}");
            assert!(!unattended.reviewable, "{tool}");
            fixture.state.attended_runs.insert(fixture.run.id);
        }

        // An Allow Local target still keeps its own confirmation card.
        fixture.set_policy(LocalExecutionPolicy::Allow);
        for (tool, arguments) in [(SPACE_GRANT_COMPUTER, grant), (SPACE_MOVE_BOT, move_bot)] {
            let ManagementGate::Ask(card) = fixture.gate(tool, arguments, &created) else {
                panic!("{tool} onto an Allow Local target asks");
            };
            assert!(card.lasting_scope.is_none(), "{tool}");
            assert!(!card.reviewable, "{tool}");
        }
    }

    #[test]
    fn a_new_bots_initial_instructions_run_unasked_only_on_a_clean_private_chat() {
        let mut fixture = new_fixture(true);
        let new_bot = fixture.add_bot(fixture.owner, None);
        fixture.run.actions = vec![create_action(new_bot)];
        let created = created_bots_in_run(&fixture.run);
        assert!(created.contains(&new_bot), "the create action is rebuilt");
        let update = json!({"bot": new_bot, "instructions": "Watch disk usage."});
        assert_eq!(
            fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created),
            ManagementGate::Allow
        );

        // Without the create in this Run it is an existing Bot and asks.
        let no_create = HashSet::new();
        let ManagementGate::Ask(card) = fixture.gate(SPACE_UPDATE_BOT, update.clone(), &no_create)
        else {
            panic!("an existing Bot's instructions ask");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());
        assert!(!card.reviewable);

        // A second rewrite of a Bot that already has instructions asks.
        fixture.state.bots.get_mut(&new_bot).unwrap().instructions =
            Some("Watch disk usage.".to_owned());
        let ManagementGate::Ask(card) = fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created)
        else {
            panic!("a second instruction rewrite asks");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);

        // Clearing them asks too.
        let clear = json!({"bot": new_bot, "clear_instructions": true});
        assert!(matches!(
            fixture.gate(SPACE_UPDATE_BOT, clear, &created),
            ManagementGate::Ask(_)
        ));

        // A tainted Run, a Group, or an unattended Run keeps the card.
        fixture.state.bots.get_mut(&new_bot).unwrap().instructions = None;
        let ManagementGate::Ask(card) =
            fixture.gate_tainted(SPACE_UPDATE_BOT, update.clone(), &created, true)
        else {
            panic!("a tainted Run asks");
        };
        assert!(!card.reviewable);
        let mut group = new_fixture(false);
        let group_bot = group.add_bot(group.owner, None);
        group.run.actions = vec![create_action(group_bot)];
        let group_created = created_bots_in_run(&group.run);
        assert!(matches!(
            group.gate(
                SPACE_UPDATE_BOT,
                json!({"bot": group_bot, "instructions": "Watch disk usage."}),
                &group_created
            ),
            ManagementGate::Ask(_)
        ));
        fixture.state.attended_runs.clear();
        assert!(matches!(
            fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created),
            ManagementGate::Ask(_)
        ));
    }

    #[test]
    fn new_bot_initial_instructions_on_an_allow_local_computer_still_ask() {
        let mut fixture = new_fixture(true);
        let new_bot = fixture.add_bot(fixture.owner, None);
        fixture.state.bots.get_mut(&new_bot).unwrap().computer = fixture.computer;
        fixture.run.actions = vec![create_action(new_bot)];
        let created = created_bots_in_run(&fixture.run);
        let update = json!({"bot": new_bot, "instructions": "Watch disk usage."});
        let call = space_management_call(SPACE_UPDATE_BOT, &update).unwrap();
        assert!(new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
        assert_eq!(
            fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created),
            ManagementGate::Allow,
            "a new Bot on an Ask first Computer still sets its instructions unasked"
        );

        fixture.set_policy(LocalExecutionPolicy::Allow);
        assert!(!new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
        let ManagementGate::Ask(card) = fixture.gate(SPACE_UPDATE_BOT, update, &created) else {
            panic!("a new Bot on an Allow Local Computer still previews its first instructions");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);
    }

    #[test]
    fn new_bot_initial_instructions_check_every_computer_it_can_use() {
        let mut fixture = new_fixture(true);
        let new_bot = fixture.add_bot(fixture.owner, None);
        fixture.run.actions = vec![create_action(new_bot)];
        let created = created_bots_in_run(&fixture.run);
        let update = json!({"bot": new_bot, "instructions": "Watch disk usage."});
        let call = space_management_call(SPACE_UPDATE_BOT, &update).unwrap();

        // A Hosted Home with a granted Ask-first Computer still takes the
        // initial-instruction shortcut until that Computer runs the Bot
        // without asking.
        fixture
            .state
            .computer_grants
            .insert((fixture.computer, new_bot));
        assert!(new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
        assert_eq!(
            fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created),
            ManagementGate::Allow
        );

        // A granted Allow Local Computer already runs the new Bot directly,
        // so a separate instruction write must preview it on a card.
        fixture.set_policy(LocalExecutionPolicy::Allow);
        assert!(!new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
        let ManagementGate::Ask(card) = fixture.gate(SPACE_UPDATE_BOT, update.clone(), &created)
        else {
            panic!("a granted Allow Local Computer previews the new Bot's instructions");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);

        // On Ask first, a prior allowance for this Bot on the granted Computer
        // is the same direct-execution boundary.
        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        fixture
            .state
            .first_use_allowed
            .insert((new_bot, fixture.acting, fixture.computer));
        assert!(!new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
        assert!(matches!(
            fixture.gate(SPACE_UPDATE_BOT, update, &created),
            ManagementGate::Ask(_)
        ));

        // Once the Bot no longer has that grant, its Hosted Home restores the
        // clean initial-instruction path.
        fixture
            .state
            .computer_grants
            .remove(&(fixture.computer, new_bot));
        assert!(new_bot_initial_instructions(
            &fixture.state,
            fixture.acting,
            &created,
            &fixture.run,
            &call
        ));
    }

    #[test]
    fn auto_review_is_stale_when_the_management_boundary_hardens_in_flight() {
        let mut fixture = new_fixture(true);
        fixture
            .state
            .insert_approval_mode(fixture.acting, ApprovalMode::Auto);
        let created = HashSet::new();
        let arguments = json!({"name": "Bob", "computer": fixture.computer});
        let call = loop_call(SPACE_CREATE_BOT, arguments.clone());
        let management = space_management_call(SPACE_CREATE_BOT, &arguments).unwrap();
        let stale = |fixture: &Fixture, approval_mode| {
            let review = ManagementReview {
                state: &fixture.state,
                acting: fixture.acting,
                run: &fixture.run,
                bot: &fixture.bot_view,
                call: &call,
                management: &management,
                created_bots: &created,
                external_taint: true,
                cwd: None,
                target_update_capability: None,
            };
            management_review_stale(&review, approval_mode)
        };
        assert!(
            !stale(&fixture, ApprovalMode::Auto),
            "an unchanged tainted create is still reviewable"
        );

        fixture.set_policy(LocalExecutionPolicy::Allow);
        assert!(
            stale(&fixture, ApprovalMode::Auto),
            "the target turning Allow is a hard boundary"
        );
        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        assert!(!stale(&fixture, ApprovalMode::Auto));

        assert!(
            stale(&fixture, ApprovalMode::Standard),
            "an approval mode change invalidates the review"
        );
        fixture.add_rule(RuleEffect::Ask, SPACE_CREATE_BOT);
        assert!(
            stale(&fixture, ApprovalMode::Auto),
            "a new explicit Ask rule invalidates the review"
        );

        let mut foreign = new_fixture(true);
        foreign
            .state
            .insert_approval_mode(foreign.acting, ApprovalMode::Auto);
        foreign
            .state
            .computers
            .get_mut(&foreign.computer)
            .unwrap()
            .owner = Id::new();
        assert!(
            management_review_stale(
                &ManagementReview {
                    state: &foreign.state,
                    acting: foreign.acting,
                    run: &foreign.run,
                    bot: &foreign.bot_view,
                    call: &call,
                    management: &management,
                    created_bots: &created,
                    external_taint: true,
                    cwd: None,
                    target_update_capability: None,
                },
                ApprovalMode::Auto,
            ),
            "a Computer that stops belonging to the acting User is a hard boundary"
        );
    }

    #[test]
    fn stale_auto_review_rebuilds_the_fallback_card_from_fresh_state() {
        let mut fixture = new_fixture(true);
        fixture
            .state
            .insert_approval_mode(fixture.acting, ApprovalMode::Auto);
        let created = HashSet::new();
        let arguments = json!({"name": "Bob", "computer": fixture.computer});
        let call = loop_call(SPACE_CREATE_BOT, arguments.clone());
        let management = space_management_call(SPACE_CREATE_BOT, &arguments).unwrap();
        let fallback = |fixture: &Fixture| {
            let review = ManagementReview {
                state: &fixture.state,
                acting: fixture.acting,
                run: &fixture.run,
                bot: &fixture.bot_view,
                call: &call,
                management: &management,
                created_bots: &created,
                external_taint: true,
                cwd: None,
                target_update_capability: None,
            };
            management_review_fallback(&review, ApprovalMode::Auto, None)
        };
        assert!(
            fallback(&fixture).is_none(),
            "an unchanged tainted create stays reviewable"
        );

        // The target hardening to Allow Local changes the summary the User
        // sees; the stale fallback must not reuse the pre-review sentence.
        fixture.set_policy(LocalExecutionPolicy::Allow);
        let fresh = fallback(&fixture).expect("the boundary change invalidates the review");
        assert!(
            fresh.summary.contains("set to run your Bots directly"),
            "fresh summary names the directly-executing target: {}",
            fresh.summary
        );
        assert!(fresh.rule.is_none());
        assert!(fresh.lasting_scope.is_none());

        // A new Ask rule invalidates the review and the fresh fallback card
        // names that rule instead of keeping the pre-review no-rule plan.
        fixture.set_policy(LocalExecutionPolicy::AskFirst);
        let ask_rule = fixture.add_rule(RuleEffect::Ask, SPACE_CREATE_BOT);
        let fresh = fallback(&fixture).expect("the new Ask rule invalidates the review");
        assert_eq!(fresh.rule, Some(ask_rule));
        assert!(fresh.lasting_scope.is_none());
        assert!(
            fresh.summary.contains("Create Bot \"Bob\""),
            "fresh summary names the create call: {}",
            fresh.summary
        );
    }

    #[test]
    fn update_computer_runs_unasked_only_under_the_owners_standing_consent() {
        let created = HashSet::new();
        let mut fixture = new_fixture(true);
        fixture.add_rule(RuleEffect::Allow, SPACE_UPDATE_COMPUTER);
        let arguments = json!({"computer": fixture.computer});

        // No update policy, or Ask: the owner's watched private Chat still
        // gets a card, and the card offers to make the machine automatic.
        for policy in [None, Some(ComputerUpdatePolicy::Ask)] {
            fixture
                .state
                .computers
                .get_mut(&fixture.computer)
                .unwrap()
                .update_policy = policy;
            let ManagementGate::Ask(card) =
                fixture.gate(SPACE_UPDATE_COMPUTER, arguments.clone(), &created)
            else {
                panic!("an Ask policy shows a card");
            };
            assert_eq!(
                card.lasting_scope,
                Some(neha::record::ApprovalScope::ComputerUpdate {
                    computer: fixture.computer
                })
            );
            assert!(card.rule.is_none(), "an Allow rule cannot cover an update");
            assert!(
                !card.reviewable,
                "Auto review never judges a Computer update"
            );
        }
        let summary = space_management_summary(
            &fixture.state,
            fixture.acting,
            &space_management_call(SPACE_UPDATE_COMPUTER, &arguments).unwrap(),
            None,
        );
        assert!(
            summary.contains("Update Neha on Computer \"pluto\""),
            "{summary}"
        );

        // The standing consent: the owner's watched, clean private Chat and a
        // machine set to update automatically run without a card.
        fixture
            .state
            .computers
            .get_mut(&fixture.computer)
            .unwrap()
            .update_policy = Some(ComputerUpdatePolicy::Auto);
        assert!(matches!(
            fixture.gate(SPACE_UPDATE_COMPUTER, arguments.clone(), &created),
            ManagementGate::Allow
        ));

        // Everything else asks, and never offers to make it lasting: an
        // unattended Run, external content, a shared container, or another
        // User's machine, even though the policy says Auto.
        fixture.state.attended_runs.clear();
        let ManagementGate::Ask(card) =
            fixture.gate(SPACE_UPDATE_COMPUTER, arguments.clone(), &created)
        else {
            panic!("an unattended Run asks");
        };
        assert!(
            card.lasting_scope.is_none(),
            "unattended answers are one-time"
        );
        fixture.state.attended_runs.insert(fixture.run.id);
        let ManagementGate::Ask(card) =
            fixture.gate_tainted(SPACE_UPDATE_COMPUTER, arguments.clone(), &created, true)
        else {
            panic!("a tainted Run asks");
        };
        assert!(card.lasting_scope.is_none(), "tainted answers are one-time");
        let mut group = new_fixture(false);
        group
            .state
            .computers
            .get_mut(&group.computer)
            .unwrap()
            .update_policy = Some(ComputerUpdatePolicy::Auto);
        let ManagementGate::Ask(card) = group.gate(
            SPACE_UPDATE_COMPUTER,
            json!({"computer": group.computer}),
            &created,
        ) else {
            panic!("a Group asks");
        };
        assert!(
            card.lasting_scope.is_none(),
            "a shared container answers once"
        );
        let mut other = new_fixture(true);
        other
            .state
            .computers
            .get_mut(&other.computer)
            .unwrap()
            .update_policy = Some(ComputerUpdatePolicy::Auto);
        other
            .state
            .computers
            .get_mut(&other.computer)
            .unwrap()
            .owner = Id::new();
        assert!(matches!(
            other.gate(SPACE_UPDATE_COMPUTER, arguments.clone(), &created),
            ManagementGate::Ask(_)
        ));

        // Non-OneClick (DesktopApp, ManualOnly, or offline/None) targets must
        // never offer the lasting Auto policy or bypass confirmation even when
        // the record holds Auto.
        for capability in [
            Some(neha::computer::ComputerUpdateCapability::DesktopApp),
            Some(neha::computer::ComputerUpdateCapability::ManualOnly {
                reason: neha::computer::UpdateUnavailableReason::PackageManager,
            }),
            None,
        ] {
            let ManagementGate::Ask(card) = fixture.gate_with_capability(
                SPACE_UPDATE_COMPUTER,
                arguments.clone(),
                &created,
                false,
                capability,
            ) else {
                panic!("non-OneClick Computers must always ask");
            };
            assert!(
                card.lasting_scope.is_none(),
                "non-OneClick Computers must not offer Auto policy"
            );
        }
    }

    #[test]
    fn delete_bot_stays_a_hard_boundary() {
        let fixture = new_fixture(true);
        let created = HashSet::new();
        let ManagementGate::Ask(card) =
            fixture.gate(SPACE_DELETE_BOT, json!({"bot": fixture.bot}), &created)
        else {
            panic!("deleting a Bot always asks");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);
    }

    #[test]
    fn create_invite_always_asks_and_its_summary_names_target_uses_and_expiry() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        fixture.add_rule(RuleEffect::Allow, SPACE_CREATE_INVITATION);
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            fixture.state.insert_approval_mode(fixture.acting, mode);
            let ManagementGate::Ask(card) =
                fixture.gate(SPACE_CREATE_INVITATION, json!({}), &created)
            else {
                panic!("space_create_invitation always asks");
            };
            assert!(card.lasting_scope.is_none());
            assert!(!card.reviewable, "Auto review never judges an invite");
            assert!(card.rule.is_none(), "an Allow rule cannot cover an invite");
        }
        let group = new_fixture(false);
        let call = space_management_call(
            SPACE_CREATE_INVITATION,
            &json!({"landing_kind": "group", "landing_id": group.run.chat, "max_uses": 3}),
        )
        .unwrap();
        let summary = space_management_summary(&group.state, group.acting, &call, None);
        assert!(summary.contains("Team"), "{summary}");
        assert!(summary.contains("3 uses"), "{summary}");
        assert!(summary.contains("7 days"), "{summary}");
        let plain = space_management_call(SPACE_CREATE_INVITATION, &json!({})).unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &plain, None);
        assert!(summary.contains("1 use"), "{summary}");
        assert!(summary.contains("7 days"), "{summary}");
        assert!(!summary.contains("http"), "{summary}");
    }

    #[test]
    fn installing_a_remote_mcp_url_always_asks_once_and_offers_no_lasting_answer() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        fixture.add_rule(RuleEffect::Allow, SPACE_INSTALL_MCP_URL);
        for tainted in [false, true] {
            for mode in [
                ApprovalMode::Standard,
                ApprovalMode::NeverAsk,
                ApprovalMode::Auto,
            ] {
                fixture.state.insert_approval_mode(fixture.acting, mode);
                let ManagementGate::Ask(card) = fixture.gate_tainted(
                    SPACE_INSTALL_MCP_URL,
                    json!({"url": "https://mcp.example.com/mcp"}),
                    &created,
                    tainted,
                ) else {
                    panic!("space_install_mcp_url always asks");
                };
                assert!(card.lasting_scope.is_none());
                assert!(
                    !card.reviewable,
                    "Auto review never judges a remote MCP URL install"
                );
                assert!(
                    card.rule.is_none(),
                    "an Allow rule cannot cover a remote MCP URL install"
                );
            }
        }
    }

    #[test]
    fn create_bot_summary_names_the_machine_and_previews_instructions() {
        let mut fixture = new_fixture(true);
        let long = "x".repeat(300);
        let call = space_management_call(
            SPACE_CREATE_BOT,
            &json!({
                "name": "Bob",
                "computer": fixture.computer,
                "instructions": long,
            }),
        )
        .unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(summary.contains("\"Bob\""), "{summary}");
        assert!(summary.contains("\"pluto\""), "{summary}");
        assert!(
            !summary.contains(&fixture.computer.to_string()),
            "the card names the machine, not its identifier: {summary}"
        );
        assert!(summary.contains("instructions"), "{summary}");
        assert!(
            summary.contains('…'),
            "the instructions preview is clipped: {summary}"
        );
        assert!(summary.len() < 1_000, "{summary}");

        fixture.set_policy(LocalExecutionPolicy::Allow);
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(
            summary.contains("set to run your Bots directly"),
            "an Allow target says so on the card: {summary}"
        );

        let hosted = space_management_call(
            SPACE_CREATE_BOT,
            &json!({"name": "Bob", "computer": "hosted"}),
        )
        .unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &hosted, None);
        assert!(summary.contains("new Hosted Computer"), "{summary}");
        assert!(
            !summary.contains("set to run your Bots directly"),
            "{summary}"
        );

        let foreign = fixture.add_computer(Id::new(), "local", "allow");
        let foreign_call = space_management_call(
            SPACE_CREATE_BOT,
            &json!({"name": "Bob", "computer": foreign}),
        )
        .unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &foreign_call, None);
        assert!(
            !summary.contains(&foreign.to_string()),
            "the card never prints a foreign Computer identifier: {summary}"
        );
        assert!(summary.contains("on a Computer"), "{summary}");
    }

    #[test]
    fn bot_capability_bindings_take_the_state_derived_boundary() {
        let mut fixture = new_fixture(true);
        let created = HashSet::new();
        let args = json!({
            "name": "Bob",
            "computer": fixture.computer,
            "plugins": ["coding"],
        });
        fixture.add_installed_plugin("coding", &["coding"], &[]);
        assert_eq!(
            fixture.gate(SPACE_CREATE_BOT, args.clone(), &created),
            ManagementGate::Allow,
            "an installed scriptless no-MCP plugin runs unasked in a clean private Chat"
        );
        let call = space_management_call(SPACE_CREATE_BOT, &args).unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(summary.contains("enable plugin: coding"), "{summary}");

        // An installed Plugin with an MCP server always asks once.
        fixture.add_installed_plugin("github", &["github"], &[Id::new()]);
        let github = json!({
            "name": "Bob",
            "computer": fixture.computer,
            "plugins": ["github"],
        });
        let ManagementGate::Ask(card) = fixture.gate(SPACE_CREATE_BOT, github, &created) else {
            panic!("a Plugin with an MCP server asks once");
        };
        assert!(card.lasting_scope.is_none());
        assert!(!card.reviewable);
        fixture.add_rule(RuleEffect::Allow, SPACE_CREATE_BOT);
        assert!(matches!(
            fixture.gate(
                SPACE_CREATE_BOT,
                json!({
                    "name": "Bob",
                    "computer": fixture.computer,
                    "plugins": ["github"],
                }),
                &created
            ),
            ManagementGate::Ask(_)
        ));

        // A Space Skill with a script is a capability change too.
        let scripted = fixture.add_space_skill("mail", true);
        let call = space_management_call(
            SPACE_CREATE_BOT,
            &json!({
                "name": "Bob",
                "computer": fixture.computer,
                "skills": [scripted],
            }),
        )
        .unwrap();
        let ManagementGate::Ask(card) = fixture.gate(
            SPACE_CREATE_BOT,
            json!({
                "name": "Bob",
                "computer": fixture.computer,
                "skills": [scripted],
            }),
            &created,
        ) else {
            panic!("a scripted Skill asks once");
        };
        assert!(card.lasting_scope.is_none());
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(summary.contains("enable skill: mail"), "{summary}");

        // Installing an uninstalled official Plugin needs an Admin and asks
        // once; the card names the install.
        let mut installing = new_fixture(true);
        installing.set_admin(installing.acting, true);
        let args = json!({
            "name": "Bob",
            "computer": installing.computer,
            "plugins": ["linear"],
        });
        let ManagementGate::Ask(card) = installing.gate(SPACE_CREATE_BOT, args.clone(), &created)
        else {
            panic!("an official Plugin install asks once");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());
        assert!(!card.reviewable);
        let call = space_management_call(SPACE_CREATE_BOT, &args).unwrap();
        let summary = space_management_summary(&installing.state, installing.acting, &call, None);
        assert!(
            summary.contains("install official plugin: linear"),
            "{summary}"
        );

        // Outside the clean attended private Chat the safe binding asks too.
        let mut group = new_fixture(false);
        group.add_installed_plugin("coding", &["coding"], &[]);
        group.add_rule(RuleEffect::Allow, SPACE_CREATE_BOT);
        let ManagementGate::Ask(card) = group.gate(
            SPACE_CREATE_BOT,
            json!({
                "name": "Bob",
                "computer": group.computer,
                "plugins": ["coding"],
            }),
            &created,
        ) else {
            panic!("a Group create with a Plugin asks even under an Allow rule");
        };
        assert!(card.lasting_scope.is_none());
        assert!(card.rule.is_none());
        assert!(!card.reviewable);
        let mut tainted = new_fixture(true);
        tainted.add_installed_plugin("coding", &["coding"], &[]);
        assert!(matches!(
            tainted.gate_tainted(
                SPACE_CREATE_BOT,
                json!({
                    "name": "Bob",
                    "computer": tainted.computer,
                    "plugins": ["coding"],
                }),
                &created,
                true
            ),
            ManagementGate::Ask(_)
        ));
        let mut unattended = new_fixture(true);
        unattended.add_installed_plugin("coding", &["coding"], &[]);
        unattended.state.attended_runs.clear();
        assert!(matches!(
            unattended.gate(
                SPACE_CREATE_BOT,
                json!({
                    "name": "Bob",
                    "computer": unattended.computer,
                    "plugins": ["coding"],
                }),
                &created
            ),
            ManagementGate::Ask(_)
        ));

        // Any capability change on an existing Bot asks once in every context.
        let bot = fixture.add_bot(fixture.owner, None);
        for arguments in [
            json!({"bot": bot, "enable_plugins": ["coding"]}),
            json!({"bot": bot, "disable_plugins": ["github"]}),
            json!({"bot": bot, "enable_skills": [scripted]}),
            json!({"bot": bot, "disable_skills": [scripted]}),
        ] {
            let ManagementGate::Ask(card) =
                fixture.gate(SPACE_UPDATE_BOT, arguments.clone(), &created)
            else {
                panic!("a Bot capability update asks once: {arguments}");
            };
            assert!(card.lasting_scope.is_none(), "{arguments}");
            assert!(!card.reviewable, "{arguments}");
        }
        let call = space_management_call(
            SPACE_UPDATE_BOT,
            &json!({"bot": bot, "enable_plugins": ["coding"], "disable_skills": [scripted]}),
        )
        .unwrap();
        let summary = space_management_summary(&fixture.state, fixture.acting, &call, None);
        assert!(summary.contains("enable plugin: coding"), "{summary}");
        assert!(summary.contains("disable skill: mail"), "{summary}");
    }
}

#[test]
fn minimal_prompts_never_skip_a_tainted_automation_write() {
    use neha::record::{ApprovalMode, ComputerSharing, LocalExecutionPolicy, RunStatus};
    use neha_record::state::{BotView, ChatView, State};

    let owner = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let computer = neha::id::Id::new();
    let mut state = State::default();
    state.bots.insert(
        bot,
        serde_json::from_value::<BotView>(serde_json::json!({
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
        }))
        .unwrap(),
    );
    state.computers.insert(
        computer,
        neha_record::entities::recorded_computer(
            computer,
            owner,
            "local".to_owned(),
            "/tmp/workspace".to_owned(),
            "Mac".to_owned(),
            ComputerSharing::Exclusive,
            false,
            None,
            Some(LocalExecutionPolicy::Allow),
            None,
        )
        .unwrap(),
    );
    let chat_view: ChatView = serde_json::from_value(serde_json::json!({
        "id": chat,
        "owner": owner,
        "bot": bot,
    }))
    .unwrap();
    state.chats.insert(chat, chat_view);
    let run = neha::id::Id::new();
    let mut run_view: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
        "id": run,
        "chat": chat,
        "bot": bot,
        "acting": owner,
        "command": neha::id::Id::new(),
        "message": neha::id::Id::new(),
        "seq": "1",
        "status": RunStatus::Running,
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
    run_view.computer = Some(computer);
    run_view.origin = neha::record::RunOrigin::User;
    state.runs.insert(run, run_view.clone());
    state.attended_runs.insert(run);

    let skips = |state: &State, run: &neha_record::state::RunView, tool: &str, mode| {
        super::review::minimal_prompts_skips_tainted_write(state, run, tool, mode)
    };
    assert!(
        !skips(
            &state,
            &run_view,
            neha_loop::tools::AUTOMATION_CREATE,
            ApprovalMode::NeverAsk
        ),
        "Minimal prompts never skips a tainted automation_create"
    );
    assert!(
        !skips(
            &state,
            &run_view,
            neha_loop::tools::AUTOMATION_UPDATE,
            ApprovalMode::NeverAsk
        ),
        "Minimal prompts never skips a tainted automation_update"
    );
    assert!(
        skips(&state, &run_view, "remember", ApprovalMode::NeverAsk),
        "a routine tainted write in owner-watched solo work keeps its skip"
    );
    assert!(
        !skips(&state, &run_view, "remember", ApprovalMode::Standard),
        "Standard never skips a tainted Automation write"
    );
    // A clean OwnerSchedule never takes the generic Minimal skip: its Local
    // machine actions are handled by the local planner's own predicate (Run
    // directly, a consented Ask once Bot, or Minimal prompts), and unattended
    // Space MCP, management, or Automation writes keep their cards.
    let work = neha::id::Id::new();
    state.automation.insert(
        work,
        neha_record::state::AutomationView {
            work,
            bot,
            conversation: chat,
            creator: owner,
            name: "Daily".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                at: None,
                every_seconds: Some(300),
                daily: None,
                weekly: None,
                monthly: None,
                workdays: None,
            }),
            prompt: "check".to_owned(),
            prompt_author: Some(owner),
            time_zone: "UTC".to_owned(),
            paused: false,
            done: false,
            next_due: None,
            failures: 0,
            seq: neha::seq::Seq::from_i64(1).unwrap(),
            trigger_generation: 0,
            last_failed_run: None,
            fingerprint: None,
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        },
    );
    let mut schedule = run_view.clone();
    schedule.id = neha::id::Id::new();
    schedule.origin = neha::record::RunOrigin::Automation;
    schedule.automation = Some(work);
    schedule.origin_automation = Some(work);
    assert!(
        !super::approval::minimal_prompts_may_skip_with_taint(&state, &schedule, false),
        "a clean OwnerSchedule never takes the generic Minimal skip"
    );
    assert!(
        !super::approval::minimal_prompts_may_skip_with_taint(&state, &schedule, true),
        "an externally tainted OwnerSchedule never skips in Minimal prompts"
    );
    // A shared container keeps its card even in Minimal prompts.
    state.chats.get_mut(&chat).unwrap().owner = neha::id::Id::new();
    assert!(!skips(
        &state,
        &run_view,
        "remember",
        ApprovalMode::NeverAsk
    ));
}
