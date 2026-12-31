//! Local trust tiers, OwnerSchedule modes, SSH runtime Allow, and Bot-created
//! Task provenance with taint propagation.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{
    ApprovalMode, ApprovalReason, ApprovalScope, Author, AutomationSchedule, AutomationTrigger,
    AutomationWatch, AutomationWebhook, ComputerSharing, EventDraft, EventKind,
    LocalExecutionPolicy, RunOrigin, SkillLibrary, SkillScript, TaskState, WebhookAuthMode,
};
use neha_loop::tools::{
    BoardTaskArguments, CreateBoardArguments, RouteToBoardArguments, SpaceManagementCall,
};
use serde_json::json;

use crate::commands::fixtures::{TestSpace, bot_view, call, run_view};
use crate::commands::tests::test_support::{primary_bot_fixture, run_log_for};
use neha_bot::run::journal::{
    ApprovalPlan, PromptParts, RunLog, plan_approval_async, plan_approval_bound,
};
use neha_record::state::{
    AccessView, AutomationView, BotView, ChatView, PluginView, RunStatus, RunView, SkillView,
    StateCollections,
};

struct Panel {
    space: TestSpace,
    bot: BotView,
    run: RunView,
    computer: Id,
    work: Id,
}

async fn local_panel(policy: LocalExecutionPolicy) -> Panel {
    panel("local", Some(policy)).await
}

async fn ssh_panel() -> Panel {
    panel("ssh", None).await
}

async fn panel(kind: &str, policy: Option<LocalExecutionPolicy>) -> Panel {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let mut bot = bot_view();
    bot.owner = owner;
    bot.computer = computer;
    bot.chat = Id::new();
    let mut run = run_view(None);
    run.bot = bot.id;
    run.chat = bot.chat;
    run.acting = owner;
    run.computer = Some(computer);
    run.status = RunStatus::Running;
    run.origin = RunOrigin::User;
    let view = neha_record::entities::recorded_computer(
        computer,
        owner,
        kind.to_owned(),
        "/tmp".to_owned(),
        "Machine".to_owned(),
        ComputerSharing::Exclusive,
        false,
        (kind == "ssh").then(|| neha::record::SshComputerConfig {
            host: "build.example.com".to_owned(),
            port: 22,
            username: "ada".to_owned(),
            host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            auth_kind: neha::record::SshAuthKind::PrivateKey,
            read_only: false,
        }),
        policy,
        None,
    )
    .expect("a Computer view");
    let work = Id::new();
    {
        let mut state = space.state.write().expect("the Space state");
        state.computers.insert(computer, view);
        state.computer_order.push(computer);
        state.chats.insert(
            bot.chat,
            serde_json::from_value::<ChatView>(json!({
                "id": bot.chat,
                "owner": owner,
                "bot": bot.id,
            }))
            .unwrap(),
        );
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run.id, run.clone());
        state.attended_runs.insert(run.id);
        state.automation.insert(
            work,
            AutomationView {
                work,
                bot: bot.id,
                conversation: bot.chat,
                creator: owner,
                name: "Daily".to_owned(),
                trigger: AutomationTrigger::Schedule(AutomationSchedule {
                    at: None,
                    every_seconds: Some(300),
                    daily: None,
                    weekly: None,
                    monthly: None,
                    workdays: None,
                }),
                prompt: "run the check".to_owned(),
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
    }
    if kind == "local" {
        let (frames, _incoming) = tokio::sync::mpsc::channel(1);
        space.plane.links.connect(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
        );
    }
    Panel {
        space,
        bot,
        run,
        computer,
        work,
    }
}

impl Panel {
    fn log(&self) -> RunLog<'_> {
        RunLog {
            plane: self.space.deps().plane.as_ref(),
            deps: self.space.deps(),
            bot: self.bot.id,
            acting: self.bot.owner,
            run: self.run.id,
            chat: self.bot.chat,
            cwd: None,
            access: AccessView::default(),
            cards: Arc::new(Mutex::new(HashMap::new())),
            card_locks: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashMap::new()),
            ),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Scout".to_owned(),
                bot: self.bot.id,
                chat: self.bot.chat,
                run: self.run.id,
                acting: self.bot.owner,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                capabilities: neha_bot::run::PromptCapabilities::default(),
                runtime: self.space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        }
    }

    fn plan(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
        let log = self.log();
        let state = self.space.state.read().expect("the Space state");
        plan_approval_bound(&state, &log, &call(tool, arguments), None).expect("the plan resolves")
    }

    fn make_owner_schedule(&self, policy: LocalExecutionPolicy) {
        let mut state = self.space.state.write().expect("the Space state");
        state
            .computers
            .get_mut(&self.computer)
            .expect("the Computer")
            .execution_policy = Some(policy);
        let run = state.runs.get_mut(&self.run.id).expect("the Run");
        run.origin = RunOrigin::Automation;
        run.origin_attended = false;
        run.origin_automation = Some(self.work);
        run.automation = Some(self.work);
        run.computer = Some(self.computer);
        state.attended_runs.remove(&self.run.id);
    }

    fn set_mode(&self, mode: ApprovalMode) {
        self.space
            .state
            .write()
            .expect("the Space state")
            .approval_modes
            .insert(self.bot.owner, mode);
    }
}

fn shell(command: &str) -> serde_json::Value {
    json!({"command": command})
}

#[test]
fn owner_schedule_modes_follow_the_tier() {
    // Run the async fixture setup on a current-thread runtime so the tests stay
    // synchronous and deterministic.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);

        // Minimal prompts + machine Allow runs the mutation silently.
        panel.set_mode(ApprovalMode::NeverAsk);
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
            ApprovalPlan::Allow(_)
        ));
        // Minimal prompts skips a clean owner Schedule's routine Local
        // confirmation under every machine policy, even before a first use.
        for policy in [
            LocalExecutionPolicy::AskFirst,
            LocalExecutionPolicy::AskEvery,
        ] {
            {
                let mut state = panel.space.state.write().expect("the Space state");
                state
                    .computers
                    .get_mut(&panel.computer)
                    .expect("the Computer")
                    .execution_policy = Some(policy);
            }
            assert!(
                matches!(
                    panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
                    ApprovalPlan::Allow(_)
                ),
                "Minimal prompts skips a clean schedule mutation under {policy:?}"
            );
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
        }

        // Standard runs a clean OwnerSchedule silently on a Local Computer set
        // to Run directly, matching the SSH runtime Allow.
        panel.set_mode(ApprovalMode::Standard);
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("ls")),
            ApprovalPlan::Allow(_)
        ));

        // Standard with an unconfirmed Ask once Bot or Ask every time asks
        // with a narrowed Rule card, including for a read-only shell command:
        // no shell whitelist special case exists.
        for policy in [
            LocalExecutionPolicy::AskFirst,
            LocalExecutionPolicy::AskEvery,
        ] {
            {
                let mut state = panel.space.state.write().expect("the Space state");
                state
                    .computers
                    .get_mut(&panel.computer)
                    .expect("the Computer")
                    .execution_policy = Some(policy);
            }
            for command in ["mkdir build", "ls"] {
                let card = match panel.plan(neha_loop::tools::SHELL, shell(command)) {
                    ApprovalPlan::Wait(card) => card,
                    _ => panic!("Standard schedule {command} must ask under {policy:?}"),
                };
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert!(!card.auto_review);
                assert!(!matches!(
                    card.lasting_scope,
                    Some(ApprovalScope::LocalComputer { .. })
                ));
            }
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Standard schedule mutation must ask under Ask every time"),
        };
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::Shell {
                prefix: "mkdir".to_owned()
            }),
            "the schedule card offers a narrowed scope, never the whole machine"
        );

        // An existing Allow rule answers the next scheduled occurrence even
        // when the machine policy would otherwise ask.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.rules.push(
                serde_json::from_value(json!({
                    "rule": Id::new(),
                    "bot": panel.bot.id,
                    "user": panel.bot.owner,
                    "effect": "allow",
                    "tool": "shell",
                    "command_prefix": "mkdir",
                    "path_prefix": null,
                    "server": null,
                    "skill": null,
                    "script": null,
                    "screen": false,
                    "app_computer": null,
                    "computer": panel.computer,
                    "seq": "1",
                }))
                .unwrap(),
            );
        }
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
            ApprovalPlan::Allow(_)
        ));

        // Auto review hands every mutation to the reviewer, while reads and
        // read-only commands stay card-free.
        panel.set_mode(ApprovalMode::Auto);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.rules.clear();
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Auto review schedule mutation must be reviewable"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("ls")),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(neha_loop::tools::READ_FILE, json!({"path": "a.txt"})),
            ApprovalPlan::Allow(_)
        ));

        // Minimal prompts still raises an explicit Ask rule.
        panel.set_mode(ApprovalMode::NeverAsk);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.rules.push(
                serde_json::from_value(json!({
                    "rule": Id::new(),
                    "bot": panel.bot.id,
                    "user": panel.bot.owner,
                    "effect": "ask",
                    "tool": "shell",
                    "command_prefix": "mkdir",
                    "path_prefix": null,
                    "server": null,
                    "skill": null,
                    "script": null,
                    "screen": false,
                    "app_computer": null,
                    "computer": panel.computer,
                    "seq": "1",
                }))
                .unwrap(),
            );
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("an explicit Ask rule must ask"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review);
    });
}

#[test]
fn process_write_branch_matches_the_owner_schedule_rules() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        let write = json!({"session": "s1", "input": "y\n"});

        // The watched owner Run takes the local Allow policy.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }
        assert!(matches!(
            panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
            ApprovalPlan::Allow(_)
        ));

        // The scheduled Run follows the same three modes as the main branch.
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        assert!(matches!(
            panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
            ApprovalPlan::Allow(_)
        ));

        // Standard runs a clean schedule process write silently for an Ask
        // once Bot the owner already confirmed, matching Run directly.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        assert!(
            matches!(
                panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
                ApprovalPlan::Allow(_)
            ),
            "a consented Ask once Bot runs a clean schedule process_write silently under Standard"
        );
        // Without that lasting consent, Ask once keeps the narrowed Rule card,
        // and Ask every time always asks in Standard.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .remove(&(panel.bot.id, panel.bot.owner, panel.computer));
        }
        let card = match panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Standard schedule process_write must ask for an unconfirmed Ask once Bot"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review);
        assert!(!matches!(
            card.lasting_scope,
            Some(ApprovalScope::LocalComputer { .. })
        ));
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskEvery);
        }
        let card = match panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Standard schedule process_write must ask under Ask every time"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review);
        assert!(!matches!(
            card.lasting_scope,
            Some(ApprovalScope::LocalComputer { .. })
        ));
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
        }
        panel.set_mode(ApprovalMode::Auto);
        assert!(
            matches!(
                panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
                ApprovalPlan::Allow(_)
            ),
            "Auto review runs a clean Run directly schedule process_write silently too"
        );
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        let card = match panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Auto schedule process_write must be reviewable for an unconfirmed Bot"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }
        assert!(
            matches!(
                panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
                ApprovalPlan::Allow(_)
            ),
            "Auto review runs a consented Ask once Bot's clean schedule process_write silently"
        );
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskEvery);
        }
        let card = match panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Auto schedule process_write must be reviewable under Ask every time"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
        }
        panel.set_mode(ApprovalMode::NeverAsk);
        assert!(matches!(
            panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
            ApprovalPlan::Allow(_)
        ));
        for policy in [
            LocalExecutionPolicy::AskFirst,
            LocalExecutionPolicy::AskEvery,
        ] {
            {
                let mut state = panel.space.state.write().expect("the Space state");
                state
                    .computers
                    .get_mut(&panel.computer)
                    .expect("the Computer")
                    .execution_policy = Some(policy);
            }
            assert!(
                matches!(
                    panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone()),
                    ApprovalPlan::Allow(_)
                ),
                "Minimal prompts skips a clean schedule process_write under {policy:?}"
            );
        }

        // Cross-run background `process_write` in an OwnerSchedule without a
        // prior first-use consent must reach the scheduled Rule branch (never
        // FirstUseLocal or whole-machine LocalComputer scope). Under Run
        // directly, confirmed Ask once, or Minimal prompts it follows the
        // scheduled Allow shortcut, while an unconfirmed Ask once Bot in
        // Standard still asks with a narrowed Rule card.
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .remove(&(panel.bot.id, panel.bot.owner, panel.computer));
            assert!(!state.local_run_allowed(panel.run.id));
        }
        panel
            .space
            .plane
            .store
            .processes()
            .insert_background_process(neha_record::store::background::BackgroundProcessRow {
                computer_id: panel.computer,
                session_id: "s1".to_owned(),
                bot_id: panel.bot.id,
                chat_id: panel.bot.chat,
                thread_id: None,
                origin_message_id: Id::new(),
                origin_run_id: None,
                externally_tainted: false,
                acting_user_id: panel.bot.owner,
                owner_key: "owner".to_owned(),
                label: "dev".to_owned(),
                command_summary: "sleep 60".to_owned(),
                cwd: "/tmp".to_owned(),
                pty: false,
                notify_on_exit: true,
                watch_id: None,
                watch_idle_secs: None,
                watch_max_secs: None,
                consecutive_auto_wakes: 0,
                status: neha_record::store::background::BackgroundProcessStatus::Running,
                exit_code: None,
                created_at: 0,
                updated_at: 0,
                exited_at: None,
                expires_at: None,
                agent_tool: None,
                agent_session_id: None,
                conversation_snapshot: None,
            })
            .await
            .expect("the background process row records");
        assert!(
            matches!(
                plan_approval_async(
                    &panel.log(),
                    &call(neha_loop::tools::PROCESS_WRITE, write.clone())
                )
                .await
                .expect("the async plan resolves"),
                ApprovalPlan::Allow(_)
            ),
            "a clean OwnerSchedule on Run directly allows a cross-run process_write under Standard"
        );
        panel.make_owner_schedule(LocalExecutionPolicy::AskFirst);
        let card = match plan_approval_async(
            &panel.log(),
            &call(neha_loop::tools::PROCESS_WRITE, write.clone()),
        )
        .await
        .expect("the async plan resolves")
        {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("cross-run schedule process_write without first-use must ask"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review);
        assert!(!matches!(
            card.lasting_scope,
            Some(ApprovalScope::LocalComputer { .. })
        ));
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }
        assert!(
            matches!(
                plan_approval_async(
                    &panel.log(),
                    &call(neha_loop::tools::PROCESS_WRITE, write.clone())
                )
                .await
                .expect("the async plan resolves"),
                ApprovalPlan::Allow(_)
            ),
            "a consented Ask once Bot allows a cross-run process_write under Standard"
        );
        panel.set_mode(ApprovalMode::NeverAsk);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .remove(&(panel.bot.id, panel.bot.owner, panel.computer));
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskEvery);
        }
        assert!(
            matches!(
                plan_approval_async(
                    &panel.log(),
                    &call(neha_loop::tools::PROCESS_WRITE, write)
                )
                .await
                .expect("the async plan resolves"),
                ApprovalPlan::Allow(_)
            ),
            "Minimal prompts allows a cross-run process_write on a clean schedule under Ask every time"
        );
    });
}

#[test]
fn owner_schedule_allow_policy_keeps_external_taint_and_ask_rules_guarded() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }

        // A clean OwnerSchedule runs silently under Standard with Run directly.
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
            ApprovalPlan::Allow(_)
        ));

        // External taint downgrades the Run to UnattendedExternal before the
        // scheduled shortcut, so even Run directly no longer allows a write.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(true);
            run.tainted = Some(true);
        }
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("an externally tainted schedule must not run silently"),
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = None;
            run.tainted = None;
        }

        // An explicit Ask rule still wins over Run directly.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.rules.push(
                serde_json::from_value(json!({
                    "rule": Id::new(),
                    "bot": panel.bot.id,
                    "user": panel.bot.owner,
                    "effect": "ask",
                    "tool": "shell",
                    "command_prefix": "mkdir",
                    "path_prefix": null,
                    "server": null,
                    "skill": null,
                    "script": null,
                    "screen": false,
                    "app_computer": null,
                    "computer": panel.computer,
                    "seq": "1",
                }))
                .unwrap(),
            );
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("an explicit Ask rule must still ask under Run directly"),
        };
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review);
        // The explicit Ask rule also outranks the new Ask once consent and
        // Minimal prompts shortcuts in every mode.
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            for policy in [
                LocalExecutionPolicy::AskFirst,
                LocalExecutionPolicy::AskEvery,
            ] {
                {
                    let mut state = panel.space.state.write().expect("the Space state");
                    state
                        .computers
                        .get_mut(&panel.computer)
                        .expect("the Computer")
                        .execution_policy = Some(policy);
                }
                let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
                    ApprovalPlan::Wait(card) => card,
                    _ => panic!("{mode:?}/{policy:?}: an explicit Ask rule must still ask"),
                };
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert!(!card.auto_review);
            }
        }
    });
}

#[test]
fn owner_schedule_allow_policy_keeps_non_owner_shared_watcher_webhook_and_script_guarded() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
            ApprovalPlan::Allow(_)
        ));

        // A non-owner acting through the Bot never inherits the owner's Allow.
        let other = Id::new();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").acting = other;
        }
        assert!(
            matches!(
                panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
                ApprovalPlan::Refuse(_)
            ),
            "a non-owner schedule must not run silently"
        );
        panel.set_mode(ApprovalMode::NeverAsk);
        assert!(
            !matches!(
                panel.plan(neha_loop::tools::SHELL, shell("mkdir build")),
                ApprovalPlan::Allow(_)
            ),
            "Minimal prompts never lets a non-owner schedule run silently"
        );
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").acting = panel.bot.owner;
        }

        // A shared container keeps its Review card.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .chats
                .get_mut(&panel.bot.chat)
                .expect("the Chat")
                .owner = Id::new();
        }
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("a shared schedule must not run silently"),
        }
        panel.set_mode(ApprovalMode::NeverAsk);
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("Minimal prompts never lets a shared schedule run silently"),
        }
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .chats
                .get_mut(&panel.bot.chat)
                .expect("the Chat")
                .owner = panel.bot.owner;
        }

        // A Watcher and a Webhook firing are not clean Schedules.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .automation
                .get_mut(&panel.work)
                .expect("the Automation")
                .trigger = AutomationTrigger::Watch(AutomationWatch {
                command: "df -h".to_owned(),
                every_seconds: 300,
            });
        }
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => assert!(card.lasting_scope.is_none()),
            _ => panic!("a Watcher schedule must not run silently"),
        }
        panel.set_mode(ApprovalMode::NeverAsk);
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("Minimal prompts never lets a Watcher schedule run silently"),
        }
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(true);
            run.tainted = Some(true);
            state
                .automation
                .get_mut(&panel.work)
                .expect("the Automation")
                .trigger = AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::Bearer,
            });
        }
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => assert!(card.lasting_scope.is_none()),
            _ => panic!("a Webhook schedule must not run silently"),
        }
        panel.set_mode(ApprovalMode::NeverAsk);
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("Minimal prompts never lets a Webhook schedule run silently"),
        }
        panel.set_mode(ApprovalMode::Standard);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = None;
            run.tainted = None;
            state
                .automation
                .get_mut(&panel.work)
                .expect("the Automation")
                .trigger = AutomationTrigger::Schedule(AutomationSchedule {
                at: None,
                every_seconds: Some(300),
                daily: None,
                weekly: None,
                monthly: None,
                workdays: None,
            });
        }

        // An unconfirmed declared-read-only script still keeps its first-run
        // confirmation under Standard with Run directly.
        let skill_id = add_read_only_script(&panel);
        match panel.plan(
            neha_loop::tools::RUN_SKILL_SCRIPT,
            json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
                assert!(!card.auto_review);
                assert!(!matches!(
                    card.lasting_scope,
                    Some(ApprovalScope::LocalComputer { .. })
                ));
            }
            _ => panic!("an unconfirmed script must not run silently"),
        }
        // A consented Ask once Bot under Auto review still asks before the
        // first run of the script: `script_first_ask` outranks the scheduled
        // shortcut in Standard and Auto review.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        panel.set_mode(ApprovalMode::Auto);
        match panel.plan(
            neha_loop::tools::RUN_SKILL_SCRIPT,
            json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
                assert!(!card.auto_review);
                assert!(!matches!(
                    card.lasting_scope,
                    Some(ApprovalScope::LocalComputer { .. })
                ));
            }
            _ => panic!("Auto review must still ask for a first script run"),
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_script_run((
                panel.bot.id,
                panel.bot.owner,
                skill_id,
                "mail-read.sh".to_owned(),
            ));
        }
        assert!(matches!(
            panel.plan(
                neha_loop::tools::RUN_SKILL_SCRIPT,
                json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
            ),
            ApprovalPlan::Allow(_)
        ));
    });
}

fn add_read_only_script(panel: &Panel) -> Id {
    let skill_id = Id::new();
    let plugin = Id::new();
    let view = SkillView {
        id: skill_id,
        library: SkillLibrary::Space,
        bot: None,
        name: "email".to_owned(),
        description: "Read mail.".to_owned(),
        body: "Use the script.".to_owned(),
        scripts: vec![SkillScript {
            name: "mail-read.sh".to_owned(),
            sha256: "a".repeat(64),
            external_read: false,
            always_ask: false,
            read_only: true,
            outgoing_draft: None,
        }],
        script_safety_history: Default::default(),
        references: Vec::new(),
        assets: Vec::new(),
        by: panel.bot.owner,
        plugin: Some(plugin),
        seq: neha::seq::Seq::from_i64(1).unwrap(),
    };
    let mut state = panel.space.state.write().expect("the Space state");
    state.plugins.push(PluginView {
        plugin,
        name: "email".to_owned(),
        version: None,
        digest: "p".repeat(64),
        commit: None,
        source: "builtin://test".to_owned(),
        source_identity: None,
        enabled: true,
        servers: Vec::new(),
        skills: vec![skill_id],
        mcp_outgoing_drafts: std::collections::BTreeMap::new(),
        mcp_outgoing_drafts_forced: false,
        skipped: Vec::new(),
        seq: neha::seq::Seq::from_i64(1).unwrap(),
    });
    state.skills.push(view);
    state
        .bots
        .get_mut(&panel.bot.id)
        .expect("the Bot")
        .skills
        .push(skill_id);
    skill_id
}

#[test]
fn owner_schedule_matrix_matches_modes_and_machine_policies() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        let write = json!({"session": "s1", "input": "y\n"});
        let file_write = json!({"path": "notes.txt", "content": "done"});
        let cases = [
            (LocalExecutionPolicy::Allow, false),
            (LocalExecutionPolicy::AskFirst, true),
            (LocalExecutionPolicy::AskFirst, false),
            (LocalExecutionPolicy::AskEvery, false),
        ];
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            for (policy, consented) in cases {
                {
                    let mut state = panel.space.state.write().expect("the Space state");
                    state
                        .computers
                        .get_mut(&panel.computer)
                        .expect("the Computer")
                        .execution_policy = Some(policy);
                    if consented {
                        state
                            .first_use_allowed
                            .insert((panel.bot.id, panel.bot.owner, panel.computer));
                    } else {
                        state
                            .first_use_allowed
                            .remove(&(panel.bot.id, panel.bot.owner, panel.computer));
                    }
                }
                let mutation = panel.plan(neha_loop::tools::SHELL, shell("mkdir build"));
                let file_mutation = panel.plan(neha_loop::tools::WRITE_FILE, file_write.clone());
                let read = panel.plan(neha_loop::tools::SHELL, shell("ls"));
                let process = panel.plan(neha_loop::tools::PROCESS_WRITE, write.clone());
                match (mode, policy, consented) {
                    (_, LocalExecutionPolicy::Allow, _)
                    | (_, LocalExecutionPolicy::AskFirst, true)
                    | (ApprovalMode::NeverAsk, _, _) => {
                        assert!(
                            matches!(mutation, ApprovalPlan::Allow(_)),
                            "{mode:?}/{policy:?}/{consented}: a clean schedule mutation runs silently"
                        );
                        assert!(
                            matches!(file_mutation, ApprovalPlan::Allow(_)),
                            "{mode:?}/{policy:?}/{consented}: a clean schedule file write runs silently"
                        );
                        assert!(
                            matches!(read, ApprovalPlan::Allow(_)),
                            "{mode:?}/{policy:?}/{consented}: a read runs silently"
                        );
                        assert!(
                            matches!(process, ApprovalPlan::Allow(_)),
                            "{mode:?}/{policy:?}/{consented}: a clean schedule process write runs silently"
                        );
                    }
                    (ApprovalMode::Auto, _, _) => {
                        let card = match mutation {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("Auto review asks the reviewer under {policy:?}"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(card.auto_review);
                        assert!(!card.review_only);
                        let card = match file_mutation {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("Auto review asks the reviewer for write_file"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(card.auto_review);
                        assert!(
                            matches!(read, ApprovalPlan::Allow(_)),
                            "Auto review leaves a read-only shell command card-free"
                        );
                        let card = match process {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("Auto review asks the reviewer for process_write"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(card.auto_review);
                    }
                    (
                        ApprovalMode::Standard,
                        LocalExecutionPolicy::AskFirst,
                        false,
                    )
                    | (
                        ApprovalMode::Standard,
                        LocalExecutionPolicy::AskEvery,
                        _,
                    ) => {
                        let card = match mutation {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("{mode:?}/{policy:?}: a mutation must ask"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(!card.auto_review);
                        assert!(!matches!(
                            card.lasting_scope,
                            Some(ApprovalScope::LocalComputer { .. })
                        ));
                        let card = match file_mutation {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("{mode:?}/{policy:?}: a file write must ask"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(!card.auto_review);
                        let card = match read {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("{mode:?}/{policy:?}: a read must ask without a shortcut"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(!card.auto_review);
                        let card = match process {
                            ApprovalPlan::Wait(card) => card,
                            _ => panic!("{mode:?}/{policy:?}: a process write must ask"),
                        };
                        assert_eq!(card.reason, ApprovalReason::Rule);
                        assert!(!card.auto_review);
                    }
                    (_, LocalExecutionPolicy::Disabled, _) => unreachable!("not iterated"),
                }
            }
        }
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }

        // Bob's hourly inspection on pluto (Run directly, clean) runs with no
        // card and no review call in every mode.
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            {
                let mut state = panel.space.state.write().expect("the Space state");
                state
                    .computers
                    .get_mut(&panel.computer)
                    .expect("the Computer")
                    .execution_policy = Some(LocalExecutionPolicy::Allow);
            }
            for (tool, arguments) in [
                (neha_loop::tools::SHELL, shell("nohup bash /tmp/inspect.sh")),
                (neha_loop::tools::PROCESS_WRITE, write.clone()),
                (neha_loop::tools::READ_FILE, json!({"path": "a.txt"})),
            ] {
                assert!(
                    matches!(panel.plan(tool, arguments), ApprovalPlan::Allow(_)),
                    "{mode:?} must run Bob's clean inspection silently"
                );
            }
        }

        // Reading external content turns the Auto review inspection into a
        // fail-closed reviewer card; a proven read-only command stays direct.
        panel.set_mode(ApprovalMode::Auto);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(true);
            run.tainted = Some(true);
        }
        match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.auto_review);
                assert!(
                    !card.review_only,
                    "a tainted Schedule falls back to a human card, never a silent allow"
                );
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("an externally tainted Auto review schedule must ask the reviewer"),
        }
        assert!(
            matches!(
                panel.plan(neha_loop::tools::SHELL, shell("ls")),
                ApprovalPlan::Allow(_)
            ),
            "a proven read-only command stays direct after external content"
        );
    });
}

#[test]
fn owner_schedule_external_taint_downgrades_every_policy_and_mode() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = local_panel(LocalExecutionPolicy::Allow).await;
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .insert((panel.bot.id, panel.bot.owner, panel.computer));
        }
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            for policy in [
                LocalExecutionPolicy::Allow,
                LocalExecutionPolicy::AskFirst,
                LocalExecutionPolicy::AskEvery,
            ] {
                {
                    let mut state = panel.space.state.write().expect("the Space state");
                    state
                        .computers
                        .get_mut(&panel.computer)
                        .expect("the Computer")
                        .execution_policy = Some(policy);
                    let run = state.runs.get_mut(&panel.run.id).expect("the Run");
                    run.external_taint = Some(true);
                    run.tainted = Some(true);
                }
                let card = match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
                    ApprovalPlan::Wait(card) => card,
                    _ => panic!("{mode:?}/{policy:?}: a tainted schedule mutation must ask"),
                };
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(
                    card.auto_review,
                    "{mode:?}/{policy:?}: the downgraded card keeps its reviewer path"
                );
                assert!(!card.review_only);
                assert!(card.lasting_scope.is_none());
                assert!(
                    matches!(
                        panel.plan(neha_loop::tools::SHELL, shell("ls")),
                        ApprovalPlan::Allow(_)
                    ),
                    "{mode:?}/{policy:?}: a proven read-only command stays direct"
                );
            }
        }
        // An unconfirmed Ask once Bot never slips through under external taint
        // either: the first-use human boundary still holds in every mode.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .first_use_allowed
                .remove(&(panel.bot.id, panel.bot.owner, panel.computer));
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(true);
            run.tainted = Some(true);
        }
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            match panel.plan(neha_loop::tools::SHELL, shell("mkdir build")) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
                    assert!(!card.auto_review);
                }
                _ => panic!("{mode:?}: a tainted unconfirmed Ask once Bot must still ask"),
            }
        }
    });
}

#[test]
fn ssh_runtime_allow_covers_only_the_trusted_owner_solo_work() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let panel = ssh_panel().await;
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
        }
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("echo hi")),
            ApprovalPlan::Allow(_)
        ));

        // Without the derived attended mark the SSH guard keeps asking.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("echo hi")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("an unattended SSH write keeps its card"),
        };
        assert_eq!(card.reason, ApprovalReason::SshAction);

        // After an SSH read taints the Run, Auto review judges the write.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.insert(panel.run.id);
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(true);
            run.tainted = Some(true);
            state
                .approval_modes
                .insert(panel.bot.owner, ApprovalMode::Auto);
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("echo hi")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("a tainted SSH write under Auto review must be reviewable"),
        };
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(card.review_only);

        // Ask every time ignores the machine policy and keeps the SSH guard.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskEvery);
            state
                .approval_modes
                .insert(panel.bot.owner, ApprovalMode::Standard);
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = None;
            run.tainted = None;
        }
        let card = match panel.plan(neha_loop::tools::SHELL, shell("echo hi")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Ask every time must keep the SSH card"),
        };
        assert_eq!(card.reason, ApprovalReason::SshAction);

        // Minimal prompts never skips an SSH Computer kept at Ask every time,
        // neither in watched work nor in the owner's own clean Schedule.
        panel.set_mode(ApprovalMode::NeverAsk);
        let card = match panel.plan(neha_loop::tools::SHELL, shell("echo hi")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Minimal prompts must keep the SSH Ask every time card"),
        };
        assert_eq!(card.reason, ApprovalReason::SshAction);
        panel.make_owner_schedule(LocalExecutionPolicy::AskEvery);
        let card = match panel.plan(neha_loop::tools::SHELL, shell("echo hi")) {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("Minimal prompts must keep the SSH card for a clean Schedule"),
        };
        assert_eq!(card.reason, ApprovalReason::SshAction);

        // Run directly still covers the owner's clean Schedule on SSH.
        panel.make_owner_schedule(LocalExecutionPolicy::Allow);
        assert!(matches!(
            panel.plan(neha_loop::tools::SHELL, shell("echo hi")),
            ApprovalPlan::Allow(_)
        ));
    });
}

async fn set_run_taint_and_source(space: &TestSpace, run: Id, message: Option<Id>, tainted: bool) {
    let mut state = space.state.write().expect("the Space state");
    let run_view = state.runs.get_mut(&run).expect("the Run");
    if let Some(message) = message {
        run_view.message = message;
    }
    run_view.tainted = tainted.then_some(true);
    run_view.external_taint = tainted.then_some(true);
}

async fn finish_run_and_schedule(space: &TestSpace, owner: Id, bot: Id, run: Id, board: Id) {
    finish_source_run(space, owner, bot, run).await;
    schedule_board(space, board).await;
}

async fn schedule_board(space: &TestSpace, board: Id) {
    crate::commands::schedule_container(
        space.plane.store.as_ref(),
        &space.plane.state,
        space.plane.locks.groups(),
        &space.plane.runs,
        board,
        space.plane.automation.limits.max_concurrent_runs_per_bot,
    )
    .await
    .expect("the claim schedules");
}

async fn finish_source_run(space: &TestSpace, owner: Id, bot: Id, run: Id) {
    space
        .record(
            Id::new(),
            "finish-creating-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
}

#[tokio::test]
async fn route_to_board_records_the_bot_origin_and_passes_taint_to_the_claiming_run() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let message = Id::new();
    space
        .record(
            Id::new(),
            "owner-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "read this page", "run": run}),
            )],
            json!({}),
        )
        .await;
    set_run_taint_and_source(&space, run, Some(message), true).await;
    let board = Id::new();
    space
        .record(
            Id::new(),
            "bot-board",
            vec![
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "owner": owner,
                        "name": "Follow up",
                        "standalone": true,
                        "claimants": [bot],
                        "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::RouteToBoard(RouteToBoardArguments {
            board,
            canvas: None,
            task: Some(BoardTaskArguments {
                title: None,
                text: "verify the page".to_owned(),
                state: None,
                start_run: false,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            }),
        }),
    )
    .await
    .expect("the route writes a Task");
    let task: Id = serde_json::from_value(answer["task"].clone()).unwrap();

    let origin = space
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the TaskCreated event");
    assert_eq!(origin.origin_message, Some(message));
    assert!(origin.external_taint);
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    let created = events
        .iter()
        .find(|event| event.kind == EventKind::TaskCreated && event.data["task"] == json!(task))
        .expect("the TaskCreated event");
    assert_eq!(
        created.author,
        Author::Bot(bot),
        "a Bot-created Task never forges Author::User"
    );
    assert_eq!(created.acting, Some(owner));

    finish_run_and_schedule(&space, owner, bot, run, board).await;
    let (claimed_tainted, claimed_external_taint, claimed_origin_attended) = {
        let state = space.state.read().expect("the Space state");
        let claimed = state
            .runs
            .values()
            .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
            .expect("the claiming BoardTask Run");
        (
            claimed.tainted,
            claimed.external_taint,
            claimed.origin_attended,
        )
    };
    assert_eq!(claimed_tainted, Some(true));
    assert_eq!(claimed_external_taint, Some(true));
    assert!(claimed_origin_attended);
    let task_view: TaskState = space
        .plane
        .store
        .reader()
        .task_by_id(task)
        .await
        .unwrap()
        .expect("the Task")
        .state;
    assert_eq!(task_view, TaskState::Claimed);
}

#[tokio::test]
async fn create_board_tasks_records_bot_author_and_does_not_taint_a_clean_run() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    // The Run's source Message is Bot-authored: it is never a trusted origin.
    let bot_message = Id::new();
    space
        .record(
            Id::new(),
            "bot-message",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": bot_message, "chat": chat, "text": "started"}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::CreateBoard(CreateBoardArguments {
            name: "Plan".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            claimants: vec![bot],
            tags: Vec::new(),
            public: false,
            canvas: None,
            tasks: vec![BoardTaskArguments {
                title: None,
                text: "draft the outline".to_owned(),
                state: None,
                start_run: false,
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            }],
        }),
    )
    .await
    .expect("the Board and Task are created");
    let board: Id = serde_json::from_value(answer["board"].clone()).unwrap();
    let task: Id = serde_json::from_value(answer["tasks"][0]["task"].clone()).unwrap();
    let origin = space
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the TaskCreated event");
    assert_eq!(origin.origin_message, None);
    assert!(!origin.external_taint);
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    let created = events
        .iter()
        .find(|event| event.kind == EventKind::TaskCreated && event.data["task"] == json!(task))
        .expect("the TaskCreated event");
    assert_eq!(created.author, Author::Bot(bot));

    finish_run_and_schedule(&space, owner, bot, run, board).await;
    let state = space.state.read().expect("the Space state");
    let claiming = state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
        .expect("the claiming BoardTask Run");
    assert_eq!(claiming.external_taint, None);
    assert_eq!(claiming.tainted, None);
}

/// Routes one externally tainted Task to a standalone Board from `run`, whose
/// source Message is User-authored. Returns `(board, task)`.
async fn route_tainted_task(space: &TestSpace, owner: Id, bot: Id, chat: Id, run: Id) -> (Id, Id) {
    let message = Id::new();
    space
        .record(
            Id::new(),
            "owner-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "read this page", "run": run}),
            )],
            json!({}),
        )
        .await;
    set_run_taint_and_source(space, run, Some(message), true).await;
    let board = Id::new();
    space
        .record(
            Id::new(),
            "bot-board",
            vec![
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "owner": owner,
                        "name": "Follow up",
                        "standalone": true,
                        "claimants": [bot],
                        "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let log = run_log_for(space, (owner, bot, chat, run));
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::RouteToBoard(RouteToBoardArguments {
            board,
            canvas: None,
            task: Some(BoardTaskArguments {
                title: None,
                text: "verify the page".to_owned(),
                state: None,
                start_run: false,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            }),
        }),
    )
    .await
    .expect("the route writes a Task");
    let task: Id = serde_json::from_value(answer["task"].clone()).unwrap();
    (board, task)
}

/// Creates a standalone Board with one clean Task (`TaskCreated` omitting
/// `external_taint`), returning `(board, task)`.
async fn create_clean_board_task(space: &TestSpace, owner: Id, bot: Id) -> (Id, Id) {
    let board = Id::new();
    let root = Id::new();
    let task = Id::new();
    space
        .record(
            Id::new(),
            "clean-board",
            vec![
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "owner": owner,
                        "name": "Clean follow up",
                        "standalone": true,
                        "claimants": [bot],
                        "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root, "chat": board, "text": "clean request"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::Bot(bot),
                    json!({
                        "task": task,
                        "group": board,
                        "root_message": root,
                        "owner": owner,
                        "state": "ready",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    (board, task)
}

/// A clean Task stays clean after its `TaskCreated` event is pruned.
#[tokio::test]
async fn a_clean_task_stays_clean_after_event_pruning() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (owner, bot, _chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let (board, task) = create_clean_board_task(&space, owner, bot).await;
    let before = space
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the clean Task facts");
    assert!(!before.external_taint);
    assert_eq!(before.origin_message, None);

    let future_now = neha::time::Timestamp::from_microseconds(
        neha::time::Timestamp::now()
            .as_microseconds()
            .saturating_add(10 * 86_400_000_000),
    )
    .unwrap();
    let report = space
        .plane
        .store
        .prune_events(1, 0, future_now)
        .await
        .expect("history prunes");
    assert!(report.floor_seq > neha::seq::Seq::ZERO);
    let after = space
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the clean Task facts survive pruning");
    assert!(
        !after.external_taint,
        "a clean Task stays clean after pruning"
    );
    assert_eq!(after.origin_message, None);

    finish_source_run(&space, owner, bot, run).await;
    schedule_board(&space, board).await;
    let state = space.state.read().expect("the Space state");
    let claiming = state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
        .expect("the claiming BoardTask Run");
    assert_eq!(claiming.external_taint, None);
    assert_eq!(claiming.tainted, None);
}

/// A clean Task stays clean after the transfer strips the events table.
#[tokio::test]
async fn a_clean_task_stays_clean_after_export_import() {
    use neha::role::Role;

    let space = TestSpace::open().await;
    let owner = space
        .plane
        .identity
        .create_delegated_account(
            crate::seam::DELEGATED_ISSUER,
            "source-owner",
            "Ada",
            Role::Owner,
        )
        .await
        .expect("the source Space Owner account")
        .id;
    let (owner, bot, _chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let (board, task) = create_clean_board_task(&space, owner, bot).await;

    let export_dir = tempfile::tempdir().unwrap();
    let archive_path = export_dir.path().join("export.tar.gz");
    let meta = crate::transfer::SpaceExportMeta {
        space_id: space
            .plane
            .store
            .space_scope()
            .parse()
            .expect("the source Space identifier"),
        name: "Source".to_owned(),
        address: String::new(),
        schema_version: neha::schema::SCHEMA_VERSION,
        host_schema_version: crate::server::SPACE_EXPORT_HOST_SCHEMA_VERSION,
    };
    crate::transfer::export_sqlite_snapshot(
        &space.home.db_path(),
        &space.home.blobs_dir(),
        &meta,
        &archive_path,
    )
    .await
    .expect("the Space exports");
    let archive = std::fs::read(&archive_path).unwrap();

    let holder = tempfile::tempdir().unwrap();
    let imported_home = holder.path().join("imported");
    crate::transfer::import_sqlite_archive(
        &imported_home,
        archive.as_slice(),
        Id::new(),
        "neha-host:imported-owner",
        "Imported",
    )
    .await
    .expect("the Space imports");
    let home = crate::home::Home::open(imported_home).unwrap();
    let imported = TestSpace::builder().open_home(home, holder).await;
    let after = imported
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the transferred clean Task facts");
    assert!(
        !after.external_taint,
        "a clean Task stays clean after transfer"
    );
    assert_eq!(after.origin_message, None);

    schedule_board(&imported, board).await;
    let state = imported.state.read().expect("the Space state");
    let claiming = state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
        .expect("the claiming BoardTask Run");
    assert_eq!(claiming.external_taint, None);
    assert_eq!(claiming.tainted, None);
}

/// A Claimed Task whose `TaskCreated` event was pruned still taints its Run.
#[tokio::test]
async fn a_pruned_task_origin_still_taints_the_claiming_run() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let (board, task) = route_tainted_task(&space, owner, bot, chat, run).await;
    finish_source_run(&space, owner, bot, run).await;
    assert!(
        space
            .plane
            .store
            .reader()
            .task_created_origin(task)
            .await
            .unwrap()
            .is_some(),
        "the TaskCreated event records the taint before pruning"
    );

    let future_now = neha::time::Timestamp::from_microseconds(
        neha::time::Timestamp::now()
            .as_microseconds()
            .saturating_add(10 * 86_400_000_000),
    )
    .unwrap();
    let report = space
        .plane
        .store
        .prune_events(1, 0, future_now)
        .await
        .expect("history prunes");
    assert!(report.floor_seq > neha::seq::Seq::ZERO);
    let origin = space
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the materialized Task facts survive pruning");
    assert!(origin.external_taint, "the taint fact survives pruning");
    assert!(
        origin.origin_message.is_some(),
        "the origin Message survives pruning"
    );

    schedule_board(&space, board).await;
    let state = space.state.read().expect("the Space state");
    let claiming = state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
        .expect("the claiming BoardTask Run");
    assert_eq!(claiming.external_taint, Some(true));
    assert_eq!(claiming.tainted, Some(true));
}

/// A transferred Task loses the stripped `events` row but keeps its taint.
#[tokio::test]
async fn a_transferred_task_origin_still_taints_the_claiming_run() {
    use neha::role::Role;

    let space = TestSpace::open().await;
    let owner = space
        .plane
        .identity
        .create_delegated_account(
            crate::seam::DELEGATED_ISSUER,
            "source-owner",
            "Ada",
            Role::Owner,
        )
        .await
        .expect("the source Space Owner account")
        .id;
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let (board, task) = route_tainted_task(&space, owner, bot, chat, run).await;
    finish_source_run(&space, owner, bot, run).await;
    assert!(
        space
            .plane
            .store
            .reader()
            .task_created_origin(task)
            .await
            .unwrap()
            .is_some(),
        "the source Space records the TaskCreated event"
    );

    let export_dir = tempfile::tempdir().unwrap();
    let archive_path = export_dir.path().join("export.tar.gz");
    let meta = crate::transfer::SpaceExportMeta {
        space_id: space
            .plane
            .store
            .space_scope()
            .parse()
            .expect("the source Space identifier"),
        name: "Source".to_owned(),
        address: String::new(),
        schema_version: neha::schema::SCHEMA_VERSION,
        host_schema_version: crate::server::SPACE_EXPORT_HOST_SCHEMA_VERSION,
    };
    crate::transfer::export_sqlite_snapshot(
        &space.home.db_path(),
        &space.home.blobs_dir(),
        &meta,
        &archive_path,
    )
    .await
    .expect("the Space exports");
    let archive = std::fs::read(&archive_path).unwrap();

    let holder = tempfile::tempdir().unwrap();
    let imported_home = holder.path().join("imported");
    crate::transfer::import_sqlite_archive(
        &imported_home,
        archive.as_slice(),
        Id::new(),
        "neha-host:imported-owner",
        "Imported",
    )
    .await
    .expect("the Space imports");
    let home = crate::home::Home::open(imported_home).unwrap();
    let imported = TestSpace::builder().open_home(home, holder).await;
    let origin = imported
        .plane
        .store
        .reader()
        .task_created_origin(task)
        .await
        .unwrap()
        .expect("the transferred Task facts survive");
    assert!(origin.external_taint, "transfer keeps the taint fact");
    assert!(
        origin.origin_message.is_some(),
        "transfer keeps the origin Message"
    );
    let task_row = imported
        .plane
        .store
        .reader()
        .task_by_id(task)
        .await
        .unwrap()
        .expect("the transferred Task");
    assert_eq!(task_row.state, TaskState::Ready);

    schedule_board(&imported, board).await;
    let state = imported.state.read().expect("the Space state");
    let claiming = state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::BoardTask && view.chat == board)
        .expect("the claiming BoardTask Run");
    assert_eq!(claiming.external_taint, Some(true));
    assert_eq!(claiming.tainted, Some(true));
}
