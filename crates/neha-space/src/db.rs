//! Compatibility facade for the shared SQL execution layer in [`neha_sql::db`].
//!
//! The dialect-aware query builder, row/executor/transaction wrappers, and the
//! low-level Space-scoped PostgreSQL transaction constructors live in
//! `neha-sql`. This module re-exports them under their historical
//! `neha_space::db` paths and keeps the Space-only fenced transaction
//! constructors, which couple a write transaction to a `SpaceLease` and its
//! `StoreError`.

pub use neha_sql::db::*;

#[cfg(feature = "postgres")]
use neha::id::Id;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;
#[cfg(feature = "postgres")]
use crate::store::StoreError;
#[cfg(feature = "postgres")]
use crate::store::sql_error::sql_error;

/// Opens a fenced Space-scoped PostgreSQL write transaction.
///
/// Asserts local lease liveness, acquires the per-Space fairness permit,
/// verifies the lease row in `space_leases` `FOR SHARE`, and configures
/// `neha.space_id` once for the entire transaction when the lease belongs to
/// another Space.
#[cfg(feature = "postgres")]
pub(crate) async fn begin_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<ScopedPgTx, StoreError> {
    lease.assert_live()?;
    let permit = crate::postgres::space_semaphore(space_id)
        .acquire_owned()
        .await
        .map_err(|_| StoreError::Database(sqlx::Error::PoolClosed.to_string()))?;
    let mut tx = pool.begin().await.map_err(sql_error)?;
    lease.assert_owner(&mut tx).await?;
    let uuid = *space_id.as_uuid();
    if lease.space_id() != space_id {
        set_space_config(&mut tx, uuid).await.map_err(sql_error)?;
    }
    Ok(ScopedPgTx::from_parts(tx, uuid, Some(permit)))
}

/// Starts a fenced, Space-scoped PostgreSQL transaction.
#[cfg(feature = "postgres")]
pub(crate) async fn begin_space_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<DbTx, StoreError> {
    Ok(DbTx::ScopedPostgres(
        begin_fenced(pool, space_id, lease).await?,
    ))
}
