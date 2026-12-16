//! Pure Model and Provider rules the Run engine and the command surface share.
//!
//! These rules only read a projection view and deserialize a recorded setting;
//! they neither write nor depend on a command handler.

use neha::surface::{ProviderProtocol, ThinkingLevel};

use crate::bot::error::BotError;
use crate::state::{ModelView, ProviderView};

/// Checks that a Model accepts a thinking level.
pub(crate) fn check_thinking_capability(
    model: &ModelView,
    level: ThinkingLevel,
) -> Result<(), BotError> {
    if !model.thinks {
        return Err(BotError::invalid_argument(
            "the Bot asks for thinking but its Model cannot think",
        ));
    }
    if !model.accepted_thinking().contains(&level) {
        return Err(BotError::invalid_argument(
            "the Model does not support that thinking level",
        ));
    }

    Ok(())
}

/// Picks the closest level a Model accepts.
fn closest_thinking(model: &ModelView, wanted: ThinkingLevel) -> Option<ThinkingLevel> {
    model
        .accepted_thinking()
        .into_iter()
        .min_by_key(|level| i32::from(*level as u8).abs_diff(i32::from(wanted as u8)))
}

/// Uses the Space default when the Model accepts it, else the closest level.
pub(crate) fn selected_default_thinking(
    model: &ModelView,
    default: Option<ThinkingLevel>,
) -> Option<ThinkingLevel> {
    let wanted = default.unwrap_or(ThinkingLevel::Medium);
    Some(closest_thinking(model, wanted).unwrap_or(wanted))
}

/// Returns the protocol a Provider records, or a fixed internal error.
pub(crate) fn provider_protocol(provider: &ProviderView) -> Result<ProviderProtocol, BotError> {
    serde_json::from_value(serde_json::Value::String(provider.protocol.clone()))
        .map_err(|_| BotError::internal("the Provider records an unknown protocol"))
}
