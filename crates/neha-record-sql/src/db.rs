//! Fenced transactional PostgreSQL entry points for the Record SQL backends.
//!
//! The dialect-aware query builder, row/executor/transaction wrappers, and the
//! low-level Space-scoped PostgreSQL transaction constructors live in
//! [`neha_sql::db`]. This module re-exports them and adds the write transaction
//! constructors coupled to a `SpaceLease` and the SQL error type.

pub use neha_sql::db::*;

#[cfg(feature = "postgres")]
use neha::id::Id;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;
#[cfg(feature = "postgres")]
use crate::store::sql_error::SqlError;

/// Opens a fenced Space-scoped PostgreSQL write transaction.
///
/// Asserts local lease liveness, acquires the per-Space fairness permit,
/// verifies the lease row in `space_leases` `FOR SHARE`, and configures
/// `neha.space_id` once for the entire transaction when the lease belongs to
/// another Space.
#[cfg(feature = "postgres")]
pub async fn begin_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<ScopedPgTx, SqlError> {
    lease.assert_live()?;
    let permit = crate::postgres::space_semaphore(space_id)
        .acquire_owned()
        .await
        .map_err(|_| SqlError::Database(sqlx::Error::PoolClosed))?;
    let mut tx = pool.begin().await?;
    lease.assert_owner(&mut tx).await?;
    let uuid = *space_id.as_uuid();
    if lease.space_id() != space_id {
        set_space_config(&mut tx, uuid).await?;
    }
    Ok(ScopedPgTx::from_parts(tx, uuid, Some(permit)))
}

/// Starts a fenced, Space-scoped PostgreSQL transaction.
#[cfg(feature = "postgres")]
pub async fn begin_space_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<DbTx, SqlError> {
    Ok(DbTx::ScopedPostgres(
        begin_fenced(pool, space_id, lease).await?,
    ))
}
