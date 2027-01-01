use super::*;

/// Seeds one Bot, its Chat, and one started Run of that Chat.
fn started_run(computer: Id, bot: Id, chat: Id, run: Id, owner: Id) -> Vec<EventDraft> {
    let data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    // A seed records no command row, so the Run's end may settle none.
    let mut queued = data.clone();
    queued["settles_command"] = json!(false);
    vec![
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": format!("Bot {bot}"),
                "computer": computer,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
        EventDraft::new(EventKind::RunStarted, Author::Bot(bot), data).acting(owner),
    ]
}

/// A Worker runtime whose Supervisor records every Computer it is asked to
/// stop, and the task serving it.
#[allow(clippy::type_complexity)]
async fn stopping_worker() -> (
    Arc<std::sync::Mutex<Vec<String>>>,
    Arc<crate::workers::WorkerRuntime>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::post;

    let stops = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorder = Arc::clone(&stops);
    let supervisor = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(
            move |axum::extract::Path(computer): axum::extract::Path<String>| {
                let recorder = Arc::clone(&recorder);
                async move {
                    recorder.lock().unwrap().push(computer);
                    StatusCode::NO_CONTENT
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let worker = crate::workers::WorkerRuntime::with_http(
        crate::workers::WorkerConfig::for_test(
            format!("http://{address}"),
            "supervisor-token",
            false,
            std::time::Duration::from_secs(1),
        ),
        Arc::new(reqwest::Client::new()),
    )
    .unwrap();
    (stops, worker, supervisor_task)
}

/// Creates one shared Hosted Computer this Space owns.
async fn shared_computer(space: &TestSpace, owner: &Account, name: &str) -> Id {
    let created = computer_create(
        &space.context().computers_env(),
        owner,
        Id::new(),
        format!("create-{name}"),
        neha::surface::ComputerCreate {
            name: name.to_owned(),
            sharing: ComputerSharing::Shared,
        },
    )
    .await
    .unwrap();
    serde_json::from_value(created.result["id"].clone()).unwrap()
}

/// A forced stop ends the work that would wake the Computer again: the
/// active Run, a Run waiting for its screen, the screens a viewer holds or
/// may reconnect to, and every demand signal the manager reads before it
/// starts a Worker. A Run waiting for an answer holds no demand and resumes
/// on its own, so the stop leaves it alone.
#[tokio::test]
async fn a_forced_stop_ends_the_runs_and_screens_that_would_wake_the_computer() {
    let (space, owner) = computer_space().await;
    // Shared, so several Bots can work the same Computer.
    let computer = shared_computer(&space, &owner, "Box").await;
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let screen_bot = Id::new();
    let screen_chat = Id::new();
    let screen_run = Id::new();
    let approval_bot = Id::new();
    let approval_chat = Id::new();
    let approval_run = Id::new();
    let approval = Id::new();
    let mut drafts = started_run(computer, bot, chat, run, owner.id);
    drafts.extend(started_run(
        computer,
        screen_bot,
        screen_chat,
        screen_run,
        owner.id,
    ));
    drafts.push(
        EventDraft::new(
            EventKind::RunWaiting,
            Author::Bot(screen_bot),
            json!({"run": screen_run, "reason": "control", "computer": computer}),
        )
        .acting(owner.id),
    );
    drafts.extend(started_run(
        computer,
        approval_bot,
        approval_chat,
        approval_run,
        owner.id,
    ));
    drafts.push(
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(approval_bot),
            json!({
                "approval": approval,
                "run": approval_run,
                "bot": approval_bot,
                "computer": computer,
                "chat": approval_chat,
                "acting": owner.id,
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
                "cautions": ["not_undoable"],
            }),
        )
        .acting(owner.id),
    );
    space
        .record(Id::new(), "force-stop-runs", drafts, json!({}))
        .await;
    // A User holds this Computer's screen, and another viewer watches it:
    // both are demand the manager would keep the Worker for.
    let screens = &space.plane.screens;
    let held = screens.open(computer, bot, owner.id);
    screens.claim(&held.session).expect("the screen is free");
    let watching = screens.open(computer, bot, Id::new());

    let (stops, worker, supervisor_task) = stopping_worker().await;

    let outcome = crate::commands::command_root(computer_admin_stop(
        &space.context_with_worker(&worker).computers_env(),
        &owner,
        computer,
    ))
    .await
    .unwrap();
    supervisor_task.abort();

    assert_eq!(
        worker.phase(computer),
        WorkerPhase::Asleep,
        "the Worker is reported asleep once its stop answers"
    );
    assert!(
        outcome.committed.is_none(),
        "the stop answer itself commits no event"
    );
    assert_eq!(
        stops.lock().unwrap().as_slice(),
        [computer.to_string()],
        "the Supervisor is asked to stop the Worker exactly once"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            !state.runs.contains_key(&run),
            "the Run working the Computer no longer holds the projection"
        );
        assert!(
            !state.runs.contains_key(&screen_run),
            "the Run waiting for the released screen ends with it"
        );
        assert_eq!(
            state.runs[&approval_run].status,
            neha_record::state::RunStatus::Waiting,
            "a Run waiting for an answer holds no demand and stays"
        );
        assert_eq!(state.runs[&approval_run].approval, Some(approval));
    }
    let mut ended = Vec::new();
    for event in space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events
    {
        if event.kind == EventKind::RunFinished {
            assert_eq!(event.data["status"], json!("cancelled"));
            ended.push(event.data["run"].clone());
        }
    }
    assert_eq!(ended, [json!(run), json!(screen_run)]);
    let mut queued = vec![bot, screen_bot];
    queued.sort_unstable();
    assert_eq!(outcome.queued, queued, "only the ended Runs' Bots wake");
    assert!(*held.cancelled.borrow(), "the controlling viewer ends");
    assert!(*watching.cancelled.borrow(), "the watching viewer ends");
    assert!(screens.held_on(computer).is_empty());
    assert!(
        screens
            .watched_bots()
            .iter()
            .all(|(known, _)| *known != computer),
        "no viewer keeps watching a stopped Computer"
    );
    assert!(
        !crate::workers::computer_active(screens, worker.has_run_demand(computer), computer,),
        "the manager reads no demand, so the stopped Computer cannot wake itself"
    );
}

/// A Run that finished its last Action still holds the Worker's demand for
/// the rest of its turn, and a Run using the Computer through a Computer
/// Grant never names it in the projection. Ending the stop's own demand
/// means ending those Runs too; another Computer's demanding Run is not
/// this stop's.
#[tokio::test]
async fn a_forced_stop_ends_a_run_that_only_holds_the_demand() {
    let (space, owner) = computer_space().await;
    let target = shared_computer(&space, &owner, "Target").await;
    let other = shared_computer(&space, &owner, "Other").await;
    let (bot_a, chat_a, run_a) = (Id::new(), Id::new(), Id::new());
    let (bot_demand, chat_demand, run_demand) = (Id::new(), Id::new(), Id::new());
    let (bot_other, chat_other, run_other) = (Id::new(), Id::new(), Id::new());
    let mut drafts = started_run(target, bot_a, chat_a, run_a, owner.id);
    drafts.extend(started_run(
        other,
        bot_demand,
        chat_demand,
        run_demand,
        owner.id,
    ));
    drafts.extend(started_run(
        other, bot_other, chat_other, run_other, owner.id,
    ));
    space
        .record(Id::new(), "force-stop-demand", drafts, json!({}))
        .await;

    let (stops, worker, supervisor_task) = stopping_worker().await;
    // The Run using the target finished its last Action but keeps the
    // turn's demand, exactly like a Run using it through a Grant.
    let demand = worker.acquire_run_demand(target, run_demand, owner.id);
    let elsewhere = worker.acquire_run_demand(other, run_other, owner.id);

    crate::commands::command_root(computer_admin_stop(
        &space.context_with_worker(&worker).computers_env(),
        &owner,
        target,
    ))
    .await
    .unwrap();
    supervisor_task.abort();

    assert_eq!(
        stops.lock().unwrap().as_slice(),
        [target.to_string()],
        "only the stopped Computer reaches the Supervisor"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            !state.runs.contains_key(&run_a),
            "a Run working the Computer ends with the stop"
        );
        assert!(
            !state.runs.contains_key(&run_demand),
            "a Run that only holds the demand ends with the stop"
        );
        assert_eq!(
            state.runs[&run_other].status,
            neha_record::state::RunStatus::Running,
            "another Computer's demanding Run is not this stop's"
        );
    }
    let mut ended = Vec::new();
    for event in space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events
    {
        if event.kind == EventKind::RunFinished {
            assert_eq!(event.data["status"], json!("cancelled"));
            ended.push(event.data["run"].clone());
        }
    }
    assert_eq!(ended, [json!(run_a), json!(run_demand)]);
    assert!(
        worker.has_run_demand(other),
        "the other Computer's demand is untouched"
    );
    // The cancelled Run's own task would drop the guard; the test holds it.
    drop(demand);
    assert!(!worker.has_run_demand(target));
    assert!(
        !crate::workers::computer_active(
            &space.plane.screens,
            worker.has_run_demand(target),
            target,
        ),
        "the manager reads no demand, so the stopped Computer cannot wake itself"
    );
    drop(elsewhere);
}

fn archived_computer_view(computer: Id, owner: Id) -> ComputerView {
    serde_json::from_value(json!({
        "id": computer,
        "owner": owner,
        "kind": "hosted",
        "online": false,
        "workspace": format!("workspaces/{computer}"),
        "name": "Desktop",
        "sharing": "exclusive",
        "space": false,
    }))
    .unwrap()
}

fn archived_row(
    computer: Id,
    state: neha_record_sql::store::archive::WorkspaceArchiveState,
    key: Option<String>,
    now: i64,
) -> neha_record_sql::store::archive::WorkspaceArchiveRow {
    neha_record_sql::store::archive::WorkspaceArchiveRow {
        computer_id: computer,
        state,
        last_awake_at: now - 10 * 86_400_000_000,
        unassigned_since: None,
        archive_generation: 1,
        multipart_upload_id: None,
        object_key: key.clone(),
        sha256: key
            .as_ref()
            .map(|_| neha::blob::digest(b"archived-payload")),
        bytes: key.as_ref().map(|_| b"archived-payload".len() as i64),
        updated_at: now,
    }
}

async fn recording_delete_supervisor(
    status: Arc<std::sync::Mutex<axum::http::StatusCode>>,
) -> (
    String,
    Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::http::{Method, StatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::routing::delete;
    use axum::{Json, Router};

    let calls: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let delete_calls = Arc::clone(&calls);
    let delete_status = Arc::clone(&status);
    let fallback_calls = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}",
            delete(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let calls = Arc::clone(&delete_calls);
                    let status = Arc::clone(&delete_status);
                    async move {
                        calls.lock().unwrap().push(format!("delete {computer}"));
                        let status = *status.lock().unwrap();
                        if status == StatusCode::NO_CONTENT {
                            return StatusCode::NO_CONTENT.into_response();
                        }
                        (status, Json(json!({"error": "delete refused"}))).into_response()
                    }
                },
            ),
        )
        .fallback(move |method: Method, uri: Uri| {
            let calls = Arc::clone(&fallback_calls);
            async move {
                calls
                    .lock()
                    .unwrap()
                    .push(format!("{method} {}", uri.path()));
                (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response()
            }
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), calls, task)
}

#[tokio::test]
async fn an_archived_computer_resets_and_deletes_without_a_pvc() {
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use axum::http::StatusCode;
    use neha_record_sql::store::archive::WorkspaceArchiveState;

    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .insert(computer, archived_computer_view(computer, account.id));
    let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
    let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        supervisor,
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let s3 = neha_blob::test_fake_s3::FakeS3::start().await;
    let objects = s3.store().clone();
    let storage = s3.s3_storage("neha", "test");
    let blobs = neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
    let object = format!("test/{key}");
    objects
        .objects
        .lock()
        .unwrap()
        .insert(object.clone(), b"archived-payload".to_vec());
    let now = neha::time::Timestamp::now().as_microseconds();
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Archived,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let context = space
        .context_with_worker_builder(&worker)
        .blobs(&blobs)
        .build();

    // An archived reset clears the residual Supervisor volume, then the
    // ledger, then the object; no PVC is created and no restore/start runs.
    let outcome = computer_reset(
        &context.computers_env(),
        &account,
        Id::new(),
        "reset-archived".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["computer"], json!(computer));
    assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
    assert!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        objects.len(&object).is_some(),
        "the obsolete object waits in the background delete queue"
    );
    assert!(
        worker
            .archive_memory()
            .orphan_objects
            .iter()
            .any(|entry| entry.key == key),
        "the reset queues the object instead of waiting on S3"
    );
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&computer)
    );

    // A transfer in flight conflicts with reset and delete.
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Restoring,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let error = match computer_reset(
        &context.computers_env(),
        &account,
        Id::new(),
        "reset-restoring".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("a restoring Computer cannot be reset"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Conflict);
    let error = match computer_delete(
        &context.computers_env(),
        &account,
        Id::new(),
        "delete-restoring".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("a restoring Computer cannot be deleted"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Conflict);

    // An archived delete removes the Computer and its row even when the
    // Supervisor is unreachable; its object is removed best effort.
    objects
        .objects
        .lock()
        .unwrap()
        .insert(object.clone(), b"archived-payload".to_vec());
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Archived,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let unreachable = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let delete_context = space
        .context_with_worker_builder(&unreachable)
        .blobs(&blobs)
        .build();
    computer_delete(
        &delete_context.computers_env(),
        &account,
        Id::new(),
        "delete-archived".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&computer)
    );
    assert!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        objects.len(&object).is_some(),
        "the delete queues the obsolete object for background removal"
    );
    assert!(
        unreachable
            .archive_memory()
            .orphan_objects
            .iter()
            .any(|entry| entry.key == key),
        "the delete never waits on S3 after removing the Computer"
    );
    task.abort();
}

#[tokio::test]
async fn an_archived_reset_fails_closed_on_residual_pvc_cleanup_failure_and_retries() {
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use axum::http::StatusCode;
    use neha_record_sql::store::archive::WorkspaceArchiveState;

    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .insert(computer, archived_computer_view(computer, account.id));
    let status = Arc::new(std::sync::Mutex::new(StatusCode::CONFLICT));
    let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        supervisor,
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let s3 = neha_blob::test_fake_s3::FakeS3::start().await;
    let objects = s3.store().clone();
    let storage = s3.s3_storage("neha", "test");
    let blobs = neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
    let object = format!("test/{key}");
    objects
        .objects
        .lock()
        .unwrap()
        .insert(object.clone(), b"archived-payload".to_vec());
    let now = neha::time::Timestamp::now().as_microseconds();
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Archived,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let context = space
        .context_with_worker_builder(&worker)
        .blobs(&blobs)
        .build();
    let command = Id::new();
    let error = match computer_reset(
        &context.computers_env(),
        &account,
        command,
        "reset-archived-fail".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("a failed residual cleanup must fail the reset"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert_eq!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .state,
        WorkspaceArchiveState::Archived
    );
    assert!(objects.len(&object).is_some());
    assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
    assert!(
        space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .is_none()
    );

    *status.lock().unwrap() = StatusCode::NO_CONTENT;
    let outcome = computer_reset(
        &context.computers_env(),
        &account,
        command,
        "reset-archived-fail".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["computer"], json!(computer));
    assert!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        objects.len(&object).is_some(),
        "the object waits for the background delete after the retry succeeds"
    );
    assert!(
        worker
            .archive_memory()
            .orphan_objects
            .iter()
            .any(|entry| entry.key == key),
        "the successful reset queues the object without waiting on S3"
    );
    task.abort();
}

#[tokio::test]
async fn an_archived_reset_removes_the_ledger_before_s3_and_succeeds_when_s3_delete_fails() {
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use axum::http::StatusCode;
    use neha_record_sql::store::archive::WorkspaceArchiveState;

    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .insert(computer, archived_computer_view(computer, account.id));
    let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
    let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        supervisor,
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let s3 = neha_blob::test_fake_s3::FakeS3::start().await;
    let objects = s3.store().clone();
    objects.set_delete_failure(true);
    let storage = s3.s3_storage("neha", "test");
    let blobs = neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
    let object = format!("test/{key}");
    objects
        .objects
        .lock()
        .unwrap()
        .insert(object.clone(), b"archived-payload".to_vec());
    let now = neha::time::Timestamp::now().as_microseconds();
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Archived,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let context = space
        .context_with_worker_builder(&worker)
        .blobs(&blobs)
        .build();
    let outcome = computer_reset(
        &context.computers_env(),
        &account,
        Id::new(),
        "reset-archived-s3-fail".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["computer"], json!(computer));
    assert!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .is_none()
    );
    assert!(objects.len(&object).is_some(), "the object is an orphan");
    assert!(
        worker
            .archive_memory()
            .orphan_objects
            .iter()
            .any(|entry| entry.key == key)
    );
    assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
    task.abort();
}

#[tokio::test]
async fn an_archived_reset_settles_the_ledger_and_command_atomically_and_retries() {
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use axum::http::StatusCode;
    use neha_record_sql::store::archive::WorkspaceArchiveState;

    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .insert(computer, archived_computer_view(computer, account.id));
    let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
    let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        supervisor,
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let s3 = neha_blob::test_fake_s3::FakeS3::start().await;
    let objects = s3.store().clone();
    let storage = s3.s3_storage("neha", "test");
    let blobs = neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
    let object = format!("test/{key}");
    objects
        .objects
        .lock()
        .unwrap()
        .insert(object.clone(), b"archived-payload".to_vec());
    let now = neha::time::Timestamp::now().as_microseconds();
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(archived_row(
            computer,
            WorkspaceArchiveState::Archived,
            Some(key.clone()),
            now,
        ))
        .await
        .unwrap();
    let context = space
        .context_with_worker_builder(&worker)
        .blobs(&blobs)
        .build();
    let command = Id::new();
    fail_archived_reset_settle_for_test(computer);
    let error = match computer_reset(
        &context.computers_env(),
        &account,
        command,
        "reset-archived-atomic".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("an injected settle failure must fail the reset"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .state,
        WorkspaceArchiveState::Archived,
        "a failed atomic settle leaves the ledger row intact"
    );
    assert!(
        space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .is_none(),
        "a failed atomic settle leaves the command pending"
    );
    assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
    assert!(objects.len(&object).is_some());

    let outcome = computer_reset(
        &context.computers_env(),
        &account,
        command,
        "reset-archived-atomic".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["computer"], json!(computer));
    assert!(
        space
            .plane
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .is_some()
    );
    assert!(
        worker
            .archive_memory()
            .orphan_objects
            .iter()
            .any(|entry| entry.key == key)
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec![format!("delete {computer}"), format!("delete {computer}")],
        "the retry repeats only the idempotent Supervisor DELETE and succeeds"
    );
    assert!(objects.len(&object).is_some());
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| call.starts_with("delete ")),
        "no create, start, or restore call runs"
    );
    task.abort();
}

#[tokio::test]
async fn a_restoring_computer_view_reports_the_optional_restoring_flag() {
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    let computer = Id::new();
    let owner = Id::new();
    let view = archived_computer_view(computer, owner);
    let runtime: crate::state::SharedRuntime = Default::default();
    let links = ComputerLinks::with_hosted_workers();
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        std::time::Duration::from_secs(3600),
    ))
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
    let ssh = neha_ssh::SshPool::new(
        secrets,
        neha_ssh::SshEgress::of(&crate::config::SecurityPolicy::default()),
    );
    let now = neha::time::Timestamp::now().as_microseconds();
    let active = viewed_computer(&view, &runtime, &links, &ssh, Some(&worker), None);
    assert_eq!(active.restoring, None, "an active Computer omits restoring");

    worker.set_workspace_archive_row(WorkspaceArchiveRow {
        computer_id: computer,
        state: WorkspaceArchiveState::Restoring,
        last_awake_at: now,
        unassigned_since: None,
        archive_generation: 1,
        multipart_upload_id: None,
        object_key: Some(neha_blob::blobs::workspace_archive_key(
            Id::new(),
            1,
            "000000000001",
        )),
        sha256: Some("digest".to_owned()),
        bytes: Some(1),
        updated_at: now,
    });
    let restoring = viewed_computer(&view, &runtime, &links, &ssh, Some(&worker), None);
    assert_eq!(restoring.restoring, Some(true));
    assert!(
        restoring.starting,
        "an older client that only knows starting still shows it as starting"
    );
    let serialized = serde_json::to_value(&restoring).unwrap();
    assert_eq!(serialized["restoring"], json!(true));
    let active_serialized = serde_json::to_value(&active).unwrap();
    assert!(
        active_serialized.get("restoring").is_none(),
        "an older client never sees the optional field when absent"
    );
}

#[tokio::test]
async fn invalid_or_unauthorized_updates_do_not_create_or_contend_a_geometry_gate() {
    let space = TestSpace::open().await;
    let links = crate::computer_link::ComputerLinks::with_hosted_workers();
    let (context, owner) = hosted_update_context(&space, &links);
    let other = Account {
        id: Id::new(),
        display_name: "Eve".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let foreign = Id::new();
    let local = Id::new();
    let hosted_no_screen = Id::new();
    let real = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup-precheck",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(other.id),
                    json!({
                        "computer": foreign,
                        "owner": other.id,
                        "kind": "hosted",
                        "workspace": "/tmp/foreign",
                        "name": "Victim",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": local,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/tmp/local",
                        "name": "Local",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": hosted_no_screen,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/no-screen",
                        "name": "No Screen",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": real,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/real",
                        "name": "Real",
                        "sharing": "shared",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let (frames, _outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    links.connect_with_version(
        hosted_no_screen,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration {
            available: Some(false),
            ..Default::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    // Hold the real Computer's gate: invalid updates must neither add an
    // entry nor wait on it.
    let held = space.plane.locks.screen_geometry(real).await;
    assert_eq!(space.plane.locks.screen_geometry_tracked_for_test(), 1);
    let update = |computer| neha::surface::ComputerUpdate {
        computer,
        sharing: Some(ComputerSharing::Shared),
        working_dir: None,
        screen_geometry: Some(ScreenGeometry::Hd),
        max_background_processes: None,
    };
    for (computer, expected, message) in [
        (Id::new(), ErrorCode::NotFound, "no such Computer"),
        (foreign, ErrorCode::NotFound, "no such Computer"),
        (
            local,
            ErrorCode::InvalidArgument,
            "only a Hosted Computer has a screen resolution",
        ),
        (
            hosted_no_screen,
            ErrorCode::InvalidArgument,
            "this Computer has no screen to resize",
        ),
    ] {
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            computer_update(
                &context.computers_env(),
                &owner,
                Id::new(),
                format!("precheck:{}", Id::new()),
                update(computer),
            ),
        )
        .await
        .expect("an invalid update is refused without taking or waiting on a gate");
        let Err(error) = refused else {
            panic!("an invalid update must be refused: ok={}", refused.is_ok());
        };
        assert_eq!(error.code(), expected, "{error}");
        assert_eq!(error.message(), message);
    }
    assert_eq!(
        space.plane.locks.screen_geometry_tracked_for_test(),
        1,
        "invalid, foreign, non-Hosted, and screenless updates create no gate entry"
    );
    drop(held);
}

#[tokio::test]
async fn an_equal_tier_or_sharing_only_update_does_not_take_the_geometry_gate() {
    let space = TestSpace::open().await;
    let links = crate::computer_link::ComputerLinks::with_hosted_workers();
    let (context, owner) = hosted_update_context(&space, &links);
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup-equal",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/equal",
                        "name": "Equal",
                        "sharing": "shared",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let equal = |sharing| neha::surface::ComputerUpdate {
        computer,
        sharing: Some(sharing),
        working_dir: None,
        screen_geometry: Some(ScreenGeometry::Standard),
        max_background_processes: None,
    };
    let refused = match computer_update(
        &context.computers_env(),
        &owner,
        Id::new(),
        "equal-tier".to_owned(),
        equal(ComputerSharing::Shared),
    )
    .await
    {
        Err(error) => error,
        Ok(_) => panic!("the requested Standard tier equals the unset Standard tier"),
    };
    assert_eq!(refused.code(), ErrorCode::InvalidArgument, "{refused}");
    assert_eq!(
        refused.message(),
        "the Computer already has that screen resolution"
    );
    assert_eq!(
        space.plane.locks.screen_geometry_tracked_for_test(),
        0,
        "an equal-tier request creates no gate entry"
    );

    // Hold the gate: an equal-tier refusal and a sharing-only update both
    // proceed without waiting for it.
    let held = space.plane.locks.screen_geometry(computer).await;
    assert_eq!(space.plane.locks.screen_geometry_tracked_for_test(), 1);
    let refused = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        computer_update(
            &context.computers_env(),
            &owner,
            Id::new(),
            "equal-tier-held".to_owned(),
            equal(ComputerSharing::Shared),
        ),
    )
    .await
    .expect("the equal-tier refusal does not wait on the geometry gate");
    assert!(
        matches!(refused, Err(error) if error.code() == ErrorCode::InvalidArgument),
        "the equal-tier refusal is reported"
    );
    let shared = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        computer_update(
            &context.computers_env(),
            &owner,
            Id::new(),
            "sharing-only".to_owned(),
            neha::surface::ComputerUpdate {
                computer,
                sharing: Some(ComputerSharing::Exclusive),
                working_dir: None,
                screen_geometry: None,
                max_background_processes: None,
            },
        ),
    )
    .await
    .expect("a sharing-only update does not wait on the geometry gate")
    .expect("the sharing-only update commits");
    assert_eq!(shared.result["sharing"], "exclusive");
    assert_eq!(
        space.plane.locks.screen_geometry_tracked_for_test(),
        1,
        "only the test's held gate entry exists"
    );
    drop(held);
}

#[tokio::test]
async fn a_concurrent_change_cannot_turn_an_ungated_equal_tier_into_a_resize() {
    let space = TestSpace::open().await;
    let links = crate::computer_link::ComputerLinks::with_hosted_workers();
    let (context, owner) = hosted_update_context(&space, &links);
    let computers_env = context.computers_env();
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup-race",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/race",
                        "name": "Race",
                        "sharing": "shared",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let command = Id::new();
    let pause = pause_geometry_precheck_for_test(command);
    let update = computer_update(
        &computers_env,
        &owner,
        command,
        "race-update".to_owned(),
        neha::surface::ComputerUpdate {
            computer,
            sharing: Some(ComputerSharing::Exclusive),
            working_dir: None,
            screen_geometry: Some(ScreenGeometry::Standard),
            max_background_processes: None,
        },
    );
    let driver = async {
        pause.reached().await;
        // The tier changes while the update is paused after its precheck,
        // when it skipped the gate because Standard matched the unset tier.
        space
            .record(
                Id::new(),
                "concurrent-hd",
                vec![
                    EventDraft::new(
                        EventKind::ComputerUpdated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "sharing": "shared",
                            "screen_geometry": "hd",
                        }),
                    )
                    .at_version(2),
                ],
                json!({}),
            )
            .await;
        pause.release();
    };
    let (result, ()) = tokio::join!(update, driver);
    let Err(error) = result else {
        panic!("the ungated update must not resize");
    };
    assert_eq!(error.code(), ErrorCode::Conflict, "{error}");
    assert_eq!(
        error.message(),
        "the Computer's screen size changed while this update was waiting; try again"
    );
    let state = space.plane.state.read().unwrap();
    assert_eq!(
        state.computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd),
        "the concurrent change stays recorded"
    );
    assert_eq!(
        state.computers[&computer].sharing,
        ComputerSharing::Shared,
        "the refused update changed nothing"
    );
}
