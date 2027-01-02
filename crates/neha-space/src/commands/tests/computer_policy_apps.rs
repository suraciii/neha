//! Planner tests for per-application Local Computer consent.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use neha::computer::CHANNEL_VERSION;
use neha::id::Id;
use neha::record::{
    ApprovalMode, ApprovalReason, ApprovalScope, ComputerSharing, LocalExecutionPolicy, RuleEffect,
    RunOrigin,
};
use neha_bot::run::journal::{
    ApprovalPlan, PromptParts, RunLog, plan_approval_async, plan_approval_bound,
};
use neha_computer::channel::{PlatformOs, PlatformPermission};
use neha_record::state::{AccessView, BotView, RunStatus, RunView, StateCollections as _};
use serde_json::json;

use crate::commands::fixtures::{TestSpace, bot_view, call, run_view};
use crate::computer_link::{AccessCapabilities, ScreenDeclaration};

struct Panel {
    space: TestSpace,
    bot: BotView,
    run: RunView,
    computer: Id,
    owner: Id,
}

impl Panel {
    async fn new() -> Self {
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
        let view = neha_record::entities::recorded_computer(
            computer,
            owner,
            "local".to_owned(),
            "/home/ada".to_owned(),
            "Laptop".to_owned(),
            ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view");
        {
            let mut state = space.state.write().unwrap();
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
            state
                .chats
                .insert(bot.chat, crate::commands::fixtures::private_chat(&bot));
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
            state.insert_attended_run(run.id);
            state.insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(owner),
                    "local_app_control".to_owned(),
                ),
                neha_record::state::LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let (frames, _incoming) = tokio::sync::mpsc::channel(1);
        space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                apps: true,
                has_app_driver: true,
                os: Some(PlatformOs::Linux),
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "granted".to_owned(),
                }],
                ..ScreenDeclaration::default()
            },
            CHANNEL_VERSION,
            None,
        );
        Self {
            space,
            bot,
            run,
            computer,
            owner,
        }
    }

    fn log(&self) -> RunLog<'_> {
        RunLog {
            plane: self.space.deps().plane.as_ref(),
            deps: self.space.deps(),
            bot: self.bot.id,
            acting: self.owner,
            run: self.run.id,
            chat: self.bot.chat,
            cwd: None,
            access: AccessView::default(),
            cards: Arc::new(std::sync::Mutex::new(HashMap::new())),
            card_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Scout".to_owned(),
                bot: self.bot.id,
                chat: self.bot.chat,
                run: self.run.id,
                acting: self.owner,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                capabilities: neha_bot::run::PromptCapabilities::default(),
                runtime: self.space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        }
    }

    async fn plan(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
        plan_approval_async(&self.log(), &call(tool, arguments))
            .await
            .expect("the plan resolves")
    }

    fn plan_without_async_gate(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
        let log = self.log();
        let state = self.space.state.read().unwrap();
        plan_approval_bound(&state, &log, &call(tool, arguments), None).expect("the plan resolves")
    }

    fn allow_first_use(&self) {
        let mut state = self.space.state.write().unwrap();
        state.insert_first_use_allowed((self.bot.id, self.owner, self.computer));
    }

    fn set_policy(&self, policy: LocalExecutionPolicy) {
        let mut state = self.space.state.write().unwrap();
        state
            .computers
            .get_mut(&self.computer)
            .unwrap()
            .execution_policy = Some(policy);
    }

    fn set_mode(&self, mode: ApprovalMode) {
        self.space
            .state
            .write()
            .unwrap()
            .approval_modes
            .insert(self.owner, mode);
    }

    fn make_owner_schedule(&self) {
        let work = Id::new();
        let mut state = self.space.state.write().unwrap();
        state.automation.insert(
            work,
            neha_record::state::AutomationView {
                work,
                bot: self.bot.id,
                conversation: self.bot.chat,
                creator: self.owner,
                name: "nightly".to_owned(),
                trigger: neha::record::AutomationTrigger::Schedule(
                    neha::record::AutomationSchedule {
                        every_seconds: Some(300),
                        ..neha::record::AutomationSchedule::default()
                    },
                ),
                prompt: "check the desktop".to_owned(),
                prompt_author: Some(self.owner),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: neha::seq::Seq::ZERO,
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
        let run = state.runs.get_mut(&self.run.id).expect("the Run");
        run.origin = RunOrigin::Automation;
        run.origin_attended = false;
        run.origin_automation = Some(work);
        run.automation = Some(work);
        state.remove_attended_run(&self.run.id);
    }

    fn grant_app(&self, allow_foreground: bool) {
        let mut state = self.space.state.write().unwrap();
        state
            .computers
            .get_mut(&self.computer)
            .unwrap()
            .app_grants
            .push(neha_record::state::ComputerAppGrantView {
                app_id: "com.example.notes".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground,
                granted_at: neha::time::Timestamp::UNIX_EPOCH,
            });
    }

    fn windows(&self, app_name: &str, bundle_id: &str) {
        self.space.plane.links.record_app_windows(
            self.computer,
            self.bot.id,
            &json!([{
                "app": "app-1",
                "window_id": "w1",
                "title": "Inbox",
                "app_name": app_name,
                "bundle_id": bundle_id,
                "canonical_app_id": bundle_id.to_lowercase(),
            }])
            .to_string(),
        );
    }
}

fn card(plan: ApprovalPlan) -> neha_bot::run::journal::ApprovalCard {
    let ApprovalPlan::Wait(card) = plan else {
        panic!("expected an approval card");
    };
    *card
}

#[tokio::test]
async fn a_new_application_merges_first_use_and_is_not_skipped_by_minimal_or_auto() {
    for mode in [ApprovalMode::NeverAsk, ApprovalMode::Auto] {
        let panel = Panel::new().await;
        panel.set_policy(LocalExecutionPolicy::AskFirst);
        panel.set_mode(mode);
        panel.windows("Notes", "com.example.notes");
        let card = card(panel.plan("app_observe", json!({"app": "app-1"})).await);
        assert_eq!(card.reason, ApprovalReason::AppAccess);
        assert!(!card.auto_review);
        assert!(!card.review_only);
        assert!(card.rule.is_none());
        assert!(card.cwd.is_none());
        let app = card.app.as_ref().expect("the card names its application");
        assert_eq!(app.app_id, "com.example.notes");
        assert_eq!(app.app_name, "Notes");
        assert_eq!(app.window_title.as_deref(), None);
        assert!(app.also_allow_local);
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::AppGrant {
                computer: panel.computer,
                app_id: "com.example.notes".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: false,
                also_allow_local: true,
            })
        );
    }
}

#[tokio::test]
async fn a_clean_owner_schedule_still_refuses_an_unauthorized_application() {
    let panel = Panel::new().await;
    panel.make_owner_schedule();
    panel.allow_first_use();
    panel.windows("Notes", "com.example.notes");
    for policy in [
        LocalExecutionPolicy::Allow,
        LocalExecutionPolicy::AskFirst,
        LocalExecutionPolicy::AskEvery,
    ] {
        panel.set_policy(policy);
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            panel.set_mode(mode);
            let ApprovalPlan::Refuse(reason) =
                panel.plan("app_observe", json!({"app": "app-1"})).await
            else {
                panic!("{mode:?}/{policy:?}: an unattended clean schedule must refuse app control");
            };
            assert!(
                reason.contains("watching this conversation"),
                "{mode:?}/{policy:?}: unexpected refusal: {reason}"
            );
        }
    }
}

#[tokio::test]
async fn an_allowed_application_skips_access_but_activate_asks_for_foreground() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    panel.grant_app(false);
    panel.windows("Notes", "com.example.notes");

    assert!(matches!(
        panel.plan("app_observe", json!({"app": "app-1"})).await,
        ApprovalPlan::Allow(_)
    ));
    let card = card(
        panel
            .plan(
                "app_act",
                json!({"app": "app-1", "actions": [{"kind": "activate"}]}),
            )
            .await,
    );
    assert_eq!(card.reason, ApprovalReason::AppForeground);
    assert!(!card.app.as_ref().unwrap().also_allow_local);
    assert_eq!(
        card.lasting_scope,
        Some(ApprovalScope::AppGrant {
            computer: panel.computer,
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes".to_owned(),
            allow_foreground: true,
            also_allow_local: false,
        })
    );

    panel
        .space
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&panel.computer)
        .unwrap()
        .require_foreground_consent = Some(false);
    assert!(matches!(
        panel
            .plan(
                "app_act",
                json!({"app": "app-1", "actions": [{"kind": "activate"}]}),
            )
            .await,
        ApprovalPlan::Allow(_)
    ));
}

#[tokio::test]
async fn an_explicit_ask_rule_still_asks_after_application_access() {
    let panel = Panel::new().await;
    panel.windows("Notes", "com.example.notes");
    let rule = Id::new();
    {
        let mut state = panel.space.state.write().unwrap();
        state.rules.push(neha_record::state::RuleView {
            rule,
            bot: panel.bot.id,
            user: panel.owner,
            effect: RuleEffect::Ask,
            tool: "app_observe".to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
            screen: false,
            app_computer: None,
            computer: Some(panel.computer),
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        });
    }
    // The application boundary comes first so allowing a hard-line Rule card
    // can never leave the action ungranted at dispatch.
    let access = card(panel.plan("app_observe", json!({"app": "app-1"})).await);
    assert_eq!(access.reason, ApprovalReason::AppAccess);
    assert!(access.app.is_some());
    assert!(access.rule.is_none());
    // Once the user grants the app, the explicit Ask rule still asks before
    // the read runs.
    panel.grant_app(false);
    let ask = card(panel.plan("app_observe", json!({"app": "app-1"})).await);
    assert_eq!(ask.reason, ApprovalReason::Rule);
    assert_eq!(ask.rule, Some(rule));
    assert!(ask.app.is_none());
}

#[tokio::test]
async fn an_unattended_app_call_is_refused_before_any_card() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    panel.windows("Notes", "com.example.notes");
    {
        let mut state = panel.space.state.write().unwrap();
        state.remove_attended_run(&panel.run.id);
        state.runs.get_mut(&panel.run.id).unwrap().origin = RunOrigin::ProcessEvent;
    }
    let ApprovalPlan::Refuse(reason) = panel.plan("app_observe", json!({"app": "app-1"})).await
    else {
        panic!("an unattended run must not reach an application card");
    };
    assert!(
        reason.contains("watching this conversation"),
        "unexpected refusal: {reason}"
    );
}

#[tokio::test]
async fn unknown_and_protected_targets_refuse_before_any_card() {
    let panel = Panel::new().await;
    let ApprovalPlan::Refuse(reason) = panel.plan("app_observe", json!({"app": "missing"})).await
    else {
        panic!("an unknown target must be refused");
    };
    assert_eq!(reason, neha::computer::APP_TARGET_UNKNOWN_REFUSAL);

    panel.windows("1Password", "com.1password.1password");
    let ApprovalPlan::Refuse(reason) = panel.plan("app_observe", json!({"app": "app-1"})).await
    else {
        panic!("a credential app must be refused");
    };
    assert_eq!(reason, neha::computer::PROTECTED_APP_REFUSAL);
}

#[tokio::test]
async fn app_windows_does_not_require_an_application_grant() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    assert!(matches!(
        panel.plan("app_windows", json!({})).await,
        ApprovalPlan::Allow(_)
    ));
}

#[tokio::test]
async fn a_locked_windows_desktop_refuses_without_a_permission_card() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    let (frames, _incoming) = tokio::sync::mpsc::channel(1);
    let link = panel.space.plane.links.connect_with_version(
        panel.computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            apps: true,
            has_app_driver: true,
            os: Some(PlatformOs::Windows),
            ..ScreenDeclaration::default()
        },
        CHANNEL_VERSION,
        None,
    );
    let ApprovalPlan::Refuse(reason) = panel.plan("app_windows", json!({})).await else {
        panic!("a locked Windows desktop must refuse instead of showing a permission card");
    };
    assert_eq!(
        reason,
        neha::computer::windows_desktop_locked_refusal("Laptop")
    );

    // Unlocking restores the ordinary planner on the same connection.
    panel.space.plane.links.update_permissions(
        &link,
        vec![PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }],
        None,
    );
    assert!(matches!(
        panel.plan("app_windows", json!({})).await,
        ApprovalPlan::Allow(_)
    ));
}

#[tokio::test]
async fn a_legacy_windows_desktop_without_os_refuses_without_a_permission_card() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    let (frames, _incoming) = tokio::sync::mpsc::channel(1);
    let _link = panel.space.plane.links.connect_with_version(
        panel.computer,
        frames,
        AccessCapabilities {
            path_style: neha::folder::PathStyle::Windows,
            ..AccessCapabilities::SUPPORTED
        },
        None,
        None,
        ScreenDeclaration {
            apps: true,
            has_app_driver: true,
            ..ScreenDeclaration::default()
        },
        CHANNEL_VERSION,
        None,
    );
    let ApprovalPlan::Refuse(reason) = panel.plan("app_windows", json!({})).await else {
        panic!("a legacy Windows desktop must refuse instead of showing a permission card");
    };
    assert_eq!(
        reason,
        neha::computer::windows_desktop_locked_refusal("Laptop")
    );
}

#[tokio::test]
async fn the_synchronous_compatibility_planner_keeps_the_old_gate_behavior() {
    let panel = Panel::new().await;
    panel.allow_first_use();
    panel.windows("Notes", "com.example.notes");
    assert!(matches!(
        panel.plan_without_async_gate("app_observe", json!({"app": "app-1"})),
        ApprovalPlan::Allow(_)
    ));
}

#[tokio::test]
async fn a_denied_foreground_step_gets_the_do_not_retry_activate_refusal() {
    let panel = Panel::new().await;
    panel.windows("Notes", "com.example.notes");
    let arguments = json!({"actions": [{"kind": "activate"}]});
    let tool = "app_act".to_owned();
    {
        let mut state = panel.space.state.write().unwrap();
        state.run_denied_calls.insert(
            panel.run.id,
            vec![neha_record::state::DeniedCallKey {
                tool: tool.clone(),
                server: None,
                arguments: arguments.clone(),
            }],
        );
    }
    let ApprovalPlan::Refuse(reason) = panel.plan(&tool, arguments).await else {
        panic!("a denied foreground step must be refused");
    };
    assert_eq!(
        reason,
        "The User chose to handle the foreground step themselves. Wait for the User or use a background approach; do not retry activate."
    );
}
