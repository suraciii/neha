#[tokio::test]
async fn a_drain_while_the_bot_gate_is_held_refuses_the_action_start() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use neha::record::{Author, EventDraft, EventKind};

    use super::{PromptParts, RunLog};
    use crate::commands::fixtures::TestSpace;
    use crate::state::AccessView;

    let space = TestSpace::open().await;
    let run = crate::commands::fixtures::run_view(None);
    let (bot, chat, acting, run_id) = (run.bot, run.chat, run.acting, run.id);
    space
        .state
        .write()
        .expect("the Space state")
        .runs
        .insert(run_id, run);
    let log = RunLog {
        plane: space.plane.as_ref(),
        deps: space.deps(),
        bot,
        acting,
        run: run_id,
        chat,
        cwd: None,
        access: AccessView {
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        },
        cards: Arc::new(Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Test Bot".to_owned(),
            bot,
            chat,
            run: run_id,
            acting,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: std::collections::HashMap::new(),
            runtime: space.plane.runtime.clone(),
        },
        history_cursors: Vec::new(),
    };

    // Hold the Bot's gate while the Action start waits for it, begin the
    // drain, then release the gate: the start must be refused under it.
    let gate = space.plane.runs.gate(bot).await;
    let draft = EventDraft::new(
        EventKind::ActionStarted,
        Author::Bot(bot),
        serde_json::json!({"run": run_id}),
    )
    .acting(acting);
    let mut append = Box::pin(log.append_action_started(vec![draft]));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut append)
            .await
            .is_err(),
        "the Action start waits for the Bot gate"
    );

    space.plane.runs.begin_drain();
    drop(gate);

    let error = append
        .await
        .expect_err("a drain while the gate is held refuses the Action start");
    assert!(matches!(error, super::LoopError::Draining), "{error:?}");
    assert!(
        space
            .state
            .read()
            .expect("the Space state")
            .runs
            .get(&run_id)
            .is_some_and(|run| run.actions.is_empty()),
        "no ActionStarted reached the record"
    );
}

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
        crate::state::RunStatus::Succeeded,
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
    assert_eq!(decoded.status, crate::state::RunStatus::Succeeded);
    assert_eq!(decoded.reply, Some(reply));
    assert_eq!(decoded.usage, Some(usage));
    assert_eq!(decoded.error, None);
}

use std::time::Duration;

use neha::record::RunOrigin;
use neha::time::Timestamp;

use super::{BudgetExceeded, exceeded_budget};
use crate::config::LimitsConfig;

#[test]
fn a_draining_computer_names_the_reason_its_run_must_stop() {
    use crate::state::{HotControlState, RunStatus, SharedState};

    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let computer = neha::id::Id::new();
    let mut run = crate::commands::fixtures::run_view(None);
    run.computer = Some(computer);
    run.status = RunStatus::Running;
    let state = SharedState::from_state(HotControlState::default());
    state.write().unwrap().runs.insert(run.id, run.clone());

    assert_eq!(
        super::draining_refusal(Some(worker.as_ref()), &state, run.id),
        None,
        "a Computer that is not draining admits its Run"
    );
    worker.mark_draining(computer, "Hosted Computers are paused");
    assert_eq!(
        super::draining_refusal(Some(worker.as_ref()), &state, run.id).as_deref(),
        Some("Hosted Computers are paused"),
        "the refusal the Computer entered drains every Run bound to it"
    );
    worker.clear_draining(computer);
    assert_eq!(
        super::draining_refusal(Some(worker.as_ref()), &state, run.id),
        None
    );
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

/// A successful `space_read_context` Page read taints the live Run, while a
/// Thread read and a refused Page read leave it clean.
///
/// The tool names either a Task Thread or a Library Page. Only the Page body
/// is text the Run did not write, so only a successful Page read can taint.
#[tokio::test]
async fn a_successful_library_page_read_taints_the_live_run() {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha_loop::Recorder as _;

    use super::{Compactor, PromptParts, RunLog, RunRecorder};
    use crate::commands::fixtures::TestSpace;
    use crate::state::AccessView;

    let space = TestSpace::open().await;
    let run = crate::commands::fixtures::run_view(None);
    let (bot, chat, acting, run_id) = (run.bot, run.chat, run.acting, run.id);
    space
        .state
        .write()
        .expect("the Space state")
        .runs
        .insert(run_id, run);
    let log = RunLog {
        plane: space.plane.as_ref(),
        deps: space.deps(),
        bot,
        acting,
        run: run_id,
        chat,
        cwd: None,
        access: AccessView {
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        },
        cards: Arc::new(Mutex::new(HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Test Bot".to_owned(),
            bot,
            chat,
            run: run_id,
            acting,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            runtime: space.plane.runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    let model = crate::model::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap();
    let mut recorder = RunRecorder {
        log,
        model_name: "test-model".to_owned(),
        thinking_level: None,
        reasoning_redactor: None,
        call_index: crate::bot::run::CallIndex::default(),
        mcp: super::McpCatalog::default(),
        identities: HashMap::new(),
        pending_takeover: None,
        recorded_takeover_wait: false,
        meter: None,
        compactor: Compactor {
            client: &model,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: String::new(),
            model: "test-model".to_owned(),
            provider: "test-provider".to_owned(),
            provider_scope: neha::usage::ProviderScope::Space,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            thinking: None,
            reads_images: true,
            context_window: 0,
            model_max_output: 100,
            budget: None,
            meter: None,
            cache_key: None,
        },
        trusted_mcp: crate::bot::run::TrustedMcp::default(),
        tainted: false,
        instruction: crate::bot::run::InstructionState::default(),
    };

    let board = neha::id::Id::new();
    let tool = neha_loop::tools::SPACE_READ_CONTEXT.to_owned();
    let dispatched = neha_loop::Dispatched::default();

    let thread = neha::id::Id::new();
    recorder
        .action_started(
            1,
            thread,
            tool.clone(),
            serde_json::json!({"board": board, "thread": neha::id::Id::new()}),
            &dispatched,
            &[],
        )
        .await
        .unwrap();
    recorder
        .action_finished(
            1,
            thread,
            tool.clone(),
            neha_computer::ActionStatus::Succeeded,
            neha_computer::ToolOutput::full("{\"messages\":[]}"),
            None,
            None,
            &[],
        )
        .await
        .unwrap();
    assert!(
        !recorder.tainted,
        "a Task Thread read stays inside the Space's trusted circle"
    );

    let missing = neha::id::Id::new();
    recorder
        .action_started(
            1,
            missing,
            tool.clone(),
            serde_json::json!({"board": board, "page": neha::id::Id::new()}),
            &dispatched,
            &[],
        )
        .await
        .unwrap();
    recorder
        .action_finished(
            1,
            missing,
            tool.clone(),
            neha_computer::ActionStatus::Failed,
            neha_computer::ToolOutput::full("no such Page"),
            Some("no such Page".to_owned()),
            None,
            &[],
        )
        .await
        .unwrap();
    assert!(
        !recorder.tainted,
        "a refused or missing Page carries no external body"
    );

    let page = neha::id::Id::new();
    recorder
        .action_started(
            1,
            page,
            tool.clone(),
            serde_json::json!({"board": board, "page": neha::id::Id::new()}),
            &dispatched,
            &[],
        )
        .await
        .unwrap();
    recorder
        .action_finished(
            1,
            page,
            tool,
            neha_computer::ActionStatus::Succeeded,
            neha_computer::ToolOutput::full("{\"content\":\"external HTML\"}"),
            None,
            None,
            &[],
        )
        .await
        .unwrap();
    assert!(
        recorder.tainted,
        "a Library Page body the Run did not write marks the live Run tainted"
    );
}

#[test]
fn a_shell_ask_rule_covers_a_managed_start() {
    use neha::id::Id;
    use neha::record::RuleEffect;
    use neha::seq::Seq;

    let (bot, user) = (Id::new(), Id::new());
    let rule = |tool: &str| crate::state::RuleView {
        rule: Id::new(),
        bot,
        user,
        effect: RuleEffect::Ask,
        tool: tool.to_owned(),
        command_prefix: None,
        path_prefix: None,
        server: None,
        skill: None,
        script: None,
        screen: false,
        app_computer: None,
        computer: None,
        seq: Seq::ZERO,
    };
    let shell = [rule("shell")];
    let shell: Vec<&crate::state::RuleView> = shell.iter().collect();
    assert!(super::explicit_ask_rule(
        &shell,
        user,
        neha_loop::tools::PROCESS_START
    ));
    assert!(super::explicit_ask_rule(
        &shell,
        user,
        neha_loop::tools::SHELL
    ));
    assert!(!super::explicit_ask_rule(
        &shell,
        Id::new(),
        neha_loop::tools::SHELL
    ));
    // A rule stored under the managed tool's own name is not what the
    // planner looks up, so it never covers the call.
    let process = [rule("process_start")];
    let process: Vec<&crate::state::RuleView> = process.iter().collect();
    assert!(!super::explicit_ask_rule(
        &process,
        user,
        neha_loop::tools::PROCESS_START
    ));
}
