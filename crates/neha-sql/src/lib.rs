//! Shared SQLite and PostgreSQL primitives for Neha's SQL-backed crates.
//!
//! The crate owns the dialect-aware query builder, the unified row, executor,
//! and transaction wrappers, connection-pool construction and caching,
//! runtime-role verification, and row-level-security and advisory-lock session
//! primitives. It holds no business tables: every table, column, and schema
//! name comes from the caller. The shared row-level-security scope uses the
//! `neha.space_id` transaction-local GUC, and the `test-support` helpers
//! assume the conventional `neha_runtime` role while taking schema and
//! table names from the caller.
//!
//! SQLite is the default backend (`sqlx/sqlite`). Enable the `postgres` feature
//! for PostgreSQL pools, scoped transactions, and the shared PostgreSQL
//! primitives; `test-support` exposes the generic test-schema helpers.

pub mod db;

#[cfg(feature = "postgres")]
pub mod postgres;

#[cfg(feature = "postgres")]
pub use postgres::PgError;
