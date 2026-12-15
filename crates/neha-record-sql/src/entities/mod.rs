//! The versioned `space_entities` write model.
//!
//! The pure DTOs, hydration, and mutation types live in `neha-record`; the
//! SQL writers stay with the Space's SQL backends.

#[cfg(feature = "postgres")]
pub mod postgres;
pub mod sqlite;
#[cfg(test)]
mod tests;

#[cfg(feature = "postgres")]
use neha::id::Id;

pub use neha_record::entities::*;

/// Writes coalesced entity mutations inside the caller's active transaction.
pub async fn write_entities(
    exec: &mut crate::db::DbExec<'_>,
    mutations: &[EntityMutation],
) -> Result<(), neha_record::store_error::StoreError> {
    if let Some(conn) = exec.sqlite_conn_mut() {
        return sqlite::write_entities(conn, mutations)
            .await
            .map_err(Into::into);
    }
    #[cfg(feature = "postgres")]
    if let Some((conn, space_id)) = exec.pg_conn_mut() {
        let space_id = space_id.and_then(Id::from_uuid).ok_or_else(|| {
            neha_record::store_error::StoreError::Corrupt(
                "PostgreSQL entity writes require a Space-scoped transaction".to_owned(),
            )
        })?;
        return postgres::write_entities(conn, space_id, mutations)
            .await
            .map_err(Into::into);
    }
    unreachable!("DbExec always holds either a SQLite or PostgreSQL connection")
}

#[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
pub use postgres::RUN_CHILDREN_DELETE_SQL;
