//! Provider-native model continuation state shared across the record boundary.

use serde::{Deserialize, Serialize};

/// Provider-native state one step hands to the next.
///
/// The loop never interprets it. A different protocol, Provider, or Model
/// must not receive it, so the adapter checks the identity before replaying.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Continuation {
    /// The protocol that produced the state.
    pub protocol: String,
    /// The Provider that produced it.
    pub provider: String,
    /// The Model that produced it.
    pub model: String,
    /// The protocol's own state.
    pub state: serde_json::Value,
}
