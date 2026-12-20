//! Fenced PostgreSQL transaction entry points for the Space layer.
//!
//! The dialect-aware query builder, row/executor/transaction wrappers, and the
//! low-level Space-scoped PostgreSQL transaction constructors live in
//! [`neha_sql::db`]; this module owns only the Space's lease-fenced
//! constructor.

#[cfg(feature = "postgres")]
use neha::id::Id;
#[cfg(feature = "postgres")]
use neha_sql::db::DbTx;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

#[cfg(feature = "postgres")]
use neha_record::store_error::StoreError;
#[cfg(feature = "postgres")]
use neha_record_sql::postgres::lease::SpaceLease;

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
