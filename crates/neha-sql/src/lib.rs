//! Shared SQLite and PostgreSQL primitives for Neha's SQL-backed crates.
//!
//! The crate owns the dialect-aware query builder, the unified row, executor,
//! and transaction wrappers, connection-pool construction and caching,
//! runtime-role verification, and row-level-security and advisory-lock session
//! primitives. It holds no business tables: every table, column, schema, and
//! privilege name comes from the caller.
//!
//! SQLite is the default backend (`sqlx/sqlite`). Enable the `postgres` feature
//! for PostgreSQL pools, scoped transactions, and the shared PostgreSQL
//! primitives; `test-support` exposes the generic test-schema helpers.

pub mod advisory_locks;
pub mod db;

#[cfg(feature = "postgres")]
pub mod postgres;

#[cfg(feature = "postgres")]
pub use postgres::PgError;
