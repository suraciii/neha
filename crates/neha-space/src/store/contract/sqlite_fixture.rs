use std::sync::Arc;

use tempfile::tempdir;

use crate::home::Home;
use crate::identity::Identity;
use crate::store::sqlite::SqliteStore;
use crate::store::{RecordBackend, Store};

use super::{ContractFixture, ContractStores};

pub(super) struct SqliteFixture;

impl ContractFixture for SqliteFixture {
    async fn open() -> ContractStores {
        let directory = tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let record: Arc<dyn RecordBackend> =
            Arc::new(SqliteStore::open(&home.db_path()).await.unwrap());
        let store = Arc::new(Store::from_backend(record, Some(home.db_path())));
        let identity = Arc::new(Identity::open(&home).await.unwrap());
        ContractStores {
            _directory: directory,
            home,
            store,
            identity,
        }
    }

    async fn open_pair() -> (ContractStores, ContractStores) {
        (Self::open().await, Self::open().await)
    }
}
