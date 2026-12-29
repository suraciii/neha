//! PostgreSQL SingleOrigin transfer, refresh, and cold-create tests.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_offline_refresh_cannot_overwrite_a_cross_host_transfer() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL directory ordering test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::All,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "directory-ordering-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (_owner, _) = first
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let space_id = first.hosting.cp.default_space_id().await.unwrap().unwrap();
    let server = first.space_server_for_test(space_id).await.unwrap();
    let member = first
        .hosting
        .cp
        .store()
        .create_account(
            "member@example.com",
            "Member",
            "unused-password-hash",
            false,
            0,
        )
        .await
        .unwrap();
    first
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .unwrap();
    server
        .provision_delegated_member(&first.hosting.cp.subject(space_id, member.id), "Member")
        .await
        .unwrap();
    let owner_local = server.identity.owner_account().await.unwrap().unwrap();
    let member_local = server
        .identity
        .delegated_account(
            neha_space::server::DELEGATED_ISSUER,
            &first.hosting.cp.subject(space_id, member.id),
        )
        .await
        .unwrap()
        .unwrap();

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = Hosting::start_postgres_for_test(
        config(second_directory.path()),
        second_listener,
        neha_host::Role::All,
        (*pool).clone(),
        control,
        [1; 32],
        "directory-ordering-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();

    let (reached, release) =
        crate::runtime::test_support::pause_offline_directory_for_test(space_id);
    let refreshing = Arc::clone(&second.hosting);
    let refresh = tokio::spawn(async move { refreshing.sync_space_id(space_id).await });
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the second Host reads the old Record and reaches its write pause");

    let command = CommandCall::UserTransfer {
        user: member_local.id,
    };
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let transferring = Arc::clone(&server);
    let mut transfer = tokio::spawn(async move {
        neha_space::commands::execute(
            &neha_space::server::test_support::command_context(&transferring),
            &owner_local,
            &session,
            Id::new(),
            command,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if server
                .state
                .read()
                .unwrap()
                .users
                .get(&member_local.id)
                .is_some_and(|user| user.role.owns())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the transfer commits its Record Event");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut transfer)
            .await
            .is_err(),
        "the transfer must wait for the other Host's directory transaction"
    );
    release.notify_one();
    refresh
        .await
        .unwrap()
        .expect("the stale offline refresh completes");
    transfer
        .await
        .unwrap()
        .expect("the transfer reconciles after the stale refresh");

    let space = first
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(space.owner_account_id, member.id);
    let operators = first
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .unwrap()
        .into_iter()
        .filter(|account| account.is_operator)
        .map(|account| account.id)
        .collect::<Vec<_>>();
    assert_eq!(operators, [member.id]);

    drop(server);
    second.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_leave_reconciles_with_a_two_connection_business_pool() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL two-connection leave test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let pool = Arc::new(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap(),
    );
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::All,
        (*pool).clone(),
        control,
        [1; 32],
        "two-connection-leave-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = running.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    running
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let space_id = running
        .hosting
        .cp
        .default_space_id()
        .await
        .unwrap()
        .unwrap();
    let server = running.space_server_for_test(space_id).await.unwrap();
    let member = running
        .hosting
        .cp
        .store()
        .create_account(
            "member@example.com",
            "Member",
            "unused-password-hash",
            false,
            0,
        )
        .await
        .unwrap();
    running
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .unwrap();
    server
        .provision_delegated_member(&running.hosting.cp.subject(space_id, member.id), "Member")
        .await
        .unwrap();

    tokio::time::timeout(
        Duration::from_secs(5),
        running.hosting.leave_space(&member, space_id),
    )
    .await
    .expect("leave does not exhaust the two-connection PostgreSQL pool")
    .expect("leave reconciles and cleans up the Member");
    assert!(
        running
            .hosting
            .cp
            .store()
            .space_membership(space_id, member.id)
            .await
            .unwrap()
            .is_none()
    );
    drop(server);
    running.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_host_retry_finishes_a_reserved_default_without_opening_a_space() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Host recovery test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (reached, release) = first.hosting.pause_default_reservation_for_test();
    let setup_hosting = Arc::clone(&first.hosting);
    let setup = tokio::spawn(async move {
        setup_hosting
            .cp
            .setup_operator(
                &setup_token,
                Some("owner@example.com"),
                None,
                "Owner",
                "correct horse battery",
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the first Host committed the default-Space reservation");

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = Hosting::start_postgres_for_test(
        config(second_directory.path()),
        second_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control,
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("the second Host finishes cold bootstrap recovery");
    let space_id = second.hosting.cp.default_space_id().await.unwrap().unwrap();
    assert_eq!(
        second
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active
    );
    assert!(
        space.space_server_for_test(space_id).await.is_none(),
        "Host recovery must not open a Space runtime"
    );
    release.notify_one();
    setup
        .await
        .unwrap()
        .expect("the original Host setup retry is idempotent");
    second.shutdown().await;
    space.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_host_retry_after_the_cold_cursor_is_idempotent() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL cold-cursor recovery test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cold-cursor-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cold-cursor-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (reserved, resume) = first.hosting.pause_default_reservation_for_test();
    // Concurrent PostgreSQL suites can spend several seconds provisioning a
    // cold schema. Keep a bounded headroom and surface a setup failure instead
    // of waiting for the full timeout.
    let setup_timeout = Duration::from_secs(20);
    let setup_hosting = Arc::clone(&first.hosting);
    let mut setup = tokio::spawn(async move {
        setup_hosting
            .cp
            .setup_operator(
                &setup_token,
                Some("owner@example.com"),
                None,
                "Owner",
                "correct horse battery",
            )
            .await
    });
    let reserved = tokio::time::timeout(setup_timeout, reserved.notified());
    tokio::pin!(reserved);
    tokio::select! {
        result = &mut reserved => {
            result.expect("the default Space reservation commits");
        }
        result = &mut setup => {
            panic!("the Host setup ended before the default Space reservation: {result:?}");
        }
    }
    let space_id = first.hosting.cp.store().all_space_rows().await.unwrap()[0].id;
    let (provisioned, activate) =
        crate::runtime::test_support::pause_cold_provision_for_test(space_id);
    resume.notify_one();
    let provisioned = tokio::time::timeout(setup_timeout, provisioned.notified());
    tokio::pin!(provisioned);
    tokio::select! {
        result = &mut provisioned => {
            result.expect("the cold Record is provisioned");
        }
        result = &mut setup => {
            panic!("the Host setup ended before the cold Record was provisioned: {result:?}");
        }
    }
    assert!(
        first
            .hosting
            .cp
            .space_backend
            .directory_available(space_id)
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating
    );

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_pool = (*pool).clone();
    let second_control = control;
    let mut second = tokio::spawn(async move {
        Hosting::start_postgres_for_test(
            config(second_directory.path()),
            second_listener,
            neha_host::Role::Host,
            second_pool,
            second_control,
            [1; 32],
            "cold-cursor-recovery-secret",
            "127.0.0.1/32",
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut second)
            .await
            .is_err(),
        "the second Host waits for the cold provisioning lease"
    );
    activate.notify_one();
    setup
        .await
        .unwrap()
        .expect("the original Host activates its Record");
    let second = second
        .await
        .unwrap()
        .expect("the second Host retries idempotently");
    assert_eq!(
        second
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active
    );
    assert!(space.space_server_for_test(space_id).await.is_none());
    second.shutdown().await;
    space.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_concurrent_cold_creates_keep_the_control_pool_available() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL concurrent cold-create test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control,
        [1; 32],
        "concurrent-cold-create-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup_token =
        std::fs::read_to_string(running.hosting.cp.root().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let (owner, _) = running
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let first_hosting = Arc::clone(&running.hosting);
    let first_owner = owner.clone();
    let first = tokio::spawn(async move {
        first_hosting
            .create_space(&first_owner, "One", Some("one"))
            .await
    });
    let second_hosting = Arc::clone(&running.hosting);
    let second = tokio::spawn(async move {
        second_hosting
            .create_space(&owner, "Two", Some("two"))
            .await
    });
    let (one, two) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(first, second)
    })
    .await
    .expect("concurrent cold creates do not exhaust the control pool");
    let one = one.unwrap().expect("the first cold Space is created");
    let two = two.unwrap().expect("the second cold Space is created");
    assert_eq!(one.status, SpaceStatus::Active);
    assert_eq!(two.status, SpaceStatus::Active);
    assert!(
        running
            .hosting
            .cp
            .space_backend
            .directory_available(one.id)
            .await
            .unwrap()
    );
    assert!(
        running
            .hosting
            .cp
            .space_backend
            .directory_available(two.id)
            .await
            .unwrap()
    );
    running.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}
