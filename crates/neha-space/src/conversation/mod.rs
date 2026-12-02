//! Conversation writes and routing.
//!
//! A Conversation is a Chat or a Group. This module owns the facts a Message
//! write needs: who may read the Conversation, which Bots a Group address
//! names, and the event drafts that record a Message, File, Card, or Handoff.
//!
//! It knows nothing about the Run queue, a Model, or a Provider credential.
//! A caller that starts work asks the Run domain separately: the send path
//! lives in [`crate::dispatch`], and the Run plan in [`crate::run`].

pub(crate) mod access;
pub(crate) mod drafts;
pub(crate) mod route;

/// Why a Conversation rule refused a write.
///
/// The command surface maps this to its own error; the Conversation domain
/// does not depend on the protocol, a Run, a Model, or a credential.
#[derive(Debug)]
pub(crate) enum Error {
    /// The caller cannot see the Conversation or a member it names.
    NotFound(&'static str),
    /// The caller can see the Conversation, but the write breaks a rule.
    InvalidArgument(String),
}

impl Error {
    /// A refusal that does not reveal whether the Conversation exists.
    pub(crate) fn not_found(message: &'static str) -> Self {
        Self::NotFound(message)
    }

    /// A refusal the caller can act on.
    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self::InvalidArgument(message.into())
    }
}
