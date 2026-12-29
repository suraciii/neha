//! Unit tests for DeploymentRuntime drain, fencing, and startup gates.

use super::*;
use neha::id::Id;
use neha::seq::Seq;
use neha_host::store::{HostSpace, HostStore};
#[cfg(any(test, feature = "test-support"))]
use neha_record_sql::store::{AppendRequest, StoreError};
use neha_space::config::Storage;
#[cfg(feature = "postgres")]
use neha_space::home::Home;
use std::time::Duration;

#[test]
fn production_runtime_timers_match_the_documented_budgets() {
    assert_eq!(
        RuntimeTimers::PRODUCTION.unfreeze_timeout,
        Duration::from_secs(10)
    );
    assert_eq!(
        RuntimeTimers::PRODUCTION.password_hash_params,
        neha_host::password::PasswordHashParams::PRODUCTION
    );
    #[cfg(feature = "postgres")]
    {
        assert_eq!(
            RuntimeTimers::PRODUCTION.member_provision_wait,
            Duration::from_secs(10)
        );
        assert_eq!(
            RuntimeTimers::PRODUCTION.member_provision_retry,
            Duration::from_millis(200)
        );
        assert_eq!(
            RuntimeTimers::PRODUCTION.member_provision_rewake,
            Duration::from_secs(1)
        );
        assert_eq!(
            RuntimeTimers::PRODUCTION.cluster_round_interval,
            Duration::from_secs(1)
        );
    }
}

#[cfg(feature = "postgres")]
#[test]
fn gateway_wake_statuses_separate_transient_failures_from_deterministic_refusals() {
    use axum::http::StatusCode;

    for status in [
        StatusCode::REQUEST_TIMEOUT,
        StatusCode::MISDIRECTED_REQUEST,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        assert!(
            super::lifecycle::wake_status_is_transient(status),
            "{status} must stay retryable while the Owner opens"
        );
    }
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::METHOD_NOT_ALLOWED,
        StatusCode::CONFLICT,
    ] {
        assert!(
            !super::lifecycle::wake_status_is_transient(status),
            "{status} must surface instead of waiting out the provision deadline"
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn cluster_worker_cleanup_requires_an_explicit_disabled_mode() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let mut hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy =
            neha_net::proxy::ProxyConfig::cluster_for_test("secret", "127.0.0.1/32").unwrap();
    });
    let space = Id::new();
    assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.workers = neha_space::config::WorkerPlan::Disabled;
    });
    assert!(hosting.stop_space_workers_at(space, true, 7).await.is_ok());
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
    });
    assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
    assert_eq!(
        hosting.open_runtime("missing").await.err(),
        Some(StatusCode::MISDIRECTED_REQUEST)
    );
    assert!(hosting.purge_expired_spaces().await.is_err());
}

#[tokio::test]
async fn the_control_plane_seam_reaches_the_running_runtime() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let control = hosting
        .cp
        .space_control()
        .expect("an installed runtime seam");
    // The Control Plane asked the live runtime, not a copy: the unknown
    // Space is the runtime's own NotFound answer.
    assert!(matches!(
        control.sync_space_id(Id::new()).await,
        Err(HostingError::NotFound(_))
    ));
}

#[test]
fn a_hosted_drain_waits_one_model_attempt_and_only_a_handoff_has_a_successor() {
    let handoff = DrainPolicy::graceful(true)
        .drain()
        .expect("a waiting drain");
    assert_eq!(handoff.budget, neha_model_client::MODEL_ATTEMPT_TIMEOUT);
    assert!(handoff.handoff);
    let restart = DrainPolicy::graceful(false)
        .drain()
        .expect("a waiting drain");
    assert_eq!(restart.budget, neha_model_client::MODEL_ATTEMPT_TIMEOUT);
    assert!(!restart.handoff);
    assert!(DrainPolicy::immediate().drain().is_none());
}

/// Builds a Local test Deployment with one active Space row.
async fn deployment_with_space(address: &str) -> (tempfile::TempDir, Arc<Hosting>, HostSpace) {
    deployment_with_space_and_multi(address, false).await
}

/// Builds a Local test Deployment with one active Space row and one UX mode.
async fn deployment_with_space_and_multi(
    address: &str,
    multi_space: bool,
) -> (tempfile::TempDir, Arc<Hosting>, HostSpace) {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let owner = hosting
        .cp
        .store()
        .create_account("owner@example.com", "Owner", "unused", true, 1)
        .await
        .unwrap();
    let space = hosting
        .cp
        .store()
        .insert_space(Id::new(), address, "Test Space", owner.id)
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space.id).await.unwrap();
    (directory, hosting, space)
}

#[tokio::test]
async fn a_refused_space_store_keeps_its_refusal_typed_instead_of_a_generic_status() {
    let (directory, hosting, space) = deployment_with_space("refused-store").await;
    let runtime = hosting
        .open_runtime(&space.address)
        .await
        .expect("the Space opens once");
    drop(runtime);
    hosting.stop_space_runtime(space.id).await;
    let database = directory
        .path()
        .join("spaces")
        .join(space.id.to_string())
        .join("db")
        .join("neha.sqlite3");
    neha_record_sql::store::sqlite::refuse_open_for_test(&database)
        .await
        .expect("the Space store refuses the next open");

    let active = hosting
        .space_row_by_address(&space.address)
        .await
        .expect("the active Space row");
    let refusal = hosting
        .open_runtime_for_result(&active)
        .await
        .err()
        .expect("the refused Space cannot open");
    match refusal {
        OpenFailure::Refused { space_id, reason } => {
            assert_eq!(space_id, space.id);
            assert!(reason.contains("projection rebuild"), "{reason}");
        }
        other => panic!("expected a typed refusal, got {other:?}"),
    }

    // Request paths do not flatten the refusal into a generic 500 either.
    let failure = hosting
        .open_runtime(&space.address)
        .await
        .err()
        .expect("the refused Space cannot open");
    assert_eq!(failure, axum::http::StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn cluster_open_copies_shared_config_for_host_and_space() {
    let (directory, mut hosting, space) =
        deployment_with_space_and_multi("shared-config", true).await;
    let root = directory.path();
    let shared = r#"[storage]
backend = "local"

[auth]
password_login = false

[[auth.providers]]
id = "corp"
kind = "oidc"
display_name = "Corp"
issuer = "https://issuer.example.com"
client_id = "client"
client_secret_env = "PATH"

[limits]
run_max_actions = 321
unattended_expiry = "45m"
"#;
    // PATH is only a nonempty test stand-in for the Host's Secret. The Space
    // must load the copied file without resolving this Host-only credential.
    std::fs::write(root.join("config.toml"), shared).unwrap();

    // Host startup reads the root through RootConfigDocument, which ignores
    // Space-level sections such as [limits] while applying storage and auth.
    let host_storage = neha_space::config::deployment_storage(root).unwrap();
    assert!(matches!(host_storage, Storage::Local));
    let host_auth = neha_space::config::deployment_auth(root).unwrap();
    assert!(!host_auth.password_login);
    assert_eq!(host_auth.providers.len(), 1);
    assert_eq!(host_auth.providers[0].id, "corp");

    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
    });
    let runtime = hosting.open_space(&space).await.expect("the Space opens");
    let space_root = hosting.space_path(space.id);
    assert_eq!(
        std::fs::read_to_string(space_root.join("config.toml")).unwrap(),
        shared
    );

    // The running Space loads the copied document in full, including the
    // limits that the Host's root-document reader deliberately ignored.
    {
        let space_context = neha_space::server::test_support::command_context(&runtime.server);
        assert_eq!(space_context.config().limits.run_max_actions, 321);
        assert_eq!(
            space_context.config().limits.unattended_expiry,
            Duration::from_secs(45 * 60)
        );
    }
    drop(runtime);
    drop(hosting);
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_closed_space_runtime_is_evicted_and_reopened() {
    let (directory, hosting, space) = deployment_with_space("closed-reopen").await;
    let runtime = hosting
        .open_runtime("closed-reopen")
        .await
        .expect("the Space opens");
    neha_space::server::test_support::fail_after_apply_for_test(&runtime.server);
    let error = neha_space::server::test_support::append_for_test(
        &runtime.server,
        AppendRequest::new(
            Id::new(),
            "fatal-projection".to_owned(),
            vec![invitation_event()],
        ),
    )
    .await
    .expect_err("the injected projection failure fails the append");
    assert!(matches!(error, StoreError::FatalProjection(_)));
    assert!(runtime.is_closed_or_lost_ownership());
    assert!(!runtime.is_draining_store_closed());
    // Only the serving map and the opening cell retain the dead runtime.
    let old = Arc::downgrade(&runtime);
    drop(runtime);

    let reopened = hosting
        .open_runtime("closed-reopen")
        .await
        .expect("the Space reopens");
    assert!(
        old.upgrade().is_none(),
        "the closed runtime is evicted and torn down, not cached"
    );
    assert!(!reopened.is_closed());
    assert!(!reopened.is_closed_or_lost_ownership());
    let cached = hosting.spaces.read().await.get(&space.id).cloned();
    assert!(cached.is_some_and(|current| Arc::ptr_eq(&current, &reopened)));
    drop(directory);
}

/// The serving path reuses the Space row it already read and throttles the
/// pending-cleanup read, while the first request after a Space leaves service
/// checks again.
#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn space_for_reuses_its_row_and_throttles_the_pending_cleanup_check() {
    let (directory, hosting, space) = deployment_with_space("space-for-throttle").await;
    // `deployment_with_space` returns the row as inserted (`creating`); the
    // request paths always pass the row they just read after activation.
    let space = hosting
        .cp
        .store()
        .space(space.id)
        .await
        .expect("the Space row")
        .expect("the active Space");
    let runtime = hosting
        .open_runtime("space-for-throttle")
        .await
        .expect("the Space opens");

    // A cached open reads only the Space row, never a second time.
    hosting.cp.store().reset_read_count_for_test();
    let cached = hosting
        .open_runtime("space-for-throttle")
        .await
        .expect("the cached Space");
    assert!(Arc::ptr_eq(&cached, &runtime));
    assert_eq!(
        hosting.cp.store().read_count_for_test(),
        1,
        "a cached open reads the Space row once"
    );

    // The first request reads the pending-cleanup table once; the next
    // request inside the five-second window reads nothing.
    hosting.cp.store().reset_read_count_for_test();
    let first = hosting.space_for(&space).await.expect("the Space serves");
    assert!(Arc::ptr_eq(&first, &runtime));
    assert_eq!(
        hosting.cp.store().read_count_for_test(),
        1,
        "the first space_for reads the pending-cleanup table once"
    );
    hosting.cp.store().reset_read_count_for_test();
    let second = hosting.space_for(&space).await.expect("the Space serves");
    assert!(Arc::ptr_eq(&second, &runtime));
    assert_eq!(
        hosting.cp.store().read_count_for_test(),
        0,
        "the pending-cleanup check is throttled inside the window"
    );
    assert!(!hosting.member_cleanup_check_due(space.id));

    // `space(address)` reads the row once and reuses it for the open.
    hosting.cp.store().reset_read_count_for_test();
    let by_address = hosting
        .space("space-for-throttle")
        .await
        .expect("the Space serves by address");
    assert!(Arc::ptr_eq(&by_address, &runtime));
    assert_eq!(
        hosting.cp.store().read_count_for_test(),
        1,
        "space(address) reads the Space row once, not twice"
    );

    // A Space that leaves service forgets the throttle so the next open
    // checks for a cleanup that committed while it was closed.
    hosting.stop_space_runtime(space.id).await;
    assert!(hosting.member_cleanup_check_due(space.id));
    drop(directory);
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
#[tokio::test]
async fn cluster_round_reclaims_an_initialized_orphaned_open() {
    let (directory, hosting, space) = deployment_with_space("orphan-open").await;
    let runtime = hosting
        .open_runtime("orphan-open")
        .await
        .expect("the Space opens");
    // Simulate a client cancelled after the open initialized but before the
    // runtime was published into the serving map.
    let removed = hosting.spaces.write().await.remove(&space.id);
    assert!(removed.is_some());
    assert!(hosting.opening.lock().await.contains_key(&space.id));

    hosting
        .cluster_round(false, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();
    assert!(!hosting.opening.lock().await.contains_key(&space.id));
    assert!(runtime.is_closed());
    assert_eq!(runtime.background_tasks_running_for_test(), 0);
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn orphan_reclamation_never_aborts_a_runtime_that_published() {
    let (directory, hosting, space) = deployment_with_space("reclaim-race").await;
    let runtime = hosting
        .open_runtime("reclaim-race")
        .await
        .expect("the Space opens");
    // Leave the initialized runtime only in its opening cell: a client that
    // went away before publication produced this state.
    assert!(hosting.spaces.write().await.remove(&space.id).is_some());
    let (reached, release) = crate::runtime::pause_reclaim_orphan_for_test(space.id);
    let reclaim_hosting = Arc::clone(&hosting);
    let reclaim = tokio::spawn(async move { reclaim_hosting.reclaim_orphaned_opening().await });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the reclamation snapshot pauses before claiming the publication gate");
    // The open publishes the runtime after the reclamation snapshot but before
    // the reclamation claims the per-Space publication gate.
    let published = hosting
        .open_runtime("reclaim-race")
        .await
        .expect("the open publishes the runtime");
    assert!(Arc::ptr_eq(&runtime, &published));
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), reclaim)
        .await
        .expect("the reclamation finishes")
        .expect("the reclaim task");
    assert!(
        !runtime.is_closed(),
        "reclamation must not abort a runtime that reached the serving map"
    );
    let cached = hosting.spaces.read().await.get(&space.id).cloned();
    assert!(cached.is_some_and(|current| Arc::ptr_eq(&current, &runtime)));
    // A later sweep sees the runtime as published and keeps it open.
    hosting.maintenance_round().await.unwrap();
    assert!(!runtime.is_closed());
    assert!(hosting.spaces.read().await.contains_key(&space.id));
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn reclamation_waits_for_an_in_flight_open_to_publish() {
    let (directory, hosting, space) = deployment_with_space("reclaim-inflight").await;
    let (reached, release) = crate::runtime::pause_after_open_init_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("reclaim-inflight").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open initializes its runtime and holds the shared publication gate");
    let cell = hosting
        .opening
        .lock()
        .await
        .get(&space.id)
        .cloned()
        .expect("the in-flight opening cell");
    let in_flight = cell
        .get()
        .and_then(Result::ok)
        .expect("the opening cell initialized");
    // A live open holds the shared gate across the whole opening-cell window,
    // so reclamation skips this cell immediately instead of waiting for it (or
    // blocking the cluster/maintenance round behind it), and never aborts it.
    tokio::time::timeout(
        Duration::from_millis(500),
        hosting.reclaim_orphaned_opening(),
    )
    .await
    .expect("reclamation skips a live open without blocking");
    assert!(
        !in_flight.is_closed(),
        "reclamation must not abort a live open"
    );
    assert!(hosting.opening.lock().await.contains_key(&space.id));
    release.notify_one();
    let opened = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task")
        .expect("the open publishes");
    assert!(Arc::ptr_eq(&in_flight, &opened));
    assert!(!opened.is_closed(), "the in-flight open was never aborted");
    assert!(
        hosting
            .spaces
            .read()
            .await
            .get(&space.id)
            .is_some_and(|runtime| Arc::ptr_eq(runtime, &opened)),
        "the published runtime stays in the serving map"
    );
    // Once published, a later reclamation keeps it open.
    hosting.reclaim_orphaned_opening().await;
    assert!(!opened.is_closed());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn concurrent_cold_opens_share_one_opening_cell() {
    let (directory, hosting, space) = deployment_with_space("shared-open").await;
    let (reached, release) = crate::runtime::pause_after_open_init_for_test(space.id);
    let first = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("shared-open").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first request initializes the shared opening cell");
    // The second request joins the same in-flight open while the first holds
    // the shared gate before publication: it must not wait behind a serialized
    // gate or initialize a second runtime.
    let second = tokio::time::timeout(Duration::from_secs(2), hosting.open_runtime("shared-open"))
        .await
        .expect("a concurrent cold open is not serialized behind the publication gate")
        .expect("the second request publishes the runtime");
    release.notify_one();
    let first_published = tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .expect("the first open finishes")
        .expect("the first open task")
        .expect("the first open publishes");
    assert!(Arc::ptr_eq(&first_published, &second));
    let steps = open_steps_for_test(space.id);
    assert_eq!(
        steps.iter().filter(|step| **step == "recovery").count(),
        1,
        "both requests share one open_space: {steps:?}"
    );
    assert!(!second.is_closed());
    assert!(
        hosting
            .spaces
            .read()
            .await
            .get(&space.id)
            .is_some_and(|runtime| Arc::ptr_eq(runtime, &second)),
        "the shared runtime stays in the serving map"
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn cancelling_first_caller_does_not_abort_in_flight_open_space() {
    let (directory, hosting, space) = deployment_with_space("cancel-safe-open").await;
    let (reached, release) = crate::runtime::pause_before_recovery_for_test(space.id);
    let first = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("cancel-safe-open").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first caller reaches open_space recovery");

    // Simulate Gateway's cold-wake timeout cancelling the first HTTP handler
    // mid-open: the spawned open_space task must keep running uninterrupted.
    first.abort();
    assert!(
        matches!(first.await, Err(error) if error.is_cancelled()),
        "first caller future must be cancelled"
    );

    let second = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("cancel-safe-open").await })
    };
    // Give the second caller a turn to attach to the in-flight cell before releasing.
    tokio::task::yield_now().await;
    release.notify_one();

    let runtime = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("the second caller finishes")
        .expect("the second caller task")
        .expect("the second caller receives the opened runtime");
    assert!(!runtime.is_closed());
    assert!(
        hosting
            .spaces
            .read()
            .await
            .get(&space.id)
            .is_some_and(|published| Arc::ptr_eq(published, &runtime)),
        "the opened runtime is published in the serving map"
    );
    let steps = open_steps_for_test(space.id);
    assert_eq!(
        steps.iter().filter(|step| **step == "recovery").count(),
        1,
        "cancelling the first caller must not restart open_space: {steps:?}"
    );
    drop(runtime);
    hosting.stop_space_runtime(space.id).await;
    hosting.cp.store().close().await;
    drop(hosting);
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn cancelling_only_caller_still_finishes_and_publishes_open_space() {
    let (directory, hosting, space) = deployment_with_space("cancel-detached-open").await;
    let (reached, release) = crate::runtime::pause_before_recovery_for_test(space.id);
    let first = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("cancel-detached-open").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the caller reaches open_space recovery");

    // Cancel the only caller before open_space completes, then let open_space finish
    // with no active waiter. It must publish itself so the next retry finds it warm.
    first.abort();
    assert!(
        matches!(first.await, Err(error) if error.is_cancelled()),
        "caller future must be cancelled"
    );
    release.notify_one();

    let published = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(runtime) = hosting.spaces.read().await.get(&space.id).cloned() {
                break runtime;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the detached open publishes the Space runtime");
    assert!(!published.is_closed());

    let retry = hosting
        .open_runtime("cancel-detached-open")
        .await
        .expect("retry hits the already-published runtime");
    assert!(Arc::ptr_eq(&published, &retry));
    let steps = open_steps_for_test(space.id);
    assert_eq!(
        steps.iter().filter(|step| **step == "recovery").count(),
        1,
        "detached completion + retry must run open_space exactly once: {steps:?}"
    );
    drop(retry);
    drop(published);
    hosting.stop_space_runtime(space.id).await;
    hosting.cp.store().close().await;
    drop(hosting);
    drop(directory);
}

#[tokio::test]
async fn aborting_opening_cell_before_first_poll_and_fencing_before_start_resolve_cleanly() {
    use std::future::Future as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Waker};

    // 1. Poll `start_or_wait` once on the current_thread runtime so it spawns
    // the open task without polling it yet, then abort immediately before first
    // poll: `ResolveOnDrop` must still run and resolve the waiting future.
    let cell = OpeningCell::new();
    let mut fut = Box::pin(cell.start_or_wait(|_cell| async {
        std::future::pending::<()>().await;
    }));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
    cell.fence_and_abort();
    let result = tokio::time::timeout(Duration::from_secs(1), fut)
        .await
        .expect("abort before first poll must resolve waiters instead of hanging");
    assert!(result.is_err());

    // 2. A cell already marked fenced before `start_or_wait` wins the CAS
    // resolves immediately without invoking `spawn_fn`.
    let fenced_cell = OpeningCell::new();
    fenced_cell.fence_and_abort();
    let invoked = Arc::new(AtomicBool::new(false));
    let invoked_clone = Arc::clone(&invoked);
    let fenced_result = tokio::time::timeout(
        Duration::from_secs(1),
        fenced_cell.start_or_wait(move |_cell| {
            invoked_clone.store(true, Ordering::SeqCst);
            async {}
        }),
    )
    .await
    .expect("fenced cell resolves immediately");
    assert!(fenced_result.is_err());
    assert!(
        !invoked.load(Ordering::SeqCst),
        "a pre-fenced OpeningCell must not spawn an open task"
    );
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn slow_open_does_not_block_the_maintenance_round() {
    let (directory, hosting, space) = deployment_with_space("maintenance-skip").await;
    let (reached, release) = crate::runtime::pause_before_publish_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("maintenance-skip").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its publish boundary");
    tokio::time::timeout(Duration::from_millis(500), hosting.maintenance_round())
        .await
        .expect("maintenance skips the live open without blocking behind it")
        .expect("the maintenance round succeeds");
    release.notify_one();
    let opened = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task")
        .expect("the open publishes");
    assert!(!opened.is_closed());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn maintenance_round_reclaims_an_initialized_orphaned_open() {
    let (directory, hosting, space) = deployment_with_space("local-orphan-open").await;
    let runtime = hosting
        .open_runtime("local-orphan-open")
        .await
        .expect("the Space opens");
    assert!(hosting.spaces.write().await.remove(&space.id).is_some());
    assert!(hosting.opening.lock().await.contains_key(&space.id));
    hosting.maintenance_round().await.unwrap();
    assert!(!hosting.opening.lock().await.contains_key(&space.id));
    assert!(runtime.is_closed());
    assert_eq!(runtime.background_tasks_running_for_test(), 0);
    drop(directory);
}

#[tokio::test]
async fn a_draining_pod_serves_its_held_spaces_and_answers_a_released_one_with_bare_421() {
    let (directory, hosting, space) = deployment_with_space("held").await;
    let runtime = hosting.open_runtime("held").await.expect("the Space opens");
    // The Pod stops accepting new work, but a Space it already serves keeps
    // serving, so in-flight commands and Bot callbacks never see the drain.
    hosting.cp.begin_shutdown();
    let served = hosting
        .open_runtime("held")
        .await
        .expect("a held Space keeps serving while draining");
    assert!(Arc::ptr_eq(&served.server, &runtime.server));
    // A released Space is moved, not failing: a bare 421 while no Owner is
    // known, never the 503 that would report a local fault.
    hosting.stop_space_runtime(space.id).await;
    assert_eq!(
        hosting.open_runtime("held").await.err(),
        Some(StatusCode::MISDIRECTED_REQUEST)
    );
    // An address that never existed stays 404.
    assert_eq!(
        hosting.open_runtime("missing").await.err(),
        Some(StatusCode::NOT_FOUND)
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_drain_that_begins_during_an_open_aborts_the_late_runtime() {
    let (directory, hosting, space) = deployment_with_space("racing").await;
    let (reached, release) = crate::runtime::test_support::pause_open_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("racing").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its pause");
    // The drain begins while the open is still running: its result must be
    // aborted instead of inserted after the Pod stopped taking Spaces.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(
        open_steps_for_test(space.id).is_empty(),
        "recovery and the Run pump wake must not start on an aborted open"
    );
    // The next request takes the same bare 421 path.
    assert_eq!(
        hosting.open_runtime("racing").await.err(),
        Some(StatusCode::MISDIRECTED_REQUEST)
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn an_open_admitted_before_shutdown_stops_at_the_opening_lock() {
    let (directory, hosting, space) = deployment_with_space("admission-race").await;
    let (reached, release) = pause_opening_admission_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("admission-race").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the request passes admission");
    // Readiness flips while the request is descheduled before it registers
    // in `opening`: the opening-lock check must refuse it, so shutdown
    // cannot see both maps empty and break with this open still pending.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the request finishes")
        .expect("the request task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(hosting.opening.lock().await.is_empty());
    assert!(hosting.spaces.read().await.is_empty());
    assert!(open_steps_for_test(space.id).is_empty());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_drain_that_begins_before_recovery_aborts_the_open_without_starting_work() {
    let (directory, hosting, space) = deployment_with_space("late-race").await;
    let (reached, release) = pause_before_recovery_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("late-race").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its last pause");
    // The drain begins after the lease is acquired but before recovery and
    // the Run pump wake: no Model attempt may start on the aborted runtime.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(
        open_steps_for_test(space.id).is_empty(),
        "recovery and the Run pump wake must not start after the drain"
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_shutdown_during_platform_startup_refuses_the_open_before_the_wake() {
    let (directory, hosting, space) = deployment_with_space("publish-race").await;
    let (reached, release) = pause_before_publish_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("publish-race").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches the publish boundary");
    // The shutdown begins after the platform startup awaits but before the
    // runtime is published: the queue wake must not start any Run.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(hosting.opening.lock().await.is_empty());
    let steps = open_steps_for_test(space.id);
    assert!(
        steps.contains(&"recovery"),
        "the platform startup ran before the boundary: {steps:?}"
    );
    assert!(
        !steps.contains(&"wake"),
        "the Run pump wake must not start after the shutdown: {steps:?}"
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_stop_during_the_expiry_startup_scan_enqueues_nothing() {
    let (directory, hosting, space) = deployment_with_space("expiry-gate").await;
    neha_space::test_support::expiry::force_startup_expiry_for_test(space.id, Id::new());
    let (reached, release) =
        neha_space::test_support::expiry::pause_startup_enqueue_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("expiry-gate").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the expiry startup scan reaches its enqueue gate");
    // The shutdown begins after the scan started but before it enqueues:
    // the durable expiry event stays, but no Run pump may start here.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(
        neha_space::test_support::expiry::startup_enqueues_for_test(space.id).is_empty(),
        "a stopping open enqueues no Bot"
    );
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(hosting.opening.lock().await.is_empty());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_stop_during_the_automation_startup_scan_wakes_nothing() {
    let (directory, hosting, space) = deployment_with_space("automation-gate").await;
    neha_space::test_support::automation::force_startup_wake_for_test(space.id, Id::new());
    let (reached, release) =
        neha_space::test_support::automation::pause_startup_wake_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("automation-gate").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the automation startup scan reaches its wake gate");
    // The shutdown begins before the queued Automation is woken: no Run
    // pump may start on the unpublished runtime.
    hosting.cp.begin_shutdown();
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(
        neha_space::test_support::automation::startup_wakes_for_test(space.id).is_empty(),
        "a stopping open wakes no Automation"
    );
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(hosting.opening.lock().await.is_empty());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_stop_interleaved_with_the_expiry_watcher_enqueues_nothing() {
    let (directory, hosting, space) = deployment_with_space("expiry-watcher-gate").await;
    neha_space::test_support::expiry::force_watcher_enqueue_for_test(space.id, Id::new());
    let (watcher_reached, watcher_release) =
        neha_space::test_support::expiry::pause_watcher_enqueue_for_test(space.id);
    let (publish_reached, publish_release) = pause_before_publish_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("expiry-watcher-gate").await })
    };
    // The watcher spawned by the open is already running while the rest of
    // the startup awaits; it stops at its own enqueue gate.
    tokio::time::timeout(Duration::from_secs(5), watcher_reached.notified())
        .await
        .expect("the running expiry watcher reaches its enqueue gate");
    hosting.cp.begin_shutdown();
    watcher_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), publish_reached.notified())
        .await
        .expect("the open reaches its publish boundary");
    publish_release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the open finishes")
        .expect("the open task");
    assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(
        neha_space::test_support::expiry::watcher_enqueues_for_test(space.id).is_empty(),
        "a stopping open's watcher enqueues no Bot"
    );
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(hosting.opening.lock().await.is_empty());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_stop_refuses_a_late_default_space_activation() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let owner = hosting
        .cp
        .store()
        .create_account("owner@example.com", "Owner", "unused", true, 1)
        .await
        .unwrap();
    let space = hosting
        .cp
        .store()
        .reserve_space(Id::new(), "default", "Default", owner.id, 1, None)
        .await
        .unwrap();
    assert_eq!(space.status, SpaceStatus::Creating);
    hosting.cp.begin_shutdown();
    assert!(hosting.ensure_default_space(&owner).await.is_err());
    assert!(hosting.spaces.read().await.is_empty());
    assert!(hosting.opening.lock().await.is_empty());
    assert!(open_steps_for_test(space.id).is_empty());
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_restart_drain_parks_workers_and_a_handoff_does_not() {
    let (directory, hosting, standby) = deployment_with_space("restart-drain").await;
    hosting
        .open_runtime("restart-drain")
        .await
        .expect("the Standalone Space opens");
    hosting
        .unload_runtime(
            standby.id,
            true,
            false,
            Some(SpaceDrain::restart(Duration::from_millis(50))),
        )
        .await
        .expect("the Standalone stop");
    assert_eq!(
        drain_steps_for_test(standby.id),
        [
            "manager_stopped",
            "parked_workers",
            "checkpoint",
            "removed",
            "closed",
        ]
    );

    // A Cluster handoff has a successor Owner, so its Hosted Workers must
    // keep running for the Pod that claims the Space.
    let handoff = hosting
        .cp
        .store()
        .insert_space(
            Id::new(),
            "handoff-drain",
            "Handoff",
            standby.owner_account_id,
        )
        .await
        .expect("a second Space row");
    hosting
        .cp
        .spaces()
        .activate_space(handoff.id)
        .await
        .expect("an active second Space");
    hosting
        .open_runtime("handoff-drain")
        .await
        .expect("the Cluster Space opens");
    hosting
        .unload_runtime(
            handoff.id,
            true,
            false,
            Some(SpaceDrain::handoff(Duration::from_millis(50))),
        )
        .await
        .expect("the Cluster handoff");
    assert_eq!(
        drain_steps_for_test(handoff.id),
        ["checkpoint", "removed", "closed"]
    );
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_handoff_checkpoints_removes_closes_and_wakes_in_that_order() {
    use axum::routing::post;

    let (directory, mut hosting, space) = deployment_with_space("handoff").await;
    // Point the handoff wake at a fake Gateway that records the request.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_addr = listener.local_addr().unwrap();
    let woke = Arc::new(tokio::sync::Notify::new());
    let route_woke = Arc::clone(&woke);
    let gateway = tokio::spawn(async move {
        let app = Router::new().route(
            "/internal/spaces/{id}/wake",
            post(move || {
                let woke = Arc::clone(&route_woke);
                async move {
                    woke.notify_one();
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    hosting
        .gateway_url
        .set(format!("http://{gateway_addr}"))
        .unwrap();
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = neha_net::proxy::ProxyConfig::local_with_gateway_for_test("secret");
    });
    let runtime = hosting
        .open_runtime("handoff")
        .await
        .expect("the Space opens");
    // One unfinished Run is what makes the checkpoint write a due-now
    // wakeup and the handoff post the wake after the close.
    {
        let mut state = runtime.server.state.write().expect("the Space state");
        let run = neha_record::state::RunView {
            queued_at: None,
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            origin: neha::record::RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            thread_id: None,
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(2).unwrap()),
            started_at: Some(neha::time::Timestamp::now()),
            finished_at: None,
            status: neha_record::state::RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            allow_silent: false,
            locale: None,
        };
        state.runs.insert(run.id, run);
    }
    hosting
        .unload_runtime(
            space.id,
            true,
            false,
            Some(SpaceDrain::handoff(Duration::from_millis(50))),
        )
        .await
        .expect("the handoff unload");
    #[cfg(feature = "postgres")]
    assert!(
        tokio::time::timeout(Duration::from_secs(2), woke.notified())
            .await
            .is_ok(),
        "the handoff wakes the Space through the Gateway"
    );
    #[cfg(not(feature = "postgres"))]
    let _ = &woke;
    assert_eq!(
        drain_steps_for_test(space.id),
        ["checkpoint", "removed", "closed", "wake"]
    );
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    // A WS handler decides 1012 from exactly these two facts.
    assert!(neha_space::server::test_support::pod_draining_for_test(
        &runtime.server
    ));
    assert!(neha_space::server::test_support::is_closed_for_test(
        &runtime.server
    ));
    gateway.abort();
    drop(directory);
}

#[cfg(any(test, feature = "test-support"))]
#[tokio::test]
async fn a_failed_drain_checkpoint_still_closes_and_wakes_the_next_owner() {
    use axum::routing::post;

    let (directory, mut hosting, space) = deployment_with_space("failed-checkpoint").await;
    // Point the handoff wake at a fake Gateway that records the request.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_addr = listener.local_addr().unwrap();
    let woke = Arc::new(tokio::sync::Notify::new());
    let route_woke = Arc::clone(&woke);
    let gateway = tokio::spawn(async move {
        let app = Router::new().route(
            "/internal/spaces/{id}/wake",
            post(move || {
                let woke = Arc::clone(&route_woke);
                async move {
                    woke.notify_one();
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    hosting
        .gateway_url
        .set(format!("http://{gateway_addr}"))
        .unwrap();
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = neha_net::proxy::ProxyConfig::local_with_gateway_for_test("secret");
    });
    let runtime = hosting
        .open_runtime("failed-checkpoint")
        .await
        .expect("the Space opens");
    // The checkpoint fails, so the unload must settle the handoff instead
    // of pretending the Space is safely handed off.
    neha_space::server::test_support::fail_next_checkpoint_for_test(&runtime.server);
    let result = hosting
        .unload_runtime(
            space.id,
            true,
            false,
            Some(SpaceDrain::handoff(Duration::from_millis(50))),
        )
        .await;
    assert!(
        result.is_err(),
        "a failed checkpoint stays visible to the shutdown"
    );
    #[cfg(feature = "postgres")]
    assert!(
        tokio::time::timeout(Duration::from_secs(2), woke.notified())
            .await
            .is_ok(),
        "a failed checkpoint still wakes the next owner"
    );
    #[cfg(not(feature = "postgres"))]
    let _ = &woke;
    assert_eq!(
        drain_steps_for_test(space.id),
        ["checkpoint", "removed", "closed", "wake"],
        "the failure path still removes, closes, and wakes"
    );
    assert!(!hosting.spaces.read().await.contains_key(&space.id));
    assert!(neha_space::server::test_support::is_closed_for_test(
        &runtime.server
    ));
    gateway.abort();
    drop(directory);
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn a_standalone_restart_drain_never_fires_a_gateway_wake_even_with_gateway_url_set() {
    use axum::routing::post;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (directory, mut hosting, space) = deployment_with_space("standalone-no-wake").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_addr = listener.local_addr().unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let route_wakes = Arc::clone(&wakes);
    let gateway = tokio::spawn(async move {
        let app = Router::new().route(
            "/internal/spaces/{id}/wake",
            post(move || {
                let wakes = Arc::clone(&route_wakes);
                async move {
                    wakes.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    hosting
        .gateway_url
        .set(format!("http://{gateway_addr}"))
        .unwrap();
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = neha_net::proxy::ProxyConfig::local_with_gateway_for_test("secret");
    });
    let runtime = hosting
        .open_runtime("standalone-no-wake")
        .await
        .expect("the Space opens");
    {
        let mut state = runtime.server.state.write().expect("the Space state");
        let run = neha_record::state::RunView {
            queued_at: None,
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            origin: neha::record::RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            thread_id: None,
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(2).unwrap()),
            started_at: Some(neha::time::Timestamp::now()),
            finished_at: None,
            status: neha_record::state::RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            allow_silent: false,
            locale: None,
        };
        state.runs.insert(run.id, run);
    }
    let wake = hosting
        .drain_space(
            space.id,
            Some(SpaceDrain::restart(Duration::from_millis(50))),
        )
        .await;
    assert!(
        wake.is_none(),
        "a Standalone restart drain must never spawn a Gateway handoff wake"
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert!(
        !drain_steps_for_test(space.id).contains(&"wake"),
        "no wake step is recorded for a Standalone restart drain"
    );
    gateway.abort();
    drop(directory);
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn concurrent_open_runtime_and_unload_runtime_during_drain_never_double_teardown() {
    let (directory, hosting, space) = deployment_with_space("concurrent-teardown").await;
    let (reached, release) = pause_before_publish_for_test(space.id);
    let opener = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move { hosting.open_runtime("concurrent-teardown").await })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its publish boundary");
    // Release the open without starting shutdown yet, then immediately
    // start shutdown and unload concurrently with `open_runtime`'s
    // post-init publish checks.
    hosting.cp.begin_shutdown();
    let unloader = {
        let hosting = Arc::clone(&hosting);
        tokio::spawn(async move {
            hosting
                .drain_space(
                    space.id,
                    Some(SpaceDrain::handoff(Duration::from_millis(50))),
                )
                .await
        })
    };
    release.notify_one();
    let open_result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("open_runtime finishes")
        .expect("open_runtime task");
    let _ = tokio::time::timeout(Duration::from_secs(5), unloader)
        .await
        .expect("drain_space finishes")
        .expect("drain_space task");
    assert_eq!(open_result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
    assert!(hosting.spaces.read().await.is_empty());
    assert!(hosting.opening.lock().await.is_empty());
    drop(directory);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test]
async fn a_fenced_pod_returns_503_over_421_and_skips_drain_checkpoint() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL fenced-drain test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (directory, mut hosting, space) = deployment_with_space("fenced-drain").await;
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        control,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    let runtime = hosting
        .open_runtime("fenced-drain")
        .await
        .expect("the Space opens");
    // Fence the Pod AND begin shutdown together: fencing must outrank
    // draining everywhere (503 on open_runtime, and unload_runtime skips
    // checkpoint_for_drain / settle_handoff / wake).
    hosting.cp.begin_shutdown();
    node.expire_watchdog_for_test();
    let wake = hosting
        .drain_space(
            space.id,
            Some(SpaceDrain::handoff(Duration::from_millis(50))),
        )
        .await;
    assert!(wake.is_none(), "a fenced Pod never fires a handoff wake");
    assert!(
        drain_steps_for_test(space.id).is_empty(),
        "a fenced Pod bypasses the drain checkpoint/handoff steps"
    );
    assert!(runtime.is_closed());
    assert_eq!(
        hosting.open_runtime("fenced-drain").await.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "fencing outranks draining and returns 503 instead of 421"
    );
    drop(directory);
}

#[tokio::test]
async fn readiness_answers_503_while_draining_and_liveness_stays_ok() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt as _;

    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let app = neha_host::control_plane::routes::router(Arc::clone(&hosting.cp));
    let ready = |app: Router| async move {
        app.oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
            .await
            .unwrap()
    };
    assert_eq!(ready(app.clone()).await.status(), StatusCode::OK);
    hosting.cp.begin_shutdown();
    assert_eq!(
        ready(app.clone()).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let health = app
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
}

#[tokio::test]
async fn space_role_serves_pod_healthz_and_readyz_across_address_modes() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Request, header::HOST};
    use tower::ServiceExt as _;

    let peer = SocketAddr::from(([127, 0, 0, 1], 40_000));
    for multi_space in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.example.com".to_owned(),
                origin: "https://neha.example.com".to_owned(),
                external_origin: None,
                ui: None,
                multi_space,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        });
        let app = hosting.deployment_router();
        let send = |app: Router,
                    method: axum::http::Method,
                    path: &'static str,
                    host: &'static str| async move {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header(HOST, host)
                .body(Body::empty())
                .unwrap();
            request.extensions_mut().insert(ConnectInfo(peer));
            app.oneshot(request).await.unwrap()
        };

        for probe_host in ["neha.example.com", "10.42.0.9:7337", "[::1]:7337"] {
            for method in [axum::http::Method::GET, axum::http::Method::HEAD] {
                assert_eq!(
                    send(app.clone(), method.clone(), "/healthz", probe_host)
                        .await
                        .status(),
                    StatusCode::OK,
                    "multi_space={multi_space} method={method} host={probe_host}"
                );
                assert_eq!(
                    send(app.clone(), method, "/readyz", probe_host)
                        .await
                        .status(),
                    StatusCode::OK,
                    "multi_space={multi_space} host={probe_host}"
                );
            }
        }
        for invalid_host in ["::1", "[10.42.0.9]", "10.42.0.9:0", "user@10.42.0.9"] {
            assert_eq!(
                send(
                    app.clone(),
                    axum::http::Method::GET,
                    "/healthz",
                    invalid_host
                )
                .await
                .status(),
                StatusCode::NOT_FOUND,
                "multi_space={multi_space} host={invalid_host}"
            );
        }
        assert_eq!(
            send(
                app.clone(),
                axum::http::Method::GET,
                "/api/host/config",
                "neha.example.com"
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        hosting.cp.begin_shutdown();
        assert_eq!(
            send(
                app.clone(),
                axum::http::Method::GET,
                "/readyz",
                "neha.example.com"
            )
            .await
            .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            send(
                app.clone(),
                axum::http::Method::HEAD,
                "/readyz",
                "10.42.0.9:7337"
            )
            .await
            .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            send(
                app.clone(),
                axum::http::Method::GET,
                "/healthz",
                "neha.example.com"
            )
            .await
            .status(),
            StatusCode::OK
        );
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn drain_and_passivation_release_the_lease_and_remove_the_runtime() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL drain test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let mut hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    for passivate in [false, true] {
        let space = Id::new();
        let control = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let server = Arc::new(
            neha_space::server::test_support::open_postgres(
                Home::open(directory.path().join(space.to_string())).unwrap(),
                (*pool).clone(),
                control,
                space,
            )
            .await
            .unwrap(),
        );
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement = SpacePlacement::cluster_with_node_for_test(
                Role::All,
                neha_space::server::test_support::cluster_node_for_test(&server).unwrap(),
            );
        });
        hosting
            .spaces
            .write()
            .await
            .insert(space, Arc::new(SpaceRuntime::from_server_for_test(server)));
        if passivate {
            hosting
                .unload_runtime(space, true, true, None)
                .await
                .unwrap();
        } else {
            hosting
                .drain_space(space, Some(SpaceDrain::handoff(Duration::from_millis(50))))
                .await;
        }
        assert!(!hosting.spaces.read().await.contains_key(&space));
        let lease = neha_record_sql::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.0, None);
        assert!(lease.2);
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn fencing_clears_an_in_flight_opening_without_waiting_for_it() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL opening-fence test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let mut hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        control,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });

    let space = Id::new();
    let cell = OpeningCell::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let waiting = started.notified();
    let opening = tokio::spawn({
        let cell = cell.clone();
        let started = Arc::clone(&started);
        async move {
            let _ = cell
                .start_or_wait(|_cell| async move {
                    started.notify_one();
                    std::future::pending::<()>().await;
                })
                .await;
        }
    });
    waiting.await;
    hosting.opening.lock().await.insert(space, cell.clone());
    node.expire_watchdog_for_test();

    let mut rejoin = crate::runtime::ClusterRejoin::default();
    tokio::time::timeout(
        Duration::from_secs(1),
        hosting.cluster_round(false, &mut rejoin),
    )
    .await
    .expect("fencing must not wait for an in-flight opening")
    .unwrap();
    assert!(
        !hosting.opening.lock().await.contains_key(&space),
        "fencing forgets the in-flight opening"
    );
    assert!(cell.is_fenced(), "fencing marks the forgotten opening cell");
    cell.fence_and_abort();
    opening.abort();
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
async fn open_postgres_runtime(
    root: std::path::PathBuf,
    pool: Arc<sqlx::postgres::PgPool>,
    space: Id,
) -> Arc<SpaceServer> {
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    Arc::new(
        neha_space::server::test_support::open_postgres(
            Home::open(root).unwrap(),
            (*pool).clone(),
            control,
            space,
        )
        .await
        .unwrap(),
    )
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
async fn postgres_hosting() -> Option<(tempfile::TempDir, Arc<Hosting>, Arc<sqlx::postgres::PgPool>)>
{
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Hosting test: NEHA_TEST_DATABASE_URL is not set");
        return None;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    Some((directory, hosting, pool))
}

#[cfg(any(test, feature = "test-support"))]
fn invitation_event() -> neha::record::EventDraft {
    neha::record::EventDraft::new(
        neha::record::EventKind::InvitationChanged,
        neha::record::Author::User(Id::new()),
        serde_json::json!({}),
    )
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
#[tokio::test(flavor = "multi_thread")]
async fn fatal_projection_unloads_only_the_failed_space_and_releases_its_lease() {
    let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
        return;
    };
    let failed = Id::new();
    let healthy = Id::new();
    let failed_server =
        open_postgres_runtime(directory.path().join("failed"), Arc::clone(&pool), failed).await;
    let healthy_server =
        open_postgres_runtime(directory.path().join("healthy"), Arc::clone(&pool), healthy).await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(
            Role::All,
            neha_space::server::test_support::cluster_node_for_test(&failed_server).unwrap(),
        );
    });
    let healthy_before = neha_record_sql::postgres::cluster::lease_for_test(&pool, healthy)
        .await
        .unwrap()
        .unwrap();
    let failed_runtime = Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(
        &failed_server,
    )));
    failed_runtime.spawn_background_for_test(std::future::pending());
    hosting
        .spaces
        .write()
        .await
        .insert(failed, Arc::clone(&failed_runtime));
    hosting.spaces.write().await.insert(
        healthy,
        Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(
            &healthy_server,
        ))),
    );

    neha_space::server::test_support::fail_after_apply_for_test(&failed_server);
    let error = neha_space::server::test_support::append_for_test(
        &failed_server,
        AppendRequest::new(
            Id::new(),
            "fatal-projection".to_owned(),
            vec![invitation_event()],
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, StoreError::FatalProjection(_)));
    assert!(neha_space::server::test_support::is_closed_for_test(
        &failed_server
    ));
    tokio::time::timeout(Duration::from_secs(1), async {
        while failed_runtime.background_tasks_running_for_test() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a fatal projection cancels the Space's tracked tasks");

    hosting
        .cluster_round(true, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();

    assert!(!hosting.spaces.read().await.contains_key(&failed));
    assert!(hosting.spaces.read().await.contains_key(&healthy));
    let failed_lease = neha_record_sql::postgres::cluster::lease_for_test(&pool, failed)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed_lease.0, None);
    assert_eq!(
        neha_record_sql::postgres::cluster::lease_for_test(&pool, healthy)
            .await
            .unwrap()
            .unwrap(),
        healthy_before
    );
    neha_space::server::test_support::append_for_test(
        &healthy_server,
        AppendRequest::new(
            Id::new(),
            "healthy-after-fatal".to_owned(),
            vec![invitation_event()],
        ),
    )
    .await
    .unwrap();
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
#[tokio::test(flavor = "multi_thread")]
async fn lost_lease_unload_preserves_the_new_owners_lease_and_fencing_token() {
    let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
        return;
    };
    let space = Id::new();
    let old_server =
        open_postgres_runtime(directory.path().join("old-owner"), Arc::clone(&pool), space).await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(
            Role::All,
            neha_space::server::test_support::cluster_node_for_test(&old_server).unwrap(),
        );
    });
    hosting.spaces.write().await.insert(
        space,
        Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(&old_server))),
    );

    let bumped = neha_record_sql::postgres::cluster::bump_fencing_token(&pool, space)
        .await
        .unwrap();
    let new_root = directory.path().join("new-owner");
    std::fs::create_dir_all(new_root.join("secrets")).unwrap();
    std::fs::copy(
        directory.path().join("old-owner/secrets/master.key"),
        new_root.join("secrets/master.key"),
    )
    .unwrap();
    let new_server = open_postgres_runtime(new_root, Arc::clone(&pool), space).await;
    let new_token = neha_record_sql::postgres::cluster::fencing_token_for_test(&pool, space)
        .await
        .unwrap();
    assert!(new_token > bumped);
    let new_lease = neha_record_sql::postgres::cluster::lease_for_test(&pool, space)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        new_lease.0,
        neha_space::server::test_support::pod_id_for_test(&new_server)
    );

    let error = neha_space::server::test_support::append_for_test(
        &old_server,
        AppendRequest::new(
            Id::new(),
            "stale-owner".to_owned(),
            vec![invitation_event()],
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, StoreError::AlreadyOwned));
    assert!(!old_server.is_live_owner());
    assert!(
        !neha_space::server::test_support::cluster_node_for_test(&old_server)
            .unwrap()
            .is_fenced()
    );

    hosting
        .cluster_round(false, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();

    assert!(!hosting.spaces.read().await.contains_key(&space));
    assert_eq!(
        neha_record_sql::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap(),
        new_lease
    );
    neha_space::server::test_support::append_for_test(
        &new_server,
        AppendRequest::new(
            Id::new(),
            "new-owner-after-unload".to_owned(),
            vec![invitation_event()],
        ),
    )
    .await
    .unwrap();
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread")]
async fn fencing_while_open_is_unpublished_still_aborts_the_runtime() {
    let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
        return;
    };
    let space = Id::new();
    let server =
        open_postgres_runtime(directory.path().join("space"), Arc::clone(&pool), space).await;
    let node = neha_space::server::test_support::cluster_node_for_test(&server)
        .expect("postgres cluster node");
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });

    let runtime = Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(&server)));
    runtime.spawn_background_for_test(std::future::pending());
    let cell = OpeningCell::new();
    let _ = cell.set(Ok(Arc::clone(&runtime)));
    hosting.opening.lock().await.insert(space, cell.clone());

    // Fencing clears `self.opening` without tearing down the in-flight cell.
    node.expire_watchdog_for_test();
    hosting
        .cluster_round(false, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();
    assert!(!hosting.opening.lock().await.contains_key(&space));
    assert!(!runtime.is_closed());

    // `open_runtime`'s post-await fence branch calls `abort_unpublished_open`.
    hosting
        .abort_unpublished_open(space, &cell, &runtime, false)
        .await;
    assert!(
        runtime.is_closed(),
        "fencing must still close an unpublished runtime after cluster_round clears opening"
    );
    assert_eq!(runtime.background_tasks_running_for_test(), 0);
}

#[tokio::test]
async fn start_with_plan_threads_resolved_plan_through_space_open_and_offline_channels() {
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let domain = "localhost".to_owned();
    let origin = format!("http://{domain}:{port}");
    let kek: Arc<dyn neha_crypto::kek::KekProvider> =
        Arc::new(neha_crypto::kek::EnvKek::from_bytes([0x42_u8; 32]));
    let policy = DeploymentPolicy::resolve(
        neha_space::config::DeploymentMode::Standalone,
        false,
        Some(&domain),
        false,
        true,
        None,
    )
    .unwrap();
    let plan = neha_space::DeploymentPlan {
        deployment: neha_space::config::DeploymentMode::Standalone,
        policy,
        proxy: ProxyConfig::standalone_for_test(),
        storage: Storage::Local,
        database: neha_space::DatabasePlan::Sqlite,
        kek: Some(Arc::clone(&kek)),
        workers: neha_space::config::WorkerPlan::Disabled,
        containerized: true,
        passivation_idle: Duration::from_secs(45),
        gateway_url: Some("http://127.0.0.1:7337".to_owned()),
        default_local_space_name: None,
        local_push_relay_url: None,
    };
    let running = Hosting::start_with_plan(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain,
            origin,
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        plan,
        listener,
        Role::All,
    )
    .await
    .unwrap();
    assert!(running.hosting.workers.is_disabled());
    assert!(running.hosting.containerized);
    assert_eq!(running.hosting.passivation_idle, Duration::from_secs(45));
    assert_eq!(running.hosting.gateway_url(), Some("http://127.0.0.1:7337"));

    // Open a Space via the runtime: it must seal its master key under the
    // preloaded plan KEK (leaving no on-disk master.key), and offline channel
    // polling must open that Space's enveloped secrets without reading env.
    let owner = running
        .hosting
        .cp
        .store()
        .create_account("owner@example.com", "Owner", "unused", true, 1)
        .await
        .unwrap();
    let space = running.hosting.ensure_default_space(&owner).await.unwrap();
    let space_path = running.hosting.space_path(space.id);
    assert!(
        !space_path.join("secrets").join("master.key").exists(),
        "Space open must use the preloaded DeploymentPlan KEK rather than falling back to disk"
    );
    let runtime = running
        .hosting
        .spaces
        .read()
        .await
        .get(&space.id)
        .cloned()
        .expect("default Space opened");
    let record = runtime.server.store.record();
    let scope = runtime.server.store.space_scope().to_owned();
    let space_home = neha_space::home::Home::open(&space_path).unwrap();
    let secrets = neha_space::Secrets::load_with_kek(
        &space_home,
        Arc::clone(&record),
        scope,
        neha_space::config::DeploymentMode::Standalone,
        Some(kek),
    )
    .await
    .unwrap();
    let computer = Id::new();
    let token = secrets.worker_token(computer).await.unwrap();
    drop(secrets);
    drop(record);
    drop(runtime);

    running.hosting.stop_space_runtime(space.id).await;
    let offline = running.hosting.offline_space(space.id).await.unwrap();
    assert_eq!(
        offline
            .secret(&format!("worker:{computer}"))
            .await
            .unwrap()
            .as_deref(),
        Some(token.as_str())
    );
    running.shutdown().await;
}

#[tokio::test]
async fn dispatch_gates_internal_and_single_origin_metrics_by_placement() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Request, header::HOST};
    use tower::ServiceExt as _;

    let peer = SocketAddr::from(([127, 0, 0, 1], 40_001));
    let send = |app: Router, path: &'static str, host: &'static str| async move {
        let mut request = Request::builder()
            .method(axum::http::Method::GET)
            .uri(path)
            .header(HOST, host)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        app.oneshot(request).await.unwrap()
    };

    // SingleOrigin without a default Space: Space-owned `/metrics` answers
    // 503 ("setup required"), whereas Host-owned `/metrics` reaches the Host
    // router (which returns 404 when no Host metrics route is mounted).
    for (placement, expected_internal, expected_metrics) in [
        (
            SpacePlacement::in_process(),
            StatusCode::NOT_FOUND,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            SpacePlacement::cluster_for_test(Role::Host),
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND,
        ),
        (
            SpacePlacement::cluster_for_test(Role::All),
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
        ),
        (
            SpacePlacement::cluster_for_test(Role::Space),
            StatusCode::FORBIDDEN,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.example.com".to_owned(),
                origin: "https://neha.example.com".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement = placement;
        });
        let app = hosting.deployment_router();
        assert_eq!(
            send(
                app.clone(),
                "/internal/spaces/test/wake",
                "neha.example.com"
            )
            .await
            .status(),
            expected_internal,
            "placement={:?}",
            hosting.placement
        );
        assert_eq!(
            send(app, "/metrics", "neha.example.com").await.status(),
            expected_metrics,
            "placement={:?}",
            hosting.placement
        );
    }
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
async fn health_status(app: &Router, path: &'static str) -> StatusCode {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use tower::ServiceExt as _;
    let mut request = Request::builder()
        .uri(path)
        .header(axum::http::header::HOST, "localhost")
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    app.clone().oneshot(request).await.unwrap().status()
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_fenced_pod_unloads_its_space_and_rejoins_under_a_new_pod_id() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL rejoin test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let old_pod_id = node.pod_id();
    let (_directory, mut hosting, space) = deployment_with_space("rejoin").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.cluster_test_pool = Some(((*pool).clone(), control.clone()));
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    let runtime = hosting
        .open_runtime("rejoin")
        .await
        .expect("the first identity opens the Space");
    let token_before = neha_record_sql::postgres::cluster::fencing_token_for_test(&pool, space.id)
        .await
        .unwrap();
    assert!(token_before > 0);
    let app = hosting.deployment_router();
    assert_eq!(health_status(&app, "/readyz").await, StatusCode::OK);
    assert_eq!(health_status(&app, "/healthz").await, StatusCode::OK);

    node.expire_watchdog_for_test();
    assert_eq!(
        health_status(&app, "/readyz").await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        health_status(&app, "/healthz").await,
        StatusCode::OK,
        "a fenced Pod stays alive while it rejoins"
    );

    let mut rejoin = ClusterRejoin::default();
    hosting.cluster_round(false, &mut rejoin).await.unwrap();

    assert!(runtime.is_closed(), "the fenced Pod closes its Space");
    assert!(hosting.spaces.read().await.is_empty());
    assert!(node.is_fenced(), "the old identity stays fenced forever");
    let next = hosting
        .placement
        .cluster_node()
        .expect("a fresh identity registered");
    assert_ne!(next.pod_id(), old_pod_id);
    assert!(!next.is_fenced());
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes WHERE pod_id = ANY($1)")
        .bind(vec![old_pod_id, next.pod_id()])
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(
        rows, 2,
        "the old membership row is kept until its heartbeat TTL expires"
    );
    assert_eq!(health_status(&app, "/readyz").await, StatusCode::OK);
    assert_eq!(health_status(&app, "/healthz").await, StatusCode::OK);
    drop(runtime);

    // The old identity's heartbeat reaches its 15s TTL; the new Owner reopens
    // the Space and advances the fencing token.
    neha_record_sql::postgres::cluster::expire_pod_for_test(&pool, old_pod_id)
        .await
        .unwrap();
    let reopened = hosting
        .open_runtime("rejoin")
        .await
        .expect("the Space reopens under the new identity");
    assert!(!reopened.is_closed());
    let token_after = neha_record_sql::postgres::cluster::fencing_token_for_test(&pool, space.id)
        .await
        .unwrap();
    assert!(
        token_after > token_before,
        "reopening advances the fencing token: {token_after} vs {token_before}"
    );
    drop(reopened);
    drop(hosting);
    drop(node);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_open_from_a_fenced_identity_is_never_published_after_rejoin() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL cross-generation open test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let old_pod_id = node.pod_id();
    let (_directory, mut hosting, space) = deployment_with_space("racing").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.cluster_test_pool = Some(((*pool).clone(), control.clone()));
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    let (reached, release) = pause_before_publish_for_test(space.id);
    let opener = tokio::spawn({
        let hosting = Arc::clone(&hosting);
        async move { hosting.open_runtime("racing").await }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its publish boundary");

    node.expire_watchdog_for_test();
    hosting
        .cluster_round(false, &mut ClusterRejoin::default())
        .await
        .unwrap();
    let next = hosting
        .placement
        .cluster_node()
        .expect("a fresh identity registered");
    assert_ne!(next.pod_id(), old_pod_id);
    assert!(
        hosting.opening.lock().await.is_empty(),
        "fencing forgets the stalled open"
    );

    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the stalled open finishes")
        .expect("the opener task");
    assert_eq!(
        result.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "a runtime owned by the fenced identity must not be published"
    );
    assert!(hosting.spaces.read().await.is_empty());
    assert!(hosting.opening.lock().await.is_empty());
    drop(hosting);
    drop(node);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_open_stops_after_its_captured_identity_is_fenced_and_rejoined() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL captured-identity open test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let old_pod_id = node.pod_id();
    let (_directory, mut hosting, space) = deployment_with_space("captured-fence").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.cluster_test_pool = Some(((*pool).clone(), control.clone()));
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    let (reached, release) = pause_before_recovery_for_test(space.id);
    let opener = tokio::spawn({
        let hosting = Arc::clone(&hosting);
        async move { hosting.open_runtime("captured-fence").await }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the open reaches its pre-recovery pause");

    node.expire_watchdog_for_test();
    hosting
        .cluster_round(false, &mut ClusterRejoin::default())
        .await
        .unwrap();
    let next = hosting
        .placement
        .cluster_node()
        .expect("a fresh identity registered");
    assert_ne!(next.pod_id(), old_pod_id);
    release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .expect("the stalled open finishes")
        .expect("the opener task");
    assert_eq!(
        result.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "a runtime whose captured identity was fenced must not be published"
    );
    assert!(
        open_steps_for_test(space.id).is_empty(),
        "the captured fence stops the open before recovery or the Run pump wake"
    );
    assert!(hosting.spaces.read().await.is_empty());
    drop(hosting);
    drop(node);
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn an_exited_background_task_surfaces_through_wait_fatal_and_healthz() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use tower::ServiceExt as _;

    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut running = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: format!("http://localhost:{port}"),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await
    .expect("a loopback deployment starts");
    let app = running.hosting.deployment_router();
    let probe = |path: &'static str| {
        let app = app.clone();
        async move {
            let mut request = Request::builder()
                .uri(path)
                .header(axum::http::header::HOST, format!("localhost:{port}"))
                .body(Body::empty())
                .unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
            app.oneshot(request).await.unwrap().status()
        }
    };
    assert_eq!(probe("/healthz").await, StatusCode::OK);
    assert_eq!(probe("/readyz").await, StatusCode::OK);

    // Simulate the maintenance scanner dying unexpectedly.
    running
        .maintenance
        .as_ref()
        .expect("maintenance task")
        .abort();
    let fatal = tokio::time::timeout(Duration::from_secs(5), running.wait_fatal())
        .await
        .expect("wait_fatal resolves when a critical task exits");
    assert_eq!(fatal, "the hosting maintenance task exited");
    assert_eq!(
        probe("/healthz").await,
        StatusCode::SERVICE_UNAVAILABLE,
        "an internal task death fails liveness"
    );
    assert_eq!(probe("/readyz").await, StatusCode::SERVICE_UNAVAILABLE);
    running.shutdown().await;
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_fenced_pod_unloads_many_spaces_with_slow_sockets_concurrently_and_rejoins() {
    let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
        return;
    };
    let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
        .await
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat,
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let old_pod_id = node.pod_id();
    let wait_tracker = neha_space::test_support::FencedSocketWaitTracker::new();
    let mut spaces = Vec::new();
    let mut sockets = Vec::new();
    for index in 0..4 {
        let space = Id::new();
        let server = open_postgres_runtime(
            directory.path().join(format!("slow-socket-{index}")),
            Arc::clone(&pool),
            space,
        )
        .await;
        sockets.push(neha_space::test_support::server::hold_accepted_socket_for_test(&server));
        let runtime = Arc::new(
            SpaceRuntime::from_server_for_test(server)
                .with_fenced_socket_wait_tracker_for_test(Arc::clone(&wait_tracker)),
        );
        hosting
            .spaces
            .write()
            .await
            .insert(space, Arc::clone(&runtime));
        spaces.push((space, runtime));
    }
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    node.expire_watchdog_for_test();
    let started = tokio::time::Instant::now();
    hosting
        .cluster_round(false, &mut ClusterRejoin::default())
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        !hosting.is_internally_fatal(),
        "a fenced unload with slow sockets stays inside its budget"
    );
    assert!(
        elapsed < crate::runtime::lifecycle::FENCED_UNLOAD_TIMEOUT,
        "the fenced unload finishes within its budget: {elapsed:?}"
    );
    assert!(hosting.spaces.read().await.is_empty());
    for (space, runtime) in &spaces {
        assert!(runtime.is_closed(), "Space {space} is closed");
    }
    assert!(
        wait_tracker.peak() >= 4,
        "all four Spaces wait on their slow sockets at the same time"
    );
    let next = hosting
        .placement
        .cluster_node()
        .expect("a fresh identity registered");
    assert_ne!(next.pod_id(), old_pod_id);
    assert!(!next.is_fenced());
    drop(sockets);
    drop(hosting);
    drop(node);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test]
async fn shutdown_after_a_fatal_cluster_task_does_not_repoll_the_consumed_handle() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let listener_done = Arc::new(tokio::sync::Notify::new());
    let listener_notify = Arc::clone(&listener_done);
    let task = tokio::spawn(async move {
        listener_notify.notified().await;
    });
    let maintenance = tokio::spawn(std::future::pending());
    let cluster_done = Arc::new(tokio::sync::Notify::new());
    let cluster_notify = Arc::clone(&cluster_done);
    let cluster_task = Some(tokio::spawn(async move {
        cluster_notify.notified().await;
    }));
    let (channel_stop, _channel_stop_rx) = tokio::sync::watch::channel(false);
    let mut running = RunningHosting {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        hosting: Arc::clone(&hosting),
        direct: None,
        task: Some(task),
        maintenance: Some(maintenance),
        channel_stop,
        shutdown: tokio::sync::watch::channel(false).0,
        channel_task: None,
        setup_url: None,
        cluster_task,
        push_relay_task: None,
    };
    cluster_done.notify_one();
    let fatal = tokio::time::timeout(Duration::from_secs(5), running.wait_fatal())
        .await
        .expect("the Cluster task exit is observed");
    assert_eq!(fatal, "the Cluster task exited");
    listener_done.notify_one();
    running.shutdown().await;
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_waits_for_a_rejoin_drain_and_marks_the_published_identity_draining() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL shutdown rejoin-drain test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
        .await
        .unwrap();
    let old = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat.clone(),
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let (_directory, mut hosting, _space) = deployment_with_space("shutdown-rejoin-drain").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&old));
    });
    let next = neha_record_sql::postgres::cluster::ClusterNode::start(
        heartbeat,
        "127.0.0.1:7338".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let next_pod_id = next.pod_id();
    let drained = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drained_flag = Arc::clone(&drained);
    let swap = {
        let hosting = Arc::clone(&hosting);
        let next = Arc::clone(&next);
        let old = Arc::clone(&old);
        tokio::spawn(async move {
            // Simulate a rejoin that publishes a fresh identity right as
            // shutdown has drained the old identity, then stalls before its
            // own drain call.
            while !old.is_draining() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            hosting.placement.replace_cluster_node(next);
            drained_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            std::future::pending::<()>().await;
        })
    };
    let listener_done = Arc::new(tokio::sync::Notify::new());
    let listener_notify = Arc::clone(&listener_done);
    let task = tokio::spawn(async move {
        listener_notify.notified().await;
    });
    let maintenance = tokio::spawn(std::future::pending());
    let (channel_stop, _channel_stop_rx) = tokio::sync::watch::channel(false);
    let running = RunningHosting {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        hosting: Arc::clone(&hosting),
        direct: None,
        task: Some(task),
        maintenance: Some(maintenance),
        channel_stop,
        shutdown: tokio::sync::watch::channel(false).0,
        channel_task: None,
        setup_url: None,
        cluster_task: Some(swap),
        push_relay_task: None,
    };
    listener_done.notify_one();
    running.shutdown().await;
    assert!(
        drained.load(std::sync::atomic::Ordering::SeqCst),
        "the rejoining identity was published before the cluster task was aborted"
    );
    let draining: bool = sqlx::query_scalar("SELECT draining FROM cluster_nodes WHERE pod_id = $1")
        .bind(next_pod_id)
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert!(
        draining,
        "shutdown repeats the idempotent drain for the active rejoin identity"
    );
    drop(hosting);
    drop(old);
    drop(next);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test]
async fn cluster_shutdown_exits_cluster_task_promptly_without_waiting_for_grace() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open(directory.path()).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: format!("http://localhost:{}", addr.port()),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
        // A long round interval ensures the cluster task is asleep when
        // shutdown stops the listener; ignoring the shutdown signal would
        // stall for the full `CLUSTER_TASK_GRACE` (3s).
        runtime.cluster_round_interval = Duration::from_secs(60);
    });
    let running = Arc::clone(&hosting).serve(listener, addr).await.unwrap();
    assert!(running.cluster_task.is_some());
    // Let the first cluster round settle into its sleep.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let started = std::time::Instant::now();
    running.shutdown().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "normal cluster shutdown should wake cluster_task immediately instead of waiting for CLUSTER_TASK_GRACE (3s): {elapsed:?}"
    );
    assert!(!hosting.is_internally_fatal());
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test]
async fn a_fenced_unload_budget_starts_before_waiting_for_the_spaces_lock() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL lock-budget test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        neha_record_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap(),
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let (_directory, mut hosting, _space) = deployment_with_space("blocked-unload").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
    });
    node.expire_watchdog_for_test();
    // Hold the exclusive side so the fenced unload's serving-map read waits,
    // exactly like the old mutex did.
    let guard = hosting.spaces.write().await;
    tokio::time::pause();
    let hosting_task = Arc::clone(&hosting);
    let task = tokio::spawn(async move {
        let mut rejoin = ClusterRejoin::default();
        hosting_task.cluster_round(false, &mut rejoin).await
    });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        !task.is_finished(),
        "the unload waits on the held spaces lock"
    );
    tokio::time::advance(crate::runtime::lifecycle::FENCED_UNLOAD_TIMEOUT).await;
    let result = task.await.expect("the cluster round task");
    assert!(
        result.is_err(),
        "the fenced unload budget fires even while the lock is held"
    );
    assert!(hosting.is_internally_fatal());
    drop(guard);
    drop(hosting);
    drop(node);
}

#[cfg(all(feature = "postgres", feature = "test-support"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejoin_that_races_shutdown_is_not_published() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL rejoin/shutdown race test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let observer = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let old = neha_record_sql::postgres::cluster::ClusterNode::start(
        neha_record_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap(),
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let (_directory, mut hosting, _space) = deployment_with_space("rejoin-shutdown").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&old));
    });
    old.expire_watchdog_for_test();
    let mut block = admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE cluster_nodes IN EXCLUSIVE MODE")
        .execute(&mut *block)
        .await
        .unwrap();
    let hosting_task = Arc::clone(&hosting);
    let task = tokio::spawn(async move {
        let mut rejoin = ClusterRejoin::default();
        hosting_task.cluster_round(false, &mut rejoin).await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                 WHERE wait_event_type = 'Lock' \
                   AND query LIKE '%INSERT INTO cluster_nodes%')",
            )
            .fetch_one(&observer)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the rejoin registration is blocked on the table lock");
    hosting.cp.begin_shutdown();
    block.commit().await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(6), task)
        .await
        .expect("the rejoin finishes")
        .expect("the cluster round task");
    assert!(result.is_ok());
    let current = hosting.placement.cluster_node().expect("a placement node");
    assert_eq!(
        current.pod_id(),
        old.pod_id(),
        "a registration that lost the shutdown race is not published"
    );
    assert!(old.is_fenced());
    let new_rows: Vec<(uuid::Uuid, bool)> =
        sqlx::query_as("SELECT pod_id, draining FROM cluster_nodes WHERE pod_id <> $1")
            .bind(old.pod_id())
            .fetch_all(&observer)
            .await
            .unwrap();
    assert_eq!(new_rows.len(), 1);
    assert!(
        new_rows[0].1,
        "the rejected rejoining identity is persisted draining"
    );
    admin.close().await;
    observer.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn shutdown_lock_reclaims_dropped_entries_and_reuses_active_ones() {
    let (_directory, hosting, _space) = deployment_with_space("shutdown-lock-reclaim").await;
    let first_id = Id::new();
    let second_id = Id::new();
    let third_id = Id::new();

    let first = hosting.shutdown_lock(first_id).await;
    let first_again = hosting.shutdown_lock(first_id).await;
    assert!(
        Arc::ptr_eq(&first, &first_again),
        "concurrent callers for the same Space share one shutdown mutex"
    );
    let second = hosting.shutdown_lock(second_id).await;
    assert_eq!(hosting.shutdowns.lock().await.len(), 2);

    drop(first);
    drop(first_again);
    let third = hosting.shutdown_lock(third_id).await;
    let remaining = hosting.shutdowns.lock().await;
    assert_eq!(
        remaining.len(),
        2,
        "dropped shutdown locks must be pruned on later acquisitions"
    );
    assert!(!remaining.contains_key(&first_id));
    assert!(remaining.contains_key(&second_id));
    assert!(remaining.contains_key(&third_id));
    drop(remaining);
    drop(second);
    drop(third);
}

#[tokio::test]
async fn the_host_router_cache_is_shared_cleared_before_unique_access_and_rebuilt() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use axum::http::header::HOST;
    use tower::ServiceExt as _;

    let (_directory, mut hosting, _space) = deployment_with_space("router-cache").await;
    let idle = Arc::strong_count(&hosting);
    let first = hosting.router();
    let cached = Arc::strong_count(&hosting);
    assert!(
        cached > idle,
        "the cached router holds its handler Arcs to the runtime"
    );
    let second = hosting.router();
    assert_eq!(
        Arc::strong_count(&hosting),
        cached,
        "a cache hit shares the built router instead of building another"
    );
    drop(first);
    drop(second);

    // Both test helpers take unique access; each clears the cache first so
    // the router's Arc<Self> cannot make Arc::get_mut fail.
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        assert!(runtime.host_router.read().unwrap().is_none());
    });
    assert_eq!(Arc::strong_count(&hosting), idle);
    let rebuilt = hosting.router();
    assert!(
        Arc::strong_count(&hosting) > idle,
        "a rebuilt router holds its handler Arcs again"
    );
    drop(rebuilt);
    crate::runtime::with_control_plane_mut(&mut hosting, |_cp| {});
    assert_eq!(Arc::strong_count(&hosting), idle);

    // The rebuilt router serves the same route as a fresh one.
    let mut request = Request::builder()
        .method(axum::http::Method::GET)
        .uri("/healthz")
        .header(HOST, "localhost")
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let response = hosting.router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Shutdown clears the cache and stops a racing request from repopulating it.
    hosting.clear_host_router();
    assert_eq!(Arc::strong_count(&hosting), idle);
    hosting.cp.begin_shutdown();
    let _shutdown_router = hosting.router();
    assert!(
        hosting.host_router.read().unwrap().is_none(),
        "a request racing shutdown must not recreate the cached router"
    );
}
