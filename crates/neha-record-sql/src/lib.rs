//! The SQL implementation of the Record's persistence contracts.
//!
//! The SQLite and PostgreSQL stores, schema, projection and entity writers,
//! the [`store::Store`] handle, and the PostgreSQL lease/cluster support live
//! here. `neha-space` re-exports them and binds [`store::StoreDbPath`] for its
//! `Home` layout.

pub mod db;
pub mod entities;
#[cfg(feature = "postgres")]
mod ownership;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod projection;
pub mod schema;
pub mod store;
