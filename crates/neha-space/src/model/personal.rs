//! Personal Model admission.
//!
//! A Personal Provider belongs to one User, and the Models it serves belong to
//! that User's private Bots. The Space can turn Personal Providers off, and a
//! shared Bot or a Group cannot use one at all. This module owns those three
//! questions so a Run, a selection, a share, and a Group join cannot answer
//! them differently.

use neha::id::Id;
use neha::record::BotAccess;

use crate::state::{BotView, ModelView, ProviderView, State};

/// The refusal a Space gives when it turned Personal Providers off.
pub(crate) const DISABLED_MESSAGE: &str = "Personal Providers are disabled in this Space";

/// Why a Personal Model was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The Space turned Personal Providers off.
    Disabled,
    /// The acting User does not own the Model's Provider.
    NotOwner,
    /// The Bot is shared or joins a Group.
    NotPrivate,
}

/// Returns the Owner of the Provider a Model belongs to, when it is Personal.
pub(crate) fn owner_of(state: &State, model: &ModelView) -> Option<Id> {
    state
        .providers
        .get(&model.provider)
        .and_then(|provider| provider.owner)
}

/// Returns whether the Bot's selected Model uses a Personal Provider.
pub(crate) fn uses(state: &State, bot: &BotView) -> bool {
    bot.model
        .and_then(|model_id| state.models.get(&model_id))
        .is_some_and(|model| owner_of(state, model).is_some())
}

/// Returns whether this Model and Provider are Personal.
///
/// A Deployment catalog entry marked Personal has no local Provider owner, so
/// the scope answers for it too.
pub(crate) fn is_personal(model: &ModelView, provider: &ProviderView) -> bool {
    provider.owner.is_some() || model.scope == neha::usage::ProviderScope::Personal
}

/// Checks whether `bot` may run its selected Personal Model for `acting`.
pub(crate) fn admit(
    state: &State,
    bot: &BotView,
    acting: Id,
    is_group: bool,
    bot_in_group: bool,
) -> Result<(), Refusal> {
    let Some(model) = bot.model.and_then(|model_id| state.models.get(&model_id)) else {
        return Ok(());
    };
    let Some(owner) = owner_of(state, model) else {
        return Ok(());
    };
    if !state.allow_personal_providers() {
        return Err(Refusal::Disabled);
    }
    if owner != bot.owner || bot.owner != acting {
        return Err(Refusal::NotOwner);
    }
    if bot.access != BotAccess::OwnerOnly || is_group || bot_in_group {
        return Err(Refusal::NotPrivate);
    }
    Ok(())
}

/// Checks whether `account` may select this Personal Model for a Bot.
pub(crate) fn select(
    state: &State,
    model: &ModelView,
    account: Id,
    bot_is_private: bool,
) -> Result<(), Refusal> {
    let Some(owner) = owner_of(state, model) else {
        return Ok(());
    };
    if owner != account {
        return Err(Refusal::NotOwner);
    }
    if !state.allow_personal_providers() {
        return Err(Refusal::Disabled);
    }
    if !bot_is_private {
        return Err(Refusal::NotPrivate);
    }
    Ok(())
}
