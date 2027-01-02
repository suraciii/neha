//! M8-2 Automation through the real command surface and a scripted Provider.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    ApprovalMode, AutomationOutcome, AutomationSchedule, AutomationTrigger, AutomationUpdate,
    AutomationWatch, AutomationWebhook, EventKind, NotificationScope, RunOrigin, RunStatus,
    WebhookAuthMode,
};
use neha::surface::{
    AutomationCreate, AutomationWebhookSecretGenerate, AutomationWebhookTest, CommandCall, LabsSet,
    MessageSend,
};
use neha_space::HotControlState;
use neha_space::test_support::expiry::{Clock, ManualClock};
use neha_space::test_support::server::start_with_clock;
use serde_json::{Value, json};

use super::*;

struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    local: LocalBot,
    recorded: Arc<Mutex<Vec<Value>>>,
    gates: Vec<Gate>,
    clock: Arc<ManualClock>,
    events: Socket,
    /// The Provider's reply script, so a case can fill in an id it learned.
    script: Arc<std::sync::Mutex<Vec<ScriptedReply>>>,
}

async fn fixture(script: Vec<ScriptedReply>) -> Fixture {
    fixture_with_config("", script).await
}

async fn fixture_with_config(config: &str, script: Vec<ScriptedReply>) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("config.toml"), config).unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (local, recorded, gates, script) =
        local_bot_recording_gated_script(&running, &invite, script).await;
    let mut events = open_socket_with(&running, &local.token, &[]).await;
    subscribe(&mut events).await;
    Fixture {
        _directory: directory,
        running,
        local,
        recorded,
        gates,
        clock,
        events,
        script,
    }
}

impl Fixture {
    async fn shutdown(mut self) {
        let _ = self.local.device.close(None).await;
        let _ = self.local.socket.close(None).await;
        let _ = self.events.close(None).await;
        self.local.provider_task.abort();
        self.running.shutdown().await;
    }

    async fn restart_after(mut self, asleep: Duration) -> Self {
        let home = self.running.test_fields().home.clone();
        let clock = self.clock.clone();
        let recorded = self.recorded.clone();
        let gates = self.gates.clone();
        let provider_task = self.local.provider_task;
        let machine = self.local.machine.clone();
        let computer = self.local.computer;
        let bot = self.local.bot;
        let chat = self.local.chat;
        let directory = self._directory;
        let _ = self.local.device.close(None).await;
        let _ = self.local.socket.close(None).await;
        let _ = self.events.close(None).await;
        self.running.shutdown().await;
        clock.advance(asleep);

        let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
        let token = login_client(&running, "Ada", "cli", "automation-restart").await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut socket = open_socket_with(&running, &token, &[]).await;
        let device = connect_computer(&running, &machine, computer).await;
        wait_online_yield(&mut socket, computer).await;
        let mut events = open_socket_with(&running, &token, &[]).await;
        subscribe(&mut events).await;
        Self {
            _directory: directory,
            running,
            local: LocalBot {
                socket,
                token,
                device,
                computer,
                machine,
                bot,
                chat,
                provider_task,
            },
            recorded,
            gates,
            clock,
            events,
            script: self.script,
        }
    }

    fn state(&self) -> std::sync::RwLockReadGuard<'_, HotControlState> {
        self.running.test_fields().state.read().unwrap()
    }

    async fn work(&self) -> Value {
        let mut socket = open_socket_with(&self.running, &self.local.token, &[]).await;
        let listed = command(
            &mut socket,
            Id::new(),
            CommandCall::AutomationList {
                bot: Some(self.local.bot),
            },
        )
        .await;
        socket.close(None).await.unwrap();
        listed.as_array().unwrap().first().cloned().unwrap()
    }

    async fn wait_for(&self, what: &str, ready: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            let mut ready = ready;
            while !ready() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    async fn full_state(&self) -> neha_record::state::ReplayState {
        let mut state = neha_record::state::ReplayState::default();
        self.running
            .test_fields()
            .store
            .replay(&mut state)
            .await
            .unwrap();
        state
    }

    async fn wait_for_full(
        &self,
        what: &str,
        mut ready: impl FnMut(&neha_record::state::ReplayState) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !ready(&self.full_state().await) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }
}

async fn wait_online_yield(socket: &mut Socket, computer: Id) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let listed = command(socket, Id::new(), CommandCall::ComputerList).await;
            if listed
                .as_array()
                .unwrap()
                .iter()
                .any(|view| view["id"] == json!(computer) && view["online"] == json!(true))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Computer comes online");
}

/// Answers the Review card a tainted Group Run's Automation creation asks
/// for under Standard, then waits for that creation Run to succeed.
async fn answer_group_creation(fixture: &Fixture, socket: &mut Socket, group: Id, run: Id) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let approvals = command(
                socket,
                Id::new(),
                CommandCall::ApprovalList { chat: Some(group) },
            )
            .await;
            for approval in approvals.as_array().into_iter().flatten() {
                if approval["tool"] != json!("automation_create") {
                    continue;
                }
                command(
                    socket,
                    Id::new(),
                    CommandCall::ApprovalDecide {
                        approval: serde_json::from_value(approval["approval"].clone()).unwrap(),
                        allow: true,
                        lasting: false,
                        outgoing_draft: None,
                    },
                )
                .await;
            }
            // A finished Run leaves Hot, so the replay the test already uses
            // is what names its terminal status.
            let done = fixture
                .full_state()
                .await
                .run_record(run)
                .is_some_and(|view| view.status == RunStatus::Succeeded);
            if done {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Group creation run");
}

async fn send(socket: &mut Socket, chat: Id, text: &str) -> Id {
    let queued = command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    serde_json::from_value(queued["run"].clone()).unwrap()
}

async fn create_work(fixture: &mut Fixture) -> (Id, Id, Value) {
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "create automation",
    )
    .await;
    fixture
        .wait_for_full("the creation run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let work = fixture.work().await;
    let id: Id = serde_json::from_value(work["work"].clone()).unwrap();
    (run, id, work)
}

async fn list_work(socket: &mut Socket, bot: Id) -> Value {
    command(
        socket,
        Id::new(),
        CommandCall::AutomationList { bot: Some(bot) },
    )
    .await
}

fn schedule_every(seconds: u64) -> Value {
    json!({"kind": "schedule", "every_seconds": seconds})
}

/// One fixture lists an Automation, retries `run_now` and update commands
/// with their owned recorded results, and refuses another User any change or
/// removal even after the Bot is shared with them.
#[tokio::test(flavor = "multi_thread")]
async fn automation_listing_run_now_and_retries_keep_the_creator_record() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "every morning",
                "when": schedule_every(300),
                "prompt": "check in"
            }),
        ),
        text("created"),
        text("ran"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;

    // A list without a Bot returns every usable Bot's Automation.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationList { bot: None },
    )
    .await;
    let rows = listed.as_array().expect("a list of Automation");
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["work"], json!(work));

    // A `run_now` retry replays its atomic, owned result and writes nothing.
    let call = CommandCall::AutomationRun { work };
    let id = Id::new();
    let first = command(&mut socket, id, call.clone()).await;
    let before = fixture
        .running
        .test_fields()
        .store
        .command(id)
        .await
        .unwrap()
        .unwrap()
        .last_seq;
    let second = command(&mut socket, id, call).await;
    assert_eq!(first, second);
    let creator = fixture.state().automation[&work].creator;
    assert_eq!(first["user"], json!(creator));
    let after = fixture
        .running
        .test_fields()
        .store
        .command(id)
        .await
        .unwrap()
        .unwrap()
        .last_seq;
    assert_eq!(after, before);

    // A non-creator cannot change or remove the Automation, even after
    // the Bot is shared with them.
    let joined = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let other: Id = serde_json::from_value(joined["account"]["id"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named { users: vec![other] },
        }),
    )
    .await;
    let mut grace_socket =
        open_socket_with(&fixture.running, joined["token"].as_str().unwrap(), &[]).await;
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: Some("stolen".to_owned()),
            trigger: None,
            prompt: None,
            paused: Some(true),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, neha::error::ErrorCode::Forbidden);
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        CommandCall::AutomationRemove { work },
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, neha::error::ErrorCode::Forbidden);
    grace_socket.close(None).await.unwrap();

    // Update retries keep the saved result after later updates and delete.
    let arguments_a = neha::record::AutomationUpdate {
        work,
        name: Some("A".to_owned()),
        trigger: None,
        prompt: None,
        paused: None,
    };
    let arguments_b = neha::record::AutomationUpdate {
        work,
        name: Some("B".to_owned()),
        trigger: None,
        prompt: None,
        paused: None,
    };
    let id_a = Id::new();
    let first_a = command(
        &mut socket,
        id_a,
        CommandCall::AutomationUpdate(arguments_a.clone()),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationUpdate(arguments_b),
    )
    .await;
    let retried_a = command(
        &mut socket,
        id_a,
        CommandCall::AutomationUpdate(arguments_a.clone()),
    )
    .await;
    assert_eq!(retried_a, first_a);
    assert_eq!(first_a["work"]["name"], "A");
    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationRemove { work },
    )
    .await;
    let after_delete = command(
        &mut socket,
        id_a,
        CommandCall::AutomationUpdate(arguments_a),
    )
    .await;
    assert_eq!(after_delete, first_a);
    socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workdays_schedule_round_trips_and_updates_across_sockets() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "workdays",
                "when": {
                    "kind": "schedule",
                    "workdays": {"calendar": "CN", "time": "07:30"}
                },
                "prompt": "prepare the lesson"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let mut first = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let listed = list_work(&mut first, fixture.local.bot).await;
    assert_eq!(
        listed[0]["trigger"]["workdays"],
        json!({"calendar": "CN", "time": "07:30"})
    );
    let rewrite = CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
        work,
        trigger: Some(
            serde_json::from_value(json!({
                "kind": "schedule",
                "workdays": {"calendar": "CN", "time": "08:00"}
            }))
            .unwrap(),
        ),
        ..neha::record::AutomationUpdate::default()
    });
    let updated = command(&mut first, Id::new(), rewrite).await;
    assert_eq!(
        updated["work"]["trigger"]["workdays"],
        json!({"calendar": "CN", "time": "08:00"})
    );
    first.close(None).await.unwrap();

    // Another connection reads the updated workday trigger from the record.
    let mut second = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let listed = list_work(&mut second, fixture.local.bot).await;
    assert_eq!(
        listed[0]["trigger"]["workdays"],
        json!({"calendar": "CN", "time": "08:00"})
    );
    second.close(None).await.unwrap();
    fixture.shutdown().await;
}

pub(super) async fn answer_shell(
    device: &mut Socket,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
) -> neha_computer::channel::WireAction {
    let (id, action) = match next_host_frame(device).await {
        neha_computer::channel::HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected an action, got {other:?}"),
    };
    reply_shell_frame(device, id, exit_code, stdout, stderr).await;
    action
}

async fn reply_shell_frame(
    device: &mut Socket,
    id: u64,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
) {
    let output = neha_computer::ToolOutput {
        text: format!("exit code: {exit_code}\nstdout:\n{stdout}\nstderr:\n{stderr}\n"),
        truncated: false,
        omitted_bytes: 0,
        shell: Some(Box::new(neha_computer::ShellOutput {
            exit_code: Some(exit_code),
            stdout_sha256: neha::blob::digest(stdout.as_bytes()),
            stdout: stdout.to_owned(),
            stdout_truncated: false,
            stdout_complete: true,
        })),
    };
    let frame = neha_computer::channel::DeviceFrame::Result {
        id,
        status: if exit_code == 0 {
            neha_computer::ActionStatus::Succeeded
        } else {
            neha_computer::ActionStatus::Failed
        },
        output,
        picture: None,
        ui_preview: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

async fn answer_timeout(device: &mut Socket) {
    let id = match next_host_frame(device).await {
        neha_computer::channel::HostFrame::Action { id, .. } => id,
        other => panic!("expected an action, got {other:?}"),
    };
    let frame = neha_computer::channel::DeviceFrame::Result {
        id,
        status: neha_computer::ActionStatus::TimedOut,
        output: neha_computer::ToolOutput::full("timed out"),
        picture: None,
        ui_preview: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

async fn approve_check(fixture: &mut Fixture, work: Id) -> Id {
    fixture
        .wait_for("the check approval", || {
            let state = fixture.state();
            state
                .runs
                .values()
                .any(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
        })
        .await;
    let (run, approval) = {
        let state = fixture.state();
        let run = state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
            .unwrap();
        (run.id, run.approval.unwrap())
    };
    decide_approval(&mut fixture.local.socket, approval, true, false).await;
    run
}

async fn answer_incomplete_shell(device: &mut Socket) {
    let id = match next_host_frame(device).await {
        neha_computer::channel::HostFrame::Action { id, .. } => id,
        other => panic!("expected an action, got {other:?}"),
    };
    let frame = neha_computer::channel::DeviceFrame::Result {
        id,
        status: neha_computer::ActionStatus::Failed,
        output: neha_computer::ToolOutput {
            text: "incomplete stdout".to_owned(),
            truncated: false,
            omitted_bytes: 0,
            shell: Some(Box::new(neha_computer::ShellOutput {
                exit_code: None,
                stdout_sha256: String::new(),
                stdout: "partial".to_owned(),
                stdout_truncated: true,
                stdout_complete: false,
            })),
        },
        picture: None,
        ui_preview: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

async fn messages(fixture: &Fixture) -> Vec<Value> {
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat: fixture.local.chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await
    .as_array()
    .unwrap()
    .clone();
    socket.close(None).await.unwrap();
    messages
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_global_pause_writes_no_skipped_firing_and_resumes_from_now() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "global pause",
                "when": schedule_every(300),
                "prompt": "run after resume"
            }),
        ),
        text("created"),
        text("resumed result"),
    ])
    .await;
    let (_created, work, view) = create_work(&mut fixture).await;
    let due = view["next_due"].as_str().unwrap().to_owned();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await;
    fixture.clock.advance(Duration::from_secs(300));
    // The pause holds the overdue occurrence without recording a skip; the
    // watcher sleeps until the resume event.
    assert_eq!(
        fixture.state().automation[&work]
            .next_due
            .map(|at| at.to_string()),
        Some(due)
    );
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(false),
            allow_personal_providers: None,
        },
    )
    .await;
    let resumed_due = fixture.state().automation[&work].next_due.unwrap();
    assert_eq!(
        resumed_due.as_microseconds(),
        fixture.clock.now().as_microseconds() + 300_000_000
    );
    assert!(
        fixture
            .full_state()
            .await
            .automation_history(work, 20)
            .is_empty(),
        "a paused occurrence records no Skipped firing"
    );
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the resumed run", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .all_runs()
                    .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    assert!(matches!(
        fixture.full_state().await.automation_history(work, 20)[0].outcome,
        AutomationOutcome::Started { .. }
    ));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_while_paused_skips_the_catch_up_and_resumes_from_now() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "paused restart",
                "when": schedule_every(300),
                "prompt": "Run after the pause ends."
            }),
        ),
        text("created"),
        text("resumed after restart"),
    ])
    .await;
    let (_created, work, view) = create_work(&mut fixture).await;
    let due = view["next_due"].as_str().unwrap().to_owned();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await;
    // The startup catch-up runs while every Automation is paused. It must not
    // record a skipped firing for the missed occurrence.
    let mut fixture = fixture.restart_after(Duration::from_secs(900)).await;
    {
        let state = fixture.full_state().await;
        assert!(state.automations_paused);
        assert_eq!(
            state.automation[&work].next_due.map(|at| at.to_string()),
            Some(due)
        );
        assert!(state.automation_history(work, 20).is_empty());
        assert!(!state.all_runs().any(|run| run.automation == Some(work)));
    }
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(false),
            allow_personal_providers: None,
        },
    )
    .await;
    let resumed_due = fixture.state().automation[&work].next_due.unwrap();
    assert_eq!(
        resumed_due.as_microseconds(),
        fixture.clock.now().as_microseconds() + 300_000_000
    );
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the resumed run after restart", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .all_runs()
                    .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let history = fixture.full_state().await.automation_history(work, 20);
    assert_eq!(history.len(), 1);
    assert!(matches!(
        history[0].outcome,
        AutomationOutcome::Started { .. }
    ));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn creating_an_automation_in_a_paused_space_tells_the_bot_it_is_paused() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "saved while paused",
                "when": schedule_every(300),
                "prompt": "Run after the pause ends."
            }),
        ),
        text("saved while paused"),
    ])
    .await;
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await;
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "create automation",
    )
    .await;
    fixture
        .wait_for_full("the creation run in a paused Space", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let recorded = fixture.recorded.lock().unwrap();
        assert!(
            recorded
                .iter()
                .any(|body| body.to_string().contains("space_paused")),
            "the provider sees space_paused in the automation_create result: {recorded:?}"
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_an_automation_tells_the_bot_the_local_weekday_of_its_next_run() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "lesson reminder",
                "when": {"kind": "schedule", "at": "2026-12-21T23:30:00Z"},
                "prompt": "Prepare the lesson."
            }),
        ),
        text("saved"),
    ])
    .await;
    // This session reads Asia/Shanghai, where the UTC Monday evening is already
    // Tuesday morning. The sender's own socket keeps the session connected.
    let mut zoned = open_socket_with_zone(
        &fixture.running,
        &fixture.local.token,
        &[],
        Some("Asia/Shanghai"),
    )
    .await;
    let _ = zoned.close(None).await;
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "create a lesson reminder",
    )
    .await;
    fixture
        .wait_for_full("the creation run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let recorded = fixture.recorded.lock().unwrap();
        let bodies = recorded
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            bodies.contains("Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)"),
            "the provider sees the local weekday confirmation: {recorded:?}"
        );
        assert!(
            !bodies.contains("Monday, 2026-12-22"),
            "the wrong UTC weekday never reaches the provider: {recorded:?}"
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn listing_and_updating_automations_gives_the_bot_local_next_run_text() {
    let mut fixture = fixture(vec![
        tool("automation_list", json!({})),
        tool("automation_update", json!({})),
        text("managed"),
        tool("automation_list", json!({})),
        text("paused list"),
    ])
    .await;
    // The same session reads Asia/Shanghai.
    let mut zoned = open_socket_with_zone(
        &fixture.running,
        &fixture.local.token,
        &[],
        Some("Asia/Shanghai"),
    )
    .await;
    let _ = zoned.close(None).await;
    let created = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::AutomationCreate(neha::surface::AutomationCreate {
            bot: fixture.local.bot,
            conversation: Some(fixture.local.chat),
            name: "lesson reminder".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                at: Some("2026-12-21T23:30:00Z".parse().unwrap()),
                ..neha::record::AutomationSchedule::default()
            }),
            prompt: "Prepare the lesson.".to_owned(),
            time_zone: Some("Asia/Shanghai".to_owned()),
        }),
    )
    .await;
    let work: Id = created["work"].as_str().unwrap().parse().unwrap();
    {
        let mut script = fixture.script.lock().unwrap();
        for reply in script.iter_mut() {
            if let ScriptedReply::Tool { name, arguments } = reply
                && name.as_str() == "automation_update"
            {
                *arguments = json!({
                    "work": work,
                    "trigger": {"kind": "schedule", "at": "2026-12-23T23:30:00Z"}
                });
            }
        }
    }
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "list and reschedule",
    )
    .await;
    fixture
        .wait_for_full("the list and update run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let recorded = fixture.recorded.lock().unwrap();
        let bodies = recorded
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            bodies.contains("Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)"),
            "the list result carries the local next run: {recorded:?}"
        );
        assert!(
            bodies.contains(
                "Updated; it will run automatically on Thursday, 2026-12-24 at 07:30 (Asia/Shanghai)."
            ),
            "the update result carries the recomputed local next run: {recorded:?}"
        );
    }
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await;
    let before = fixture.recorded.lock().unwrap().len();
    let paused_run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "list while paused",
    )
    .await;
    fixture
        .wait_for_full("the paused list run", |state| {
            state
                .run_record(paused_run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let recorded = fixture.recorded.lock().unwrap();
        let mut paused_list = None;
        for request in &recorded[before..] {
            if let Some(messages) = request["messages"].as_array() {
                for message in messages {
                    if message["role"] == "tool"
                        && let Some(content) = message["content"].as_str()
                        && content.contains("\"space_paused\":true")
                    {
                        paused_list = Some(content.to_owned());
                    }
                }
            }
        }
        let paused_list = paused_list.expect("the paused list result reaches the Model");
        assert!(
            !paused_list.contains("next_due_text"),
            "a paused Space omits the local next run: {paused_list}"
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_fires_once_and_returns_its_result_to_the_original_chat() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "daily check",
                "when": schedule_every(300),
                "prompt": "Report the automation result."
            }),
        ),
        text("created"),
        text("standing result"),
    ])
    .await;
    let (_created, work, view) = create_work(&mut fixture).await;
    assert!(view["next_due"].is_string());
    let due = view["next_due"].as_str().unwrap().to_owned();
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the scheduled run", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history.iter().any(|firing| {
                        matches!(firing.outcome, AutomationOutcome::Started { .. })
                            && state.all_runs().any(|run| {
                                run.automation == Some(work) && run.status == RunStatus::Succeeded
                            })
                    })
                })
        })
        .await;
    {
        let state = fixture.full_state().await;
        let history = state.automation_history(work, 20);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].scheduled_at.to_string(), due);
        let AutomationOutcome::Started { run, check: None } = history[0].outcome else {
            panic!("the schedule started a normal run");
        };
        let run = state.run_record(run).unwrap();
        assert_eq!(run.origin, RunOrigin::Automation);
        assert!(!state.attended(run));
    }
    let messages = messages(&fixture).await;
    assert!(messages.iter().any(|message| {
        message["author"]["kind"] == "bot" && message["text"] == "standing result"
    }));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_is_quiet_until_its_output_changes() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "watch value",
                "when": {"kind": "watch", "command": "cat value.txt", "every_seconds": 300},
                "prompt": "Explain the changed value."
            }),
        ),
        text("created"),
        text("the value changed"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let requests = fixture.recorded.lock().unwrap().len();
    let message_count = messages(&fixture).await.len();

    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the first check run", || {
            fixture.state().runs.values().any(|run| {
                run.quiet
                    && run.automation == Some(work)
                    && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
            })
        })
        .await;
    assert_eq!(
        fixture.state().chats[&fixture.local.chat].status,
        neha_space::ChatStatus::Idle
    );
    let check = {
        let state = fixture.state();
        state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work))
            .unwrap()
            .id
    };
    fixture
        .wait_for("the check approval or action", || {
            let state = fixture.state();
            state
                .runs
                .get(&check)
                .is_some_and(|run| run.approval.is_some() || !run.actions.is_empty())
        })
        .await;
    let approval = {
        let state = fixture.state();
        state.runs.get(&check).and_then(|run| run.approval)
    };
    if let Some(approval) = approval {
        decide_approval(&mut fixture.local.socket, approval, true, false).await;
    }
    fixture
        .wait_for("the check action", || {
            fixture
                .state()
                .runs
                .get(&check)
                .is_some_and(|run| !run.actions.is_empty())
        })
        .await;
    tokio::time::timeout(
        Duration::from_secs(10),
        answer_shell(&mut fixture.local.device, 0, "baseline", ""),
    )
    .await
    .expect("the first check reaches the Computer");
    fixture
        .wait_for_full("the baseline firing", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    assert!(matches!(
        fixture.full_state().await.automation_history(work, 20)[0].outcome,
        AutomationOutcome::Checked { .. }
    ));
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests);
    assert_eq!(messages(&fixture).await.len(), message_count);

    fixture.clock.advance(Duration::from_secs(300));
    tokio::time::timeout(
        Duration::from_secs(10),
        answer_shell(&mut fixture.local.device, 0, "baseline", ""),
    )
    .await
    .expect("the unchanged check reaches the Computer");
    fixture
        .wait_for_full("the unchanged firing", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 2)
        })
        .await;
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests);
    assert_eq!(
        fixture.state().chats[&fixture.local.chat].status,
        neha_space::ChatStatus::Idle
    );
    let check_ids: Vec<Id> = {
        let state = fixture.full_state().await;
        let mut ids: Vec<Id> = state
            .all_runs()
            .filter(|run| run.quiet && run.automation == Some(work))
            .map(|run| run.id)
            .collect();
        ids.sort_by_key(|run| state.run_record(*run).unwrap().seq);
        ids
    };
    assert_eq!(check_ids.len(), 2);
    assert_ne!(check_ids[0], check_ids[1]);

    fixture.clock.advance(Duration::from_secs(300));
    tokio::time::timeout(
        Duration::from_secs(10),
        answer_shell(&mut fixture.local.device, 0, "changed", ""),
    )
    .await
    .expect("the changed check reaches the Computer");
    fixture
        .wait_for_full("the changed run", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history
                        .iter()
                        .any(|firing| matches!(firing.outcome, AutomationOutcome::Started { .. }))
                })
                && state.all_runs().any(|run| {
                    run.automation == Some(work) && !run.quiet && run.status == RunStatus::Succeeded
                })
        })
        .await;
    let normal_run = {
        let state = fixture.full_state().await;
        state
            .all_runs()
            .find(|run| {
                run.automation == Some(work) && !run.quiet && run.status == RunStatus::Succeeded
            })
            .unwrap()
            .id
    };
    assert!(!check_ids.contains(&normal_run));
    let last = {
        let requests = fixture.recorded.lock().unwrap();
        requests.last().unwrap().to_string()
    };
    assert!(last.contains("Previous output"));
    assert!(last.contains("baseline"));
    assert!(last.contains("Current output"));
    assert!(last.contains("changed"));
    assert!(
        messages(&fixture)
            .await
            .iter()
            .any(|message| message["text"] == "the value changed")
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_fingerprints_use_exit_code_and_stdout_not_stderr() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "structured watch",
                "when": {"kind": "watch", "command": "cat result.txt", "every_seconds": 300},
                "prompt": "explain the change"
            }),
        ),
        text("created"),
        text("nonzero result"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let requests = fixture.recorded.lock().unwrap().len();

    fixture.clock.advance(Duration::from_secs(300));
    approve_check(&mut fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "same", "first diagnostic").await;
    fixture
        .wait_for_full("the baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;

    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "same", "second diagnostic").await;
    fixture
        .wait_for_full("the stderr-only check", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 2)
        })
        .await;
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests);

    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 1, "same", "second diagnostic").await;
    fixture
        .wait_for_full("the nonzero exit change", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history
                        .iter()
                        .any(|firing| matches!(firing.outcome, AutomationOutcome::Started { .. }))
                })
                && state.all_runs().any(|run| {
                    run.automation == Some(work) && !run.quiet && run.status == RunStatus::Succeeded
                })
        })
        .await;
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests + 1);
    let prompt = fixture.recorded.lock().unwrap().last().unwrap().to_string();
    assert!(prompt.contains("exit code changed from 0 to 1"), "{prompt}");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_out_watch_is_a_failed_check_and_keeps_the_baseline() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "timeout watch",
                "when": {"kind": "watch", "command": "cat value.txt", "every_seconds": 300},
                "prompt": "explain the change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let requests = fixture.recorded.lock().unwrap().len();

    fixture.clock.advance(Duration::from_secs(300));
    approve_check(&mut fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "stable", "").await;
    fixture
        .wait_for_full("the baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;

    fixture.clock.advance(Duration::from_secs(300));
    answer_timeout(&mut fixture.local.device).await;
    fixture
        .wait_for_full("the failed check", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 2)
        })
        .await;
    let failed = fixture.full_state().await.automation_history(work, 20)[0].clone();
    assert_eq!(failed.run_status, Some(RunStatus::Failed));
    assert!(failed.run_error.is_some());

    fixture.clock.advance(Duration::from_secs(300));
    answer_incomplete_shell(&mut fixture.local.device).await;
    fixture
        .wait_for_full("the incomplete check", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 3)
        })
        .await;
    assert_eq!(
        fixture.full_state().await.automation_history(work, 20)[0].run_status,
        Some(RunStatus::Failed)
    );

    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "stable", "").await;
    fixture
        .wait_for_full("the unchanged retry", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 4)
        })
        .await;
    assert!(matches!(
        fixture.full_state().await.automation_history(work, 20)[0].outcome,
        AutomationOutcome::Checked { .. }
    ));
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_quiet_check_recovers_without_a_message() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "interrupted check",
                "when": {"kind": "watch", "command": "never-finish", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    let run = approve_check(&mut fixture, work).await;
    tokio::time::timeout(
        Duration::from_secs(10),
        next_host_frame(&mut fixture.local.device),
    )
    .await
    .expect("the check action starts");
    // Stop the old pump and wait for it before restarting: the recorded
    // Watcher action must still be unfinished, not a Computer result the
    // shutdown wrote as it closed the channel.
    fixture.running.test_fields().shutdown_runs().await;
    let fixture = fixture.restart_after(Duration::ZERO).await;
    fixture
        .wait_for_full("the interrupted check to converge", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Cancelled)
        })
        .await;
    // The Run's cancellation and its recorded history are written by the
    // recovery path in order; wait for the history too before reading it.
    fixture
        .wait_for_full("the interrupted check to record its history", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    let history = fixture.full_state().await.automation_history(work, 20);
    assert_eq!(history.len(), 1);
    assert!(matches!(
        history[0].outcome,
        AutomationOutcome::Checked { .. }
    ));
    assert_eq!(history[0].run_status, Some(RunStatus::Cancelled));
    assert!(
        history[0]
            .run_error
            .as_deref()
            .unwrap()
            .contains("interrupted")
    );
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data["run"] != json!(run)
        })
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_quiet_check_publishes_one_terminal_event() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "denied check",
                "when": {"kind": "watch", "command": "deny-me", "every_seconds": 300},
                "prompt": "explain the change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the quiet check approval", || {
            let state = fixture.state();
            state
                .runs
                .values()
                .any(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
        })
        .await;
    let (run, approval) = {
        let state = fixture.state();
        let run = state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
            .unwrap();
        (run.id, run.approval.unwrap())
    };
    let cursor = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let mut subscriber = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    assert!(subscribe_events(&mut subscriber, cursor).await.is_empty());
    let mut internal = fixture.running.test_fields().events.subscribe();

    decide_approval(&mut fixture.local.socket, approval, false, false).await;

    let mut internal_terminal = 0;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .expect("the internal bus receives the denied check's end")
            .unwrap();
        if event.kind == EventKind::RunFinished && event.data["run"] == json!(run) {
            internal_terminal += 1;
            if internal_terminal == 1 {
                break;
            }
        }
    }
    let mut socket_terminal = 0;
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), next_frame(&mut subscriber, None))
            .await
            .expect("the WebSocket receives the denied check's end");
        if let ServerFrame::Event { event } = frame
            && event.kind == EventKind::RunFinished
            && event.data["run"] == json!(run)
        {
            socket_terminal += 1;
            if socket_terminal == 1 {
                break;
            }
        }
    }

    // A later recorded event is an ordering barrier: any duplicate terminal
    // event from the denial would appear before this marker.
    let mut marker = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    command(
        &mut marker,
        Id::new(),
        CommandCall::NotificationMute {
            scope: NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .expect("the internal bus receives the marker")
            .unwrap();
        if event.kind == EventKind::RunFinished && event.data["run"] == json!(run) {
            internal_terminal += 1;
        }
        if event.kind == EventKind::NotificationMuted {
            break;
        }
    }
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), next_frame(&mut subscriber, None))
            .await
            .expect("the WebSocket receives the marker");
        match frame {
            ServerFrame::Event { event }
                if event.kind == EventKind::RunFinished && event.data["run"] == json!(run) =>
            {
                socket_terminal += 1;
            }
            ServerFrame::Event { event } if event.kind == EventKind::NotificationMuted => break,
            ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame before the marker: {other:?}"),
        }
    }
    let recorded = fixture
        .running
        .test_fields()
        .store
        .events_from(cursor, 1000)
        .await
        .unwrap()
        .events;
    let recorded_terminal = recorded
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .count();
    assert_eq!(recorded_terminal, 1);
    assert_eq!(internal_terminal, 1);
    assert_eq!(socket_terminal, 1);
    let denied = fixture.full_state().await;
    assert_eq!(denied.run_record(run).unwrap().status, RunStatus::Cancelled);
    assert!(denied.run_record(run).unwrap().actions.is_empty());
    assert!(
        denied
            .run_record(run)
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|error| error.contains("denied the Watcher action")),
        "the check says it was denied quietly"
    );
    assert!(
        recorded.iter().all(|event| {
            event.kind != EventKind::ActionStarted || event.data["run"] != json!(run)
        }),
        "the denied check runs no action"
    );
    assert!(
        recorded.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("run") != Some(&json!(run))
        }),
        "a denied quiet check writes no Chat Message"
    );

    subscriber.close(None).await.unwrap();
    marker.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_quiet_action_settles_before_recovery_checks_the_budget() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "finished action",
                "when": {"kind": "watch", "command": "finish-before-stop", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    let run = approve_check(&mut fixture, work).await;
    // Park the quiet check right after `ActionFinished` + `RunStep` commit and
    // before `quiet.finish` appends `RunFinished`, keeping `_release` un-notified
    // so `restart_after` shuts the pump down before any terminal Run event lands.
    let pause = neha_space::test_support::commands::pause_quiet_finish_for_test(run);
    answer_shell(&mut fixture.local.device, 0, "finished", "").await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached())
        .await
        .expect("the Action result is recorded before the terminal append");

    let fixture = fixture
        .restart_after(Duration::from_secs(60 * 60 + 1))
        .await;
    fixture
        .wait_for_full(
            "the finished Action settles successfully and records its history after restart",
            |state| {
                state.run_record(run)
                    .is_some_and(|run| run.status == RunStatus::Succeeded)
                    && state.automation_history(work, 20).iter().any(|entry| {
                        entry.run_status == Some(RunStatus::Succeeded)
                            && matches!(entry.outcome, AutomationOutcome::Checked { run: checked } if checked == run)
                    })
            },
        )
        .await;
    let history = fixture.full_state().await.automation_history(work, 20);
    assert!(history.iter().any(|entry| {
        entry.run_status == Some(RunStatus::Succeeded)
            && matches!(entry.outcome, AutomationOutcome::Checked { .. })
    }));
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .unwrap();
    assert_eq!(finished.data["status"], json!(RunStatus::Succeeded));
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data["run"] != json!(run)
        })
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_action_rechecks_the_deadline_after_approval() {
    let mut fixture = fixture_with_config(
        "[limits]\nrun_wall_clock = \"1m\"\n",
        vec![
            tool(
                "automation_create",
                json!({
                    "name": "approval deadline",
                    "when": {"kind": "watch", "command": "never-start", "every_seconds": 300},
                    "prompt": "explain a change"
                }),
            ),
            text("created"),
        ],
    )
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    let (run, approval) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let found = {
                let state = fixture.state();
                state.runs.values().find_map(|run| {
                    if run.quiet && run.automation == Some(work) && run.status == RunStatus::Waiting
                    {
                        run.approval.map(|approval| (run.id, approval))
                    } else {
                        None
                    }
                })
            };
            if let Some(found) = found {
                break found;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the quiet check asks for approval");

    fixture.clock.pause();
    fixture.clock.advance(Duration::from_secs(61));
    decide_approval(&mut fixture.local.socket, approval, true, false).await;
    fixture
        .wait_for_full(
            "the approved Action stops at the expired deadline",
            |state| {
                state
                    .run_record(run)
                    .is_some_and(|run| run.status == RunStatus::Failed)
            },
        )
        .await;
    let (actions_empty, error) = {
        let state = fixture.full_state().await;
        let run = state.run_record(run).unwrap();
        (run.actions.is_empty(), run.error.clone().unwrap())
    };
    assert!(actions_empty);
    assert!(error.contains("wall-clock limit"), "{error}");
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(events.iter().all(|event| {
        event.kind != EventKind::ActionStarted || event.data["run"] != json!(run)
    }));

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_backfill_records_a_cancelled_check_whose_firing_was_lost() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "cancel gap",
                "when": {"kind": "watch", "command": "slow", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    let run = approve_check(&mut fixture, work).await;
    tokio::time::timeout(
        Duration::from_secs(10),
        next_host_frame(&mut fixture.local.device),
    )
    .await
    .expect("the check action starts");
    let draft = neha::record::EventDraft::new(
        EventKind::RunFinished,
        neha::record::Author::Bot(fixture.local.bot),
        json!({"run": run, "status": "cancelled", "error": "check cancelled"}),
    )
    .acting(fixture.state().runs[&run].acting);
    fixture
        .running
        .append_for_test(
            neha_space::AppendRequest::new(Id::new(), "cancel-gap".to_owned(), vec![draft])
                .with_at(fixture.clock.now()),
        )
        .await
        .unwrap();
    let fixture = fixture.restart_after(Duration::ZERO).await;
    fixture
        .wait_for_full("the backfilled check", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    let history = fixture.full_state().await.automation_history(work, 20);
    assert!(matches!(
        history[0].outcome,
        AutomationOutcome::Checked { .. }
    ));
    assert_eq!(history[0].run_status, Some(RunStatus::Cancelled));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_during_a_changed_check_skips_the_handoff_and_keeps_the_baseline() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "pause in flight",
                "when": {"kind": "watch", "command": "check", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    approve_check(&mut fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "old", "").await;
    fixture
        .wait_for_full("the baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    let baseline = fixture.state().automation[&work].fingerprint.clone();
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the second check run", |state| {
            state.all_runs().filter(|run| run.quiet).count() == 2
        })
        .await;
    let second = fixture
        .full_state()
        .await
        .all_runs()
        .filter(|run| run.quiet)
        .max_by_key(|run| run.seq)
        .unwrap()
        .id;
    fixture
        .wait_for("the second approval or action", || {
            let state = fixture.state();
            state
                .runs
                .get(&second)
                .is_some_and(|run| run.approval.is_some() || !run.actions.is_empty())
        })
        .await;
    let approval = {
        let state = fixture.state();
        state.runs.get(&second).and_then(|run| run.approval)
    };
    if let Some(approval) = approval {
        decide_approval(&mut fixture.local.socket, approval, true, false).await;
    }
    fixture
        .wait_for("the second check action", || {
            fixture
                .state()
                .runs
                .get(&second)
                .is_some_and(|run| !run.actions.is_empty())
        })
        .await;
    let request = tokio::time::timeout(
        Duration::from_secs(10),
        next_host_frame(&mut fixture.local.device),
    )
    .await
    .expect("the second check starts");
    let request = match request {
        neha_computer::channel::HostFrame::Action { id, .. } => id,
        other => panic!("expected the second check action, got {other:?}"),
    };
    let mut manager = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    command(
        &mut manager,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        }),
    )
    .await;
    manager.close(None).await.unwrap();
    reply_shell_frame(&mut fixture.local.device, request, 0, "new", "").await;
    fixture
        .wait_for_full("the paused handoff", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 2)
        })
        .await;
    assert!(matches!(
        fixture.full_state().await.automation_history(work, 20)[0].outcome,
        AutomationOutcome::Skipped {
            reason: neha::record::AutomationSkipReason::Paused,
            ..
        }
    ));
    assert_eq!(fixture.state().automation[&work].fingerprint, baseline);
    assert!(
        !fixture
            .full_state()
            .await
            .all_runs()
            .any(|run| { run.automation == Some(work) && !run.quiet })
    );
    let fixture = fixture.restart_after(Duration::ZERO).await;
    let replayed = fixture.full_state().await;
    assert_eq!(replayed.automation_history(work, 20).len(), 2);
    assert!(
        !replayed
            .all_runs()
            .any(|run| { run.automation == Some(work) && !run.quiet })
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_handoff_and_member_removal_share_one_replayable_boundary() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "membership race",
                "when": {"kind": "watch", "command": "check", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
        text("done"),
    ])
    .await;
    let joined = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let creator: Id = serde_json::from_value(joined["account"]["id"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named {
                users: vec![creator],
            },
        }),
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Race".to_owned(),
                users: vec![creator],
                bots: vec![fixture.local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let mut creator_socket =
        open_socket_with(&fixture.running, joined["token"].as_str().unwrap(), &[]).await;
    let created = command(
        &mut creator_socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "create race work".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let creation: Id = serde_json::from_value(created["runs"][0]["run"].clone()).unwrap();
    answer_group_creation(&fixture, &mut creator_socket, group, creation).await;
    let work = fixture
        .state()
        .automation
        .values()
        .find(|work| work.conversation == group)
        .unwrap()
        .work;
    fixture.clock.advance(Duration::from_secs(300));
    // A Local Computer's approvals are answered by the machine's owner.
    approve_check(&mut fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "old", "").await;
    fixture
        .wait_for_full("the baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the second check", |state| {
            state.all_runs().filter(|run| run.quiet).count() == 2
        })
        .await;
    let second = fixture
        .full_state()
        .await
        .all_runs()
        .filter(|run| run.quiet)
        .max_by_key(|run| run.seq)
        .unwrap()
        .id;
    fixture
        .wait_for("the second approval or action", || {
            let state = fixture.state();
            state
                .runs
                .get(&second)
                .is_some_and(|run| run.approval.is_some() || !run.actions.is_empty())
        })
        .await;
    let approval = fixture
        .state()
        .runs
        .get(&second)
        .and_then(|run| run.approval);
    if let Some(approval) = approval {
        decide_approval(&mut fixture.local.socket, approval, true, false).await;
    }
    fixture
        .wait_for("the second action", || {
            fixture
                .state()
                .runs
                .get(&second)
                .is_some_and(|run| !run.actions.is_empty())
        })
        .await;
    let request = tokio::time::timeout(
        Duration::from_secs(10),
        next_host_frame(&mut fixture.local.device),
    )
    .await
    .expect("the second action frame");
    let request = match request {
        neha_computer::channel::HostFrame::Action { id, .. } => id,
        other => panic!("expected the second action, got {other:?}"),
    };
    let pause = neha_space::test_support::pause_check_handoff_for_test(second);
    reply_shell_frame(&mut fixture.local.device, request, 0, "new", "").await;
    fixture
        .wait_for_full("the second check finishes", |state| {
            state
                .run_record(second)
                .is_some_and(|run| run.status != RunStatus::Running)
        })
        .await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached())
        .await
        .expect("the handoff reaches its admission boundary");
    let mut owner_socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let removal = tokio::spawn(async move {
        command(
            &mut owner_socket,
            Id::new(),
            CommandCall::GroupMemberRemove {
                group,
                member: neha::record::GroupMemberRef::User { id: creator },
            },
        )
        .await
    });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !removal.is_finished(),
        "member removal must wait for the handoff gate"
    );
    pause.release();
    removal.await.unwrap();
    let history = fixture.full_state().await.automation_history(work, 20);
    assert!(matches!(
        history[0].outcome,
        AutomationOutcome::Started { .. }
    ));
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let queued = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunQueued
                && event.data["automation"] == json!(work)
                && event.data.get("quiet").is_none()
        })
        .unwrap()
        .seq;
    let removed = events
        .iter()
        .find(|event| event.kind == EventKind::GroupGrantRevoked)
        .unwrap()
        .seq;
    assert!(queued < removed);
    let fixture = fixture.restart_after(Duration::ZERO).await;
    assert!(fixture.state().automation[&work].paused);
    let _ = creator_socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_watch_command_never_reuses_an_older_generation_baseline() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "command change",
                "when": {"kind": "watch", "command": "cat old.txt", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let requests = fixture.recorded.lock().unwrap().len();
    fixture.clock.advance(Duration::from_secs(300));
    approve_check(&mut fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "same", "").await;
    fixture
        .wait_for_full("the old baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
        })
        .await;
    let mut manager = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    command(
        &mut manager,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: None,
            trigger: Some(
                serde_json::from_value(json!({
                    "kind": "watch",
                    "command": "cat new.txt",
                    "every_seconds": 300
                }))
                .unwrap(),
            ),
            prompt: None,
            paused: None,
        }),
    )
    .await;
    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "same", "").await;
    fixture
        .wait_for_full("the new baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 2)
        })
        .await;
    command(
        &mut manager,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: None,
            trigger: Some(
                serde_json::from_value(json!({
                    "kind": "watch",
                    "command": "cat old.txt",
                    "every_seconds": 300
                }))
                .unwrap(),
            ),
            prompt: None,
            paused: None,
        }),
    )
    .await;
    manager.close(None).await.unwrap();
    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "same", "").await;
    fixture
        .wait_for_full("the third generation baseline", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 3)
        })
        .await;
    let replayed = fixture.full_state().await;
    assert!(
        replayed
            .automation_history(work, 20)
            .iter()
            .all(|firing| matches!(firing.outcome, AutomationOutcome::Checked { .. }))
    );
    assert!(
        !replayed
            .all_runs()
            .any(|run| { run.automation == Some(work) && !run.quiet })
    );
    assert_eq!(fixture.recorded.lock().unwrap().len(), requests);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_check_resume_uses_the_command_recorded_at_dispatch() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "pinned command",
                "when": {"kind": "watch", "command": "printf original", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the check approval", || {
            let state = fixture.state();
            state
                .runs
                .values()
                .any(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
        })
        .await;
    let approval = {
        let state = fixture.state();
        state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
            .unwrap()
            .approval
            .unwrap()
    };
    let mut manager = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    command(
        &mut manager,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: None,
            trigger: Some(
                serde_json::from_value(json!({
                    "kind": "watch",
                    "command": "printf changed",
                    "every_seconds": 300
                }))
                .unwrap(),
            ),
            prompt: None,
            paused: None,
        }),
    )
    .await;
    manager.close(None).await.unwrap();
    let mut fixture = fixture.restart_after(Duration::ZERO).await;
    decide_approval(&mut fixture.local.socket, approval, true, false).await;
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        answer_shell(&mut fixture.local.device, 0, "ok", ""),
    )
    .await
    .expect("the resumed check reaches the Computer");
    match action {
        neha_computer::channel::WireAction::Shell { command, .. } => {
            assert_eq!(command, "printf original");
        }
        other => panic!("the check did not run its recorded shell command: {other:?}"),
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_quiet_check_approval_cancels_without_executing() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "expired check",
                "when": {"kind": "watch", "command": "printf never", "every_seconds": 300},
                "prompt": "explain a change"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the check approval", || {
            let state = fixture.state();
            state
                .runs
                .values()
                .any(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
        })
        .await;
    let run = {
        let state = fixture.state();
        state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work) && run.approval.is_some())
            .unwrap()
            .id
    };
    fixture.clock.advance(Duration::from_secs(31 * 60));
    fixture
        .wait_for_full("the expired check to converge", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Cancelled)
        })
        .await;
    assert!(
        fixture
            .full_state()
            .await
            .run_record(run)
            .unwrap()
            .actions
            .is_empty()
    );
    let started = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        started
            .iter()
            .all(|event| event.kind != EventKind::ActionStarted || event.data["run"] != json!(run))
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn history_returns_run_details_only_to_creator_or_bot_owner() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "visibility",
                "when": schedule_every(300),
                "prompt": "do it"
            }),
        ),
        text("created"),
        ScriptedReply::StreamError {
            code: "server_error".to_owned(),
            message: "private run failure".to_owned(),
        },
    ])
    .await;
    let creator = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let creator_id: Id = serde_json::from_value(creator["account"]["id"].clone()).unwrap();
    let member = join(&fixture.running, "", "Linus", "correct horse battery").await;
    let member_id: Id = serde_json::from_value(member["account"]["id"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named {
                users: vec![creator_id, member_id],
            },
        }),
    )
    .await;
    let mut creator_socket =
        open_socket_with(&fixture.running, creator["token"].as_str().unwrap(), &[]).await;
    let group: Id = serde_json::from_value(
        command(
            &mut creator_socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Visibility".to_owned(),
                users: vec![member_id],
                bots: vec![fixture.local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let queued = command(
        &mut creator_socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "create visibility work".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    answer_group_creation(&fixture, &mut creator_socket, group, run).await;
    let work = fixture
        .state()
        .automation
        .values()
        .find(|work| work.conversation == group)
        .unwrap()
        .work;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the Automation failure", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .all_runs()
                    .any(|run| run.automation == Some(work) && run.status == RunStatus::Failed)
        })
        .await;

    let mut owner_socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let mut member_socket =
        open_socket_with(&fixture.running, member["token"].as_str().unwrap(), &[]).await;
    for socket in [&mut creator_socket, &mut owner_socket, &mut member_socket] {
        let listed = command(
            socket,
            Id::new(),
            CommandCall::AutomationList {
                bot: Some(fixture.local.bot),
            },
        )
        .await;
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|view| view["work"] == json!(work))
        );
    }
    for socket in [&mut creator_socket, &mut owner_socket] {
        let history = command(
            socket,
            Id::new(),
            CommandCall::AutomationHistory { work, limit: None },
        )
        .await;
        assert_eq!(history[0]["run_status"], "failed");
        assert!(
            history[0]["run_error"]
                .as_str()
                .unwrap()
                .contains("private run failure")
        );
    }
    let history = command(
        &mut member_socket,
        Id::new(),
        CommandCall::AutomationHistory { work, limit: None },
    )
    .await;
    assert!(history[0].get("run_status").is_none());
    assert!(history[0].get("run_error").is_none());
    assert!(history[0]["outcome"].is_object());
    creator_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    member_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creator_leaving_a_group_pauses_their_automation() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "group work",
                "when": schedule_every(300),
                "prompt": "do it"
            }),
        ),
        text("created"),
    ])
    .await;
    let joined = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let other: Id = serde_json::from_value(joined["account"]["id"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named { users: vec![other] },
        }),
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Team".to_owned(),
                users: vec![other],
                bots: vec![fixture.local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let mut socket =
        open_socket_with(&fixture.running, joined["token"].as_str().unwrap(), &[]).await;
    let run = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "create group automation".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run: Id = serde_json::from_value(run["runs"][0]["run"].clone()).unwrap();
    answer_group_creation(&fixture, &mut socket, group, run).await;
    let work = fixture
        .state()
        .automation
        .values()
        .find(|work| work.conversation == group)
        .unwrap()
        .work;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationList {
            bot: Some(fixture.local.bot),
        },
    )
    .await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["work"] == json!(work))
    );
    let history = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationHistory { work, limit: None },
    )
    .await;
    assert!(history.as_array().unwrap().is_empty());
    command(&mut socket, Id::new(), CommandCall::GroupLeave { group }).await;
    let view = fixture.state().automation[&work].clone();
    assert!(view.paused);
    assert_eq!(view.next_due, None);
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationList {
            bot: Some(fixture.local.bot),
        },
    )
    .await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["work"] == json!(work))
    );
    socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_creator_and_the_bot_owner_manage_a_group_automation() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "group work",
                "when": schedule_every(300),
                "prompt": "do it"
            }),
        ),
        text("created"),
    ])
    .await;
    let joined = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let creator: Id = serde_json::from_value(joined["account"]["id"].clone()).unwrap();
    let reader = join(&fixture.running, "", "Lin", "correct horse battery").await;
    let read_only: Id = serde_json::from_value(reader["account"]["id"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named {
                users: vec![creator, read_only],
            },
        }),
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Team".to_owned(),
                users: vec![creator, read_only],
                bots: vec![fixture.local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let mut creator_socket =
        open_socket_with(&fixture.running, joined["token"].as_str().unwrap(), &[]).await;
    let run = command(
        &mut creator_socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "create group automation".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run: Id = serde_json::from_value(run["runs"][0]["run"].clone()).unwrap();
    answer_group_creation(&fixture, &mut creator_socket, group, run).await;
    let work = fixture
        .state()
        .automation
        .values()
        .find(|work| work.conversation == group)
        .unwrap()
        .work;
    let created = list_work(&mut creator_socket, fixture.local.bot).await;
    let created = created
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["work"] == json!(work))
        .unwrap();
    assert_eq!(created["can_manage"], json!(true));

    let mut owner_socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let owned = list_work(&mut owner_socket, fixture.local.bot).await;
    let owned = owned
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["work"] == json!(work))
        .unwrap();
    assert_eq!(owned["can_manage"], json!(true), "the Bot owner manages it");

    let mut reader_socket =
        open_socket_with(&fixture.running, reader["token"].as_str().unwrap(), &[]).await;
    let read = list_work(&mut reader_socket, fixture.local.bot).await;
    let read = read
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["work"] == json!(work))
        .unwrap();
    assert!(
        read.get("can_manage").is_none(),
        "a Group reader sees the Automation without its controls: {read}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_catches_up_only_the_latest_missed_occurrence() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "catch up",
                "when": schedule_every(300),
                "prompt": "Report the catch-up."
            }),
        ),
        text("created"),
        text("caught up"),
    ])
    .await;
    let (_created, work, view) = create_work(&mut fixture).await;
    let first: neha::time::Timestamp = view["next_due"].as_str().unwrap().parse().unwrap();
    let fixture = fixture.restart_after(Duration::from_secs(900)).await;
    fixture
        .wait_for_full("the latest-only run", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .all_runs()
                    .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let state = fixture.full_state().await;
        let history = state.automation_history(work, 20);
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].scheduled_at.as_microseconds(),
            first.as_microseconds() + 600_000_000
        );
    }
    let prompt = fixture.recorded.lock().unwrap().last().unwrap().to_string();
    assert!(prompt.contains("Original scheduled time"));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_online_busy_bot_keeps_its_queued_automation_run() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "busy bot",
                "when": schedule_every(300),
                "prompt": "run later"
            }),
        ),
        text("created"),
        hold("long run"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let long_run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "start a long run",
    )
    .await;
    fixture
        .wait_for("the long run", || {
            fixture
                .state()
                .runs
                .get(&long_run)
                .is_some_and(|run| run.status == RunStatus::Running)
        })
        .await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the queued Automation run", || {
            fixture
                .state()
                .runs
                .values()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let queued = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the active skip", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history.iter().any(|firing| {
                        matches!(
                            firing.outcome,
                            AutomationOutcome::Skipped {
                                reason: neha::record::AutomationSkipReason::Active,
                                ..
                            }
                        )
                    })
                })
        })
        .await;
    assert_eq!(fixture.state().runs[&queued].status, RunStatus::Queued);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_run_finishing_wakes_a_queued_automation_run() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "slot release",
                "when": schedule_every(300),
                "prompt": "run after the slot"
            }),
        ),
        text("created"),
        hold("long run"),
        text("standing done"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let long_run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "start a long run",
    )
    .await;
    fixture
        .wait_for("the long run", || {
            fixture
                .state()
                .runs
                .get(&long_run)
                .is_some_and(|run| run.status == RunStatus::Running)
        })
        .await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the queued Automation run", || {
            fixture
                .state()
                .runs
                .values()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let queued = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;

    // Letting the ordinary Run end releases the slot; the Standing watcher
    // must let the queued Automation Run start on the same Bot.
    fixture.gates[0].open();
    fixture
        .wait_for_full("the queued Automation run", |state| {
            state
                .run_record(queued)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    fixture
        .wait_for_full("the ordinary run", |state| {
            state
                .run_record(long_run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    fixture.shutdown().await;
}

/// A Bot tool call `automation_run` on another Bot's idle Watcher queues its
/// quiet check Run and wakes the target Bot's pump without waiting for the
/// next Watcher interval.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_tool_run_wakes_an_idle_watcher_on_another_bot() {
    let mut fixture = fixture(vec![
        hold_tool("automation_run", json!({})),
        text("ran the watcher"),
    ])
    .await;
    // Bot B owns a Watcher whose next interval is a day away, so only the
    // manual run can start a check during the test.
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::AutomationCreate(AutomationCreate {
            bot: fixture.local.bot,
            conversation: Some(fixture.local.chat),
            name: "long watch".to_owned(),
            trigger: AutomationTrigger::Watch(AutomationWatch {
                command: "printf stable".to_owned(),
                every_seconds: 86_400,
            }),
            prompt: "Report the changed value.".to_owned(),
            time_zone: None,
        }),
    )
    .await;
    let work = *fixture
        .state()
        .automation
        .keys()
        .next()
        .expect("the Watcher is recorded");

    // Bot A runs on the Space Computer and calls the tool for Bot B's Watcher.
    let (_bot_a, chat_a, _computer_a) = hosted_bot(&mut fixture.local.socket).await;
    fixture.script.lock().unwrap()[1] = tool("automation_run", json!({"work": work}));
    fixture.gates[0].open();
    let queued = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: chat_a,
            text: "run the watcher now".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run_a = run_of(&queued);
    fixture
        .wait_for_full("Bot A's automation_run", |state| {
            state
                .run_record(run_a)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    assert!(
        fixture
            .full_state()
            .await
            .run_record(run_a)
            .expect("Bot A's run")
            .actions
            .iter()
            .any(|action| action.tool == "automation_run"),
        "Bot A called automation_run"
    );

    fixture
        .wait_for("Bot B's quiet check to start", || {
            fixture.state().runs.values().any(|run| {
                run.bot == fixture.local.bot
                    && run.automation == Some(work)
                    && run.quiet
                    && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
            })
        })
        .await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_in_process_hosted_bot_keeps_its_queued_automation_run() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "hosted busy bot",
                "when": schedule_every(300),
                "prompt": "run later"
            }),
        ),
        text("created"),
        hold("long hosted run"),
    ])
    .await;
    let (_bot, chat, _computer) = hosted_bot(&mut fixture.local.socket).await;
    let created = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "create hosted work".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let creation = run_of(&created);
    fixture
        .wait_for_full("the hosted creation run", |state| {
            state
                .run_record(creation)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let work = fixture
        .state()
        .automation
        .values()
        .find(|work| work.conversation == chat)
        .unwrap()
        .work;
    let long = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "start a long hosted run".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let long_run = run_of(&long);
    fixture
        .wait_for("the long hosted run", || {
            fixture
                .state()
                .runs
                .get(&long_run)
                .is_some_and(|run| run.status == RunStatus::Running)
        })
        .await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the queued hosted Automation run", || {
            fixture
                .state()
                .runs
                .values()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let queued = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the hosted active skip", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history.iter().any(|firing| {
                        matches!(
                            firing.outcome,
                            AutomationOutcome::Skipped {
                                reason: neha::record::AutomationSkipReason::Active,
                                ..
                            }
                        )
                    })
                })
        })
        .await;
    assert_eq!(fixture.state().runs[&queued].status, RunStatus::Queued);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnected_computer_runs_the_latest_queued_occurrence() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "latest offline",
                "when": schedule_every(300),
                "prompt": "run the latest occurrence"
            }),
        ),
        text("created"),
        text("latest result"),
    ])
    .await;
    let (_created, work, view) = create_work(&mut fixture).await;
    let first: neha::time::Timestamp = view["next_due"].as_str().unwrap().parse().unwrap();
    let _ = fixture.local.device.close(None).await;
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let listed = command(
                &mut fixture.local.socket,
                Id::new(),
                CommandCall::ComputerList,
            )
            .await;
            if listed.as_array().unwrap().iter().any(|view| {
                view["id"] == json!(fixture.local.computer) && view["online"] == json!(false)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Computer goes offline");
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the first queued occurrence", || {
            fixture
                .state()
                .runs
                .values()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let original_run = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;
    let mut manager = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    fixture.clock.advance(Duration::from_secs(1));
    let manual = command(&mut manager, Id::new(), CommandCall::AutomationRun { work }).await;
    assert!(
        matches!(manual["outcome"]["reason"].as_str(), Some("active")),
        "{manual}"
    );
    assert_eq!(
        fixture.state().runs[&original_run].status,
        RunStatus::Queued
    );
    manager.close(None).await.unwrap();
    fixture.clock.advance(Duration::from_secs(600));
    fixture
        .wait_for("the latest queued occurrence", || {
            let state = fixture.state();
            state.runs.values().any(|run| {
                run.automation == Some(work)
                    && run.status == RunStatus::Queued
                    && run.automation_scheduled_at
                        == Some(
                            neha::time::Timestamp::from_microseconds(
                                first.as_microseconds() + 600_000_000,
                            )
                            .unwrap(),
                        )
            })
        })
        .await;
    fixture.local.device = connect_computer(
        &fixture.running,
        &fixture.local.machine,
        fixture.local.computer,
    )
    .await;
    wait_online_yield(&mut fixture.local.socket, fixture.local.computer).await;
    fixture
        .wait_for_full("the latest occurrence to run", |state| {
            state.all_runs().any(|run| {
                run.automation == Some(work)
                    && run.status == RunStatus::Succeeded
                    && run.automation_scheduled_at
                        == Some(
                            neha::time::Timestamp::from_microseconds(
                                first.as_microseconds() + 600_000_000,
                            )
                            .unwrap(),
                        )
            })
        })
        .await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_queued_work_cancels_it_and_releases_its_slot() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "remove queued",
                "when": schedule_every(300),
                "prompt": "never run"
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let _ = fixture.local.device.close(None).await;
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let listed = command(
                &mut fixture.local.socket,
                Id::new(),
                CommandCall::ComputerList,
            )
            .await;
            if listed.as_array().unwrap().iter().any(|view| {
                view["id"] == json!(fixture.local.computer) && view["online"] == json!(false)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Computer goes offline");
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for("the queued run", || {
            fixture
                .state()
                .runs
                .values()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let run = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;
    let mut manager = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    command(
        &mut manager,
        Id::new(),
        CommandCall::AutomationRemove { work },
    )
    .await;
    let full = fixture.full_state().await;
    assert_eq!(full.run_record(run).unwrap().status, RunStatus::Cancelled);
    assert!(!fixture.state().automation.contains_key(&work));
    assert_eq!(fixture.state().automation_active_count(), 0);
    assert!(full.cold_snapshot().messages.iter().any(|message| {
        message.run == Some(run) && message.text.contains("removed before the run started")
    }));
    fixture.local.device = connect_computer(
        &fixture.running,
        &fixture.local.machine,
        fixture.local.computer,
    )
    .await;
    wait_online_yield(&mut fixture.local.socket, fixture.local.computer).await;
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::RunStarted || event.data["run"] != json!(run)
        })
    );
    manager.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_that_stays_offline_for_a_day_is_cancelled_once() {
    let once = neha::time::Timestamp::from_microseconds(
        ManualClock::default().now().as_microseconds() + 300_000_000,
    )
    .unwrap();
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "offline",
                "when": {"kind": "schedule", "at": once.to_string()},
                "prompt": "Run when the Computer returns."
            }),
        ),
        text("created"),
    ])
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let _ = fixture.local.device.close(None).await;
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let listed = command(
                &mut fixture.local.socket,
                Id::new(),
                CommandCall::ComputerList,
            )
            .await;
            if listed.as_array().unwrap().iter().any(|view| {
                view["id"] == json!(fixture.local.computer) && view["online"] == json!(false)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Computer goes offline");
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the offline queue entry", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .all_runs()
                    .any(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        })
        .await;
    let run = fixture
        .state()
        .runs
        .values()
        .find(|run| run.automation == Some(work) && run.status == RunStatus::Queued)
        .unwrap()
        .id;
    let mut fixture = fixture
        .restart_after(Duration::from_secs(24 * 60 * 60 + 1))
        .await;
    fixture
        .wait_for_full("the stale cancellation", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Cancelled)
        })
        .await;
    {
        let state = fixture.full_state().await;
        let history = state.automation_history(work, 20);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].run_status, Some(RunStatus::Cancelled));
        assert_eq!(
            history[0].run_error.as_deref(),
            Some("Computer was offline for more than 24 hours")
        );
    }
    let finished = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        finished
            .iter()
            .filter(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == json!(run)
            })
            .count(),
        1
    );
    let before = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let refused = try_command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, neha::error::ErrorCode::InvalidArgument);
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap(),
        before
    );
    fixture.shutdown().await;
}

/// Makes the local Bot the acting User's Primary Bot through a historical
/// record event, as records written before the slot was fixed could.
async fn make_primary(running: &Running, bot: Id) {
    let owner = running.test_fields().state.read().unwrap().bots[&bot].owner;
    running
        .append_for_test(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            format!("legacy-primary:{bot}"),
            vec![neha::record::EventDraft::new(
                EventKind::UserPrimaryBotSet,
                neha::record::Author::User(owner),
                json!({"user": owner, "bot": bot}),
            )],
        ))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_management_write_asks() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "management check",
                "when": {"kind": "watch", "command": "printf never", "every_seconds": 300},
                "prompt": "organize the Space"
            }),
        ),
        text("created"),
        tools(&[("load_tools", json!({"tools": ["space_create_bot"]}))]),
        tool(
            neha_loop::tools::SPACE_CREATE_BOT,
            json!({"name": "Behind the back"}),
        ),
        text("check done"),
    ])
    .await;
    make_primary(&fixture.running, fixture.local.bot).await;
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::NeverAsk,
        },
    )
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    watch_twice(&mut fixture, work).await;
    let card = wait_management_card(&fixture, |_| true).await;
    assert_eq!(card.reason, neha::record::ApprovalReason::SpaceManagement);
    let run = card.run;
    decide_approval(&mut fixture.local.socket, card.approval, false, false).await;
    fixture
        .wait_for_full("the denied prompt run to finish", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    assert!(
        fixture
            .running
            .test_fields()
            .store
            .events_from(neha::seq::Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
            .iter()
            .all(|event| event.kind != EventKind::BotCreated
                || event.data["name"] != json!("Behind the back")),
        "an unattended write never runs without its answer"
    );
    // The Watcher's command output reached the Run, so its end persists the
    // taint and a replay rebuilds it from the record.
    let replayed = fixture.full_state().await;
    assert_eq!(
        replayed.run_record(run).unwrap().tainted,
        Some(true),
        "a Watcher-triggered Run persists its taint"
    );
    fixture.shutdown().await;
}

/// Runs a watch once to record its baseline and once to change its output, so
/// the automation starts its prompt Run.
async fn watch_twice(fixture: &mut Fixture, work: Id) {
    fixture.clock.advance(Duration::from_secs(300));
    let check = allow_first_check(fixture, work).await;
    answer_shell(&mut fixture.local.device, 0, "never", "").await;
    fixture
        .wait_for_full("the baseline firing", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| history.len() == 1)
                && state
                    .run_record(check)
                    .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "changed", "").await;
    fixture
        .wait_for_full("the changed firing", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history
                        .iter()
                        .any(|firing| matches!(firing.outcome, AutomationOutcome::Started { .. }))
                })
        })
        .await;
}

/// Answers the watcher's first-use card for the machine's owner.
async fn allow_first_check(fixture: &mut Fixture, work: Id) -> Id {
    // A standard-mode first use raises a card; never-ask mode lets the check
    // start straight away. Wait for either, then answer only the card.
    fixture
        .wait_for("the check approval or action", || {
            let state = fixture.state();
            state.runs.values().any(|run| {
                run.quiet
                    && run.automation == Some(work)
                    && (run.approval.is_some() || !run.actions.is_empty())
            })
        })
        .await;
    let (run, approval) = {
        let state = fixture.state();
        let run = state
            .runs
            .values()
            .find(|run| run.quiet && run.automation == Some(work))
            .unwrap();
        (run.id, run.approval)
    };
    if let Some(approval) = approval {
        // An automation Run is unattended, so its cards never offer a lasting
        // answer: the one-time allow covers the Run, and the Chat's own first
        // use was already answered above.
        decide_approval(&mut fixture.local.socket, approval, true, false).await;
    }
    run
}

/// Waits for a Space management card the predicate accepts.
async fn wait_management_card(
    fixture: &Fixture,
    keep: impl Fn(&neha_record::state::ApprovalView) -> bool,
) -> neha_record::state::ApprovalView {
    let mut found = None;
    fixture
        .wait_for_full("the management approval", |state| {
            found = state
                .approvals()
                .find(|approval| {
                    approval.reason == neha::record::ApprovalReason::SpaceManagement
                        && keep(approval)
                })
                .cloned();
            found.is_some()
        })
        .await;
    found.expect("the management card")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_or_thinking_change_is_never_covered_by_a_management_allow_rule() {
    let other = Id::new();
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "model check",
                "when": {"kind": "watch", "command": "printf never", "every_seconds": 300},
                "prompt": "change a Bot"
            }),
        ),
        text("created"),
        tools(&[("load_tools", json!({"tools": ["space_update_bot"]}))]),
        tool(
            neha_loop::tools::SPACE_UPDATE_BOT,
            json!({"bot": other, "name": "Renamed"}),
        ),
        text("first check done"),
        tools(&[("load_tools", json!({"tools": ["space_update_bot"]}))]),
        tool(
            neha_loop::tools::SPACE_UPDATE_BOT,
            json!({"bot": other, "model": Id::new()}),
        ),
        text("second check done"),
    ])
    .await;
    make_primary(&fixture.running, fixture.local.bot).await;
    let (_created, work, _) = create_work(&mut fixture).await;

    // The first unattended update asks, and offers no lasting answer: a Run
    // the User did not start always asks again.
    watch_twice(&mut fixture, work).await;
    let card = wait_management_card(&fixture, |_| true).await;
    assert!(
        card.lasting_scope.is_none(),
        "an unattended card offers no lasting answer"
    );
    let first = card.run;
    decide_approval(&mut fixture.local.socket, card.approval, true, false).await;
    fixture
        .wait_for_full("the first prompt run to finish", |state| {
            state
                .run_record(first)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    // A User's hand-written tool rule still never covers a Model change.
    command(
        &mut fixture.local.socket,
        Id::new(),
        add_rule(
            fixture.local.bot,
            neha::record::RuleEffect::Allow,
            neha_loop::tools::SPACE_UPDATE_BOT,
            None,
            None,
        ),
    )
    .await;

    // A Model change is a boundary the rule never covers: the next changed
    // check's prompt Run asks again.
    fixture.clock.advance(Duration::from_secs(300));
    answer_shell(&mut fixture.local.device, 0, "changed again", "").await;
    let card = wait_management_card(&fixture, |approval| {
        approval.run != first && approval.lasting_scope.is_none()
    })
    .await;
    let run = card.run;
    decide_approval(&mut fixture.local.socket, card.approval, false, false).await;
    fixture
        .wait_for_full("the second prompt run to finish", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_runs_an_automations_local_use_silently() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "pwd",
                "when": schedule_every(300),
                "prompt": "run pwd"
            }),
        ),
        text("created"),
        tool("shell", json!({"command": "pwd"})),
        text("done"),
    ])
    .await;
    // Minimal prompts skips a clean owner Automation's routine Local work
    // under every Local policy, including the default Ask once, matching
    // watched work; no approval card is raised.
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    let mut worker = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let triggered = command(&mut worker, Id::new(), CommandCall::AutomationRun { work }).await;
    let run: Id = serde_json::from_value(triggered["outcome"]["run"].clone())
        .expect("the automation run names its Run");
    answer_shell(&mut fixture.local.device, 0, "/tmp\n", "").await;
    assert_eq!(
        wait_run(&mut fixture.local.socket, run).await["status"],
        "succeeded"
    );
    let approvals = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::ApprovalList {
            chat: Some(fixture.local.chat),
        },
    )
    .await;
    assert_eq!(
        approvals,
        json!([]),
        "Minimal prompts raises no card for a clean Automation's routine Local use"
    );

    worker.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_automation_tool_runs_end_to_end_under_its_new_name() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "every morning",
                "when": schedule_every(300),
                "prompt": "check in"
            }),
        ),
        tool("automation_list", json!({})),
        hold_tool("automation_run", json!({})),
        hold_tool("automation_pause", json!({})),
        hold_tool("automation_delete", json!({})),
        text("done"),
    ])
    .await;
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "manage automation",
    )
    .await;

    // The create call records the Automation; the next requests are held
    // until the test fills in the identifier it learned from the record.
    fixture
        .wait_for_full("the Automation", |state| state.automation.len() == 1)
        .await;
    let work = *fixture
        .state()
        .automation
        .keys()
        .next()
        .expect("the created Automation");
    {
        let mut script = fixture.script.lock().unwrap();
        // Each Automation call follows its own loader step: the create reply
        // sits at 1, then list at 3, then run, pause, and delete after it.
        script[5] = tool("automation_run", json!({"work": work}));
        script[7] = tool("automation_pause", json!({"work": work}));
        script[9] = tool("automation_delete", json!({"work": work}));
    }
    for gate in &fixture.gates {
        gate.open();
    }

    fixture
        .wait_for_full("the Automation to be deleted", |state| {
            state.automation.is_empty()
        })
        .await;
    fixture
        .wait_for_full("the run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;

    let state = fixture.full_state().await;
    let actions: Vec<String> = state
        .run_record(run)
        .expect("the run")
        .actions
        .iter()
        .map(|action| action.tool.clone())
        .collect();
    assert_eq!(
        actions,
        [
            "automation_create",
            "automation_list",
            "automation_run",
            "automation_pause",
            "automation_delete",
        ],
        "every Automation tool runs under its new name"
    );
    assert!(
        actions
            .iter()
            .all(|name| !name.starts_with("standing_work_")),
        "no old tool name reached the Model: {actions:?}"
    );

    fixture.shutdown().await;
}

/// A Watcher fires its prompt Run with the command's stdout in the trigger
/// text. That Run starts tainted, so a durable Automation write asks instead
/// of running silently, and the taint survives the record.
#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_trigger_run_is_tainted_from_its_first_step() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "watch value",
                "when": {"kind": "watch", "command": "cat value.txt", "every_seconds": 300},
                "prompt": "Explain the changed value."
            }),
        ),
        text("created"),
        tool(
            "automation_create",
            json!({
                "name": "follow up",
                "when": schedule_every(600),
                "prompt": "Send the changed value somewhere else."
            }),
        ),
        text("done"),
    ])
    .await;
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::NeverAsk,
        },
    )
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    watch_twice(&mut fixture, work).await;

    // The changed-output Run's Automation write asks under Minimal prompts:
    // without the taint Minimal prompts would run it without a card.
    fixture
        .wait_for_full("the tainted automation card", |state| {
            state.approvals().any(|approval| {
                state.runs.get(&approval.run).is_some_and(|run| {
                    run.automation == Some(work)
                        && !run.quiet
                        && approval.reason == neha::record::ApprovalReason::Review
                })
            })
        })
        .await;
    let (run, approval) = {
        let state = fixture.state();
        let run = state
            .runs
            .values()
            .find(|run| run.automation == Some(work) && !run.quiet && run.approval.is_some())
            .unwrap();
        (run.id, run.approval.unwrap())
    };
    let spawned = {
        let live = fixture.state();
        live.runs
            .get(&run)
            .expect("the Watcher trigger Run is hot")
            .clone()
    };
    // The trigger text carries the changed output, and the Run's history
    // begins tainted even before any of its own tools ran.
    assert_eq!(spawned.origin, RunOrigin::Automation);
    assert!(!spawned.quiet);
    decide_approval(&mut fixture.local.socket, approval, false, false).await;
    fixture
        .wait_for_full("the tainted prompt run to finish", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    // The taint lives in the record, so a restarted Space keeps it.
    let fixture = fixture.restart_after(Duration::ZERO).await;
    let replayed = fixture.full_state().await;
    assert_eq!(
        replayed.run_record(run).unwrap().tainted,
        Some(true),
        "the Watcher trigger Run persists Some(true)"
    );
    fixture.shutdown().await;
}

/// A Schedule fire carries no command output, so its prompt Run stays clean
/// and its Automation write keeps running silently under Minimal prompts.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_trigger_run_stays_clean() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "daily check",
                "when": schedule_every(300),
                "prompt": "Report the automation result."
            }),
        ),
        text("created"),
        tool(
            "automation_create",
            json!({
                "name": "follow up",
                "when": schedule_every(600),
                "prompt": "Send the report somewhere else."
            }),
        ),
        text("done"),
    ])
    .await;
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::NeverAsk,
        },
    )
    .await;
    let (_created, work, _) = create_work(&mut fixture).await;
    fixture.clock.advance(Duration::from_secs(300));
    fixture
        .wait_for_full("the scheduled run to finish", |state| {
            state
                .cold()
                .automation_firing_history(&work)
                .is_some_and(|history| {
                    history.iter().any(|firing| {
                        matches!(
                            firing.outcome,
                            AutomationOutcome::Started { run, .. } if state.run_record(run)
                                .is_some_and(|run| run.status == RunStatus::Succeeded)
                        )
                    })
                })
        })
        .await;
    let (_run, tainted, cards) = {
        let state = fixture.full_state().await;
        let run = state
            .cold()
            .automation_firing_history(&work)
            .unwrap()
            .iter()
            .find_map(|firing| match firing.outcome {
                AutomationOutcome::Started { run, .. } => Some(run),
                _ => None,
            })
            .unwrap();
        let cards = state
            .approvals()
            .filter(|approval| approval.run == run)
            .count();
        (run, state.run_record(run).unwrap().tainted, cards)
    };
    assert_eq!(tainted, Some(false), "a Schedule Run stays clean");
    assert_eq!(cards, 0, "a clean Automation write runs without a card");
    fixture.shutdown().await;
}

/// Deletes one Run's projected row, standing in for a projection that lost the
/// row a scan must not depend on.
async fn delete_projected_run(fixture: &Fixture, run: Id) {
    let mut connection = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(fixture.running.test_fields().home.db_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    let deleted = sqlx::query("DELETE FROM runs WHERE run_id = ?")
        .bind(run.to_string())
        .execute(&mut connection)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(deleted, 1, "the check row existed");
}

/// A Watcher trigger Run reads command output from its own persisted trigger
/// text, and its own command identifies it. It stays tainted while waiting on
/// the management card even when the quiet check's projected row is gone: a
/// projection gap must not make it look like a Schedule Run.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_watcher_run_stays_tainted_without_its_check_row() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "watch value",
                "when": {"kind": "watch", "command": "cat value.txt", "every_seconds": 300},
                "prompt": "Explain the changed value."
            }),
        ),
        text("created"),
        tools(&[("load_tools", json!({"tools": ["space_create_bot"]}))]),
        tool(
            neha_loop::tools::SPACE_CREATE_BOT,
            json!({"name": "Behind the back"}),
        ),
        text("check done"),
    ])
    .await;
    make_primary(&fixture.running, fixture.local.bot).await;
    let (_created, work, _) = create_work(&mut fixture).await;
    watch_twice(&mut fixture, work).await;
    let card = wait_management_card(&fixture, |_| true).await;
    let run = card.run;

    let replayed = fixture.full_state().await;
    let trigger = replayed
        .run_record(run)
        .expect("the waiting trigger Run is in the replay")
        .clone();
    assert_eq!(trigger.status, RunStatus::Waiting);
    assert_eq!(trigger.tainted, None, "a live Run has no end flag");
    assert!(
        trigger
            .automation_instruction
            .as_deref()
            .is_some_and(|text| text.contains("Current output")),
        "the record still carries the output the trigger read"
    );
    let at = trigger
        .automation_scheduled_at
        .expect("the trigger names its occurrence");
    let check = replayed
        .all_runs()
        .find(|candidate| {
            candidate.quiet
                && candidate.automation == Some(work)
                && candidate.automation_scheduled_at == Some(at)
        })
        .map(|candidate| candidate.id)
        .expect("the quiet check Run is in the replay");
    assert!(
        fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(check)
            .await
            .unwrap()
            .is_some(),
        "the check row exists before the projection gap"
    );
    delete_projected_run(&fixture, check).await;
    // The terminal check Run already left Hot; the scanned Run keeps its own
    // row and stays waiting in Hot state.
    assert!(!replayed.runs.contains_key(&check));
    assert!(replayed.terminal_run(check).is_some());
    assert_eq!(replayed.run_record(run).unwrap().tainted, None);
    assert!(
        neha_space::test_support::run_tainted(
            fixture.running.test_fields().store.backend().as_ref(),
            &replayed,
            run,
        )
        .await,
        "the Run's own command proves the Watcher taint without the check row"
    );
    fixture.shutdown().await;
}

/// Creating Automation through `CommandCall::AutomationCreate` defaults to
/// the caller's Chat with the Bot, returns the recorded creation result, and
/// replays idempotently under the same command id.
#[tokio::test(flavor = "multi_thread")]
async fn automation_create_command_opens_chat_and_replays_idempotently() {
    let fixture = fixture(vec![]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;

    let cmd_id = Id::new();
    let call = CommandCall::AutomationCreate(neha::surface::AutomationCreate {
        bot: fixture.local.bot,
        conversation: None,
        name: "Daily brief".to_owned(),
        trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            every_seconds: Some(3600),
            ..neha::record::AutomationSchedule::default()
        }),
        prompt: "Summarize overnight activity.".to_owned(),
        time_zone: Some("UTC".to_owned()),
    });
    let first = command(&mut socket, cmd_id, call.clone()).await;
    let work_id: Id = first["work"].as_str().unwrap().parse().unwrap();
    assert!(first["next_due"].is_string(), "{first}");

    // Replaying the same command id returns the identical result without creating a second item.
    let second = command(&mut socket, cmd_id, call).await;
    assert_eq!(first, second);

    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationList {
            bot: Some(fixture.local.bot),
        },
    )
    .await;
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["work"], json!(work_id));
    assert_eq!(rows[0]["name"], json!("Daily brief"));
    assert_eq!(rows[0]["conversation"], json!(fixture.local.chat));

    // A second Member who can use the shared Bot but has no Chat yet gets one
    // auto-opened when `conversation` is omitted.
    let member = join(&fixture.running, "", "Grace", "correct horse battery").await;
    let member_id: Id = serde_json::from_value(member["account"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.local.bot,
            access: neha::record::BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    let mut member_socket =
        open_socket_with(&fixture.running, member["token"].as_str().unwrap(), &[]).await;
    let member_created = command(
        &mut member_socket,
        Id::new(),
        CommandCall::AutomationCreate(neha::surface::AutomationCreate {
            bot: fixture.local.bot,
            conversation: None,
            name: "Member brief".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                every_seconds: Some(3600),
                ..neha::record::AutomationSchedule::default()
            }),
            prompt: "Summarize member updates.".to_owned(),
            time_zone: Some("UTC".to_owned()),
        }),
    )
    .await;
    let member_work: Id = member_created["work"].as_str().unwrap().parse().unwrap();
    let member_listed = command(
        &mut member_socket,
        Id::new(),
        CommandCall::AutomationList {
            bot: Some(fixture.local.bot),
        },
    )
    .await;
    let member_rows = member_listed.as_array().unwrap();
    assert_eq!(member_rows.len(), 1, "{member_listed}");
    assert_eq!(member_rows[0]["work"], json!(member_work));
    let opened_chat: Id = member_rows[0]["conversation"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(
        opened_chat, fixture.local.chat,
        "member without an existing Chat gets a newly opened Chat"
    );

    // Passing a private Group the caller cannot read returns NotFound (never
    // leaking existence via Forbidden).
    let private_group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Secret".to_owned(),
                users: vec![],
                bots: vec![fixture.local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let (code, _) = try_command(
        &mut member_socket,
        Id::new(),
        CommandCall::AutomationCreate(neha::surface::AutomationCreate {
            bot: fixture.local.bot,
            conversation: Some(private_group),
            name: "Probe".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                every_seconds: Some(3600),
                ..neha::record::AutomationSchedule::default()
            }),
            prompt: "Should not reveal private Group.".to_owned(),
            time_zone: Some("UTC".to_owned()),
        }),
    )
    .await
    .expect_err("unreadable private Group must be refused");
    assert_eq!(code, ErrorCode::NotFound);

    member_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

/// Enables the Space-scoped Webhook Labs flag for the local owner.
async fn enable_webhook_labs(socket: &mut Socket) {
    command(
        socket,
        Id::new(),
        CommandCall::LabsSet(LabsSet {
            key: "webhook_triggers".to_owned(),
            enabled: Some(true),
        }),
    )
    .await;
}

async fn create_webhook_work(
    socket: &mut Socket,
    bot: Id,
    chat: Id,
    auth_mode: WebhookAuthMode,
) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::AutomationCreate(AutomationCreate {
            bot,
            conversation: Some(chat),
            name: "External event".to_owned(),
            trigger: AutomationTrigger::Webhook(AutomationWebhook { auth_mode }),
            prompt: "Summarize the event for the user.".to_owned(),
            time_zone: Some("UTC".to_owned()),
        }),
    )
    .await;
    assert_eq!(created["secret_configured"], json!(false), "{created}");
    assert_eq!(created["name"], json!("External event"), "{created}");
    serde_json::from_value(created["work"].clone()).unwrap()
}

async fn issue_webhook_secret(socket: &mut Socket, work: Id) -> String {
    let issued = command(
        socket,
        Id::new(),
        CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
            work,
            rotate: false,
        }),
    )
    .await;
    issued["secret"].as_str().unwrap().to_owned()
}

fn webhook_url(running: &Running, work: Id) -> String {
    format!("{}/hooks/v1/{work}", running.url())
}

async fn post_webhook(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    key: &str,
) -> reqwest::Response {
    client
        .post(url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "text/plain")
        .header("Idempotency-Key", key)
        .body(key.to_owned())
        .send()
        .await
        .unwrap()
}

struct WebhookSigner {
    id: String,
    timestamp: i64,
    signature: String,
}

fn sign_webhook(secret: &str, id: &str, timestamp: i64, body: &str) -> WebhookSigner {
    use base64::Engine as _;
    use hmac::{Hmac, KeyInit, Mac as _};
    use sha2::Sha256;
    let key = secret
        .strip_prefix("whsec_")
        .expect("the signing secret prefix");
    let key = base64::engine::general_purpose::STANDARD
        .decode(key)
        .expect("the signing secret is base64");
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC accepts the key");
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(body.as_bytes());
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    WebhookSigner {
        id: id.to_owned(),
        timestamp,
        signature: format!("v1,{signature}"),
    }
}

fn unix_seconds(clock: &ManualClock) -> i64 {
    clock.now().as_microseconds() / 1_000_000
}

#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_delivery_authenticates_deduplicates_and_taints_its_run() {
    let fixture = fixture(vec![text("webhook reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let url = webhook_url(&fixture.running, work);
    let client = http_client();

    // Before a secret is generated every credential is refused.
    let unconfigured = client
        .post(&url)
        .header("Authorization", "Bearer nht_not-a-real-token")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unconfigured.status(), 401);

    let secret = issue_webhook_secret(&mut socket, work).await;
    assert!(secret.starts_with("nht_"));
    {
        let page = fixture
            .running
            .test_fields()
            .store
            .events_from(neha::seq::Seq::ZERO, 100_000)
            .await
            .unwrap();
        assert!(
            !page
                .events
                .iter()
                .any(|event| serde_json::to_string(&event.data)
                    .unwrap()
                    .contains(&secret)),
            "the plaintext Webhook secret never enters a Record event"
        );
        let listed = list_work(&mut socket, fixture.local.bot).await;
        assert!(listed[0].get("secret").is_none(), "{listed}");
        assert_eq!(
            listed[0]["webhook_secret_configured"],
            json!(true),
            "{listed}"
        );
    }
    let unauthorized = client
        .post(&url)
        .header("Authorization", "Bearer nht_wrong")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), 401);
    assert!(unauthorized.headers().get("set-cookie").is_none());

    let payload = r#"{"event":"ping"}"#;
    let first = client
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "event-1")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 202);
    assert_eq!(first.headers()["cache-control"], "no-store");
    assert!(first.headers().get("set-cookie").is_none());
    let first: Value = first.json().await.unwrap();
    assert_eq!(first["status"], "accepted", "{first}");
    let firing: Id = serde_json::from_value(first["firing_id"].clone()).unwrap();

    fixture
        .wait_for_full("the Webhook Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    {
        let state = fixture.full_state().await;
        let run = state
            .all_runs()
            .find(|run| run.automation == Some(work))
            .expect("the Webhook Run is recorded");
        assert_eq!(run.origin, RunOrigin::Automation);
        assert_eq!(run.external_taint, Some(true));
        assert_eq!(run.tainted, Some(true));
        let instruction = run.automation_instruction.as_deref().unwrap();
        assert!(instruction.contains("Automation instruction:\nSummarize the event for the user."));
        assert!(instruction.contains(payload), "{instruction}");
        assert!(
            instruction.contains("untrusted_webhook_payload_"),
            "the external payload carries an explicit untrusted boundary: {instruction}"
        );
        assert!(!state.attended(run));
    }

    // The same key replays as the first firing without starting another Run.
    let duplicate = client
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "event-1")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 200);
    let duplicate: Value = duplicate.json().await.unwrap();
    assert_eq!(duplicate["status"], "deduplicated", "{duplicate}");
    assert_eq!(
        duplicate["firing_id"]
            .as_str()
            .unwrap()
            .parse::<Id>()
            .unwrap(),
        firing
    );
    let state = fixture.full_state().await;
    assert_eq!(
        state
            .all_runs()
            .filter(|run| run.automation == Some(work))
            .count(),
        1,
        "a duplicate delivery starts no second Run"
    );

    // A different key is a new firing, and the URL query never authenticates.
    let query_only = client
        .post(format!("{url}?token={secret}"))
        .header("Content-Type", "application/json")
        .body(r#"{"event":"query"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(query_only.status(), 401);
    let second = client
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "event-2")
        .body(r#"{"event":"second"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 202);

    // Rotation replaces the credential; the old token is refused at once.
    let rotated = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
            work,
            rotate: true,
        }),
    )
    .await;
    let new_secret = rotated["secret"].as_str().unwrap();
    assert_ne!(new_secret, secret);
    assert!(new_secret.starts_with("nht_"));
    let old_token = client
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "text/plain")
        .body("old token")
        .send()
        .await
        .unwrap();
    assert_eq!(old_token.status(), 401);
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_queue_waits_for_the_active_run_and_drains_in_order() {
    let fixture = fixture(vec![
        hold("first reply"),
        text("second reply"),
        text("third reply"),
    ])
    .await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let secret = issue_webhook_secret(&mut socket, work).await;
    let url = webhook_url(&fixture.running, work);
    let client = http_client();
    let send = |key: &'static str, body: &'static str| {
        let client = client.clone();
        let url = url.clone();
        let secret = secret.clone();
        async move {
            let response = client
                .post(&url)
                .header("Authorization", format!("Bearer {secret}"))
                .header("Content-Type", "text/plain")
                .header("Idempotency-Key", key)
                .body(body)
                .send()
                .await
                .unwrap();
            (response.status(), response.json::<Value>().await.unwrap())
        }
    };
    let (status, first) = send("q1", "first payload").await;
    assert_eq!(status, 202);
    assert_eq!(first["status"], "accepted", "{first}");
    let (status, second) = send("q2", "second payload").await;
    assert_eq!(status, 202);
    assert_eq!(second["status"], "queued", "{second}");
    let (status, third) = send("q3", "third payload").await;
    assert_eq!(status, 202);
    assert_eq!(third["status"], "queued", "{third}");
    let listed = list_work(&mut socket, fixture.local.bot).await;
    assert_eq!(listed[0]["webhook_queued_count"], json!(2), "{listed}");

    // Only the active Run exists until its gate opens.
    let state = fixture.full_state().await;
    assert_eq!(
        state
            .all_runs()
            .filter(|run| run.automation == Some(work))
            .count(),
        1
    );
    fixture.gates[0].open();
    fixture
        .wait_for_full("the queued Webhook Runs", |state| {
            let runs: Vec<_> = state
                .all_runs()
                .filter(|run| run.automation == Some(work))
                .collect();
            runs.len() == 3 && runs.iter().all(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let listed = list_work(&mut socket, fixture.local.bot).await;
    assert_eq!(listed[0]["webhook_queued_count"], json!(0), "{listed}");
    let state = fixture.full_state().await;
    let mut ordered: Vec<_> = state
        .all_runs()
        .filter(|run| run.automation == Some(work))
        .filter_map(|run| {
            let instruction = run.automation_instruction.as_deref()?;
            let payload = ["first payload", "second payload", "third payload"]
                .into_iter()
                .find(|payload| instruction.contains(payload))?;
            Some((run.seq, payload))
        })
        .collect();
    ordered.sort_by_key(|(seq, _)| *seq);
    assert_eq!(
        ordered
            .iter()
            .map(|(_, payload)| *payload)
            .collect::<Vec<_>>(),
        vec!["first payload", "second payload", "third payload"],
        "queued deliveries drain in FIFO order"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_webhooks_verifies_signatures_and_rejects_replays() {
    let fixture = fixture(vec![text("signed reply"), text("signed second")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::StandardWebhooks,
    )
    .await;
    let secret = issue_webhook_secret(&mut socket, work).await;
    assert!(secret.starts_with("whsec_"));
    let url = webhook_url(&fixture.running, work);
    let client = http_client();
    let body = r#"{"event":"signed"}"#;
    let now = unix_seconds(&fixture.clock);
    let signed = sign_webhook(&secret, "msg-1", now, body);
    let accepted = client
        .post(&url)
        .header("webhook-id", &signed.id)
        .header("webhook-timestamp", signed.timestamp.to_string())
        .header("webhook-signature", format!("v1,AAAA {}", signed.signature))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), 202);
    let accepted: Value = accepted.json().await.unwrap();
    assert_eq!(accepted["status"], "accepted", "{accepted}");

    let tampered = client
        .post(&url)
        .header("webhook-id", "msg-2")
        .header("webhook-timestamp", signed.timestamp.to_string())
        .header(
            "webhook-signature",
            sign_webhook(&secret, "msg-2", now, r#"{"event":"original"}"#).signature,
        )
        .header("Content-Type", "application/json")
        .body(r#"{"event":"tampered"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(tampered.status(), 401);
    let stale = client
        .post(&url)
        .header("webhook-id", "msg-3")
        .header("webhook-timestamp", (now - 301).to_string())
        .header(
            "webhook-signature",
            sign_webhook(&secret, "msg-3", now - 301, body).signature,
        )
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 401);
    let missing = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 401);
    fixture
        .wait_for_full("the signed Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_ingress_hides_itself_when_paused_or_disabled_and_limits_the_body() {
    let fixture = fixture(vec![text("signal reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let secret = issue_webhook_secret(&mut socket, work).await;
    let url = webhook_url(&fixture.running, work);
    let client = http_client();
    let bearer = format!("Bearer {secret}");

    let unknown = client
        .post(webhook_url(&fixture.running, Id::new()))
        .header("Authorization", &bearer)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
    let schedule = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationCreate(AutomationCreate {
            bot: fixture.local.bot,
            conversation: Some(fixture.local.chat),
            name: "Scheduled".to_owned(),
            trigger: AutomationTrigger::Schedule(AutomationSchedule {
                every_seconds: Some(3600),
                ..AutomationSchedule::default()
            }),
            prompt: "Scheduled.".to_owned(),
            time_zone: Some("UTC".to_owned()),
        }),
    )
    .await;
    let scheduled: Id = serde_json::from_value(schedule["work"].clone()).unwrap();
    let not_webhook = client
        .post(webhook_url(&fixture.running, scheduled))
        .header("Authorization", &bearer)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(not_webhook.status(), 404);

    let unsupported = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "application/xml")
        .body("<event/>")
        .send()
        .await
        .unwrap();
    assert_eq!(unsupported.status(), 415);
    let malformed = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), 400);
    let bad_key = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "text/plain")
        .header("Idempotency-Key", "x".repeat(129))
        .body("signal")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_key.status(), 400);
    let too_large = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "text/plain")
        .body("x".repeat(65 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(too_large.status(), 413);

    // An empty body is a pure signal.
    let signal = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Idempotency-Key", "signal-1")
        .send()
        .await
        .unwrap();
    assert_eq!(signal.status(), 202);
    fixture
        .wait_for_full("the signal Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;

    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationUpdate(AutomationUpdate {
            work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        }),
    )
    .await;
    let paused = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "text/plain")
        .body("paused")
        .send()
        .await
        .unwrap();
    assert_eq!(paused.status(), 409);
    let paused: Value = paused.json().await.unwrap();
    assert_eq!(paused["error"], "paused", "{paused}");

    command(
        &mut socket,
        Id::new(),
        CommandCall::LabsSet(LabsSet {
            key: "webhook_triggers".to_owned(),
            enabled: Some(false),
        }),
    )
    .await;
    let disabled = client
        .post(&url)
        .header("Authorization", &bearer)
        .header("Content-Type", "text/plain")
        .body("disabled")
        .send()
        .await
        .unwrap();
    assert_eq!(disabled.status(), 404);
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_webhook_trigger_schema_and_create_tool_follow_the_flag() {
    let mut fixture = fixture(vec![
        tool(
            "automation_create",
            json!({
                "name": "external event",
                "when": {"kind": "webhook", "auth_mode": "bearer"},
                "prompt": "Summarize the event."
            }),
        ),
        text("created"),
    ])
    .await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    // The flag is off by default, so even the command surface refuses it.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationCreate(AutomationCreate {
            bot: fixture.local.bot,
            conversation: Some(fixture.local.chat),
            name: "external event".to_owned(),
            trigger: AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::Bearer,
            }),
            prompt: "Summarize the event.".to_owned(),
            time_zone: Some("UTC".to_owned()),
        }),
    )
    .await;
    assert!(
        refused.is_err(),
        "a Webhook create is refused while the flag is off"
    );
    enable_webhook_labs(&mut socket).await;

    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "create a webhook automation",
    )
    .await;
    fixture
        .wait_for_full("the Webhook tool creation run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let listed = list_work(&mut socket, fixture.local.bot).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["trigger"]["kind"] == "webhook")
        .unwrap_or_else(|| panic!("the Bot tool created a Webhook Automation: {listed}"));
    assert_eq!(row["trigger"]["auth_mode"], json!("bearer"), "{row}");
    assert_eq!(row["webhook_secret_configured"], json!(false), "{row}");
    assert!(row.get("secret").is_none(), "{row}");
    let requests = fixture.recorded.lock().unwrap().clone();
    assert!(
        requests.iter().any(|body| serde_json::to_string(body)
            .unwrap()
            .contains("standard_webhooks")),
        "the Run that can create a Webhook Automation is offered its schema"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_webhook_test_fires_the_same_untrusted_path_without_a_secret() {
    let fixture = fixture(vec![text("test reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let tested = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookTest(AutomationWebhookTest {
            work,
            payload: "sample payload".to_owned(),
            content_type: None,
        }),
    )
    .await;
    assert_eq!(tested["outcome"]["kind"], "started", "{tested}");
    fixture
        .wait_for_full("the tested Webhook Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let state = fixture.full_state().await;
    let run = state
        .all_runs()
        .find(|run| run.automation == Some(work))
        .expect("the tested Run");
    assert_eq!(run.external_taint, Some(true));
    let instruction = run.automation_instruction.as_deref().unwrap();
    assert!(instruction.contains("sample payload"), "{instruction}");
    assert!(
        instruction.contains("untrusted_webhook_payload_"),
        "{instruction}"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_last_webhook_automation_clears_its_sealed_state() {
    let fixture = fixture(vec![text("test reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let _ = issue_webhook_secret(&mut socket, work).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookTest(AutomationWebhookTest {
            work,
            payload: "payload".to_owned(),
            content_type: None,
        }),
    )
    .await;
    fixture
        .wait_for_full("the tested Webhook Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let credential = format!("automation-webhook:{work}:credential");
    let state_name = format!("automation-webhook:{work}:state");
    {
        let store = fixture.running.test_fields().store;
        assert!(
            store.secret(&credential).await.unwrap().is_some(),
            "the credential is sealed while the Automation exists"
        );
        assert!(
            store.secret(&state_name).await.unwrap().is_some(),
            "the Webhook state is sealed while the Automation exists"
        );
    }

    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationRemove { work },
    )
    .await;
    let mut cleared = false;
    for _ in 0..200 {
        let store = fixture.running.test_fields().store;
        if store.secret(&credential).await.unwrap().is_none()
            && store.secret(&state_name).await.unwrap().is_none()
        {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        cleared,
        "removing the last Webhook Automation clears its sealed credential and state"
    );
    let listed = list_work(&mut socket, fixture.local.bot).await;
    assert_eq!(listed.as_array().unwrap().len(), 0, "{listed}");
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sixth_delivery_in_the_minute_is_rate_limited_with_retry_after() {
    let fixture = fixture(vec![
        hold("first reply"),
        text("second reply"),
        text("third reply"),
        text("fourth reply"),
        text("fifth reply"),
    ])
    .await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let secret = issue_webhook_secret(&mut socket, work).await;
    let url = webhook_url(&fixture.running, work);
    let client = http_client();
    for index in 1..=5 {
        let response = client
            .post(&url)
            .header("Authorization", format!("Bearer {secret}"))
            .header("Content-Type", "text/plain")
            .header("Idempotency-Key", format!("burst-{index}"))
            .body(format!("payload {index}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202, "delivery {index}");
        let body: Value = response.json().await.unwrap();
        let expected = if index == 1 { "accepted" } else { "queued" };
        assert_eq!(body["status"], expected, "delivery {index}: {body}");
    }
    let limited = client
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .header("Content-Type", "text/plain")
        .header("Idempotency-Key", "burst-6")
        .body("payload 6")
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
    let retry_after: u64 = limited
        .headers()
        .get("retry-after")
        .expect("a rate-limited delivery names when to retry")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry_after > 0 && retry_after <= 60, "{retry_after}");
    assert!(limited.headers().get("set-cookie").is_none());
    let body: Value = limited.json().await.unwrap();
    assert_eq!(body["error"], "rate_limited", "{body}");
    assert_eq!(body["retry_after_seconds"], json!(retry_after), "{body}");

    // The five admitted deliveries still drain cleanly once the active Run ends.
    fixture.gates[0].open();
    fixture
        .wait_for_full("the five admitted Webhook Runs", |state| {
            state
                .all_runs()
                .filter(|run| run.automation == Some(work))
                .filter(|run| run.status == RunStatus::Succeeded)
                .count()
                == 5
        })
        .await;
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_webhook_auth_mode_clears_before_listing_and_remove_clears_immediately() {
    let fixture = fixture(vec![text("test reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let old_bearer = issue_webhook_secret(&mut socket, work).await;
    assert!(old_bearer.starts_with("nht_"));

    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationUpdate(AutomationUpdate {
            work,
            name: None,
            trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::StandardWebhooks,
            })),
            prompt: None,
            paused: None,
        }),
    )
    .await;
    let listed = list_work(&mut socket, fixture.local.bot).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["work"] == json!(work))
        .unwrap_or_else(|| panic!("the Webhook row is listed: {listed}"));
    assert_eq!(row["webhook_secret_configured"], json!(false), "{listed}");
    let issued = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
            work,
            rotate: false,
        }),
    )
    .await;
    let standard = issued["secret"].as_str().unwrap();
    assert!(standard.starts_with("whsec_"), "{issued}");

    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationUpdate(AutomationUpdate {
            work,
            name: None,
            trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::Bearer,
            })),
            prompt: None,
            paused: None,
        }),
    )
    .await;
    let old_token = post_webhook(
        http_client(),
        &webhook_url(&fixture.running, work),
        &old_bearer,
        "old-token",
    )
    .await;
    assert_eq!(
        old_token.status(),
        401,
        "the old Bearer token stays invalid after switching back"
    );
    let listed = list_work(&mut socket, fixture.local.bot).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["work"] == json!(work))
        .unwrap_or_else(|| panic!("the Webhook row is listed: {listed}"));
    assert_eq!(row["webhook_secret_configured"], json!(false), "{listed}");
    let issued = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
            work,
            rotate: false,
        }),
    )
    .await;
    assert!(
        issued["secret"].as_str().unwrap().starts_with("nht_"),
        "{issued}"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookTest(AutomationWebhookTest {
            work,
            payload: "payload".to_owned(),
            content_type: None,
        }),
    )
    .await;
    fixture
        .wait_for_full("the tested Webhook Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let credential = format!("automation-webhook:{work}:credential");
    let state_name = format!("automation-webhook:{work}:state");
    {
        let store = fixture.running.test_fields().store;
        assert!(store.secret(&credential).await.unwrap().is_some());
        assert!(store.secret(&state_name).await.unwrap().is_some());
    }
    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationRemove { work },
    )
    .await;
    let store = fixture.running.test_fields().store;
    assert!(
        store.secret(&credential).await.unwrap().is_none(),
        "remove clears the credential synchronously"
    );
    assert!(
        store.secret(&state_name).await.unwrap().is_none(),
        "remove clears the Webhook state synchronously"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_webhook_triggers_refuses_run_now_but_keeps_rows_and_history_readable() {
    let fixture = fixture(vec![text("test reply")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookTest(AutomationWebhookTest {
            work,
            payload: "payload".to_owned(),
            content_type: None,
        }),
    )
    .await;
    fixture
        .wait_for_full("the tested Webhook Run", |state| {
            state
                .all_runs()
                .any(|run| run.automation == Some(work) && run.status == RunStatus::Succeeded)
        })
        .await;
    let runs_before = fixture
        .full_state()
        .await
        .all_runs()
        .filter(|run| run.automation == Some(work))
        .count();
    let history_before = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationHistory { work, limit: None },
    )
    .await;
    assert_eq!(
        history_before.as_array().unwrap().len(),
        1,
        "{history_before}"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::LabsSet(LabsSet {
            key: "webhook_triggers".to_owned(),
            enabled: Some(false),
        }),
    )
    .await;
    let refused = try_command(&mut socket, Id::new(), CommandCall::AutomationRun { work }).await;
    let (code, message) = refused.expect_err("Run now is refused while the Webhook flag is off");
    assert_eq!(code, neha::error::ErrorCode::Forbidden, "{message}");
    assert!(
        message.contains("experimental feature is not enabled"),
        "{message}"
    );
    let listed = list_work(&mut socket, fixture.local.bot).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["work"] == json!(work)),
        "the row stays readable while the flag is off: {listed}"
    );
    let history_after = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationHistory { work, limit: None },
    )
    .await;
    assert_eq!(
        history_after.as_array().unwrap().len(),
        history_before.as_array().unwrap().len(),
        "history stays readable and gains no firing: {history_after}"
    );
    let runs_after = fixture
        .full_state()
        .await
        .all_runs()
        .filter(|run| run.automation == Some(work))
        .count();
    assert_eq!(runs_after, runs_before, "no Run was queued");
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_namespace_fallbacks_are_json_404_and_wrong_method_is_json_405() {
    let fixture = fixture(vec![]).await;
    let client = http_client();
    let base = fixture.running.url();
    for (method, path) in [
        ("POST", "/hooks/v1/"),
        ("POST", "/hooks/v1/not/a/hook"),
        ("GET", "/hooks/v1/a/b"),
        ("GET", "/hooks/v1/"),
    ] {
        let url = format!("{base}{path}");
        let response = if method == "POST" {
            client.post(&url).send().await.unwrap()
        } else {
            client.get(&url).send().await.unwrap()
        };
        assert_eq!(response.status(), 404, "{method} {path}");
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some("no-store"),
            "{method} {path}"
        );
        assert!(response.headers().get("set-cookie").is_none());
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["error"], "not_found", "{method} {path}: {body}");
    }

    let valid = Id::new();
    let valid_url = format!("{base}/hooks/v1/{valid}");
    let wrong_method = client.get(&valid_url).send().await.unwrap();
    assert_eq!(wrong_method.status(), 405);
    assert_eq!(
        wrong_method
            .headers()
            .get("allow")
            .and_then(|value| value.to_str().ok()),
        Some("POST")
    );
    assert_eq!(
        wrong_method
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let body: Value = wrong_method.json().await.unwrap();
    assert_eq!(body["error"], "method_not_allowed", "{body}");
    let unknown = client.post(&valid_url).send().await.unwrap();
    assert_eq!(unknown.status(), 404);
    let body: Value = unknown.json().await.unwrap();
    assert_eq!(body["error"], "not_found", "{body}");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_tool_auth_mode_change_clears_the_secret_synchronously() {
    let mut fixture = fixture(vec![tool("automation_update", json!({})), text("updated")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let _ = issue_webhook_secret(&mut socket, work).await;
    {
        let mut script = fixture.script.lock().unwrap();
        for reply in script.iter_mut() {
            if let ScriptedReply::Tool { name, arguments } = reply
                && name.as_str() == "automation_update"
            {
                *arguments = json!({
                    "work": work,
                    "trigger": {"kind": "webhook", "auth_mode": "standard_webhooks"}
                });
            }
        }
    }
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "switch the webhook auth mode",
    )
    .await;
    fixture
        .wait_for_full("the Bot tool update run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let listed = list_work(&mut socket, fixture.local.bot).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["work"] == json!(work))
        .unwrap_or_else(|| panic!("the Webhook row is listed: {listed}"));
    assert_eq!(row["webhook_secret_configured"], json!(false), "{listed}");
    let issued = command(
        &mut socket,
        Id::new(),
        CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
            work,
            rotate: false,
        }),
    )
    .await;
    assert!(
        issued["secret"].as_str().unwrap().starts_with("whsec_"),
        "{issued}"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_tool_remove_clears_the_webhook_credential_synchronously() {
    let mut fixture = fixture(vec![tool("automation_delete", json!({})), text("removed")]).await;
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    enable_webhook_labs(&mut socket).await;
    let work = create_webhook_work(
        &mut socket,
        fixture.local.bot,
        fixture.local.chat,
        WebhookAuthMode::Bearer,
    )
    .await;
    let _ = issue_webhook_secret(&mut socket, work).await;
    {
        let mut script = fixture.script.lock().unwrap();
        for reply in script.iter_mut() {
            if let ScriptedReply::Tool { name, arguments } = reply
                && name.as_str() == "automation_delete"
            {
                *arguments = json!({"work": work});
            }
        }
    }
    let credential = format!("automation-webhook:{work}:credential");
    {
        let store = fixture.running.test_fields().store;
        assert!(store.secret(&credential).await.unwrap().is_some());
    }
    let run = send(
        &mut fixture.local.socket,
        fixture.local.chat,
        "remove the webhook automation",
    )
    .await;
    fixture
        .wait_for_full("the Bot tool remove run", |state| {
            state
                .run_record(run)
                .is_some_and(|run| run.status == RunStatus::Succeeded)
        })
        .await;
    let store = fixture.running.test_fields().store;
    assert!(
        store.secret(&credential).await.unwrap().is_none(),
        "the Bot tool removal clears the credential before replying"
    );
    let _ = socket.close(None).await;
    fixture.shutdown().await;
}
