//! PostgreSQL offline Space access for Hosting.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use sqlx::PgPool;
use sqlx::Row;

use crate::identity::Identity;
use crate::identity::postgres::PostgresIdentity;
use crate::postgres::cluster::ClusterNode;
use crate::postgres::{space_query, space_query_scalar, space_semaphore};
use crate::store::postgres::{purge, read_projection};
use crate::store::{ProjectedStore, Store};
use neha::record::{Author, EventDraft, EventKind};

use super::{OfflineDirectory, SpaceBackend, SpaceBackendError};

/// Reads and maintains cold Spaces in the shared PostgreSQL database.
pub(crate) struct PgSpaceBackend {
    pool: PgPool,
    control_pool: PgPool,
}

impl PgSpaceBackend {
    pub(crate) fn new(pool: PgPool, control_pool: PgPool) -> Self {
        Self { pool, control_pool }
    }
}

impl PgSpaceBackend {
    /// Provisions the cold Record through a temporary, non-routable membership.
    async fn provision_cold_inner(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
    ) -> Result<(), SpaceBackendError> {
        let node =
            ClusterNode::start_without_override(self.control_pool.clone(), String::new()).await?;
        let mut store: Option<Arc<ProjectedStore>> = None;
        let result = async {
            let opened = Store::open_postgres_with_node(
                self.pool.clone(),
                self.control_pool.clone(),
                space_id,
                Some(node.clone()),
            )
            .await?;
            let opened = ProjectedStore::open(Arc::new(opened)).await?;
            store = Some(Arc::clone(&opened));
            let lease = opened
                .space_lease()
                .expect("a PostgreSQL Store holds a lease");
            let identity =
                Identity::open_postgres_fenced(self.pool.clone(), space_id, lease).await?;
            let account = identity
                .create_delegated_account(
                    crate::server::DELEGATED_ISSUER,
                    subject,
                    display_name,
                    Role::Owner,
                )
                .await?;
            let joined = EventDraft::new(
                EventKind::UserJoined,
                Author::User(account.id),
                serde_json::json!({
                    "display_name": account.display_name,
                    "is_admin": account.is_admin,
                }),
            );
            opened
                .append(crate::store::AppendRequest::new(
                    Id::new(),
                    format!("join:{}", account.id),
                    vec![joined],
                ))
                .await?;
            Ok::<(), SpaceBackendError>(())
        }
        .await;
        if let Some(opened) = store {
            let _ = opened.checkpoint().await;
        }
        let _ = node.drain().await;
        let _ = sqlx::query("DELETE FROM cluster_nodes WHERE pod_id=$1")
            .bind(node.pod_id())
            .execute(&self.pool)
            .await
            .map_err(crate::store::StoreError::Database);
        result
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

    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<crate::commands::plane::DepartureImpact, SpaceBackendError>>
    {
        let pool = self.pool.clone();
        let subject = subject.to_owned();
        Box::pin(async move {
            let state = read_projection(&pool, space_id).await?;
            let identity = PostgresIdentity::open_read_only(pool, space_id);
            let Some(account) = identity
                .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(crate::commands::plane::DepartureImpact::default());
            };
            Ok(crate::commands::plane::DepartureImpact::for_state(
                &state, account.id,
            ))
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let _permit = space_semaphore(space_id)
                .clone()
                .acquire_owned()
                .await
                .unwrap();
            let mut transaction = pool.begin().await?;
            let lease = space_query(
                space_id,
                "SELECT fencing_token, owner_pod_id, \
                 EXISTS(SELECT 1 FROM cluster_nodes owner \
                       WHERE owner.pod_id = space_leases.owner_pod_id \
                         AND owner.last_heartbeat >= now() - interval '15 seconds') AS live \
                 FROM space_leases FOR UPDATE OF space_leases",
            )
            .fetch_optional(&mut *transaction)
            .await?;
            let epoch: i64 = if let Some(lease) = lease {
                let live: bool = lease.try_get("live")?;
                if live {
                    return Err(crate::store::StoreError::AlreadyOwned.into());
                }
                space_query_scalar(
                    space_id,
                    "UPDATE space_leases SET owner_id = NULL, owner_pod_id = NULL, \
                     heartbeat_at = NULL, draining = true, \
                     fencing_token = fencing_token + 1 \
                     RETURNING fencing_token",
                )
                .fetch_one(&mut *transaction)
                .await?
            } else {
                space_query_scalar(
                    space_id,
                    "INSERT INTO space_leases (fencing_token, draining) \
                     VALUES (1, true) RETURNING fencing_token",
                )
                .fetch_one(&mut *transaction)
                .await?
            };
            crate::postgres::cluster::record_worker_cleanup_in(
                &mut transaction,
                space_id,
                u64::try_from(epoch).unwrap_or(0),
                true,
            )
            .await?;
            crate::store::postgres::PostgresStore::invalidate_restored_credentials_in(
                &mut transaction,
                space_id,
            )
            .await?;
            transaction.commit().await?;
            Ok(u64::try_from(epoch).unwrap_or(0))
        })
    }

    fn purge(&self, space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            purge(&pool, space_id).await?;
            Ok(())
        })
    }

    fn provision_cold(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let subject = subject.to_owned();
        let display_name = display_name.to_owned();
        let this = Self {
            pool: self.pool.clone(),
            control_pool: self.control_pool.clone(),
        };
        Box::pin(async move {
            this.provision_cold_inner(space_id, &subject, &display_name)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AppendRequest;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn postgres_cold_reads_tolerate_concurrent_appends() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let owner = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "cold-read:owner".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    serde_json::json!({"display_name":"Owner","is_admin":true}),
                )],
            ))
            .await
            .unwrap();
        let backend = PgSpaceBackend::new((*pool).clone(), control_pool);
        let writer = {
            let projected = projected.clone();
            tokio::spawn(async move {
                for batch in 0..20 {
                    let drafts = (0..25)
                        .map(|index| {
                            let user = Id::new();
                            EventDraft::new(
                                EventKind::UserJoined,
                                Author::User(user),
                                serde_json::json!({
                                    "display_name":format!("Cold {batch}-{index}"),
                                    "is_admin":false,
                                }),
                            )
                        })
                        .collect();
                    projected
                        .append(AppendRequest::new(
                            Id::new(),
                            format!("cold-read:batch:{batch}"),
                            drafts,
                        ))
                        .await
                        .unwrap();
                }
            })
        };
        for _ in 0..100 {
            backend.read_directory(space).await.unwrap();
            backend
                .departure_impact(space, "missing-subject")
                .await
                .unwrap();
        }
        writer.await.unwrap();
        let directory = backend.read_directory(space).await.unwrap();
        assert_eq!(directory.roles.len(), 501);
        drop(projected);
        Arc::try_unwrap(record)
            .ok()
            .expect("the record is no longer shared")
            .close()
            .await
            .unwrap();
    }
}
