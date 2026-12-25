use std::sync::Arc;

use tempfile::tempdir;

use crate::home::Home;
use crate::identity::Identity;
use neha_record_sql::store::sqlite::{SqliteOpenOptions, SqliteStore};
use neha_record_sql::store::{RecordBackend, Store};

use super::{ContractFixture, ContractStores};

pub(super) struct SqliteFixture;

impl ContractFixture for SqliteFixture {
    async fn open() -> ContractStores {
        let directory = tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let record: Arc<dyn RecordBackend> = Arc::new(
            SqliteStore::open_with_options(
                &home.db_path(),
                None,
                SqliteOpenOptions::fast_for_test(),
            )
            .await
            .unwrap(),
        );
        let store = Arc::new(Store::from_backend(record));
        let identity = Arc::new(Identity::open_fast_for_test(&home).await.unwrap());
        ContractStores {
            _directory: directory,
            store,
            identity,
        }
    }

    async fn open_pair() -> (ContractStores, ContractStores) {
        (Self::open().await, Self::open().await)
    }
}
