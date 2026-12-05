//! PostgreSQL offline Space access for Hosting.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use sqlx::PgPool;

use crate::identity::postgres::PostgresIdentity;
use crate::postgres::space_query_scalar;
use crate::store::Store;
use crate::store::postgres::{purge, read_projection};

use super::{OfflineDirectory, SpaceBackend, SpaceBackendError};

/// Reads and maintains cold Spaces in the shared PostgreSQL database.
pub(crate) struct PgSpaceBackend {
    pool: PgPool,
    control_pool: PgPool,
    cluster_node: Option<Arc<crate::postgres::cluster::ClusterNode>>,
}

impl PgSpaceBackend {
    pub(crate) fn new(
        pool: PgPool,
        control_pool: PgPool,
        cluster_node: Option<Arc<crate::postgres::cluster::ClusterNode>>,
    ) -> Self {
        Self {
            pool,
            control_pool,
            cluster_node,
        }
    }
}

impl SpaceBackend for PgSpaceBackend {
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let exists: bool =
                space_query_scalar(space_id, "SELECT EXISTS(SELECT 1 FROM space_cursors)")
                    .fetch_one(&pool)
                    .await
                    .map_err(crate::store::StoreError::Database)?;
            Ok(exists)
        })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let state = read_projection(&pool, space_id).await?;
            let roles: Vec<(Id, Role)> = state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect();
            let identity = PostgresIdentity::open_read_only(pool, space_id);
            let accounts: HashMap<String, Id> = identity
                .delegated_accounts(crate::server::DELEGATED_ISSUER)
                .await?;
            Ok(OfflineDirectory { roles, accounts })
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let pool = self.pool.clone();
        let control_pool = self.control_pool.clone();
        let cluster_node = self.cluster_node.clone();
        Box::pin(async move {
            let Some(cluster_node) = cluster_node else {
                return Err(SpaceBackendError::DirectoryUnavailable);
            };
            let store =
                Store::open_postgres_with_node(pool, control_pool, space_id, Some(cluster_node))
                    .await?;
            let invalidated = store.invalidate_restored_credentials().await;
            let closed = store.close().await;
            invalidated?;
            closed?;
            Ok(())
        })
    }

    fn purge(&self, space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            purge(&pool, space_id).await?;
            Ok(())
        })
    }
}
