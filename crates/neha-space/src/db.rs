//! Compatibility facade for the shared SQL execution layer in [`neha_sql::db`]
//! and the fenced transaction constructors in `neha-record-sql`.
//!
//! The dialect-aware query builder, row/executor/transaction wrappers, and the
//! low-level Space-scoped PostgreSQL transaction constructors live in
//! `neha-sql`; the Record SQL crate owns the lease-fenced constructors.

pub use neha_sql::db::*;

#[cfg(feature = "postgres")]
use neha::id::Id;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;
#[cfg(feature = "postgres")]
use crate::store_error::StoreError;

/// Starts a fenced, Space-scoped PostgreSQL transaction.
#[cfg(feature = "postgres")]
pub(crate) async fn begin_space_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<DbTx, StoreError> {
    neha_record_sql::db::begin_space_fenced(pool, space_id, lease)
        .await
        .map_err(StoreError::from)
}
