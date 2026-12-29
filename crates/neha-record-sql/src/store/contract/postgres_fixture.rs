use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;
use tempfile::tempdir;

use super::{ContractFixture, ContractStores, RebuildMode, append_keyset_scope};
use crate::postgres::{test_pool_shared, test_pool_shared_space};
use crate::store::postgres::PostgresStore;
use crate::store::{AppendRequest, Store};

pub(super) struct PostgresFixture;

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
        ContractStores {
            _directory: directory,
            store,
            rebuild: super::RebuildMode::PostgresOffline {
                pool: (**pool).clone(),
                space_id,
            },
        }
    }
}

impl ContractFixture for PostgresFixture {
    const POSTGRES: bool = true;

    fn skip_reason() -> Option<&'static str> {
        if crate::postgres::test_database_url().is_none() {
            Some("NEHA_TEST_DATABASE_URL is not set")
        } else {
            None
        }
    }

    async fn open() -> ContractStores {
        let url = crate::postgres::test_database_url().unwrap();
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
        let url = crate::postgres::test_database_url().unwrap();
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let first = Self::open_in_pool(&pool).await;
        let second = Self::open_in_pool(&pool).await;
        (first, second)
    }
}

static PG_CONTRACT_LOCK: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

/// Forced Row-Level Security hides every File row until a transaction sets a
/// Space scope; a scoped store operation sees only its Space's rows.
#[tokio::test]
async fn postgres_total_file_bytes_rls_hides_rows_without_a_space_scope() {
    use sqlx::Row as _;

    if let Some(reason) = PostgresFixture::skip_reason() {
        eprintln!("skipping PostgreSQL RLS contract: {reason}");
        return;
    }
    let fixture = PostgresFixture::open().await;
    let owner = Id::new();
    let chat = Id::new();
    append_keyset_scope(&fixture, owner, Id::new(), Id::new(), chat, Id::new()).await;
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "total-file-bytes:rls",
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({
                    "file": Id::new(),
                    "chat": chat,
                    "name": "rls.txt",
                    "media_type": "text/plain",
                    "size": 7,
                    "sha256": "d".repeat(64),
                }),
            )],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(fixture.store.total_file_bytes().await.unwrap(), 7);

    let RebuildMode::PostgresOffline { pool, .. } = &fixture.rebuild else {
        unreachable!("the PostgreSQL fixture owns its pool");
    };
    let row = sqlx::query("SELECT COUNT(*) AS count FROM files")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        row.get::<i64, _>("count"),
        0,
        "forced RLS hides every File row until the transaction sets a Space scope"
    );
}
