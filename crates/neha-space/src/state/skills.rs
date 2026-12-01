//! How Skills enter a library and become available to a Bot.
//!
//! A Skill belongs either to the Space or to one Bot. Adding it records the
//! document and scripts the Model may read; removing it also clears every
//! Bot's enabled reference. A Bot enables only its own Skills and the
//! Space's, and each enabled Skill appears once.

use neha::record::{
    Author, BotSkillDisabled, BotSkillEnabled, Event, SkillAdded, SkillLibrary, SkillRemoved,
};

use super::{SkillView, State};

/// Adds a Skill to the Space or one Bot's library.
pub(super) fn apply_added(
    state: &mut State,
    event: &Event,
    data: SkillAdded,
) -> Result<(), String> {
    let Author::User(by) = event.author else {
        return Err("a skill is added by a User".to_owned());
    };
    match data.library {
        SkillLibrary::Bot if !state.bots.contains_key(&data.bot.unwrap_or_default()) => {
            return Err("a Bot's skill belongs to an existing Bot".to_owned());
        }
        SkillLibrary::Space if data.bot.is_some() => {
            return Err("the Space's skill belongs to no Bot".to_owned());
        }
        _ => {}
    }
    let library = data.bot.unwrap_or_default();
    if state.skills.iter().any(|view| {
        view.library == data.library
            && view.bot.unwrap_or_default() == library
            && view.name == data.name
    }) {
        return Err("a library holds one skill under each name".to_owned());
    }
    state.skills.push(SkillView {
        id: data.skill,
        plugin: data.plugin,
        library: data.library,
        bot: data.bot,
        name: data.name,
        description: data.description,
        body: data.body,
        scripts: data.scripts,
        by,
        seq: event.seq,
    });
    Ok(())
}

/// Removes a Skill and every Bot's enabled reference to it.
pub(super) fn apply_removed(state: &mut State, data: SkillRemoved) -> Result<(), String> {
    let position = state
        .skills
        .iter()
        .position(|view| view.id == data.skill)
        .ok_or("a removed skill must exist")?;
    state.skills.remove(position);
    for bot in state.bots.values_mut() {
        bot.skills.retain(|skill| *skill != data.skill);
    }
    Ok(())
}

/// Enables a Skill for a Bot that may use it.
pub(super) fn apply_bot_enabled(state: &mut State, data: BotSkillEnabled) -> Result<(), String> {
    if !state.bots.contains_key(&data.bot) {
        return Err("an enabled skill belongs to an existing Bot".to_owned());
    }
    let Some(skill) = state.skill(data.skill) else {
        return Err("an enabled skill must exist".to_owned());
    };
    if skill.library == SkillLibrary::Bot && skill.bot != Some(data.bot) {
        return Err("a Bot enables only its own skills and the Space's".to_owned());
    }
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("an enabled skill belongs to an existing Bot")?;
    if !bot.skills.contains(&data.skill) {
        bot.skills.push(data.skill);
    }
    Ok(())
}

/// Disables a Skill that is currently enabled for a Bot.
pub(super) fn apply_bot_disabled(state: &mut State, data: BotSkillDisabled) -> Result<(), String> {
    let bot = state
        .bots
        .get_mut(&data.bot)
        .ok_or("a disabled skill belongs to an existing Bot")?;
    let position = bot
        .skills
        .iter()
        .position(|skill| *skill == data.skill)
        .ok_or("a disabled skill must be enabled")?;
    bot.skills.remove(position);
    Ok(())
}
