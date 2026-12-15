//! Compatibility facade for the versioned `space_entities` write model.
//!
//! The pure DTOs, hydration, and mutation types live in `neha-record`; the
//! SQL writers live in `neha-record-sql`.

pub(crate) use neha_record::entities::*;
#[cfg(feature = "postgres")]
pub(crate) use neha_record_sql::entities::write_entities;
