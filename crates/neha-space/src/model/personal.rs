//! Personal Model admission.
//!
//! A Personal Provider belongs to one User, and the Models it serves belong to
//! that User's private Bots. The Space can turn Personal Providers off, a
//! shared Bot cannot select one, and a Run may use one only for its owner in a
//! solo owner container. This module owns those questions so a Run, a
//! selection, and a share cannot answer them differently.

use neha::id::Id;

use neha_record::state::{BotView, ModelView, ProviderView, State, StateAccess};

/// The refusal a Space gives when it turned Personal Providers off.
pub(crate) const DISABLED_MESSAGE: &str = "Personal Providers are disabled in this Space";

/// Why a Personal Model was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The Space turned Personal Providers off.
    Disabled,
    /// The acting User does not own the Model's Provider.
    NotOwner,
    /// The Run's container is not the owner's solo 1:1 Chat, solo Group, or
    /// solo Board.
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
    state.bot_uses_personal_model(bot)
}

/// Returns whether this Model and Provider are Personal.
///
/// A Deployment catalog entry marked Personal has no local Provider owner, so
/// the scope answers for it too.
pub(crate) fn is_personal(model: &ModelView, provider: &ProviderView) -> bool {
    provider.owner.is_some() || model.scope == neha::usage::ProviderScope::Personal
}

/// Checks whether `bot` may run its selected Personal Model in `chat` for
/// `acting`.
///
/// The container decides, not the Bot's memberships: a Bot that belongs to a
/// shared Group or Board still uses its Personal Model in its own 1:1 Chat,
/// and the shared container's Run is refused here at the boundary.
pub(crate) fn admit(state: &State, bot: &BotView, chat: Id, acting: Id) -> Result<(), Refusal> {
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
    if !state.is_solo_owner_container(chat, acting) {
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
