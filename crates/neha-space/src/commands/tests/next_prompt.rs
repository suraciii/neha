//! The read-only `chat_next_prompt` command: gates, caching, single-flight,
//! cancellation, validation, redaction, and privacy.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::clock::{Clock, ManualClock};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, ComputerSharing, EventDraft, EventKind};
use neha::surface::{ChatNextPrompt, ChatNextPromptCancel, CommandCall};
use neha::time::Timestamp;
use neha::usage::{ProviderScope, UsageCallKind};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use super::super::fixtures::{TestSpace, account, bot_view, refused};
use super::super::next_prompt::{MAX_INPUT_TOKENS, NextPromptKey, SYSTEM_PROMPT};
use super::super::suggestions::estimate_tokens;
use super::super::*;
use crate::identity::Session;
use neha_record::state::{ChatView, ModelView, ProviderView, State, UserView};
use neha_record::store::AppendRequest;
use neha_space_api::responses::ChatNextPromptResult;

const ZH_REPLY: &str = r#"{"show":"yes","message":"再画一张竖版封面"}"#;
const NO_REPLY: &str = r#"{"show":"no","message":""}"#;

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

struct Provider {
    base_url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
    arrived: Arc<Notify>,
    release: Arc<watch::Sender<bool>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Provider {
    /// Waits until the Provider has received one request, without polling or
    /// sleeping, so concurrency tests synchronize on the real arrival.
    async fn wait_for_request(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.arrived.notified())
            .await
            .expect("the Provider received the request");
    }

    /// Lets every request waiting on the gate answer normally.
    fn release(&self) {
        self.release.send_replace(true);
    }
}

async fn fake_provider(reply: &'static str, blocked: bool) -> Provider {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let arrived = Arc::new(Notify::new());
    let (release_tx, _) = watch::channel(!blocked);
    let release = Arc::new(release_tx);
    let arrived_for_request = Arc::clone(&arrived);
    let release_for_request = Arc::clone(&release);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            let arrived = Arc::clone(&arrived_for_request);
            let release = Arc::clone(&release_for_request);
            async move {
                recorded.lock().unwrap().push(body);
                arrived.notify_one();
                let mut released = release.subscribe();
                while !*released.borrow() {
                    if released.changed().await.is_err() {
                        break;
                    }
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
        arrived,
        release,
        task,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    computer: Id,
    provider: Provider,
}

async fn open_fixture(
    space: TestSpace,
    reply: &'static str,
    blocked: bool,
    thinking: Option<Value>,
) -> Fixture {
    let provider = fake_provider(reply, blocked).await;
    seed_model(&space, provider.base_url.clone(), thinking).await;
    let owner = account(true);
    let (bot, chat, computer) = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id);
        let (bot, chat) = seed_bot(&mut state, owner.id, computer, "资料助手");
        (bot, chat, computer)
    };
    Fixture {
        space,
        owner,
        bot,
        chat,
        computer,
        provider,
    }
}

async fn simple_fixture(reply: &'static str, blocked: bool) -> Fixture {
    open_fixture(TestSpace::open().await, reply, blocked, None).await
}

async fn seed_model(space: &TestSpace, base_url: String, thinking: Option<Value>) {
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
    let mut model_json = json!({
        "id": model_id,
        "provider": provider_id,
        "name": "assist-model",
        "context_limit": 8_000,
        "max_output": 512,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "scope": ProviderScope::Space,
        "pricing": {"input": 1_000_000, "output": 1_000_000},
        "is_default": true,
    });
    if let Some(thinking) = thinking {
        model_json["thinking"] = thinking;
    }
    let model: ModelView = serde_json::from_value(model_json).unwrap();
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

fn seed_computer(state: &mut State, owner: Id) -> Id {
    let id = Id::new();
    let view = neha_record::entities::recorded_computer(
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
    state.computers.insert(id, view);
    state.computer_order.push(id);
    id
}

fn seed_bot(state: &mut State, owner: Id, computer: Id, name: &str) -> (Id, Id) {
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
    state.primary_bots.insert(owner, id);
    (id, chat)
}

async fn record_message(
    space: &TestSpace,
    chat: Id,
    author: Author,
    text: &str,
    at: Option<Timestamp>,
    reply_to: Option<Id>,
    source_channel: Option<&str>,
) -> Id {
    let message = Id::new();
    let mut data = json!({
        "message": message,
        "chat": chat,
        "text": text,
        "mentions": [],
        "all_bots": false,
    });
    if let Some(reply_to) = reply_to {
        data["reply_to"] = json!(reply_to);
    }
    if let Some(channel) = source_channel {
        data["source_channel"] = json!(channel);
    }
    let mut draft = EventDraft::new(EventKind::MessageAdded, author, data)
        .at_version(EventKind::MessageAdded.supported_version());
    if matches!(author, Author::Bot(_)) {
        draft = draft.acting(
            space
                .plane
                .state
                .read()
                .unwrap()
                .users
                .keys()
                .next()
                .copied()
                .expect("a seeded User for the Bot's acting owner"),
        );
    }
    let mut request = AppendRequest::new(Id::new(), "next-prompt-message".to_owned(), vec![draft]);
    if let Some(at) = at {
        request = request.with_at(at);
    }
    space.plane.store.append(request).await.unwrap();
    message
}

async fn record_group(
    space: &TestSpace,
    owner: &Account,
    bot: Id,
    member: Option<Id>,
    archived: bool,
) -> Id {
    let group = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner.id),
            json!({"group": group, "owner": owner.id, "name": "Team"}),
        ),
        EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(owner.id),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
        ),
    ];
    if let Some(member) = member {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(owner.id),
            json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
                "role": "post",
            }),
        ));
    }
    if archived {
        drafts.push(EventDraft::new(
            EventKind::GroupArchived,
            Author::User(owner.id),
            json!({"group": group, "archived": true}),
        ));
    }
    space
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "next-prompt-group".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    group
}

async fn record_working_subagent_run(
    space: &TestSpace,
    owner: &Account,
    bot: Id,
    chat: Id,
    message: Id,
) -> Id {
    let run = Id::new();
    let subagent = Id::new();
    space
        .record(
            Id::new(),
            "next-prompt-subagent-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": run,
                        "message": message,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent,
                        "subagent_title": "Helper",
                        "input": "do the work",
                    }),
                )
                .acting(owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": run,
                        "message": message,
                        "subagent": subagent,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    run
}

fn command(chat: Id, thread: Option<Id>, last_message_id: Id, locale: Option<&str>) -> CommandCall {
    CommandCall::ChatNextPrompt(ChatNextPrompt {
        chat,
        thread,
        last_message_id,
        locale: locale.map(str::to_owned),
    })
}

fn cancel_command(chat: Id, thread: Option<Id>, last_message_id: Id) -> CommandCall {
    CommandCall::ChatNextPromptCancel(ChatNextPromptCancel {
        chat,
        thread,
        last_message_id,
    })
}

async fn result_of(space: &TestSpace, owner: &Account, call: CommandCall) -> ChatNextPromptResult {
    let outcome = execute(&space.context(), owner, &session(), Id::new(), call)
        .await
        .expect("chat_next_prompt answers");
    serde_json::from_value(outcome.result).expect("the answer fits its declared type")
}

async fn suggest(
    fixture: &Fixture,
    last_message_id: Id,
    locale: Option<&str>,
) -> ChatNextPromptResult {
    result_of(
        &fixture.space,
        &fixture.owner,
        command(fixture.chat, None, last_message_id, locale),
    )
    .await
}

async fn wait_for_waiters(space: &TestSpace, key: NextPromptKey, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while space.plane.next_prompt.waiters(key) < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("callers share the flight");
}

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<Vec<String>>>>);

struct LogFields(Vec<String>);

impl tracing::field::Visit for LogFields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push(format!("{}={value}", field.name()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.push(format!("{}={value}", field.name()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::layer::Layer<S> for CapturedLogs {
    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::TRACE)
    }

    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut fields = LogFields(vec![format!("level={}", event.metadata().level())]);
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
}

impl CapturedLogs {
    fn contents(&self) -> String {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|fields| fields.join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[tokio::test]
async fn a_valid_suggestion_is_returned_cached_and_keeps_private_data_out() {
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let secret = "sk-proj-Abc123defGHI456jkl012345";
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        &format!("帮我整理这份内容 {secret}"),
        None,
        None,
        None,
    )
    .await;
    // File metadata and app context live beside the Message text; the command
    // must read only the text.
    let file = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-file",
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(fixture.owner.id),
                json!({
                    "file": file,
                    "chat": fixture.chat,
                    "name": "SECRET-FILE-NAME.txt",
                    "media_type": "text/plain",
                    "size": 12,
                    "sha256": "a".repeat(64),
                }),
            )],
            json!({}),
        )
        .await;
    let reply = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-reply",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": reply,
                        "chat": fixture.chat,
                        "text": "已经整理好了，还差封面。",
                        "reply_to": user,
                        "file": file,
                        "app_context": [{"message": user, "text": "APP-CONTEXT-SENTINEL"}],
                        "mentions": [],
                        "all_bots": false,
                    }),
                )
                .at_version(EventKind::MessageAdded.supported_version())
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;

    let seq_before = fixture.space.plane.store.record().last_seq().await.unwrap();
    use tracing::instrument::WithSubscriber as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    let logs = CapturedLogs::default();
    let dispatch: tracing::Dispatch = tracing_subscriber::registry().with(logs.clone()).into();
    let answer = async {
        // Warm the production log callsite inside this local subscriber and
        // let any concurrent first registration in a parallel test finish
        // before rebuilding callsite interest under this subscriber.
        assert_eq!(suggest(&fixture, user, Some("zh")).await.message, None);
        assert!(fixture.provider.bodies.lock().unwrap().is_empty());
        tracing::callsite::rebuild_interest_cache();
        suggest(&fixture, reply, Some("zh-CN")).await
    }
    .with_subscriber(dispatch)
    .await;
    assert_eq!(answer.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(
        fixture.space.plane.store.record().last_seq().await.unwrap(),
        seq_before,
        "chat_next_prompt records no event"
    );
    assert_eq!(fixture.space.plane.next_prompt.len(), 1);

    {
        let bodies = fixture.provider.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        let body = &bodies[0];
        let messages = body["messages"].as_array().expect("chat messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], SYSTEM_PROMPT);
        assert_eq!(messages[1]["role"], "user");
        let input = messages[1]["content"].as_str().expect("text payload");
        assert!(
            estimate_tokens(SYSTEM_PROMPT) + estimate_tokens(input) <= MAX_INPUT_TOKENS,
            "system + user must fit the 1500-token budget"
        );
        assert!(!input.contains(secret), "the credential must be masked");
        assert!(input.contains("[redacted]"));
        assert!(!input.contains("APP-CONTEXT-SENTINEL"));
        assert!(!input.contains("SECRET-FILE-NAME"));
        assert!(!input.contains(&file.to_string()));
        assert_eq!(body["max_tokens"].as_u64(), Some(128));
        assert!(body.get("reasoning_effort").is_none());
        assert!(
            body.get("tools")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        );
        let payload: Value = serde_json::from_str(input).unwrap();
        assert_eq!(payload["locale"], json!("zh"));
        assert_eq!(payload["messages"].as_array().unwrap().len(), 2);
    }

    // The answer is cached for the same key and does not call the Model again.
    let cached = suggest(&fixture, reply, Some("zh-CN")).await;
    assert_eq!(cached.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(fixture.provider.bodies.lock().unwrap().len(), 1);

    // Usage lands on the existing review ledger and carries no suggestion text.
    let rows = fixture
        .space
        .plane
        .store
        .usage()
        .usage_records(Some(fixture.owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::Review);

    let logs = logs.contents();
    assert!(logs.contains("assist.next_prompt"), "logs: {logs}");
    assert!(
        logs.contains(&format!("chat_id={}", fixture.chat)),
        "logs: {logs}"
    );
    assert!(logs.contains("outcome=suggested"), "logs: {logs}");
    assert!(!logs.contains("再画一张竖版封面"), "logs: {logs}");
    assert!(!logs.contains(secret), "logs: {logs}");
}

#[tokio::test]
async fn a_valid_no_answer_is_negatively_cached_and_invalid_replies_cool_down() {
    let fixture = simple_fixture(NO_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "今天先到这里",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "好的，今天就到这里。",
        None,
        Some(user),
        None,
    )
    .await;
    let first = suggest(&fixture, reply, Some("zh")).await;
    assert_eq!(first.message, None);
    let second = suggest(&fixture, reply, Some("zh")).await;
    assert_eq!(second.message, None);
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        1,
        "a valid show:no is cached for five minutes and does not bill again"
    );
    assert_eq!(fixture.space.plane.next_prompt.len(), 1);

    // An invalid JSON reply is not cached and cools the key for sixty seconds.
    let fixture = simple_fixture("not json", false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我看看下一步",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "已经处理完了。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert_eq!(fixture.provider.bodies.lock().unwrap().len(), 1);
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        1,
        "the failure cooldown prevents repeated billing"
    );
    assert_eq!(fixture.space.plane.next_prompt.len(), 0);
    fixture.space.plane.next_prompt.clear_failures_for_test();
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert_eq!(fixture.provider.bodies.lock().unwrap().len(), 2);
    assert_eq!(fixture.space.plane.next_prompt.len(), 0);
}

#[tokio::test]
async fn a_timeout_is_silent_cools_down_and_writes_no_result_cache() {
    let space = TestSpace::builder()
        .assist_timeout(Duration::from_millis(50))
        .open()
        .await;
    let fixture = open_fixture(space, ZH_REPLY, true, None).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我继续",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "继续吧。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    let bodies_after_first = fixture.provider.bodies.lock().unwrap().len();
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        bodies_after_first,
        "a timeout cools the key instead of billing on every retry"
    );
    assert_eq!(fixture.space.plane.next_prompt.len(), 0);
}

#[tokio::test]
async fn concurrent_callers_share_one_flight_and_only_the_last_cancel_aborts() {
    let fixture = simple_fixture(ZH_REPLY, true).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我写下一步",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "写好了初稿。",
        None,
        Some(user),
        None,
    )
    .await;
    let space = Arc::new(fixture.space);
    let owner = fixture.owner;
    let chat = fixture.chat;
    let first_call = command(chat, None, reply, Some("zh"));
    let first = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(async move {
            execute(&space.context(), &owner, &session(), Id::new(), first_call).await
        })
    };
    fixture.provider.wait_for_request().await;
    let second_call = command(chat, None, reply, Some("zh"));
    let second = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(async move {
            execute(&space.context(), &owner, &session(), Id::new(), second_call).await
        })
    };
    let key = NextPromptKey {
        account: owner.id,
        chat,
        thread: None,
        last_message_id: reply,
    };
    wait_for_waiters(&space, key, 2).await;
    let cancel_one = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        cancel_command(chat, None, reply),
    )
    .await
    .unwrap();
    assert_eq!(cancel_one.result, json!({"cancelled": true}));
    fixture.provider.release();
    let first = first.await.unwrap().unwrap();
    let second = second.await.unwrap().unwrap();
    let first: ChatNextPromptResult = serde_json::from_value(first.result).unwrap();
    let second: ChatNextPromptResult = serde_json::from_value(second.result).unwrap();
    assert_eq!(first.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(second.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        1,
        "two callers share one upstream request"
    );
    let cancel_after = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        cancel_command(chat, None, reply),
    )
    .await
    .unwrap();
    assert_eq!(cancel_after.result, json!({"cancelled": false}));
}

#[tokio::test]
async fn cancelling_the_last_waiter_aborts_the_request_without_cache_or_cooldown() {
    let fixture = simple_fixture(ZH_REPLY, true).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我写下一步",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "写好了初稿。",
        None,
        Some(user),
        None,
    )
    .await;
    let space = Arc::new(fixture.space);
    let owner = fixture.owner;
    let chat = fixture.chat;
    let call = command(chat, None, reply, Some("zh"));
    let task = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(
            async move { execute(&space.context(), &owner, &session(), Id::new(), call).await },
        )
    };
    fixture.provider.wait_for_request().await;
    let cancel = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        cancel_command(chat, None, reply),
    )
    .await
    .unwrap();
    assert_eq!(cancel.result, json!({"cancelled": true}));
    let answer = task.await.unwrap().unwrap();
    let answer: ChatNextPromptResult = serde_json::from_value(answer.result).unwrap();
    assert_eq!(answer.message, None);
    assert_eq!(space.plane.next_prompt.len(), 0);
    assert_eq!(space.plane.next_prompt.in_flight_for_test(), 0);
    // A cancellation records no cooldown, so clearing the draft can ask again.
    fixture.provider.release();
    let again = result_of(&space, &owner, command(chat, None, reply, Some("zh"))).await;
    assert_eq!(again.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(fixture.provider.bodies.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn dropping_a_waiter_keeps_the_leader_flight_and_its_cancel_slot() {
    let fixture = simple_fixture(ZH_REPLY, true).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我写下一步",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "写好了初稿。",
        None,
        Some(user),
        None,
    )
    .await;
    let space = Arc::new(fixture.space);
    let owner = fixture.owner;
    let chat = fixture.chat;
    let leader_call = command(chat, None, reply, Some("zh"));
    let leader = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(async move {
            execute(&space.context(), &owner, &session(), Id::new(), leader_call).await
        })
    };
    fixture.provider.wait_for_request().await;
    let waiter_call = command(chat, None, reply, Some("zh"));
    let waiter = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(async move {
            execute(&space.context(), &owner, &session(), Id::new(), waiter_call).await
        })
    };
    let key = NextPromptKey {
        account: owner.id,
        chat,
        thread: None,
        last_message_id: reply,
    };
    wait_for_waiters(&space, key, 2).await;

    // The waiter disconnects before the leader finishes. Its guard must not
    // evict the live flight or abort the leader.
    waiter.abort();
    assert!(matches!(waiter.await, Err(error) if error.is_cancelled()));
    assert_eq!(space.plane.next_prompt.waiters(key), 1);
    assert_eq!(space.plane.next_prompt.in_flight_for_test(), 1);

    // The leader's own cancel still finds the flight and aborts upstream.
    let cancel = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        cancel_command(chat, None, reply),
    )
    .await
    .unwrap();
    assert_eq!(cancel.result, json!({"cancelled": true}));
    let answer = leader.await.unwrap().unwrap();
    let answer: ChatNextPromptResult = serde_json::from_value(answer.result).unwrap();
    assert_eq!(answer.message, None);
    assert_eq!(space.plane.next_prompt.in_flight_for_test(), 0);
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        1,
        "the dropped waiter did not start a second upstream request"
    );
}

#[tokio::test]
async fn another_accounts_cancel_does_not_abort_the_owners_flight() {
    let fixture = simple_fixture(ZH_REPLY, true).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我写下一步",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "写好了初稿。",
        None,
        Some(user),
        None,
    )
    .await;
    let stranger = account(false);
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        seed_user(&mut state, &stranger, "member");
    }
    let space = Arc::new(fixture.space);
    let owner = fixture.owner;
    let chat = fixture.chat;
    let call = command(chat, None, reply, Some("zh"));
    let task = {
        let space = Arc::clone(&space);
        let owner = owner.clone();
        tokio::spawn(
            async move { execute(&space.context(), &owner, &session(), Id::new(), call).await },
        )
    };
    fixture.provider.wait_for_request().await;
    let stranger_cancel = execute(
        &space.context(),
        &stranger,
        &session(),
        Id::new(),
        cancel_command(chat, None, reply),
    )
    .await
    .unwrap();
    assert_eq!(stranger_cancel.result, json!({"cancelled": false}));
    let key = NextPromptKey {
        account: owner.id,
        chat,
        thread: None,
        last_message_id: reply,
    };
    assert_eq!(space.plane.next_prompt.waiters(key), 1);
    assert_eq!(space.plane.next_prompt.in_flight_for_test(), 1);
    fixture.provider.release();
    let answer = task.await.unwrap().unwrap();
    let answer: ChatNextPromptResult = serde_json::from_value(answer.result).unwrap();
    assert_eq!(answer.message.as_deref(), Some("再画一张竖版封面"));
    assert_eq!(fixture.provider.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn state_gates_return_silent_none_and_permission_returns_not_found() {
    // Another User cannot read this Chat: not_found, not a silent None.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "你好",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "你好，有什么可以帮你？",
        None,
        Some(user),
        None,
    )
    .await;
    let stranger = account(false);
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        seed_user(&mut state, &stranger, "member");
    }
    let error = refused(
        execute(
            &fixture.space.context(),
            &stranger,
            &session(),
            Id::new(),
            command(fixture.chat, None, reply, Some("zh")),
        )
        .await,
    );
    assert_eq!(error.test_code(), ErrorCode::NotFound);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // The latest Message must be the named Bot reply: when the latest
    // Message is a User Message, even passing its own id is silent.
    let user_only = simple_fixture(ZH_REPLY, false).await;
    let latest_user = record_message(
        &user_only.space,
        user_only.chat,
        Author::User(user_only.owner.id),
        "最新一条是用户消息",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        suggest(&user_only, latest_user, Some("zh")).await.message,
        None
    );
    assert!(user_only.provider.bodies.lock().unwrap().is_empty());
    let mismatched = suggest(&fixture, Id::new(), Some("zh")).await;
    assert_eq!(mismatched.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // An archived Group is silent and never calls the Model.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let group = record_group(&fixture.space, &fixture.owner, fixture.bot, None, true).await;
    let user = record_message(
        &fixture.space,
        group,
        Author::User(fixture.owner.id),
        "帮我看看",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        group,
        Author::Bot(fixture.bot),
        "看好了。",
        None,
        Some(user),
        None,
    )
    .await;
    let archived = result_of(
        &fixture.space,
        &fixture.owner,
        command(group, Some(user), reply, Some("zh")),
    )
    .await;
    assert_eq!(archived.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // An active Run blocks the suggestion.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我继续",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "继续中。",
        None,
        Some(user),
        None,
    )
    .await;
    let run = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "chat": fixture.chat,
                        "bot": fixture.bot,
                        "command": run,
                        "message": user,
                        "origin": "user",
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        suggest(&fixture, reply, Some("zh")).await.message,
        None,
        "an active main Run blocks the suggestion"
    );
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pending_subagent_requests_block_the_suggestion() {
    // A pending Approval on a working Subagent Run blocks, proving the
    // pending_approvals gate rather than the active main Run gate.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我执行",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "需要确认一下。",
        None,
        Some(user),
        None,
    )
    .await;
    let run = record_working_subagent_run(
        &fixture.space,
        &fixture.owner,
        fixture.bot,
        fixture.chat,
        user,
    )
    .await;
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-subagent-approval",
            vec![
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(fixture.bot),
                    json!({
                        "approval": Id::new(),
                        "run": run,
                        "bot": fixture.bot,
                        "computer": fixture.computer,
                        "chat": fixture.chat,
                        "acting": fixture.owner.id,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": "shell",
                        "arguments": {"command": "true"},
                        "summary": "shell: true",
                        "reason": "rule",
                        "rule": null,
                        "lasting_scope": null,
                        "cautions": [],
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A pending control request blocks.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我接管",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "需要你登录一下。",
        None,
        Some(user),
        None,
    )
    .await;
    let run = record_working_subagent_run(
        &fixture.space,
        &fixture.owner,
        fixture.bot,
        fixture.chat,
        user,
    )
    .await;
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-subagent-control",
            vec![
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "reason": "control_request",
                        "text": "Please sign in.",
                        "request": Id::new(),
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A pending Question blocks.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我选一个",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "需要你确认。",
        None,
        Some(user),
        None,
    )
    .await;
    let run = record_working_subagent_run(
        &fixture.space,
        &fixture.owner,
        fixture.bot,
        fixture.chat,
        user,
    )
    .await;
    let question = Id::new();
    let card = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-subagent-question",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": card,
                        "chat": fixture.chat,
                        "text": "Which folder?",
                        "run": run,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Which folder?"},
                        },
                    }),
                )
                .acting(fixture.owner.id),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(fixture.bot),
                    json!({
                        "question": question,
                        "message": card,
                        "run": run,
                        "chat": fixture.chat,
                        "bot": fixture.bot,
                        "acting": fixture.owner.id,
                        "step": 1,
                        "index": 0,
                        "call": "ask",
                        "input": {"text": "Which folder?"},
                        "expires_at": null,
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A pending Vault request blocks.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我保存密钥",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "需要一把密钥。",
        None,
        Some(user),
        None,
    )
    .await;
    let run = record_working_subagent_run(
        &fixture.space,
        &fixture.owner,
        fixture.bot,
        fixture.chat,
        user,
    )
    .await;
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-subagent-vault",
            vec![
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(fixture.bot),
                    json!({
                        "request": Id::new(),
                        "run": run,
                        "chat": fixture.chat,
                        "bot": fixture.bot,
                        "acting": fixture.owner.id,
                        "step": 1,
                        "index": 0,
                        "call": "call-credential",
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Site API key",
                        "purpose": "Use it to call the site.",
                        "replace": null,
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn board_archived_thread_and_group_main_stream_are_silent() {
    // A Board container is always silent.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let board = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-board",
            vec![
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "board": board,
                        "owner": fixture.owner.id,
                        "name": "Roadmap",
                        "standalone": true,
                        "claimants": [],
                        "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(fixture.owner.id),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": fixture.bot},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let user = record_message(
        &fixture.space,
        board,
        Author::User(fixture.owner.id),
        "帮我看看",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        board,
        Author::Bot(fixture.bot),
        "看好了。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(
        result_of(
            &fixture.space,
            &fixture.owner,
            command(board, None, reply, Some("zh"))
        )
        .await
        .message,
        None
    );
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A Group main stream is silent; a Group Thread is the only Group context.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let group = record_group(&fixture.space, &fixture.owner, fixture.bot, None, false).await;
    let root = record_message(
        &fixture.space,
        group,
        Author::User(fixture.owner.id),
        "请帮我整理",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        group,
        Author::Bot(fixture.bot),
        "整理好了。",
        None,
        Some(root),
        None,
    )
    .await;
    assert_eq!(
        result_of(
            &fixture.space,
            &fixture.owner,
            command(group, None, reply, Some("zh"))
        )
        .await
        .message,
        None
    );
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // An archived Thread is silent.
    fixture
        .space
        .record(
            Id::new(),
            "next-prompt-thread-archive",
            vec![EventDraft::new(
                EventKind::ThreadArchived,
                Author::User(fixture.owner.id),
                json!({
                    "chat": group,
                    "thread": root,
                    "archived": true,
                    "source": "manual",
                }),
            )],
            json!({}),
        )
        .await;
    assert_eq!(
        result_of(
            &fixture.space,
            &fixture.owner,
            command(group, Some(root), reply, Some("zh"))
        )
        .await
        .message,
        None
    );
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn freshness_uses_the_injected_clock_and_group_threads_require_own_speech() {
    let manual = Arc::new(ManualClock::new(Timestamp::now()));
    let clock: Arc<dyn Clock> = manual.clone();
    let space = TestSpace::builder().clock(clock).open().await;
    let fixture = open_fixture(space, ZH_REPLY, false, None).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我写总结",
        Some(manual.now()),
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "总结写好了。",
        Some(manual.now()),
        Some(user),
        None,
    )
    .await;
    assert_eq!(
        suggest(&fixture, reply, Some("zh"))
            .await
            .message
            .as_deref(),
        Some("再画一张竖版封面")
    );
    // Advance past five minutes: the freshness gate runs before the cache.
    manual.advance(Duration::from_secs(6 * 60));
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert_eq!(
        fixture.provider.bodies.lock().unwrap().len(),
        1,
        "a stale reply is rejected without another upstream call"
    );

    // A Group Thread where another member spoke last is silent.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let member = account(false);
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        seed_user(&mut state, &member, "member");
    }
    let group = record_group(
        &fixture.space,
        &fixture.owner,
        fixture.bot,
        Some(member.id),
        false,
    )
    .await;
    let root = record_message(
        &fixture.space,
        group,
        Author::User(member.id),
        "请帮我整理",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        group,
        Author::Bot(fixture.bot),
        "整理好了。",
        None,
        Some(root),
        None,
    )
    .await;
    let other = result_of(
        &fixture.space,
        &fixture.owner,
        command(group, Some(root), reply, Some("zh")),
    )
    .await;
    assert_eq!(other.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A Group Thread where the caller just spoke can suggest.
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let group = record_group(&fixture.space, &fixture.owner, fixture.bot, None, false).await;
    let root = record_message(
        &fixture.space,
        group,
        Author::User(fixture.owner.id),
        "请帮我整理",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        group,
        Author::Bot(fixture.bot),
        "整理好了。",
        None,
        Some(root),
        None,
    )
    .await;
    let own = result_of(
        &fixture.space,
        &fixture.owner,
        command(group, Some(root), reply, Some("zh")),
    )
    .await;
    assert_eq!(own.message.as_deref(), Some("再画一张竖版封面"));
}

#[tokio::test]
async fn thinking_required_models_skip_without_a_fast_level_and_use_512_with_one() {
    // No fast level: the command skips before any Provider request.
    let slow_thinking = json!({
        "levels": [
            {"level": "high", "api": "high"},
            {"level": "max", "api": "max"}
        ]
    });
    let fixture = open_fixture(
        TestSpace::open().await,
        ZH_REPLY,
        false,
        Some(slow_thinking),
    )
    .await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我继续",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "继续吧。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());
    assert!(
        fixture
            .space
            .plane
            .store
            .usage()
            .usage_records(Some(fixture.owner.id), None, false)
            .await
            .unwrap()
            .is_empty()
    );

    // A minimal tier downgrades thinking and widens the output ceiling.
    let fast_thinking = json!({
        "levels": [
            {"level": "minimal", "api": "minimal"},
            {"level": "high", "api": "high"}
        ]
    });
    let fixture = open_fixture(
        TestSpace::open().await,
        ZH_REPLY,
        false,
        Some(fast_thinking),
    )
    .await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "帮我继续",
        None,
        None,
        None,
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "继续吧。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(
        suggest(&fixture, reply, Some("zh"))
            .await
            .message
            .as_deref(),
        Some("再画一张竖版封面")
    );
    let bodies = fixture.provider.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["max_tokens"].as_u64(), Some(512));
    assert_eq!(bodies[0]["reasoning_effort"], json!("minimal"));
}

#[tokio::test]
async fn external_channel_and_missing_model_answers_are_silent() {
    let fixture = simple_fixture(ZH_REPLY, false).await;
    let user = record_message(
        &fixture.space,
        fixture.chat,
        Author::User(fixture.owner.id),
        "来自微信的消息",
        None,
        None,
        Some("weixin"),
    )
    .await;
    let reply = record_message(
        &fixture.space,
        fixture.chat,
        Author::Bot(fixture.bot),
        "收到。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(suggest(&fixture, reply, Some("zh")).await.message, None);
    assert!(fixture.provider.bodies.lock().unwrap().is_empty());

    // A Space with no Model returns silent None and writes no usage.
    let space = TestSpace::open().await;
    let owner = account(true);
    let chat = {
        let mut state = space.plane.state.write().unwrap();
        seed_user(&mut state, &owner, "owner");
        let computer = seed_computer(&mut state, owner.id);
        let (_bot, chat) = seed_bot(&mut state, owner.id, computer, "资料助手");
        chat
    };
    let user = record_message(
        &space,
        chat,
        Author::User(owner.id),
        "你好",
        None,
        None,
        None,
    )
    .await;
    let bot = {
        let state = space.plane.state.read().unwrap();
        state.chats.get(&chat).unwrap().bot
    };
    let reply = record_message(
        &space,
        chat,
        Author::Bot(bot),
        "你好。",
        None,
        Some(user),
        None,
    )
    .await;
    assert_eq!(
        result_of(&space, &owner, command(chat, None, reply, Some("zh")))
            .await
            .message,
        None
    );
    assert!(
        space
            .plane
            .store
            .usage()
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty()
    );
}
