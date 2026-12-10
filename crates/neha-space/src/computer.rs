//! Hosted Computer capability and takeover.
//!
//! A Hosted Computer's Workspace lives in one of three places, and every
//! surface that creates, reports, or adopts one asks the same question. This
//! module owns that answer once.

pub(crate) mod capability;
pub(crate) mod takeover;

pub(crate) use capability::HostedBackend;
