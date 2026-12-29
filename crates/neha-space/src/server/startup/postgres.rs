//! PostgreSQL startup seams and tests.

use std::sync::Arc;

use neha_record::ownership::OwnershipGuard;
use neha_record_sql::store::{ProjectedStore, Store};

use crate::identity::Identity;
use crate::server::backend::Backend;

/// The Record, ownership proof, and backend handles opened for one Space.
pub(super) struct OpenedSpace {
    pub(super) store: Arc<ProjectedStore>,
    pub(super) record: Store,
    pub(super) identity: Identity,
    pub(super) ownership: Arc<dyn OwnershipGuard>,
    pub(super) backend: Backend,
}

#[cfg(feature = "test-support")]
pub(super) static FAIL_NEXT_OPEN: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(feature = "test-support")]
mod fixtures {
    use std::sync::Arc;

    use neha::id::Id;
    use neha_net::proxy::ProxyConfig;

    use crate::config::{DeploymentMode, DeploymentPolicy, WorkerPlan};
    use crate::home::Home;
    use crate::server::{DelegatedSpaceOptions, ServerError, SpaceOptions, SpaceServer};

    impl SpaceServer {
        /// Fails the next activation of this Space.
        pub(crate) fn fail_next_open_for_test(space_id: Id) {
            super::FAIL_NEXT_OPEN
                .lock()
                .expect("activation failure injection")
                .insert(space_id);
        }

        /// Opens one independently owned PostgreSQL Space for multi-runtime tests.
        pub(crate) async fn open_postgres_for_test(
            home: Home,
            pool: neha_record_sql::db::PgPool,
            control_pool: neha_record_sql::db::PgPool,
            space_id: Id,
        ) -> Result<Self, ServerError> {
            Self::open_postgres_for_test_with_clock(
                home,
                pool,
                control_pool,
                space_id,
                Arc::new(crate::clock::SystemClock),
            )
            .await
        }

        /// Opens a PostgreSQL test runtime with an injected expiry clock.
        pub(crate) async fn open_postgres_for_test_with_clock(
            home: Home,
            pool: neha_record_sql::db::PgPool,
            control_pool: neha_record_sql::db::PgPool,
            space_id: Id,
            clock: Arc<dyn neha_record::clock::Clock>,
        ) -> Result<Self, ServerError> {
            let proxy = ProxyConfig::local_for_test();
            let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
                .await
                .map_err(|error| ServerError::Postgres(error.to_string()))?;
            let pools = Arc::new(neha_record_sql::postgres::PgPools {
                business: Arc::new(pool),
                control: Arc::new(control_pool),
                heartbeat: Arc::new(heartbeat),
            });
            let mut options = SpaceOptions::new(home, WorkerPlan::LocalOnly, proxy.clone());
            options.clock = clock;
            options.delegated = Some(DelegatedSpaceOptions {
                authority: Arc::new(crate::server::test_support::TestSessionAuthority),
                directory: Arc::new(crate::server::test_support::TestSpaceDirectory),
                space_id: Some(space_id.to_string()),
                policy: Self::local_test_policy(proxy.deployment()),
                cluster_node: None,
                database: Some(neha_record_sql::postgres::Database::Postgres(pools)),
                space_id_override: Some(space_id),
                storage: None,
                shared: None,
                models: None,
                deployment_plugins: None,
                deployment_flags: None,
                hosted_compute: None,
            });
            Self::open_with(options).await
        }

        /// The single-Space policy a test-only PostgreSQL open runs under.
        fn local_test_policy(deployment: DeploymentMode) -> DeploymentPolicy {
            DeploymentPolicy::resolve(deployment, false, None, false, false, Some(1))
                .expect("a single-origin policy needs no domain")
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::StatusCode;
    use neha::id::Id;

    use crate::home::Home;
    use crate::server::SpaceServer;

    use super::super::ready;

    #[tokio::test]
    async fn postgres_the_command_plane_and_projected_store_share_one_state() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        let control = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let space = Id::new();
        let server = Arc::new(
            SpaceServer::open_postgres_for_test(
                Home::open(directory.path().join(space.to_string())).unwrap(),
                (*pool).clone(),
                control,
                space,
            )
            .await
            .unwrap(),
        );

        assert!(Arc::ptr_eq(&server.store, &server.plane.store));
        assert!(server.store.shared_state().ptr_eq(&server.state));
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
        drop(server);
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    mod cluster_fencing_ready_tests {
        use super::*;

        #[tokio::test]
        async fn ready_reports_503_while_the_cluster_node_is_fenced() {
            let Some(url) = neha_record_sql::postgres::test_database_url() else {
                eprintln!(
                    "skipping PostgreSQL ready fencing test: NEHA_TEST_DATABASE_URL is not set"
                );
                return;
            };
            let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
            let control = neha_record_sql::postgres::control_pool_from(&pool)
                .await
                .unwrap();
            let directory = tempfile::tempdir().unwrap();
            let space = Id::new();
            let home = crate::home::Home::open(directory.path().join("space")).unwrap();
            let server = Arc::new(
                crate::server::test_support::open_postgres(home, (*pool).clone(), control, space)
                    .await
                    .unwrap(),
            );
            assert_eq!(
                ready(State(Arc::clone(&server))).await.status(),
                StatusCode::OK
            );
            server
                .backend
                .cluster_node
                .as_ref()
                .expect("a PostgreSQL Space has a Pod membership")
                .expire_watchdog_for_test();
            assert_eq!(
                ready(State(Arc::clone(&server))).await.status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            drop(server);
            pool.close().await;
            neha_record_sql::postgres::drop_test_schema(&url, &schema)
                .await
                .unwrap();
        }
    }
}
