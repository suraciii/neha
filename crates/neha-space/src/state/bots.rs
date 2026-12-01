//! How Bot events build the persistent identity a Run acts for.
//!
//! A Bot belongs to one User and works on one Computer at a time. Its
//! creation, move, settings, name, and sharing changes are projected here;
//! live channel state and the Run's current work stay in their own owners.

use neha::record::{
    Author, BotAccess, BotAccessChanged, BotCreated, BotMoved, BotRenamed, BotUpdated,
    ComputerSharing, Event, FULL_ACCESS_CONSENT_VERSION,
};

use super::{BotView, State};

/// Creates a Bot on an existing Computer.
pub(super) fn apply_created(
    state: &mut State,
    event: &Event,
    data: BotCreated,
) -> Result<(), String> {
    let computer = state
        .computers
        .get(&data.computer)
        .ok_or("a Bot is created on an existing Computer")?;
    if computer.sharing == ComputerSharing::Exclusive
        && state.bots.values().any(|bot| bot.computer == data.computer)
    {
        return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
    }
    state.bots.insert(
        data.bot,
        BotView {
            id: data.bot,
            owner: data.owner,
            access: BotAccess::OwnerOnly,
            name: data.name,
            computer: data.computer,
            chat: data.chat,
            created: event.at,
            full_access: false,
            grants: Vec::new(),
            thinking: data.thinking,
            model: data.model,
            skills: Vec::new(),
            mcps: Vec::new(),
            picture: data.picture,
            response_mode: data.response_mode,
        },
    );
    state.screen_moved_from.remove(&data.bot);
    Ok(())
}

/// Moves a Bot to another Computer and remembers the screen it left.
pub(super) fn apply_moved(state: &mut State, data: BotMoved) -> Result<(), String> {
    let Some(current) = state.bots.get(&data.bot) else {
        return Err("a moved Bot must exist".to_owned());
    };
    if current.computer != data.from {
        return Err("a move starts from the Bot's Computer".to_owned());
    }
    let target = state
        .computers
        .get(&data.to)
        .ok_or("a move goes to an existing Computer")?;
    let occupied = state
        .bots
        .values()
        .any(|bot| bot.computer == data.to && bot.id != data.bot);
    let exclusive = target.sharing == ComputerSharing::Exclusive;
    let Some(bot) = state.bots.get_mut(&data.bot) else {
        return Err("a moved Bot must exist".to_owned());
    };
    if exclusive && occupied {
        return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
    }
    bot.computer = data.to;
    // The end of the screen's control follows this event, and it belongs to
    // the screen the Bot left.
    state.screen_moved_from.insert(data.bot, data.from);
    Ok(())
}

/// Applies a Bot's access, grants, Model, and thinking settings.
pub(super) fn apply_updated(state: &mut State, data: BotUpdated) -> Result<(), String> {
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("an updated Bot must exist")?;
    if let Some(full_access) = data.full_access {
        // Full access widened the record without a versioned answer before
        // this rule: such a record replays as granted, and only the owner's
        // new explicit answer turns it on again.
        let consented = data
            .full_access_version
            .is_some_and(|version| version == FULL_ACCESS_CONSENT_VERSION);
        bot.full_access = full_access && consented;
    }
    if let Some(grants) = data.grants {
        bot.grants = grants;
    }
    if data.reset_model {
        bot.model = None;
    }
    if let Some(model) = data.model {
        bot.model = Some(model);
    }
    if data.reset_thinking {
        bot.thinking = None;
    }
    if let Some(thinking) = data.thinking {
        bot.thinking = Some(thinking);
    }
    if let Some(response_mode) = data.response_mode {
        bot.response_mode = response_mode;
    }
    Ok(())
}

/// Renames a Bot.
pub(super) fn apply_renamed(state: &mut State, data: BotRenamed) -> Result<(), String> {
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("a renamed Bot must exist")?;
    bot.name = data.name;
    Ok(())
}

/// Changes who may use a Bot, as its owner.
pub(super) fn apply_access_changed(
    state: &mut State,
    event: &Event,
    data: BotAccessChanged,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Bot's access must be authored by a User".to_owned());
    };
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("a Bot whose access changed must exist")?;
    if author != bot.owner {
        return Err("only a Bot's owner changes its access".to_owned());
    }
    bot.access = data.access;
    Ok(())
}
