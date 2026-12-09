use std::sync::Arc;

use tempfile::tempdir;

use crate::home::Home;
use crate::hosting::HostStore;
use crate::hosting::store::HostBackendInternal;
use crate::identity::sqlite::SqliteIdentity;
use crate::identity::{Identity, IdentityBackendInternal};
use crate::store::sqlite::SqliteStore;
use crate::store::{RecordBackend, Store};

use super::{ContractFixture, ContractStores};

pub(super) struct SqliteFixture;

impl ContractFixture for SqliteFixture {
    async fn open() -> ContractStores {
        let directory = tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let record: Arc<dyn RecordBackend> = Arc::new(SqliteStore::open(&home).await.unwrap());
        let store = Arc::new(Store::from_backend(record, Some(home.db_path())));
        let identity_backend: Arc<dyn IdentityBackendInternal> =
            Arc::new(SqliteIdentity::open(&home).await.unwrap());
        let identity = Arc::new(Identity::from_backend(identity_backend));
        let host_backend: Arc<dyn HostBackendInternal> = Arc::new(
            crate::hosting::store::sqlite::SqliteHostStore::open(directory.path())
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

    async fn open_pair() -> (ContractStores, ContractStores) {
        (Self::open().await, Self::open().await)
    }
}
