//! Compatibility facade for the domain storage error.

// Used only by PostgreSQL-gated Space paths; keep the historical path.
#[allow(unused_imports)]
pub(crate) use neha_record::store_error::StoreError;
