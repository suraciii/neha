//! The database-specific runtime handles one open Space carries.
//!
//! A SQLite Space has no Pod membership and exports from its own home. A
//! PostgreSQL Space carries the Pod membership that fences it and the pool its
//! streaming export reads.

use std::path::Path;
use std::sync::Arc;

use neha::id::Id;
use neha_blob::blobs::Blobs;
use neha_record_sql::store::StoreError;

use crate::home::Home;
use crate::transfer::export::PreparedExport;
use crate::transfer::{OwnedBlobSource, SpaceExportMeta, TransferError, prepare_sqlite_export};

/// The backend handles an open Space keeps for its cluster lifecycle and exports.
#[derive(Default)]
pub(crate) struct Backend {
    /// The Pod membership recovered from the PostgreSQL backend, if any.
    #[cfg(feature = "postgres")]
    pub(crate) cluster_node: Option<Arc<neha_record_sql::postgres::cluster::ClusterNode>>,
    /// The PostgreSQL business pool this Space records in, when any.
    #[cfg(feature = "postgres")]
    pub(crate) pg_pool: Option<neha_record_sql::db::PgPool>,
}

impl Backend {
    /// Returns whether this Space's Pod membership self-fenced.
    pub(crate) fn is_fenced(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.cluster_node
                .as_ref()
                .is_some_and(|node| node.is_fenced())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Persists this Pod's draining marker before shutdown releases any Space.
    pub(crate) async fn drain(&self) -> Result<(), StoreError> {
        #[cfg(feature = "postgres")]
        if let Some(node) = &self.cluster_node {
            node.drain().await.map_err(StoreError::from)?;
        }
        Ok(())
    }

    /// Prepares one export snapshot and the blob source its archive reads.
    pub(crate) async fn prepare_export(
        &self,
        home: &Home,
        space_id: Id,
        meta: &SpaceExportMeta,
        staging_parent: &Path,
        blobs: &Arc<Blobs>,
    ) -> (Result<PreparedExport, TransferError>, OwnedBlobSource) {
        #[cfg(feature = "postgres")]
        if let Some(pool) = &self.pg_pool {
            let prepared = crate::transfer::export::postgres::prepare_postgres_export(
                pool,
                space_id,
                meta,
                staging_parent,
            )
            .await;
            return (prepared, OwnedBlobSource::Store(Arc::clone(blobs)));
        }
        let _ = (space_id, blobs);
        let prepared = prepare_sqlite_export(&home.db_path(), meta, staging_parent).await;
        (
            prepared,
            OwnedBlobSource::Local {
                root: home.blobs_dir(),
            },
        )
    }
}
