//! The SQL implementation of the Record's persistence contracts.
//!
//! The SQLite and PostgreSQL stores, schema, projection and entity writers, and
//! the PostgreSQL lease/cluster support live here. `neha-space` wires these
//! backends through its `Store` and `ProjectedStore` facades.

#![allow(hidden_glob_reexports)]

pub mod db;
pub mod entities;
#[cfg(feature = "postgres")]
mod ownership;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod projection;
pub mod schema;
pub mod store;
