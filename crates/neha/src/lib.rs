//! Neha's domain library.
//!
//! Capabilities enter this crate as modules, each backed by a contract under
//! `specs/`. `eng/architecture.md` records which crate owns what.
//!
//! This crate holds the record's shared vocabulary: identifiers, sequence
//! numbers, timestamps, stable error codes, event classification, and
//! the bounds a File must fit.

pub mod auth_state;
pub mod billing;
pub mod blob;
pub mod build_info;
pub mod builtin_plugins;
pub mod catalog;
pub mod client_downloads;
pub mod clock;
pub mod coding_conversation;
pub mod coding_transcript;
pub mod compute_pool;
pub mod computer;
pub mod config;
pub mod continuation;
pub mod deployment;
pub mod diagnostics;
pub mod direct;
pub mod entity_ref;
pub mod error;
pub mod event;
pub mod file;
pub mod flags;
pub mod folder;
pub mod guides;
pub mod id;
pub mod identity;
pub mod mcp;
pub mod memory;
pub mod model;
pub mod plugin;
pub mod record;
pub mod redact;
pub mod role;
pub mod routing;
pub mod schema;
pub mod seam;
pub mod search;
pub mod seq;
pub mod space_backend;
pub mod ssh;
pub mod surface;
pub mod template;
pub mod time;
pub mod tool;
pub mod usage;
pub mod vault;
pub mod workday_calendar;
pub mod worker_bin;

#[cfg(feature = "cluster")]
pub mod cluster;

pub use continuation::Continuation;

mod ts;
