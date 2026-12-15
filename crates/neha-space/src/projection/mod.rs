//! Backend-neutral materialization of the projection tables.
//!
//! The pure projection rows, planner, and manifest live in `neha-record`; the
//! SQL writer stays with the Space SQL backends.

pub use neha_record::projection::*;

#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "postgres"))]
pub(crate) use neha_record_sql::projection::writer;
