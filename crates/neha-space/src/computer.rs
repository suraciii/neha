//! Computer facts shared across the Space's command families.
//!
//! A Hosted Computer's Workspace lives in one of three places, and every
//! surface that creates, reports, or adopts one asks the same question. This
//! module owns that answer once, together with the record-only roster queries
//! Bot and Run commands share.

pub(crate) mod capability;
pub(crate) mod roster;

pub(crate) use capability::HostedBackend;
