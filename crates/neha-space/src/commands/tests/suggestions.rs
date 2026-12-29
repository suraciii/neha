//! The read-only `chat_suggestions` command: redaction, budget, caching, and
//! silent static fallback.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::id::Id;
use neha::record::{Author, ComputerSharing, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::{AccountCreditSummary, CommandCall};
use neha::usage::{ProviderScope, UsageCallKind};
use serde_json::{Value, json};

use super::super::fixtures::{TestSpace, account, bot_view, refused};
use super::super::suggestions::{MAX_CONTEXT_TOKENS, SUGGESTION_SYSTEM, estimate_tokens};
use super::super::*;
use crate::identity::Session;
use crate::seam::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};
use neha_record::state::{ChatView, ModelView, ProviderView, State, UserView, VaultView};
use neha_space_api::responses::ChatSuggestionsResult;

const ZH_REPLY: &str =
    r#"["帮我整理发布前的检查清单","用这台电脑把文件归档并命名","把本周的整理安排成定时提醒"]"#;

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

/// A fake Chat Completions Provider that records every request body.
struct Provider {
    base_url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts a fake Provider that answers each request with `reply` after `delay`.
async fn fake_provider(delay: Duration, reply: &'static str) -> Provider {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(body);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let mut stream = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"content": reply}}]})
                );
                stream.push_str(&format!(
                    "data: {}\n\n",
                    json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 20}})
                ));
                stream.push_str("data: [DONE]\n\n");
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(stream))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Provider {
        base_url: format!("http://{address}/v1"),
        bodies,
        task,
    }
}

/// Starts a fake Provider that rejects every request with HTTP 400 after `delay`.
async fn failing_provider(delay: Duration) -> Provider {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(body);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                // A 400 is a non-retryable upstream failure, so the shared
                // flight fails once for every concurrent opener.
                (StatusCode::BAD_REQUEST, "bad request")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Provider {
        base_url: format!("http://{address}/v1"),
        bodies,
        task,
    }
}

/// Installs one default Space Provider and Model pointing at `base_url`.
async fn seed_model(space: &TestSpace, base_url: String, reads_images: bool) {
    let provider_id = Id::new();
    let model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": provider_id,
        "protocol": "chat_completions",
        "base_url": base_url,
        "enabled": true,
        "scope": ProviderScope::Space,
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": model_id,
        "provider": provider_id,
        "name": "assist-model",
        "context_limit": 8_000,
        "max_output": 512,
        "reads_images": reads_images,
        "thinks": false,
        "tools": true,
        "scope": ProviderScope::Space,
        "pricing": {"input": 1_000_000, "output": 1_000_000},
        "is_default": true,
    }))
    .unwrap();
    space
        .plane
        .secrets
        .store_provider_key(provider_id, "sk-test")
        .await
        .unwrap();
    let mut state = space.plane.state.write().unwrap();
    state.providers.insert(provider_id, provider);
    state.models.insert(model_id, model);
}

fn seed_user(state: &mut State, account: &Account, role: &str) {
    state.users.insert(
        account.id,
        serde_json::from_value::<UserView>(json!({
            "id": account.id,
            "display_name": account.display_name,
            "role": role,
        }))
        .expect("a User view"),
    );
    state.user_order.push(account.id);
}

fn seed_computer(state: &mut State, owner: Id, screen: bool) -> Id {
    let id = Id::new();
    let mut view = neha_record::entities::recorded_computer(
        id,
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
    .expect("a Computer view");
    view.screen = screen;
    state.computers.insert(id, view);
    state.computer_order.push(id);
    id
}

fn seed_bot(state: &mut State, owner: Id, computer: Id, name: &str, is_primary: bool) -> (Id, Id) {
    let chat = Id::new();
    let mut bot = bot_view();
    bot.id = Id::new();
    bot.owner = owner;
    bot.computer = computer;
    bot.chat = chat;
    bot.name = name.to_owned();
    let id = bot.id;
    state.bots.insert(id, bot);
    state.chats.insert(
        chat,
        serde_json::from_value::<ChatView>(json!({"id": chat, "owner": owner, "bot": id}))
            .expect("a Chat view"),
    );
    if is_primary {
        state.primary_bots.insert(owner, id);
    }
    (id, chat)
}

fn seed_chat(state: &mut State, owner: Id, bot: Id) -> Id {
    let id = Id::new();
    state.chats.insert(
        id,
        serde_json::from_value::<ChatView>(json!({"id": id, "owner": owner, "bot": bot}))
            .expect("a Chat view"),
    );
    id
}

/// Declares a live Local Computer with an available screen.
fn connect_screen(space: &TestSpace, computer: Id) {
    let (frames, incoming) = tokio::sync::mpsc::channel(4);
    let _link = space.plane.links.connect_with_origin(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration {
            available: Some(true),
            ..Default::default()
        },
    );
    // Keep the receiver alive for the duration of the test so the fake channel
    // stays open while the screen declaration is read.
    drop(incoming);
}

fn seed_secrets(state: &mut State, owner: Id) {
    state.vault.push(
        serde_json::from_value::<VaultView>(json!({
            "entry": Id::new(),
            "owner": owner,
            "kind": "secret",
            "name": "VAULT-NAME-SENTINEL",
            "label": "VAULT-LABEL-SENTINEL",
            "hint": "VAULT-HINT-SENTINEL",
            "bots": "all",
            "template": null,
            "schema": null,
            "values": null,
            "ephemeral_run": null,
            "sealed": null,
            "seq": Seq::from_i64(1).unwrap(),
        }))
        .expect("a Vault view"),
    );
}

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

/// One Board created through the real Record so its Tasks are projected to SQL.
async fn record_board(
    space: &TestSpace,
    owner: &Account,
    name: &str,
    description: &str,
) -> (Id, Id) {
    let board = Id::new();
    let root = Id::new();
    space
        .record(
            Id::new(),
            "suggestion-board",
            vec![
                draft(
                    EventKind::BoardCreated,
                    Author::User(owner.id),
                    json!({
                        "board": board,
                        "owner": owner.id,
                        "name": name,
                        "description": description,
                        "standalone": true,
                        "claimants": [],
                        "tags": [],
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({
                        "message": root,
                        "chat": board,
                        "text": format!("{name} root"),
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    (board, root)
}

/// One Task created through the real Record, so `tasks_for_groups` reads it.
async fn record_task(space: &TestSpace, owner: &Account, board: Id, root: Id) -> Id {
    let task = Id::new();
    space
        .record(
            Id::new(),
            "suggestion-task",
            vec![draft(
                EventKind::TaskCreated,
                Author::User(owner.id),
                json!({
                    "task": task,
                    "group": board,
                    "root_message": root,
                    "owner": owner.id,
                    "state": "ready",
                }),
            )],
            json!({}),
        )
        .await;
    task
}

/// One Task state change, moving the Task's `changed_seq` later.
async fn bump_task(space: &TestSpace, owner: &Account, task: Id) {
    space
        .record(
            Id::new(),
            "suggestion-task-change",
            vec![draft(
                EventKind::TaskStateChanged,
                Author::User(owner.id),
                json!({
                    "task": task,
                    "state": "waiting",
                    "by": owner.id,
                }),
            )],
            json!({}),
        )
        .await;
}

/// One Memory entry written through the real Record, so SQL holds it.
async fn record_rule(
    space: &TestSpace,
    bot: Id,
    author: Id,
    acting: Id,
    scope: &str,
    scope_id: Option<Id>,
    text: &str,
) -> Id {
    let memory = Id::new();
    space
        .record(
            Id::new(),
            "suggestion-memory",
            vec![
                draft(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    json!({
                        "memory": memory,
                        "bot": bot,
                        "kind": "rule",
                        "scope": scope,
                        "scope_id": scope_id,
                        "author": author,
                        "author_bot": false,
                        "acting": acting,
                        "source": Id::new(),
                        "source_kind": "message",
                        "text": text,
                        "replaces": [],
                    }),
                )
                .acting(acting),
            ],
            json!({}),
        )
        .await;
    memory
}

/// Opens a Space with a fake Provider, one Owner, a Bot on a screened
/// Computer, and the standard Skills and MCP server.
async fn rich_space(screen: bool, reads_images: bool) -> (TestSpace, Account, Id, Provider, Id) {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), reads_images).await;
    let owner = account(true);
    let computer = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, screen);
        let (bot, _chat) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        state.bots.get_mut(&bot).unwrap().description = Some(format!(
            "DESC-SENTINEL {} DESC-END-SENTINEL",
            "d".repeat(600)
        ));
        state.bots.get_mut(&bot).unwrap().instructions = Some(format!(
            "INSTR-SENTINEL {} INSTR-END-SENTINEL",
            "i".repeat(600)
        ));
        let (skill, server) = (Id::new(), Id::new());
        state.skills.push(neha_record::state::SkillView {
            id: skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "资料整理".to_owned(),
            description: "整理资料".to_owned(),
            body: String::new(),
            scripts: Vec::new(),
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: owner.id,
            plugin: None,
            seq: Seq::from_i64(1).unwrap(),
        });
        state.mcps.push(
            serde_json::from_value(json!({
                "server": server,
                "name": "mailbox",
                "scope": "space",
                "by": owner.id,
                "seq": "1",
            }))
            .expect("an MCP server view"),
        );
        state.bots.get_mut(&bot).unwrap().skills.push(skill);
        state.bots.get_mut(&bot).unwrap().mcps.push(server);
        computer
    };
    if screen {
        connect_screen(&space, computer);
    }
    let bot = {
        let state = space.plane.state.read().unwrap();
        state
            .bots
            .values()
            .find(|view| view.owner == owner.id && view.name == "资料助手")
            .map(|view| view.id)
            .expect("the rich Bot")
    };
    (space, owner, bot, provider, computer)
}

fn command(bot: Id, locale: &str) -> CommandCall {
    CommandCall::ChatSuggestions {
        bot,
        locale: Some(locale.to_owned()),
    }
}

async fn result_of(space: &TestSpace, owner: &Account, call: CommandCall) -> ChatSuggestionsResult {
    let outcome = execute(&space.context(), owner, &session(), Id::new(), call)
        .await
        .expect("chat_suggestions answers");
    serde_json::from_value(outcome.result).expect("the answer fits its declared type")
}

#[tokio::test]
async fn starter_prompts_answer_in_order_without_a_model_call_or_cache() {
    let (space, owner, bot, provider, _computer) = rich_space(true, true).await;
    let prompts = vec![
        "帮我对比三款 500 元以内的降噪耳机".to_owned(),
        "每天早上 9 点帮我检查清单里的商品有没有降价".to_owned(),
        "整理一份秋季露营装备购物清单".to_owned(),
    ];
    space
        .plane
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&bot)
        .unwrap()
        .starter_prompts = prompts.clone();

    for locale in ["zh", "en"] {
        let result = result_of(&space, &owner, command(bot, locale)).await;
        assert_eq!(result.suggestions, prompts);
        assert!(!result.from_model, "starter prompts are not a Model answer");
        assert!(
            result.from_template,
            "the client recognises owner starter prompts"
        );
    }
    assert!(
        provider.bodies.lock().unwrap().is_empty(),
        "starter prompts never call the Model"
    );
    assert_eq!(
        space.plane.suggestions.len(),
        0,
        "starter prompts never enter the suggestion cache"
    );
}

fn context_of(body: &Value) -> Value {
    let input = body["messages"][1]["content"]
        .as_str()
        .expect("a text User Message");
    serde_json::from_str(input).expect("the context is JSON")
}

#[tokio::test]
async fn context_is_redacted_bounded_and_carries_the_callers_own_view() {
    let (space, owner, bot, provider, _computer) = rich_space(true, true).await;
    let other = account(false);
    let other_chat;
    {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &other, "member");
        other_chat = seed_chat(&mut state, other.id, bot);
    }
    // Recent Boards and Tasks written through the real Record; a Board with
    // only an old Task ranks below one with recent Task activity.
    let (oldest_board, oldest_root) = record_board(&space, &owner, "B-OLDEST", "DESC-OLDEST").await;
    let (third_board, third_root) = record_board(&space, &owner, "B-THIRD", "DESC-THIRD").await;
    let (middle_board, middle_root) = record_board(&space, &owner, "B-MIDDLE", "DESC-MIDDLE").await;
    let (newest_board, newest_root) = record_board(&space, &owner, "B-NEWEST", "DESC-NEWEST").await;
    let third_task = record_task(&space, &owner, third_board, third_root).await;
    let middle_task = record_task(&space, &owner, middle_board, middle_root).await;
    let newest_task = record_task(&space, &owner, newest_board, newest_root).await;
    let oldest_task = record_task(&space, &owner, oldest_board, oldest_root).await;
    // The oldest Board receives the newest Task activity, so Board creation
    // order cannot produce the same ranking.
    bump_task(&space, &owner, oldest_task).await;
    let _ = (third_task, middle_task, newest_task);
    // Another User's private Board and Tasks never enter the caller's view.
    let (private, private_root) = record_board(
        &space,
        &other,
        "PRIVATE-BOARD-SENTINEL",
        "PRIVATE-DESC-SENTINEL",
    )
    .await;
    record_task(&space, &other, private, private_root).await;
    // The owner's Guidelines live only in SQL; another User's and another
    // Bot's are private.
    let guide = record_rule(
        &space,
        bot,
        owner.id,
        owner.id,
        "owner",
        None,
        &format!("GUIDE-SENTINEL {} GUIDE-END-SENTINEL", "g".repeat(400)),
    )
    .await;
    let other_guideline = record_rule(
        &space,
        bot,
        other.id,
        other.id,
        "user",
        Some(other_chat),
        "OTHER-USER-GUIDELINE-SENTINEL",
    )
    .await;
    let other_bot = {
        let mut state = space.plane.state.write().unwrap();
        let computer = state.computers.keys().next().copied().unwrap();
        let (other_bot, _) = seed_bot(&mut state, other.id, computer, "Other Bot", false);
        other_bot
    };
    let other_bot_guideline = record_rule(
        &space,
        other_bot,
        other.id,
        other.id,
        "owner",
        None,
        "OTHER-BOT-GUIDELINE-SENTINEL",
    )
    .await;
    {
        let mut state = space.plane.state.write().unwrap();
        seed_secrets(&mut state, owner.id);
        // Tasks and Memories are SQL-backed; Hot state never holds them, and
        // the command must read both from the Store.
    }
    // A real Message and File in another User's private Board must never leak
    // into the suggestion context either.
    let sentinel_file = Id::new();
    space
        .record(
            Id::new(),
            "suggestion-sentinels",
            vec![
                draft(
                    EventKind::FileAdded,
                    Author::User(other.id),
                    json!({
                        "file": sentinel_file,
                        "chat": private,
                        "name": "FILE-NAME-SENTINEL.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": "a".repeat(64),
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(other.id),
                    json!({
                        "message": Id::new(),
                        "chat": private,
                        "text": "CHAT-BODY-SENTINEL do not read this sentence",
                        "file": sentinel_file,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let result = result_of(&space, &owner, command(bot, "zh")).await;
    assert_eq!(result.suggestions.len(), 3);
    assert!(result.from_model);

    {
        let bodies = provider.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        let body = &bodies[0];
        let messages = body["messages"].as_array().expect("chat messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], SUGGESTION_SYSTEM);
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(body["max_tokens"].as_u64(), Some(256));
        assert!(
            body.get("tools")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        );
        assert!(body.get("reasoning_effort").is_none());

        let input = messages[1]["content"]
            .as_str()
            .expect("a text User Message");
        assert!(
            estimate_tokens(input) <= MAX_CONTEXT_TOKENS,
            "the context stays inside the 500-token budget: {} tokens",
            estimate_tokens(input)
        );
        let context = context_of(body);
        let keys: BTreeSet<&str> = context
            .as_object()
            .expect("the context is an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "locale",
                "solo_local",
                "bot",
                "capabilities",
                "user_context"
            ]),
            "no clock or unlisted block enters the context"
        );
        assert_eq!(context["locale"], "zh");
        assert_eq!(
            context["solo_local"], false,
            "a Local Space with a second Member keeps collaboration"
        );
        assert_eq!(context["bot"]["is_primary"], true);
        assert_eq!(context["bot"]["name"], "资料助手");
        let description = context["bot"]["description"]
            .as_str()
            .expect("a description");
        assert!(description.starts_with("DESC-SENTINEL"));
        assert!(description.chars().count() <= 500);
        assert!(!input.contains("DESC-END-SENTINEL"));
        let instructions = context["bot"]["working_instructions"]
            .as_str()
            .expect("working instructions");
        assert!(instructions.starts_with("INSTR-SENTINEL"));
        assert!(instructions.chars().count() <= 500);
        assert!(!input.contains("INSTR-END-SENTINEL"));
        assert_eq!(context["capabilities"]["computer_kind"], "local");
        assert_eq!(
            context["capabilities"]["has_screen"], true,
            "the live Computer link reports its screen"
        );
        assert_eq!(context["capabilities"]["reads_images"], true);
        assert_eq!(
            context["capabilities"]["enabled_skills"],
            json!(["资料整理"])
        );
        assert_eq!(context["capabilities"]["connected_mcp"], json!(["mailbox"]));
        let boards = context["user_context"]["recent_boards"]
            .as_array()
            .expect("recent boards");
        assert_eq!(boards.len(), 3, "only the three most active Boards appear");
        assert_eq!(
            boards[0]["title"], "B-OLDEST",
            "the Board with the latest Task activity ranks first"
        );
        assert_eq!(boards[1]["title"], "B-NEWEST");
        assert_eq!(boards[2]["title"], "B-MIDDLE");
        assert!(!input.contains("B-THIRD"));
        let guidelines = context["user_context"]["owner_guidelines"]
            .as_str()
            .expect("owner guidelines");
        assert!(
            guidelines.starts_with("GUIDE-SENTINEL"),
            "the owner Guideline comes from the Store after eviction: {guidelines:?}"
        );
        assert!(guidelines.chars().count() <= 300);
        assert!(!input.contains("GUIDE-END-SENTINEL"));

        for sentinel in [
            "VAULT-NAME-SENTINEL",
            "VAULT-LABEL-SENTINEL",
            "VAULT-HINT-SENTINEL",
            "CHAT-BODY-SENTINEL",
            "FILE-NAME-SENTINEL",
            "PRIVATE-BOARD-SENTINEL",
            "PRIVATE-DESC-SENTINEL",
            "OTHER-USER-GUIDELINE-SENTINEL",
            "OTHER-BOT-GUIDELINE-SENTINEL",
        ] {
            assert!(
                !input.contains(sentinel),
                "{sentinel} must never enter the suggestion context"
            );
        }
    }

    let outcome = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        command(bot, "zh"),
    )
    .await
    .unwrap();
    assert_eq!(outcome.committed, None, "the command appends no event");
    assert!(outcome.events.is_empty());
    let rows = space
        .plane
        .store
        .usage()
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::Review);
    assert_eq!(rows[0].run_id, None);
    let _ = (guide, other_guideline, other_bot_guideline, private);
}

#[tokio::test]
async fn a_shared_bot_keeps_owners_guidelines_out_of_another_users_context() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let member = account(false);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        seed_user(&mut state, &member, "member");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "共享助手", false);
        seed_chat(&mut state, member.id, bot);
        state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Named {
            users: vec![member.id],
        };
        state.bots.get_mut(&bot).unwrap().description = Some("共享助手说明".to_owned());
        bot
    };
    record_rule(
        &space,
        bot,
        owner.id,
        owner.id,
        "owner",
        None,
        "OWNER-ONLY-GUIDELINE-SENTINEL",
    )
    .await;

    let result = result_of(&space, &member, command(bot, "zh")).await;
    assert_eq!(result.suggestions.len(), 3);

    let bodies = provider.bodies.lock().unwrap();
    let input = bodies[0]["messages"][1]["content"]
        .as_str()
        .expect("a text User Message");
    assert!(input.contains("共享助手说明"));
    assert!(
        !input.contains("OWNER-ONLY-GUIDELINE-SENTINEL"),
        "another User's owner Guidelines stay private"
    );
    let context: Value = serde_json::from_str(input).unwrap();
    assert_eq!(context["bot"]["is_primary"], false);
    assert_eq!(context["user_context"]["owner_guidelines"], "");
}

#[tokio::test]
async fn repeated_refresh_hits_the_fingerprint_cache_and_changes_with_context() {
    let (space, owner, bot, provider, _computer) = rich_space(true, true).await;

    let first = result_of(&space, &owner, command(bot, "zh")).await;
    let second = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(first.from_model && second.from_model);
    assert_eq!(first.suggestions, second.suggestions);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        1,
        "the second identical refresh calls no Model"
    );
    let input = provider.bodies.lock().unwrap()[0]["messages"][1]["content"]
        .as_str()
        .expect("a text User Message")
        .to_owned();
    let context: Value = serde_json::from_str(&input).expect("the context is JSON");
    assert_eq!(
        context["solo_local"], true,
        "a one-person Local Space reports solo_local"
    );
    assert_eq!(space.plane.suggestions.len(), 1);
    let rows = space
        .plane
        .store
        .usage()
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "a cache hit writes no usage row");

    // Changing one fingerprinted input misses the cache and calls the Model.
    space
        .plane
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&bot)
        .unwrap()
        .description = Some("changed description".to_owned());
    let third = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(third.from_model);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        2,
        "a changed context fingerprint calls the Model once more"
    );
    assert_eq!(space.plane.suggestions.len(), 2);
}

#[tokio::test]
async fn a_missing_model_or_bad_reply_falls_back_to_the_static_suggestions() {
    let expected_static = vec![
        "帮我理清今天最该先做的一件事".to_owned(),
        "告诉我你现在最能帮上忙的事".to_owned(),
        "把本周要做的事排成几步按时跟进".to_owned(),
    ];

    // A Space with no Model answers the fallback; no usage row lands and the
    // fallback is not cached, so connecting a Model takes effect at once.
    let space = TestSpace::open().await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let missing = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!missing.from_model);
    assert_eq!(missing.suggestions, expected_static);
    assert_eq!(space.plane.suggestions.len(), 0);
    assert!(
        space
            .plane
            .store
            .usage()
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "a missing Model writes no usage row"
    );
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), false).await;
    let connected = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(connected.from_model);
    assert_eq!(connected.suggestions.len(), 3);
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);

    // A Model reply that is not a JSON string array falls back, is not cached,
    // and cools the same context briefly so repeated refreshes do not bill.
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, "not a json array").await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    for _ in 0..2 {
        let fallback = result_of(&space, &owner, command(bot, "zh")).await;
        assert!(!fallback.from_model);
        assert_eq!(fallback.suggestions, expected_static);
    }
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        1,
        "a failed reply cools the context instead of billing on every open"
    );
    space.plane.suggestions.clear_failures_for_test();
    let retried = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!retried.from_model);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        2,
        "after the cooldown the same context retries"
    );
    assert_eq!(space.plane.suggestions.len(), 0);
}

#[tokio::test]
async fn an_off_spec_or_empty_reply_is_not_cached_and_retries_after_cooldown() {
    let expected_static = vec![
        "帮我理清今天最该先做的一件事".to_owned(),
        "告诉我你现在最能帮上忙的事".to_owned(),
        "把本周要做的事排成几步按时跟进".to_owned(),
    ];
    // Three valid JSON strings that fail the strict rules: the first has no
    // imperative verb start.
    let off_spec = r#"["今天最该先做的一件事需要理清","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#;
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, off_spec).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let first = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!first.from_model);
    assert_eq!(first.suggestions, expected_static);
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);
    // Inside the cooldown the refresh answers the fallback without another call.
    let second = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!second.from_model);
    assert_eq!(second.suggestions, expected_static);
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);
    assert_eq!(space.plane.suggestions.len(), 0);
    space.plane.suggestions.clear_failures_for_test();
    let third = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!third.from_model);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        2,
        "after the cooldown an off-spec reply retries"
    );

    // An empty reply is an upstream failure rather than a failed validation,
    // so it never starts a cooldown; it stays uncached and retries at once.
    let space = TestSpace::builder()
        .assist_timeout(Duration::from_millis(500))
        .open()
        .await;
    let provider = fake_provider(Duration::ZERO, "").await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let mut calls = 0;
    for _ in 0..2 {
        let fallback = result_of(&space, &owner, command(bot, "zh")).await;
        assert!(!fallback.from_model);
        assert_eq!(fallback.suggestions, expected_static);
        let now = provider.bodies.lock().unwrap().len();
        assert!(now > calls, "an empty reply is not cached and retries");
        calls = now;
    }
    assert_eq!(space.plane.suggestions.len(), 0);
}

#[tokio::test]
async fn concurrent_opens_share_one_upstream_call() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::from_millis(120), ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let (first, second) = tokio::join!(
        result_of(&space, &owner, command(bot, "zh")),
        result_of(&space, &owner, command(bot, "zh")),
    );
    assert!(first.from_model && second.from_model);
    assert_eq!(first.suggestions, second.suggestions);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        1,
        "two concurrent opens of the same empty Chat share one upstream call"
    );
    let rows = space
        .plane
        .store
        .usage()
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the shared call writes one usage row");
}

#[tokio::test]
async fn concurrent_opens_share_a_failed_upstream_call() {
    let space = TestSpace::builder()
        .assist_timeout(Duration::from_secs(5))
        .open()
        .await;
    let provider = failing_provider(Duration::from_millis(120)).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let (first, second) = tokio::join!(
        result_of(&space, &owner, command(bot, "zh")),
        result_of(&space, &owner, command(bot, "zh")),
    );
    assert!(!first.from_model && !second.from_model);
    assert_eq!(first.suggestions, second.suggestions);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        1,
        "a concurrent waiter shares the failed upstream flight instead of retrying it inline"
    );
    assert_eq!(space.plane.suggestions.len(), 0);
}

#[tokio::test]
async fn usage_attribution_uses_the_requested_bot_not_the_primary_bot() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let (primary, target) = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (primary, _) = seed_bot(&mut state, owner.id, computer, "主助手", true);
        let (target, _) = seed_bot(&mut state, owner.id, computer, "资料助手", false);
        (primary, target)
    };
    assert_eq!(
        space.state.read().unwrap().primary_bot(owner.id),
        Some(primary)
    );
    let result = result_of(&space, &owner, command(target, "zh")).await;
    assert!(result.from_model);
    let rows = space
        .plane
        .store
        .usage()
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].bot_id,
        Some(target),
        "the usage row names the Bot whose Chat asked for suggestions"
    );
    assert_eq!(rows[0].bot_name.as_deref(), Some("资料助手"));
}

#[tokio::test]
async fn has_screen_follows_the_live_computer_link_not_the_view_flag() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let (bot, computer) = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        // The projected view says "screen", but no live channel declared one.
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        (bot, computer)
    };
    let offline = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(offline.from_model);
    let input = provider.bodies.lock().unwrap()[0]["messages"][1]["content"]
        .as_str()
        .expect("a text User Message")
        .to_owned();
    let context: Value = serde_json::from_str(&input).unwrap();
    assert_eq!(
        context["capabilities"]["has_screen"], false,
        "a stale view flag without a live link is not a screen"
    );

    connect_screen(&space, computer);
    let connected = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(connected.from_model);
    let context = context_of(&provider.bodies.lock().unwrap()[1]);
    assert_eq!(
        context["capabilities"]["has_screen"], true,
        "a live online Computer with a screen reports has_screen"
    );
}

/// A Deployment Model seam whose catalog places one vision Model on a hosted
/// Provider and resolves it for a Run-like assist call.
struct HostedVisionModels {
    provider: ProviderView,
    model: ModelView,
}

impl DelegatedModels for HostedVisionModels {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let provider = self.provider.clone();
        let model = self.model.clone();
        let default_model_id = Some(model.id);
        Box::pin(async move {
            Ok(DeploymentModelCatalog {
                providers: vec![provider],
                models: vec![model],
                default_model_id,
                funded: true,
                ever_funded: true,

                web_search: Default::default(),
            })
        })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        let runtime = (model_id == self.model.id).then(|| DeploymentModelRuntime {
            provider: self.provider.clone(),
            model: self.model.clone(),
            api_key: "sk-test".to_owned(),
        });
        Box::pin(async move { Ok(runtime) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
        Box::pin(async {
            Ok(Some(neha_record::billing::build_credit_summary(
                1_000_000, 0, false, false,
            )))
        })
    }

    fn record_debit(&self, _debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_hosted_deployment_vision_model_reports_reads_images() {
    let provider_base = fake_provider(Duration::ZERO, ZH_REPLY).await;
    let provider_id = Id::new();
    let model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": provider_id,
        "protocol": "chat_completions",
        "base_url": provider_base.base_url,
        "enabled": true,
        "scope": ProviderScope::Deployment,
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": model_id,
        "provider": provider_id,
        "name": "hosted-vision",
        "context_limit": 8_000,
        "max_output": 512,
        "reads_images": true,
        "thinks": false,
        "tools": true,
        "scope": ProviderScope::Deployment,
        "pricing": {"input": 1_000_000, "output": 1_000_000},
        "is_default": true,
    }))
    .unwrap();
    let delegated: Arc<dyn DelegatedModels> = Arc::new(HostedVisionModels {
        provider,
        model: model.clone(),
    });
    let space = TestSpace::builder()
        .delegated_models(delegated)
        .open()
        .await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        state.bots.get_mut(&bot).unwrap().model = Some(model_id);
        bot
    };
    let result = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(
        result.from_model,
        "the Deployment default Model resolves for the assist call"
    );
    let bodies = provider_base.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    let context = context_of(&bodies[0]);
    assert_eq!(
        context["capabilities"]["reads_images"], true,
        "a hosted vision Model from the Deployment catalog reports reads_images"
    );
    let _ = model;
}

#[tokio::test]
async fn a_shared_bot_never_leaks_another_users_private_mcp_or_disabled_plugin() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let member = account(false);
    let (bot, _member_chat) = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        seed_user(&mut state, &member, "member");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "共享助手", false);
        let member_chat = seed_chat(&mut state, member.id, bot);
        state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Named {
            users: vec![member.id],
        };
        let allowed_skill = Id::new();
        let allowed_server = Id::new();
        state.skills.push(neha_record::state::SkillView {
            id: allowed_skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "资料整理".to_owned(),
            description: "整理资料".to_owned(),
            body: String::new(),
            scripts: Vec::new(),
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: owner.id,
            plugin: None,
            seq: Seq::from_i64(1).unwrap(),
        });
        state.mcps.push(
            serde_json::from_value(json!({
                "server": allowed_server,
                "name": "mailbox",
                "scope": "space",
                "by": owner.id,
                "seq": "1",
            }))
            .expect("an MCP server view"),
        );
        // The owner's private MCP server: only the owner's own acting User
        // context may name it, never another User of the shared Bot.
        let private_server = Id::new();
        state.mcps.push(
            serde_json::from_value(json!({
                "server": private_server,
                "name": "PRIVATE-MCP-SENTINEL",
                "scope": "user",
                "user": owner.id,
                "by": owner.id,
                "seq": "2",
            }))
            .expect("a private MCP server view"),
        );
        // A disabled Plugin's Skill and MCP server must stay out of every
        // capability list while its package is off.
        let plugin = Id::new();
        state.plugins.push(
            serde_json::from_value(json!({
                "plugin": plugin,
                "name": "disabled-plugin",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": "https://example.com/disabled-plugin",
                "enabled": false,
                "servers": [],
                "skills": [],
                "seq": "3",
            }))
            .expect("a Plugin view"),
        );
        let disabled_skill = Id::new();
        let disabled_server = Id::new();
        state.skills.push(neha_record::state::SkillView {
            id: disabled_skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "DISABLED-SKILL-SENTINEL".to_owned(),
            description: "disabled".to_owned(),
            body: String::new(),
            scripts: Vec::new(),
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: owner.id,
            plugin: Some(plugin),
            seq: Seq::from_i64(2).unwrap(),
        });
        state.mcps.push(
            serde_json::from_value(json!({
                "server": disabled_server,
                "name": "DISABLED-MCP-SENTINEL",
                "scope": "space",
                "by": owner.id,
                "plugin": plugin,
                "seq": "4",
            }))
            .expect("a disabled MCP server view"),
        );
        let view = state.bots.get_mut(&bot).unwrap();
        view.skills = vec![allowed_skill, disabled_skill];
        view.mcps = vec![allowed_server, private_server, disabled_server];
        (bot, member_chat)
    };
    let result = result_of(&space, &member, command(bot, "zh")).await;
    assert_eq!(result.suggestions.len(), 3);
    let broker = provider.bodies.lock().unwrap();
    let input = broker[0]["messages"][1]["content"]
        .as_str()
        .expect("a text User Message");
    let context: Value = serde_json::from_str(input).unwrap();
    assert_eq!(
        context["capabilities"]["enabled_skills"],
        json!(["资料整理"])
    );
    assert_eq!(context["capabilities"]["connected_mcp"], json!(["mailbox"]));
    for sentinel in [
        "PRIVATE-MCP-SENTINEL",
        "DISABLED-SKILL-SENTINEL",
        "DISABLED-MCP-SENTINEL",
    ] {
        assert!(
            !input.contains(sentinel),
            "{sentinel} must never enter the suggestion context"
        );
    }
}

#[tokio::test]
async fn a_timed_out_model_reply_falls_back_silently() {
    // Keep the assist timeout generous enough that loopback dispatch always
    // reaches the fake Provider before cancellation under CI load, while the
    // Provider stalls far longer so both attempts deterministically time out.
    let space = TestSpace::builder()
        .assist_timeout(Duration::from_millis(500))
        .open()
        .await;
    let provider = fake_provider(Duration::from_secs(5), ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let result = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!result.from_model);
    assert_eq!(result.suggestions[0], "帮我理清今天最该先做的一件事");
    let retried = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(!retried.from_model);
    assert_eq!(
        provider.bodies.lock().unwrap().len(),
        2,
        "a timed-out reply is not cached, so the refresh asks the Model again"
    );
    assert_eq!(
        space.plane.suggestions.len(),
        0,
        "a timed-out fallback is not cached"
    );
    assert!(
        space
            .plane
            .store
            .usage()
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "a timed-out assist call writes no usage row"
    );
}

#[tokio::test]
async fn another_users_bot_is_refused_without_calling_the_model() {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), true).await;
    let owner = account(true);
    let other = account(false);
    let bot = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        seed_user(&mut state, &other, "member");
        let computer = seed_computer(&mut state, owner.id, true);
        let (bot, _) = seed_bot(&mut state, owner.id, computer, "资料助手", true);
        bot
    };
    let error = refused(
        execute(
            &space.context(),
            &other,
            &session(),
            Id::new(),
            command(bot, "zh"),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::NotFound);
    assert!(
        provider.bodies.lock().unwrap().is_empty(),
        "a refused read never calls the Model"
    );
    assert_eq!(space.plane.suggestions.len(), 0);
}

#[test]
fn the_suggestion_wire_shape_is_additive_and_tolerant() {
    let bot = Id::new();
    // Old requests omit the optional locale; new ones carry it.
    let legacy: CommandCall =
        serde_json::from_value(json!({"name": "chat_suggestions", "args": {"bot": bot}}))
            .expect("locale is optional");
    assert_eq!(legacy, CommandCall::ChatSuggestions { bot, locale: None });
    let with_locale: CommandCall = serde_json::from_value(
        json!({"name": "chat_suggestions", "args": {"bot": bot, "locale": "zh"}}),
    )
    .unwrap();
    assert_eq!(
        with_locale,
        CommandCall::ChatSuggestions {
            bot,
            locale: Some("zh".to_owned())
        }
    );
    // The answer tolerates a missing flag and fields a later release adds.
    let legacy_answer: ChatSuggestionsResult = serde_json::from_value(json!({
        "suggestions": ["a", "b", "c"],
    }))
    .expect("from_model defaults to false");
    assert!(!legacy_answer.from_model);
    let future_answer: ChatSuggestionsResult = serde_json::from_value(json!({
        "suggestions": ["a", "b", "c"],
        "from_model": true,
        "added_later": {"field": 1},
    }))
    .expect("an unknown server field is ignored");
    assert!(future_answer.from_model);
    assert_eq!(
        serde_json::to_value(ChatSuggestionsResult {
            suggestions: vec!["a".to_owned()],
            from_model: false,
            from_template: false,
        })
        .unwrap(),
        json!({"suggestions": ["a"]}),
        "a fallback omits the flag an older reader does not know"
    );
}
