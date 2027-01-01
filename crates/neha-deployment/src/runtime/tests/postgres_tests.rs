//! PostgreSQL drain, fencing, rejoin, and lifecycle tests.

use super::*;
use crate::runtime::cluster::ClusterRejoin;
use neha_space::home::Home;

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
            crate::runtime::cluster::wake_status_is_transient(status),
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
            !crate::runtime::cluster::wake_status_is_transient(status),
            "{status} must surface instead of waiting out the provision deadline"
        );
    }
}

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
        .cluster_round(
            false,
            &mut crate::runtime::cluster::ClusterRejoin::default(),
        )
        .await
        .unwrap();
    assert!(!hosting.opening.lock().await.contains_key(&space.id));
    assert!(runtime.is_closed());
    assert_eq!(runtime.background_tasks_running_for_test(), 0);
    drop(directory);
}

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
async fn drain_and_passivation_release_the_lease_and_remove_the_runtime() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL drain test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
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

#[tokio::test]
async fn fencing_clears_an_in_flight_opening_without_waiting_for_it() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL opening-fence test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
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

    let mut rejoin = crate::runtime::cluster::ClusterRejoin::default();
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

async fn postgres_hosting() -> Option<(tempfile::TempDir, Arc<Hosting>, Arc<sqlx::postgres::PgPool>)>
{
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Hosting test: NEHA_TEST_DATABASE_URL is not set");
        return None;
    };
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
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
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a fatal projection cancels the Space's tracked tasks");

    hosting
        .cluster_round(true, &mut crate::runtime::cluster::ClusterRejoin::default())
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
        .cluster_round(
            false,
            &mut crate::runtime::cluster::ClusterRejoin::default(),
        )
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
        .cluster_round(
            false,
            &mut crate::runtime::cluster::ClusterRejoin::default(),
        )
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
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
        runtime
            .placement
            .set_cluster_test_pool((*pool).clone(), control.clone());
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
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
        runtime
            .placement
            .set_cluster_test_pool((*pool).clone(), control.clone());
    });
    let pause = hosting.pause_before_publish_for_test(space.id);
    let opener = tokio::spawn({
        let hosting = Arc::clone(&hosting);
        async move { hosting.open_runtime("racing").await }
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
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

    pause.release();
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
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&node));
        runtime
            .placement
            .set_cluster_test_pool((*pool).clone(), control.clone());
    });
    let pause = hosting.pause_before_recovery_for_test(space.id);
    let opener = tokio::spawn({
        let hosting = Arc::clone(&hosting);
        async move { hosting.open_runtime("captured-fence").await }
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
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
    pause.release();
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
        elapsed < crate::runtime::cluster::backend::FENCED_UNLOAD_TIMEOUT,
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

#[tokio::test]
async fn shutdown_after_a_fatal_cluster_task_does_not_repoll_the_consumed_handle() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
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
    assert!(
        next.is_draining(),
        "shutdown marks the rejoining identity draining before leaving"
    );
    let remaining: Option<bool> =
        sqlx::query_scalar("SELECT draining FROM cluster_nodes WHERE pod_id = $1")
            .bind(next_pod_id)
            .fetch_optional(pool.as_ref())
            .await
            .unwrap();
    assert_eq!(
        remaining, None,
        "shutdown removes the cluster membership row after every tail stops"
    );

    // `finish_cluster_task` still persists the draining marker before
    // `leave_cluster_node` removes the row.
    let marker = neha_record_sql::postgres::cluster::ClusterNode::start(
        neha_record_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap(),
        "127.0.0.1:7339".to_owned(),
        "default",
    )
    .await
    .unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::All, Arc::clone(&marker));
    });
    let done = tokio::spawn(async {});
    while !done.is_finished() {
        tokio::task::yield_now().await;
    }
    hosting.finish_cluster_task(done).await;
    let draining: bool = sqlx::query_scalar("SELECT draining FROM cluster_nodes WHERE pod_id = $1")
        .bind(marker.pod_id())
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert!(
        draining,
        "finish_cluster_task persists the rejoin identity's draining marker"
    );
    hosting.leave_cluster_node().await;
    let remaining: Option<bool> =
        sqlx::query_scalar("SELECT draining FROM cluster_nodes WHERE pod_id = $1")
            .bind(marker.pod_id())
            .fetch_optional(pool.as_ref())
            .await
            .unwrap();
    assert_eq!(remaining, None, "leave removes the drained membership row");
    drop(marker);
    drop(hosting);
    drop(old);
    drop(next);
}

#[tokio::test]
async fn cluster_shutdown_exits_cluster_task_promptly_without_waiting_for_grace() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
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
    tokio::time::advance(crate::runtime::cluster::backend::FENCED_UNLOAD_TIMEOUT).await;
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
            tokio::time::sleep(Duration::from_millis(5)).await;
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
async fn leaving_a_cluster_node_removes_only_its_row_without_waiting_for_the_ttl() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL cluster leave test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let leaving = neha_record_sql::postgres::cluster::ClusterNode::start(
        control.clone(),
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let staying = neha_record_sql::postgres::cluster::ClusterNode::start(
        control,
        "127.0.0.1:7338".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    assert_eq!(
        crate::postgres::migrate_schema::any_active_nodes(&mut connection)
            .await
            .unwrap(),
        2
    );

    leaving.leave().await.unwrap();
    assert_eq!(
        crate::postgres::migrate_schema::any_active_nodes(&mut connection)
            .await
            .unwrap(),
        1,
        "the departed Pod's row is gone immediately, without waiting for the lease TTL"
    );
    let rows: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT pod_id FROM cluster_nodes")
        .fetch_all(&mut *connection)
        .await
        .unwrap();
    assert_eq!(rows, vec![staying.pod_id()]);

    staying.leave().await.unwrap();
    assert_eq!(
        crate::postgres::migrate_schema::any_active_nodes(&mut connection)
            .await
            .unwrap(),
        0,
        "no active node remains once the last Pod leaves"
    );
    drop(connection);
    drop(leaving);
    drop(staying);
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}
