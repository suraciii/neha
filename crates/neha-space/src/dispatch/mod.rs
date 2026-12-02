//! The thin cross-aggregate coordination layer.
//!
//! A command that spans Conversations and Runs must take the async locks in
//! one order and record one transaction. [`send`] is that path for a User
//! Message and the Bot handoff; the stop/cancel paths move here next, and the
//! lock plan that names the order joins them. The Conversation rules stay in
//! [`crate::conversation`] and the Run placement in [`crate::run`].

pub(crate) mod send;
