//! The Space's Model assembly layer.
//!
//! The protocol adapters, SSE streaming, retry policy, Model discovery, and
//! provider catalog live in the `neha-model-client` adapter crate. The Space
//! keeps only its deployment/personal resolution rules here.

pub(crate) mod deployment;
pub(crate) mod personal;
pub(crate) mod web_search;

#[cfg(test)]
mod loop_model_space_tests;
