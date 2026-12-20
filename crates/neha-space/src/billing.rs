//! Billing facade: production rules live in `neha-record`; the Space keeps the
//! Worker port implementation in `workers` and the SQLite-backed integration
//! tests in `tests/it/billing.rs`.

pub use neha_record::billing::*;
