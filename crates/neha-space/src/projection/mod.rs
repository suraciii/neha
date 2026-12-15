//! Backend-neutral materialization of the projection tables.
//!
//! The pure projection rows, planner, and manifest live in `neha-record`; the
//! SQL writer stays with the Space SQL backends.

pub use neha_record::projection::*;

#[cfg(test)]
mod tests;
pub(crate) mod writer;
