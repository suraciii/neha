//! The Space's Model assembly layer.
//!
//! The protocol adapters, SSE streaming, retry policy, Model discovery, and
//! provider catalog live in the `neha-model-client` adapter crate. The Space
//! keeps its deployment/personal resolution rules here and re-exports the
//! client under the historical `neha_space::model::*` paths.

pub use neha_model_client::*;

pub(crate) mod deployment;
pub(crate) mod personal;

#[cfg(test)]
mod loop_model_space_tests;
