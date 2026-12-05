//! How Bot events build the persistent identity a Run acts for.
//!
//! A Bot belongs to one User and works on one Computer at a time. Its
//! creation, move, settings, name, and sharing changes are projected here;
//! live channel state and the Run's current work stay in their own owners.

use neha::id::Id;
use neha::record::{
    Author, BotAccess, BotAccessChanged, BotCreated, BotDeleted, BotMoved, BotRenamed, BotUpdated,
    ComputerSharing, Event, FULL_ACCESS_CONSENT_VERSION, RunStatus,
};

use super::*;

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
    let model_name = data
        .model
        .and_then(|model| state.models.get(&model))
        .map(|model| model.name.clone());
    state.bots.insert(
        data.bot,
        BotView {
            id: data.bot,
            owner: data.owner,
            access: BotAccess::OwnerOnly,
            manage_bots: data.manage_bots,
            name: data.name,
            instructions: data.instructions,
            computer: data.computer,
            chat: data.chat,
            created: event.at,
            full_access: false,
            grants: Vec::new(),
            thinking: data.thinking,
            model: data.model,
            model_name,
            skills: Vec::new(),
            mcps: Vec::new(),
            picture: data.picture,
            response_mode: data.response_mode,
            usage: Default::default(),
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
    let model_name = data
        .model
        .and_then(|model| state.models.get(&model))
        .map(|model| model.name.clone());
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
    if let Some(picture) = data.picture {
        bot.picture = Some(picture);
    }
    if data.reset_model {
        bot.model = None;
        bot.model_name = None;
    }
    if let Some(model) = data.model {
        bot.model = Some(model);
        bot.model_name = model_name;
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
    if let Some(manage_bots) = data.manage_bots {
        bot.manage_bots = manage_bots;
    }
    if data.clear_instructions {
        bot.instructions = None;
    } else if let Some(instructions) = data.instructions {
        bot.instructions = Some(instructions);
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

/// Deletes a Bot and the private state that belongs to it.
pub(super) fn apply_deleted(
    state: &mut State,
    event: &Event,
    data: BotDeleted,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Bot is deleted by a User".to_owned());
    };
    let bot = state
        .bots
        .get(&data.bot)
        .ok_or("a deleted Bot must exist")?;
    if bot.owner != author || data.deleted_by != author {
        return Err("only a Bot's owner deletes it".to_owned());
    }
    if state.runs.values().any(|run| {
        run.bot == data.bot
            && matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            )
    }) {
        return Err("a deleted Bot cannot still have active Runs".to_owned());
    }
    let name = bot.name.clone();
    let chats = state
        .chats
        .values()
        .filter(|chat| chat.bot == data.bot)
        .map(|chat| chat.id)
        .collect::<std::collections::HashSet<_>>();
    for group in &data.groups {
        let group = state
            .groups
            .get_mut(group)
            .ok_or("a deleted Bot names an existing Group")?;
        if !group.deleted_bots.iter().any(|known| known.bot == data.bot) {
            group.deleted_bots.push(crate::state::BotTombstone {
                bot: data.bot,
                name: name.clone(),
            });
        }
    }
    state.chats.retain(|chat, _| !chats.contains(chat));
    state
        .messages
        .retain(|message| !chats.contains(&message.chat));
    state.files.retain(|file| !chats.contains(&file.chat));
    state
        .pages
        .retain(|_, page| page.view.bot != data.bot || page.view.read_only);
    let removed_runs: Vec<Id> = state
        .runs
        .values()
        .filter(|run| run.bot == data.bot || chats.contains(&run.chat))
        .map(|run| run.id)
        .collect();
    state
        .runs
        .retain(|_, run| run.bot != data.bot && !chats.contains(&run.chat));
    for run in removed_runs {
        state.run_usage.remove(&run);
    }
    state.approvals.retain(|approval| approval.bot != data.bot);
    state
        .vault_requests
        .retain(|_, request| request.bot != data.bot);
    state.memories.retain(|memory| memory.bot != data.bot);
    state.rules.retain(|rule| rule.bot != data.bot);
    state.skills.retain(|skill| skill.bot != Some(data.bot));
    state
        .compactions
        .retain(|(chat, _, _), _| !chats.contains(chat));
    state.bot_tokens.retain(|_, token| token.bot != data.bot);
    state.standing_work.retain(|_, work| work.bot != data.bot);
    state.screen_moved_from.remove(&data.bot);
    // A deleted Bot leaves no pointer. The init event that gave it stays in
    // the record, so the Space does not offer another one; the resolver can
    // still choose another Bot the User already owns.
    state.primary_bots.retain(|_, bot| *bot != data.bot);
    state.bots.remove(&data.bot);
    Ok(())
}

impl State {
    /// Returns a Bot the User owns.
    #[must_use]
    pub fn owned_bot(&self, bot: Id, owner: Id) -> Option<&BotView> {
        self.bots.get(&bot).filter(|bot| bot.owner == owner)
    }

    /// Returns whether a Bot may manage the owner's Space for this acting User.
    ///
    /// This is the single authority for offering, approving, and executing the
    /// Space management tools. Sharing a Bot never shares this capability.
    #[must_use]
    pub fn manages_space(&self, bot: Id, acting: Id) -> bool {
        self.bots
            .get(&bot)
            .is_some_and(|view| view.manage_bots && view.owner == acting)
    }

    /// Returns whether a User may answer a management Approval.
    ///
    /// In a Group the acting User or the Bot's owner may answer. Other Group
    /// writers cannot authorize the owner's Bots and Groups.
    #[must_use]
    pub fn may_answer_space_management(&self, bot: Id, acting: Id, user: Id) -> bool {
        user == acting || self.bots.get(&bot).is_some_and(|view| view.owner == user)
    }

    /// Returns a Bot the User may use, whether it owns it or was allowed it.
    #[must_use]
    pub fn can_use_bot(&self, bot: Id, account: Id) -> Option<&BotView> {
        self.bots
            .get(&bot)
            .filter(|bot| bot.access.allows(bot.owner, account))
    }

    /// Returns whether a User who joins without a Bot receives one.
    #[must_use]
    pub fn welcome_bot(&self) -> bool {
        self.welcome_bot_setting.unwrap_or(true)
    }

    /// Issues a token bound to one run and its Chat.
    pub fn issue_bot_token(&mut self, binding: BotToken) -> String {
        let mut bytes = [0_u8; 32];
        rand::rng().fill(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        self.bot_tokens
            .insert(token.clone(), BotToken { ..binding });

        token
    }

    /// Issues a token for a run, or none when the run has ended.
    ///
    /// A start and a stop may cross: the stop applies the Run's end and
    /// purges the tokens it finds, so a token minted afterwards would belong
    /// to no run. The check and the mint hold one lock, so either the stop
    /// wins and no token is made, or the token is made and the stop purges it.
    pub fn issue_run_token(&mut self, binding: BotToken) -> Option<String> {
        self.run_accepts_actions(binding.run)
            .then(|| self.issue_bot_token(binding))
    }

    /// Returns whether a run can still act, so a credential is issued for it.
    ///
    /// A run that has not started yet can, because the environment is minted
    /// as it starts; one that succeeded, failed, or was cancelled takes no
    /// action, and neither does one the record lost.
    pub fn run_accepts_actions(&self, run: Id) -> bool {
        self.runs.get(&run).is_some_and(|run| {
            matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            )
        })
    }

    /// Returns the binding of a token that is still valid.
    ///
    /// A token that acts is kept alive: a run's shell may work for longer
    /// than one token lifetime, so each use that passes this check moves the
    /// deadline an hour ahead and a token lapses only after an hour without
    /// one.
    pub fn bot_token(&mut self, token: &str) -> Option<BotToken> {
        let now = Instant::now();
        if self
            .bot_tokens
            .get(token)
            .is_none_or(|entry| entry.expires <= now)
        {
            self.bot_tokens.remove(token);
            return None;
        }
        let entry = self
            .bot_tokens
            .get_mut(token)
            .expect("the token was just found");
        entry.expires = now + BOT_TOKEN_TTL;

        Some(entry.clone())
    }
}
