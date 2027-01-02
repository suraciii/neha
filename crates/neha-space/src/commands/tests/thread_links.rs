//! Thread-link trigger pointers and 1:1 single-thread reads.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_bot::ports::{BotModelPort, PrivateModelCall, ResolvedRunModel};
use neha_bot::run::auto_review::{ReviewResolution, ReviewTarget};
use neha_loop::tools::{ASK_USER, GroupReadCall, MemoryCall};
use neha_record::state::{NO_SUCH_READABLE_CONTAINER, SHARED_CROSS_CONTAINER_REFUSAL};
use serde_json::{Value, json};

use super::super::fixtures::TestSpace;
use super::test_support::{pending, vault_recorder};

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

struct Fixture {
    space: TestSpace,
    owner: Id,
    primary: Id,
    specialist: Id,
    primary_chat: Id,
    specialist_chat: Id,
    primary_run: Id,
    specialist_run: Id,
    guest_run: Id,
    shared_run: Id,
    resume_run: Id,
    no_link_run: Id,
    dev_group: Id,
    thread: Id,
    plain_thread: Id,
}

async fn fixture() -> Fixture {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bob = Id::new();
    let computer = Id::new();
    let primary = Id::new();
    let specialist = Id::new();
    let guest = Id::new();
    let primary_chat = Id::new();
    let specialist_chat = Id::new();
    let guest_chat = Id::new();
    let primary_run = Id::new();
    let specialist_run = Id::new();
    let guest_run = Id::new();
    let shared_run = Id::new();
    let resume_run = Id::new();
    let no_link_run = Id::new();
    let dev_group = Id::new();
    let shared_group = Id::new();
    let thread = Id::new();
    let reply = Id::new();
    let plain_thread = Id::new();
    let task = Id::new();
    let primary_msg = Id::new();
    let specialist_msg = Id::new();
    let guest_msg = Id::new();
    let shared_msg = Id::new();
    let resume_msg = Id::new();
    let resume_answer = Id::new();
    let resume_card = Id::new();
    let no_link_msg = Id::new();
    let question = Id::new();
    let url = format!("https://neha.example/?chat={dev_group}&thread={plain_thread}");
    let drafts = vec![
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
                "bot": primary,
                "owner": owner,
                "name": "Neha",
                "computer": computer,
                "chat": primary_chat,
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
                "bot": guest,
                "owner": owner,
                "name": "Guest",
                "computer": computer,
                "chat": guest_chat,
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": primary_chat, "owner": owner, "bot": primary}),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": specialist_chat, "owner": owner, "bot": specialist}),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": guest_chat, "owner": owner, "bot": guest}),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": dev_group, "owner": owner, "name": "neha-dev"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": dev_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": shared_group, "owner": owner, "name": "team-sync"}),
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
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": thread, "chat": dev_group, "text": "Root preview"}),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": reply,
                "chat": dev_group,
                "reply_to": thread,
                "text": "reply text",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": plain_thread, "chat": dev_group, "text": "Plain preview"}),
        ),
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": dev_group,
                "root_message": thread,
                "owner": owner,
                "title": "Ship release",
                "state": "ready",
                "assignee": specialist,
            }),
        )
        .at_version(2),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": primary_msg,
                "chat": primary_chat,
                "text": format!("看下 [Topic](neha:thread/{thread}) 和 {url}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(primary),
            json!({
                "run": primary_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": primary_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(primary),
            json!({
                "run": primary_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": primary_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": specialist_msg,
                "chat": specialist_chat,
                "text": format!("neha:thread/{thread}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(specialist),
            json!({
                "run": specialist_run,
                "chat": specialist_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": specialist_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(specialist),
            json!({
                "run": specialist_run,
                "chat": specialist_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": specialist_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": guest_msg,
                "chat": guest_chat,
                "text": format!("https://neha.example/?chat={dev_group}&thread={thread}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(guest),
            json!({
                "run": guest_run,
                "chat": guest_chat,
                "bot": guest,
                "command": Id::new(),
                "message": guest_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(guest),
            json!({
                "run": guest_run,
                "chat": guest_chat,
                "bot": guest,
                "command": Id::new(),
                "message": guest_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": shared_msg,
                "chat": shared_group,
                "text": format!("neha:thread/{thread}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(specialist),
            json!({
                "run": shared_run,
                "chat": shared_group,
                "bot": specialist,
                "command": Id::new(),
                "message": shared_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(specialist),
            json!({
                "run": shared_run,
                "chat": shared_group,
                "bot": specialist,
                "command": Id::new(),
                "message": shared_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": no_link_msg,
                "chat": primary_chat,
                "text": "no links in this message",
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(primary),
            json!({
                "run": no_link_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": no_link_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(primary),
            json!({
                "run": no_link_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": no_link_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": resume_msg,
                "chat": primary_chat,
                "text": format!("https://neha.example/?chat={dev_group}&thread={plain_thread}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(primary),
            json!({
                "run": resume_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": resume_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(primary),
            json!({
                "run": resume_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": resume_msg,
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunReply,
            Author::Bot(primary),
            json!({
                "run": resume_run,
                "step": 1,
                "content": "Which folder?",
                "calls": [{
                    "call": "q-1",
                    "tool": ASK_USER,
                    "arguments": {"text": "Which folder?"},
                }],
                "usage": null,
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::Bot(primary),
            json!({
                "message": resume_card,
                "chat": primary_chat,
                "run": resume_run,
                "text": "Which folder?",
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Which folder?"},
                },
            }),
        )
        .acting(owner),
        draft(
            EventKind::QuestionRequested,
            Author::Bot(primary),
            json!({
                "question": question,
                "message": resume_card,
                "run": resume_run,
                "chat": primary_chat,
                "bot": primary,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "q-1",
                "input": {"text": "Which folder?"},
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": resume_answer,
                "chat": primary_chat,
                "text": "Use the existing folder",
            }),
        ),
        draft(
            EventKind::QuestionDecided,
            Author::User(owner),
            json!({
                "question": question,
                "run": resume_run,
                "user": owner,
                "message": resume_answer,
                "decision": {"kind": "answered", "text": "Use the existing folder"},
            }),
        )
        .acting(owner),
    ];
    space
        .record(Id::new(), "thread-link-fixture", drafts, json!({}))
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.primary_bots.insert(owner, primary);
        for run in [
            primary_run,
            specialist_run,
            guest_run,
            shared_run,
            resume_run,
            no_link_run,
        ] {
            state.runs.get_mut(&run).unwrap().origin_attended = true;
        }
    }
    Fixture {
        space,
        owner,
        primary,
        specialist,
        primary_chat,
        specialist_chat,
        primary_run,
        specialist_run,
        guest_run,
        shared_run,
        resume_run,
        no_link_run,
        dev_group,
        thread,
        plain_thread,
    }
}

fn origins() -> Vec<String> {
    vec!["https://neha.example".to_owned()]
}

async fn ask(space: &TestSpace, run: Id, request: &MemoryCall) -> Value {
    let scope = {
        let state = space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, run).unwrap()
    };
    let mcp = neha_bot::run::McpCatalog::build(Vec::new());
    let (text, _) = neha_bot::run::answer(
        space.plane.store.backend(),
        &space.plane.state,
        &scope,
        &mcp,
        request,
    )
    .await
    .unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| json!({"refusal": text}))
}

async fn note_for(fx: &Fixture, run: Id) -> Option<String> {
    note_for_with_origins(fx, run, &origins()).await
}

async fn note_for_with_origins(fx: &Fixture, run: Id, origins: &[String]) -> Option<String> {
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        fx.space.plane.store.as_ref(),
        &fx.space.plane.state,
        run,
    )
    .await
    .unwrap();
    drop(guard);
    neha_bot::run::load_referenced_threads_note(
        fx.space.plane.store.backend(),
        &fx.space.plane.state,
        &snapshot,
        origins,
    )
    .await
    .unwrap()
}

fn single_thread(thread: Id) -> MemoryCall {
    MemoryCall::GroupRead(GroupReadCall {
        group: None,
        thread: Some(thread),
        limit: 20,
        before: None,
    })
}

#[tokio::test]
async fn a_primary_bot_gets_readable_pointer_notes_and_reads_a_single_thread() {
    let fx = fixture().await;
    let note = note_for(&fx, fx.primary_run).await.expect("note");
    assert!(
        note.contains(&format!(
            "[Referenced Thread: title=\"Ship release\" group=\"{}\" group_name=\"neha-dev\" thread=\"{}\" link=\"neha:thread/{}\"]",
            fx.dev_group, fx.thread, fx.thread
        )),
        "bound task title wins: {note}"
    );
    assert!(
        note.contains(&format!(
            "[Referenced Thread: title=\"Plain preview\" group=\"{}\" group_name=\"neha-dev\" thread=\"{}\" link=\"neha:thread/{}\"]",
            fx.dev_group, fx.plain_thread, fx.plain_thread
        )),
        "the HTTPS link becomes a pointer too: {note}"
    );
    let read = ask(&fx.space, fx.primary_run, &single_thread(fx.thread)).await;
    let messages = read["messages"].as_array().expect("messages");
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == json!("Root preview"))
    );
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == json!("reply text"))
    );
}

#[tokio::test]
async fn a_same_group_ordinary_bot_reads_a_single_thread_from_1on1() {
    let fx = fixture().await;
    let note = note_for(&fx, fx.specialist_run).await.expect("note");
    assert!(note.contains("title=\"Ship release\""), "{note}");
    let read = ask(&fx.space, fx.specialist_run, &single_thread(fx.thread)).await;
    assert_eq!(read["messages"].as_array().unwrap().len(), 2);
    assert_eq!(read["messages"][0]["text"], json!("Root preview"));
}

#[tokio::test]
async fn a_non_member_bot_gets_a_neutral_note_and_an_opaque_refusal() {
    let fx = fixture().await;
    let note = note_for(&fx, fx.guest_run).await.expect("note");
    assert_eq!(
        note,
        format!(
            "[Neha internal link (not readable in this conversation): neha:thread/{}]",
            fx.thread
        )
    );
    assert!(!note.contains("Ship release"));
    assert!(!note.contains("neha-dev"));
    assert!(!note.contains("Root preview"));
    let read = ask(&fx.space, fx.guest_run, &single_thread(fx.thread)).await;
    assert_eq!(read, json!({"refusal": NO_SUCH_READABLE_CONTAINER}));
}

#[tokio::test]
async fn a_shared_group_refuses_cross_container_thread_reads_and_pointers() {
    let fx = fixture().await;
    let read = ask(
        &fx.space,
        fx.shared_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.dev_group),
            thread: Some(fx.thread),
            limit: 20,
            before: None,
        }),
    )
    .await;
    assert_eq!(read, json!({"refusal": SHARED_CROSS_CONTAINER_REFUSAL}));
    let note = note_for(&fx, fx.shared_run).await.expect("note");
    assert_eq!(
        note,
        format!(
            "[Neha internal link (not readable in this conversation): neha:thread/{}]",
            fx.thread
        )
    );
}

#[tokio::test]
async fn a_trigger_without_links_has_no_note() {
    let fx = fixture().await;
    assert!(note_for(&fx, fx.no_link_run).await.is_none());
}

#[tokio::test]
async fn prepare_resume_keeps_the_trigger_turn_thread_note() {
    let fx = fixture().await;
    let run_view = {
        let state = fx.space.plane.state.read().unwrap();
        state.runs.get(&fx.resume_run).cloned().unwrap()
    };
    let (messages, _, _, _) = crate::commands::runs::recovery::prepare_resume(
        fx.space.plane.store.as_ref(),
        &fx.space.plane.state,
        &run_view,
        &neha_bot::run::McpCatalog::default(),
        &HashMap::new(),
        None,
        &origins(),
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("prepare_resume succeeds");
    assert!(
        messages.iter().any(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains(&format!(
                    "[Referenced Thread: title=\"Plain preview\" group=\"{}\" group_name=\"neha-dev\" thread=\"{}\" link=\"neha:thread/{}\"]",
                    fx.dev_group, fx.plain_thread, fx.plain_thread
                )))
        }),
        "prepare_resume must keep the trigger-turn note: {messages:?}"
    );
}

#[tokio::test]
async fn a_revoked_grant_fails_closed_in_the_write_lock_recheck() {
    let fx = fixture().await;
    let scope = {
        let state = fx.space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, fx.specialist_run).unwrap()
    };
    let request = single_thread(fx.thread);
    let (answer, resolved_group) = neha_bot::run::answer(
        fx.space.plane.store.backend(),
        &fx.space.plane.state,
        &scope,
        &neha_bot::run::McpCatalog::default(),
        &request,
    )
    .await
    .unwrap();
    assert!(answer.contains("Root preview"));
    assert_eq!(resolved_group, Some(fx.dev_group));
    {
        let state = fx.space.plane.state.read().unwrap();
        assert_eq!(
            neha_bot::run::recheck_call(&state, &scope, &request, resolved_group),
            Ok(())
        );
    }
    fx.space
        .record(
            Id::new(),
            "revoke-dev-grant",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.dev_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                }),
            )],
            json!({}),
        )
        .await;
    {
        let state = fx.space.plane.state.read().unwrap();
        assert_eq!(
            neha_bot::run::recheck_call(&state, &scope, &request, resolved_group),
            Err(NO_SUCH_READABLE_CONTAINER.to_owned())
        );
    }
}

struct CaptureCompactionModel {
    requests: std::sync::Mutex<Vec<Vec<neha_loop::Message>>>,
}

impl BotModelPort for CaptureCompactionModel {
    fn complete<'a>(
        &'a self,
        _call: &'a PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> futures_util::future::BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>>
    {
        self.requests.lock().unwrap().push(request.messages);
        Box::pin(async {
            Ok(neha_loop::ModelReply {
                content: Some("Compact summary.".to_owned()),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: neha::usage::Usage::default(),
                continuation: None,
                web_activities: Vec::new(),
            })
        })
    }

    fn resolve_review<'a>(
        &'a self,
        _acting: Id,
    ) -> futures_util::future::BoxFuture<'a, ReviewResolution> {
        Box::pin(async { unreachable!("compaction resolves no review") })
    }

    fn review_chat<'a>(
        &'a self,
        _target: &'a ReviewTarget,
        _run: Id,
        _system: &'a str,
        _user: &'a str,
        _max_output: u32,
        _draining: &'a (dyn Fn() -> Result<(), String> + Send + Sync),
        _meter: Option<&'a dyn neha_record::billing::UsageMeter>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<String, neha_bot::run::auto_review::ReviewFailureKind>,
    > {
        Box::pin(async { unreachable!("compaction runs no review") })
    }

    fn resolve_run_model<'a>(
        &'a self,
        _store: Option<&'a dyn neha_record::store::RecordBackend>,
        _state: neha_record::state::StateRef<'a>,
        _bot: &'a neha_record::state::BotView,
        _chat: Id,
        _acting: Id,
        _default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> futures_util::future::BoxFuture<'a, Result<ResolvedRunModel, neha_bot::error::BotError>>
    {
        Box::pin(async { unreachable!("compaction resolves no run model") })
    }
}

#[tokio::test]
async fn pre_run_compaction_reattaches_the_trigger_turn_thread_note() {
    let fx = fixture().await;
    let filler = "padding context words ".repeat(140);
    let filler_message = Id::new();
    let compact_message = Id::new();
    let compact_run = Id::new();
    let url = format!(
        "https://neha.example/?chat={}&thread={}",
        fx.dev_group, fx.plain_thread
    );
    fx.space
        .record(
            Id::new(),
            "compact-thread-link",
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(fx.owner),
                    json!({"message": filler_message, "chat": fx.primary_chat, "text": format!("first {filler}")}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(fx.owner),
                    json!({"message": Id::new(), "chat": fx.primary_chat, "text": format!("second {filler}")}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(fx.owner),
                    json!({"message": compact_message, "chat": fx.primary_chat, "text": format!("fresh {url}")}),
                ),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(fx.primary),
                    json!({
                        "run": compact_run,
                        "chat": fx.primary_chat,
                        "bot": fx.primary,
                        "command": Id::new(),
                        "message": compact_message,
                    }),
                )
                .acting(fx.owner),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(fx.primary),
                    json!({
                        "run": compact_run,
                        "chat": fx.primary_chat,
                        "bot": fx.primary,
                        "command": Id::new(),
                        "message": compact_message,
                    }),
                )
                .acting(fx.owner),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = fx.space.plane.state.write().unwrap();
        state.runs.get_mut(&compact_run).unwrap().origin_attended = true;
    }
    let store = fx.space.plane.store.as_ref();
    let state = &fx.space.plane.state;
    let capture = CaptureCompactionModel {
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let recorder = vault_recorder(
        &fx.space,
        &capture,
        (fx.owner, fx.primary, fx.primary_chat, compact_run),
        Vec::new(),
    );
    let mut pending_run = {
        let guard = state.read().unwrap();
        pending(&guard, fx.primary, fx.primary_chat, fx.owner)
    };
    pending_run.run = compact_run;
    pending_run.message = compact_message;
    pending_run.model.context_limit = 3_000;
    pending_run.model.max_output = 500;
    let (snapshot, mut history) = {
        let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, compact_run)
            .await
            .unwrap();
        let history = neha_bot::run::history_messages_from_snapshot(
            &snapshot,
            &guard,
            Some(compact_message),
            &HashMap::new(),
        );
        (snapshot, history)
    };
    let note =
        neha_bot::run::load_referenced_threads_note(store.backend(), state, &snapshot, &origins())
            .await
            .unwrap();
    assert!(note.is_some());
    neha_bot::run::append_referenced_threads_note(&mut history, note.as_deref());
    let cursors = neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(compact_message));
    let window = neha_bot::run::history_memory_window(&snapshot, Some(compact_message));
    let interrupted =
        neha_bot::run::load_interrupted_context(store.backend(), &snapshot, None).await;
    neha_bot::run::apply_interrupted_context(&mut history, &cursors, window, &interrupted);
    let compactor = neha_bot::run::Compactor::new(
        &capture,
        &pending_run,
        neha_bot::run::provider_protocol(&pending_run.provider).unwrap(),
    );
    let offered = neha_bot::run::OfferedTools {
        tools: Vec::new(),
        skills: String::new(),
        mcp: neha_bot::run::McpCatalog::default(),
        unavailable_mcps: Vec::new(),
        screens: neha_bot::run::ScreenOffer::NONE,
    };
    let (mut history, _, _, _) = neha_bot::run::compact_history(
        store,
        state,
        &recorder.log,
        &compactor,
        &pending_run,
        &offered,
        history,
        cursors,
        window,
        &snapshot,
        &interrupted.stopped_message_seqs,
        &[],
    )
    .await;
    assert!(
        !capture.requests.lock().unwrap().is_empty(),
        "the fixture forces pre-run compaction"
    );
    neha_bot::run::append_referenced_threads_note(&mut history, note.as_deref());
    assert!(
        history.iter().any(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("title=\"Plain preview\""))
        }),
        "pre-run compaction must not lose the trigger-turn note: {history:?}"
    );
}

#[tokio::test]
async fn http_loopback_links_reach_primary_and_same_group_bot_notes_and_reads() {
    let fx = fixture().await;
    let origin = "http://neha-a1b2.localhost:54321";
    let url = format!("{origin}/?chat={}&thread={}", fx.dev_group, fx.thread);
    let primary_message = Id::new();
    let specialist_message = Id::new();
    let primary_http_run = Id::new();
    let specialist_http_run = Id::new();
    let drafts = vec![
        draft(
            EventKind::MessageAdded,
            Author::User(fx.owner),
            json!({
                "message": primary_message,
                "chat": fx.primary_chat,
                "text": format!("请看{url}，帮我看看"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fx.primary),
            json!({
                "run": primary_http_run,
                "chat": fx.primary_chat,
                "bot": fx.primary,
                "command": Id::new(),
                "message": primary_message,
            }),
        )
        .acting(fx.owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(fx.primary),
            json!({
                "run": primary_http_run,
                "chat": fx.primary_chat,
                "bot": fx.primary,
                "command": Id::new(),
                "message": primary_message,
            }),
        )
        .acting(fx.owner),
        draft(
            EventKind::MessageAdded,
            Author::User(fx.owner),
            json!({
                "message": specialist_message,
                "chat": fx.specialist_chat,
                "text": format!("看{url}这个话题"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fx.specialist),
            json!({
                "run": specialist_http_run,
                "chat": fx.specialist_chat,
                "bot": fx.specialist,
                "command": Id::new(),
                "message": specialist_message,
            }),
        )
        .acting(fx.owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(fx.specialist),
            json!({
                "run": specialist_http_run,
                "chat": fx.specialist_chat,
                "bot": fx.specialist,
                "command": Id::new(),
                "message": specialist_message,
            }),
        )
        .acting(fx.owner),
    ];
    fx.space
        .record(Id::new(), "http-loopback-thread-links", drafts, json!({}))
        .await;
    {
        let mut state = fx.space.plane.state.write().unwrap();
        for run in [primary_http_run, specialist_http_run] {
            state.runs.get_mut(&run).unwrap().origin_attended = true;
        }
    }
    let http_origins = vec![origin.to_owned()];
    for run in [primary_http_run, specialist_http_run] {
        let note = note_for_with_origins(&fx, run, &http_origins)
            .await
            .expect("http loopback note");
        assert!(note.contains("title=\"Ship release\""), "{note}");
        let read = ask(&fx.space, run, &single_thread(fx.thread)).await;
        assert!(
            read["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["text"] == json!("Root preview")),
            "{read}"
        );
    }
    assert!(
        note_for_with_origins(&fx, primary_http_run, &origins())
            .await
            .is_none(),
        "an unconfigured origin stays unrecognized"
    );
}

#[tokio::test]
async fn a_missing_thread_refuses_and_stays_refused_in_the_write_lock_recheck() {
    let fx = fixture().await;
    let missing = Id::new();
    let scope = {
        let state = fx.space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, fx.primary_run).unwrap()
    };
    let request = single_thread(missing);
    let (answer, resolved_group) = neha_bot::run::answer(
        fx.space.plane.store.backend(),
        &fx.space.plane.state,
        &scope,
        &neha_bot::run::McpCatalog::default(),
        &request,
    )
    .await
    .unwrap();
    assert_eq!(answer, NO_SUCH_READABLE_CONTAINER);
    assert_eq!(resolved_group, None);
    let state = fx.space.plane.state.read().unwrap();
    assert_eq!(
        neha_bot::run::recheck_call(&state, &scope, &request, resolved_group),
        Err(NO_SUCH_READABLE_CONTAINER.to_owned())
    );
}

#[tokio::test]
async fn subagent_delivery_and_process_event_runs_get_no_pointer_note() {
    let fx = fixture().await;
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        fx.space.plane.store.as_ref(),
        &fx.space.plane.state,
        fx.primary_run,
    )
    .await
    .unwrap();
    drop(guard);
    for origin in [
        neha::record::RunOrigin::ProcessEvent,
        neha::record::RunOrigin::SubagentDelivery,
        neha::record::RunOrigin::Subagent,
    ] {
        {
            let mut state = fx.space.plane.state.write().unwrap();
            state.runs.get_mut(&fx.primary_run).unwrap().origin = origin;
        }
        assert!(
            neha_bot::run::load_referenced_threads_note(
                fx.space.plane.store.backend(),
                &fx.space.plane.state,
                &snapshot,
                &origins(),
            )
            .await
            .unwrap()
            .is_none(),
            "{origin:?}"
        );
    }
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let run = state.runs.get_mut(&fx.primary_run).unwrap();
        run.origin = neha::record::RunOrigin::User;
        run.subagent = Some(Id::new());
    }
    assert!(
        neha_bot::run::load_referenced_threads_note(
            fx.space.plane.store.backend(),
            &fx.space.plane.state,
            &snapshot,
            &origins(),
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn consumed_steers_do_not_enter_the_step_one_pointer_note() {
    let fx = fixture().await;
    let trigger_message = Id::new();
    let steer_message = Id::new();
    let run = Id::new();
    let trigger_url = format!(
        "https://neha.example/?chat={}&thread={}",
        fx.dev_group, fx.plain_thread
    );
    let steer_url = format!(
        "https://neha.example/?chat={}&thread={}",
        fx.dev_group, fx.thread
    );
    let drafts = vec![
        draft(
            EventKind::MessageAdded,
            Author::User(fx.owner),
            json!({
                "message": trigger_message,
                "chat": fx.primary_chat,
                "text": format!("look at {trigger_url}"),
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fx.primary),
            json!({
                "run": run,
                "chat": fx.primary_chat,
                "bot": fx.primary,
                "command": Id::new(),
                "message": trigger_message,
            }),
        )
        .acting(fx.owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(fx.primary),
            json!({
                "run": run,
                "chat": fx.primary_chat,
                "bot": fx.primary,
                "command": Id::new(),
                "message": trigger_message,
            }),
        )
        .acting(fx.owner),
        draft(
            EventKind::MessageAdded,
            Author::User(fx.owner),
            json!({
                "message": steer_message,
                "chat": fx.primary_chat,
                "text": format!("also read {steer_url}"),
            }),
        ),
        draft(
            EventKind::RunSteered,
            Author::User(fx.owner),
            json!({"run": run, "message": steer_message}),
        ),
        draft(
            EventKind::RunReply,
            Author::Bot(fx.primary),
            json!({
                "run": run,
                "step": 1,
                "consumed_steers": [steer_message],
                "content": "read",
                "calls": [],
                "usage": null,
            }),
        )
        .acting(fx.owner),
    ];
    fx.space
        .record(Id::new(), "steer-thread-links", drafts, json!({}))
        .await;
    {
        let mut state = fx.space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().origin_attended = true;
    }
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        fx.space.plane.store.as_ref(),
        &fx.space.plane.state,
        run,
    )
    .await
    .unwrap();
    assert!(
        snapshot.consumed_messages.contains(&steer_message),
        "the consumed steer must be part of the snapshot"
    );
    drop(guard);
    let note = note_for(&fx, run).await.expect("trigger-turn note");
    assert!(note.contains("title=\"Plain preview\""), "{note}");
    assert!(
        !note.contains(&fx.thread.to_string()),
        "a consumed steer must not rewrite the Step-1 pointer note: {note}"
    );
}

#[tokio::test]
async fn recovery_snapshot_reattaches_the_trigger_turn_pointer_note() {
    let fx = fixture().await;
    let run_view = {
        let state = fx.space.plane.state.read().unwrap();
        state.runs.get(&fx.resume_run).cloned().unwrap()
    };
    let plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        fx.space.plane.store.as_ref(),
        &fx.space.plane.state,
        &run_view,
        &neha_bot::run::McpCatalog::default(),
        &HashMap::new(),
        None,
        None,
        &origins(),
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("recovery snapshot succeeds");
    let neha_bot::run::RecoveryPlan::Continue(plan) = plan else {
        panic!("the interrupted run must continue");
    };
    assert!(
        plan.history.iter().any(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("title=\"Plain preview\""))
        }),
        "recovery must keep the trigger-turn note: {:?}",
        plan.history
    );
}
