use std::sync::Arc;

use tempfile::tempdir;

use crate::store::sqlite::SqliteStore;
use crate::store::{RecordBackend, Store};

use super::{ContractFixture, ContractStores};

pub(super) struct SqliteFixture;

impl ContractFixture for SqliteFixture {
    async fn open() -> ContractStores {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("space.db");
        let record: Arc<dyn RecordBackend> = Arc::new(SqliteStore::open(&db_path).await.unwrap());
        let store = Arc::new(Store::from_backend(record));
        ContractStores {
            _directory: directory,
            store,
            rebuild: super::RebuildMode::Runtime,
        }
    }

    async fn open_pair() -> (ContractStores, ContractStores) {
        (Self::open().await, Self::open().await)
    }
}
