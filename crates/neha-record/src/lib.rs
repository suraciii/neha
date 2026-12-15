//! The Record domain: the persisted read models and their contracts.
//!
//! The Record owns the Space's events, the projected state views, and the
//! persistence contracts around them. This crate carries the state views;
//! the schema, store, and projection contracts join it in later phases.

pub mod state;
