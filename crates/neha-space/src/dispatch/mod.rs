//! The thin cross-aggregate coordination layer.
//!
//! A command that spans Conversations and Runs must take the async locks in
//! one order and record one transaction. [`send`] is that path for a User
//! Message and the Bot handoff; [`locks`] names and holds the Group, admit,
//! and gate plan. The stop/cancel paths move here next. The Conversation
//! rules stay in [`neha_record::conversation`] and the Run placement in
//! [`crate::run`].

pub(crate) mod locks;
pub(crate) mod send;
