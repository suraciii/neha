//! Real PostgreSQL 17 Gateway role isolation tests across Space and Host tables.

use neha::id::Id;
use neha_deployment::test_support::postgres as pg_test;
use neha_record_sql::postgres::drop_test_schema;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_role_reads_every_lease_but_cannot_read_space_events() {
    let Some(url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL Gateway role test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let mut connection = sqlx::postgres::PgConnection::connect(&url).await.unwrap();
    let mut setup = connection.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(neha_sql::advisory_locks::TEST_GATEWAY_ROLE_LOCK)
        .execute(&mut *setup)
        .await
        .unwrap();
    sqlx::query(
        "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN \
         CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway'; \
         END IF; \
         END $$",
    )
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();
    drop(connection);

    let (pool, schema) = pg_test::test_pool(&url).await.unwrap();
    let admin = pg_test::test_admin_pool(&url, &schema).await.unwrap();
    let spaces = [Id::new(), Id::new()];
    for space in spaces {
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("INSERT INTO space_leases (space_id) VALUES ($1)")
            .bind(space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
    for (space, address, status, deleted_at) in [
        (spaces[0], "disabled", "disabled", None),
        (spaces[1], "deleted", "active", Some(1_i64)),
    ] {
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at) \
             VALUES ($1, $2, $2, 'owner', $3, 0, $4)",
        )
        .bind(space.to_string())
        .bind(address)
        .bind(status)
        .bind(deleted_at)
        .execute(&admin)
        .await
        .unwrap();
    }
    let options = url
        .parse::<PgConnectOptions>()
        .unwrap()
        .username("neha_gateway")
        .password("neha_gateway")
        .options([("search_path", format!("{schema},public"))]);
    let gateway = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    let leases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
        .fetch_one(&gateway)
        .await
        .unwrap();
    assert_eq!(leases, 2, "the SELECT policy crosses Space scopes");
    let reads_events: bool =
        sqlx::query_scalar("SELECT has_table_privilege(current_user, 'events', 'SELECT')")
            .fetch_one(&gateway)
            .await
            .unwrap();
    assert!(!reads_events);
    assert!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM events")
            .fetch_one(&gateway)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE space_leases SET draining = true")
            .execute(&gateway)
            .await
            .is_err()
    );
    let mut gateway_url = reqwest::Url::parse(&url).unwrap();
    gateway_url.set_username("neha_gateway").unwrap();
    gateway_url.set_password(Some("neha_gateway")).unwrap();
    gateway_url
        .query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema},public"));
    let directory = neha_gateway::PostgresDirectory::connect(gateway_url.as_str())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO cluster_nodes(pod_id,pod_addr,last_heartbeat,draining) \
         VALUES ($1,'0.0.0.0:7337',now(),false)",
    )
    .bind(uuid::Uuid::new_v4())
    .execute(&admin)
    .await
    .unwrap();
    let nodes = neha_gateway::ClusterDirectory::nodes_snapshot(&directory)
        .await
        .unwrap();
    assert!(
        nodes.is_empty(),
        "an unspecified Pod address is not routable"
    );
    for address in ["disabled", "deleted"] {
        assert!(
            neha_gateway::ClusterDirectory::lookup_space_by_address(&directory, address)
                .await
                .unwrap()
                .is_none(),
            "public routing must not find the {address} Space"
        );
    }
    for space in spaces {
        let placement = neha_gateway::ClusterDirectory::lookup_space_by_id(&directory, space)
            .await
            .unwrap()
            .expect("internal control must still find the Space");
        assert!(!placement.active);
    }
    drop(directory);
    gateway.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&url, &schema).await.unwrap();
}
