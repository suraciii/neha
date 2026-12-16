//! Conversation writes and routing.
//!
//! The rules live in [`neha_record::conversation`]; this module keeps the
//! historical `crate::conversation` paths.

pub(crate) use neha_record::conversation::{Error, access, drafts, route};
