use std::sync::Arc;

use neha::id::Id;
use tempfile::tempdir;

use crate::home::Home;
use crate::hosting::HostStore;
use crate::hosting::store::HostBackendInternal;
use crate::identity::postgres::PostgresIdentity;
use crate::identity::{Identity, IdentityBackendInternal};
use crate::postgres::{pg_query, test_pool, test_pool_shared};
use crate::store::postgres::PostgresStore;
use crate::store::{RecordBackend, Store};

use super::{ContractFixture, ContractStores};

pub(super) struct PostgresFixture;

impl PostgresFixture {
    async fn open_in_pool(pool: &Arc<sqlx::PgPool>) -> ContractStores {
        let directory = tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let space_id = Id::new();
        let record: Arc<dyn RecordBackend> = Arc::new(
            PostgresStore::open((**pool).clone(), space_id)
                .await
                .unwrap(),
        );
        let store = Arc::new(Store::from_backend(record, None));
        let identity_backend: Arc<dyn IdentityBackendInternal> = Arc::new(
            PostgresIdentity::open_postgres_fenced(
                (**pool).clone(),
                space_id,
                store.space_lease().expect("the Store holds its lease"),
            )
            .await
            .unwrap(),
        );
        let identity = Arc::new(Identity::from_backend(identity_backend));
        let host_backend: Arc<dyn HostBackendInternal> = Arc::new(
            crate::hosting::store::postgres::PostgresHostStore::open_postgres((**pool).clone())
                .await
                .unwrap(),
        );
        let host = Arc::new(HostStore::from_backend(host_backend));
        ContractStores {
            _directory: directory,
            home,
            store,
            identity,
            host,
        }
    }
}

impl ContractFixture for PostgresFixture {
    fn skip_reason() -> Option<&'static str> {
        if std::env::var_os("NEHA_TEST_DATABASE_URL").is_none() {
            Some("NEHA_TEST_DATABASE_URL is not set")
        } else {
            None
        }
    }

    async fn open() -> ContractStores {
        let url = std::env::var("NEHA_TEST_DATABASE_URL").unwrap();
        let shared =
            std::env::var("NEHA_TEST_DATABASE_SHARED_SCHEMA").is_ok_and(|value| value == "1");
        let (pool, _schema) = if shared {
            let _open_lock = super::PG_CONTRACT_LOCK.lock().await;
            let (pool, _schema) = test_pool_shared(&url).await.unwrap();
            for table in [
                "host_accounts",
                "host_sessions",
                "host_spaces",
                "sealed_addresses",
                "space_sessions",
                "handoffs",
                "operator_tokens",
                "account_invitations",
                "email_codes",
                "space_members",
                "space_invitations",
            ] {
                pg_query(&format!("DELETE FROM {table}"))
                    .execute(&*pool)
                    .await
                    .unwrap();
            }
            (pool, _schema)
        } else {
            let (pool, schema) = test_pool(&url).await.unwrap();
            (pool, schema)
        };
        Self::open_in_pool(&pool).await
    }

    async fn open_pair() -> (ContractStores, ContractStores) {
        let url = std::env::var("NEHA_TEST_DATABASE_URL").unwrap();
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let first = Self::open_in_pool(&pool).await;
        let second = Self::open_in_pool(&pool).await;
        (first, second)
    }
}
