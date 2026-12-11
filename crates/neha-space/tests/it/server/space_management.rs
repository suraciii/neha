//! Opt-in Space management tools through the real service and a scripted Provider.

use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{ApprovalMode, Event, EventKind};
use neha::seq::Seq;
use neha::surface::CommandCall;
use neha_loop::tools::{
    SPACE_CREATE_BOT, SPACE_CREATE_GROUP, SPACE_DELETE_BOT, SPACE_LIST_BOTS,
    SPACE_LIST_CAPABILITIES, SPACE_LIST_COMPUTERS, SPACE_LIST_GROUPS, SPACE_MANAGEMENT_NAMES,
    SPACE_UPDATE_BOT,
};
use serde_json::{Value, json};

use super::*;

use neha::surface::{GroupCreate, MessageSend};

struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    bot: Id,
    chat: Id,
    provider_task: tokio::task::JoinHandle<()>,
    gates: Vec<Gate>,
    recorded: Arc<Mutex<Vec<Value>>>,
}

impl Fixture {
    async fn new(script: Vec<ScriptedReply>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let running = crate::start(test_home(directory.path()), 0).await.unwrap();
        let invite = String::new();
        let (mut socket, _token) = admin(&running, &invite).await;
        let (base, provider_task, gates, recorded) = gated_provider(script).await;
        command(&mut socket, Id::new(), provider_add(base)).await;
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

    async fn set_manage(&mut self, manage_bots: bool) {
        command(
            &mut self.socket,
            Id::new(),
            CommandCall::BotUpdate(neha::surface::BotUpdate {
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
                model: None,
                thinking: None,
                reset_model: false,
                reset_thinking: false,
                response_mode: None,
                manage_bots: Some(manage_bots),

                instructions: None,
                clear_instructions: false,
                computer: None,
            }),
        )
        .await;
    }

    async fn reprovide(&mut self, script: Vec<ScriptedReply>) {
        self.provider_task.abort();
        let (base, provider_task, gates, recorded) = gated_provider(script).await;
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
                manage_bots: None,

                instructions: None,
                clear_instructions: false,
                computer: None,
            }),
        )
        .await;
        self.provider_task = provider_task;
        self.gates = gates;
        self.recorded = recorded;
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
        for request in requests.iter() {
            let names = requested_tool_names(request);
            for name in SPACE_MANAGEMENT_NAMES {
                assert!(
                    names.iter().any(|offered| offered == name),
                    "{name} was not offered"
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
    assert_eq!(bot["manage_bots"], true);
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
    assert!(action_output(&events, run, SPACE_LIST_CAPABILITIES).contains("models"));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_with_management_off_gets_no_tools_and_a_forged_call_is_refused() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"Not offered"})),
        text("done"),
    ])
    .await;
    fixture.set_manage(false).await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make one", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let request = fixture.recorded.lock().unwrap()[0].clone();
    assert!(
        !requested_tool_names(&request)
            .iter()
            .any(|name| name.starts_with("space_"))
    );
    assert!(
        !request["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Space management:")
    );
    let events = fixture.events().await;
    assert!(action_output(&events, run, SPACE_CREATE_BOT).contains("not offered"));
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ApprovalRequested)
    );
    assert_eq!(fixture.bot_count().await, 1);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_member_never_gets_the_owners_management_tools() {
    let mut fixture = Fixture::new(vec![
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
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&fixture.running, token).await;
    let opened = command(
        &mut member,
        Id::new(),
        CommandCall::ChatOpen { bot: fixture.bot },
    )
    .await;
    let chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let run = run_of(&submit(&mut member, chat, "make one", None).await);
    assert_eq!(wait_run(&mut member, run).await["status"], "succeeded");
    let request = fixture.recorded.lock().unwrap()[0].clone();
    assert!(
        !requested_tool_names(&request)
            .iter()
            .any(|name| name.starts_with("space_"))
    );
    assert!(action_output(&fixture.events().await, run, SPACE_CREATE_BOT).contains("not offered"));
    member.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_create_writes_the_bot_and_chat_once_with_management_off() {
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
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn denying_create_writes_no_bot_and_continues_the_run() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"Refused"})),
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
    decide_approval(&mut fixture.socket, id, false, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(fixture.bot_count().await, 1);
    assert_eq!(
        fixture
            .events()
            .await
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        1
    );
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
    // The owner takes the capability away while the card waits.
    fixture.set_manage(false).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;

    // The Model sees a failed action; no management event is written.
    let finished = wait_run(&mut fixture.socket, run).await;
    assert_ne!(finished["status"], "failed", "the Run itself still ends");
    assert_eq!(fixture.bot_count().await, 1);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated)
            .count(),
        1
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

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_member_name_never_reaches_the_run() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let (eve_bot, eve_bot_name) = {
        let state = fixture.running.test_fields().state.read().unwrap();
        let bot = state
            .bots
            .values()
            .find(|bot| bot.owner == eve)
            .expect("the member received an initial Bot");
        (bot.id, bot.name.clone())
    };
    fixture
        .reprovide(vec![
            tool(
                SPACE_CREATE_GROUP,
                json!({"name":"Not mine","bots":[eve_bot]}),
            ),
            text("done"),
        ])
        .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_GROUP,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make a group", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert!(
        !approval["summary"]
            .as_str()
            .unwrap()
            .contains(&eve_bot_name),
        "the card names no Bot the acting User cannot use"
    );
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    let _ = wait_run(&mut fixture.socket, run).await;
    let events = fixture.events().await;
    let event = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["run"] == json!(run)
                && event.data["tool"] == json!(SPACE_CREATE_GROUP)
        })
        .expect("the refused action is recorded");
    let text = format!(
        "{} {}",
        event.data["output"].as_str().unwrap_or_default(),
        event.data["error"].as_str().unwrap_or_default()
    );
    assert!(
        !text.contains(&eve_bot_name),
        "the refusal names no Bot: {text}"
    );
    assert!(
        !text.contains("cannot use"),
        "the refusal is generic: {text}"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn always_allow_covers_a_later_create_without_another_card() {
    let mut fixture = Fixture::new(vec![
        tool(SPACE_CREATE_BOT, json!({"name":"First"})),
        tool(SPACE_CREATE_BOT, json!({"name":"Second"})),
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
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "make two", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, true).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(fixture.bot_count().await, 3);
    let events = fixture.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalRequested)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RuleAdded)
            .count(),
        2,
        "the seeded Ask rule and the derived Allow rule"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_asks_once_and_the_server_refuses_a_lasting_answer() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let (other, _chat, _computer) = hosted_bot(&mut fixture.socket).await;
    fixture
        .reprovide(vec![
            tool(SPACE_DELETE_BOT, json!({"bot":other})),
            text("done"),
        ])
        .await;
    let refused_rule = try_command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot: fixture.bot,
            effect: neha::record::RuleEffect::Allow,
            tool: SPACE_DELETE_BOT.to_owned(),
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
        refused_rule.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument
    );
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "delete it", None).await);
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
    assert_eq!(fixture.bot_count().await, 1);
    assert!(
        !fixture
            .events()
            .await
            .iter()
            .any(|event| event.kind == EventKind::RuleAdded)
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_cannot_delete_itself() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    fixture
        .reprovide(vec![
            tool(SPACE_DELETE_BOT, json!({"bot":fixture.bot})),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "delete yourself", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    assert!(!events.iter().any(|event| {
        event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
    }));
    assert!(action_output(&events, run, SPACE_DELETE_BOT).contains("cannot delete"));
    assert_eq!(fixture.bot_count().await, 1);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_local_run_also_waits_for_management_approval() {
    let (_directory, running, invite) = running().await;
    let (mut local, _recorded, _gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            tool(SPACE_CREATE_BOT, json!({"name":"Local created"})),
            text("done"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            picture: None,
            bot: local.bot,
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
            manage_bots: Some(true),

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "make one", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    let bots = command(&mut local.socket, Id::new(), CommandCall::BotList).await;
    assert!(
        bots.as_array()
            .unwrap()
            .iter()
            .any(|bot| bot["name"] == "Local created")
    );
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    local.provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_model_or_thinking_has_no_lasting_scope() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot":fixture.bot,"thinking":"high"}),
            ),
            text("done"),
        ])
        .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_UPDATE_BOT,
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "think harder", None).await);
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
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument
    );
    decide_approval(&mut fixture.socket, id, false, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_instructions_has_no_lasting_scope() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot": fixture.bot, "instructions": "Keep answers short."}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "be brief", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "instructions always ask once"
    );
    assert!(
        approval["summary"]
            .as_str()
            .unwrap()
            .contains("Keep answers short."),
        "the card names the instructions: {approval}"
    );
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, true, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(bots[0]["instructions"], "Keep answers short.");

    fixture
        .reprovide(vec![tool(SPACE_LIST_BOTS, json!({})), text("done")])
        .await;
    let list_run = run_of(&submit(&mut fixture.socket, fixture.chat, "list the Bots", None).await);
    assert_eq!(
        wait_run(&mut fixture.socket, list_run).await["status"],
        "succeeded"
    );
    let events = fixture.events().await;
    let listed = action_output(&events, list_run, SPACE_LIST_BOTS);
    assert!(listed.contains("Keep answers short."), "{listed}");
    assert!(!listed.contains("owner_rules"), "{listed}");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn denying_an_instruction_change_writes_nothing() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    fixture
        .reprovide(vec![
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot": fixture.bot, "instructions": "Keep answers short."}),
            ),
            text("done"),
        ])
        .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "be brief", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut fixture.socket, id, false, false).await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    assert!(
        !fixture
            .events()
            .await
            .iter()
            .any(|event| event.kind == EventKind::BotUpdated
                && (event.data.get("instructions").is_some()
                    || event.data.get("clear_instructions").is_some())),
        "a denied change writes no update"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_group_writer_cannot_answer_a_management_approval() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let session = join(&fixture.running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&fixture.running, token).await;
    let created = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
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
            tool(SPACE_CREATE_GROUP, json!({"name":"From Group"})),
            text("done"),
        ])
        .await;
    command(
        &mut fixture.socket,
        Id::new(),
        add_rule(
            fixture.bot,
            neha::record::RuleEffect::Ask,
            SPACE_CREATE_GROUP,
            None,
            None,
        ),
    )
    .await;
    let queued = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: "make a Group".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        }),
    )
    .await;
    let run = run_of(&queued);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    let id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    // The card tells a Group writer who cannot answer it the truth.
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
        .expect("the member reads the card");
    assert_eq!(card["can_answer"], false);
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id,
            allow: true,
            lasting: false,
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
async fn never_ask_skips_an_attended_routine_write() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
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
            tool(SPACE_CREATE_BOT, json!({"name": "Direct"})),
            text("done"),
        ])
        .await;

    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "tighten it", None).await);
    let finished = wait_run(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(
        fixture
            .events()
            .await
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalRequested)
            .count(),
        0,
        "an attended boundary write runs in never-ask mode"
    );
    assert_eq!(fixture.bot_count().await, 2);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_an_attended_boundary_write() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let bot = fixture.bot;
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
            tool(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "instructions": "Answer briefly."}),
            ),
            text("done"),
        ])
        .await;

    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "tighten it", None).await);
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(approval["reason"], "space_management");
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
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attended_everyday_management_runs_without_a_card() {
    let mut fixture = Fixture::new(vec![text("unused")]).await;
    let bot = fixture.bot;
    // The script names the Bot the fixture made.
    fixture
        .reprovide(vec![
            tool(SPACE_CREATE_BOT, json!({"name": "Direct"})),
            tool(SPACE_CREATE_GROUP, json!({"name": "Direct group"})),
            tool(SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Renamed"})),
            text("done"),
        ])
        .await;

    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "organize", None).await);
    let finished = wait_run(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(
        last_message(&mut fixture.socket, fixture.chat).await["text"],
        "done"
    );
    assert_eq!(fixture.bot_count().await, 2);
    assert_eq!(
        fixture
            .events()
            .await
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalRequested)
            .count(),
        0,
        "attended everyday organization asks nothing"
    );
    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    assert!(
        bots.as_array()
            .unwrap()
            .iter()
            .any(|bot| bot["name"] == "Renamed")
    );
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

/// Minimal prompts never skips a SpaceManagement write in a Group. The owner
/// is in the room, but a Group is not the private Chat where a routine card
/// may be skipped; the write still asks.
#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_group_space_management_write() {
    let mut fixture = Fixture::new(vec![]).await;
    fixture.set_manage(true).await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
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
    // A bot member the acting User does not own is a routine management write
    // that Minimal prompts used to skip; under the fix a Group keeps its card.
    fixture
        .reprovide(vec![
            tool(
                neha_loop::tools::SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": Id::new()}}),
            ),
            text("done"),
        ])
        .await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(
        &command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "make Researcher".to_owned(),
                file: None,
                cwd: None,
                cwd_writable: None,
                mentions: vec![fixture.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await,
    );
    let approval = approval_for_run(&mut fixture.socket, run).await;
    assert_eq!(
        approval["reason"], "space_management",
        "a Group keeps the management card under Minimal prompts"
    );
    assert!(
        approval["summary"].as_str().unwrap().contains("Work"),
        "the card names the Group it changes: {approval}"
    );
    decide_approval(
        &mut fixture.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    fixture.shutdown().await;
}

/// A routine management write runs without a card only in an attended private
/// Chat. In a Group the same `space_create_bot` write raises its card even
/// though the acting User owns the Bot and started the Run.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_raises_the_routine_create_bot_card() {
    let mut fixture = Fixture::new(vec![]).await;
    fixture.set_manage(true).await;
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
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
                cwd: None,
                cwd_writable: None,
                mentions: vec![fixture.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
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

/// A tainted Group Run's management card keeps the management kind, so only
/// the acting User or the Bot's owner answers it; a Post member is refused by
/// the command, by the list hint, and by the push audience (the record layer
/// and the audience layer have their own tests).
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
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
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
