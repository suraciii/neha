//! Opt-in Space management tools through the real service and a scripted Provider.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{ApprovalMode, Event, EventKind, GroupPrincipal, GroupRole};
use neha::seq::Seq;
use neha::surface::CommandCall;
use neha_loop::tools::{
    SPACE_ADD_COMPUTER, SPACE_ADD_SSH_COMPUTER, SPACE_CREATE_BOARD, SPACE_CREATE_BOT,
    SPACE_CREATE_GROUP, SPACE_DELETE_BOARD, SPACE_DELETE_BOT, SPACE_GRANT_COMPUTER,
    SPACE_INSTALL_MCP_URL, SPACE_LIST_BOARDS, SPACE_LIST_BOTS, SPACE_LIST_CAPABILITIES,
    SPACE_LIST_COMPUTERS, SPACE_LIST_GROUPS, SPACE_MANAGEMENT_NAMES, SPACE_MOVE_BOT,
    SPACE_READ_BOARD, SPACE_ROUTE_TO_BOARD, SPACE_UNGRANT_COMPUTER, SPACE_UPDATE_BOARD,
    SPACE_UPDATE_BOT, SPACE_UPDATE_GROUP,
};
use neha_space::test_support::ssh::MockSshServer;
use serde_json::{Value, json};

use super::*;

use neha::surface::{GroupCreate, MessageSend};

/// Whether one scripted reply calls a Space-management tool.
fn reply_calls_space_tool(reply: &ScriptedReply) -> bool {
    let is_space = |name: &str| neha_loop::tools::is_space_management(name);
    match reply {
        ScriptedReply::Tool { name, .. }
        | ScriptedReply::ToolWithUsage { name, .. }
        | ScriptedReply::ToolWithId { name, .. }
        | ScriptedReply::HoldTool { name, .. }
        | ScriptedReply::RawTool { name, .. }
        | ScriptedReply::TruncatedTool { name, .. }
        | ScriptedReply::TruncatedToolWithUsage { name, .. } => is_space(name),
        ScriptedReply::Tools(calls) | ScriptedReply::HoldTools(calls) => {
            calls.iter().any(|(name, _)| is_space(name))
        }
        _ => false,
    }
}

/// Inserts the loader step that loads every Space-management tool before each
/// scripted Space call.
///
/// A Primary Bot opens without the `space_*` tools and loads them through
/// `load_tools`; one call carries at most sixteen names. A Bot that may not
/// load tools merely has the call refused, so every script can share this
/// step without knowing the Bot's authority. A fresh Run after another Run
/// needs its own load, which is why the step sits before each Space call.
fn with_loader_step(script: Vec<ScriptedReply>) -> Vec<ScriptedReply> {
    let calls: Vec<(&str, Value)> = SPACE_MANAGEMENT_NAMES
        .chunks(16)
        .map(|chunk| ("load_tools", json!({"tools": chunk})))
        .collect();
    let mut loaded = Vec::with_capacity(script.len() + 1);
    for reply in script {
        if reply_calls_space_tool(&reply) {
            loaded.push(tools(&calls));
        }
        loaded.push(reply);
    }
    loaded
}

/// Points a User's Primary slot at `bot` through a historical record event,
/// as records written before the slot was fixed did.
async fn set_primary_historically(running: &Running, bot: Id) {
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

struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    bot: Id,
    chat: Id,
    provider_task: tokio::task::JoinHandle<()>,
    gates: Vec<Gate>,
    recorded: Arc<Mutex<Vec<Value>>>,
    script: Arc<Mutex<Vec<ScriptedReply>>>,
}

impl Fixture {
    async fn new(script: Vec<ScriptedReply>) -> Self {
        Self::with(script, None, false).await
    }

    /// A Space with an Auto review Model configured, for review guard tests.
    async fn with_review(script: Vec<ScriptedReply>) -> Self {
        Self::with(
            script,
            Some("[approvals]\nreview_model = \"review-model\"\n"),
            true,
        )
        .await
    }

    async fn with(script: Vec<ScriptedReply>, config: Option<&str>, review: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        if let Some(config) = config {
            std::fs::write(directory.path().join("config.toml"), config).unwrap();
        }
        let running = crate::start(test_home(directory.path()), 0).await.unwrap();
        let invite = String::new();
        let (mut socket, _token) = admin(&running, &invite).await;
        let (base, provider_task, gates, recorded, script) =
            gated_provider_with_script(with_loader_step(script)).await;
        if review {
            command(&mut socket, Id::new(), provider_add_review(base)).await;
        } else {
            command(&mut socket, Id::new(), provider_add(base)).await;
        }
        let known = command(&mut socket, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(known.len(), 1, "the default Model offers one initial Bot");
        let bot = serde_json::from_value(known[0]["id"].clone()).unwrap();
        let chat = serde_json::from_value(known[0]["viewer_chat"].clone()).unwrap();
        Self {
            _directory: directory,
            running,
            socket,
            bot,
            chat,
            provider_task,
            gates,
            recorded,
            script,
        }
    }

    async fn events(&self) -> Vec<Event> {
        self.running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
    }

    async fn bot_count(&mut self) -> usize {
        command(&mut self.socket, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .len()
    }

    async fn reply_summary(&mut self, run: Id) -> Value {
        let history = read_messages(
            &mut self.socket,
            Id::new(),
            CommandCall::ChatRead {
                chat: self.chat,
                from: None,
                before_seq: None,
                limit: None,
                message: None,
            },
        )
        .await;
        let reply = history.as_array().unwrap().last().unwrap();
        assert_eq!(reply["run_summary"]["run"], json!(run));
        reply["run_summary"].clone()
    }

    /// Creates another Bot the owner owns, so a test can move the Primary slot
    /// away from this Fixture's Bot or onto a fresh Bot.
    async fn add_owned_bot(&mut self) -> Id {
        let (bot, _chat, _computer) = hosted_bot(&mut self.socket).await;
        bot
    }

    /// Points the owner's Primary Bot at `bot`, which carries Space management.
    async fn set_primary(&mut self, bot: Id) {
        set_primary_historically(&self.running, bot).await;
    }

    async fn reprovide(&mut self, script: Vec<ScriptedReply>) {
        self.provider_task.abort();
        let (base, provider_task, gates, recorded, script) =
            gated_provider_with_script(with_loader_step(script)).await;
        let added = command(&mut self.socket, Id::new(), provider_add(base)).await;
        let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
        command(
            &mut self.socket,
            Id::new(),
            CommandCall::ModelDefault { model },
        )
        .await;
        command(
            &mut self.socket,
            Id::new(),
            CommandCall::BotUpdate(neha::surface::BotUpdate {
                description: None,
                clear_description: false,
                picture: None,
                bot: self.bot,
                name: None,
                full_access: None,
                full_access_consent: None,
                grants: None,
                grant_add: None,
                read_grants: None,
                read_grant_add: None,
                read_grant_remove: None,
                grant_remove: None,
                model: Some(model),
                thinking: None,
                reset_model: false,
                reset_thinking: false,
                response_mode: None,

                instructions: None,
                clear_instructions: false,
                computer: None,
            }),
        )
        .await;
        self.provider_task = provider_task;
        self.gates = gates;
        self.recorded = recorded;
        self.script = script;
    }

    async fn restart(mut self) -> Self {
        let home = self.running.test_fields().home.clone();
        self.socket.close(None).await.unwrap();
        self.running.shutdown().await;
        let running = crate::start(home, 0).await.unwrap();
        let token = login_client(&running, "Ada", "cli", "management-restart").await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let socket = open_socket(&running, &token).await;
        Self {
            _directory: self._directory,
            running,
            socket,
            bot: self.bot,
            chat: self.chat,
            provider_task: self.provider_task,
            gates: self.gates,
            recorded: self.recorded,
            script: self.script,
        }
    }

    /// Stops the Space while a pause holds, releases it after the stop, and
    /// starts a fresh process on the same home.
    async fn restart_after_pause(
        mut self,
        pause: neha_record::pause::PauseGuard<neha::id::Id>,
    ) -> Self {
        let home = self.running.test_fields().home.clone();
        let _ = self.socket.close(None).await;
        self.running.shutdown().await;
        pause.release();
        let running = crate::start(home, 0).await.unwrap();
        let token = login_client(&running, "Ada", "cli", "management-restart").await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let socket = open_socket(&running, &token).await;
        Self {
            _directory: self._directory,
            running,
            socket,
            bot: self.bot,
            chat: self.chat,
            provider_task: self.provider_task,
            gates: self.gates,
            recorded: self.recorded,
            script: self.script,
        }
    }

    async fn shutdown(mut self) {
        let _ = self.socket.close(None).await;
        self.provider_task.abort();
        self.running.shutdown().await;
    }
}

fn action_output(events: &[Event], run: Id, tool: &str) -> String {
    events
        .iter()
        .find(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(tool)
        })
        .unwrap_or_else(|| panic!("run {run} finished no {tool} action"))
        .data["output"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A Provider with the Run's Model and the Auto review Model.
fn provider_add_review(base_url: String) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        declarations: vec![
            model_spec("test-model", false, true, Vec::new()),
            model_spec("review-model", false, true, Vec::new()),
        ],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// Counts the requests Auto review sent to the review Model.
fn review_requests(recorded: &Mutex<Vec<Value>>) -> usize {
    recorded
        .lock()
        .unwrap()
        .iter()
        .filter(|request| {
            request["messages"].as_array().is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["role"] == json!("system")
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.contains("security reviewer"))
                })
            })
        })
        .count()
}

/// Polls one Task until it leaves a state, without assuming how soon.
async fn wait_task_leaves(socket: &mut Socket, task: Id, state: &str) {
    for _ in 0..500 {
        let shown = command(socket, Id::new(), CommandCall::TaskShow { task }).await;
        if shown["state"] != json!(state) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("task {task} never left {state}");
}

fn requested_tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_gets_the_management_offer_and_reads_metadata_without_approval() {
    let mut fixture = Fixture::new(vec![
        tool(
            "remember",
            json!({"kind":"note","scope":"user","text":"private-memory-secret"}),
        ),
        tool(SPACE_LIST_BOTS, json!({})),
        tool(SPACE_LIST_COMPUTERS, json!({})),
        tool(SPACE_LIST_GROUPS, json!({})),
        tool(SPACE_LIST_CAPABILITIES, json!({})),
        text("done"),
    ])
    .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "private-chat-secret",
            None,
        )
        .await,
    );
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );

    {
        let requests = fixture.recorded.lock().unwrap();
        assert!(requests.len() >= 6);
        let opening = &requests[0];
        let names = requested_tool_names(opening);
        assert!(
            names
                .iter()
                .any(|offered| offered == neha_loop::tools::LOAD_TOOLS),
            "the Primary Bot opens with the loader: {names:?}"
        );
        assert!(
            !names.iter().any(|offered| offered.starts_with("space_")),
            "the opening offers no static Space tool: {names:?}"
        );
        assert!(
            opening["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("Space management:")
        );
        assert!(
            opening["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("- neha ("),
            "the opening names the neha group once"
        );
        let loaded_at = requests
            .iter()
            .position(|request| {
                requested_tool_names(request)
                    .iter()
                    .any(|offered| offered == SPACE_LIST_BOTS)
            })
            .expect("the loader step adds the Space tools to a later request");
        assert!(loaded_at > 0, "the opening offers no Space tool");
        for (index, request) in requests.iter().enumerate().skip(loaded_at) {
            let names = requested_tool_names(request);
            for name in SPACE_MANAGEMENT_NAMES {
                assert!(
                    names.iter().any(|offered| offered == name),
                    "{name} was not loaded in request {index}: {names:?}"
                );
            }
            assert!(
                request["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("Space management:")
            );
        }
    }

    let events = fixture.events().await;
    assert!(!events.iter().any(|event| {
        event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
    }));
    let bots = action_output(&events, run, SPACE_LIST_BOTS);
    assert!(!bots.contains("private-chat-secret"));
    assert!(!bots.contains("private-memory-secret"));
    let listed: Value = serde_json::from_str(&bots).unwrap();
    let bot = &listed["bots"][0];
    assert_eq!(bot["id"], json!(fixture.bot));
    assert_eq!(bot["is_primary"], json!(true));
    assert!(
        bot.get("manage_bots").is_none(),
        "the retired manage_bots stays out of the model's Bot list: {bot}"
    );
    assert!(bot.get("instructions").is_some());
    assert!(bot.get("owner_rules").is_none());
    for private in ["chat", "messages", "memories", "note", "user"] {
        assert!(
            bot.get(private).is_none(),
            "list_bots leaked {private}: {bot}"
        );
    }
    assert!(action_output(&events, run, SPACE_LIST_COMPUTERS).contains("computers"));
    assert!(action_output(&events, run, SPACE_LIST_GROUPS).contains("groups"));
    let capabilities: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_LIST_CAPABILITIES)).unwrap();
    assert!(capabilities.get("models").is_some());
    assert!(
        capabilities["available_plugins"]
            .as_array()
            .is_some_and(|plugins| plugins.iter().any(|plugin| plugin["name"] == "coding")),
        "space_list_capabilities surfaces uninstalled official plugins: {capabilities}"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_historical_primary_pointer_moves_the_management_offer_and_authority() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_LIST_BOTS, json!({})),
        text("old read"),
        tool(SPACE_LIST_BOTS, json!({})),
        text("new read"),
        tool(SPACE_CREATE_BOT, json!({"name": "Not offered"})),
        text("done"),
    ])
    .await;
    let old = fixture.bot;
    let (next, next_chat, _computer) = hosted_bot(&mut fixture.socket).await;

    // The old Primary Bot is offered the management tools and may read.
    let start = fixture.recorded.lock().unwrap().len();
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "list", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let offer = fixture.recorded.lock().unwrap()[start].clone();
    let offered = requested_tool_names(&offer);
    assert!(
        offered
            .iter()
            .any(|name| name == neha_loop::tools::LOAD_TOOLS),
        "the Primary Bot opens with the loader: {offered:?}"
    );
    assert!(
        !offered.iter().any(|name| name.starts_with("space_")),
        "the opening offers no static Space tool: {offered:?}"
    );
    assert!(
        fixture.recorded.lock().unwrap()[start + 1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == json!(SPACE_LIST_BOTS)),
        "the loader step adds space_list_bots to the next request"
    );
    assert!(
        offer["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Space management:")
    );

    // A historical record that pointed the Primary slot at another Bot
    // replays with the offer and authority moved at once.
    fixture.set_primary(next).await;
    let start = fixture.recorded.lock().unwrap().len();
    let run = run_of(&submit(&mut fixture.socket, next_chat, "list", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let offer = fixture.recorded.lock().unwrap()[start].clone();
    let offered = requested_tool_names(&offer);
    assert!(
        offered
            .iter()
            .any(|name| name == neha_loop::tools::LOAD_TOOLS),
        "the new Primary Bot opens with the loader: {offered:?}"
    );
    assert!(
        !offered.iter().any(|name| name.starts_with("space_")),
        "the opening offers no static Space tool: {offered:?}"
    );
    assert!(
        offer["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Space management:")
    );
    let listed: Value = serde_json::from_str(&action_output(
        &fixture.events().await,
        run,
        SPACE_LIST_BOTS,
    ))
    .unwrap();
    let rows = listed["bots"].as_array().unwrap();
    let old_row = rows.iter().find(|row| row["id"] == json!(old)).unwrap();
    let new_row = rows.iter().find(|row| row["id"] == json!(next)).unwrap();
    assert_eq!(old_row["is_primary"], json!(false));
    assert_eq!(new_row["is_primary"], json!(true));
    assert!(
        old_row.get("manage_bots").is_none() && new_row.get("manage_bots").is_none(),
        "the retired manage_bots stays out of the model's Bot list: {listed}"
    );

    // The old Primary Bot lost the tools, and a forged call is refused.
    let start = fixture.recorded.lock().unwrap().len();
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make one", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let offer = fixture.recorded.lock().unwrap()[start].clone();
    let offered = requested_tool_names(&offer);
    assert!(
        !offered.iter().any(|name| name.starts_with("space_")),
        "the former Primary Bot is offered no Space tool: {offered:?}"
    );
    assert!(
        offered
            .iter()
            .any(|name| name == neha_loop::tools::LOAD_TOOLS),
        "a non-manager still gets the loader for the automation group: {offered:?}"
    );
    assert!(
        !offer["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Space management:")
    );
    assert!(
        !offer["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("- neha (")
    );
    let events = fixture.events().await;
    assert!(action_output(&events, run, SPACE_CREATE_BOT).contains("not offered"));
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ApprovalRequested)
    );
    assert_eq!(fixture.bot_count().await, 2);

    // A shared member never gets the owner's management tools, even in the
    // owner's shared Bot chat.
    fixture
        .reprovide(vec![
            tool(SPACE_CREATE_BOT, json!({"name":"Not offered"})),
            text("done"),
        ])
        .await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: fixture.bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut member = open_socket(&fixture.running, &token).await;
    let opened = command(
        &mut member,
        Id::new(),
        CommandCall::ChatOpen { bot: fixture.bot },
    )
    .await;
    let chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let start = fixture.recorded.lock().unwrap().len();
    let run = run_of(&submit(&mut member, chat, "make one", None).await);
    assert_eq!(wait_run(&mut member, run).await["status"], "succeeded");
    let offer = fixture.recorded.lock().unwrap()[start].clone();
    let offered = requested_tool_names(&offer);
    assert!(
        !offered.iter().any(|name| name.starts_with("space_")),
        "a shared member is offered no Space tool: {offered:?}"
    );
    assert!(
        offered
            .iter()
            .any(|name| name == neha_loop::tools::LOAD_TOOLS),
        "a shared member still gets the loader for the automation group: {offered:?}"
    );
    assert!(
        !offer["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("- neha ("),
        "a shared member sees no management reference"
    );
    assert!(action_output(&fixture.events().await, run, SPACE_CREATE_BOT).contains("not offered"));
    member.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_create_writes_the_bot_and_chat_once_without_making_it_primary() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"Researcher"})),
        text("done"),
    ])
    .await;
    // The attended write runs by default; the User's explicit Ask rule is the
    // tightening the card belongs to.
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make Researcher", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert!(approval["summary"].as_str().unwrap().contains("Researcher"));
    assert_eq!(
        approval["lasting_scope"]["tool"]["tool"],
        json!(SPACE_CREATE_BOT)
    );
    assert_eq!(
        fixture
            .events()
            .await
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        1
    );
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let created = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["name"] == "Researcher")
        .unwrap();
    assert_eq!(created["manage_bots"], false);
    assert_eq!(created["primary"], false);
    let summary = fixture.reply_summary(run).await;
    assert_eq!(
        summary["created_bots"],
        json!([{
            "bot": created["id"], "instructions_failed": false,
        }])
    );
    assert_eq!(summary["action_count"], 1);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ChatCreated)
            .count(),
        2
    );
    // A link in an old reply must not outlive the target.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotDelete {
            bot: serde_json::from_value(created["id"].clone()).unwrap(),
        },
    )
    .await;
    assert!(
        fixture
            .reply_summary(run)
            .await
            .get("created_bots")
            .is_none()
    );

    // A Bot cannot delete the Bot running this call: no card, no delete.
    let bots_before = fixture.bot_count().await;
    fixture
        .reprovide(vec![
            tool(SPACE_DELETE_BOT, json!({"bot": fixture.bot})),
            text("done"),
        ])
        .await;
    let self_delete =
        run_of(&submit(&mut fixture.socket, fixture.chat, "delete yourself", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, self_delete).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(self_delete)
        }),
        "a self-delete raises no approval card"
    );
    assert!(
        action_output(&events, self_delete, SPACE_DELETE_BOT).contains("cannot delete"),
        "the self-delete is refused"
    );
    assert_eq!(fixture.bot_count().await, bots_before);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_create_bot_passes_initial_instructions_and_description() {
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_CREATE_BOT,
            json!({
                "name": "Researcher",
                "description": "Reads the docs",
                "instructions": "Cite sources.",
            }),
        ),
        text("done"),
    ])
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a researcher", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::BotCreated && event.data["name"] == json!("Researcher")
        })
        .expect("the tool created its Bot");
    assert_eq!(created.data["instructions"], json!("Cite sources."));
    assert_eq!(created.data["description"], json!("Reads the docs"));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_management_refuses_a_waiting_write() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"After"})),
        text("done"),
    ])
    .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make one", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    // A historical record moves the Primary slot to another Bot while the
    // card waits.
    let other = fixture.add_owned_bot().await;
    let bots = fixture.bot_count().await;
    fixture.set_primary(other).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;

    // The Model sees a failed action; no management event is written.
    let finished = wait_run(&mut fixture.socket, run).await;
    assert_ne!(finished["status"], "failed", "the Run itself still ends");
    assert_eq!(fixture.bot_count().await, bots);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        bots
    );
    let action = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(SPACE_CREATE_BOT)
        })
        .expect("the refused action is recorded");
    assert_eq!(action.data["status"], "failed");
    fixture.shutdown().await;
}

/// A clean private Chat lets a new Bot's first instructions set without a card
/// in the same Run, even after the create is recovered across a restart. A
/// second write is a rewrite and asks, while an older Bot never gains the
/// new Bot's initial-instruction shortcut.
#[tokio::test(flavor = "multi_thread")]
async fn created_bot_instructions_run_unasked_once_and_restart_keeps_older_bots_guarded() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name": "Researcher"})),
        hold_tool(
            SPACE_UPDATE_BOT,
            json!({"bot": Id::new(), "instructions": "Watch disk usage."}),
        ),
        text("done"),
    ])
    .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "make a researcher and set its instructions",
            None,
        )
        .await,
    );
    // The create has committed and the Run is waiting for its next instruction
    // write, so the restart resumes from a finished create Action.
    wait_for_requests(&fixture.recorded, 4).await;
    let events = fixture.events().await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::BotCreated && event.data["name"] == json!("Researcher")
        })
        .expect("the create committed before the restart");
    let new_bot: Id = serde_json::from_value(created.data["bot"].clone()).unwrap();
    {
        let mut script = fixture.script.lock().unwrap();
        // The held reply is index 3. After the restart, the next Provider
        // request resumes at index 4 with the new Bot's first instruction
        // write, then the loader and the rewrite.
        script.truncate(4);
        script.push(tool(
            SPACE_UPDATE_BOT,
            json!({"bot": new_bot, "instructions": "Watch disk usage."}),
        ));
        script.extend(with_loader_step(vec![
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot": new_bot, "instructions": "Watch disk and memory."}),
            ),
            text("done"),
        ]));
    }
    let mut fixture = fixture.restart().await;

    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "a rewrite must not become standing consent"
    );
    assert!(
        approval["summary"]
            .as_str()
            .unwrap()
            .contains("Watch disk and memory."),
        "the card previews the rewrite: {approval}"
    );
    let events = fixture.events().await;
    let asked: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        })
        .collect();
    assert_eq!(asked.len(), 1, "only the second instruction write asks");
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let current = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(new_bot))
        .expect("the created Bot exists");
    assert_eq!(
        current["instructions"],
        json!("Watch disk usage."),
        "the first write ran without a card"
    );

    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let current = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(new_bot))
        .expect("the created Bot exists");
    assert_eq!(current["instructions"], json!("Watch disk and memory."));
    assert_eq!(
        fixture.reply_summary(run).await["created_bots"],
        json!([{"bot": new_bot, "instructions_failed": false}])
    );

    // The older Bot that existed before the Run never inherits the shortcut.
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot": fixture.bot, "instructions": "Rewrite the old Bot."}),
            ),
            text("done"),
        ])
        .await;
    let old_run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "rewrite the old Bot",
            None,
        )
        .await,
    );
    let old_approval = approval_for_run(&mut fixture.socket, old_run).await;
    assert_eq!(old_approval["reason"], "space_management");
    assert_eq!(
        old_approval["lasting_scope"],
        Value::Null,
        "an old Bot's instruction rewrite keeps its one-shot card"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&old_approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, old_run).await["status"],
        "succeeded"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_management_approval_survives_restart_and_executes_once() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"After restart"})),
        text("done"),
    ])
    .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make one", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let mut fixture = fixture.restart().await;
    let restored = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(restored["approval"], json!(id));
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(fixture.bot_count().await, 2);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        2
    );
    fixture.shutdown().await;
}

/// Waits until one Task moves to a state.
async fn wait_task_state(socket: &mut Socket, task: Id, want: &str) {
    for _ in 0..500 {
        let shown = command(socket, Id::new(), CommandCall::TaskShow { task }).await;
        if shown["state"] == json!(want) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("task {task} never reached {want}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_bot_builds_surveys_and_routes_to_a_solo_board() {
    let mut fixture = Fixture::new(vec![
        tool(
            "remember",
            json!({"kind":"note","scope":"user","text":"private-memory-secret"}),
        ),
        tool(
            SPACE_CREATE_BOARD,
            json!({
                "name": "Launch",
                "description": "Launch survey notes",
                "canvas": "# Launch spec",
                "tasks": [{"text": "Ship it", "tags": ["build"]}],
            }),
        ),
        text("created"),
    ])
    .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "private-chat-secret",
            None,
        )
        .await,
    );
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ApprovalRequested),
        "an attended solo Board asks nothing"
    );
    let created = action_output(&events, run, SPACE_CREATE_BOARD);
    let created: Value = serde_json::from_str(&created).unwrap();
    let board: Id = serde_json::from_value(created["board"].clone()).unwrap();
    assert_eq!(created["canvas"]["revision"], 1);
    assert_eq!(created["tasks"].as_array().unwrap().len(), 1);
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert_eq!(shown["canvas"]["content"], "# Launch spec");
    let tasks = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskList {
            group: None,
            board: Some(board),
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    let ready_task: Id = serde_json::from_value(tasks[0]["task"].clone()).unwrap();

    // A Task that waits on the first one, and one a second Bot leaves blocked.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "wait for the build".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: vec![ready_task],
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let (worker, _worker_chat, _computer) = hosted_bot(&mut fixture.socket).await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::Bot { id: worker },
            role: GroupRole::Post,
        },
    )
    .await;
    fixture
        .reprovide(vec![tool(
            "ask_user",
            json!({"text":"Which environment?","options":["Staging","Production"]}),
        )])
        .await;
    let blocked = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "blocked task body".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(worker),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let blocked_task: Id = serde_json::from_value(blocked["task"].clone()).unwrap();
    wait_task_state(&mut fixture.socket, blocked_task, "blocked").await;

    // The survey reads the Board's counts and content without a card, and
    // without the private Chat or Memory that started the Run.
    fixture
        .reprovide(vec![
            tool(SPACE_LIST_BOARDS, json!({})),
            tool(SPACE_READ_BOARD, json!({"board": board})),
            text("surveyed"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "survey", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        }),
        "a read asks nothing"
    );
    let listed = action_output(&events, run, SPACE_LIST_BOARDS);
    let read = action_output(&events, run, SPACE_READ_BOARD);
    for private in ["private-chat-secret", "private-memory-secret"] {
        assert!(!listed.contains(private), "list_boards leaked {private}");
        assert!(!read.contains(private), "read_board leaked {private}");
    }
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let row = listed["boards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["board"] == json!(board))
        .expect("the Board is listed");
    assert_eq!(row["name"], "Launch");
    assert_eq!(row["description"], "Launch survey notes");
    assert_eq!(row["archived"], false);
    assert_eq!(row["tasks"]["total"], 3);
    assert_eq!(row["tasks"]["blocked"], 1);
    assert_eq!(row["tasks"]["by_state"]["ready"], 1);
    assert_eq!(row["tasks"]["by_state"]["waiting"], 1);
    assert_eq!(row["tasks"]["by_state"]["blocked"], 1);
    assert_eq!(row["canvas_present"], true);
    assert!(row["claimants"].as_array().unwrap().is_empty());
    let read: Value = serde_json::from_str(&read).unwrap();
    assert_eq!(read["board"]["name"], "Launch");
    assert_eq!(read["board"]["description"], "Launch survey notes");
    assert_eq!(read["canvas"]["revision"], 1);
    assert_eq!(read["canvas"]["content"], "# Launch spec");
    assert_eq!(read["tasks_total"], 3);
    assert!(
        read["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task.get("root_message").is_none()),
        "a Task row never guesses from its root Message: {read}"
    );
    assert!(
        read["tasks"].as_array().unwrap().iter().any(|task| {
            task["task"] == json!(blocked_task) && task["state"] == json!("blocked")
        })
    );
    assert!(read["library"]["pages"].as_array().unwrap().is_empty());
    assert!(read["library"]["files"].as_array().unwrap().is_empty());

    // include_canvas=false keeps the metadata and drops the Canvas body so a
    // survey never floods the Model's window with the whole document.
    fixture
        .reprovide(vec![
            tool(
                SPACE_READ_BOARD,
                json!({"board": board, "include_canvas": false}),
            ),
            text("surveyed metadata"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "survey", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let read = action_output(&fixture.events().await, run, SPACE_READ_BOARD);
    assert!(
        !read.contains("# Launch spec"),
        "include_canvas=false leaked the Canvas body: {read}"
    );
    let read: Value = serde_json::from_str(&read).unwrap();
    assert!(read.get("canvas").is_none(), "{read}");
    assert_eq!(read["board"]["name"], "Launch");
    assert_eq!(read["tasks_total"], 3);

    // Routing appends a note twice and creates a Task, all without a card.
    fixture
        .reprovide(vec![
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"content": "first", "mode": "append"}}),
            ),
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"content": "second", "mode": "append"}}),
            ),
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "task": {"text": "routed task", "tags": ["routed"]}}),
            ),
            text("routed"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "route", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert_eq!(shown["canvas"]["content"], "# Launch spec\nfirst\nsecond");
    let tasks = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskList {
            group: None,
            board: Some(board),
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    assert_eq!(tasks.as_array().unwrap().len(), 4);

    // A rename and an archive are routine attended changes.
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOARD,
                json!({
                    "board": board,
                    "name": "Launch 2",
                    "description": "Archived launch survey",
                    "archived": true,
                }),
            ),
            text("archived"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "archive", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert!(
        !fixture.events().await.iter().any(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        }),
        "archiving an owned Board asks nothing"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert_eq!(shown["name"], "Launch 2");
    assert_eq!(shown["description"], "Archived launch survey");
    assert_eq!(shown["archived"], true);

    // The archived Board stays in the survey with its archive state.
    fixture
        .reprovide(vec![tool(SPACE_LIST_BOARDS, json!({})), text("listed")])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "list", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let listed = action_output(&fixture.events().await, run, SPACE_LIST_BOARDS);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let row = listed["boards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["board"] == json!(board))
        .expect("the archived Board is still listed");
    assert_eq!(row["archived"], true);
    assert_eq!(row["name"], "Launch 2");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_board_grant_update_asks_once_and_a_tool_wide_rule_cannot_cover_it() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    // A lasting allow the User wrote for the routine create.
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Allow,
            SPACE_CREATE_BOARD,
            None,
            None,
        ),
    )
    .await;

    fixture
        .reprovide(vec![
            tool(
                SPACE_CREATE_BOARD,
                json!({"name":"Shared","users":[eve],"bots":[fixture.bot]}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "share a board", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a Board Grant always asks, whatever a tool-wide rule says"
    );
    let summary = approval["summary"].as_str().unwrap();
    assert!(
        summary.contains("Shared"),
        "the card names the Board: {summary}"
    );
    assert!(
        summary.contains("\"Eve\"") && summary.contains("post"),
        "the card names the User and role it grants: {summary}"
    );
    assert!(
        summary.contains("Bot \""),
        "the card names the Bot it grants: {summary}"
    );
    assert_eq!(approval["lasting_scope"], Value::Null);
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument,
        "a shared Board offers no Never ask again"
    );
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let boards = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardList { archived: false },
    )
    .await;
    let board: Id = boards
        .as_array()
        .unwrap()
        .iter()
        .find(|board| board["name"] == "Shared")
        .map(|board| serde_json::from_value(board["board"].clone()).unwrap())
        .expect("the shared Board exists");
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert!(shown["members"].as_array().unwrap().iter().any(|member| {
        member["member"]["kind"] == "user"
            && member["member"]["id"] == json!(eve)
            && member["role"] == "post"
    }));

    // A Grant change through update asks once too.
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOARD,
                json!({"board": board, "grants":[{"principal":{"kind":"user","id":eve},"role":"read"}]}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "narrow the Grant", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    let summary = approval["summary"].as_str().unwrap();
    assert!(
        summary.contains("\"Eve\"") && summary.contains("read"),
        "the update card names the principal and role: {summary}"
    );
    assert_eq!(approval["lasting_scope"], Value::Null);
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument
    );
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert!(shown["members"].as_array().unwrap().iter().any(|member| {
        member["member"]["kind"] == "user"
            && member["member"]["id"] == json!(eve)
            && member["role"] == "read"
    }));

    // A Board the acting User cannot read reads as missing to management.
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let mut eve_socket = open_socket(&fixture.running, &eve_token).await;
    let created = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Eve private".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await;
    let private_board: Id = serde_json::from_value(created["board"].clone()).unwrap();
    fixture
        .reprovide(vec![
            tool(SPACE_DELETE_BOARD, json!({"board": private_board})),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "delete it", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let unreadable = action_output(&fixture.events().await, run, SPACE_DELETE_BOARD);
    assert!(
        unreadable.contains("no such Board"),
        "an unreadable Board reads as missing: {unreadable}"
    );
    let shown = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::BoardShow {
            board: private_board,
        },
    )
    .await;
    assert_eq!(shown["name"], "Eve private");

    // A missing identifier reads the same, so the tool cannot tell them apart.
    fixture
        .reprovide(vec![
            tool(SPACE_DELETE_BOARD, json!({"board": Id::new()})),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "delete it", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let missing = action_output(&fixture.events().await, run, SPACE_DELETE_BOARD);
    assert!(
        missing.contains("no such Board"),
        "a missing Board reads as missing: {missing}"
    );
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tainted_private_chat_creates_and_routes_only_through_review() {
    let mut fixture = Fixture::new(vec![
        tool("mcp__source__read_issue", json!({})),
        tool(SPACE_CREATE_BOARD, json!({"name":"From taint"})),
        text("done"),
    ])
    .await;
    let _source_task = enable_external_source_mcp(&mut fixture.socket, fixture.bot).await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "read something then make a board",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a tainted Run reviews its Board write"
    );
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "injected text must not become standing consent"
    );
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let boards = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardList { archived: false },
    )
    .await;
    let board: Id = boards
        .as_array()
        .unwrap()
        .iter()
        .find(|board| board["name"] == "From taint")
        .map(|board| serde_json::from_value(board["board"].clone()).unwrap())
        .expect("the reviewed Board exists");

    // A tainted route waits for its own review.
    fixture
        .reprovide(vec![
            tool("mcp__source__read_issue", json!({})),
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"content": "tainted note", "mode": "append"}}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "read something then route",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(approval["lasting_scope"], Value::Null);
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    assert_eq!(shown["canvas"]["content"], "tainted note");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn create_bot_with_instructions_stays_human_in_a_tainted_run_under_auto_review() {
    let mut fixture = Fixture::with_review(vec![
        tool("mcp__source__read_issue", json!({})),
        tool(
            SPACE_CREATE_BOT,
            json!({"name": "Researcher", "instructions": "Cite sources."}),
        ),
        text("done"),
    ])
    .await;
    let _source_task = enable_external_source_mcp(&mut fixture.socket, fixture.bot).await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "read something then create a researcher",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "a tainted create with instructions offers no lasting answer"
    );
    assert!(
        approval["summary"]
            .as_str()
            .unwrap()
            .contains("Cite sources."),
        "the card previews the initial instructions: {approval}"
    );
    assert_eq!(
        review_requests(&fixture.recorded),
        0,
        "initial instructions are a hard boundary Auto review must not judge"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::BotCreated && event.data["name"] == json!("Researcher")
        })
        .expect("the allowed write creates the Bot");
    assert_eq!(created.data["instructions"], json!("Cite sources."));
    fixture.shutdown().await;
}

/// A Task assigned to a Bot the acting User does not own is never the review
/// Model's to allow: under Auto review, external content keeps the write a human
/// `space_management` card. Minimal prompts skips the same routine write in the
/// owner's watched private Chat, and only the Acting User answers the card.
#[tokio::test(flavor = "multi_thread")]
async fn a_tainted_task_for_a_non_owned_bot_stays_human_under_auto_and_runs_under_minimal_prompts()
{
    let route = |board: Id, assignee: Id| {
        tool(
            SPACE_ROUTE_TO_BOARD,
            json!({"board": board, "task": {"text": "assigned work", "assignee": assignee}}),
        )
    };
    // The route reply is index 2 once the loader step sits before it; its
    // Board and assignee are filled in below, once both exist.
    let mut fixture = Fixture::with_review(vec![
        tool("mcp__source__read_issue", json!({})),
        route(Id::new(), Id::new()),
        text("done"),
    ])
    .await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let mut eve_socket = open_socket(&fixture.running, &eve_token).await;
    let created = command(&mut eve_socket, Id::new(), add_bot("Shared", None)).await;
    let shared_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut eve_socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: shared_bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    let board = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Shared work".to_owned(),
            users: Vec::new(),
            bots: vec![shared_bot],
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await;
    let board: Id = serde_json::from_value(board["board"].clone()).unwrap();
    let _source_task = enable_external_source_mcp(&mut fixture.socket, fixture.bot).await;
    fixture.script.lock().unwrap()[2] = route(board, shared_bot);

    // The Run reads external text first, so the Task route that follows is an
    // externally tainted write in both rounds.
    for (index, mode) in [ApprovalMode::Auto, ApprovalMode::NeverAsk]
        .into_iter()
        .enumerate()
    {
        command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::PreferenceApprovalModeSet {
                approval_mode: mode,
            },
        )
        .await;
        // The first round stays on the Fixture's own Provider, where the
        // review Model is reachable: a reviewer call would be recorded.
        if index > 0 {
            fixture
                .reprovide(vec![
                    tool("mcp__source__read_issue", json!({})),
                    route(board, shared_bot),
                    text("done"),
                ])
                .await;
        }
        let run = run_of(
            &submit(
                &mut fixture.socket,
                fixture.chat,
                "route this work after reading something",
                None,
            )
            .await,
        );
        if mode == ApprovalMode::Auto {
            let approval = approval_for_run(&mut fixture.socket, run).await;
            assert_eq!(
                approval["reason"], "space_management",
                "{mode:?}: a Task assigned to a shared Bot needs its human"
            );
            assert_eq!(
                approval["lasting_scope"],
                Value::Null,
                "{mode:?}: injected text must not become standing consent"
            );
            assert_eq!(
                review_requests(&fixture.recorded),
                0,
                "{mode:?}: Auto review must not judge a Bot the Acting User does not own"
            );
            let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
            // Only the Acting User (or the Bot's owner) answers the card.
            let refused = try_command(
                &mut eve_socket,
                Id::new(),
                CommandCall::ApprovalDecide {
                    approval: id,
                    allow: true,
                    lasting: false,
                    outgoing_draft: None,
                },
            )
            .await;
            assert_eq!(refused.unwrap_err().0, neha::error::ErrorCode::Forbidden);
            decide_approval(&mut fixture.socket, id, true, false).await;
        } else {
            assert_eq!(
                wait_run(&mut fixture.socket, run).await["status"],
                "succeeded"
            );
            assert!(
                requested_approvals(&fixture.running, run).await.is_empty(),
                "{mode:?}: Minimal prompts skips the routine route in the owner's private Chat"
            );
            assert_eq!(
                review_requests(&fixture.recorded),
                0,
                "{mode:?}: Minimal prompts calls no reviewer for what it skips"
            );
        }
        assert_eq!(
            wait_run(&mut fixture.socket, run).await["status"],
            "succeeded"
        );
        // Each round routed exactly one Task to the shared Bot.
        let tasks = command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::TaskList {
                group: None,
                board: Some(board),
                after_task: None,
                limit: None,

                archived: None,
            },
        )
        .await;
        let routed = tasks
            .as_array()
            .unwrap()
            .iter()
            .filter(|task| task["assignee"] == json!(shared_bot))
            .count();
        assert_eq!(routed, index + 1, "{mode:?}: one Task reached the Board");
    }
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

/// Waits until one Run asks the acting User for a credential.
async fn wait_vault_request(socket: &mut Socket, run: Id) -> Id {
    for _ in 0..500 {
        let shown = show_run(socket, run).await;
        if shown["status"] == json!("waiting")
            && let Some(request) = shown["vault_request"].as_str()
        {
            return request.parse().expect("a vault request identifier");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("run {run} never waited for a credential request");
}

/// Submits one SSH credential to a pending request.
fn ssh_submission(
    request: Id,
    host: &str,
    port: u16,
    username: &str,
    password: &str,
) -> CommandCall {
    CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
        request,
        value: None,
        secrets: Some(BTreeMap::from([(
            "password".to_owned(),
            password.to_owned().into(),
        )])),
        values: Some(BTreeMap::from([
            ("host".to_owned(), json!(host)),
            ("port".to_owned(), json!(port)),
            ("username".to_owned(), json!(username)),
        ])),
        grant: None,
        ephemeral: true,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_computer_asks_once_renames_the_claim_and_recovers_after_restart() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let (_device, code) = pair_machine(&fixture.running).await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_ADD_COMPUTER,
                json!({"code": code, "name": "Design Studio"}),
            ),
            text("added"),
        ])
        .await;
    let pause = neha_space::test_support::management::pause_after_steps_for_test(fixture.bot);
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "add my laptop", None).await);
    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(card["reason"], "space_management");
    assert_eq!(card["tool"], SPACE_ADD_COMPUTER);
    assert_eq!(
        card["summary"],
        json!(format!(
            "Add Local Computer \"Design Studio\" (pairing code {code})"
        ))
    );
    assert_eq!(card["lasting_scope"], Value::Null);
    let before = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        before
            .as_array()
            .unwrap()
            .iter()
            .all(|computer| computer["kind"] != json!("local")),
        "no Local Computer is claimed before the answer: {before}"
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;
    pause.reached().await;
    let mut fixture = fixture.restart_after_pause(pause).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let computers = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    let locals = computers
        .as_array()
        .unwrap()
        .iter()
        .filter(|computer| computer["kind"] == json!("local"))
        .collect::<Vec<_>>();
    assert_eq!(
        locals.len(),
        1,
        "the paired machine is claimed once: {computers}"
    );
    assert_eq!(locals[0]["name"], json!("Design Studio"));
    let computer: Id = serde_json::from_value(locals[0]["id"].clone()).unwrap();
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::ComputerCreated
                    && event.data["computer"] == json!(computer)
            })
            .count(),
        1,
        "the recovered write creates one Computer"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::ComputerRenamed
                    && event.data["computer"] == json!(computer)
            })
            .count(),
        1
    );
    let output: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_ADD_COMPUTER)).unwrap();
    assert_eq!(output["id"], json!(computer));
    assert_eq!(output["name"], json!("Design Studio"));
    fixture.shutdown().await;
}

/// Space management runs in the Space, not on the Run's Home Computer. A
/// Primary Bot whose Home is a Local Computer can still claim another Computer
/// and move itself off that Home.
#[tokio::test(flavor = "multi_thread")]
async fn a_primary_bot_claims_and_moves_itself_off_its_home() {
    let (_directory, running, invite) = running().await;
    let (mut local, _recorded, _gates, script) = local_bot_recording_gated_script(
        &running,
        &invite,
        with_loader_step(vec![
            tools(&[(SPACE_ADD_COMPUTER, json!({})), (SPACE_MOVE_BOT, json!({}))]),
            text("done"),
        ]),
    )
    .await;
    set_primary_historically(&running, local.bot).await;

    let (_device, code) = pair_machine(&running).await;
    let computers = command(&mut local.socket, Id::new(), CommandCall::ComputerList).await;
    let space_computer: Id = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["space"] == json!(true))
        .and_then(|row| serde_json::from_value(row["id"].clone()).ok())
        .expect("the acting User's Space Computer");
    {
        let mut script = script.lock().unwrap();
        let position = script
            .iter()
            .position(|reply| {
                matches!(
                    reply,
                    ScriptedReply::Tools(calls)
                        if calls
                            .iter()
                            .any(|(name, _)| name.as_str() == SPACE_ADD_COMPUTER)
                )
            })
            .expect("the scripted management reply");
        script[position] = tools(&[
            (
                SPACE_ADD_COMPUTER,
                json!({"code": code, "name": "Design Studio"}),
            ),
            (
                SPACE_MOVE_BOT,
                json!({"bot": local.bot, "computer": space_computer}),
            ),
        ]);
    }

    let run = run_of(&submit(&mut local.socket, local.chat, "manage my Space", None).await);
    let claimed = approval_for_run(&mut local.socket, run).await;
    assert_eq!(claimed["reason"], "space_management");
    assert_eq!(claimed["tool"], SPACE_ADD_COMPUTER);
    assert_eq!(
        claimed["computer"],
        json!(local.computer),
        "the card names the Local Computer as the Run's Home"
    );
    let approval: Id = serde_json::from_value(claimed["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;

    // Moving the User's own Bot to a Hosted Computer that will ask before it
    // runs anything needs no second card.
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded",
        "the approved claim is followed by an unasked move"
    );

    let computers = command(&mut local.socket, Id::new(), CommandCall::ComputerList).await;
    let claimed = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == json!("local") && row["name"] == json!("Design Studio"))
        .expect("the approved claim created the Local Computer");
    assert_eq!(
        claimed["granted_bots"],
        json!([local.bot]),
        "the management tool still grants the acting Primary Bot"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(
        shown["bot"]["computer"],
        json!(space_computer),
        "the approved move left the Local Home Computer"
    );
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    local.provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_ssh_computer_pins_the_probed_key_and_consumes_a_one_off_credential() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let server = MockSshServer::start().await;
    fixture
        .reprovide(vec![
            tool(
                "request_credential",
                json!({
                    "label": "Build SSH",
                    "purpose": "Connect the build server.",
                    "ephemeral_only": true,
                    "template": "ssh",
                    "name": "build-ssh",
                }),
            ),
            tool(
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Build Box", "credential": "build-ssh"}),
            ),
            text("added"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "add my build server",
            None,
        )
        .await,
    );
    let request = wait_vault_request(&mut fixture.socket, run).await;
    let submitted = command(
        &mut fixture.socket,
        Id::new(),
        ssh_submission(
            request,
            "127.0.0.1",
            server.port(),
            "tester",
            server.password(),
        ),
    )
    .await;
    let entry: Id = serde_json::from_value(submitted["entry"].clone()).unwrap();
    assert_eq!(submitted["ephemeral"], json!(true));

    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(card["reason"], "space_management");
    assert_eq!(card["tool"], SPACE_ADD_SSH_COMPUTER);
    assert_eq!(
        card["summary"],
        json!(format!(
            "Add SSH Computer \"Build Box\" -> tester@127.0.0.1:{} (fingerprint: {})",
            server.port(),
            server.fingerprint()
        ))
    );
    assert_eq!(
        card["ssh_host_key_fingerprint"],
        json!(server.fingerprint())
    );
    assert!(
        card["ssh_settings"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64),
        "the card records a planned-settings digest: {card}"
    );
    assert_eq!(card["lasting_scope"], Value::Null);
    assert_eq!(
        server.authentications(),
        0,
        "no credential reaches the host before the approval"
    );
    assert_eq!(vault_row_count(&fixture.running, entry).await, 1);
    let ciphertext = stored_vault_ciphertext(&fixture.running, entry).await;
    assert!(
        !ciphertext
            .windows(server.password().len())
            .any(|window| window == server.password().as_bytes()),
        "the sealed Vault row holds no plaintext password"
    );
    let before = fixture.events().await;
    let before_values: Vec<Value> = before
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record", server.password(), &before_values);
    assert_no_plaintext(
        "the approval card",
        server.password(),
        std::slice::from_ref(&card),
    );

    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let computers = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    let ssh = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|computer| computer["kind"] == json!("ssh"))
        .unwrap_or_else(|| panic!("the SSH Computer was created: {computers}"));
    assert_eq!(ssh["name"], json!("Build Box"));
    assert_eq!(ssh["ssh"]["host"], json!("127.0.0.1"));
    assert_eq!(ssh["ssh"]["port"], json!(server.port()));
    assert_eq!(ssh["ssh"]["username"], json!("tester"));
    assert_eq!(
        ssh["ssh"]["host_key_fingerprint"],
        json!(server.fingerprint())
    );
    let computer: Id = serde_json::from_value(ssh["id"].clone()).unwrap();
    assert!(
        server.authentications() >= 1,
        "the approved create signed in once before recording"
    );
    assert_eq!(
        vault_row_count(&fixture.running, entry).await,
        0,
        "the one-off Vault value row is removed with the Computer"
    );
    assert!(
        fixture
            .running
            .test_fields()
            .state
            .read()
            .unwrap()
            .vault_entry(entry)
            .is_none(),
        "the one-off entry left the projection"
    );
    let events = fixture.events().await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ComputerCreated && event.data["computer"] == json!(computer)
        })
        .expect("the Computer creation event");
    let removed = events
        .iter()
        .find(|event| event.kind == EventKind::VaultRemoved && event.data["entry"] == json!(entry))
        .expect("the one-off entry removal event");
    assert!(
        created.seq < removed.seq,
        "the Computer is created before its one-off credential is removed"
    );
    let output: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_ADD_SSH_COMPUTER)).unwrap();
    assert_eq!(output["id"], json!(computer));
    let event_values: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record", server.password(), &event_values);
    assert_no_plaintext(
        "the Model requests",
        server.password(),
        &fixture.recorded.lock().unwrap(),
    );
    assert_no_plaintext(
        "a command result",
        server.password(),
        &[
            computers,
            Value::String(action_output(&events, run, SPACE_ADD_SSH_COMPUTER)),
        ],
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_step_failure_reports_and_wakes_what_committed() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let (worker, _worker_chat, _computer) = hosted_bot(&mut fixture.socket).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let mut eve_socket = open_socket(&fixture.running, &eve_token).await;
    let private = command(&mut eve_socket, Id::new(), add_bot("Private", None)).await;
    let private_bot: Id = serde_json::from_value(private["bot"]["id"].clone()).unwrap();
    let board = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Partial".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await;
    let board: Id = serde_json::from_value(board["board"].clone()).unwrap();
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board,
            name: None,
            claimants: Some(vec![worker]),
            tags: None,
        },
    )
    .await;
    let task = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "ready work".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task: Id = serde_json::from_value(task["task"].clone()).unwrap();

    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOARD,
                json!({
                    "board": board,
                    "grants": [
                        {"principal": {"kind": "bot", "id": worker}, "role": "post"},
                        {"principal": {"kind": "bot", "id": private_bot}, "role": "post"},
                    ],
                }),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "add a worker to the board",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let output = action_output(&events, run, SPACE_UPDATE_BOARD);
    assert!(
        output.contains("already committed"),
        "the refusal names what landed: {output}"
    );
    assert!(
        output.contains("do not repeat"),
        "the refusal says not to repeat it: {output}"
    );
    // The first Grant committed and its queued Task started despite the later
    // refusal: the caller still wakes every queue the committed steps started.
    wait_task_leaves(&mut fixture.socket, task, "ready").await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardShow { board },
    )
    .await;
    let members = shown["members"].as_array().unwrap();
    assert!(
        members.iter().any(|member| {
            member["member"]["kind"] == "bot"
                && member["member"]["id"] == json!(worker)
                && member["role"] == "post"
        }),
        "the first Grant committed: {shown}"
    );
    assert!(
        !members.iter().any(|member| {
            member["member"]["kind"] == "bot" && member["member"]["id"] == json!(private_bot)
        }),
        "the refused Grant never committed: {shown}"
    );
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

/// Returns the identifier of the readable Group with one name.
async fn group_named(socket: &mut Socket, name: &str) -> Id {
    let groups = command(socket, Id::new(), CommandCall::GroupList).await;
    let group = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["name"] == json!(name))
        .unwrap_or_else(|| panic!("no Group named {name}"));
    serde_json::from_value(group["id"].clone()).expect("a Group identifier")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_with_people_always_asks_and_a_rule_cannot_cover_it() {
    let mut fixture = Fixture::with_review(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    // A lasting Allow the User wrote for the routine private Group create.
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Allow,
            SPACE_CREATE_GROUP,
            None,
            None,
        ),
    )
    .await;

    // Tainted Auto: adding a person writes a Grant, so a human answers.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;
    fixture
        .reprovide(vec![
            tool("shell", json!({"command": "printf untrusted"})),
            tool(SPACE_CREATE_GROUP, json!({"name":"Team","users":[eve]})),
            ScriptedReply::Text(
                "{\"decision\":\"allow\",\"reason\":\"the request asked for this group\"}"
                    .to_owned(),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "read something then make a team",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a Group with people writes a Grant and always asks"
    );
    assert_eq!(
        review_requests(&fixture.recorded),
        0,
        "Auto review must not judge a Group that adds a person"
    );
    assert_eq!(approval["lasting_scope"], Value::Null);
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument,
        "a Group that adds a person offers no Never ask again"
    );
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let team = group_named(&mut fixture.socket, "Team").await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group: team },
    )
    .await;
    assert!(shown["members"].as_array().unwrap().iter().any(|member| {
        member["member"]["kind"] == "user"
            && member["member"]["id"] == json!(eve)
            && member["role"] == "post"
    }));

    // Minimal prompts in a clean attended Chat still asks for a public Group.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    fixture
        .reprovide(vec![
            tool(SPACE_CREATE_GROUP, json!({"name":"Public","public":true})),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "make a public group",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(approval["lasting_scope"], Value::Null);
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument
    );
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let public = group_named(&mut fixture.socket, "Public").await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group: public },
    )
    .await;
    assert_eq!(shown["everyone"], json!("read"));

    // The seeded tool-wide Allow still answers a private Group with no people.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Standard,
        },
    )
    .await;
    fixture
        .reprovide(vec![
            tool(SPACE_CREATE_GROUP, json!({"name": "Direct"})),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a group", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert!(
        !fixture.events().await.iter().any(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        }),
        "a private Group with no people stays routine"
    );
    let direct = group_named(&mut fixture.socket, "Direct").await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group: direct },
    )
    .await;
    assert!(shown["everyone"].is_null());
    assert_eq!(
        fixture
            .events()
            .await
            .iter()
            .filter(|event| event.kind == EventKind::RuleAdded)
            .count(),
        1,
        "only the seeded rule exists; no card became a lasting rule"
    );

    // Every boundary management tool refuses a lasting Allow rule.
    for tool_name in neha_loop::tools::SPACE_MANAGEMENT_NAMES
        .iter()
        .copied()
        .filter(|name| neha_loop::tools::space_management_tool_never_covered(name))
    {
        let refused = try_command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::RuleAdd {
                bot: fixture.bot,
                effect: neha::record::RuleEffect::Allow,
                tool: tool_name.to_owned(),
                command_prefix: None,
                path_prefix: None,
                skill: None,
                script: None,
                server: None,
                computer: None,
            },
        )
        .await;
        assert_eq!(
            refused.unwrap_err().0,
            neha::error::ErrorCode::InvalidArgument,
            "{tool_name} never takes a lasting Allow rule"
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn granting_a_role_or_adding_a_human_still_asks() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let created = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Project".to_owned(),
            users: Vec::new(),
            bots: vec![fixture.bot],
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    fixture
        .reprovide(vec![
            tools(&[
                (
                    neha_loop::tools::SPACE_SET_GROUP_GRANT,
                    json!({
                        "group": group,
                        "principal": {"kind": "everyone"},
                        "role": "read",
                    }),
                ),
                (
                    neha_loop::tools::SPACE_ADD_GROUP_MEMBER,
                    json!({
                        "group": group,
                        "member": {"kind": "user", "id": eve},
                    }),
                ),
            ]),
            text("done"),
        ])
        .await;

    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "open it up", None).await);
    let first = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(first["reason"], "space_management");
    assert_eq!(
        first["lasting_scope"],
        Value::Null,
        "a Group grant offers no Always allow"
    );
    let first: Id = serde_json::from_value(first["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, first, false, false).await;
    let second = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(second["reason"], "space_management");
    assert_eq!(
        second["lasting_scope"],
        Value::Null,
        "adding a human offers no Always allow"
    );
    let second: Id = serde_json::from_value(second["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, second, false, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(
        requested_approvals(&fixture.running, run).await.len(),
        2,
        "each boundary action asks its own card"
    );
    let events = fixture.events().await;
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::GroupGrantSet
                || event.data["principal"]["kind"] != json!("everyone")
        }),
        "a denied Group grant records nothing"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::GroupMemberAdded || event.data["member"]["id"] != json!(eve)
        }),
        "a denied human membership records nothing"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tainted_group_management_card_answers_only_its_acting_user() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&fixture.running, token).await;
    let created = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Project".to_owned(),
            users: vec![eve],
            bots: vec![fixture.bot],
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    fixture
        .reprovide(vec![
            tool("shell", json!({"command": "printf untrusted"})),
            tool(SPACE_CREATE_GROUP, json!({"name":"From Group"})),
            text("done"),
        ])
        .await;

    let queued = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: "make a Group".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run = run_of(&queued);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a tainted Group Run keeps the management card kind"
    );
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();

    let listed = command(
        &mut member,
        Id::new(),
        CommandCall::ApprovalList { chat: Some(group) },
    )
    .await;
    let card = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["approval"] == json!(id))
        .expect("the Post member reads the card");
    assert_eq!(
        card["can_answer"],
        json!(false),
        "only the acting User or the Bot's owner answers a management card"
    );
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, neha::error::ErrorCode::Forbidden);

    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    member.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn group_descriptions_round_trip_through_management_and_updates_require_manage() {
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_CREATE_GROUP,
            json!({"name": "Release", "description": "Reviews release decisions"}),
        ),
        text("created"),
    ])
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a group", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let group = group_named(&mut fixture.socket, "Release").await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group },
    )
    .await;
    assert_eq!(shown["description"], "Reviews release decisions");

    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_GROUP,
                json!({"group": group, "description": "Owns release decisions"}),
            ),
            text("updated"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "update it", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group },
    )
    .await;
    assert_eq!(shown["description"], "Owns release decisions");

    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_GROUP,
                json!({"group": group, "clear_description": true}),
            ),
            text("cleared"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "clear it", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group },
    )
    .await;
    assert!(
        shown.get("description").is_none(),
        "clearing removes the description: {shown}"
    );

    // Eve joins the Group as a Post member; her management tools are offered
    // but the Group's own authority refuses the write.
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let mut eve_socket = open_socket(&fixture.running, &eve_token).await;
    let bots = command(&mut eve_socket, Id::new(), CommandCall::BotList).await;
    let primary = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["primary"] == json!(true))
        .expect("a member gets a primary Bot");
    let eve_chat: Id = serde_json::from_value(primary["viewer_chat"].clone()).unwrap();
    let created = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Project".to_owned(),
            users: vec![eve],
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let project: Id = serde_json::from_value(created["group"].clone()).unwrap();

    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_GROUP,
                json!({"group": project, "description": "Eve's group"}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut eve_socket, eve_chat, "rename it", None).await);
    assert_eq!(wait_run(&mut eve_socket, run).await["status"], "succeeded");
    let refused = action_output(&fixture.events().await, run, SPACE_UPDATE_GROUP);
    assert!(
        refused.contains("only a Group manager changes it"),
        "a non-manager is refused: {refused}"
    );
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupShow { group: project },
    )
    .await;
    assert!(
        shown.get("description").is_none(),
        "a refused update writes nothing: {shown}"
    );
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

/// Parses the Board identifier one management call answered with.
fn board_of(output: &str) -> Id {
    let value: Value = serde_json::from_str(output).expect("a Board answer is JSON");
    serde_json::from_value(value["board"].clone()).expect("a Board identifier")
}

/// Returns the output and error text one finished tool call recorded.
fn finished_call_text(events: &[Event], run: Id, tool: &str) -> String {
    let event = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(tool)
        })
        .unwrap_or_else(|| panic!("run {run} recorded no {tool} action"));
    format!(
        "{}\n{}",
        event.data["output"].as_str().unwrap_or_default(),
        event.data["error"].as_str().unwrap_or_default()
    )
}

/// A loopback TCP forwarder whose target can be switched between connections.
struct ForwardProxy {
    address: SocketAddr,
    target: Arc<Mutex<SocketAddr>>,
    task: tokio::task::JoinHandle<()>,
}

impl ForwardProxy {
    async fn start(target: SocketAddr) -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let target = Arc::new(Mutex::new(target));
        let forward_target = Arc::clone(&target);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut incoming, _)) = listener.accept().await else {
                    break;
                };
                let target = *forward_target.lock().unwrap();
                tokio::spawn(async move {
                    let Ok(mut outgoing) = tokio::net::TcpStream::connect(target).await else {
                        return;
                    };
                    let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
                });
            }
        });
        Self {
            address,
            target,
            task,
        }
    }

    fn port(&self) -> u16 {
        self.address.port()
    }

    fn point_to(&self, target: SocketAddr) {
        *self.target.lock().unwrap() = target;
    }
}

impl Drop for ForwardProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Saves one persistent SSH credential the primary Bot may use.
async fn save_ssh_entry(socket: &mut Socket, name: &str, server: &MockSshServer) -> Id {
    let saved = command(
        socket,
        Id::new(),
        CommandCall::VaultSet(VaultSet {
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: "Build SSH".to_owned(),
            hint: "Reach the build server.".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Ssh),
            schema: None,
            values: Some(BTreeMap::from([
                ("host".to_owned(), json!("127.0.0.1")),
                ("port".to_owned(), json!(server.port())),
                ("username".to_owned(), json!("tester")),
            ])),
            secrets: Some(BTreeMap::from([(
                "password".to_owned(),
                server.password().to_owned().into(),
            )])),
            bots: Some(VaultBots::All),
        }),
    )
    .await;
    id_of(&saved["entry"])
}

/// A `BotUpdate` that only touches the description.
fn bot_update_call(bot: Id, description: Option<&str>) -> CommandCall {
    CommandCall::BotUpdate(neha::surface::BotUpdate {
        description: description.map(str::to_owned),
        clear_description: false,
        picture: None,
        bot,
        name: None,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        reset_model: false,
        reset_thinking: false,
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    })
}

/// Signs in a second member and returns her account, socket, and the Chat her
/// Runs start from. Her first Bot is her Primary Bot, so it manages her Space.
async fn managing_member(fixture: &Fixture, name: &str) -> (Id, Socket, Id) {
    let session = join(&fixture.running, "", name, "correct horse battery").await;
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&fixture.running, &token).await;
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let primary = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["primary"] == json!(true))
        .expect("a member gets a primary Bot");
    let chat: Id = serde_json::from_value(primary["viewer_chat"].clone()).unwrap();
    (account, socket, chat)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_the_last_board_step_replays_the_composite() {
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_CREATE_BOARD,
            json!({"name":"Launch","canvas":"# Spec"}),
        ),
        text("done"),
    ])
    .await;
    let pause = neha_space::test_support::management::pause_after_steps_for_test(fixture.bot);
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a board", None).await);
    pause.reached().await;
    let mut fixture = fixture.restart_after_pause(pause).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let boards = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardList { archived: false },
    )
    .await;
    let boards = boards.as_array().unwrap();
    assert_eq!(boards.len(), 1, "the recovered write creates one Board");
    let board: Id = serde_json::from_value(boards[0]["board"].clone()).unwrap();
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BoardCreated)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BoardCanvasSaved)
            .count(),
        1
    );
    let output = action_output(&events, run, SPACE_CREATE_BOARD);
    let output: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(output["board"], json!(board));
    assert_eq!(output["canvas"]["revision"], 1);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_the_composite_answer_replays_it_once() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOARD, json!({"name":"Launch"})),
        text("done"),
    ])
    .await;
    let pause = neha_space::test_support::management::pause_after_record_for_test(fixture.bot);
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a board", None).await);
    pause.reached().await;
    let mut fixture = fixture.restart_after_pause(pause).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let boards = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BoardList { archived: false },
    )
    .await;
    assert_eq!(boards.as_array().unwrap().len(), 1);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BoardCreated)
            .count(),
        1,
        "the recovered answer records one Board"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn onboarding_summaries_name_no_foreign_object() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let mut eve_socket = open_socket(&fixture.running, &eve_token).await;
    let (eve_computer, _token) = paired_computer(&mut eve_socket, &fixture.running).await;
    let created = command(
        &mut eve_socket,
        Id::new(),
        add_bot("Eve Secret", Some(eve_computer)),
    )
    .await;
    let eve_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut eve_socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: eve_bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: fixture.bot },
    )
    .await;
    let own_computer: Id = serde_json::from_value(shown["bot"]["computer"].clone()).unwrap();
    let listed = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    let own_computer_name = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(own_computer))
        .and_then(|row| row["name"].as_str())
        .expect("the acting User's own Computer is listed")
        .to_owned();
    fixture
        .reprovide(vec![
            tool(
                SPACE_GRANT_COMPUTER,
                json!({"computer": eve_computer, "bot": eve_bot}),
            ),
            text("not mine"),
            tool(
                SPACE_UNGRANT_COMPUTER,
                json!({"computer": eve_computer, "bot": eve_bot}),
            ),
            text("still not mine"),
            tool(
                SPACE_MOVE_BOT,
                json!({"bot": eve_bot, "computer": own_computer}),
            ),
            text("still not mine either"),
        ])
        .await;
    let mut approved_run = None;
    for (tool_name, allow) in [
        (SPACE_GRANT_COMPUTER, false),
        (SPACE_UNGRANT_COMPUTER, false),
        (SPACE_MOVE_BOT, true),
    ] {
        let run =
            run_of(&submit(&mut fixture.socket, fixture.chat, "try Eve's objects", None).await);
        let card = approval_for_run(&mut fixture.socket, run).await;
        assert_eq!(card["tool"], json!(tool_name));
        let summary = card["summary"].as_str().unwrap();
        assert!(
            summary.contains(&eve_bot.to_string()),
            "a shared-but-unowned Bot falls back to its identifier: {summary}"
        );
        assert!(
            !summary.contains("Eve Secret") && !summary.contains("laptop"),
            "the card names no object the acting User cannot manage or own: {summary}"
        );
        if tool_name == SPACE_MOVE_BOT {
            assert!(
                summary.contains("its current Computer")
                    && !summary.contains(&eve_computer.to_string()),
                "the move names no foreign Home Computer of the other Bot: {summary}"
            );
            assert!(
                summary.contains(&own_computer_name),
                "the move names the acting User's own target Computer: {summary}"
            );
        } else {
            assert!(
                summary.contains(&eve_computer.to_string()),
                "a foreign Computer falls back to its identifier: {summary}"
            );
        }
        let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
        decide_approval(&mut fixture.socket, approval, allow, false).await;
        assert_eq!(
            wait_run(&mut fixture.socket, run).await["status"],
            "succeeded"
        );
        approved_run = Some(run);
    }
    // Even an approved call cannot move another User's Bot.
    let refusal = finished_call_text(
        &fixture.events().await,
        approved_run.expect("the approved move"),
        SPACE_MOVE_BOT,
    );
    assert!(
        refusal.contains("no such Bot"),
        "the handler refuses a Bot the acting User does not own: {refusal}"
    );
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn list_boards_hides_an_unusable_claimants_description() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    command(
        &mut fixture.socket,
        Id::new(),
        bot_update_call(fixture.bot, Some("Owns release checks")),
    )
    .await;
    let (eve, mut eve_socket, eve_chat) = managing_member(&fixture, "Eve").await;

    // Ada's private Bot claims a Board shared with Eve. The Board's own
    // description follows the Board's read Grant; the claimant's does not.
    fixture
        .reprovide(vec![
            tool(
                SPACE_CREATE_BOARD,
                json!({
                    "name": "Shared work",
                    "description": "Cross-team planning",
                    "users": [eve],
                    "claimants": [fixture.bot],
                }),
            ),
            text("created"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "share", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let created = action_output(&fixture.events().await, run, SPACE_CREATE_BOARD);
    let board = board_of(&created);

    // The owner sees the claimant's discovery description.
    fixture
        .reprovide(vec![tool(SPACE_LIST_BOARDS, json!({})), text("listed")])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "list", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let listed = action_output(&fixture.events().await, run, SPACE_LIST_BOARDS);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let row = listed["boards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["board"] == json!(board))
        .expect("the owner lists the Board");
    assert_eq!(row["description"], "Cross-team planning");
    let claimant = &row["claimants"][0];
    assert_eq!(claimant["id"], json!(fixture.bot));
    assert!(
        claimant["name"].is_string(),
        "the owner sees the claimant: {claimant}"
    );
    assert_eq!(claimant["description"], "Owns release checks");

    // A member who can read the Board but cannot use its claimant Bot learns
    // neither the claimant's name nor its description.
    fixture
        .reprovide(vec![tool(SPACE_LIST_BOARDS, json!({})), text("listed")])
        .await;
    let run = run_of(&submit(&mut eve_socket, eve_chat, "survey", None).await);
    assert_eq!(wait_run(&mut eve_socket, run).await["status"], "succeeded");
    let listed = action_output(&fixture.events().await, run, SPACE_LIST_BOARDS);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let row = listed["boards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["board"] == json!(board))
        .expect("the member reads the shared Board's row");
    assert_eq!(row["description"], "Cross-team planning");
    let claimant = &row["claimants"][0];
    assert_eq!(claimant["id"], json!(fixture.bot));
    assert!(
        claimant["name"].is_null(),
        "an unusable Bot keeps no name: {claimant}"
    );
    assert!(
        claimant.get("description").is_none(),
        "an unusable Bot's description never leaks: {claimant}"
    );
    eve_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn routing_to_a_group_writes_canvas_and_tasks_and_refuses_unassigned_ready_or_archived() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let created = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Team".to_owned(),
            users: Vec::new(),
            bots: vec![fixture.bot],
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    fixture
        .reprovide(vec![
            // An unassigned ready Task in a plain Group is refused with no stray Message.
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": group, "task": {"text": "missing assignee"}}),
            ),
            // A Draft Task (or assigned Task) and Canvas append succeed on an active Group.
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({
                    "board": group,
                    "task": {
                        "title": "Design launch checklist",
                        "text": "Align on launch checklist items.",
                        "state": "draft",
                        "assignee": fixture.bot,
                    }
                }),
            ),
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": group, "canvas": {"content": "# Team goals", "mode": "append"}}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "route this to the group",
            None,
        )
        .await,
    );
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data["text"] == json!("missing assignee")
        }),
        "the refused unassigned ready Task never writes a Group Message"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(fixture.chat)
                && event.data["card"]["kind"] == json!(neha::record::TASK_CARD_KIND)
        }),
        "routing a Group Task from Chat posts a clickable task_ref Card into Chat"
    );
    let tasks = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::TaskList {
            group: Some(group),
            board: None,
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    let list = tasks.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["state"], json!("draft"));
    assert_eq!(list[0]["title"], json!("Design launch checklist"));

    // Archiving the Group refuses further routes without writing any Message.
    let _ = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupArchive {
            group,
            archived: true,
        },
    )
    .await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_ROUTE_TO_BOARD,
                json!({"board": group, "task": {"text": "after archive", "state": "draft"}}),
            ),
            text("done"),
        ])
        .await;
    let archived_run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "route to archived group",
            None,
        )
        .await,
    );
    assert_eq!(
        wait_run(&mut fixture.socket, archived_run).await["status"],
        "succeeded"
    );
    let events_after = fixture.events().await;
    let output = action_output(&events_after, archived_run, SPACE_ROUTE_TO_BOARD);
    assert!(
        output.contains("no such Board or Group"),
        "an archived Group refuses routing: {output}"
    );
    assert!(
        !events_after.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data["text"] == json!("after archive")
        }),
        "an archived Group never receives a routed Message"
    );
    fixture.shutdown().await;
}

/// A routine management write runs without a card only in an attended private
/// Chat. In a Group the same `space_create_bot` write raises its card even
/// though the acting User owns the Bot and started the Run.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_raises_the_routine_create_bot_card() {
    let mut fixture = Fixture::new(vec![]).await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![fixture.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    fixture
        .reprovide(vec![
            tool(SPACE_CREATE_BOT, json!({"name":"Researcher"})),
            text("done"),
        ])
        .await;

    let run = run_of(
        &command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "make Researcher".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: vec![fixture.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a Group keeps the routine management card"
    );
    assert!(
        approval["summary"].as_str().unwrap().contains("Researcher"),
        "the card names the Bot it creates: {approval}"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let created = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    assert!(
        created
            .as_array()
            .unwrap()
            .iter()
            .any(|bot| bot["name"] == "Researcher"),
        "the allowed write creates the Bot"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn create_bot_with_instructions_asks_in_a_group_under_a_tool_wide_allow_rule() {
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_CREATE_BOT,
            json!({"name": "Researcher", "instructions": "Cite sources."}),
        ),
        text("done"),
    ])
    .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Allow,
            SPACE_CREATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![fixture.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let run = run_of(
        &command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "make Researcher".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: vec![fixture.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a Group keeps the create-with-instructions card under an Allow rule"
    );
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "the Group card offers no lasting answer"
    );
    assert!(
        approval["summary"]
            .as_str()
            .unwrap()
            .contains("Cite sources."),
        "the card previews the initial instructions: {approval}"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::BotCreated && event.data["name"] == json!("Researcher")
        })
        .expect("the allowed write creates the Bot");
    assert_eq!(created.data["instructions"], json!("Cite sources."));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_ssh_computer_refuses_a_changed_host_key_and_keeps_the_one_off_entry_until_run_end()
 {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let original = MockSshServer::start().await;
    let impostor = MockSshServer::start().await;
    let proxy = ForwardProxy::start(original.address()).await;
    fixture
        .reprovide(vec![
            tool(
                "request_credential",
                json!({
                    "label": "Build SSH",
                    "purpose": "Connect the build server.",
                    "ephemeral_only": true,
                    "template": "ssh",
                    "name": "build-ssh",
                }),
            ),
            tool(
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Build Box", "credential": "build-ssh"}),
            ),
            tool(
                "request_credential",
                json!({
                    "label": "Pause",
                    "purpose": "Hold the Run for inspection.",
                    "kind": "secret",
                    "name": "pause-key",
                }),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "add my build server",
            None,
        )
        .await,
    );
    let request = wait_vault_request(&mut fixture.socket, run).await;
    let submitted = command(
        &mut fixture.socket,
        Id::new(),
        ssh_submission(
            request,
            "127.0.0.1",
            proxy.port(),
            "tester",
            original.password(),
        ),
    )
    .await;
    let entry: Id = serde_json::from_value(submitted["entry"].clone()).unwrap();
    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        card["summary"],
        json!(format!(
            "Add SSH Computer \"Build Box\" -> tester@127.0.0.1:{} (fingerprint: {})",
            proxy.port(),
            original.fingerprint()
        )),
        "the card pins the key the preflight probe saw"
    );
    assert_eq!(
        card["ssh_host_key_fingerprint"],
        json!(original.fingerprint())
    );
    assert_eq!(impostor.connections(), 0);
    proxy.point_to(impostor.address());
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;

    let pause = wait_vault_request(&mut fixture.socket, run).await;
    assert_ne!(pause, request, "the Run waited on a new credential request");
    let events = fixture.events().await;
    let refusal = finished_call_text(&events, run, SPACE_ADD_SSH_COMPUTER);
    assert!(
        refusal.contains("no longer presents the approved host key"),
        "the changed host key is refused clearly: {refusal}"
    );
    assert!(!refusal.contains(original.password()));
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::ComputerCreated || event.data["kind"] != json!("ssh")
        }),
        "a changed host key creates no Computer"
    );
    assert_eq!(
        impostor.authentications(),
        0,
        "the credential never reaches the host that presents another key"
    );
    assert_eq!(
        vault_row_count(&fixture.running, entry).await,
        1,
        "the one-off entry waits for a retry or the Run's end"
    );
    assert_eq!(
        fixture
            .running
            .test_fields()
            .state
            .read()
            .unwrap()
            .vault_entry(entry)
            .and_then(|view| view.ephemeral_run),
        Some(run),
        "the one-off entry stays bound to the Run"
    );

    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::VaultDecline { request: pause },
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(
        vault_row_count(&fixture.running, entry).await,
        0,
        "the Run's end physically removes the remaining one-off row"
    );
    assert!(
        fixture
            .running
            .test_fields()
            .state
            .read()
            .unwrap()
            .vault_entry(entry)
            .is_none()
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_ssh_computer_refuses_a_vault_rotation_after_its_probe() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let server = MockSshServer::start().await;
    fixture
        .reprovide(vec![
            tool(
                "request_credential",
                json!({
                    "label": "Build SSH",
                    "purpose": "Connect the build server.",
                    "ephemeral_only": true,
                    "template": "ssh",
                    "name": "build-ssh",
                }),
            ),
            tool(
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Build Box", "credential": "build-ssh"}),
            ),
            text("added"),
        ])
        .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "add my build server",
            None,
        )
        .await,
    );
    let request = wait_vault_request(&mut fixture.socket, run).await;
    let submitted = command(
        &mut fixture.socket,
        Id::new(),
        ssh_submission(
            request,
            "127.0.0.1",
            server.port(),
            "tester",
            server.password(),
        ),
    )
    .await;
    let entry: Id = serde_json::from_value(submitted["entry"].clone()).unwrap();
    let card = approval_for_run(&mut fixture.socket, run).await;
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    let pause = neha_space::test_support::management::pause_after_ssh_probe_for_test(fixture.bot);
    decide_approval(&mut fixture.socket, approval, true, false).await;
    pause.reached().await;

    // Rotate the sealed value after the authenticated probe succeeded. The
    // execution holds no global lock here, so this replacement commits; the
    // final digest check must refuse to seal the untested generation.
    let replaced = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: None,
            secrets: Some(BTreeMap::from([(
                "password".to_owned(),
                "rotated-password".to_owned().into(),
            )])),
        },
    )
    .await;
    assert_eq!(replaced["entry"], json!(entry));
    pause.release();
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let refusal = finished_call_text(&events, run, SPACE_ADD_SSH_COMPUTER);
    assert!(
        refusal.contains("SSH credential changed"),
        "the rotated generation is refused: {refusal}"
    );
    assert!(
        !refusal.contains("rotated-password"),
        "the refusal names no secret: {refusal}"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::ComputerCreated || event.data["kind"] != json!("ssh")
        }),
        "no SSH Computer is created from the untested credential generation"
    );
    assert_eq!(
        vault_row_count(&fixture.running, entry).await,
        0,
        "the Run's end removes the one-off entry it did not consume"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_ssh_computer_refuses_a_missing_credential_without_a_card() {
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_ADD_SSH_COMPUTER,
            json!({"name": "Build Box", "credential": "missing"}),
        ),
        text("no key"),
    ])
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "add build server", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let refusal = finished_call_text(&events, run, SPACE_ADD_SSH_COMPUTER);
    assert!(
        refusal.contains("no Vault entry named \"missing\" is available to you"),
        "the missing credential is refused clearly: {refusal}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ApprovalRequested),
        "the preflight refusal raises no approval card"
    );
    let computers = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        computers
            .as_array()
            .unwrap()
            .iter()
            .all(|computer| computer["kind"] != json!("ssh")),
        "no SSH Computer was created: {computers}"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_move_bot_asks_with_both_homes_and_moves_only_after_approval() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let (computer, _token) = paired_computer(&mut fixture.socket, &fixture.running).await;
    // A target set to Allow keeps one non-persistable confirmation card;
    // moving onto a Computer that still asks needs no card.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer,
            policy: neha::record::LocalExecutionPolicy::Allow,
        },
    )
    .await;
    let other = fixture.add_owned_bot().await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: other },
    )
    .await;
    let from: Id = serde_json::from_value(shown["bot"]["computer"].clone()).unwrap();
    let computers = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    let from_name = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(from))
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .unwrap_or_else(|| from.to_string());
    let expected = format!("Move Bot \"Scout\" from Computer {from_name:?} to Computer \"laptop\"");
    fixture
        .reprovide(vec![
            tool(SPACE_MOVE_BOT, json!({"bot": other, "computer": computer})),
            text("kept"),
            tool(SPACE_MOVE_BOT, json!({"bot": other, "computer": computer})),
            text("moved"),
        ])
        .await;

    // Run 1: denial leaves the Bot where it was.
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "move scout", None).await);
    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(card["tool"], SPACE_MOVE_BOT);
    assert_eq!(card["summary"], json!(expected));
    assert_eq!(card["lasting_scope"], Value::Null);
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, false, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let after_denial = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: other },
    )
    .await;
    assert_eq!(after_denial["bot"]["computer"], json!(from));

    // Run 2: approval moves the Bot's Home Computer.
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "move scout", None).await);
    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(card["summary"], json!(expected));
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let moved = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: other },
    )
    .await;
    assert_eq!(moved["bot"]["computer"], json!(computer));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_add_ssh_computer_keeps_a_persistent_vault_entry() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let server = MockSshServer::start().await;
    let entry = save_ssh_entry(&mut fixture.socket, "prod-ssh", &server).await;
    let ciphertext = stored_vault_ciphertext(&fixture.running, entry).await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Build Box", "credential": "prod-ssh"}),
            ),
            text("added"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "add prod ssh", None).await);
    let card = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        card["summary"],
        json!(format!(
            "Add SSH Computer \"Build Box\" -> tester@127.0.0.1:{} (fingerprint: {})",
            server.port(),
            server.fingerprint()
        ))
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let computers = command(&mut fixture.socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        computers
            .as_array()
            .unwrap()
            .iter()
            .any(|computer| computer["kind"] == json!("ssh")),
        "the persistent credential still creates its Computer: {computers}"
    );
    assert_eq!(
        vault_row_count(&fixture.running, entry).await,
        1,
        "a persistent Vault entry keeps its sealed row"
    );
    assert_eq!(
        stored_vault_ciphertext(&fixture.running, entry).await,
        ciphertext,
        "the persistent entry's value is unchanged"
    );
    let listed = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(
        listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == json!("prod-ssh")),
        "the persistent entry stays in the Vault: {listed}"
    );
    let events = fixture.events().await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::VaultRemoved),
        "creating from a persistent entry records no removal"
    );
    fixture.shutdown().await;
}

/// Returns the remote MCP URL plan one waiting Run recorded with its card.
fn mcp_url_plan(events: &[Event], run: Id) -> Value {
    events
        .iter()
        .find(|event| {
            event.kind == EventKind::ApprovalRequested
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(SPACE_INSTALL_MCP_URL)
        })
        .unwrap_or_else(|| panic!("run {run} recorded no remote MCP URL plan"))
        .data["mcp_url_plan"]
        .clone()
}

/// The install, server and Bot binding belong to one command, once each.
fn assert_one_mcp_install(events: &[Event]) {
    let mut commands = Vec::new();
    for kind in [
        EventKind::PluginInstalled,
        EventKind::McpServerAdded,
        EventKind::BotMcpEnabled,
    ] {
        let mut events = events.iter().filter(|event| event.kind == kind);
        commands.push(
            events
                .next()
                .expect("missing install event")
                .command
                .unwrap(),
        );
        assert!(events.next().is_none(), "duplicate {kind:?}");
    }
    assert!(commands.iter().all(|command| command == &commands[0]));
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_mcp_url_policy_stops_both_chat_paths_before_discovery() {
    let (url, log, server) = fake_mcp_server(|_| json!({"content": []})).await;
    let mut fixture = Fixture::with(
        vec![
            tool(SPACE_LIST_CAPABILITIES, json!({})),
            tool("load_tools", json!({"tools":["present_action"]})),
            tool(
                "present_action",
                json!({"target":{"kind":"plugins", "add_url":url}, "label":"Preview"}),
            ),
            tool(SPACE_INSTALL_MCP_URL, json!({"url":url})),
            text("done"),
        ],
        Some("[plugins]\nallow_custom_mcp_urls = false\n"),
        false,
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "connect", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let capabilities: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_LIST_CAPABILITIES)).unwrap();
    assert_eq!(capabilities["allow_custom_mcp_urls"], false);
    for tool in ["present_action", SPACE_INSTALL_MCP_URL] {
        let refusal = finished_call_text(&events, run, tool);
        assert!(
            refusal.contains("does not allow adding a custom MCP URL"),
            "{refusal}"
        );
    }
    assert!(log.lock().unwrap().is_empty());
    fixture.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn space_install_mcp_url_checks_domains_and_server_names_before_approval() {
    let (url, log, server) = fake_mcp_server(|_| json!({"content": []})).await;
    for (config, reason) in [
        (
            Some("[mcp]\nallowed_domains = [\"allowed.example.com\"]\n"),
            "MCP server domain",
        ),
        (None, "choose a different name"),
    ] {
        let mut fixture = Fixture::with(
            vec![
                tool(SPACE_INSTALL_MCP_URL, json!({"url":url,"name":"alpha"})),
                text("done"),
            ],
            config,
            false,
        )
        .await;
        if config.is_none() {
            add_mcp_server(&mut fixture.socket, "alpha-mcp", &url, None).await;
        }
        let before = log.lock().unwrap().len();
        let run = run_of(&submit(&mut fixture.socket, fixture.chat, "connect alpha", None).await);
        assert_eq!(
            wait_run(&mut fixture.socket, run).await["status"],
            "succeeded"
        );
        let events = fixture.events().await;
        let refusal = finished_call_text(&events, run, SPACE_INSTALL_MCP_URL);
        assert!(refusal.contains(reason), "{refusal}");
        assert!(
            !events
                .iter()
                .any(|event| event.kind == EventKind::ApprovalRequested)
        );
        assert_eq!(
            log.lock().unwrap().len(),
            before,
            "no discovery for a refused install"
        );
        fixture.shutdown().await;
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn space_install_mcp_url_survives_restart_and_installs_a_sign_in_server() {
    let (mcp_url, _authorization_server, _tokens, _forms, calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_INSTALL_MCP_URL,
            json!({"url": mcp_url, "name": "docs"}),
        ),
        text("Added."),
    ])
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "install docs", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(approval["tool"], SPACE_INSTALL_MCP_URL);
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "the remote MCP install is always a one-shot card"
    );
    let approval_id = id_of(&approval["approval"]);
    let events = fixture.events().await;
    let plan = mcp_url_plan(&events, run);
    assert_eq!(plan["url"].as_str(), Some(mcp_url.as_str()));
    assert_eq!(plan["name"], json!("docs"));
    assert_eq!(plan["auth_required"], json!(true));
    assert_eq!(plan["digest"].as_str().unwrap().len(), 64);
    assert_eq!(plan["bot_id"], json!(fixture.bot));
    assert!(plan.get("existing_plugin").is_none());
    assert!(
        !events.iter().any(|event| matches!(
            event.kind,
            EventKind::PluginInstalled | EventKind::McpServerAdded | EventKind::BotMcpEnabled
        )),
        "nothing installs or binds before the User allows the card"
    );
    let probed = calls.load(Ordering::SeqCst);

    let mut fixture = fixture.restart().await;
    let restored = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(restored["approval"], json!(approval_id));
    assert_eq!(mcp_url_plan(&fixture.events().await, run), plan);
    decide_approval(&mut fixture.socket, approval_id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );

    assert_eq!(
        calls.load(Ordering::SeqCst),
        probed,
        "the approved install repeats no network probe"
    );
    let events = fixture.events().await;
    assert_one_mcp_install(&events);
    let output: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_INSTALL_MCP_URL)).unwrap();
    assert_eq!(output["name"], json!("docs"));
    assert_eq!(output["url"].as_str(), Some(mcp_url.as_str()));
    assert_eq!(output["bot_id"], json!(fixture.bot));
    assert_eq!(output["already_installed"], json!(false));
    assert_eq!(output["enabled_for_bot"], json!(true));
    assert_eq!(
        output["needs_connection"],
        json!(true),
        "a sign-in server reports that it still needs its OAuth connection"
    );
    let listed = command(&mut fixture.socket, Id::new(), CommandCall::PluginList).await;
    assert_eq!(listed[0]["plugin"], output["plugin_id"]);
    assert_eq!(listed[0]["digest"], plan["digest"]);
    assert_eq!(listed[0]["servers"][0]["server"], output["server_id"]);

    fixture.shutdown().await;
    mcp_task.abort();
    as_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn space_install_mcp_url_repeats_read_only_for_the_same_normalized_url() {
    let (url, log, server_task) = fake_mcp_server(|_| json!({"content": []})).await;
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_INSTALL_MCP_URL,
            json!({"url": url.clone(), "name": "docs"}),
        ),
        tool(SPACE_INSTALL_MCP_URL, json!({"url": format!("{url}/")})),
        text("done"),
    ])
    .await;
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "install docs twice",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let probed = log.lock().unwrap().len();
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );

    assert_eq!(
        log.lock().unwrap().len(),
        probed,
        "the repeat uses the installed Plugin without another probe"
    );
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
            })
            .count(),
        1,
        "the same normalized URL raises no second card"
    );
    assert_one_mcp_install(&events);
    let outputs: Vec<Value> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(SPACE_INSTALL_MCP_URL)
        })
        .map(|event| serde_json::from_str(event.data["output"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0]["already_installed"], json!(false));
    assert_eq!(outputs[1]["already_installed"], json!(true));
    assert_eq!(outputs[1]["enabled_for_bot"], json!(true));
    assert_eq!(outputs[1]["name"], json!("docs"));

    fixture.shutdown().await;
    server_task.abort();
}

/// Previews and installs one remote MCP URL through the Admin commands.
async fn install_url_plugin(socket: &mut Socket, url: &str, name: &str) -> (Id, Id) {
    let preview = command(
        socket,
        Id::new(),
        CommandCall::PluginPreviewUrl(neha::plugin::UrlPreviewRequest {
            url: url.to_owned(),
            name: Some(name.to_owned()),
            version: None,
            description: None,
            homepage: None,
            headers: BTreeMap::new(),
            auth_required: None,
            from_public_directory: false,
            directory_query: None,
        }),
    )
    .await;
    let plugin: neha::plugin::UrlPluginInput =
        serde_json::from_value(preview["plugin"].clone()).expect("a previewed URL Plugin");
    let digest = preview["package"]["digest"]
        .as_str()
        .expect("a previewed URL digest")
        .to_owned();
    let installed = command(
        socket,
        Id::new(),
        CommandCall::PluginInstallUrl(neha::plugin::UrlInstallRequest {
            plugin,
            expected_digest: digest,
            expected_installed_digest: None,
        }),
    )
    .await;
    (
        id_of(&installed["plugin"]),
        id_of(&installed["servers"][0]["server"]),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn space_install_mcp_url_refuses_an_installed_plugin_disabled_in_the_space() {
    let (url, log, server_task) = fake_mcp_server(|_| json!({"content": []})).await;
    let mut fixture = Fixture::new(vec![
        tool(
            SPACE_INSTALL_MCP_URL,
            json!({"url": url.clone(), "name": "docs"}),
        ),
        text("done"),
    ])
    .await;
    let (plugin, server) = install_url_plugin(&mut fixture.socket, &url, "docs").await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PluginDisable { plugin },
    )
    .await;
    let probed = log.lock().unwrap().len();
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "install docs", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let refusal = finished_call_text(&events, run, SPACE_INSTALL_MCP_URL);
    assert!(
        refusal.contains("disabled in this Space"),
        "the disabled Plugin is refused instead of re-enabled: {refusal}"
    );
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        }),
        "a disabled Plugin raises no install card"
    );
    assert_eq!(
        log.lock().unwrap().len(),
        probed,
        "a disabled Plugin is refused before any network probe"
    );
    let listed = command(&mut fixture.socket, Id::new(), CommandCall::PluginList).await;
    assert_eq!(listed[0]["plugin"], json!(plugin));
    assert_eq!(
        listed[0]["enabled"],
        json!(false),
        "the refusal leaves the Plugin disabled"
    );
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let bot = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(fixture.bot))
        .expect("the default Bot");
    assert!(
        !bot["mcps"].as_array().unwrap().contains(&json!(server)),
        "the refusal adds no Bot binding: {bot}"
    );

    fixture.shutdown().await;
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn space_install_mcp_url_binds_an_installed_plugin_to_another_owned_bot_without_reinstalling()
{
    let (url, log, server_task) = fake_mcp_server(|_| json!({"content": []})).await;
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let (plugin, server) = install_url_plugin(&mut fixture.socket, &url, "docs").await;
    // Keep the caller unbound: a bound Bot discovers its tools on Run startup.
    let listed = command(&mut fixture.socket, Id::new(), CommandCall::PluginList).await;
    let digest = listed[0]["digest"].clone();
    let bot_b = fixture.add_owned_bot().await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_INSTALL_MCP_URL,
                json!({"url": url.clone(), "bot": bot_b}),
            ),
            text("done"),
        ])
        .await;
    let before = fixture.events().await.len();
    let probed = log.lock().unwrap().len();
    let run = run_of(
        &submit(
            &mut fixture.socket,
            fixture.chat,
            "add docs to the other bot",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(approval["tool"], SPACE_INSTALL_MCP_URL);
    assert_eq!(approval["lasting_scope"], Value::Null);
    let plan = mcp_url_plan(&fixture.events().await, run);
    assert_eq!(plan["existing_plugin"], json!(plugin));
    assert_eq!(plan["bot_id"], json!(bot_b));
    assert_eq!(plan["digest"], digest);
    assert_eq!(
        log.lock().unwrap().len(),
        probed,
        "binding an installed Plugin probes nothing before the card"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        true,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(
        log.lock().unwrap().len(),
        probed,
        "the bind-only approval probes nothing"
    );
    let events = fixture.events().await;
    assert!(!events[before..].iter().any(|event| matches!(
        event.kind,
        EventKind::PluginInstalled | EventKind::McpServerAdded
    )));
    let output: Value =
        serde_json::from_str(&action_output(&events, run, SPACE_INSTALL_MCP_URL)).unwrap();
    assert_eq!(output["already_installed"], json!(true));
    assert_eq!(output["enabled_for_bot"], json!(true));
    assert_eq!(output["plugin_id"], json!(plugin));
    assert_eq!(output["server_id"], json!(server));
    assert_eq!(output["bot_id"], json!(bot_b));
    assert_eq!(output["needs_connection"], json!(false));
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    for bot_id in [fixture.bot, bot_b] {
        let bot = bots
            .as_array()
            .unwrap()
            .iter()
            .find(|bot| bot["id"] == json!(bot_id))
            .expect("an owned Bot");
        assert_eq!(
            bot["mcps"].as_array().unwrap().contains(&json!(server)),
            bot_id == bot_b
        );
    }

    fixture.shutdown().await;
    server_task.abort();
}
