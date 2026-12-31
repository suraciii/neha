//! Cross-container structured tracking writes from a 1:1 Chat: D4=A gates,
//! RAR one-time cards, execution rechecks, and double-sided provenance.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    ApprovalMode, ApprovalReason, Author, Caution, EventDraft, EventKind, RunOrigin, RunStatus,
    TaskState,
};
use neha::surface::{CommandCall, MessageSend};
use neha_loop::tools::{
    CanvasEditCall, MemoryCall, SelfContainerCall, SelfCreateTaskArguments, TaskCall,
};
use neha_loop::{Authorization, RecordedCall as LoopCall};
use neha_record::state::{ApprovalView, CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED, RunView};
use serde_json::{Value, json};

use super::super::fixtures::TestSpace;
use super::test_support::{account, review_recorder, run_log_for, vault_recorder};

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

struct WriteSpace {
    space: TestSpace,
    owner: Id,
    bob: Id,
    computer: Id,
    specialist: Id,
    primary: Id,
    specialist_chat: Id,
    primary_chat: Id,
    bob_chat: Id,
    specialist_run: Id,
    primary_run: Id,
    bob_run: Id,
    solo_group: Id,
    solo_thread: Id,
    solo_task: Id,
    shared_group: Id,
    shared_thread: Id,
    shared_task: Id,
    shared_task_thread: Id,
    shared_board: Id,
    archived_group: Id,
}

async fn seed(live_runs: bool) -> WriteSpace {
    let space = if live_runs {
        TestSpace::builder().live_runs().open().await
    } else {
        TestSpace::open().await
    };
    let owner = Id::new();
    let bob = Id::new();
    let computer = Id::new();
    let specialist = Id::new();
    let primary = Id::new();
    let specialist_chat = Id::new();
    let primary_chat = Id::new();
    let bob_chat = Id::new();
    let specialist_run = Id::new();
    let primary_run = Id::new();
    let bob_run = Id::new();
    let specialist_trigger = Id::new();
    let primary_trigger = Id::new();
    let bob_trigger = Id::new();
    let solo_group = Id::new();
    let solo_thread = Id::new();
    let solo_task = Id::new();
    let solo_task_thread = Id::new();
    let shared_group = Id::new();
    let shared_thread = Id::new();
    let shared_task = Id::new();
    let shared_task_thread = Id::new();
    let shared_board = Id::new();
    let shared_board_thread = Id::new();
    let archived_group = Id::new();
    let task_seed_state = if live_runs { "draft" } else { "ready" };
    let mut drafts = vec![
        draft(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        draft(
            EventKind::UserJoined,
            Author::User(bob),
            json!({"display_name": "Bob", "is_admin": false}),
        ),
        draft(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
                "space": true,
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": specialist,
                "owner": owner,
                "name": "Dev",
                "computer": computer,
                "chat": specialist_chat,
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": primary,
                "owner": owner,
                "name": "Neha",
                "computer": computer,
                "chat": primary_chat,
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": specialist_chat, "owner": owner, "bot": specialist}),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": primary_chat, "owner": owner, "bot": primary}),
        ),
        draft(
            EventKind::BotAccessChanged,
            Author::User(owner),
            json!({
                "bot": specialist,
                "access": {"kind": "named", "users": [bob]},
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(bob),
            json!({"chat": bob_chat, "owner": bob, "bot": specialist}),
        ),
        // Solo Group with one untracked Thread and a Canvas.
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": solo_group, "owner": owner, "name": "solo-dev"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": solo_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupCanvasSaved,
            Author::User(owner),
            json!({
                "group": solo_group,
                "revision": 1,
                "content": "# Solo Canvas\n",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": solo_thread,
                "chat": solo_group,
                "text": "untracked solo topic",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": solo_task_thread,
                "chat": solo_group,
                "text": "solo task root",
            }),
        ),
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": solo_task,
                "group": solo_group,
                "root_message": solo_task_thread,
                "owner": owner,
                "title": "Solo task",
                "state": task_seed_state,
                "assignee": specialist,
            }),
        )
        .at_version(2),
        // Shared Group (Owner + Bob + Bot) with an untracked Thread, a Task,
        // and a Canvas.
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": shared_group, "owner": owner, "name": "team-dev"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": shared_group,
                "principal": {"kind": "user", "id": bob},
                "role": "read",
            }),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": shared_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupCanvasSaved,
            Author::User(owner),
            json!({
                "group": shared_group,
                "revision": 1,
                "content": "# Shared Canvas\n",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": shared_thread,
                "chat": shared_group,
                "text": "untracked shared topic",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": shared_task_thread,
                "chat": shared_group,
                "text": "shared task root",
            }),
        ),
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": shared_task,
                "group": shared_group,
                "root_message": shared_task_thread,
                "owner": owner,
                "title": "Ship shared API",
                "state": task_seed_state,
                "assignee": specialist,
            }),
        )
        .at_version(2),
        // Shared standalone Board (Owner + Bob + Bot).
        draft(
            EventKind::BoardCreated,
            Author::User(owner),
            json!({
                "board": shared_board,
                "owner": owner,
                "name": "Q1",
                "claimants": [specialist],
                "tags": [],
                "standalone": true,
            }),
        ),
        draft(
            EventKind::BoardGrantSet,
            Author::User(owner),
            json!({
                "board": shared_board,
                "principal": {"kind": "user", "id": bob},
                "role": "read",
            }),
        ),
        draft(
            EventKind::BoardGrantSet,
            Author::User(owner),
            json!({
                "board": shared_board,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::BoardCanvasSaved,
            Author::User(owner),
            json!({
                "board": shared_board,
                "revision": 1,
                "content": "# Board Canvas\n",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": shared_board_thread,
                "chat": shared_board,
                "text": "untracked board topic",
            }),
        ),
        // Archived Group.
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": archived_group, "owner": owner, "name": "old-project"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": archived_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupArchived,
            Author::User(owner),
            json!({"group": archived_group, "archived": true}),
        ),
    ];
    if !live_runs {
        for (trigger, chat, bot, acting, run) in [
            (
                specialist_trigger,
                specialist_chat,
                specialist,
                owner,
                specialist_run,
            ),
            (primary_trigger, primary_chat, primary, owner, primary_run),
            (bob_trigger, bob_chat, specialist, bob, bob_run),
        ] {
            drafts.push(draft(
                EventKind::MessageAdded,
                Author::User(acting),
                json!({
                    "message": trigger,
                    "chat": chat,
                    "text": "please track the topics",
                }),
            ));
            drafts.push(
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": trigger,
                    }),
                )
                .acting(acting),
            );
            drafts.push(
                draft(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": trigger,
                    }),
                )
                .acting(acting),
            );
        }
    }
    space
        .record(Id::new(), "cross-container-write-seed", drafts, json!({}))
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.primary_bots.insert(owner, primary);
        if !live_runs {
            for run in [specialist_run, primary_run, bob_run] {
                state.runs.get_mut(&run).unwrap().origin_attended = true;
            }
        }
    }
    WriteSpace {
        space,
        owner,
        bob,
        computer,
        specialist,
        primary,
        specialist_chat,
        primary_chat,
        bob_chat,
        specialist_run,
        primary_run,
        bob_run,
        solo_group,
        solo_thread,
        solo_task,
        shared_group,
        shared_thread,
        shared_task,
        shared_task_thread,
        shared_board,
        archived_group,
    }
}

fn test_session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

fn owner_account(owner: Id) -> crate::identity::Account {
    let mut account = account(true);
    account.id = owner;
    account
}

async fn configure_model(space: &TestSpace, bot: Id, base_url: &str) -> Id {
    let provider_id = Id::new();
    let model_id = Id::new();
    let provider: neha_record::state::ProviderView = serde_json::from_value(json!({
        "id": provider_id,
        "protocol": "chat_completions",
        "base_url": base_url,
        "enabled": true,
        "owner": null,
        "scope": neha::usage::ProviderScope::Space,
    }))
    .expect("a Provider view");
    let model: neha_record::state::ModelView = serde_json::from_value(json!({
        "id": model_id,
        "provider": provider_id,
        "name": "atlas",
        "context_limit": 128_000,
        "max_output": 8_192,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "scope": neha::usage::ProviderScope::Space,
        "is_default": true,
    }))
    .expect("a Model view");
    space
        .plane
        .secrets
        .store_provider_key(provider_id, "sk-test")
        .await
        .expect("the Provider key");
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.insert(provider_id, provider);
        state.models.insert(model_id, model);
        state.bots.get_mut(&bot).unwrap().model = Some(model_id);
    }
    model_id
}

enum ModelTurn {
    Tool(&'static str, Value),
    Text(&'static str),
}

/// A loopback Chat Completions Provider that answers each step from the
/// request body.
async fn turn_provider(
    turn: impl Fn(usize, &Value) -> ModelTurn + Send + Sync + 'static,
) -> (
    String,
    Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use axum::{Json, Router};

    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let turn = Arc::new(turn);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = Arc::clone(&seen);
            let turn = Arc::clone(&turn);
            async move {
                seen.lock().unwrap().push(body.clone());
                let step = body["messages"]
                    .as_array()
                    .map(|messages| {
                        messages
                            .iter()
                            .filter(|message| message["role"] == "tool")
                            .count()
                    })
                    .unwrap_or(0);
                let (delta, finish) = match turn(step, &body) {
                    ModelTurn::Tool(name, arguments) => (
                        json!({
                            "tool_calls": [{
                                "index": 0,
                                "id": format!("call-{step}"),
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": arguments.to_string(),
                                },
                            }]
                        }),
                        "tool_calls",
                    ),
                    ModelTurn::Text(text) => (json!({"content": text}), "stop"),
                };
                let chunk = json!({"choices": [{"delta": delta, "finish_reason": finish}]});
                let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .expect("a model response")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), requests, task)
}

/// A loopback Provider for Auto review calls.
async fn review_provider(
    reply: &'static str,
    status: u16,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use axum::{Json, Router};

    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if status != 0 && status != 200 {
                    let code = axum::http::StatusCode::from_u16(status)
                        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
                    return Response::builder()
                        .status(code)
                        .body(Body::from("review provider failed"))
                        .expect("a failed response");
                }
                let body = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"content": reply}}]})
                );
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .expect("a review response")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), requests, task)
}

fn last_tool_result(body: &Value) -> Option<Value> {
    let messages = body["messages"].as_array()?;
    let content = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")?["content"]
        .as_str()?;
    let parsed: Value = serde_json::from_str(content).ok()?;
    match parsed {
        Value::String(inner) => serde_json::from_str(&inner).ok(),
        other => Some(other),
    }
}

async fn send_message(space: &TestSpace, owner: Id, chat: Id, text: &str) -> Id {
    let deps = space.deps().clone();
    let outcome = crate::commands::execute(
        &space.context(),
        &owner_account(owner),
        &test_session(),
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
            in_flight_mode: Some(neha::record::InFlightMode::Queue),
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .expect("the Message is accepted");
    for bot in &outcome.queued {
        deps.plane.runs.enqueue_deps(&deps, *bot);
    }
    if let Some(run) = outcome.result["run"].as_str() {
        return run.parse().expect("a Run id");
    }
    serde_json::from_value(outcome.result["targets"][0]["run"].clone()).expect("a Run identifier")
}

async fn decide(
    space: &TestSpace,
    owner: Id,
    approval: Id,
    allow: bool,
    lasting: bool,
) -> Result<crate::commands::Outcome, crate::error::ApiError> {
    let deps = space.deps().clone();
    let outcome = crate::commands::execute(
        &space.context(),
        &owner_account(owner),
        &test_session(),
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting,
            outgoing_draft: None,
        },
    )
    .await;
    if let Ok(ref outcome) = outcome {
        for bot in &outcome.queued {
            deps.plane.runs.enqueue_deps(&deps, *bot);
        }
    }
    outcome
}

async fn wait_for_run(space: &TestSpace, run: Id, done: impl Fn(&RunView) -> bool) -> RunView {
    let outcome = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let hot = space.plane.state.read().unwrap().runs.get(&run).cloned();
            if let Some(view) = hot
                && done(&view)
            {
                return view;
            }
            if let Some(view) = space
                .plane
                .store
                .reader()
                .run_by_id(run)
                .await
                .ok()
                .flatten()
                && done(&view)
            {
                return view;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    match outcome {
        Ok(view) => view,
        Err(_) => {
            let current = space
                .plane
                .store
                .reader()
                .run_by_id(run)
                .await
                .ok()
                .flatten();
            let hot = space.plane.state.read().unwrap().runs.get(&run).cloned();
            panic!("the Run reached the expected state: sql={current:?} hot={hot:?}")
        }
    }
}

async fn wait_approval(space: &TestSpace, run: Id) -> ApprovalView {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(approvals) = space.plane.store.reader().approvals_for_run(run).await
                && let Some(approval) = approvals.into_iter().next()
            {
                return approval;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Run records its approval card")
}

fn bare_model() -> crate::commands::bot_ports::BareModelClient {
    crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    )
}

fn review_redactor<'a>(
    space: &'a TestSpace,
    computer: Id,
    bot: Id,
    owner: Id,
    run: Id,
) -> crate::commands::runs::VaultReasoningRedactor<'a> {
    crate::commands::runs::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    )
}

fn board_write<'a>(space: &'a TestSpace) -> crate::commands::BoardWrite<'a> {
    crate::commands::BoardWrite {
        store: space.plane.store.as_ref(),
        state: &space.plane.state,
        groups: space.plane.locks.groups(),
        runs: &space.plane.runs,
        plane: &space.plane,
    }
}

fn board_run(bot: Id, run: Id, acting: Id) -> crate::commands::BoardRun {
    crate::commands::BoardRun { bot, run, acting }
}

fn loop_call(id: &str, tool: &str, arguments: Value) -> LoopCall {
    LoopCall {
        call: id.to_owned(),
        tool: tool.to_owned(),
        server: None,
        tool_name: None,
        arguments,
        refused: None,
    }
}

fn run_log_for_chat<'a>(
    space: &'a TestSpace,
    owner: Id,
    bot: Id,
    chat: Id,
    run: Id,
) -> neha_bot::run::RunLog<'a> {
    let deps = space.deps();
    let bot_name = space.plane.state.read().unwrap().bots[&bot].name.clone();
    neha_bot::run::RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: neha_record::state::AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        },
        cards: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: neha_bot::run::PromptParts {
            bot_name,
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: std::collections::HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    }
}

async fn all_events(space: &TestSpace) -> Vec<neha::record::Event> {
    space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 20_000)
        .await
        .unwrap()
        .events
}

async fn make_shared(space: &TestSpace, owner: Id, bob: Id, group: Id) {
    space
        .record(
            Id::new(),
            "make-shared",
            vec![draft(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "user", "id": bob},
                    "role": "read",
                }),
            )],
            json!({}),
        )
        .await;
}

async fn offered(
    space: &TestSpace,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
) -> neha_bot::run::OfferedTools {
    super::super::offered_tools(
        &space.plane.state,
        space.plane.store.backend(),
        crate::config::SecurityPolicy::default(),
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        Some(&space.plane.mcp_tools),
        &space.plane.secrets,
        bot,
        acting,
        false,
        space.plane.solo_local(),
        neha_bot::run::ScreenOffer::NONE,
        Some(chat),
        Some(run),
        None,
        None,
        0,
        false,
    )
    .await
}

#[derive(Clone, Copy, Debug)]
enum WriteTool {
    CreateTask,
    Attach,
    SetState,
    CanvasEdit,
}

const ALL_WRITE_TOOLS: [WriteTool; 4] = [
    WriteTool::CreateTask,
    WriteTool::Attach,
    WriteTool::SetState,
    WriteTool::CanvasEdit,
];

fn shared_call(fx: &WriteSpace, tool: WriteTool) -> LoopCall {
    match tool {
        WriteTool::CreateTask => loop_call(
            "call-create",
            neha_loop::tools::CREATE_TASK,
            json!({
                "group": fx.shared_group,
                "title": "Shared task",
                "text": "Body for shared",
                "state": "draft",
            }),
        ),
        WriteTool::Attach => loop_call(
            "call-attach",
            neha_loop::tools::TASK_ATTACH,
            json!({
                "group": fx.shared_group,
                "thread": fx.shared_thread,
                "title": "Track shared",
                "state": "draft",
            }),
        ),
        WriteTool::SetState => loop_call(
            "call-state",
            neha_loop::tools::TASK_SET_STATE,
            json!({
                "group": fx.shared_group,
                "task": fx.shared_task,
                "state": "blocked",
                "reason": "waiting on API",
            }),
        ),
        WriteTool::CanvasEdit => loop_call(
            "call-canvas",
            neha_loop::tools::CANVAS_EDIT,
            json!({
                "group": fx.shared_group,
                "expected_revision": 1,
                "old_text": "Shared",
                "new_text": "Updated",
            }),
        ),
    }
}

fn short_id(id: Id) -> String {
    id.to_string().chars().take(8).collect()
}

async fn ask_write(
    space: &TestSpace,
    fx: &WriteSpace,
    tool: WriteTool,
    call: &LoopCall,
    action: Id,
) -> Authorization {
    let model = bare_model();
    let mut recorder = vault_recorder(
        space,
        &model,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call.clone()],
    );
    match tool {
        WriteTool::CanvasEdit => {
            neha_loop::Recorder::memory_approval(&mut recorder, 1, call, action, &[], false)
                .await
                .unwrap()
        }
        _ => neha_loop::Recorder::approve(&mut recorder, 1, call, action, &[], false)
            .await
            .unwrap(),
    }
}

const SHARED_REVIEW_REASON: &str =
    "Cross-container write to a shared Group or Board requires one-time confirmation.";

#[tokio::test]
async fn shared_container_writes_require_one_time_rar_approval_and_execute_after_allow() {
    for tool in ALL_WRITE_TOOLS {
        let fx = seed(false).await;
        let mode = match tool {
            WriteTool::CreateTask | WriteTool::SetState => ApprovalMode::NeverAsk,
            WriteTool::Attach | WriteTool::CanvasEdit => ApprovalMode::Auto,
        };
        set_approval_mode(&fx.space, fx.owner, mode);
        let mut review_requests = None;
        let mut review_task = None;
        if matches!(tool, WriteTool::Attach) {
            // Even with a reviewer that would allow, a shared target never
            // consults Auto review and always asks the User once.
            let (base_url, requests, task) = review_provider(REVIEW_ALLOW, 0).await;
            configure_model(&fx.space, fx.specialist, &base_url).await;
            review_requests = Some(requests);
            review_task = Some(task);
        }
        let call = shared_call(&fx, tool);
        let action = Id::new();
        let auth = ask_write(&fx.space, &fx, tool, &call, action).await;
        assert!(
            matches!(auth, Authorization::Wait(_)),
            "{tool:?} must wait for a one-time card under {mode:?}"
        );
        if let Some(requests) = &review_requests {
            assert_eq!(
                requests.load(Ordering::SeqCst),
                0,
                "a shared target never goes to Auto review"
            );
        }
        let card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, action)
            .await
            .unwrap()
            .expect("the card is recorded");
        assert_eq!(card.reason, ApprovalReason::Review, "{tool:?}");
        assert_eq!(card.cautions, vec![Caution::SharesData], "{tool:?}");
        assert_eq!(card.lasting_scope, None, "{tool:?}");
        assert_eq!(card.lasting_scope_display, None, "{tool:?}");
        assert_eq!(card.arguments, call.arguments, "{tool:?}");
        assert_eq!(card.tool, call.tool, "{tool:?}");
        assert_eq!(
            card.review_reason.as_deref(),
            Some(SHARED_REVIEW_REASON),
            "{tool:?}"
        );
        let summary = &card.summary;
        for expected in ["shared Group \"team-dev\" (2 members)", call.tool.as_str()] {
            assert!(
                summary.contains(expected),
                "{tool:?} summary misses {expected:?}: {summary}"
            );
        }
        match tool {
            WriteTool::CreateTask => {
                for expected in ["new Task \"Shared task\"", "state=draft"] {
                    assert!(summary.contains(expected), "{summary}");
                }
            }
            WriteTool::Attach => {
                for expected in [
                    format!("thread {}", short_id(fx.shared_thread)),
                    "\"untracked shared topic\"".to_owned(),
                    "state=draft".to_owned(),
                    "title=\"Track shared\"".to_owned(),
                ] {
                    assert!(summary.contains(&expected), "{summary}");
                }
            }
            WriteTool::SetState => {
                for expected in [
                    format!("task {}", short_id(fx.shared_task)),
                    "\"Ship shared API\"".to_owned(),
                    "state=blocked".to_owned(),
                    "reason=\"waiting on API\"".to_owned(),
                ] {
                    assert!(summary.contains(&expected), "{summary}");
                }
            }
            WriteTool::CanvasEdit => {
                for expected in [
                    "Canvas".to_owned(),
                    "rev=1".to_owned(),
                    "replace \"Shared\" with \"Updated\"".to_owned(),
                ] {
                    assert!(summary.contains(&expected), "{summary}");
                }
            }
        }

        // Always allow is physically impossible for a Review card.
        let err = decide(&fx.space, fx.owner, card.approval, true, true)
            .await
            .map(|_| ())
            .expect_err("a Review card cannot become a lasting rule");
        assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            err.message()
                .contains("an Auto review card only allows this one time"),
            "{}",
            err.message()
        );
        assert_eq!(
            fx.space
                .plane
                .store
                .reader()
                .approval_for_action(fx.specialist_run, action)
                .await
                .unwrap()
                .unwrap()
                .decided,
            None,
            "a refused lasting answer leaves the card pending"
        );

        // A one-time Allow executes and lands in the target Group.
        decide(&fx.space, fx.owner, card.approval, true, false)
            .await
            .expect("the one-time answer lands");
        let log = run_log_for(
            &fx.space,
            (
                fx.owner,
                fx.specialist,
                fx.specialist_chat,
                fx.specialist_run,
            ),
        );
        let (events, created_task_id) = match tool {
            WriteTool::CreateTask => {
                let created = crate::commands::runs::self_containers::execute(
                    &fx.space.plane,
                    &log,
                    action,
                    SelfContainerCall::CreateTask(SelfCreateTaskArguments {
                        group: fx.shared_group,
                        title: Some("Shared task".to_owned()),
                        text: "Body for shared".to_owned(),
                        state: Some(TaskState::Draft),
                        start_run: false,
                        assignee: None,
                        tags: Vec::new(),
                        needs: Vec::new(),
                        file_ids: Vec::new(),
                    }),
                )
                .await
                .expect("the approved create_task executes");
                assert_eq!(created["group"], json!(fx.shared_group));
                assert!(created["card_message"].as_str().is_some());
                let task_id: Id = created["task"].as_str().unwrap().parse().unwrap();
                (all_events(&fx.space).await, Some(task_id))
            }
            WriteTool::Attach => {
                let (attached, _) = crate::commands::attach_from_bot(
                    board_write(&fx.space),
                    board_run(fx.specialist, fx.specialist_run, fx.owner),
                    fx.shared_group,
                    action,
                    Some(fx.shared_thread),
                    Some(fx.specialist_chat),
                    true,
                    Some("Track shared".to_owned()),
                    Some(TaskState::Draft),
                    Vec::new(),
                    Vec::new(),
                    None,
                )
                .await
                .expect("the approved task_attach executes");
                assert_eq!(attached["group"], json!(fx.shared_group));
                assert_eq!(attached["thread"], json!(fx.shared_thread));
                let task_id: Id = attached["task"].as_str().unwrap().parse().unwrap();
                (all_events(&fx.space).await, Some(task_id))
            }
            WriteTool::SetState => {
                let (changed, _) = crate::commands::set_state_from_bot(
                    board_write(&fx.space),
                    board_run(fx.specialist, fx.specialist_run, fx.owner),
                    fx.shared_group,
                    action,
                    true,
                    fx.shared_task,
                    Some(TaskState::Blocked),
                    None,
                    None,
                    Some("waiting on API".to_owned()),
                )
                .await
                .expect("the approved task_set_state executes");
                assert_eq!(changed["state"], json!("blocked"));
                assert_eq!(changed["group"], json!(fx.shared_group));
                assert_eq!(changed["thread"], json!(fx.shared_task_thread));
                (all_events(&fx.space).await, None)
            }
            WriteTool::CanvasEdit => {
                let answer = neha_bot::run::canvas::answer(
                    &log,
                    1,
                    &call,
                    &MemoryCall::CanvasEdit(CanvasEditCall {
                        group: Some(fx.shared_group),
                        expected_revision: 1,
                        old_text: Some("Shared".to_owned()),
                        new_text: "Updated".to_owned(),
                    }),
                )
                .await
                .expect("the approved canvas_edit executes");
                let answer: Value = serde_json::from_str(&answer.text).unwrap();
                assert_eq!(answer["revision"], json!(2));
                assert_eq!(answer["group"], json!(fx.shared_group));
                assert_eq!(answer["updated_by"]["kind"], json!("bot"));
                (all_events(&fx.space).await, None)
            }
        };
        match tool {
            WriteTool::CreateTask | WriteTool::Attach => {
                let task_id = created_task_id.expect("the created Task id");
                let created = events
                    .iter()
                    .find(|event| {
                        event.kind == EventKind::TaskCreated && event.data["task"] == json!(task_id)
                    })
                    .expect("TaskCreated in the shared Group");
                assert_eq!(created.author, Author::Bot(fx.specialist));
                assert_eq!(created.acting, Some(fx.owner));
                assert_eq!(created.data["source_group"], json!(fx.specialist_chat));
                if matches!(tool, WriteTool::Attach) {
                    assert_eq!(created.data["root_message"], json!(fx.shared_thread));
                }
                if matches!(tool, WriteTool::CreateTask) {
                    let card = events
                        .iter()
                        .find(|event| {
                            event.kind == EventKind::MessageAdded
                                && event.data["chat"] == json!(fx.specialist_chat)
                                && event.data["card"]["kind"] == json!(neha::record::TASK_CARD_KIND)
                                && event.data["card"]["input"]["task"] == json!(task_id)
                        })
                        .expect("the 1:1 Chat receives a task_ref Card");
                    assert_eq!(card.author, Author::Bot(fx.specialist));
                    assert_eq!(card.acting, Some(fx.owner));
                }
            }
            WriteTool::SetState => {
                let changed = events
                    .iter()
                    .find(|event| {
                        event.kind == EventKind::TaskStateChanged
                            && event.data["task"] == json!(fx.shared_task)
                    })
                    .expect("TaskStateChanged in the shared Group");
                assert_eq!(changed.author, Author::Bot(fx.specialist));
                assert_eq!(changed.acting, Some(fx.owner));
                assert_eq!(changed.data["state"], json!("blocked"));
                assert_eq!(changed.data["by"], json!(fx.owner));
                assert_eq!(changed.data["source"], json!("bot"));
                assert_eq!(changed.data["reason"], json!("waiting on API"));
            }
            WriteTool::CanvasEdit => {
                let saved = events
                    .iter()
                    .find(|event| {
                        event.kind == EventKind::GroupCanvasSaved
                            && event.data["group"] == json!(fx.shared_group)
                            && event.data["revision"] == json!(2)
                    })
                    .expect("GroupCanvasSaved in the shared Group");
                assert_eq!(saved.author, Author::Bot(fx.specialist));
                assert_eq!(saved.acting, Some(fx.owner));
                assert_eq!(saved.data["revision"], json!(2));
                assert_eq!(saved.data["content"], json!("# Updated Canvas\n"));
            }
        }
        if let Some(task) = review_task {
            task.abort();
        }
    }
}

#[tokio::test]
async fn a_denied_shared_write_is_refused_and_the_same_call_is_not_retried() {
    let fx = seed(false).await;
    let call = shared_call(&fx, WriteTool::Attach);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::Attach, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .expect("the card is recorded");
    decide(&fx.space, fx.owner, card.approval, false, false)
        .await
        .expect("the denial lands");
    assert!(
        fx.space.plane.state.read().unwrap().was_denied_in_run(
            fx.specialist_run,
            &call.tool,
            None,
            &call.arguments
        ),
        "the denial is recorded for this exact call"
    );
    let again = ask_write(&fx.space, &fx, WriteTool::Attach, &call, Id::new()).await;
    match again {
        Authorization::Refuse(reason) => {
            assert!(reason.contains("The user denied this action"), "{reason}")
        }
        _ => panic!("a denied call must not ask again"),
    }
    let events = all_events(&fx.space).await;
    assert!(!events.iter().any(|event| {
        event.kind == EventKind::TaskCreated
            && event.data["root_message"] == json!(fx.shared_thread)
    }));
}

#[tokio::test]
async fn shared_board_canvas_edit_requires_the_rar_card_with_board_visibility() {
    let fx = seed(false).await;
    let call = loop_call(
        "call-board-canvas",
        neha_loop::tools::CANVAS_EDIT,
        json!({
            "group": fx.shared_board,
            "expected_revision": 1,
            "new_text": "# Board Canvas\nupdated\n",
        }),
    );
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::CanvasEdit, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .expect("the board card is recorded");
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    for expected in [
        "shared Board \"Q1\" (2 members)",
        "canvas_edit",
        "Canvas",
        "rev=1",
        "write \"# Board Canvas\\nupdated\\n\"",
    ] {
        assert!(
            card.summary.contains(expected),
            "summary misses {expected:?}: {}",
            card.summary
        );
    }
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .expect("the one-time answer lands");
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let answer = neha_bot::run::canvas::answer(
        &log,
        1,
        &call,
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.shared_board),
            expected_revision: 1,
            old_text: None,
            new_text: "# Board Canvas\nupdated\n".to_owned(),
        }),
    )
    .await
    .unwrap();
    let answer: Value = serde_json::from_str(&answer.text).unwrap();
    assert_eq!(answer["revision"], json!(2));
    assert_eq!(answer["group"], json!(fx.shared_board));
    let events = all_events(&fx.space).await;
    let saved = events
        .iter()
        .find(|event| {
            event.kind == EventKind::BoardCanvasSaved
                && event.data["board"] == json!(fx.shared_board)
                && event.data["revision"] == json!(2)
        })
        .expect("BoardCanvasSaved in the shared Board");
    assert_eq!(saved.author, Author::Bot(fx.specialist));
    assert_eq!(saved.acting, Some(fx.owner));
    assert_eq!(saved.data["revision"], json!(2));
}

fn solo_call(fx: &WriteSpace, tool: WriteTool) -> LoopCall {
    match tool {
        WriteTool::CreateTask => loop_call(
            "call-solo-create",
            neha_loop::tools::CREATE_TASK,
            json!({
                "group": fx.solo_group,
                "title": "Tainted task",
                "text": "Body for tainted",
                "state": "draft",
            }),
        ),
        WriteTool::Attach => loop_call(
            "call-solo-attach",
            neha_loop::tools::TASK_ATTACH,
            json!({
                "group": fx.solo_group,
                "thread": fx.solo_thread,
                "title": "Track tainted",
                "state": "draft",
            }),
        ),
        WriteTool::SetState => loop_call(
            "call-solo-state",
            neha_loop::tools::TASK_SET_STATE,
            json!({
                "group": fx.solo_group,
                "task": fx.solo_task,
                "state": "blocked",
                "reason": "waiting on review",
            }),
        ),
        WriteTool::CanvasEdit => loop_call(
            "call-solo-canvas",
            neha_loop::tools::CANVAS_EDIT,
            json!({
                "group": fx.solo_group,
                "expected_revision": 1,
                "old_text": "Solo",
                "new_text": "Tainted",
            }),
        ),
    }
}

async fn ask_tainted(
    space: &TestSpace,
    fx: &WriteSpace,
    tool: WriteTool,
    call: &LoopCall,
    action: Id,
) -> Authorization {
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&fx.specialist_run)
        .unwrap()
        .external_taint = Some(true);
    let model = bare_model();
    let redactor = review_redactor(
        space,
        fx.computer,
        fx.specialist,
        fx.owner,
        fx.specialist_run,
    );
    let mut recorder = review_recorder(
        space,
        &model,
        space.deps(),
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call.clone()],
        &redactor,
    );
    recorder.external_taint = true;
    recorder.tainted = true;
    match tool {
        WriteTool::CanvasEdit => {
            neha_loop::Recorder::memory_approval(&mut recorder, 1, call, action, &[], false)
                .await
                .unwrap()
        }
        _ => neha_loop::Recorder::approve(&mut recorder, 1, call, action, &[], false)
            .await
            .unwrap(),
    }
}

fn set_approval_mode(space: &TestSpace, owner: Id, mode: ApprovalMode) {
    space
        .plane
        .state
        .write()
        .unwrap()
        .approval_modes
        .insert(owner, mode);
}

const REVIEW_ALLOW: &str = r#"{"decision":"allow","reason":"the request asks for this write"}"#;
const REVIEW_ASK: &str = r#"{"decision":"ask","reason":"needs the owner's decision"}"#;

#[tokio::test]
async fn tainted_solo_cross_container_writes_run_when_auto_review_allows() {
    for tool in ALL_WRITE_TOOLS {
        let fx = seed(false).await;
        let (base_url, requests, provider_task) = review_provider(REVIEW_ALLOW, 0).await;
        configure_model(&fx.space, fx.specialist, &base_url).await;
        set_approval_mode(&fx.space, fx.owner, ApprovalMode::Auto);
        let call = solo_call(&fx, tool);
        let action = Id::new();
        let auth = ask_tainted(&fx.space, &fx, tool, &call, action).await;
        assert!(
            matches!(auth, Authorization::Allow(_)),
            "{tool:?} runs after Auto review allows"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1, "{tool:?}");
        assert!(
            fx.space
                .plane
                .store
                .reader()
                .approvals_for_run(fx.specialist_run)
                .await
                .unwrap()
                .is_empty(),
            "{tool:?}: an allowed review records no card"
        );
        if matches!(tool, WriteTool::Attach) {
            let log = run_log_for(
                &fx.space,
                (
                    fx.owner,
                    fx.specialist,
                    fx.specialist_chat,
                    fx.specialist_run,
                ),
            );
            let (attached, _) = crate::commands::attach_from_bot(
                board_write(&fx.space),
                board_run(fx.specialist, fx.specialist_run, fx.owner),
                fx.solo_group,
                action,
                Some(fx.solo_thread),
                Some(fx.specialist_chat),
                false,
                Some("Track tainted".to_owned()),
                Some(TaskState::Draft),
                Vec::new(),
                Vec::new(),
                None,
            )
            .await
            .expect("an Auto-review-allowed attach executes without a card");
            assert_eq!(attached["thread"], json!(fx.solo_thread));
            let _ = log;
        }
        if matches!(tool, WriteTool::CreateTask) {
            let log = run_log_for(
                &fx.space,
                (
                    fx.owner,
                    fx.specialist,
                    fx.specialist_chat,
                    fx.specialist_run,
                ),
            );
            let created = crate::commands::runs::self_containers::execute(
                &fx.space.plane,
                &log,
                action,
                SelfContainerCall::CreateTask(SelfCreateTaskArguments {
                    group: fx.solo_group,
                    title: Some("Tainted task".to_owned()),
                    text: "Body for tainted".to_owned(),
                    state: Some(TaskState::Draft),
                    start_run: false,
                    assignee: None,
                    tags: Vec::new(),
                    needs: Vec::new(),
                    file_ids: Vec::new(),
                }),
            )
            .await
            .expect("an Auto-review-allowed create_task executes without a card");
            assert_eq!(created["group"], json!(fx.solo_group));
        }
        if matches!(tool, WriteTool::SetState) {
            crate::commands::set_state_from_bot(
                board_write(&fx.space),
                board_run(fx.specialist, fx.specialist_run, fx.owner),
                fx.solo_group,
                action,
                false,
                fx.solo_task,
                Some(TaskState::Blocked),
                None,
                None,
                Some("waiting on review".to_owned()),
            )
            .await
            .expect("an Auto-review-allowed set_state executes without a card");
        }
        if matches!(tool, WriteTool::CanvasEdit) {
            let log = run_log_for(
                &fx.space,
                (
                    fx.owner,
                    fx.specialist,
                    fx.specialist_chat,
                    fx.specialist_run,
                ),
            );
            let answer = neha_bot::run::canvas::answer(
                &log,
                1,
                &call,
                &MemoryCall::CanvasEdit(CanvasEditCall {
                    group: Some(fx.solo_group),
                    expected_revision: 1,
                    old_text: Some("Solo".to_owned()),
                    new_text: "Tainted".to_owned(),
                }),
            )
            .await
            .expect("an Auto-review-allowed canvas edit executes without a card");
            let answer: Value = serde_json::from_str(&answer.text).unwrap();
            assert_eq!(answer["revision"], json!(2));
            assert_eq!(answer["group"], json!(fx.solo_group));
        }
        provider_task.abort();
    }
}

#[tokio::test]
async fn tainted_solo_cross_container_writes_fail_closed_to_the_rar_card_when_review_asks() {
    for tool in ALL_WRITE_TOOLS {
        let fx = seed(false).await;
        let (base_url, requests, provider_task) = review_provider(REVIEW_ASK, 0).await;
        configure_model(&fx.space, fx.specialist, &base_url).await;
        set_approval_mode(&fx.space, fx.owner, ApprovalMode::Auto);
        let call = solo_call(&fx, tool);
        let action = Id::new();
        let auth = ask_tainted(&fx.space, &fx, tool, &call, action).await;
        assert!(
            matches!(auth, Authorization::Wait(_)),
            "{tool:?} asks the User when review asks"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1, "{tool:?}");
        let card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, action)
            .await
            .unwrap()
            .expect("the fallback card is recorded");
        assert_eq!(card.reason, ApprovalReason::Review, "{tool:?}");
        assert_eq!(card.cautions, vec![Caution::SharesData], "{tool:?}");
        assert_eq!(card.lasting_scope, None, "{tool:?}");
        assert_eq!(card.arguments, call.arguments, "{tool:?}");
        assert!(
            card.summary.contains("solo Group \"solo-dev\""),
            "{tool:?}: {}",
            card.summary
        );
        assert!(card.summary.contains(call.tool.as_str()), "{tool:?}");
        assert_eq!(
            card.review_reason.as_deref(),
            Some("needs the owner's decision"),
            "{tool:?}"
        );
        assert!(!card.review_unavailable, "{tool:?}");
        assert!(!card.review_failed, "{tool:?}");
        // The target Canvas/Task was not modified while the card waits.
        let events = all_events(&fx.space).await;
        assert!(!events.iter().any(|event| {
            event.kind == EventKind::GroupCanvasSaved
                && event.data["group"] == json!(fx.solo_group)
                && event.data["revision"] == json!(2)
        }));
        provider_task.abort();
    }
}

#[tokio::test]
async fn tainted_solo_cross_container_writes_fail_closed_when_review_errors_or_is_unavailable() {
    for tool in ALL_WRITE_TOOLS {
        // A reviewer that errors falls back to the card.
        let fx = seed(false).await;
        let (base_url, _requests, provider_task) = review_provider("not-json", 0).await;
        configure_model(&fx.space, fx.specialist, &base_url).await;
        set_approval_mode(&fx.space, fx.owner, ApprovalMode::Auto);
        let call = solo_call(&fx, tool);
        let action = Id::new();
        let auth = ask_tainted(&fx.space, &fx, tool, &call, action).await;
        assert!(matches!(auth, Authorization::Wait(_)), "{tool:?}");
        let card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, action)
            .await
            .unwrap()
            .expect("the error fallback card");
        assert_eq!(card.reason, ApprovalReason::Review, "{tool:?}");
        assert_eq!(card.cautions, vec![Caution::SharesData], "{tool:?}");
        assert_eq!(card.lasting_scope, None, "{tool:?}");
        assert!(card.review_failed, "{tool:?}");
        assert!(!card.review_unavailable, "{tool:?}");
        assert_eq!(card.review_reason, None, "{tool:?}");
        provider_task.abort();

        // No review Model at all fails closed to the card as well.
        let fx = seed(false).await;
        set_approval_mode(&fx.space, fx.owner, ApprovalMode::Auto);
        let call = solo_call(&fx, tool);
        let action = Id::new();
        let auth = ask_tainted(&fx.space, &fx, tool, &call, action).await;
        assert!(matches!(auth, Authorization::Wait(_)), "{tool:?}");
        let card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, action)
            .await
            .unwrap()
            .expect("the unavailable fallback card");
        assert_eq!(card.reason, ApprovalReason::Review, "{tool:?}");
        assert_eq!(card.cautions, vec![Caution::SharesData], "{tool:?}");
        assert_eq!(card.lasting_scope, None, "{tool:?}");
        assert!(card.review_unavailable, "{tool:?}");
        assert!(!card.review_failed, "{tool:?}");
        assert_eq!(card.review_reason, None, "{tool:?}");
    }

    // Standard prompts with no reviewer ask once through the same card.
    let fx = seed(false).await;
    set_approval_mode(&fx.space, fx.owner, ApprovalMode::Standard);
    let call = solo_call(&fx, WriteTool::CanvasEdit);
    let action = Id::new();
    let auth = ask_tainted(&fx.space, &fx, WriteTool::CanvasEdit, &call, action).await;
    assert!(matches!(auth, Authorization::Wait(_)));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .expect("the Standard fallback card");
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    assert!(!card.review_unavailable);
    assert!(!card.review_failed);
}

#[tokio::test]
async fn approval_recovery_and_execution_reject_parameter_drift() {
    // task_attach: the resumed approval and execution both compare the exact
    // parsed call.
    let fx = seed(false).await;
    let call_a = shared_call(&fx, WriteTool::Attach);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::Attach, &call_a, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    let call_b = loop_call(
        "call-attach",
        neha_loop::tools::TASK_ATTACH,
        json!({
            "group": fx.shared_group,
            "thread": fx.shared_thread,
            "title": "Tampered title",
            "state": "ready",
        }),
    );
    let model = bare_model();
    let mut recorder = vault_recorder(
        &fx.space,
        &model,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call_a.clone()],
    );
    match neha_loop::Recorder::authorized_action(&mut recorder, action, &call_b)
        .await
        .unwrap()
    {
        Authorization::Refuse(reason) => assert!(
            reason.contains("does not match"),
            "resumed approval rejects drift: {reason}"
        ),
        _ => panic!("tampered task_attach must not resume under the approval"),
    }
    let expected_b = TaskCall::Attach {
        group: Some(fx.shared_group),
        thread: Some(fx.shared_thread),
        title: Some("Tampered title".to_owned()),
        state: Some(TaskState::Ready),
        tags: Vec::new(),
        needs: Vec::new(),
        assignee: None,
    };
    let err = crate::commands::task_write_approval(
        fx.space.plane.store.as_ref(),
        fx.specialist_run,
        action,
        neha_loop::tools::TASK_ATTACH,
        &expected_b,
        true,
        true,
        false,
    )
    .await
    .expect_err("execution rejects tampered task_attach arguments");
    assert_eq!(err.message(), CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        Some(fx.shared_thread),
        Some(fx.specialist_chat),
        true,
        Some("Tampered title".to_owned()),
        Some(TaskState::Ready),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("attach_from_bot rejects a tampered call under the approval");
    assert_eq!(err.message(), CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    // The exact approved call still executes.
    crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        Some(fx.shared_thread),
        Some(fx.specialist_chat),
        true,
        Some("Track shared".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect("the exact approved attach runs");

    // task_set_state: tampered state is rejected at execution.
    let fx = seed(false).await;
    let call_a = shared_call(&fx, WriteTool::SetState);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::SetState, &call_a, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    let err = crate::commands::set_state_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        true,
        fx.shared_task,
        Some(TaskState::Ready),
        None,
        None,
        None,
    )
    .await
    .expect_err("set_state_from_bot rejects a tampered call under the approval");
    assert_eq!(err.message(), CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    crate::commands::set_state_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        true,
        fx.shared_task,
        Some(TaskState::Blocked),
        None,
        None,
        Some("waiting on API".to_owned()),
    )
    .await
    .expect("the exact approved set_state runs");

    // create_task: tampered title/text is rejected at execution.
    let fx = seed(false).await;
    let call_a = shared_call(&fx, WriteTool::CreateTask);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::CreateTask, &call_a, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let err = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        action,
        SelfContainerCall::CreateTask(SelfCreateTaskArguments {
            group: fx.shared_group,
            title: Some("Tampered task".to_owned()),
            text: "Tampered body".to_owned(),
            state: Some(TaskState::Draft),
            start_run: false,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Vec::new(),
        }),
    )
    .await
    .expect_err("create_task rejects tampered arguments under the approval");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    assert!(!all_events(&fx.space).await.iter().any(|event| {
        event.kind == EventKind::TaskCreated && event.data["title"] == json!("Tampered task")
    }));
    crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        action,
        SelfContainerCall::CreateTask(SelfCreateTaskArguments {
            group: fx.shared_group,
            title: Some("Shared task".to_owned()),
            text: "Body for shared".to_owned(),
            state: Some(TaskState::Draft),
            start_run: false,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Vec::new(),
        }),
    )
    .await
    .expect("the exact approved create_task runs");

    // canvas_edit: a tampered new_text does not match the recorded card.
    let fx = seed(false).await;
    let call_a = shared_call(&fx, WriteTool::CanvasEdit);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::CanvasEdit, &call_a, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let tampered = loop_call(
        "call-canvas",
        neha_loop::tools::CANVAS_EDIT,
        json!({
            "group": fx.shared_group,
            "expected_revision": 1,
            "old_text": "Shared",
            "new_text": "Tampered",
        }),
    );
    let answer = neha_bot::run::canvas::answer(
        &log,
        1,
        &tampered,
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.shared_group),
            expected_revision: 1,
            old_text: Some("Shared".to_owned()),
            new_text: "Tampered".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(answer.text, CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    assert!(all_events(&fx.space).await.iter().all(|event| {
        !(event.kind == EventKind::GroupCanvasSaved
            && event.data["group"] == json!(fx.shared_group)
            && event.data["revision"] == json!(2))
    }));

    // Revoking the acting User's Post Grant after approval closes task_attach.
    let fx = seed(false).await;
    let bob_group = Id::new();
    let bob_thread = Id::new();
    fx.space
        .record(
            Id::new(),
            "bob-owned-shared",
            vec![
                draft(
                    EventKind::GroupCreated,
                    Author::User(fx.bob),
                    json!({"group": bob_group, "owner": fx.bob, "name": "bob-team"}),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(fx.bob),
                    json!({
                        "group": bob_group,
                        "principal": {"kind": "user", "id": fx.owner},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(fx.bob),
                    json!({
                        "group": bob_group,
                        "principal": {"kind": "bot", "id": fx.specialist},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(fx.bob),
                    json!({
                        "message": bob_thread,
                        "chat": bob_group,
                        "text": "bob team thread",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let call = loop_call(
        "call-bob-attach",
        neha_loop::tools::TASK_ATTACH,
        json!({
            "group": bob_group,
            "thread": bob_thread,
            "title": "Bob team attach",
            "state": "draft",
        }),
    );
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::Attach, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    fx.space
        .record(
            Id::new(),
            "revoke-user-post",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.bob),
                json!({
                    "group": bob_group,
                    "principal": {"kind": "user", "id": fx.owner},
                }),
            )],
            json!({}),
        )
        .await;
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        bob_group,
        action,
        Some(bob_thread),
        Some(fx.specialist_chat),
        true,
        Some("Bob team attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("a revoked User Post Grant refuses the approved write");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
}

#[tokio::test]
async fn revoked_grants_and_archives_fail_closed_after_approval() {
    // Revoking the Bot's Post Grant after approval closes task_attach.
    let fx = seed(false).await;
    let call = shared_call(&fx, WriteTool::Attach);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::Attach, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    fx.space
        .record(
            Id::new(),
            "revoke-bot-post",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.shared_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                }),
            )],
            json!({}),
        )
        .await;
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        Some(fx.shared_thread),
        Some(fx.specialist_chat),
        true,
        Some("Track shared".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("a revoked Post Grant refuses the approved write");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    assert!(!all_events(&fx.space).await.iter().any(|event| {
        event.kind == EventKind::TaskCreated
            && event.data["root_message"] == json!(fx.shared_thread)
    }));

    // Archiving the Group after approval closes canvas_edit.
    let fx = seed(false).await;
    let call = shared_call(&fx, WriteTool::CanvasEdit);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::CanvasEdit, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .unwrap();
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    fx.space
        .record(
            Id::new(),
            "archive-shared",
            vec![draft(
                EventKind::GroupArchived,
                Author::User(fx.owner),
                json!({"group": fx.shared_group, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let answer = neha_bot::run::canvas::answer(
        &log,
        1,
        &call,
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.shared_group),
            expected_revision: 1,
            old_text: Some("Shared".to_owned()),
            new_text: "Updated".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        answer.text,
        neha_record::state::ARCHIVED_CONTAINER_WRITE_REFUSAL
    );
    assert!(all_events(&fx.space).await.iter().all(|event| {
        !(event.kind == EventKind::GroupCanvasSaved
            && event.data["group"] == json!(fx.shared_group)
            && event.data["revision"] == json!(2))
    }));
}

#[tokio::test]
async fn a_solo_container_turned_shared_before_execution_fails_closed() {
    // task_attach: no approval card was asked for the solo target.
    let fx = seed(false).await;
    make_shared(&fx.space, fx.owner, fx.bob, fx.solo_group).await;
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.solo_group,
        Id::new(),
        Some(fx.solo_thread),
        Some(fx.specialist_chat),
        false,
        Some("Race attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("a solo-to-shared race refuses the unapproved attach");
    assert_eq!(err.message(), CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    assert!(!all_events(&fx.space).await.iter().any(|event| {
        event.kind == EventKind::TaskCreated && event.data["root_message"] == json!(fx.solo_thread)
    }));

    // task_set_state: no approval card covers the now-shared target.
    let fx = seed(false).await;
    make_shared(&fx.space, fx.owner, fx.bob, fx.solo_group).await;
    let err = crate::commands::set_state_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.solo_group,
        Id::new(),
        false,
        fx.solo_task,
        Some(TaskState::Blocked),
        None,
        None,
        Some("race".to_owned()),
    )
    .await
    .expect_err("a solo-to-shared race refuses the unapproved set_state");
    assert_eq!(err.message(), CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    assert!(all_events(&fx.space).await.iter().all(|event| {
        !(event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(fx.solo_task))
    }));

    // create_task: no approval card covers the now-shared target.
    let fx = seed(false).await;
    make_shared(&fx.space, fx.owner, fx.bob, fx.solo_group).await;
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let err = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::CreateTask(SelfCreateTaskArguments {
            group: fx.solo_group,
            title: Some("Race create".to_owned()),
            text: "race body".to_owned(),
            state: Some(TaskState::Draft),
            start_run: false,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Vec::new(),
        }),
    )
    .await
    .expect_err("a solo-to-shared race refuses the unapproved create_task");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    assert!(!all_events(&fx.space).await.iter().any(|event| {
        event.kind == EventKind::TaskCreated && event.data["title"] == json!("Race create")
    }));

    // canvas_edit: no approval card covers the now-shared target.
    let fx = seed(false).await;
    make_shared(&fx.space, fx.owner, fx.bob, fx.solo_group).await;
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let call = solo_call(&fx, WriteTool::CanvasEdit);
    let answer = neha_bot::run::canvas::answer(
        &log,
        1,
        &call,
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.solo_group),
            expected_revision: 1,
            old_text: Some("Solo".to_owned()),
            new_text: "Tainted".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(answer.text, CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED);
    assert!(all_events(&fx.space).await.iter().all(|event| {
        !(event.kind == EventKind::GroupCanvasSaved
            && event.data["group"] == json!(fx.solo_group)
            && event.data["revision"] == json!(2))
    }));
}

#[tokio::test]
async fn shared_bot_subagent_schedule_and_in_group_boundaries_hold() {
    // Shared Bot Bob gets no write group and cannot write across containers.
    let fx = seed(false).await;
    let bob_offered = offered(&fx.space, fx.specialist, fx.bob, fx.bob_chat, fx.bob_run).await;
    assert!(!bob_offered.mcp.has_containers_group());
    for tool in [
        neha_loop::tools::CREATE_TASK,
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::CANVAS_EDIT,
    ] {
        assert!(
            bob_offered.mcp.resolve(tool).is_none(),
            "Bob's 1:1 Chat never offers {tool}"
        );
    }
    let bob_log = run_log_for(&fx.space, (fx.bob, fx.specialist, fx.bob_chat, fx.bob_run));
    let read = neha_bot::run::canvas::answer(
        &bob_log,
        1,
        &loop_call(
            "bob-read",
            neha_loop::tools::CANVAS_READ,
            json!({"group": fx.shared_group}),
        ),
        &MemoryCall::CanvasRead {
            group: Some(fx.shared_group),
        },
    )
    .await
    .unwrap();
    let read: Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(read["content"], json!("# Shared Canvas\n"));
    let write = neha_bot::run::canvas::answer(
        &bob_log,
        1,
        &loop_call(
            "bob-edit",
            neha_loop::tools::CANVAS_EDIT,
            json!({"group": fx.shared_group, "expected_revision": 1, "new_text": "x"}),
        ),
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.shared_group),
            expected_revision: 1,
            old_text: None,
            new_text: "x".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(write.text, neha_record::state::NO_SUCH_READABLE_CONTAINER);
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.bob_run, fx.bob),
        fx.shared_group,
        Id::new(),
        Some(fx.shared_thread),
        Some(fx.bob_chat),
        false,
        Some("Bob attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("Bob cannot write across containers with a shared Bot");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    let err = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &bob_log,
        Id::new(),
        SelfContainerCall::CreateTask(SelfCreateTaskArguments {
            group: fx.shared_group,
            title: Some("Bob create".to_owned()),
            text: "Bob body".to_owned(),
            state: Some(TaskState::Draft),
            start_run: false,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Vec::new(),
        }),
    )
    .await
    .expect_err("Bob cannot create a Task across containers");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);

    // Subagent writes are refused while its owner 1:1 run keeps the tools.
    let subagent_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let mut subagent = state.runs[&fx.specialist_run].clone();
        subagent.id = subagent_run;
        subagent.subagent = Some(Id::new());
        state.runs.insert(subagent_run, subagent);
    }
    let subagent_log = run_log_for(
        &fx.space,
        (fx.owner, fx.specialist, fx.specialist_chat, subagent_run),
    );
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, subagent_run, fx.owner),
        fx.solo_group,
        Id::new(),
        Some(fx.solo_thread),
        Some(fx.specialist_chat),
        false,
        Some("Subagent attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("a Subagent cannot write across containers");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    let answer = neha_bot::run::canvas::answer(
        &subagent_log,
        1,
        &solo_call(&fx, WriteTool::CanvasEdit),
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.solo_group),
            expected_revision: 1,
            old_text: Some("Solo".to_owned()),
            new_text: "Subagent".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(answer.text, neha_record::state::NO_SUCH_READABLE_CONTAINER);
    let subagent_read = neha_bot::run::canvas::answer(
        &subagent_log,
        1,
        &loop_call(
            "subagent-read",
            neha_loop::tools::CANVAS_READ,
            json!({"group": fx.solo_group}),
        ),
        &MemoryCall::CanvasRead {
            group: Some(fx.solo_group),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        subagent_read.text,
        neha_record::state::NO_SUCH_READABLE_CONTAINER,
        "a Subagent stays bound to its own container"
    );

    // An OwnerSchedule still reads cross-container but never writes.
    let work = Id::new();
    let schedule_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        state.automation.insert(
            work,
            neha_record::state::AutomationView {
                work,
                bot: fx.specialist,
                conversation: fx.specialist_chat,
                creator: fx.owner,
                name: "Daily".to_owned(),
                trigger: neha::record::AutomationTrigger::Schedule(
                    neha::record::AutomationSchedule {
                        at: None,
                        every_seconds: Some(300),
                        daily: None,
                        weekly: None,
                        monthly: None,
                        workdays: None,
                    },
                ),
                prompt: "check".to_owned(),
                prompt_author: Some(fx.owner),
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
        let mut schedule = state.runs[&fx.specialist_run].clone();
        schedule.id = schedule_run;
        schedule.origin = RunOrigin::Automation;
        schedule.origin_automation = Some(work);
        schedule.external_taint = Some(false);
        state.runs.insert(schedule_run, schedule);
    }
    let schedule_log = run_log_for(
        &fx.space,
        (fx.owner, fx.specialist, fx.specialist_chat, schedule_run),
    );
    let read = neha_bot::run::canvas::answer(
        &schedule_log,
        1,
        &loop_call(
            "schedule-read",
            neha_loop::tools::CANVAS_READ,
            json!({"group": fx.solo_group}),
        ),
        &MemoryCall::CanvasRead {
            group: Some(fx.solo_group),
        },
    )
    .await
    .unwrap();
    let read: Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(read["content"], json!("# Solo Canvas\n"));
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, schedule_run, fx.owner),
        fx.solo_group,
        Id::new(),
        Some(fx.solo_thread),
        Some(fx.specialist_chat),
        false,
        Some("Schedule attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("an OwnerSchedule cannot write across containers");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    let answer = neha_bot::run::canvas::answer(
        &schedule_log,
        1,
        &solo_call(&fx, WriteTool::CanvasEdit),
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.solo_group),
            expected_revision: 1,
            old_text: Some("Solo".to_owned()),
            new_text: "Schedule".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(answer.text, neha_record::state::NO_SUCH_READABLE_CONTAINER);

    // A Group Run keeps the tracking writes top-level, refuses another
    // container, and still writes its own.
    let group_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let mut group = state.runs[&fx.specialist_run].clone();
        group.id = group_run;
        group.chat = fx.shared_group;
        group.thread_id = Some(fx.shared_thread);
        state.runs.insert(group_run, group);
    }
    let group_offered = offered(
        &fx.space,
        fx.specialist,
        fx.owner,
        fx.shared_group,
        group_run,
    )
    .await;
    let group_names: Vec<&str> = group_offered
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    for tool in [
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::CANVAS_EDIT,
    ] {
        assert!(
            group_names.contains(&tool),
            "{tool} stays top-level in a Group"
        );
    }
    assert!(!group_offered.mcp.has_containers_group());
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, group_run, fx.owner),
        fx.solo_group,
        Id::new(),
        None,
        None,
        false,
        Some("Cross attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("a shared Group cannot write another container");
    assert_eq!(
        err.message(),
        neha_record::state::SHARED_CROSS_CONTAINER_REFUSAL
    );
    let err = crate::commands::set_state_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, group_run, fx.owner),
        fx.solo_group,
        Id::new(),
        false,
        fx.solo_task,
        Some(TaskState::Blocked),
        None,
        None,
        Some("cross".to_owned()),
    )
    .await
    .expect_err("a shared Group cannot change another container's Task");
    assert_eq!(
        err.message(),
        neha_record::state::SHARED_CROSS_CONTAINER_REFUSAL
    );
    let group_log = run_log_for_chat(
        &fx.space,
        fx.owner,
        fx.specialist,
        fx.shared_group,
        group_run,
    );
    let answer = neha_bot::run::canvas::answer(
        &group_log,
        1,
        &solo_call(&fx, WriteTool::CanvasEdit),
        &MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(fx.solo_group),
            expected_revision: 1,
            old_text: Some("Solo".to_owned()),
            new_text: "Cross".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        answer.text,
        neha_record::state::SHARED_CROSS_CONTAINER_REFUSAL
    );
    let (attached, _) = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, group_run, fx.owner),
        fx.shared_group,
        Id::new(),
        None,
        None,
        false,
        Some("In group".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect("the current Group Thread still attaches in place");
    assert_eq!(attached["message"], json!(fx.shared_thread));

    // The 1:1 Chat never offers task_complete, and the containers group has
    // the new tracking writes.
    let one_to_one = offered(
        &fx.space,
        fx.specialist,
        fx.owner,
        fx.specialist_chat,
        fx.specialist_run,
    )
    .await;
    let names: Vec<&str> = one_to_one
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(!names.contains(&neha_loop::tools::TASK_COMPLETE));
    assert!(
        one_to_one
            .mcp
            .resolve(neha_loop::tools::TASK_COMPLETE)
            .is_none()
    );
    for tool in [
        neha_loop::tools::CREATE_TASK,
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::CANVAS_EDIT,
        neha_loop::tools::PRESENT_ACTION,
    ] {
        assert!(
            one_to_one.mcp.resolve(tool).is_some(),
            "the containers group offers {tool}"
        );
    }
    // The Primary Bot's 1:1 neha group carries the same tracking writes.
    let primary_offered = offered(
        &fx.space,
        fx.primary,
        fx.owner,
        fx.primary_chat,
        fx.primary_run,
    )
    .await;
    for tool in [
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::CANVAS_EDIT,
    ] {
        assert!(
            primary_offered.mcp.resolve(tool).is_some(),
            "the Primary Bot's 1:1 neha group offers {tool}"
        );
    }
    // An archived target refuses the cross-container write with its reason.
    let err = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.archived_group,
        Id::new(),
        Some(fx.solo_thread),
        Some(fx.specialist_chat),
        false,
        Some("Archived attach".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("an archived container refuses the write");
    assert_eq!(
        err.message(),
        neha_record::state::ARCHIVED_CONTAINER_WRITE_REFUSAL
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_shared_task_attach_waits_for_the_rar_card_and_resumes() {
    let fx = seed(true).await;
    let shared_group = fx.shared_group;
    let shared_thread = fx.shared_thread;
    let (base_url, _requests, provider_task) = turn_provider(move |step, _body| match step {
        0 => ModelTurn::Tool("load_tools", json!({"tools": ["task_attach"]})),
        1 => ModelTurn::Tool(
            "task_attach",
            json!({
                "group": shared_group,
                "thread": shared_thread,
                "title": "Live shared attach",
                "state": "draft",
            }),
        ),
        _ => ModelTurn::Text("SHARED_ATTACH_OK"),
    })
    .await;
    configure_model(&fx.space, fx.specialist, &base_url).await;
    let run = send_message(
        &fx.space,
        fx.owner,
        fx.specialist_chat,
        "track the shared topic",
    )
    .await;
    let waiting = wait_for_run(&fx.space, run, |run| run.status == RunStatus::Waiting).await;
    assert_eq!(waiting.status, RunStatus::Waiting);
    let card = wait_approval(&fx.space, run).await;
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    assert_eq!(card.tool, neha_loop::tools::TASK_ATTACH);
    for expected in [
        "team-dev",
        "2 members",
        "task_attach",
        "untracked shared topic",
        "state=draft",
    ] {
        assert!(
            card.summary.contains(expected),
            "summary misses {expected:?}: {}",
            card.summary
        );
    }
    assert_eq!(card.review_reason.as_deref(), Some(SHARED_REVIEW_REASON));
    // Always allow is refused, and the card stays pending for the one-time answer.
    let err = decide(&fx.space, fx.owner, card.approval, true, true)
        .await
        .map(|_| ())
        .expect_err("a Review card cannot become a lasting rule");
    assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .expect("the one-time answer lands");
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    let events = all_events(&fx.space).await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskCreated
                && event.data["root_message"] == json!(shared_thread)
        })
        .expect("TaskCreated in the shared Group after the allow");
    assert_eq!(created.author, Author::Bot(fx.specialist));
    assert_eq!(created.acting, Some(fx.owner));
    assert_eq!(created.data["source_group"], json!(fx.specialist_chat));
    assert_eq!(created.data["title"], json!("Live shared attach"));
    let card_message = events
        .iter()
        .find(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(fx.specialist_chat)
                && event.data["card"]["kind"] == json!(neha::record::TASK_CARD_KIND)
        })
        .expect("the 1:1 Chat receives the task_ref Card");
    assert_eq!(
        card_message.data["card"]["input"]["group"],
        json!(fx.shared_group)
    );
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_shared_task_attach_without_state_reports_and_lands_in_progress() {
    let fx = seed(true).await;
    let shared_group = fx.shared_group;
    let shared_thread = fx.shared_thread;
    let (base_url, _requests, provider_task) = turn_provider(move |step, _body| match step {
        0 => ModelTurn::Tool("load_tools", json!({"tools": ["task_attach"]})),
        1 => ModelTurn::Tool(
            "task_attach",
            json!({
                "group": shared_group,
                "thread": shared_thread,
                "title": "Live shared attach omitted state",
            }),
        ),
        _ => ModelTurn::Text("SHARED_ATTACH_IN_PROGRESS_OK"),
    })
    .await;
    configure_model(&fx.space, fx.specialist, &base_url).await;
    let run = send_message(
        &fx.space,
        fx.owner,
        fx.specialist_chat,
        "track the shared topic",
    )
    .await;
    let waiting = wait_for_run(&fx.space, run, |run| run.status == RunStatus::Waiting).await;
    assert_eq!(waiting.status, RunStatus::Waiting);
    let card = wait_approval(&fx.space, run).await;
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    assert_eq!(card.tool, neha_loop::tools::TASK_ATTACH);
    for expected in [
        "team-dev",
        "2 members",
        "task_attach",
        "untracked shared topic",
        "state=in_progress",
    ] {
        assert!(
            card.summary.contains(expected),
            "summary misses {expected:?}: {}",
            card.summary
        );
    }
    assert_eq!(card.review_reason.as_deref(), Some(SHARED_REVIEW_REASON));
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .expect("the one-time answer lands");
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    let events = all_events(&fx.space).await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskCreated
                && event.data["root_message"] == json!(shared_thread)
        })
        .expect("TaskCreated in the shared Group after the allow");
    assert_eq!(
        created.data["title"],
        json!("Live shared attach omitted state")
    );
    assert_eq!(created.data["state"], json!("in_progress"));
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
}

#[tokio::test]
async fn cross_container_approval_summary_never_leaks_other_containers_text() {
    for case in 0..3 {
        let fx = seed(false).await;
        let external_group = Id::new();
        let external_thread = Id::new();
        let external_task = Id::new();
        let external_untitled_thread = Id::new();
        let external_untitled_task = Id::new();
        fx.space
            .record(
                Id::new(),
                "external-secrets",
                vec![
                    draft(
                        EventKind::GroupCreated,
                        Author::User(fx.bob),
                        json!({
                            "group": external_group,
                            "owner": fx.bob,
                            "name": "bob-private",
                        }),
                    ),
                    draft(
                        EventKind::MessageAdded,
                        Author::User(fx.bob),
                        json!({
                            "message": external_thread,
                            "chat": external_group,
                            "text": "SECRET_EXTERNAL_MESSAGE_TEXT",
                        }),
                    ),
                    draft(
                        EventKind::TaskCreated,
                        Author::User(fx.bob),
                        json!({
                            "task": external_task,
                            "group": external_group,
                            "root_message": external_thread,
                            "owner": fx.bob,
                            "title": "SECRET_EXTERNAL_TASK_TITLE",
                            "state": "draft",
                        }),
                    )
                    .at_version(2),
                    draft(
                        EventKind::MessageAdded,
                        Author::User(fx.bob),
                        json!({
                            "message": external_untitled_thread,
                            "chat": external_group,
                            "text": "SECRET_EXTERNAL_THREAD_TEXT",
                        }),
                    ),
                    draft(
                        EventKind::TaskCreated,
                        Author::User(fx.bob),
                        json!({
                            "task": external_untitled_task,
                            "group": external_group,
                            "root_message": external_untitled_thread,
                            "owner": fx.bob,
                            "state": "draft",
                        }),
                    )
                    .at_version(2),
                ],
                json!({}),
            )
            .await;
        let (tool, call, secret) = match case {
            0 => (
                WriteTool::Attach,
                loop_call(
                    "leak-attach",
                    neha_loop::tools::TASK_ATTACH,
                    json!({
                        "group": fx.shared_group,
                        "thread": external_thread,
                        "title": "Probe attach",
                        "state": "draft",
                    }),
                ),
                "SECRET_EXTERNAL_MESSAGE_TEXT",
            ),
            1 => (
                WriteTool::SetState,
                loop_call(
                    "leak-set-state-titled",
                    neha_loop::tools::TASK_SET_STATE,
                    json!({
                        "group": fx.shared_group,
                        "task": external_task,
                        "state": "draft",
                    }),
                ),
                "SECRET_EXTERNAL_TASK_TITLE",
            ),
            _ => (
                WriteTool::SetState,
                loop_call(
                    "leak-set-state-untitled",
                    neha_loop::tools::TASK_SET_STATE,
                    json!({
                        "group": fx.shared_group,
                        "task": external_untitled_task,
                        "state": "draft",
                    }),
                ),
                "SECRET_EXTERNAL_THREAD_TEXT",
            ),
        };
        let action = Id::new();
        assert!(matches!(
            ask_write(&fx.space, &fx, tool, &call, action).await,
            Authorization::Wait(_)
        ));
        let card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, action)
            .await
            .unwrap()
            .expect("the shared write card");
        assert!(
            !card.summary.contains(secret) && !card.summary.contains("SECRET_EXTERNAL"),
            "the shared write summary leaked external text: {}",
            card.summary
        );
    }
}

#[tokio::test]
async fn create_task_from_bot_rechecks_a_shared_target_under_the_group_lock() {
    let fx = seed(false).await;
    let context = fx.space.context();
    let account = owner_account(fx.owner);
    let options = || crate::commands::TaskCreateOptions {
        title: Some("Race task".to_owned()),
        state: Some(TaskState::Draft),
        start_run: false,
        file_ids: Vec::new(),
        source_chat: None,
    };
    let err = match crate::commands::task_create_from_bot(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &account,
            command_id: Id::new(),
            fingerprint: "race-shared".to_owned(),
        },
        fx.shared_group,
        "Race body".to_owned(),
        Some(fx.specialist),
        Vec::new(),
        Vec::new(),
        options(),
        crate::commands::board::BotTaskOrigin {
            bot: fx.specialist,
            origin_message: None,
            external_taint: false,
            source_chat: Some(fx.specialist_chat),
            require_unshared_target: true,
        },
    )
    .await
    {
        Ok(_) => panic!("a shared target needs the lock-held unshared recheck"),
        Err(error) => error,
    };
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);
    assert!(
        err.test_message()
            .contains(CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED)
    );

    let created = crate::commands::task_create_from_bot(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &account,
            command_id: Id::new(),
            fingerprint: "race-shared-approved".to_owned(),
        },
        fx.shared_group,
        "Race body".to_owned(),
        Some(fx.specialist),
        Vec::new(),
        Vec::new(),
        options(),
        crate::commands::board::BotTaskOrigin {
            bot: fx.specialist,
            origin_message: None,
            external_taint: false,
            source_chat: Some(fx.specialist_chat),
            require_unshared_target: false,
        },
    )
    .await
    .expect("an approved shared target passes the lock-held gate");
    assert!(created.result["task"].as_str().is_some());
    assert_eq!(created.result["state"], json!("draft"));
}

#[tokio::test]
async fn primary_management_route_to_board_still_writes_a_shared_board() {
    let fx = seed(false).await;
    let log = run_log_for(
        &fx.space,
        (fx.owner, fx.primary, fx.primary_chat, fx.primary_run),
    );
    let answer = crate::commands::management::tool(
        &fx.space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::RouteToBoard(
            neha_loop::tools::RouteToBoardArguments {
                board: fx.shared_board,
                canvas: None,
                task: Some(neha_loop::tools::BoardTaskArguments {
                    title: Some("Routed shared task".to_owned()),
                    text: "Route into shared board".to_owned(),
                    state: Some(TaskState::Draft),
                    start_run: false,
                    assignee: Some(fx.specialist),
                    tags: Vec::new(),
                    needs: Vec::new(),
                    file_ids: Vec::new(),
                }),
            },
        ),
    )
    .await
    .expect("Primary route_to_board keeps its management path for shared Boards");
    assert_eq!(answer["state"], json!("draft"));
}

#[tokio::test]
async fn a_shared_approval_still_authorizes_after_the_target_shrinks_to_solo() {
    let fx = seed(false).await;
    let call = shared_call(&fx, WriteTool::Attach);
    let action = Id::new();
    assert!(matches!(
        ask_write(&fx.space, &fx, WriteTool::Attach, &call, action).await,
        Authorization::Wait(_)
    ));
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .expect("the shared attach card");
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .unwrap();
    fx.space
        .record(
            Id::new(),
            "shrink-shared",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.shared_group,
                    "principal": {"kind": "user", "id": fx.bob},
                }),
            )],
            json!({}),
        )
        .await;
    let (attached, _) = crate::commands::attach_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        action,
        Some(fx.shared_thread),
        Some(fx.specialist_chat),
        true,
        Some("Track shared".to_owned()),
        Some(TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect("a matching approval still authorizes a target that shrank to solo");
    assert_eq!(attached["group"], json!(fx.shared_group));
}

#[tokio::test]
async fn cross_container_write_reads_live_hot_taint_when_the_recorder_cache_is_clean() {
    let fx = seed(false).await;
    fx.space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&fx.specialist_run)
        .unwrap()
        .external_taint = Some(true);
    let call = solo_call(&fx, WriteTool::CanvasEdit);
    let action = Id::new();
    let model = bare_model();
    let redactor = review_redactor(
        &fx.space,
        fx.computer,
        fx.specialist,
        fx.owner,
        fx.specialist_run,
    );
    let mut recorder = review_recorder(
        &fx.space,
        &model,
        fx.space.deps(),
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call.clone()],
        &redactor,
    );
    assert!(!recorder.external_taint);
    let auth = neha_loop::Recorder::memory_approval(&mut recorder, 1, &call, action, &[], false)
        .await
        .unwrap();
    assert!(
        matches!(auth, Authorization::Wait(_)),
        "live hot taint still requires the review card"
    );
    let card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, action)
        .await
        .unwrap()
        .expect("the taint fallback card");
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_shared_create_task_waits_for_the_rar_card_and_resumes() {
    let fx = seed(true).await;
    let shared_group = fx.shared_group;
    let (base_url, _requests, provider_task) = turn_provider(move |step, _body| match step {
        0 => ModelTurn::Tool("load_tools", json!({"tools": ["create_task"]})),
        1 => ModelTurn::Tool(
            "create_task",
            json!({
                "group": shared_group,
                "title": "Live shared create",
                "text": "Live shared body",
                "state": "draft",
            }),
        ),
        _ => ModelTurn::Text("SHARED_CREATE_OK"),
    })
    .await;
    configure_model(&fx.space, fx.specialist, &base_url).await;
    let run = send_message(
        &fx.space,
        fx.owner,
        fx.specialist_chat,
        "create a task in the shared group",
    )
    .await;
    let _waiting = wait_for_run(&fx.space, run, |run| run.status == RunStatus::Waiting).await;
    let card = wait_approval(&fx.space, run).await;
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    assert_eq!(card.tool, neha_loop::tools::CREATE_TASK);
    for expected in ["team-dev", "create_task", "new Task \"Live shared create\""] {
        assert!(
            card.summary.contains(expected),
            "summary misses {expected:?}: {}",
            card.summary
        );
    }
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .expect("the one-time answer lands");
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    let events = all_events(&fx.space).await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskCreated
                && event.data["title"] == json!("Live shared create")
        })
        .expect("TaskCreated in the shared Group after the allow");
    assert_eq!(created.author, Author::Bot(fx.specialist));
    assert_eq!(created.acting, Some(fx.owner));
    assert_eq!(created.data["group"], json!(fx.shared_group));
    assert_eq!(created.data["source_group"], json!(fx.specialist_chat));
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
}

async fn page_server(body: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    use axum::routing::get;
    use axum::{Router, response::Html};
    let app = Router::new().route("/page", get(move || async move { Html(body) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/page"), task)
}

#[tokio::test(flavor = "multi_thread")]
async fn live_tainted_solo_canvas_edit_fails_closed_to_the_rar_card() {
    let fx = seed(true).await;
    let solo_group = fx.solo_group;
    let (page_url, page_task) = page_server("<html><body>outside content</body></html>").await;
    let page_url = Arc::new(page_url);
    let page_url_for_turn = Arc::clone(&page_url);
    let (base_url, _requests, provider_task) = turn_provider(move |step, _body| match step {
        0 => ModelTurn::Tool("web_fetch", json!({"url": *page_url_for_turn})),
        1 => ModelTurn::Tool("load_tools", json!({"tools": ["canvas_edit"]})),
        2 => ModelTurn::Tool(
            "canvas_edit",
            json!({
                "group": solo_group,
                "expected_revision": 1,
                "new_text": "# Solo Canvas\ntainted\n",
            }),
        ),
        _ => ModelTurn::Text("TAINTED_CANVAS_OK"),
    })
    .await;
    configure_model(&fx.space, fx.specialist, &base_url).await;
    let run = send_message(
        &fx.space,
        fx.owner,
        fx.specialist_chat,
        "read outside then update the solo canvas",
    )
    .await;
    let _waiting = wait_for_run(&fx.space, run, |run| run.status == RunStatus::Waiting).await;
    let card = wait_approval(&fx.space, run).await;
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(card.cautions, vec![Caution::SharesData]);
    assert_eq!(card.lasting_scope, None);
    assert_eq!(card.tool, neha_loop::tools::CANVAS_EDIT);
    for expected in ["solo Group \"solo-dev\"", "canvas_edit", "rev=1"] {
        assert!(
            card.summary.contains(expected),
            "summary misses {expected:?}: {}",
            card.summary
        );
    }
    assert_eq!(card.review_reason, None);
    assert!(!card.review_unavailable);
    assert!(!card.review_failed);
    // Fail-closed: the Canvas was not modified before the User answered.
    let events = all_events(&fx.space).await;
    assert!(!events.iter().any(|event| {
        event.kind == EventKind::GroupCanvasSaved
            && event.data["group"] == json!(fx.solo_group)
            && event.data["revision"] == json!(2)
    }));
    decide(&fx.space, fx.owner, card.approval, true, false)
        .await
        .expect("the one-time answer lands");
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    let events = all_events(&fx.space).await;
    let saved = events
        .iter()
        .find(|event| {
            event.kind == EventKind::GroupCanvasSaved
                && event.data["group"] == json!(fx.solo_group)
                && event.data["revision"] == json!(2)
        })
        .expect("the approved tainted canvas edit lands in the solo Group");
    assert_eq!(saved.author, Author::Bot(fx.specialist));
    assert_eq!(saved.acting, Some(fx.owner));
    assert_eq!(saved.data["content"], json!("# Solo Canvas\ntainted\n"));
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
    page_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn solo_container_tracking_writes_run_directly_and_post_a_task_ref_card() {
    let fx = seed(true).await;
    let solo_thread = fx.solo_thread;
    let solo_group = fx.solo_group;
    let specialist_chat = fx.specialist_chat;
    let (base_url, requests, provider_task) = turn_provider(move |step, body| match step {
        0 => ModelTurn::Tool(
            "load_tools",
            json!({"tools": ["task_attach", "task_set_state", "canvas_edit"]}),
        ),
        1 => ModelTurn::Tool(
            "task_attach",
            json!({
                "group": solo_group,
                "thread": solo_thread,
                "title": "Track solo alpha",
                "state": "draft",
            }),
        ),
        2 => {
            let result = last_tool_result(body).expect("the attach result");
            let task: Id = result["task"].as_str().expect("task id").parse().unwrap();
            ModelTurn::Tool(
                "task_set_state",
                json!({
                    "group": solo_group,
                    "task": task,
                    "state": "draft",
                    "title": "Track solo alpha v2",
                }),
            )
        }
        3 => ModelTurn::Tool(
            "canvas_edit",
            json!({
                "group": solo_group,
                "expected_revision": 1,
                "new_text": "# Solo Canvas\nupdated\n",
            }),
        ),
        _ => ModelTurn::Text("SOLO_DIRECT_OK"),
    })
    .await;
    configure_model(&fx.space, fx.specialist, &base_url).await;
    let run = send_message(&fx.space, fx.owner, specialist_chat, "track solo topic").await;
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");

    // No approval card was written.
    assert!(
        fx.space
            .plane
            .store
            .reader()
            .approvals_for_run(run)
            .await
            .unwrap()
            .is_empty(),
        "a solo untainted cross-container write runs directly"
    );
    // The target Group holds the attached Task in its state and history.
    let events = all_events(&fx.space).await;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskCreated
                && event.data["group"] == json!(solo_group)
                && event.data["root_message"] == json!(solo_thread)
        })
        .expect("TaskCreated in the target Group");
    assert_eq!(created.author, Author::Bot(fx.specialist));
    assert_eq!(created.acting, Some(fx.owner));
    assert_eq!(created.data["root_message"], json!(solo_thread));
    assert_eq!(created.data["title"], json!("Track solo alpha"));
    assert_eq!(created.data["source_group"], json!(specialist_chat));
    let task_id: Id = created.data["task"].as_str().unwrap().parse().unwrap();
    let changed = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(task_id)
        })
        .expect("TaskStateChanged in the target Group");
    assert_eq!(changed.author, Author::Bot(fx.specialist));
    assert_eq!(changed.acting, Some(fx.owner));
    assert_eq!(changed.data["state"], json!("draft"));
    assert_eq!(changed.data["by"], json!(fx.owner));
    assert_eq!(changed.data["source"], json!("bot"));
    let updated = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskUpdated
                && event.data["task"] == json!(task_id)
                && event.data["title"] == json!("Track solo alpha v2")
        })
        .expect("TaskUpdated from the cross-container set_state");
    assert_eq!(updated.author, Author::Bot(fx.specialist));
    assert_eq!(updated.acting, Some(fx.owner));
    // The Canvas save targets the Group, not the 1:1 Chat.
    let saved = events
        .iter()
        .find(|event| {
            event.kind == EventKind::GroupCanvasSaved
                && event.data["group"] == json!(solo_group)
                && event.data["revision"] == json!(2)
        })
        .expect("GroupCanvasSaved in the target Group");
    assert_eq!(saved.author, Author::Bot(fx.specialist));
    assert_eq!(saved.acting, Some(fx.owner));
    assert_eq!(saved.data["revision"], json!(2));
    assert_eq!(saved.data["content"], json!("# Solo Canvas\nupdated\n"));
    // The 1:1 Chat received one clickable task_ref Card for the attach.
    let card = events
        .iter()
        .find(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(specialist_chat)
                && event.data["card"]["kind"] == json!(neha::record::TASK_CARD_KIND)
        })
        .expect("a task_ref Card in the 1:1 Chat");
    assert_eq!(card.author, Author::Bot(fx.specialist));
    assert_eq!(card.acting, Some(fx.owner));
    assert_eq!(card.data["card"]["input"]["task"], json!(task_id));
    assert_eq!(card.data["card"]["input"]["group"], json!(solo_group));
    assert_eq!(card.data["card"]["input"]["thread"], json!(solo_thread));
    assert_eq!(requests.lock().unwrap().len(), 5);
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn primary_bot_in_one_to_one_chat_loads_the_tracking_writes_from_the_neha_group() {
    let fx = seed(true).await;
    let solo_thread = fx.solo_thread;
    let solo_group = fx.solo_group;
    let primary_chat = fx.primary_chat;
    let (base_url, requests, provider_task) = turn_provider(move |step, body| match step {
        0 => ModelTurn::Tool(
            "load_tools",
            json!({"tools": ["task_attach", "task_set_state", "canvas_edit"]}),
        ),
        1 => ModelTurn::Tool(
            "task_attach",
            json!({
                "group": solo_group,
                "thread": solo_thread,
                "title": "Primary tracks alpha",
                "state": "draft",
            }),
        ),
        2 => {
            let result = last_tool_result(body).expect("the attach result");
            let task: Id = result["task"].as_str().expect("task id").parse().unwrap();
            ModelTurn::Tool(
                "task_set_state",
                json!({
                    "group": solo_group,
                    "task": task,
                    "state": "draft",
                    "title": "Primary tracks alpha v2",
                }),
            )
        }
        3 => ModelTurn::Tool(
            "canvas_edit",
            json!({
                "group": solo_group,
                "expected_revision": 1,
                "new_text": "# Solo Canvas\nprimary\n",
            }),
        ),
        _ => ModelTurn::Text("PRIMARY_DIRECT_OK"),
    })
    .await;
    configure_model(&fx.space, fx.primary, &base_url).await;
    let run = send_message(&fx.space, fx.owner, primary_chat, "track topics").await;
    let finished = wait_for_run(&fx.space, run, |run| run.status.is_terminal()).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    let bodies = requests.lock().unwrap().clone();
    assert_eq!(bodies.len(), 5);
    let offered: Vec<String> = bodies[1]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
        .collect();
    for tool in [
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::CANVAS_EDIT,
    ] {
        assert!(
            offered.contains(&tool.to_owned()),
            "the Primary Bot loaded {tool} from the neha group: {offered:?}"
        );
    }
    assert!(
        fx.space
            .plane
            .store
            .reader()
            .approvals_for_run(run)
            .await
            .unwrap()
            .is_empty()
    );
    let events = all_events(&fx.space).await;
    assert!(events.iter().any(|event| {
        event.kind == EventKind::TaskCreated
            && event.data["group"] == json!(solo_group)
            && event.author == Author::Bot(fx.primary)
            && event.acting == Some(fx.owner)
    }));
    assert!(events.iter().any(|event| {
        event.kind == EventKind::GroupCanvasSaved
            && event.data["group"] == json!(solo_group)
            && event.data["revision"] == json!(2)
    }));
    assert!(events.iter().any(|event| {
        event.kind == EventKind::TaskStateChanged
            && event.data["state"] == json!("draft")
            && event.author == Author::Bot(fx.primary)
            && event.acting == Some(fx.owner)
    }));
    fx.space.plane.runs.stop();
    fx.space.plane.runs.shutdown().await;
    provider_task.abort();
}

#[tokio::test]
async fn cross_container_approval_summaries_match_optional_state_defaults() {
    // 1. task_attach with omitted state summarizes the actual in_progress default.
    {
        let fx = seed(false).await;
        let attach_call = loop_call(
            "call-attach-default-state",
            neha_loop::tools::TASK_ATTACH,
            json!({
                "group": fx.shared_group,
                "thread": fx.shared_thread,
                "title": "Default state track",
            }),
        );
        let attach_action = Id::new();
        let attach_auth = ask_write(
            &fx.space,
            &fx,
            WriteTool::Attach,
            &attach_call,
            attach_action,
        )
        .await;
        assert!(matches!(attach_auth, Authorization::Wait(_)));
        let attach_card = fx
            .space
            .plane
            .store
            .reader()
            .approval_for_action(fx.specialist_run, attach_action)
            .await
            .unwrap()
            .expect("attach approval card recorded");
        assert!(
            attach_card.summary.contains("state=in_progress"),
            "omitted task_attach state must summarize as state=in_progress: {}",
            attach_card.summary
        );
        assert!(
            !attach_card.summary.contains("state=draft"),
            "omitted task_attach state must not claim state=draft: {}",
            attach_card.summary
        );
    }

    // 2. Metadata-only task_set_state omits state= in its approval summary and
    //    executes cleanly once approved without emitting a state transition.
    let fx = seed(false).await;
    let refine_call = loop_call(
        "call-refine-title-only",
        neha_loop::tools::TASK_SET_STATE,
        json!({
            "group": fx.shared_group,
            "task": fx.shared_task,
            "title": "Refined shared title",
        }),
    );
    let refine_action = Id::new();
    let refine_auth = ask_write(
        &fx.space,
        &fx,
        WriteTool::SetState,
        &refine_call,
        refine_action,
    )
    .await;
    assert!(matches!(refine_auth, Authorization::Wait(_)));
    let refine_card = fx
        .space
        .plane
        .store
        .reader()
        .approval_for_action(fx.specialist_run, refine_action)
        .await
        .unwrap()
        .expect("refine approval card recorded");
    assert!(
        refine_card
            .summary
            .contains("title=\"Refined shared title\""),
        "metadata-only task_set_state summary must include title: {}",
        refine_card.summary
    );
    assert!(
        !refine_card.summary.contains("state="),
        "metadata-only task_set_state summary must omit state=: {}",
        refine_card.summary
    );

    decide(&fx.space, fx.owner, refine_card.approval, true, false)
        .await
        .expect("one-time allow lands");
    let before_state_changes = all_events(&fx.space)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::TaskStateChanged)
        .count();
    let (refined, _) = crate::commands::set_state_from_bot(
        board_write(&fx.space),
        board_run(fx.specialist, fx.specialist_run, fx.owner),
        fx.shared_group,
        refine_action,
        true,
        fx.shared_task,
        None,
        Some("Refined shared title".to_owned()),
        None,
        None,
    )
    .await
    .expect("approved metadata-only task_set_state executes");
    assert_eq!(refined["title"], json!("Refined shared title"));
    let after_state_changes = all_events(&fx.space)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::TaskStateChanged)
        .count();
    assert_eq!(
        after_state_changes, before_state_changes,
        "approved metadata-only task_set_state must not emit TaskStateChanged"
    );
    let updated_task = fx
        .space
        .plane
        .store
        .reader()
        .task_by_id(fx.shared_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_task.title.as_deref(), Some("Refined shared title"));
}
