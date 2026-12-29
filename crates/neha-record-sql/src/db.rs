//! Fenced transactional PostgreSQL entry points for the Record SQL backends.
//!
//! The dialect-aware query builder, row/executor/transaction wrappers, and the
//! low-level Space-scoped PostgreSQL transaction constructors live in
//! [`neha_sql::db`]. This module re-exports them and adds the write transaction
//! constructors coupled to a `SpaceLease` and the SQL error type.

pub use neha_sql::db::*;

#[cfg(feature = "postgres")]
pub use crate::postgres::lease::{begin_fenced, begin_space_fenced};
