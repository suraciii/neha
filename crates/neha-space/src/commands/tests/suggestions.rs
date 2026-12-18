//! The read-only `chat_suggestions` command: redaction, budget, caching, and
//! silent static fallback.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::id::Id;
use neha::record::ComputerSharing;
use neha::seq::Seq;
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha::usage::{ProviderScope, UsageCallKind};
use serde_json::{Value, json};

use super::super::fixtures::{TestSpace, account, bot_view, refused};
use super::super::responses::ChatSuggestionsResult;
use super::super::suggestions::{MAX_CONTEXT_TOKENS, SUGGESTION_SYSTEM, estimate_tokens};
use super::super::*;
use crate::identity::Session;
use crate::state::{
    BoardView, ChatView, HistoryCollection, MemoryView, MessageView, ModelView, ProviderView,
    State, TaskView, UserView, VaultView,
};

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

fn seed_board(state: &mut State, owner: Id, name: &str, description: &str) -> Id {
    let id = Id::new();
    state.boards.insert(
        id,
        serde_json::from_value::<BoardView>(json!({
            "board": id,
            "owner": owner,
            "name": name,
            "description": description,
            "standalone": true,
            "claimants": [],
            "tags": [],
            "created": Timestamp::UNIX_EPOCH,
            "members": [],
        }))
        .expect("a Board view"),
    );
    id
}

fn seed_task(state: &mut State, board: Id, owner: Id, changed_seq: i64) -> Id {
    let id = Id::new();
    state.tasks.insert(
        id,
        serde_json::from_value::<TaskView>(json!({
            "task": id,
            "group": board,
            "root_message": Id::new(),
            "thread": Id::new(),
            "owner": owner,
            "assignee": null,
            "tags": [],
            "needs": [],
            "state": "ready",
            "active_run": null,
            "claimed_by": null,
            "created": Timestamp::UNIX_EPOCH,
            "changed_seq": Seq::from_i64(changed_seq).unwrap(),
        }))
        .expect("a Task view"),
    );
    id
}

fn seed_memory(
    state: &mut State,
    bot: Id,
    author: Id,
    scope: &str,
    scope_id: Option<Id>,
    text: &str,
) -> Id {
    let id = Id::new();
    state.memories.insert(
        id,
        serde_json::from_value::<MemoryView>(json!({
            "memory": id,
            "bot": bot,
            "kind": "rule",
            "scope": scope,
            "scope_id": scope_id,
            "author": author,
            "author_bot": false,
            "acting": author,
            "source": Id::new(),
            "source_kind": "message",
            "text": text,
            "at": Timestamp::UNIX_EPOCH,
            "seq": Seq::from_i64(1).unwrap(),
            "superseded": false,
            "superseded_by": null,
        }))
        .expect("a Memory view"),
    );
    id
}

fn seed_secrets(state: &mut State, owner: Id, chat: Id) {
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
    state.messages =
        HistoryCollection::from_complete([serde_json::from_value::<MessageView>(json!({
            "id": Id::new(),
            "chat": chat,
            "author": {"kind": "user", "id": owner},
            "acting": null,
            "text": "CHAT-BODY-SENTINEL do not read this sentence",
            "file": null,
            "at": Timestamp::UNIX_EPOCH,
            "seq": Seq::from_i64(1).unwrap(),
            "run": null,
            "runs": [],
        }))
        .expect("a Message view")]);
    state.files = HistoryCollection::from_complete([serde_json::from_value::<
        crate::state::FileView,
    >(json!({
        "id": Id::new(),
        "chat": chat,
        "name": "FILE-NAME-SENTINEL.txt",
        "media_type": "text/plain",
        "size": 12,
        "sha256": "a".repeat(64),
        "author": {"kind": "user", "id": owner},
        "acting": null,
        "at": Timestamp::UNIX_EPOCH,
        "seq": Seq::from_i64(1).unwrap(),
    }))
    .expect("a File view")]);
}

/// Seeds the rich Owner scene used by the context and cache tests.
async fn rich_space(screen: bool, reads_images: bool) -> (TestSpace, Account, Id, Provider) {
    let space = TestSpace::open().await;
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    seed_model(&space, provider.base_url.clone(), reads_images).await;
    let owner = account(true);
    let bot = {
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
        bot
    };
    (space, owner, bot, provider)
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
async fn context_is_redacted_bounded_and_carries_the_callers_own_view() {
    let (space, owner, bot, provider) = rich_space(true, true).await;
    let other = account(false);
    let chat;
    let private_board;
    let other_guideline;
    let other_bot_guideline;
    let oldest_board;
    {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &other, "member");
        chat = state.chats.keys().next().copied().expect("the Bot Chat");
        let other_chat = seed_chat(&mut state, other.id, bot);
        // The Bot's enabled Skills and connected MCP servers contribute names only.
        let (skill, server) = (Id::new(), Id::new());
        state.skills.push(crate::state::SkillView {
            id: skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "资料整理".to_owned(),
            description: "整理资料".to_owned(),
            body: String::new(),
            scripts: Vec::new(),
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
        // Three recent Boards of the caller plus an older one; another User's
        // private Board must never enter the context.
        let newest = seed_board(&mut state, owner.id, "B-NEWEST", "DESC-NEWEST");
        let middle = seed_board(&mut state, owner.id, "B-MIDDLE", "DESC-MIDDLE");
        let third = seed_board(&mut state, owner.id, "B-THIRD", "DESC-THIRD");
        oldest_board = seed_board(&mut state, owner.id, "B-OLDEST", "DESC-OLDEST");
        seed_task(&mut state, newest, owner.id, 30);
        seed_task(&mut state, middle, owner.id, 20);
        seed_task(&mut state, third, owner.id, 10);
        seed_task(&mut state, oldest_board, owner.id, 1);
        private_board = seed_board(
            &mut state,
            other.id,
            "PRIVATE-BOARD-SENTINEL",
            "PRIVATE-DESC-SENTINEL",
        );
        // The owner's Guidelines are read up to 300 characters; another
        // User's and another Bot's are private.
        seed_memory(
            &mut state,
            bot,
            owner.id,
            "owner",
            None,
            &format!("GUIDE-SENTINEL {} GUIDE-END-SENTINEL", "g".repeat(400)),
        );
        other_guideline = seed_memory(
            &mut state,
            bot,
            other.id,
            "user",
            Some(other_chat),
            "OTHER-USER-GUIDELINE-SENTINEL",
        );
        let other_computer = state.computers.keys().next().copied().unwrap();
        let (other_bot, _) = seed_bot(&mut state, other.id, other_computer, "Other Bot", false);
        other_bot_guideline = seed_memory(
            &mut state,
            other_bot,
            other.id,
            "owner",
            None,
            "OTHER-BOT-GUIDELINE-SENTINEL",
        );
        seed_secrets(&mut state, owner.id, chat);
        assert!(state.boards.contains_key(&private_board));
    }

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
        let context: Value = serde_json::from_str(input).expect("the context is JSON");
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
        assert!(
            description.chars().count() <= 500,
            "the description truncates at 500 characters"
        );
        assert!(
            !input.contains("DESC-END-SENTINEL"),
            "characters past 500 stay out of the context"
        );
        let instructions = context["bot"]["working_instructions"]
            .as_str()
            .expect("working instructions");
        assert!(instructions.starts_with("INSTR-SENTINEL"));
        assert!(instructions.chars().count() <= 500);
        assert!(!input.contains("INSTR-END-SENTINEL"));
        assert_eq!(context["capabilities"]["computer_kind"], "local");
        assert_eq!(context["capabilities"]["has_screen"], true);
        assert_eq!(context["capabilities"]["reads_images"], true);
        assert_eq!(
            context["capabilities"]["enabled_skills"],
            json!(["资料整理"])
        );
        assert_eq!(context["capabilities"]["connected_mcp"], json!(["mailbox"]));
        let boards = context["user_context"]["recent_boards"]
            .as_array()
            .expect("recent boards");
        assert_eq!(boards.len(), 3, "only the three most recent Boards appear");
        assert_eq!(boards[0]["title"], "B-NEWEST");
        assert_eq!(boards[1]["title"], "B-MIDDLE");
        assert_eq!(boards[2]["title"], "B-THIRD");
        assert!(!input.contains("B-OLDEST"));
        let guidelines = context["user_context"]["owner_guidelines"]
            .as_str()
            .expect("owner guidelines");
        assert!(guidelines.starts_with("GUIDE-SENTINEL"));
        assert!(guidelines.chars().count() <= 300);
        assert!(!input.contains("GUIDE-END-SENTINEL"));

        // None of the Vault, Chat, File, private Board, or foreign Memory content
        // reaches the Provider.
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
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::Review);
    assert_eq!(rows[0].run_id, None);
    // Keep the seeded identifiers live for the test's intent.
    let _ = (
        other.id,
        private_board,
        other_guideline,
        other_bot_guideline,
        oldest_board,
    );
}

#[tokio::test]
async fn a_shared_bot_keeps_the_owners_guidelines_out_of_another_users_context() {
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
        seed_memory(
            &mut state,
            bot,
            owner.id,
            "owner",
            None,
            "OWNER-ONLY-GUIDELINE-SENTINEL",
        );
        bot
    };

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
    let (space, owner, bot, provider) = rich_space(true, true).await;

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
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "a missing Model writes no usage row"
    );
    let provider = fake_provider(Duration::ZERO, ZH_REPLY).await;
    // reads_images stays false on both sides, so the redacted context
    // fingerprint is the same before and after the Model appears.
    seed_model(&space, provider.base_url.clone(), false).await;
    let connected = result_of(&space, &owner, command(bot, "zh")).await;
    assert!(connected.from_model);
    assert_eq!(connected.suggestions.len(), 3);
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);

    // A Model reply that is not a JSON string array falls back and is not
    // cached anywhere: the raw reply bypasses the assist cache and the command
    // cache keeps only validated answers, so the next refresh retries.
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
        2,
        "an invalid reply is not cached, so the refresh retries the Provider"
    );
    assert_eq!(space.plane.suggestions.len(), 0);
}

#[tokio::test]
async fn an_off_spec_or_empty_reply_is_not_cached_and_retries() {
    let expected_static = vec![
        "帮我理清今天最该先做的一件事".to_owned(),
        "告诉我你现在最能帮上忙的事".to_owned(),
        "把本周要做的事排成几步按时跟进".to_owned(),
    ];
    // Three valid JSON strings that fail the strict rules: the first has no
    // imperative verb start. A refresh must ask the Model again.
    let off_spec = r#"["今天最该先做的一件事需要理清","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#;
    for reply in [off_spec, ""] {
        // An empty reply is retried upstream until the assist budget ends, so
        // keep that case on the short timeout to stay fast.
        let space = if reply.is_empty() {
            TestSpace::open_with_assist_timeout(Duration::from_millis(50)).await
        } else {
            TestSpace::open().await
        };
        let provider = fake_provider(Duration::ZERO, reply).await;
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
            assert!(!fallback.from_model, "reply {reply:?} falls back");
            assert_eq!(fallback.suggestions, expected_static);
            let now = provider.bodies.lock().unwrap().len();
            assert!(
                now > calls,
                "reply {reply:?} is not cached, so the second call retries"
            );
            calls = now;
        }
        assert_eq!(
            space.plane.suggestions.len(),
            0,
            "neither the command cache nor the assist cache keeps it"
        );
    }
}

#[tokio::test]
async fn a_timed_out_model_reply_falls_back_silently() {
    let space = TestSpace::open_with_assist_timeout(Duration::from_millis(50)).await;
    let provider = fake_provider(Duration::from_millis(200), ZH_REPLY).await;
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
        })
        .unwrap(),
        json!({"suggestions": ["a"]}),
        "a fallback omits the flag an older reader does not know"
    );
}
