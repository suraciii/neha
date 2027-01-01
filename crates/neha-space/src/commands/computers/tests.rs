use std::collections::HashMap;
use std::sync::Arc;

use super::super::fixtures::{TestSpace, account};
use super::*;
use crate::commands::computer_views::viewed_computer_for;
use crate::workers::WorkerPhase;
mod lifecycle;
mod mcp;
mod workspace;
use super::reset::{ResetClaim, ResetOwner, ResetRun};
use serde_json::json;

fn reset_run(runtime: &crate::state::SharedRuntime, computer: Id) -> ResetRun {
    ResetRun {
        runtime: Arc::clone(runtime),
        computer,
        wake: None,
        claimed_command: None,
        owner: ResetOwner::Caller,
    }
}

type ResetPause = (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>);

static LOCAL_RESET_PAUSES: std::sync::LazyLock<std::sync::Mutex<HashMap<Id, ResetPause>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

pub(super) fn maybe_pause_local_reset(computer: Id) {
    let pair = LOCAL_RESET_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&computer);
    if let Some((entered, release)) = pair {
        entered.wait();
        release.wait();
    }
}

fn pause_local_reset(computer: Id) -> (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>) {
    let entered = Arc::new(std::sync::Barrier::new(2));
    let release = Arc::new(std::sync::Barrier::new(2));
    LOCAL_RESET_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(computer, (Arc::clone(&entered), Arc::clone(&release)));
    (entered, release)
}

#[test]
fn reset_ownership_releases_or_hands_off_the_mark() {
    use std::sync::atomic::AtomicBool;

    let runtime: crate::state::SharedRuntime = Default::default();
    let computer = Id::new();
    let is_marked = |runtime: &crate::state::SharedRuntime| {
        runtime.lock().expect("runtime").is_resetting(computer)
    };

    // A caller cancelled before any side effect releases the mark.
    runtime.lock().expect("runtime").begin_reset(computer);
    drop(reset_run(&runtime, computer));
    assert!(!is_marked(&runtime));

    // A registered tracker keeps the mark for recovery.
    let registered = Arc::new(AtomicBool::new(true));
    runtime.lock().expect("runtime").begin_reset(computer);
    {
        let mut run = reset_run(&runtime, computer);
        run.track(Arc::clone(&registered));
    }
    assert!(is_marked(&runtime), "a tracked operation hands off");
    runtime.lock().expect("runtime").end_reset(computer);

    // An unregistered tracker is still the caller's to release.
    runtime.lock().expect("runtime").begin_reset(computer);
    {
        let mut run = reset_run(&runtime, computer);
        run.track(Arc::new(AtomicBool::new(false)));
    }
    assert!(!is_marked(&runtime));

    // A local clear owns the mark until it completes.
    runtime.lock().expect("runtime").begin_reset(computer);
    let local = reset_run(&runtime, computer).into_local(Id::new());
    assert!(is_marked(&runtime), "the blocking task owns the mark");
    local.complete();
    assert!(!is_marked(&runtime));

    // A settled operation is already clear.
    runtime.lock().expect("runtime").begin_reset(computer);
    reset_run(&runtime, computer).settle();
    assert!(!is_marked(&runtime));
}

async fn computer_space() -> (TestSpace, Account) {
    let space = TestSpace::open().await;
    let owner = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({}),
        )
        .await;
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    (space, account)
}

fn create(name: &str) -> neha::surface::ComputerCreate {
    neha::surface::ComputerCreate {
        name: name.to_owned(),
        sharing: ComputerSharing::Exclusive,
    }
}

fn computer(kind: &str, workspace: &str) -> ComputerView {
    serde_json::from_value(json!({
        "id": Id::new(),
        "owner": Id::new(),
        "kind": kind,
        "online": false,
        "workspace": workspace,
        "name": "Test",
        "sharing": "shared",
        "space": false,
    }))
    .unwrap()
}

#[test]
fn pairing_workspace_rules_refuse_roots_unc_relative_and_control_paths() {
    for refused in [
        r"\\server\share",
        "/",
        r"C:\",
        "project",
        "a/../b",
        "/Users/ada/\u{7}Neha",
        "",
    ] {
        assert!(
            normalize_pairing_workspace(refused).is_err(),
            "{refused:?} must be refused"
        );
    }
    for (raw, expected) in [
        ("/Users/ada/Neha", "/Users/ada/Neha"),
        ("/var/tmp/Neha ", "/var/tmp/Neha "),
        (r"C:\Users\Ada\Neha", r"C:\Users\Ada\Neha"),
        (r"\\?\C:\Users\Ada\Neha", r"C:\Users\Ada\Neha"),
    ] {
        assert_eq!(
            normalize_pairing_workspace(raw).unwrap(),
            expected,
            "{raw:?}"
        );
    }
}

#[tokio::test]
async fn a_local_view_folds_the_retired_paused_policy() {
    let (space, _account) = computer_space().await;
    let context = space.context();
    let mut local = computer("local", "/home/ada/Neha");
    local.execution_policy = Some(neha::record::LocalExecutionPolicy::Disabled);
    let links = ComputerLinks::new();
    let view = viewed_computer(
        &local,
        context.runtime(),
        &links,
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    );
    let serialized = serde_json::to_value(&view).unwrap();
    assert_eq!(
        serialized["execution_policy"],
        json!("ask_every"),
        "a view never names the retired paused policy"
    );
}

#[tokio::test]
async fn hosted_views_use_the_runtime_root_while_local_views_keep_the_recorded_path() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
    let ssh = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
    let hosted = computer("hosted", "/old/snapshot/workspace");
    let local = computer("local", "/machine/workspace");
    let runtime = crate::state::SharedRuntime::default();
    runtime
        .lock()
        .unwrap()
        .insert_hosted_workspace(hosted.id, PathBuf::from("/current/workspace"));
    let links = ComputerLinks::default();

    assert_eq!(
        viewed_computer(&hosted, &runtime, &links, &ssh, None, None).working_dir,
        "/current/workspace"
    );
    assert_eq!(
        viewed_computer(&local, &runtime, &links, &ssh, None, None).working_dir,
        "/machine/workspace"
    );
    runtime.lock().unwrap().remove_hosted_workspace(hosted.id);
    assert_eq!(
        viewed_computer(&hosted, &runtime, &links, &ssh, None, None).working_dir,
        "",
        "a missing hosted root fails closed instead of trusting Hot"
    );
}

#[tokio::test]
async fn viewed_computer_exposes_start_failed_only_when_asleep_after_failure() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
    let ssh = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
    let hosted = computer("hosted", "/workspace");
    let runtime = crate::state::SharedRuntime::default();
    let links = ComputerLinks::with_hosted_workers();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        std::time::Duration::from_secs(1),
    ))
    .unwrap();

    let asleep = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert!(asleep.asleep);
    assert_eq!(asleep.start_failed, None);

    worker.set_start_failure_for_test(hosted.id, "container create failed");
    let failed = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert!(failed.asleep);
    assert!(!failed.starting);
    assert_eq!(failed.start_failed, Some(true));

    worker.set_phase(hosted.id, WorkerPhase::Starting);
    let starting = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert!(starting.starting);
    assert_eq!(
        starting.start_failed, None,
        "an active retry hides the stale failure while starting"
    );
}

/// A queued Worker keeps the legacy starting state an older client knows and
/// adds the optional queued flag for newer clients.
#[tokio::test]
async fn viewed_computer_projects_the_queued_phase_for_older_clients() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
    let ssh = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
    let hosted = computer("hosted", "/workspace");
    let runtime = crate::state::SharedRuntime::default();
    let links = ComputerLinks::with_hosted_workers();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        std::time::Duration::from_secs(1),
    ))
    .unwrap();

    let asleep = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert_eq!(asleep.queued, None);
    assert!(!asleep.starting && asleep.asleep);

    worker.set_phase(hosted.id, WorkerPhase::Queued);
    let queued = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert_eq!(queued.queued, Some(true));
    assert!(queued.starting, "older clients only know the starting flag");
    assert!(!queued.asleep);
    assert_eq!(queued.start_failed, None);

    // The channel coming up before the manager's next phase write must not
    // project a connected Computer as still queued.
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let _link = links.connect(
        hosted.id,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let connected = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
    assert!(connected.online);
    assert_eq!(
        connected.queued, None,
        "an online Computer must not also read as queued"
    );
    assert!(!connected.starting && !connected.asleep);
}

#[tokio::test]
async fn a_failed_computer_create_rolls_back_its_runtime_workspace() {
    let (space, account) = computer_space().await;
    space.record.refuse_next_append_matching_for_test("");

    let result = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create".to_owned(),
        create("Failed"),
    )
    .await;

    assert!(result.is_err());
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .is_empty()
    );
    assert!(space.plane.state.read().unwrap().computers.is_empty());
}

#[tokio::test]
async fn an_existing_command_rolls_back_the_uncommitted_runtime_workspace() {
    let (space, account) = computer_space().await;
    let space = Arc::new(space);
    let command = Id::new();
    let pause = crate::commands::pause_hosted_create_for_test(command);
    let first_space = Arc::clone(&space);
    let first_account = account.clone();
    let first = tokio::spawn(async move {
        computer_create(
            &first_space.context().computers_env(),
            &first_account,
            command,
            "create".to_owned(),
            create("First"),
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the first create installed its runtime root");
    let first_computer = space
        .plane
        .runtime
        .lock()
        .unwrap()
        .hosted_workspaces
        .keys()
        .next()
        .copied()
        .expect("the first runtime root");
    assert!(
        space
            .plane
            .store
            .claim_command(command, "create", account.id)
            .await
            .unwrap()
            .is_none()
    );
    space
        .plane
        .store
        .settle_command(command, json!({"owner": account.id}))
        .await
        .unwrap();

    pause.release();
    first.await.unwrap().unwrap();

    let runtime = space.plane.runtime.lock().unwrap();
    assert!(runtime.hosted_workspaces.is_empty());
    assert!(!runtime.hosted_workspaces.contains_key(&first_computer));
}

#[tokio::test]
async fn deleting_a_hosted_computer_is_refused_while_its_container_backend_is_offline() {
    use std::time::Duration;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::IntoResponse as _;
    use axum::routing::delete;

    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-offline".to_owned(),
        create("Offline"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let host_workspace = space.home.workspace_dir(computer);
    assert!(host_workspace.is_dir());
    let record_before = space.plane.store.last_seq().await.unwrap();

    // A workers-disabled start installs no Hosted Workspace path.
    space
        .plane
        .runtime
        .lock()
        .unwrap()
        .hosted_workspaces
        .clear();
    let error = match computer_delete(
        &space.context_without_hosted_backend().computers_env(),
        &account,
        Id::new(),
        "delete-offline".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("a deletion without a backend is refused"),
        Err(error) => error,
    };
    assert!(
        error.message().contains("container backend is offline"),
        "{}",
        error.message()
    );
    assert_eq!(
        error.into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "the refusal is retryable"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        record_before,
        "the refused deletion commits nothing"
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
    assert!(
        host_workspace.is_dir(),
        "the refused deletion leaves the directory with the same identifier alone"
    );
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .is_empty(),
        "the refusal does not heal a host path for an offline backend"
    );

    // The container backend returns: the Supervisor deletes the Worker's
    // volume and the record commit proceeds.
    let deleted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorder = Arc::clone(&deleted);
    let supervisor = Router::new().route(
        "/v1/workers/{computer}",
        delete(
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
            Duration::from_secs(1),
        ),
        Arc::new(reqwest::Client::new()),
    )
    .unwrap();
    let outcome = computer_delete(
        &space.context_with_worker(&worker).computers_env(),
        &account,
        Id::new(),
        "delete-online".to_owned(),
        computer,
    )
    .await
    .unwrap();
    supervisor_task.abort();

    assert_eq!(outcome.result["computer"], json!(computer));
    assert_eq!(
        deleted.lock().unwrap().as_slice(),
        [computer.to_string()],
        "the Worker volume is deleted through the Supervisor"
    );
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&computer)
    );
}

#[tokio::test]
async fn deleting_a_computer_removes_its_rules_before_the_deletion() {
    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-delete-rules".to_owned(),
        create("Ruled"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let (bot_computer, bot) = (Id::new(), Id::new());
    let (rule_computer, rule_app, other_rule) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "rule-bot",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": bot_computer,
                        "owner": account.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(account.id),
                    json!({
                        "bot": bot,
                        "owner": account.id,
                        "name": "Scout",
                        "computer": bot_computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(account.id),
                    json!({
                        "rule": rule_computer,
                        "bot": bot,
                        "user": account.id,
                        "effect": "allow",
                        "tool": "shell",
                        "computer": computer,
                    }),
                )
                .acting(account.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(account.id),
                    json!({
                        "rule": rule_app,
                        "bot": bot,
                        "user": account.id,
                        "effect": "allow",
                        "tool": "computer_click",
                        "app_computer": computer,
                    }),
                )
                .acting(account.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(account.id),
                    json!({
                        "rule": other_rule,
                        "bot": bot,
                        "user": account.id,
                        "effect": "allow",
                        "tool": "shell",
                    }),
                )
                .acting(account.id),
            ],
            json!({}),
        )
        .await;

    let outcome = computer_delete(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "delete-rules".to_owned(),
        computer,
    )
    .await
    .unwrap();
    let kinds: Vec<EventKind> = outcome.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::RuleRemoved,
            EventKind::RuleRemoved,
            EventKind::ComputerDeleted,
        ],
        "both rules leave ahead of the Computer they name"
    );
    let removed: Vec<Id> = outcome
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RuleRemoved)
        .map(|event| serde_json::from_value(event.data["rule"].clone()).unwrap())
        .collect();
    assert_eq!(removed, [rule_computer, rule_app]);
    for event in outcome
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RuleRemoved)
    {
        assert_eq!(event.data["user"], json!(account.id));
        assert_eq!(event.acting, Some(account.id));
        assert!(matches!(event.author, Author::User(user) if user == account.id));
        assert_eq!(event.data["bot"], json!(bot));
    }
    let state = space.plane.state.read().unwrap();
    assert_eq!(
        state.rules.iter().map(|rule| rule.rule).collect::<Vec<_>>(),
        [other_rule],
        "a rule that does not name the Computer stays"
    );
}

#[tokio::test]
async fn a_cancelled_size_change_closes_its_link_without_recording() {
    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup-hosted",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                json!({
                    "computer": computer,
                    "owner": account.id,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "name": "Resizable",
                    "sharing": "exclusive",
                }),
            )],
            json!({}),
        )
        .await;
    let links = crate::computer_link::ComputerLinks::with_hosted_workers();
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let context = space
        .context_builder()
        .links(&links)
        .hosted(crate::computer::HostedBackend::Worker)
        .build();
    let computers_env = context.computers_env();
    let arguments = neha::surface::ComputerUpdate {
        computer,
        sharing: Some(ComputerSharing::Exclusive),
        working_dir: None,
        screen_geometry: Some(neha::record::ScreenGeometry::Hd),
        max_background_processes: None,
    };
    let mut update = Box::pin(computer_update(
        &computers_env,
        &account,
        Id::new(),
        "computer-update:cancelled".to_owned(),
        arguments,
    ));
    let frame = tokio::select! {
        frame = outgoing.recv() => frame,
        result = &mut update => {
            panic!("the command completed before its ack: ok={}", result.is_ok())
        }
    };
    assert!(
        matches!(
            frame,
            Some(neha_computer::channel::HostFrame::SetScreenGeometry { .. })
        ),
        "the command sent its size request: {frame:?}"
    );
    // A client that goes away cancels the command while it waits for the
    // ack. The drop guard closes the link and nothing is recorded.
    drop(update);
    assert!(
        !links.online(computer),
        "the cancelled command closes the link"
    );
    assert!(link.is_closed());
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].screen_geometry,
        None
    );
}

#[tokio::test]
async fn deleting_a_hosted_computer_removes_its_worker_token_atomically() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "seed-computer",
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
                        "workspace": space.home.root().join("workspaces").join(computer.to_string()).display().to_string(),
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let _token = space.plane.secrets.worker_token(computer).await.unwrap();
    let secret_name = format!("worker:{computer}");
    assert!(
        space
            .plane
            .store
            .backend()
            .secret(&secret_name)
            .await
            .unwrap()
            .is_some()
    );

    let context = space.context();
    let before = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("computer-delete:rollback");
    assert!(
        computer_delete(
            &context.computers_env(),
            &owner,
            Id::new(),
            "computer-delete:rollback".to_owned(),
            computer,
        )
        .await
        .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert!(
        space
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
            .backend()
            .secret(&secret_name)
            .await
            .unwrap()
            .is_some(),
        "a rolled-back Computer deletion keeps its Worker token"
    );

    computer_delete(
        &context.computers_env(),
        &owner,
        Id::new(),
        "computer-delete:ok".to_owned(),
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
    assert_eq!(
        space
            .plane
            .store
            .backend()
            .secret(&secret_name)
            .await
            .unwrap(),
        None,
        "deleting a Hosted Computer deletes its Worker token in the same transaction"
    );
}

#[tokio::test]
async fn local_reset_settle_failure_keeps_the_mark_and_prevents_duplicate_clear() {
    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-local-settle".to_owned(),
        create("LocalSettle"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let workspace = space.home.workspace_dir(computer);
    std::fs::write(workspace.join("old.txt"), "before").unwrap();

    let command_id = Id::new();
    crate::workers::fail_next_reset_settle_for_test(command_id);
    let error = match computer_reset(
        &space.context().computers_env(),
        &account,
        command_id,
        "reset-local-settle".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("a failed settle_command returns an error"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Internal);

    // The clear already ran, so the Computer must stay reserved with doubt
    // recorded rather than waking Runs while `commands.result` is still NULL.
    assert!(!workspace.join("old.txt").exists());
    {
        let runtime = space.plane.runtime.lock().unwrap();
        assert!(runtime.is_resetting(computer));
        assert!(runtime.is_unknown_reset(computer));
    }
    assert!(
        space
            .plane
            .store
            .command(command_id)
            .await
            .unwrap()
            .expect("command row claimed")
            .result
            .is_none()
    );

    // A same-id retry must answer Conflict instead of wiping the Workspace
    // a second time.
    std::fs::write(workspace.join("marker.txt"), "must-survive").unwrap();
    let retry = match computer_reset(
        &space.context().computers_env(),
        &account,
        command_id,
        "reset-local-settle".to_owned(),
        computer,
    )
    .await
    {
        Ok(_) => panic!("same-id retry must not wipe an unsettled cleared Workspace"),
        Err(error) => error,
    };
    assert_eq!(retry.code(), ErrorCode::Conflict);
    assert!(workspace.join("marker.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_local_reset_still_settles_before_releasing_the_computer() {
    let (space, account) = computer_space().await;
    let space = Arc::new(space);
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-local-cancel".to_owned(),
        create("LocalCancel"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let workspace = space.home.workspace_dir(computer);
    std::fs::write(workspace.join("old.txt"), "before").unwrap();

    let (entered, release) = pause_local_reset(computer);
    let command_id = Id::new();
    let runner_space = Arc::clone(&space);
    let runner_account = account.clone();
    let task = tokio::spawn(async move {
        computer_reset(
            &runner_space.context().computers_env(),
            &runner_account,
            command_id,
            "reset-local-cancel".to_owned(),
            computer,
        )
        .await
    });

    // Wait until the blocking clear has started, then cancel the caller.
    tokio::task::spawn_blocking(move || entered.wait())
        .await
        .unwrap();
    task.abort();
    let _ = task.await;
    assert!(
        space.plane.runtime.lock().unwrap().is_resetting(computer),
        "cancelling the awaiter must not release the Computer mid-clear"
    );

    // Let the owned task finish clearing and settling.
    tokio::task::spawn_blocking(move || release.wait())
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while space.plane.runtime.lock().unwrap().is_resetting(computer) {
        assert!(
            std::time::Instant::now() < deadline,
            "the owned local clear task did not finish and release the mark"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        !space
            .plane
            .runtime
            .lock()
            .unwrap()
            .is_unknown_reset(computer)
    );
    let recorded = space
        .plane
        .store
        .command(command_id)
        .await
        .unwrap()
        .expect("the command row exists")
        .result
        .expect("the owned task settled the command row before releasing the mark");
    assert_eq!(recorded["computer"], json!(computer));

    // A same-id retry replays that settled answer without clearing new files.
    std::fs::write(workspace.join("new.txt"), "keep").unwrap();
    let replayed = computer_reset(
        &space.context().computers_env(),
        &account,
        command_id,
        "reset-local-cancel".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, recorded);
    assert!(workspace.join("new.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_worker_reset_marks_unknown_under_lifecycle_without_poisoning() {
    use axum::routing::get;
    use axum::{Json, Router};

    let (space, account) = computer_space().await;
    let space = Arc::new(space);
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-worker-cancel".to_owned(),
        create("WorkerCancel"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let hold = Arc::new(tokio::sync::Notify::new());
    let entered_route = Arc::clone(&entered);
    let hold_route = Arc::clone(&hold);
    let supervisor = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(|| async { Json(json!({"state": "none", "generation": 1})) }).post(move || {
            let entered_route = Arc::clone(&entered_route);
            let hold_route = Arc::clone(&hold_route);
            async move {
                entered_route.notify_one();
                hold_route.notified().await;
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 2})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        std::time::Duration::from_secs(1),
    ))
    .unwrap();

    let reset_space = Arc::clone(&space);
    let reset_worker = Arc::clone(&worker);
    let reset_account = account.clone();
    let reset_task = tokio::spawn(async move {
        computer_reset(
            &reset_space
                .context_with_worker(&reset_worker)
                .computers_env(),
            &reset_account,
            Id::new(),
            "reset-worker-cancel".to_owned(),
            computer,
        )
        .await
    });

    // Wait until `_lifecycle` is held and the Supervisor tracker is registered.
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("the reset POST reached the Supervisor");

    // Queue a recovery-like task on the Computer's lifecycle lock so it runs
    // the instant `computer_reset` releases `_lifecycle` on cancellation.
    let recovery_space = Arc::clone(&space);
    let recovery_worker = Arc::clone(&worker);
    let recovery = tokio::spawn(async move {
        let _lifecycle = recovery_worker.lock_lifecycle(computer).await;
        let mut runtime = recovery_space.plane.runtime.lock().unwrap();
        let was_unknown = runtime.is_unknown_reset(computer);
        runtime.end_reset(computer);
        was_unknown
    });
    tokio::task::yield_now().await;

    // Abort `computer_reset`: `ResetRun::drop` must mark `unknown_resets`
    // BEFORE `_lifecycle` drops so `recovery`'s `end_reset` clears it cleanly.
    reset_task.abort();
    let _ = reset_task.await;
    let saw_unknown = tokio::time::timeout(std::time::Duration::from_secs(5), recovery)
        .await
        .expect("recovery acquired lifecycle")
        .unwrap();
    assert!(
        saw_unknown,
        "ResetRun::drop must mark unknown_resets while _lifecycle is still held"
    );
    {
        let runtime = space.plane.runtime.lock().unwrap();
        assert!(!runtime.is_resetting(computer));
        assert!(
            !runtime.is_unknown_reset(computer),
            "cancellation drop order must never poison unknown_resets after end_reset"
        );
    }

    hold.notify_one();
    supervisor_task.abort();
}

#[tokio::test]
async fn reset_claims_are_isolated_per_space() {
    let (space_a, _account_a) = computer_space().await;
    let (space_b, account_b) = computer_space().await;
    let created_b = computer_create(
        &space_b.context().computers_env(),
        &account_b,
        Id::new(),
        "create-space-b".to_owned(),
        create("SpaceB"),
    )
    .await
    .unwrap();
    let computer_b: Id = serde_json::from_value(created_b.result["id"].clone()).unwrap();

    let shared_command_id = Id::new();
    let _claim_a = match ResetClaim::acquire(&space_a.plane.runtime, shared_command_id) {
        ResetClaim::Owned(guard) => guard,
        ResetClaim::Busy(_) => panic!("fresh Space claim must succeed"),
    };
    assert!(
        matches!(
            ResetClaim::acquire(&space_a.plane.runtime, shared_command_id),
            ResetClaim::Busy(_)
        ),
        "same Space still serializes duplicate deliveries of one command id"
    );

    // Space B using the exact same command id must not block on Space A.
    let outcome_b = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        computer_reset(
            &space_b.context().computers_env(),
            &account_b,
            shared_command_id,
            "reset-space-b".to_owned(),
            computer_b,
        ),
    )
    .await
    .expect("Space B must not wait on Space A's reset claim")
    .unwrap();
    assert_eq!(outcome_b.result["computer"], json!(computer_b));
}

/// Builds a hosted-Computer test context over a links table that offers
/// Hosted screens, plus a helper for one geometry update.
fn hosted_update_context<'a>(
    space: &'a TestSpace,
    links: &'a crate::computer_link::ComputerLinks,
) -> (CommandContext<'a>, Account) {
    let account = Account {
        id: Id::new(),
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space
        .context_builder()
        .links(links)
        .hosted(crate::computer::HostedBackend::Worker)
        .build();
    (context, account)
}

/// A Supervisor that answers the lifecycle routes: stop and delete succeed,
/// and a reset of a Computer it never provisioned is already clear.
async fn lifecycle_supervisor() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::{delete, get, post};

    let app = Router::new()
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/v1/workers/{computer}",
            delete(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"error": "the Worker does not exist"})),
                )
            })
            .post(|| async {
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"error": "the Worker does not exist"})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), task)
}

/// A Worker runtime over the test Supervisor.
fn lifecycle_worker(supervisor: String) -> Arc<crate::workers::WorkerRuntime> {
    crate::workers::WorkerRuntime::with_http(
        crate::workers::WorkerConfig::for_test(
            supervisor,
            "supervisor-token",
            false,
            std::time::Duration::from_secs(1),
        ),
        Arc::new(reqwest::Client::new()),
    )
    .unwrap()
}

/// Seeds one background queue seat and the Wake that keeps it.
fn seed_background_seat(worker: &crate::workers::WorkerRuntime, computer: Id) {
    worker.set_background_wake_for_test(
        computer,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    worker.set_deferred_wake_for_test(crate::workers::DeferredComputerWake {
        computer,
        chat_id: Id::new(),
        bot_id: Id::new(),
        acting_user_id: Id::new(),
        origin_message_id: Id::new(),
        thread_id: None,
        locale: None,
        session_time_zone: None,
        yielded_run_id: Id::new(),
        created_at: std::time::Instant::now(),
    });
}

fn assert_background_seat_cleared(worker: &crate::workers::WorkerRuntime, computer: Id) {
    assert!(
        !worker.has_deferred_wakes(computer),
        "a life cycle command that ends a Computer drops its Wakes"
    );
    assert!(
        !worker.has_background_wake(computer),
        "and the queue seat goes with the last Wake"
    );
}

#[tokio::test]
async fn stopping_a_computer_clears_its_background_queue_seat() {
    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-stop-seat".to_owned(),
        create("StopSeat"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let (supervisor, task) = lifecycle_supervisor().await;
    let worker = lifecycle_worker(supervisor);
    seed_background_seat(&worker, computer);

    computer_stop(
        &space.context_with_worker(&worker).computers_env(),
        &account,
        computer,
    )
    .await
    .expect("the idle Desktop stops");
    task.abort();

    assert_background_seat_cleared(&worker, computer);
}

#[tokio::test]
async fn resetting_a_computer_clears_its_background_queue_seat() {
    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-reset-seat".to_owned(),
        create("ResetSeat"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let (supervisor, task) = lifecycle_supervisor().await;
    let worker = lifecycle_worker(supervisor);
    seed_background_seat(&worker, computer);

    let outcome = computer_reset(
        &space.context_with_worker(&worker).computers_env(),
        &account,
        Id::new(),
        "reset-seat".to_owned(),
        computer,
    )
    .await
    .expect("the reset is accepted");
    task.abort();

    assert_eq!(outcome.result["computer"], json!(computer));
    assert_background_seat_cleared(&worker, computer);
}

#[tokio::test]
async fn deleting_a_computer_clears_its_background_queue_seat() {
    let (space, account) = computer_space().await;
    let created = computer_create(
        &space.context().computers_env(),
        &account,
        Id::new(),
        "create-delete-seat".to_owned(),
        create("DeleteSeat"),
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
    let (supervisor, task) = lifecycle_supervisor().await;
    let worker = lifecycle_worker(supervisor);
    seed_background_seat(&worker, computer);

    computer_delete(
        &space.context_with_worker(&worker).computers_env(),
        &account,
        Id::new(),
        "delete-seat".to_owned(),
        computer,
    )
    .await
    .expect("the empty Desktop is deleted");
    task.abort();

    assert_background_seat_cleared(&worker, computer);
}
