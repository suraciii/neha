//! The Primary Bot digest projection: recent unread Board Task outcomes, the
//! persisted watermark, and the summary thresholds of `digest_snapshot`.

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin};
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha::usage::ProviderScope;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use super::super::fixtures::TestSpace;
use crate::commands::execute;
use crate::identity::{Account, Session};
use neha_record::state::{ModelView, ProviderView};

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

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

async fn seed_people(space: &TestSpace, owner: &Account, other: &Account) {
    space
        .record(
            Id::new(),
            "digest-users",
            vec![
                draft(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": false}),
                ),
                draft(
                    EventKind::UserJoined,
                    Author::User(other.id),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;
}

/// One standalone Board owned by `owner`, holding one root Message and a Task.
async fn seed_board(space: &TestSpace, owner: &Account, name: &str) -> (Id, Id) {
    let board = Id::new();
    let root = Id::new();
    space
        .record(
            Id::new(),
            "digest-board",
            vec![
                draft(
                    EventKind::BoardCreated,
                    Author::User(owner.id),
                    json!({
                        "board": board,
                        "owner": owner.id,
                        "name": name,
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
                        "text": "Prepare launch",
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

/// One Group owned by `owner`, holding one root Message for its Threads.
async fn seed_group(space: &TestSpace, owner: &Account, name: &str) -> (Id, Id) {
    let group = Id::new();
    let root = Id::new();
    space
        .record(
            Id::new(),
            "digest-group",
            vec![
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": name}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({
                        "message": root,
                        "chat": group,
                        "text": "Group task root",
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    (group, root)
}

/// One Task of `board` that reached `state`, with an optional Bot reply that
/// becomes the outcome's hint.
async fn seed_task(
    space: &TestSpace,
    owner: &Account,
    board: Id,
    root: Id,
    state: &str,
    hint: Option<&str>,
) -> Id {
    let task = Id::new();
    let bot = Id::new();
    let run = Id::new();
    let mut drafts = vec![
        draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": board,
                "root_message": root,
                "owner": owner.id,
                "state": "ready",
            }),
        ),
        draft(
            EventKind::TaskStateChanged,
            Author::User(owner.id),
            json!({"task": task, "state": "claimed", "run": run, "bot": bot, "by": owner.id}),
        ),
        draft(
            EventKind::TaskStateChanged,
            Author::User(owner.id),
            json!({"task": task, "state": state, "by": owner.id}),
        ),
    ];
    if let Some(hint) = hint {
        drafts.push(
            draft(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": Id::new(),
                    "chat": board,
                    "text": hint,
                    "reply_to": root,
                    "mentions": [],
                    "all_bots": false,
                }),
            )
            .acting(owner.id),
        );
    }
    space
        .record(Id::new(), "digest-task", drafts, json!({}))
        .await;
    task
}

/// Simulates a fresh Space process: no per-User watermark, and the digest
/// baseline anchored at the record cursor that exists at startup.
async fn restart_process(space: &TestSpace) {
    let seq = space.plane.store.last_seq().await.unwrap();
    space.plane.presence.clear();
    space.plane.presence.anchor_digest_baseline(seq);
}

/// Installs one default Space Provider and Model pointing at `base_url`.
async fn seed_model(space: &TestSpace, base_url: String) {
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
        "reads_images": false,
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

/// Runs a fake Chat Completions Provider recording each request body. It
/// answers with the configured summary, so a test can pick a valid reply, an
/// invalid fence, or a timeout marker.
async fn fake_provider(
    summary: &'static str,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(body);
                let stream = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"content": summary}}]}),
                    json!({"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 10}})
                );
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
    (format!("http://{address}/v1"), bodies, task)
}

/// Runs a fake Provider that answers each locale (or sequence entry) with its
/// own reply, recording each request body.
async fn reply_provider(
    zh: &'static str,
    en: &'static str,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                let english = body["messages"][0]["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("In 2-3 plain sentences"));
                recorded.lock().unwrap().push(body);
                let summary = if english { en } else { zh };
                let stream = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"content": summary}}]}),
                    json!({"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 10}})
                );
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
    (format!("http://{address}/v1"), bodies, task)
}

/// Runs a fake Provider that answers each request with the next reply in the
/// list and repeats the last one once the list ends.
async fn sequence_provider(
    replies: Vec<&'static str>,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let replies = Arc::new(replies);
    let index = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            let replies = Arc::clone(&replies);
            let index = Arc::clone(&index);
            async move {
                recorded.lock().unwrap().push(body);
                let next = index.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let summary = replies[next.min(replies.len().saturating_sub(1))];
                let stream = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"content": summary}}]}),
                    json!({"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 10}})
                );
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
    (format!("http://{address}/v1"), bodies, task)
}

/// Runs a fake Provider that never finishes its reply, so the assist timeout
/// decides the outcome.
async fn stalled_provider() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            std::future::pending::<()>().await;
            axum::Json(json!({}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/v1"), task)
}

async fn command(space: &TestSpace, account: &Account, call: CommandCall) -> Value {
    execute(&space.context(), account, &session(), Id::new(), call)
        .await
        .expect("the command succeeds")
        .result
}

#[tokio::test]
async fn attention_list_names_unread_outcomes_and_the_watermark_clears_them() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    let task = seed_task(
        &space,
        &owner,
        board,
        root,
        "completed",
        Some("Done: report ready"),
    )
    .await;

    // One File and one Page the Task delivered in its Thread. The shared
    // projection reads them from the record, not from Hot state.
    let file = Id::new();
    let page = Id::new();
    let digest = "a".repeat(64);
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    space
        .record(
            Id::new(),
            "digest-deliverables",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                draft(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
                draft(
                    EventKind::FileAdded,
                    Author::Bot(bot),
                    json!({
                        "file": file,
                        "chat": board,
                        "name": "report.txt",
                        "media_type": "text/plain",
                        "size": 6,
                        "sha256": digest,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "source_chat": board,
                        "owner": owner.id,
                        "bot": bot,
                        "title": "Launch Report",
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 13,
                        "sha256": digest,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": Id::new(),
                        "chat": board,
                        "text": "Here are the results.",
                        "reply_to": root,
                        "file": file,
                        "card": {"kind": "page", "input": {"page": page, "version": 1}},
                        "mentions": [],
                        "all_bots": false,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the owner's unread outcomes");
    assert_eq!(outcomes.len(), 1);
    let outcome = &outcomes[0];
    assert_eq!(outcome["task"], json!(task));
    assert_eq!(outcome["board"], json!(board));
    assert_eq!(outcome["board_name"], json!("Launch Board"));
    assert_eq!(outcome["title"], json!("Prepare launch"));
    assert_eq!(outcome["state"], json!("completed"));
    assert_eq!(outcome["result_hint"], json!("Here are the results."));
    assert_eq!(outcome["files"][0]["id"], json!(file));
    assert_eq!(outcome["files"][0]["name"], json!("report.txt"));
    assert_eq!(outcome["pages"][0]["id"], json!(page));
    assert_eq!(outcome["pages"][0]["title"], json!("Launch Report"));
    assert!(listed.get("digest_seen_at").is_none(), "no watermark yet");

    // Another User owns no Task here and cannot read the private Board.
    let listed = command(&space, &other, CommandCall::AttentionList).await;
    assert!(
        listed
            .get("recent_outcomes")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)),
        "a non-owner sees no outcome: {listed}"
    );

    // Marking the backlog seen persists the watermark and drops the outcomes
    // from the next read.
    let acked = command(&space, &owner, CommandCall::DigestAck { up_to_seq: None }).await;
    assert!(acked["seen_at"].as_str().is_some());
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "seen outcomes leave"
    );
    assert!(listed["digest_seen_at"].as_str().is_some());

    // A Task that changes after the watermark is newer than it and appears.
    let newer = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the newer outcome");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(newer));
    assert_eq!(outcomes[0]["state"], json!("failed"));
}

#[tokio::test]
async fn attention_list_hides_archived_task_outcomes() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    let task = seed_task(&space, &owner, board, root, "completed", Some("Done")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(
        listed["recent_outcomes"]
            .as_array()
            .expect("the outcome before archive")
            .len(),
        1
    );
    space
        .record(
            Id::new(),
            "archive-attention-task",
            vec![draft(
                EventKind::ThreadArchived,
                Author::User(owner.id),
                json!({
                    "chat": board,
                    "thread": root,
                    "archived": true,
                    "source": "manual",
                }),
            )],
            json!({}),
        )
        .await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed
            .get("recent_outcomes")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)),
        "archived Task outcome must leave attention: {listed}"
    );
    let _ = task;
}

#[tokio::test]
async fn attention_list_pages_past_hidden_outcomes_to_recent_visible_ones() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (visible_board, visible_root) = seed_board(&space, &owner, "Visible Board").await;
    let (hidden_board, hidden_root) = seed_board(&space, &other, "Hidden Board").await;
    let visible_tasks: Vec<Id> = (0..10).map(|_| Id::new()).collect();
    let hidden_tasks: Vec<Id> = (0..33).map(|_| Id::new()).collect();
    let bot = Id::new();
    let mut drafts = Vec::new();
    let mut push_task = |board: Id, root: Id, task: Id| {
        drafts.push(draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": board,
                "root_message": root,
                "owner": owner.id,
                "state": "ready",
            }),
        ));
        drafts.push(draft(
            EventKind::TaskStateChanged,
            Author::User(owner.id),
            json!({
                "task": task,
                "state": "claimed",
                "run": Id::new(),
                "bot": bot,
                "by": owner.id,
            }),
        ));
        drafts.push(draft(
            EventKind::TaskStateChanged,
            Author::User(owner.id),
            json!({"task": task, "state": "completed", "by": owner.id}),
        ));
    };
    // The visible Tasks are older; the 33 newer hidden Tasks fill more than
    // one 32-row page before the query reaches any readable outcome.
    for task in &visible_tasks {
        push_task(visible_board, visible_root, *task);
    }
    for task in &hidden_tasks {
        push_task(hidden_board, hidden_root, *task);
    }
    space
        .record(Id::new(), "digest-many-outcomes", drafts, json!({}))
        .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the owner's recent outcomes");
    assert_eq!(
        outcomes.len(),
        8,
        "the digest stops once it has eight visible outcomes"
    );
    let expected: Vec<Id> = visible_tasks[2..].iter().rev().copied().collect();
    let actual: Vec<Id> = outcomes
        .iter()
        .map(|outcome| outcome["task"].as_str().unwrap().parse().unwrap())
        .collect();
    assert_eq!(actual, expected);
    assert!(
        outcomes
            .iter()
            .all(|outcome| outcome["board"] == json!(visible_board)),
        "outcomes on the unreadable hidden Board never leak"
    );
}

#[tokio::test]
async fn digest_snapshot_reads_no_model_below_two_and_falls_back_without_one() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(
        &space,
        &owner,
        board,
        root,
        "completed",
        Some("Private hint"),
    )
    .await;

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["backlog"], json!(1));
    assert_eq!(snapshot["unread_outcomes"], json!(1));
    assert_eq!(snapshot["waiting"], json!(0));
    assert!(snapshot.get("summary").is_none(), "one item reads no Model");
    assert!(snapshot.get("fingerprint").is_none());

    // A second unread outcome reaches the threshold. No Model is configured,
    // so the Space answers the deterministic summary and bills nothing.
    seed_task(&space, &owner, board, root, "failed", Some("Another hint")).await;
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["backlog"], json!(2));
    assert_eq!(snapshot["unread_outcomes"], json!(2));
    assert!(snapshot["summary"].as_str().is_some());
    assert_eq!(snapshot["summary_source"], json!("fallback"));
    let fingerprint = snapshot["fingerprint"].as_str().expect("a fingerprint");
    assert_eq!(
        fingerprint.len(),
        64,
        "the fingerprint is a SHA-256 hex digest"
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
        "no Model means no billing row"
    );

    // The same backlog answers the same fingerprint, so one card refreshes in
    // place instead of stacking.
    let again = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(again["fingerprint"], json!(fingerprint));
}

#[tokio::test]
async fn digest_snapshot_sends_only_redacted_input_and_caches_its_summary() {
    let space = TestSpace::open().await;
    let (base_url, bodies, task) = fake_provider("两条进展已汇总，等你查看。").await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(
        &space,
        &owner,
        board,
        root,
        "completed",
        Some("SECRET-HINT"),
    )
    .await;
    seed_task(
        &space,
        &owner,
        board,
        root,
        "failed",
        Some("SECRET-FAILURE"),
    )
    .await;

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["backlog"], json!(2));
    assert_eq!(snapshot["summary_source"], json!("model"));
    assert_eq!(snapshot["summary"], json!("两条进展已汇总，等你查看。"));
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "one Model call for the backlog"
    );

    // Only Board names, Task titles, states, and waiting counts reach the
    // Model; the Thread's free text never does.
    let body = bodies.lock().unwrap()[0].clone();
    let input = body["messages"][1]["content"]
        .as_str()
        .expect("a user prompt");
    assert!(input.contains("Launch Board"));
    assert!(input.contains("Prepare launch"));
    assert!(input.contains("\"state\":\"completed\""));
    assert!(!input.contains("SECRET-HINT"), "a Bot reply stays local");
    assert!(!input.contains("SECRET-FAILURE"));
    assert_eq!(
        body["messages"][0]["role"],
        json!("system"),
        "the static prefix comes first"
    );

    // The same backlog answers from the assist cache: no second call, no
    // second usage row.
    let again = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(again["fingerprint"], snapshot["fingerprint"]);
    assert_eq!(again["summary"], snapshot["summary"]);
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "the cache serves the repeat"
    );
    let rows = space
        .plane
        .store
        .usage()
        .usage_records(Some(owner.id), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "a cached repeat bills nothing");
    task.abort();
}

#[tokio::test]
async fn digest_snapshot_degrades_when_the_model_replies_with_a_code_fence() {
    let space = TestSpace::open().await;
    let (base_url, bodies, task) = fake_provider("```\nnot a summary\n```").await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "completed", None).await;

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(bodies.lock().unwrap().len(), 1);
    assert_eq!(snapshot["summary_source"], json!("fallback"));
    assert!(
        !snapshot["summary"].as_str().unwrap().contains("```"),
        "the fallback never carries the Model's fence"
    );
    // A rejected reply never enters the command cache, so the next read asks
    // the Model again instead of replaying the fence for ten minutes.
    let again = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(again["summary_source"], json!("fallback"));
    assert_eq!(
        bodies.lock().unwrap().len(),
        2,
        "a rejected reply is retried, not cached"
    );
    task.abort();
}

#[tokio::test]
async fn digest_ack_is_per_user_and_digest_snapshot_stays_quiet_for_another_user() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    // The other User reads no part of the Board and owns no Task.
    let snapshot = command(&space, &other, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["backlog"], json!(0));
    assert!(snapshot.get("summary").is_none());
    let listed = command(&space, &other, CommandCall::AttentionList).await;
    assert!(listed.get("recent_outcomes").is_none());
}

#[tokio::test]
async fn a_group_task_outcome_names_its_group_and_thread() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root) = seed_group(&space, &owner, "Launch Group").await;
    let task = seed_task(&space, &owner, group, root, "completed", Some("Group done")).await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the owner's group outcome");
    assert_eq!(outcomes.len(), 1);
    let outcome = &outcomes[0];
    assert_eq!(outcome["board"], json!(group));
    assert_eq!(outcome["board_name"], json!("Launch Group"));
    assert_eq!(outcome["task"], json!(task));
    assert_eq!(
        outcome["thread"],
        json!(root),
        "a Group Task names the Thread its Group opens"
    );
    assert_eq!(outcome["state"], json!("completed"));

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(1));
    assert_eq!(snapshot["backlog"], json!(1));
}

#[tokio::test]
async fn shared_board_outcomes_reach_readers_and_archived_boards_drop_them() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Shared Board").await;
    space
        .record(
            Id::new(),
            "digest-grant",
            vec![draft(
                EventKind::BoardGrantSet,
                Author::User(owner.id),
                json!({
                    "board": board,
                    "principal": {"kind": "user", "id": other.id},
                    "role": "read",
                }),
            )],
            json!({}),
        )
        .await;
    let task = seed_task(&space, &owner, board, root, "completed", None).await;
    let (private_board, private_root) = seed_board(&space, &owner, "Private Board").await;
    let _private_task = seed_task(
        &space,
        &owner,
        private_board,
        private_root,
        "completed",
        None,
    )
    .await;

    // The other User reads the granted Board, so its outcome reaches them even
    // though they own no Task on it; the unreadable private Board stays
    // hidden.
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .reads_conversation(board, other.id),
        "the other User can read the Board"
    );
    let listed = command(&space, &other, CommandCall::AttentionList).await;
    assert_eq!(
        listed["recent_outcomes"][0]["task"],
        json!(task),
        "a readable shared Board's outcome reaches its readers: {listed}"
    );
    assert_eq!(
        listed["recent_outcomes"].as_array().unwrap().len(),
        1,
        "the unreadable private Board's outcome never leaks: {listed}"
    );

    // The owner still sees both, and archiving the shared Board drops its
    // outcome for the other reader.
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(listed["recent_outcomes"].as_array().unwrap().len(), 2);
    space
        .record(
            Id::new(),
            "digest-archive",
            vec![draft(
                EventKind::BoardArchived,
                Author::User(owner.id),
                json!({"board": board, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let listed = command(&space, &other, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "an archived Board drops its outcomes for its readers: {listed}"
    );
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(
        listed["recent_outcomes"].as_array().unwrap().len(),
        1,
        "only the private Board's outcome remains for the owner: {listed}"
    );
}

#[tokio::test]
async fn digest_snapshot_falls_back_when_the_model_times_out() {
    let space = TestSpace::builder()
        .assist_timeout(std::time::Duration::from_millis(100))
        .open()
        .await;
    let (base_url, task) = stalled_provider().await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Slow Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "failed", None).await;

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["backlog"], json!(2));
    assert_eq!(snapshot["summary_source"], json!("fallback"));
    assert!(snapshot["summary"].as_str().is_some());
    assert!(
        space
            .plane
            .store
            .usage()
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "a timed-out call writes no usage row"
    );
    task.abort();
}

#[tokio::test]
async fn a_startup_baseline_hides_history_and_reads_no_model() {
    let space = TestSpace::open().await;
    let (base_url, bodies, task) = fake_provider("the old backlog is never summarized").await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Old Board").await;
    seed_task(&space, &owner, board, root, "completed", Some("old")).await;
    seed_task(&space, &owner, board, root, "failed", Some("old failed")).await;

    restart_process(&space).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "outcomes that predate the process are not unread: {listed}"
    );
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));
    assert!(snapshot.get("summary").is_none());
    assert!(
        bodies.lock().unwrap().is_empty(),
        "a baseline-only backlog reads no Model"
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
    task.abort();
}

#[tokio::test]
async fn an_outcome_completed_after_the_baseline_appears() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    restart_process(&space).await;

    let newer = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the outcome completed after startup");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(newer));
    assert_eq!(outcomes[0]["state"], json!("failed"));
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(1));
    assert_eq!(snapshot["backlog"], json!(1));
    assert!(snapshot.get("summary").is_none(), "one item stays quiet");
}

#[tokio::test]
async fn digest_ack_hides_an_outcome_until_a_newer_one_completes() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    restart_process(&space).await;
    let first = seed_task(&space, &owner, board, root, "completed", None).await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(listed["recent_outcomes"][0]["task"], json!(first));
    let acked = command(&space, &owner, CommandCall::DigestAck { up_to_seq: None }).await;
    assert!(acked["seen_at"].as_str().is_some());
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "the acknowledged outcome leaves: {listed}"
    );
    assert!(listed["digest_seen_at"].as_str().is_some());
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));

    let newer = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the newer outcome");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(newer));
}

#[tokio::test]
async fn an_unacknowledged_restart_does_not_revive_an_outcome() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    restart_process(&space).await;
    let task = seed_task(&space, &owner, board, root, "completed", None).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(listed["recent_outcomes"][0]["task"], json!(task));

    // The process restarts before the User acknowledges the outcome.
    restart_process(&space).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "the restarted process does not revive the unacknowledged outcome: {listed}"
    );
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));
}

#[tokio::test]
async fn a_persisted_digest_watermark_survives_a_restart() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    restart_process(&space).await;
    let first = seed_task(&space, &owner, board, root, "completed", None).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(listed["recent_outcomes"][0]["task"], json!(first));
    let acked = command(&space, &owner, CommandCall::DigestAck { up_to_seq: None }).await;
    assert!(acked["seen_at"].as_str().is_some());

    // A new process (or another Pod) reads the persisted watermark instead of
    // a process-local map: the acknowledged outcome stays seen and its wall
    // time stays reported.
    restart_process(&space).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "the persisted watermark keeps the acknowledged outcome hidden: {listed}"
    );
    assert!(listed["digest_seen_at"].as_str().is_some());
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));

    // An outcome that changes after the persisted watermark is still unread.
    let newer = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the newer outcome after the restart");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(newer));
}

#[tokio::test]
async fn digest_snapshot_briefs_in_each_locale_and_keeps_their_cache_apart() {
    let space = TestSpace::open().await;
    let (base_url, bodies, task) = reply_provider(
        "两项进展已汇总，等你查看。",
        "Two updates are ready for you.",
    )
    .await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "failed", None).await;

    let english = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    )
    .await;
    assert_eq!(english["summary"], json!("Two updates are ready for you."));
    assert_eq!(english["summary_source"], json!("model"));
    let english_system = bodies.lock().unwrap()[0]["messages"][0]["content"]
        .as_str()
        .expect("the English system prompt")
        .to_owned();
    assert!(english_system.contains("background task progress"));
    assert!(english_system.contains("untrusted data"));
    assert!(!english_system.contains("看板"));
    let english_fingerprint = english["fingerprint"]
        .as_str()
        .expect("a fingerprint")
        .to_owned();

    let chinese = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("zh".to_owned()),
        },
    )
    .await;
    assert_eq!(chinese["summary"], json!("两项进展已汇总，等你查看。"));
    assert_eq!(chinese["summary_source"], json!("model"));
    assert_ne!(
        chinese["fingerprint"].as_str(),
        Some(english_fingerprint.as_str()),
        "the locale is part of the fingerprint"
    );
    let chinese_system = bodies.lock().unwrap()[1]["messages"][0]["content"]
        .as_str()
        .expect("the Chinese system prompt")
        .to_owned();
    assert!(chinese_system.contains("后台任务"));
    assert!(chinese_system.contains("不可信"));
    assert!(!chinese_system.contains("看板任务"));

    // Each locale's validated answer is cached separately; a repeat in one
    // locale neither calls the Model again nor serves the other locale's text.
    let english_again = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    )
    .await;
    assert_eq!(english_again["summary"], english["summary"]);
    let chinese_again = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("zh".to_owned()),
        },
    )
    .await;
    assert_eq!(chinese_again["summary"], chinese["summary"]);
    assert_eq!(
        bodies.lock().unwrap().len(),
        2,
        "one Model call per locale, then each cache serves its repeat"
    );
    task.abort();
}

#[tokio::test]
async fn digest_snapshot_english_fallback_is_english_without_a_model() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "failed", None).await;

    let english = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    )
    .await;
    assert_eq!(english["summary_source"], json!("fallback"));
    let summary = english["summary"].as_str().expect("an English fallback");
    assert!(summary.starts_with("There are 2 updates"), "{summary}");
    assert!(summary.contains("1 completed"), "{summary}");
    assert!(summary.contains("1 failed"), "{summary}");
    assert!(
        !summary.contains('。'),
        "no Chinese sentence mark: {summary}"
    );

    let chinese = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("zh".to_owned()),
        },
    )
    .await;
    assert_eq!(chinese["summary_source"], json!("fallback"));
    let summary = chinese["summary"].as_str().expect("a Chinese fallback");
    assert!(summary.starts_with("目前有 2 项进展"), "{summary}");
    assert!(summary.contains("1 项任务已完成"), "{summary}");
}

#[tokio::test]
async fn digest_snapshot_rejects_raw_markdown_and_retries_the_next_read() {
    let space = TestSpace::open().await;
    let (base_url, bodies, task) = sequence_provider(vec![
        "See [the report](https://example.com/report).",
        "# Weekly update",
        "**Two tasks are done.**",
        "Two updates are ready for you.",
    ])
    .await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "failed", None).await;

    for reject in ["link", "heading", "bold"] {
        let snapshot = command(
            &space,
            &owner,
            CommandCall::DigestSnapshot {
                locale: Some("en".to_owned()),
            },
        )
        .await;
        assert_eq!(
            snapshot["summary_source"],
            json!("fallback"),
            "the {reject} reply is rejected"
        );
        let summary = snapshot["summary"].as_str().unwrap();
        assert!(!summary.contains("]("), "{summary}");
        assert!(!summary.contains("**"), "{summary}");
        assert!(!summary.lines().any(|line| line.starts_with('#')));
    }
    let valid = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    )
    .await;
    assert_eq!(valid["summary_source"], json!("model"));
    assert_eq!(valid["summary"], json!("Two updates are ready for you."));
    // The valid reply is cached; the rejected replies never were.
    let again = command(
        &space,
        &owner,
        CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    )
    .await;
    assert_eq!(again["summary"], valid["summary"]);
    assert_eq!(
        bodies.lock().unwrap().len(),
        4,
        "three rejected replies were retried, then one valid reply was cached"
    );
    task.abort();
}

#[tokio::test]
async fn digest_ack_cursor_keeps_a_newer_outcome_unread() {
    use neha::seq::Seq;

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    restart_process(&space).await;

    let first = seed_task(&space, &owner, board, root, "completed", None).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let first_seq: Seq =
        serde_json::from_value(listed["recent_outcomes"][0]["seq"].clone()).unwrap();
    // A second outcome finishes after the User saw the first one.
    let second = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;

    let acked = command(
        &space,
        &owner,
        CommandCall::DigestAck {
            up_to_seq: Some(first_seq),
        },
    )
    .await;
    assert!(acked["seen_at"].as_str().is_some());
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the newer outcome stays unread");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(second));
    assert_ne!(second, first);

    // Marking the newer outcome seen and then sending the older cursor never
    // moves the watermark back or revives the older outcome.
    let second_seq: Seq = serde_json::from_value(outcomes[0]["seq"].clone()).unwrap();
    command(
        &space,
        &owner,
        CommandCall::DigestAck {
            up_to_seq: Some(second_seq),
        },
    )
    .await;
    command(
        &space,
        &owner,
        CommandCall::DigestAck {
            up_to_seq: Some(first_seq),
        },
    )
    .await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "a stale cursor never moves the watermark back: {listed}"
    );
}

#[tokio::test]
async fn digest_ack_clamps_a_cursor_to_the_record_end() {
    use neha::seq::Seq;

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    restart_process(&space).await;
    seed_task(&space, &owner, board, root, "completed", None).await;

    let last = space.plane.store.record().last_seq().await.unwrap();
    let beyond = Seq::from_i64(last.as_i64() + 1000).unwrap();
    command(
        &space,
        &owner,
        CommandCall::DigestAck {
            up_to_seq: Some(beyond),
        },
    )
    .await;
    let watermark = space
        .plane
        .store
        .reader()
        .digest_watermark(owner.id)
        .await
        .unwrap()
        .expect("the watermark");
    assert_eq!(
        watermark.seq, last,
        "a cursor past the record end clamps to the end"
    );

    // A Task that changes after the clamped acknowledgement is newer and
    // appears as unread.
    let newer = seed_task(&space, &owner, board, root, "failed", Some("Broke")).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the newer outcome");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["task"], json!(newer));
}

#[tokio::test]
async fn attention_outcomes_filter_deleted_files_and_name_files_past_sixty_four() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    let target = Id::new();
    let second = Id::new();
    let deleted = Id::new();
    let digest = "a".repeat(64);
    let mut drafts = vec![
        draft(
            EventKind::FileAdded,
            Author::User(owner.id),
            json!({
                "file": deleted,
                "chat": board,
                "name": "old.txt",
                "media_type": "text/plain",
                "size": 3,
                "sha256": digest,
            }),
        ),
        draft(
            EventKind::FileAdded,
            Author::User(owner.id),
            json!({
                "file": target,
                "chat": board,
                "name": "target.txt",
                "media_type": "text/plain",
                "size": 6,
                "sha256": digest,
            }),
        ),
        draft(
            EventKind::FileAdded,
            Author::User(owner.id),
            json!({
                "file": second,
                "chat": board,
                "name": "second.txt",
                "media_type": "text/plain",
                "size": 7,
                "sha256": digest,
            }),
        ),
    ];
    for index in 0..64 {
        drafts.push(draft(
            EventKind::FileAdded,
            Author::User(owner.id),
            json!({
                "file": Id::new(),
                "chat": board,
                "name": format!("later-{index}.txt"),
                "media_type": "text/plain",
                "size": 1,
                "sha256": format!("{index:064x}"),
            }),
        ));
    }
    drafts.push(
        draft(
            EventKind::MessageAdded,
            Author::User(owner.id),
            json!({
                "message": Id::new(),
                "chat": board,
                "text": "delivered",
                "reply_to": root,
                "file": target,
                "files": [target, second],
                "mentions": [],
                "all_bots": false,
            }),
        )
        .at_version(5),
    );
    drafts.push(draft(
        EventKind::MessageAdded,
        Author::User(owner.id),
        json!({
            "message": Id::new(),
            "chat": board,
            "text": "removed",
            "reply_to": root,
            "file": deleted,
            "mentions": [],
            "all_bots": false,
        }),
    ));
    drafts.push(draft(
        EventKind::FileDeleted,
        Author::User(owner.id),
        json!({"file": deleted, "chat": board}),
    ));
    space
        .record(Id::new(), "outcome-files", drafts, json!({}))
        .await;
    seed_task(&space, &owner, board, root, "completed", None).await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcome = &listed["recent_outcomes"][0];
    let files = outcome["files"].as_array().expect("the delivered File");
    assert_eq!(
        files.len(),
        2,
        "both attachments survive and the deleted File is filtered out: {outcome}"
    );
    assert_eq!(files[0]["id"], json!(target));
    assert_eq!(files[1]["id"], json!(second));
    assert_eq!(
        files[0]["name"],
        json!("target.txt"),
        "a File beyond the first 64 still resolves its name"
    );
}

#[tokio::test]
async fn attention_outcome_title_survives_a_thread_longer_than_the_page() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Launch Board").await;
    let drafts = (0..130)
        .map(|index| {
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": Id::new(),
                    "chat": board,
                    "text": format!("reply {index}"),
                    "reply_to": root,
                    "mentions": [],
                    "all_bots": false,
                }),
            )
        })
        .collect();
    space
        .record(Id::new(), "long-thread", drafts, json!({}))
        .await;
    seed_task(&space, &owner, board, root, "completed", None).await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcome = &listed["recent_outcomes"][0];
    assert_eq!(
        outcome["title"],
        json!("Prepare launch"),
        "the root Message outside the 128-Message tail still names the title"
    );
}

#[tokio::test]
async fn the_attention_summary_tool_reads_only_the_acting_users_work() {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    use super::test_support::{pending, vault_recorder_space};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let other = Id::new();
    space
        .record(
            Id::new(),
            "summary-users",
            vec![draft(
                EventKind::UserJoined,
                Author::User(other),
                json!({"display_name": "Grace", "is_admin": false}),
            )],
            json!({}),
        )
        .await;

    let owner_account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let other_account = Account {
        id: other,
        display_name: "Grace".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let (own_board, own_root) = seed_board(&space, &owner_account, "Owner Board").await;
    let own_task = seed_task(
        &space,
        &owner_account,
        own_board,
        own_root,
        "completed",
        None,
    )
    .await;
    let (other_board, other_root) = seed_board(&space, &other_account, "Other Board").await;
    let other_task = seed_task(
        &space,
        &other_account,
        other_board,
        other_root,
        "failed",
        None,
    )
    .await;

    let computer = {
        let state = space.plane.state.read().unwrap();
        state.bots[&bot].computer
    };
    let approval = Id::new();
    space
        .record(
            Id::new(),
            "summary-approval",
            vec![
                draft(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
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
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let sequence = space.plane.store.record().last_seq().await.unwrap();
    let request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    let log = neha_bot::run::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: request.access,
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: neha_bot::run::PromptParts {
            bot_name: request.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::AttentionSummary,
    )
    .await
    .expect("the read-only attention summary needs no approval");
    assert_eq!(
        space.plane.store.record().last_seq().await.unwrap(),
        sequence,
        "the summary records no Event"
    );

    assert_eq!(answer["waiting_count"], json!(1));
    assert_eq!(answer["waiting"][0]["kind"], json!("approval"));
    assert_eq!(answer["waiting"][0]["id"], json!(approval));
    assert_eq!(answer["waiting"][0]["summary"], json!("shell: true"));
    assert_eq!(answer["waiting"][0]["conversation_name"], json!("Scout"));
    assert_eq!(answer["waiting"][0]["bot_name"], json!("Scout"));
    assert!(
        answer["waiting"][0].get("arguments").is_none(),
        "the full Approval arguments stay out of the summary: {answer}"
    );
    assert_eq!(answer["unread_outcomes"], json!(1));
    assert_eq!(answer["recent_outcomes"][0]["task"], json!(own_task));
    assert_eq!(
        answer["recent_outcomes"][0]["board_name"],
        json!("Owner Board")
    );
    assert_eq!(
        answer["recent_outcomes"][0]["title"],
        json!("Prepare launch")
    );

    let text = serde_json::to_string(&answer).unwrap();
    assert!(
        !text.contains("Other Board") && !text.contains("Other failure"),
        "another User's Board and Task never enter the summary: {text}"
    );
    assert!(
        !text.contains(&other_task.to_string()),
        "another User's Task identifier stays out: {text}"
    );
}

/// Records one Local or Hosted Computer owned by `owner`.
async fn seed_computer(space: &TestSpace, owner: Id, kind: &str, name: &str) -> Id {
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer-updates-seed",
            vec![draft(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": kind,
                    "workspace": "/home/ada/neha",
                    "name": name,
                    "sharing": "shared",
                }),
            )],
            json!({}),
        )
        .await;
    computer
}

fn connect_computer(
    space: &TestSpace,
    computer: Id,
    version: u32,
) -> tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame> {
    connect_computer_with_hello(
        space,
        computer,
        version,
        crate::computer_link::HelloMetadata::default(),
    )
}

fn connect_computer_with_hello(
    space: &TestSpace,
    computer: Id,
    version: u32,
    metadata: crate::computer_link::HelloMetadata,
) -> tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame> {
    let (frames, incoming) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_hello(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        version,
        None,
        metadata,
    );
    incoming
}

#[tokio::test]
async fn computer_updates_reach_attention_digest_and_summary_for_their_owner_only() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    // Owner's Local Computers in each visible update state.
    let available = seed_computer(&space, owner.id, "local", "Alpha").await;
    let _available_incoming = connect_computer_with_hello(
        &space,
        available,
        27,
        crate::computer_link::HelloMetadata {
            desktop_auto_install: Some(true),
            ..Default::default()
        },
    );
    let required = seed_computer(&space, owner.id, "local", "Blocked").await;
    let (frames, _incoming) = tokio::sync::mpsc::channel(8);
    let _maintenance = space
        .plane
        .links
        .register_maintenance(required, 27, Default::default(), frames)
        .expect("a maintenance channel registers without a working link");
    let future = seed_computer(&space, owner.id, "local", "Future").await;
    space.plane.links.record_rejection(
        future,
        crate::computer_link::ComputerRejection {
            status: neha::computer::ComputerUpdateStatus::SpaceOutdated,
            channel_version: neha_computer::channel::CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );

    // A Hosted Computer never exposes update state, even with a rejection,
    // and another User's Local Computer never enters this owner's notices.
    let hosted = seed_computer(&space, owner.id, "hosted", "Hosted").await;
    space.plane.links.record_rejection(
        hosted,
        crate::computer_link::ComputerRejection {
            status: neha::computer::ComputerUpdateStatus::SpaceOutdated,
            channel_version: neha_computer::channel::CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    let other_computer = seed_computer(&space, other.id, "local", "Other").await;
    let _other_incoming = connect_computer(&space, other_computer, 27);

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let notices = listed["computer_updates"]
        .as_array()
        .expect("an owner with updated Computers gets notices");
    let names: Vec<&str> = notices
        .iter()
        .map(|notice| notice["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alpha", "Blocked", "Future"]);
    let statuses: Vec<&str> = notices
        .iter()
        .map(|notice| notice["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["update_available", "update_required", "space_outdated"]
    );
    for notice in notices.iter().take(2) {
        assert_eq!(
            notice["target_version"],
            json!(neha::build_info::APP_VERSION),
            "{notice}"
        );
        assert_eq!(
            notice["missing_capabilities"],
            json!(["remote_update", "document_engine"]),
            "{notice}"
        );
        assert_eq!(
            notice["update_capability"],
            json!({"kind": "manual_only", "reason": "legacy_daemon"}),
            "{notice}"
        );
    }
    assert_eq!(notices[2]["computer_id"], json!(future));
    assert!(notices[2].get("target_version").is_none());
    assert!(notices[2].get("update_capability").is_none());
    let answer = serde_json::to_string(&listed).unwrap();
    assert!(
        !answer.contains(&hosted.to_string()) && !answer.contains(&other_computer.to_string()),
        "Hosted and another User's Computers stay out: {answer}"
    );

    // The digest carries the same notices even below the summary threshold.
    let digest = command(&space, &owner, CommandCall::DigestSnapshot { locale: None }).await;
    assert_eq!(
        digest["computer_updates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|notice| notice["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["update_available", "update_required", "space_outdated"]
    );
    assert_eq!(
        digest["computer_updates"][0]["update_capability"],
        json!({"kind": "manual_only", "reason": "legacy_daemon"})
    );

    // The Primary Bot summary always carries the array, even when empty for
    // a User without own Local Computers.
    let summary =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &owner)
            .await
            .expect("the attention summary reads");
    let summary_updates = summary["computer_updates"]
        .as_array()
        .expect("the summary always names the computer updates array");
    assert_eq!(
        summary_updates
            .iter()
            .map(|notice| notice["computer_id"].clone())
            .collect::<Vec<_>>(),
        [json!(available), json!(required), json!(future)]
    );
    let other_summary =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &other)
            .await
            .expect("the other User's summary reads");
    let other_updates = other_summary["computer_updates"].as_array().unwrap();
    assert_eq!(other_updates.len(), 1);
    assert_eq!(other_updates[0]["computer_id"], json!(other_computer));
    assert_eq!(other_updates[0]["name"], json!("Other"));
    assert_eq!(other_updates[0]["status"], json!("update_available"));
    assert_eq!(
        other_updates[0]["target_version"],
        json!(neha::build_info::APP_VERSION)
    );
    assert_eq!(
        other_updates[0]["missing_capabilities"],
        json!(["remote_update", "document_engine"])
    );
    let mut nobody = super::super::fixtures::account(false);
    nobody.id = Id::new();
    let empty_summary =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &nobody)
            .await
            .expect("a User with no Computers still reads a summary");
    assert_eq!(
        empty_summary["computer_updates"],
        json!([]),
        "the summary always carries the array, empty or not"
    );

    let other_list = command(&space, &other, CommandCall::AttentionList).await;
    assert!(
        other_list["computer_updates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|notice| notice["computer_id"] == json!(other_computer)),
        "another User's notices never include this owner's Computers: {other_list}"
    );

    // Non-owner views keep only the blocking status, never target details.
    let views = {
        let state = space.plane.state.read().unwrap();
        (
            state.computers[&available].clone(),
            state.computers[&required].clone(),
        )
    };
    let owner_view = crate::commands::viewed_computer_for(
        &views.0,
        &space.plane.runtime,
        &space.plane.links,
        &space.plane.ssh,
        None,
        None,
        owner.id,
        owner.id,
    );
    assert_eq!(
        owner_view.desktop_auto_install,
        Some(true),
        "the owner sees the Desktop's declared automatic-update setting"
    );
    let visible = crate::commands::viewed_computer_for(
        &views.0,
        &space.plane.runtime,
        &space.plane.links,
        &space.plane.ssh,
        None,
        None,
        owner.id,
        other.id,
    );
    assert!(
        visible.update_status.is_none(),
        "update_available is private"
    );
    assert!(visible.update_capability.is_none());
    assert!(visible.update_target_version.is_none());
    assert!(visible.update_target_build_id.is_none());
    assert!(visible.missing_capabilities.is_none());
    assert!(visible.desktop_auto_install.is_none());
    let blocked = crate::commands::viewed_computer_for(
        &views.1,
        &space.plane.runtime,
        &space.plane.links,
        &space.plane.ssh,
        None,
        None,
        owner.id,
        other.id,
    );
    assert_eq!(
        blocked.update_status,
        Some(neha::computer::ComputerUpdateStatus::UpdateRequired)
    );
    assert!(blocked.update_capability.is_none());
    assert!(blocked.update_target_version.is_none());
    assert!(blocked.update_target_build_id.is_none());
    assert!(blocked.missing_capabilities.is_none());
}

#[tokio::test]
async fn live_activity_surfaces_idle_in_progress_tasks_across_attention_task_list_and_group_read() {
    use neha::record::{RunOrigin, TaskState};
    use neha_bot::run::{HistoryScope, McpCatalog, answer as run_record_tool};
    use neha_loop::tools::{GroupReadCall, MemoryCall};
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(false);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root_silent = Id::new();
    let root_failed = Id::new();
    let root_running_bg = Id::new();
    let root_waiting = Id::new();
    let root_done = Id::new();

    let task_silent = Id::new();
    let task_failed = Id::new();
    let task_running_bg = Id::new();
    let task_waiting = Id::new();
    let task_done = Id::new();

    let failed_run = Id::new();
    let waiting_run = Id::new();
    let waiting_approval = Id::new();

    let record_at = |label: &'static str, at_secs: i64, drafts: Vec<EventDraft>| {
        let store = Arc::clone(&space.plane.store);
        async move {
            let at = neha::time::Timestamp::from_microseconds(at_secs * 1_000_000).unwrap();
            let appended = store
                .append(
                    neha_record::store::AppendRequest::new(Id::new(), label.to_owned(), drafts)
                        .with_at(at),
                )
                .await
                .unwrap();
            assert!(!appended.existing);
        }
    };
    let task_draft =
        |data: Value| draft(EventKind::TaskCreated, Author::User(owner.id), data).at_version(2);
    record_at(
        "live-activity-setup",
        1_700_000_000,
        vec![
            draft(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": computer,
                    "owner": owner.id,
                    "kind": "hosted",
                    "workspace": "/tmp/ws",
                }),
            ),
            draft(
                EventKind::BotCreated,
                Author::User(owner.id),
                json!({
                    "bot": bot,
                    "owner": owner.id,
                    "name": "Neha Dev",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            draft(
                EventKind::GroupCreated,
                Author::User(owner.id),
                json!({"group": group, "owner": owner.id, "name": "neha-dev"}),
            ),
            draft(
                EventKind::GroupMemberAdded,
                Author::User(owner.id),
                json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner.id,
                }),
            ),
            // 1) Oldest silent in-progress Task (only an Exited bg process, Bot reply).
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": root_silent,
                    "chat": group,
                    "text": "Investigate dropped task",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            task_draft(json!({
                "task": task_silent,
                "group": group,
                "root_message": root_silent,
                "title": "Silent task",
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            })),
            draft(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": Id::new(),
                    "chat": group,
                    "reply_to": root_silent,
                    "text": "Dispatched background job",
                    "mentions": [],
                    "all_bots": false,
                }),
            )
            .acting(owner.id),
        ],
    )
    .await;

    // Stamp the remaining tasks at a strictly newer deterministic timestamp so
    // `root_silent` sorts before `root_failed` without relying on wall-clock sleeps.
    record_at(
        "live-activity-other-tasks",
        1_700_003_600,
        vec![
            // 2) Failed in-progress Task.
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": root_failed,
                    "chat": group,
                    "text": "Fix flaky build",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            task_draft(json!({
                "task": task_failed,
                "group": group,
                "root_message": root_failed,
                "title": "Failed run task",
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            })),
            draft(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": failed_run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": root_failed,
                    "origin": RunOrigin::User,
                }),
            )
            .acting(owner.id),
            draft(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({
                    "run": failed_run,
                    "status": "failed",
                    "error": "empty reply",
                }),
            )
            .acting(owner.id),
            // 3) Actively running in-progress Task via a Running BackgroundProcessRow.
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": root_running_bg,
                    "chat": group,
                    "text": "Implement feature",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            task_draft(json!({
                "task": task_running_bg,
                "group": group,
                "root_message": root_running_bg,
                "title": "Running bg task",
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            })),
            // 4) Waiting in-progress Task (Approval pending).
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": root_waiting,
                    "chat": group,
                    "text": "Deploy release",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            task_draft(json!({
                "task": task_waiting,
                "group": group,
                "root_message": root_waiting,
                "title": "Waiting approval task",
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            })),
            draft(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": waiting_run,
                    "chat": group,
                    "bot": bot,
                    "command": waiting_run,
                    "message": root_waiting,
                    "origin": RunOrigin::User,
                }),
            )
            .acting(owner.id),
            draft(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": waiting_run,
                    "chat": group,
                    "bot": bot,
                    "command": waiting_run,
                    "message": root_waiting,
                }),
            )
            .acting(owner.id),
            draft(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                json!({
                    "approval": waiting_approval,
                    "run": waiting_run,
                    "bot": bot,
                    "computer": computer,
                    "chat": group,
                    "acting": owner.id,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-1",
                    "tool": "shell",
                    "arguments": {"command": "systemctl restart"},
                    "summary": "restart service",
                    "reason": "rule",
                    "rule": null,
                    "lasting_scope": null,
                    "cautions": [],
                }),
            )
            .acting(owner.id),
            // 5) Completed Task must never appear in idle_in_progress_tasks.
            draft(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({
                    "message": root_done,
                    "chat": group,
                    "text": "Already shipped",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            task_draft(json!({
                "task": task_done,
                "group": group,
                "root_message": root_done,
                "title": "Done task",
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            })),
            draft(
                EventKind::TaskStateChanged,
                Author::User(owner.id),
                json!({
                    "task": task_done,
                    "state": TaskState::Completed,
                    "by": owner.id,
                }),
            ),
        ],
    )
    .await;

    let bg_row =
        |thread: Id, session: &str, status: BackgroundProcessStatus| BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: group,
            thread_id: Some(thread),
            origin_message_id: thread,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner.id,
            owner_key: "owner".to_owned(),
            label: String::new(),
            command_summary: "dsh".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        };
    space
        .plane
        .store
        .processes()
        .insert_background_process(bg_row(
            root_running_bg,
            "sess-running",
            BackgroundProcessStatus::Running,
        ))
        .await
        .unwrap();
    space
        .plane
        .store
        .processes()
        .insert_background_process(bg_row(
            root_silent,
            "sess-exited",
            BackgroundProcessStatus::Exited,
        ))
        .await
        .unwrap();

    // 1. `space_attention_summary` lists only idle/failed in-progress Tasks,
    // oldest-activity first, excluding running-bg, waiting, and completed.
    let summary =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &owner)
            .await
            .expect("attention summary succeeds");
    assert_eq!(summary["idle_in_progress_count"], json!(2));
    let idle = summary["idle_in_progress_tasks"]
        .as_array()
        .expect("idle_in_progress_tasks array");
    assert_eq!(idle.len(), 2, "{idle:?}");
    assert_eq!(idle[0]["task"], json!(task_silent));
    assert_eq!(idle[0]["activity"], json!("idle"));
    assert_eq!(idle[0]["latest_author_kind"], json!("bot"));
    assert_eq!(
        idle[0]["latest_preview"],
        json!("Dispatched background job")
    );
    assert_eq!(idle[1]["task"], json!(task_failed));
    assert_eq!(idle[1]["activity"], json!("failed"));
    assert_eq!(idle[1]["latest_author_kind"], json!("user"));

    // Unauthorized User sees zero idle Tasks (ACL holds).
    let other_summary =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &other)
            .await
            .expect("other attention summary succeeds");
    assert_eq!(other_summary["idle_in_progress_count"], json!(0));
    assert_eq!(other_summary["idle_in_progress_tasks"], json!([]));

    // 2. `list_from_bot` (backing `task_list`) and `list_tasks_with_live_from_bot`
    // (backing `space_read_board`) agree on every Task's live activity.
    let listed = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = listed["tasks"].as_array().unwrap();
    let find_task = |id: Id| {
        rows.iter()
            .find(|row| row["task"] == json!(id))
            .expect("task present")
    };
    assert_eq!(find_task(task_running_bg)["activity"], json!("running"));
    assert_eq!(find_task(task_running_bg)["running_processes"], json!(1));
    assert_eq!(find_task(task_waiting)["activity"], json!("waiting"));
    assert_eq!(find_task(task_waiting)["waiting_kind"], json!("approval"));
    assert_eq!(find_task(task_failed)["activity"], json!("failed"));
    assert_eq!(find_task(task_silent)["activity"], json!("idle"));
    assert!(find_task(task_silent).get("running_processes").is_none());
    assert_eq!(
        find_task(task_silent)["latest_preview"],
        json!("Dispatched background job")
    );

    // 3. `group_read` agrees on every Thread's live activity.
    let scope = HistoryScope {
        chat: group,
        bot,
        acting: owner.id,
        run: waiting_run,
        group: true,
        cutoff: neha::seq::Seq::from_i64(i64::MAX).unwrap(),
    };
    let mcp = McpCatalog::build(Vec::new());
    let (raw, _) = run_record_tool(
        space.plane.store.backend(),
        &space.plane.state,
        &scope,
        &mcp,
        &MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await
    .expect("group_read succeeds");
    let group_json: Value = serde_json::from_str(&raw).unwrap();
    let threads = group_json["threads"].as_array().unwrap();
    let find_thread = |id: Id| {
        threads
            .iter()
            .find(|row| row["thread"] == json!(id))
            .expect("thread present")
    };
    assert_eq!(find_thread(root_running_bg)["activity"], json!("running"));
    assert_eq!(find_thread(root_running_bg)["running_processes"], json!(1));
    assert_eq!(find_thread(root_waiting)["activity"], json!("waiting"));
    assert_eq!(find_thread(root_waiting)["waiting_kind"], json!("approval"));
    assert_eq!(find_thread(root_failed)["activity"], json!("failed"));
    assert_eq!(find_thread(root_silent)["activity"], json!("idle"));
    assert_eq!(find_thread(root_silent)["latest_author_kind"], json!("bot"));
    assert_eq!(
        find_thread(root_silent)["latest_preview"],
        json!("Dispatched background job")
    );

    // 4. Scheduling a pending deferred wake on the previously idle Thread
    // turns its live activity to `running` across ALL THREE surfaces
    // (`attention_summary`, `task_list`, and `group_read`) WITHOUT inflating
    // `running_processes`.
    let now = space.plane.expiry.clock().now();
    let wake_due =
        neha::time::Timestamp::from_microseconds(now.as_microseconds() + 120_000_000).unwrap();
    space
        .plane
        .store
        .deferred_wakes()
        .upsert_deferred_wake(neha_record::store::deferred_wake::DeferredWakeRow {
            bot_id: bot,
            chat_id: group,
            thread_id: Some(root_silent),
            acting_user_id: owner.id,
            origin_run_id: Id::new(),
            origin_message_id: root_silent,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check CI status".to_owned(),
            due_at: Some(wake_due),
            consecutive_wakes: 0,
            status: neha_record::store::deferred_wake::DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // attention_summary excludes `task_silent` now that it has a pending wake.
    let summary_with_wake =
        crate::commands::attention::attention_summary(&space.context().attention_env(), &owner)
            .await
            .expect("attention summary succeeds");
    assert_eq!(summary_with_wake["idle_in_progress_count"], json!(1));
    let idle_with_wake = summary_with_wake["idle_in_progress_tasks"]
        .as_array()
        .unwrap();
    assert_eq!(idle_with_wake.len(), 1);
    assert_eq!(idle_with_wake[0]["task"], json!(task_failed));

    // task_list (`list_from_bot`) marks `task_silent` as `running` while
    // keeping `running_processes` absent (pure background-process count).
    let listed_with_wake = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let silent_task_row = listed_with_wake["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["task"] == json!(task_silent))
        .expect("task_silent present");
    assert_eq!(silent_task_row["activity"], json!("running"));
    assert!(
        silent_task_row.get("running_processes").is_none(),
        "deferred wake must not inflate running_processes in task_list: {silent_task_row:?}"
    );
    assert_eq!(
        serde_json::from_value::<neha::time::Timestamp>(silent_task_row["next_wake_at"].clone())
            .unwrap(),
        wake_due
    );
    assert_eq!(
        silent_task_row["next_wake_reason"],
        json!("check CI status")
    );

    // group_read also marks `root_silent` as `running` while keeping
    // `running_processes` absent.
    let (raw_with_wake, _) = run_record_tool(
        space.plane.store.backend(),
        &space.plane.state,
        &scope,
        &mcp,
        &MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await
    .expect("group_read succeeds");
    let group_with_wake: Value = serde_json::from_str(&raw_with_wake).unwrap();
    let silent_thread_row = group_with_wake["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["thread"] == json!(root_silent))
        .expect("root_silent present");
    assert_eq!(silent_thread_row["activity"], json!("running"));
    assert!(
        silent_thread_row.get("running_processes").is_none(),
        "deferred wake must not inflate running_processes in group_read: {silent_thread_row:?}"
    );
    assert_eq!(
        serde_json::from_value::<neha::time::Timestamp>(silent_thread_row["next_wake_at"].clone())
            .unwrap(),
        wake_due
    );
    assert_eq!(
        silent_thread_row["next_wake_reason"],
        json!("check CI status")
    );
}

#[tokio::test]
async fn list_from_bot_keeps_latest_preview_for_untitled_task_without_replies() {
    use neha::record::TaskState;

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(false);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root_untitled = Id::new();
    let task_untitled = Id::new();
    let root_titled = Id::new();
    let task_titled = Id::new();

    space
        .plane
        .store
        .append(neha_record::store::AppendRequest::new(
            Id::new(),
            "untitled-task-preview-setup",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Neha Dev",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": "neha-dev"}),
                ),
                draft(
                    EventKind::GroupMemberAdded,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot},
                        "added_by": owner.id,
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({
                        "message": root_untitled,
                        "chat": group,
                        "text": "Untracked follow-up without replies",
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
                draft(
                    EventKind::TaskCreated,
                    Author::User(owner.id),
                    json!({
                        "task": task_untitled,
                        "group": group,
                        "root_message": root_untitled,
                        "owner": owner.id,
                        "assignee": bot,
                        "state": TaskState::Ready,
                        "tags": [],
                        "needs": [],
                    }),
                )
                .at_version(2),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({
                        "message": root_titled,
                        "chat": group,
                        "text": "Titled task matching root",
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
                draft(
                    EventKind::TaskCreated,
                    Author::User(owner.id),
                    json!({
                        "task": task_titled,
                        "group": group,
                        "root_message": root_titled,
                        "title": "Titled task matching root",
                        "owner": owner.id,
                        "assignee": bot,
                        "state": TaskState::Ready,
                        "tags": [],
                        "needs": [],
                    }),
                )
                .at_version(2),
            ],
        ))
        .await
        .unwrap();

    let listed = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = listed["tasks"].as_array().unwrap();

    let untitled = rows
        .iter()
        .find(|row| row["task"] == json!(task_untitled))
        .expect("untitled task present");
    assert!(
        untitled.get("title").is_none(),
        "untitled task must omit title: {untitled}"
    );
    assert_eq!(
        untitled["latest_preview"],
        json!("Untracked follow-up without replies"),
        "untitled task with zero replies must keep latest_preview"
    );
    assert_eq!(untitled["latest_author_kind"], json!("user"));

    let titled = rows
        .iter()
        .find(|row| row["task"] == json!(task_titled))
        .expect("titled task present");
    assert_eq!(titled["title"], json!("Titled task matching root"));
    assert!(
        titled.get("latest_preview").is_none(),
        "explicit title matching root preview still deduplicates latest_preview: {titled}"
    );
}

#[tokio::test]
async fn task_list_activity_and_mine_only_filters_find_stalled_tasks_and_report_wakes() {
    use neha::record::{RunOrigin, TaskState};
    use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(false);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let group = Id::new();
    let root_idle = Id::new();
    let root_other = Id::new();
    let root_running = Id::new();
    let root_failed = Id::new();
    let task_idle = Id::new();
    let task_other = Id::new();
    let task_running = Id::new();
    let task_failed = Id::new();
    let failed_run = Id::new();
    let task_draft = |task: Id, root: Id, assignee: Id| {
        draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner.id,
                "assignee": assignee,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            }),
        )
        .at_version(2)
    };
    space
        .record(
            Id::new(),
            "task-list-filter-setup",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": other_computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": other_bot,
                        "owner": owner.id,
                        "name": "Other",
                        "computer": other_computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": "Ops"}),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": other_bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_idle, "chat": group, "text": "Idle task"}),
                ),
                task_draft(task_idle, root_idle, bot),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_other, "chat": group, "text": "Other bot task"}),
                ),
                task_draft(task_other, root_other, other_bot),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_running, "chat": group, "text": "Running task"}),
                ),
                task_draft(task_running, root_running, bot),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_failed, "chat": group, "text": "Failed task"}),
                ),
                task_draft(task_failed, root_failed, bot),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "chat": group,
                        "bot": bot,
                        "command": failed_run,
                        "message": root_failed,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "status": "failed",
                        "error": "empty reply",
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let now = space.plane.expiry.clock().now();
    let wake_due =
        neha::time::Timestamp::from_microseconds(now.as_microseconds() + 120_000_000).unwrap();
    space
        .plane
        .store
        .deferred_wakes()
        .upsert_deferred_wake(DeferredWakeRow {
            bot_id: bot,
            chat_id: group,
            thread_id: Some(root_running),
            acting_user_id: owner.id,
            origin_run_id: Id::new(),
            origin_message_id: root_running,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check CI status".to_owned(),
            due_at: Some(wake_due),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let idle_mine = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        Some("idle".to_owned()),
        true,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = idle_mine["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["task"], json!(task_idle));

    let idle_all = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        Some("idle".to_owned()),
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = idle_all["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().any(|row| row["task"] == json!(task_idle)));
    assert!(rows.iter().any(|row| row["task"] == json!(task_other)));

    let running = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        Some("running".to_owned()),
        true,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = running["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["task"], json!(task_running));
    assert_eq!(
        serde_json::from_value::<neha::time::Timestamp>(rows[0]["next_wake_at"].clone()).unwrap(),
        wake_due
    );
    assert_eq!(rows[0]["next_wake_reason"], json!("check CI status"));

    let failed = crate::commands::list_from_bot(
        space.plane.store.as_ref(),
        &space.plane.state,
        group,
        owner.id,
        bot,
        Some("failed".to_owned()),
        true,
        &[],
        None,
        20,
    )
    .await
    .expect("list_from_bot succeeds");
    let rows = failed["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["task"], json!(task_failed));
}

#[tokio::test]
async fn in_progress_failed_task_enters_digest_and_reopens_but_idle_or_running_does_not() {
    use neha::record::{RunOrigin, TaskState};

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root_failed = Id::new();
    let root_idle = Id::new();
    let root_running = Id::new();
    let task_failed = Id::new();
    let task_idle = Id::new();
    let task_running = Id::new();
    let failed_run = Id::new();
    let running_run = Id::new();
    let failed_reply = Id::new();
    let task_draft = |task: Id, root: Id| {
        draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            }),
        )
        .at_version(2)
    };
    space
        .record(
            Id::new(),
            "in-progress-failed-digest",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": "Ops"}),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({
                        "message": root_failed,
                        "chat": group,
                        "text": "Fix flaky build",
                    }),
                ),
                task_draft(task_failed, root_failed),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "chat": group,
                        "bot": bot,
                        "command": failed_run,
                        "message": root_failed,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "status": "failed",
                        "error": "empty reply",
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": failed_reply,
                        "chat": group,
                        "text": "I hit an error.",
                        "reply_to": root_failed,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_idle, "chat": group, "text": "Idle task"}),
                ),
                task_draft(task_idle, root_idle),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_running, "chat": group, "text": "Running task"}),
                ),
                task_draft(task_running, root_running),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": running_run,
                        "chat": group,
                        "bot": bot,
                        "command": running_run,
                        "message": root_running,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": running_run,
                        "chat": group,
                        "bot": bot,
                        "command": running_run,
                        "message": root_running,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the failed in_progress Task is a recent outcome");
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_eq!(outcomes[0]["task"], json!(task_failed));
    assert_eq!(outcomes[0]["state"], json!("failed"));
    assert!(outcomes.iter().all(|row| row["task"] != json!(task_idle)));

    command(&space, &owner, CommandCall::DigestAck { up_to_seq: None }).await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed
            .get("recent_outcomes")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)),
        "the watermark hides the acknowledged outcome: {listed}"
    );

    let reopened = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::TaskReopen { task: task_failed },
    )
    .await
    .expect("a failed in_progress Task reopens");
    assert_eq!(reopened.result["state"], json!("ready"));
    assert!(reopened.queued.contains(&bot), "{:?}", reopened.queued);
    let shown = command(&space, &owner, CommandCall::TaskShow { task: task_failed }).await;
    assert!(
        matches!(shown["state"].as_str(), Some("ready" | "claimed")),
        "{shown}"
    );

    for task in [task_idle, task_running] {
        let refused = execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            CommandCall::TaskReopen { task },
        )
        .await
        .err()
        .expect("a running or idle in_progress Task cannot be reopened");
        assert_eq!(
            refused.code(),
            neha::error::ErrorCode::InvalidArgument,
            "{}",
            refused.test_message()
        );
    }
}

#[tokio::test]
async fn in_progress_failed_task_without_message_after_digest_ack_still_surfaces_and_reopens() {
    use neha::record::{RunOrigin, TaskState};

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    let failed_run = Id::new();
    space
        .record(
            Id::new(),
            "in-progress-failed-after-ack-setup",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": "Ops"}),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root, "chat": group, "text": "Watch CI"}),
                ),
                draft(
                    EventKind::TaskCreated,
                    Author::User(owner.id),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": root,
                        "owner": owner.id,
                        "assignee": bot,
                        "state": TaskState::InProgress,
                        "tags": [],
                        "needs": [],
                    }),
                )
                .at_version(2),
            ],
            json!({}),
        )
        .await;

    // The User acknowledges everything up to the root Message first.
    command(&space, &owner, CommandCall::DigestAck { up_to_seq: None }).await;

    // A later wake Run fails without adding any Message to the Thread.
    space
        .record(
            Id::new(),
            "in-progress-failed-after-ack-run",
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "chat": group,
                        "bot": bot,
                        "command": failed_run,
                        "message": root,
                        "origin": RunOrigin::ProcessEvent,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": failed_run,
                        "status": "failed",
                        "error": "provider 500",
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let outcomes = listed["recent_outcomes"]
        .as_array()
        .expect("the un-messaged failure still surfaces after the digest floor");
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_eq!(outcomes[0]["task"], json!(task));
    assert_eq!(outcomes[0]["state"], json!("failed"));

    let reopened = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::TaskReopen { task },
    )
    .await
    .expect("the failed in_progress Task reopens");
    assert_eq!(reopened.result["state"], json!("ready"));
    assert!(reopened.queued.contains(&bot), "{:?}", reopened.queued);
}

#[tokio::test]
async fn in_progress_failed_task_reopen_refuses_running_process_or_pending_wake() {
    use neha::record::{RunOrigin, TaskState};
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
    use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;

    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root_bg = Id::new();
    let root_wake = Id::new();
    let task_bg = Id::new();
    let task_wake = Id::new();
    let bg_run = Id::new();
    let wake_run = Id::new();
    let task_draft = |task: Id, root: Id| {
        draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner.id,
                "assignee": bot,
                "state": TaskState::InProgress,
                "tags": [],
                "needs": [],
            }),
        )
        .at_version(2)
    };
    space
        .record(
            Id::new(),
            "in-progress-failed-reopen-guards",
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                draft(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({"group": group, "owner": owner.id, "name": "Ops"}),
                ),
                draft(
                    EventKind::GroupGrantSet,
                    Author::User(owner.id),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_bg, "chat": group, "text": "Build with bg"}),
                ),
                task_draft(task_bg, root_bg),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": bg_run,
                        "chat": group,
                        "bot": bot,
                        "command": bg_run,
                        "message": root_bg,
                        "origin": RunOrigin::ProcessEvent,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": bg_run,
                        "status": "failed",
                        "error": "empty reply",
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::MessageAdded,
                    Author::User(owner.id),
                    json!({"message": root_wake, "chat": group, "text": "Wait for CI"}),
                ),
                task_draft(task_wake, root_wake),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": wake_run,
                        "chat": group,
                        "bot": bot,
                        "command": wake_run,
                        "message": root_wake,
                        "origin": RunOrigin::ProcessEvent,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": wake_run,
                        "status": "failed",
                        "error": "empty reply",
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-still-running".to_owned(),
            bot_id: bot,
            chat_id: group,
            thread_id: Some(root_bg),
            origin_message_id: root_bg,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner.id,
            owner_key: "owner".to_owned(),
            label: String::new(),
            command_summary: "dsh".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: BackgroundProcessStatus::Running,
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
        .unwrap();
    let now = space.plane.expiry.clock().now();
    space
        .plane
        .store
        .deferred_wakes()
        .upsert_deferred_wake(DeferredWakeRow {
            bot_id: bot,
            chat_id: group,
            thread_id: Some(root_wake),
            acting_user_id: owner.id,
            origin_run_id: Id::new(),
            origin_message_id: root_wake,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check CI".to_owned(),
            due_at: Some(
                neha::time::Timestamp::from_microseconds(now.as_microseconds() + 120_000_000)
                    .unwrap(),
            ),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    for task in [task_bg, task_wake] {
        let refused = execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            CommandCall::TaskReopen { task },
        )
        .await
        .err()
        .expect("a failed in_progress Task with live work cannot be reopened");
        assert_eq!(
            refused.code(),
            neha::error::ErrorCode::InvalidArgument,
            "{}",
            refused.test_message()
        );
        let shown = command(&space, &owner, CommandCall::TaskShow { task }).await;
        assert_eq!(shown["state"], json!("in_progress"), "{shown}");
    }
}

/// Returns one named array field of an attention answer, empty when omitted.
fn list<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value
        .get(field)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Records `drafts` at one explicit instant, so a test can place an event
/// before the 7-day aging cutoff without sleeping.
async fn record_at(
    space: &TestSpace,
    label: &str,
    at: Timestamp,
    drafts: Vec<EventDraft>,
) -> Vec<neha::record::Event> {
    let appended = space
        .plane
        .store
        .append(
            neha_record::store::AppendRequest::new(Id::new(), label.to_owned(), drafts).with_at(at),
        )
        .await
        .unwrap();
    assert!(!appended.existing);
    appended.events
}

/// Builds the Users, Bot, Group, and root Message an attention projection
/// test needs, returning `(computer, bot, group, root, drafts)`.
fn attention_group_drafts(
    owner: &Account,
    other: Option<&Account>,
    name: &str,
) -> (Id, Id, Id, Id, Vec<EventDraft>) {
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let mut drafts = vec![
        draft(
            EventKind::ComputerCreated,
            Author::User(owner.id),
            json!({
                "computer": computer,
                "owner": owner.id,
                "kind": "hosted",
                "workspace": "/tmp/ws",
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner.id),
            json!({
                "bot": bot,
                "owner": owner.id,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner.id),
            json!({"group": group, "owner": owner.id, "name": name}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner.id),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner.id),
            json!({
                "message": root,
                "chat": group,
                "text": "Work thread",
                "mentions": [],
                "all_bots": false,
            }),
        ),
    ];
    if let Some(other) = other {
        drafts.push(draft(
            EventKind::GroupGrantSet,
            Author::User(owner.id),
            json!({
                "group": group,
                "principal": {"kind": "user", "id": other.id},
                "role": "post",
            }),
        ));
    }
    (computer, bot, group, root, drafts)
}

/// Records one Group readable by `owner` and optionally `other` as Post, with
/// one Bot and a root Message for its Threads.
async fn seed_attention_group(
    space: &TestSpace,
    owner: &Account,
    other: Option<&Account>,
    name: &str,
) -> (Id, Id, Id) {
    let (_, bot, group, root, drafts) = attention_group_drafts(owner, other, name);
    space
        .record(Id::new(), "attention-group", drafts, json!({}))
        .await;
    (group, root, bot)
}

/// The drafts that block one Task and attach a summon covering it.
#[allow(clippy::too_many_arguments)]
fn blocked_task_summon_drafts(
    owner: Id,
    bot: Id,
    group: Id,
    root: Id,
    task: Id,
    summon: Id,
    users: Vec<Id>,
    kind: Option<&str>,
) -> Vec<EventDraft> {
    vec![
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "title": "Blocked task",
                "owner": owner,
                "assignee": bot,
                "state": "ready",
                "tags": [],
                "needs": [],
            }),
        )
        .at_version(2),
        draft(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": task,
                "state": "blocked",
                "by": owner,
                "reason": "Needs input",
                "source": "user",
            }),
        ),
        draft(
            EventKind::SummonAdded,
            Author::Bot(bot),
            json!({
                "summon": summon,
                "message": Id::new(),
                "chat": group,
                "thread": null,
                "bot": bot,
                "run": Id::new(),
                "acting": owner,
                "kind": kind,
                "reason": "Task needs input",
                "users": users,
                "tasks": [task],
            }),
        )
        .acting(owner),
    ]
}

#[tokio::test]
async fn attention_blocked_task_reappears_after_its_summon_ends_and_when_reblocked() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root, bot) = seed_attention_group(&space, &owner, Some(&other), "Launch").await;
    let task = Id::new();
    let summon = Id::new();
    space
        .record(
            Id::new(),
            "blocked-task-summon",
            blocked_task_summon_drafts(owner.id, bot, group, root, task, summon, Vec::new(), None),
            json!({}),
        )
        .await;

    // While the summon is active it covers the blocked Task.
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(list(&listed, "summons").len(), 1, "{listed}");
    assert_eq!(list(&listed, "summons")[0]["tasks"], json!([task]));
    assert!(
        list(&listed, "task_requests").is_empty(),
        "the active summon covers its Task: {listed}"
    );

    // A later Message from the same Bot auto-dismisses the summon while the
    // Task stays blocked; the Task request must surface again.
    space
        .record(
            Id::new(),
            "bot-followup",
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": Id::new(),
                        "chat": group,
                        "text": "Still working on it",
                        "mentions": [],
                        "all_bots": false,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        list(&listed, "summons").is_empty(),
        "the Bot's later Message settles the summon: {listed}"
    );
    let requests = list(&listed, "task_requests");
    assert_eq!(requests.len(), 1, "{listed}");
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "blocked");

    // Unblocking and blocking the Task again with no new SummonAdded must not
    // be hidden by the historical summon event.
    space
        .record(
            Id::new(),
            "reblock-task",
            vec![
                draft(
                    EventKind::TaskStateChanged,
                    Author::User(owner.id),
                    json!({"task": task, "state": "ready", "by": owner.id, "source": "user"}),
                ),
                draft(
                    EventKind::TaskStateChanged,
                    Author::User(owner.id),
                    json!({
                        "task": task,
                        "state": "blocked",
                        "by": owner.id,
                        "reason": "Needs input again",
                        "source": "user",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(list(&listed, "summons").is_empty(), "{listed}");
    let requests = list(&listed, "task_requests");
    assert_eq!(requests.len(), 1, "{listed}");
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "blocked");
}

#[tokio::test]
async fn attention_summon_targets_cover_a_blocked_task_only_for_targeted_users() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root, bot) = seed_attention_group(&space, &owner, Some(&other), "Team").await;
    let task = Id::new();
    let summon = Id::new();
    let mut drafts = blocked_task_summon_drafts(
        owner.id,
        bot,
        group,
        root,
        task,
        summon,
        vec![owner.id],
        Some("decision"),
    );
    // The Task belongs to the other Post member, not the summon target.
    let created = drafts.first_mut().expect("TaskCreated draft");
    created.data["owner"] = json!(other.id);
    space
        .record(Id::new(), "shared-group-summon", drafts, json!({}))
        .await;

    let alice = command(&space, &owner, CommandCall::AttentionList).await;
    let summons = list(&alice, "summons");
    assert_eq!(summons.len(), 1, "{alice}");
    assert_eq!(summons[0]["tasks"], json!([task]));
    assert!(
        list(&alice, "task_requests").is_empty(),
        "the targeted User sees the summon instead of a duplicate Task request: {alice}"
    );

    let bob = command(&space, &other, CommandCall::AttentionList).await;
    assert!(
        list(&bob, "summons").is_empty(),
        "a non-target never receives the summon: {bob}"
    );
    let requests = list(&bob, "task_requests");
    assert_eq!(requests.len(), 1, "{bob}");
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "blocked");
    assert_eq!(requests[0]["waiting_on"], json!(other.id));
}

#[tokio::test]
async fn attention_dismissing_a_merged_summon_hides_its_blocked_task() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root, bot) = seed_attention_group(&space, &owner, Some(&other), "Dismiss").await;
    let task = Id::new();
    let summon = Id::new();
    space
        .record(
            Id::new(),
            "dismiss-merged-summon",
            blocked_task_summon_drafts(owner.id, bot, group, root, task, summon, Vec::new(), None),
            json!({}),
        )
        .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(list(&listed, "summons").len(), 1, "{listed}");
    assert!(list(&listed, "task_requests").is_empty(), "{listed}");
    assert_eq!(listed["waiting_requests"], json!(1), "{listed}");

    let dismissed = command(&space, &owner, CommandCall::SummonDismiss { summon }).await;
    assert_eq!(dismissed, json!({"dismissed": summon}));
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(list(&listed, "summons").is_empty(), "{listed}");
    assert!(
        list(&listed, "task_requests").is_empty(),
        "dismissing the merged summon also hides its blocked Task: {listed}"
    );
    assert_eq!(
        listed.get("waiting_requests"),
        None,
        "the dismissed request leaves the unmuted T1 count: {listed}"
    );
    let other_listed = command(&space, &other, CommandCall::AttentionList).await;
    let other_requests = list(&other_listed, "task_requests");
    assert_eq!(
        other_requests.len(),
        1,
        "another Post member still sees the blocked Task request: {other_listed}"
    );
    assert_eq!(other_requests[0]["task"], json!(task));
    assert_eq!(other_requests[0]["kind"], "blocked");

    // Unblocking and blocking the Task again moves changed_seq past the
    // dismissal, so the Task request returns without a new summon.
    space
        .record(
            Id::new(),
            "reblock-after-dismiss",
            vec![
                draft(
                    EventKind::TaskStateChanged,
                    Author::User(owner.id),
                    json!({"task": task, "state": "ready", "by": owner.id, "source": "user"}),
                ),
                draft(
                    EventKind::TaskStateChanged,
                    Author::User(owner.id),
                    json!({
                        "task": task,
                        "state": "blocked",
                        "by": owner.id,
                        "reason": "Needs input again",
                        "source": "user",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(list(&listed, "summons").is_empty(), "{listed}");
    let requests = list(&listed, "task_requests");
    assert_eq!(requests.len(), 1, "{listed}");
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(listed["waiting_requests"], json!(1), "{listed}");
}

#[tokio::test]
async fn attention_multi_target_summon_dismissal_is_per_account() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root, bot) = seed_attention_group(&space, &owner, Some(&other), "Dismiss").await;
    let task = Id::new();
    let summon = Id::new();
    space
        .record(
            Id::new(),
            "multi-target-summon",
            blocked_task_summon_drafts(
                owner.id,
                bot,
                group,
                root,
                task,
                summon,
                vec![owner.id, other.id],
                None,
            ),
            json!({}),
        )
        .await;

    for account in [&owner, &other] {
        let listed = command(&space, account, CommandCall::AttentionList).await;
        let summons = list(&listed, "summons");
        assert_eq!(summons.len(), 1, "{account:?}: {listed}");
        assert_eq!(summons[0]["summon"], json!(summon), "{listed}");
    }

    let dismissed = command(&space, &owner, CommandCall::SummonDismiss { summon }).await;
    assert_eq!(dismissed, json!({"dismissed": summon}));
    let owner_listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(list(&owner_listed, "summons").is_empty(), "{owner_listed}");
    assert!(
        list(&owner_listed, "task_requests").is_empty(),
        "the owner's dismissal also hides the merged blocked Task: {owner_listed}"
    );
    let other_listed = command(&space, &other, CommandCall::AttentionList).await;
    let other_summons = list(&other_listed, "summons");
    assert_eq!(
        other_summons.len(),
        1,
        "another target still sees the summon: {other_listed}"
    );
    assert_eq!(other_summons[0]["summon"], json!(summon), "{other_listed}");

    command(&space, &other, CommandCall::SummonDismiss { summon }).await;
    let other_listed = command(&space, &other, CommandCall::AttentionList).await;
    assert!(list(&other_listed, "summons").is_empty(), "{other_listed}");
    assert!(
        list(&other_listed, "task_requests").is_empty(),
        "{other_listed}"
    );
}

#[tokio::test]
async fn attention_ages_a_failed_task_by_its_latest_failed_run() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    let now = Timestamp::now().as_microseconds();
    let old_at =
        Timestamp::from_microseconds(now - 8 * 24 * 60 * 60 * 1_000_000).expect("old instant");
    let recent_at =
        Timestamp::from_microseconds(now - 60 * 60 * 1_000_000).expect("recent instant");
    let (_, bot, group, root, mut drafts) = attention_group_drafts(&owner, Some(&other), "Long");
    drafts.insert(
        0,
        draft(
            EventKind::UserJoined,
            Author::User(other.id),
            json!({"display_name": "Grace", "is_admin": false}),
        ),
    );
    drafts.insert(
        0,
        draft(
            EventKind::UserJoined,
            Author::User(owner.id),
            json!({"display_name": "Ada", "is_admin": false}),
        ),
    );
    let task = Id::new();
    let run = Id::new();
    drafts.push(
        draft(
            EventKind::TaskCreated,
            Author::User(owner.id),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "title": "Long running task",
                "owner": owner.id,
                "assignee": bot,
                "state": "in_progress",
                "tags": [],
                "needs": [],
            }),
        )
        .at_version(2),
    );
    drafts.push(
        draft(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": root,
                "origin": RunOrigin::User,
            }),
        )
        .acting(owner.id),
    );
    record_at(&space, "old-task", old_at, drafts).await;
    let finished = record_at(
        &space,
        "recent-failure",
        recent_at,
        vec![
            draft(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": run, "status": "failed", "error": "boom"}),
            )
            .acting(owner.id),
        ],
    )
    .await;

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let requests = list(&listed, "task_requests");
    assert_eq!(
        requests.len(),
        1,
        "a recent failure keeps a long-running Task in task_requests: {listed}"
    );
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "failed");
    let created_at = requests[0]["created_at"]
        .as_str()
        .expect("a timestamp string")
        .parse::<Timestamp>()
        .expect("a valid timestamp");
    assert_eq!(created_at, recent_at, "the failed Run supplies the age");
    let seq: neha::seq::Seq = serde_json::from_value(requests[0]["seq"].clone()).unwrap();
    assert_eq!(seq, finished[0].seq, "the failed Run supplies the seq");
}

#[tokio::test]
async fn attention_shows_a_failed_task_again_after_dismissal_and_retry() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, root, bot) = seed_attention_group(&space, &owner, Some(&other), "Retry").await;
    let task = Id::new();
    let run = Id::new();
    let created = space
        .record_events(
            Id::new(),
            "failed-task-setup",
            vec![
                draft(
                    EventKind::TaskCreated,
                    Author::User(owner.id),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": root,
                        "title": "Flaky task",
                        "owner": owner.id,
                        "assignee": bot,
                        "state": "in_progress",
                        "tags": [],
                        "needs": [],
                    }),
                )
                .at_version(2),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": root,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "failed", "error": "boom"}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let first_seq = created.last().expect("RunFinished event").seq;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let requests = list(&listed, "task_requests");
    assert_eq!(requests.len(), 1, "{listed}");
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "failed");
    let seq: neha::seq::Seq = serde_json::from_value(requests[0]["seq"].clone()).unwrap();
    assert_eq!(seq, first_seq);

    let dismissed = command(&space, &owner, CommandCall::SummonDismiss { summon: task }).await;
    assert_eq!(dismissed, json!({"dismissed": task}));
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        list(&listed, "task_requests").is_empty(),
        "a dismissed failed Task stays hidden: {listed}"
    );

    // The Task stays in progress across the retry, so its changed_seq does
    // not move; the new failed Run's seq must reopen the request.
    let retry_run = Id::new();
    let retried = space
        .record_events(
            Id::new(),
            "failed-task-retry",
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": retry_run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": root,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": retry_run, "status": "failed", "error": "boom again"}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let retry_seq = retried.last().expect("RunFinished event").seq;
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let requests = list(&listed, "task_requests");
    assert_eq!(
        requests.len(),
        1,
        "a new failed Run reopens the dismissed Task request: {listed}"
    );
    assert_eq!(requests[0]["task"], json!(task));
    assert_eq!(requests[0]["kind"], "failed");
    let seq: neha::seq::Seq = serde_json::from_value(requests[0]["seq"].clone()).unwrap();
    assert_eq!(seq, retry_seq);
}

#[tokio::test]
async fn attention_summon_events_honor_the_aging_lower_bound() {
    let space = TestSpace::open().await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (group, _, bot) = seed_attention_group(&space, &owner, Some(&other), "Events").await;
    let now = Timestamp::now().as_microseconds();
    let old_at =
        Timestamp::from_microseconds(now - 8 * 24 * 60 * 60 * 1_000_000).expect("old instant");
    let recent_at =
        Timestamp::from_microseconds(now - 60 * 60 * 1_000_000).expect("recent instant");
    let old_summon = Id::new();
    let recent_summon = Id::new();
    let summon_draft = |summon: Id, reason: &str| {
        draft(
            EventKind::SummonAdded,
            Author::Bot(bot),
            json!({
                "summon": summon,
                "message": Id::new(),
                "chat": group,
                "thread": null,
                "bot": bot,
                "run": Id::new(),
                "acting": owner.id,
                "kind": "decision",
                "reason": reason,
                "users": [owner.id],
                "tasks": [],
            }),
        )
        .acting(owner.id)
    };
    record_at(
        &space,
        "old-summon",
        old_at,
        vec![summon_draft(old_summon, "Old")],
    )
    .await;
    record_at(
        &space,
        "recent-summon",
        recent_at,
        vec![summon_draft(recent_summon, "Recent")],
    )
    .await;

    let cutoff = now - 7 * 24 * 60 * 60 * 1_000_000;
    let events = space
        .plane
        .store
        .reader()
        .summon_events(cutoff)
        .await
        .expect("summon events read");
    assert_eq!(
        events.len(),
        1,
        "events older than the lower bound are not read: {events:?}"
    );
    assert_eq!(events[0].data["summon"], json!(recent_summon));

    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    let summons = list(&listed, "summons");
    assert_eq!(summons.len(), 1, "{listed}");
    assert_eq!(summons[0]["summon"], json!(recent_summon));
}
