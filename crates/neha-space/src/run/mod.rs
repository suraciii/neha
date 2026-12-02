//! The Run domain.
//!
//! A Run is one persistent `(Bot, Conversation, Acting User)` execution. This
//! module will own admission, the per-Bot pump, the execution loop, recovery,
//! waits, and prompt assembly as they move out of `commands`; for now it owns
//! admission, the pure plan a send makes before it records a Run.

pub(crate) mod admission;
