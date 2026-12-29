use std::sync::Arc;

use neha::id::Id;
use tempfile::tempdir;

use crate::identity::Identity;
use neha_record_sql::postgres::{test_pool_shared, test_pool_shared_space};
use neha_record_sql::store::Store;
use neha_record_sql::store::postgres::PostgresStore;

use super::*;

static PG_CONTRACT_LOCK: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

struct PostgresFixture;

impl PostgresFixture {
    async fn open_in_pool(pool: &Arc<sqlx::PgPool>) -> ContractStores {
        let directory = tempdir().unwrap();
        let space_id = Id::new();
        let record = Arc::new(
            PostgresStore::open((**pool).clone(), space_id)
                .await
                .unwrap(),
        );
        let store = Arc::new(Store::from_postgres(record));
        let identity = Arc::new(
            Identity::open_postgres_fenced(
                (**pool).clone(),
                space_id,
                store.space_lease().expect("the Store holds its lease"),
            )
            .await
            .unwrap(),
        );
        ContractStores {
            _directory: directory,
            store,
            identity,
        }
    }
}

impl ContractFixture for PostgresFixture {
    fn skip_reason() -> Option<&'static str> {
        if neha_record_sql::postgres::test_database_url().is_none() {
            Some("NEHA_TEST_DATABASE_URL is not set")
        } else {
            None
        }
    }

    async fn open() -> ContractStores {
        let url = neha_record_sql::postgres::test_database_url().unwrap();
        let shared =
            std::env::var("NEHA_TEST_DATABASE_SHARED_SCHEMA").is_ok_and(|value| value == "1");
        let (pool, _schema) = if shared {
            let _open_lock = PG_CONTRACT_LOCK.lock().await;
            test_pool_shared(&url).await.unwrap()
        } else {
            test_pool_shared_space(&url).await.unwrap()
        };
        Self::open_in_pool(&pool).await
    }

    async fn open_pair() -> (ContractStores, ContractStores) {
        let url = neha_record_sql::postgres::test_database_url().unwrap();
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let first = Self::open_in_pool(&pool).await;
        let second = Self::open_in_pool(&pool).await;
        (first, second)
    }
}

contract_tests!(postgres, PostgresFixture);
