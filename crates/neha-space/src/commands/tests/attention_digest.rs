//! The Primary Bot digest projection: recent unread Board Task outcomes, the
//! process-local watermark, and the summary thresholds of `digest_snapshot`.

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::CommandCall;
use neha::usage::ProviderScope;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use super::super::fixtures::TestSpace;
use crate::commands::execute;
use crate::identity::{Account, Session};
use crate::state::{ModelView, ProviderView};
use crate::store::RecordBackend as _;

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

/// Runs a fake Provider that never finishes its reply, so the assist timeout
/// decides the outcome.
async fn stalled_provider() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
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

    // Marking the backlog seen writes the process-local watermark and drops
    // the outcomes from the next read.
    let acked = command(&space, &owner, CommandCall::DigestAck).await;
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

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(snapshot["backlog"], json!(1));
    assert_eq!(snapshot["unread_outcomes"], json!(1));
    assert_eq!(snapshot["waiting"], json!(0));
    assert!(snapshot.get("summary").is_none(), "one item reads no Model");
    assert!(snapshot.get("fingerprint").is_none());

    // A second unread outcome reaches the threshold. No Model is configured,
    // so the Space answers the deterministic summary and bills nothing.
    seed_task(&space, &owner, board, root, "failed", Some("Another hint")).await;
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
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
            .usage_records(Some(owner.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "no Model means no billing row"
    );

    // The same backlog answers the same fingerprint, so one card refreshes in
    // place instead of stacking.
    let again = command(&space, &owner, CommandCall::DigestSnapshot).await;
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

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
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
    let again = command(&space, &owner, CommandCall::DigestSnapshot).await;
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

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(bodies.lock().unwrap().len(), 1);
    assert_eq!(snapshot["summary_source"], json!("fallback"));
    assert!(
        !snapshot["summary"].as_str().unwrap().contains("```"),
        "the fallback never carries the Model's fence"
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
    let snapshot = command(&space, &other, CommandCall::DigestSnapshot).await;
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

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(snapshot["unread_outcomes"], json!(1));
    assert_eq!(snapshot["backlog"], json!(1));
}

#[tokio::test]
async fn outcomes_skip_other_owners_and_archived_boards() {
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

    // The other User reads this Board, but owns no Task on it.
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
    assert!(
        listed.get("recent_outcomes").is_none(),
        "a readable Board whose Task belongs to another User is not an outcome: {listed}"
    );

    // The owner still sees it, and archiving the Board drops it.
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert_eq!(listed["recent_outcomes"][0]["task"], json!(task));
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
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "an archived Board drops its outcomes: {listed}"
    );
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));
}

#[tokio::test]
async fn digest_snapshot_falls_back_when_the_model_times_out() {
    let space = TestSpace::open().await;
    let (base_url, task) = stalled_provider().await;
    seed_model(&space, base_url).await;
    let owner = super::super::fixtures::account(true);
    let other = super::super::fixtures::account(false);
    seed_people(&space, &owner, &other).await;
    let (board, root) = seed_board(&space, &owner, "Slow Board").await;
    seed_task(&space, &owner, board, root, "completed", None).await;
    seed_task(&space, &owner, board, root, "failed", None).await;

    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(snapshot["backlog"], json!(2));
    assert_eq!(snapshot["summary_source"], json!("fallback"));
    assert!(snapshot["summary"].as_str().is_some());
    assert!(
        space
            .plane
            .store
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
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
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
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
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
    let acked = command(&space, &owner, CommandCall::DigestAck).await;
    assert!(acked["seen_at"].as_str().is_some());
    let listed = command(&space, &owner, CommandCall::AttentionList).await;
    assert!(
        listed.get("recent_outcomes").is_none(),
        "the acknowledged outcome leaves: {listed}"
    );
    assert!(listed["digest_seen_at"].as_str().is_some());
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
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
    let snapshot = command(&space, &owner, CommandCall::DigestSnapshot).await;
    assert_eq!(snapshot["unread_outcomes"], json!(0));
    assert_eq!(snapshot["backlog"], json!(0));
}
