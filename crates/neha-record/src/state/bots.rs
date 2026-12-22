//! How Bot events build the persistent identity a Run acts for.
//!
//! A Bot belongs to one User and works on one Computer at a time. Its
//! creation, move, settings, name, and sharing changes are projected here;
//! live channel state and the Run's current work stay in their own owners.

use neha::id::Id;
use neha::record::{
    Author, BotAccess, BotAccessChanged, BotCreated, BotDeleted, BotMoved, BotRenamed, BotUpdated,
    ComputerSharing, Event, FULL_ACCESS_CONSENT_VERSION,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::RunScope;

use super::*;

/// Creates a Bot on an existing Computer.
pub(super) fn apply_created<S>(state: &mut S, event: &Event, data: BotCreated) -> Result<(), String>
where
    S: StateAccess,
{
    let computer = state
        .computer(&data.computer)
        .ok_or("a Bot is created on an existing Computer")?;
    if computer.sharing == ComputerSharing::Exclusive
        && (state.bots().any(|bot| bot.computer == data.computer)
            || state
                .computer_grants_iter()
                .any(|(granted, _)| *granted == data.computer))
    {
        return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
    }
    let model_name = data
        .model
        .and_then(|model| state.model(&model))
        .map(|model| model.name.clone());
    let used_workspace_dir = data
        .workspace_dir
        .as_deref()
        .map_or_else(|| data.bot.to_string(), str::to_owned)
        .to_ascii_lowercase();
    // A valid write path never creates two Bots in one folder on the same
    // Computer. Replayed events from older writers could not do it either,
    // because the flat reservation was global before per-Computer folders
    // existed; refusing it here keeps an imported or malformed event from
    // creating an unrecoverable shared folder.
    if used_workspace_dirs_for_computer(state, data.computer).contains(&used_workspace_dir)
        && folder_owner_for_computer(state, data.computer, &used_workspace_dir) != Some(data.bot)
    {
        return Err("a Bot's folder must be free on its Computer".to_owned());
    }
    state.insert_bot(
        data.bot,
        BotView {
            id: data.bot,
            owner: data.owner,
            access: BotAccess::OwnerOnly,
            manage_bots: data.manage_bots,
            name: data.name,
            instructions: data.instructions,
            workspace_dir: data.workspace_dir,
            computer: data.computer,
            chat: data.chat,
            created: event.at,
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            computer_access: std::collections::HashMap::from([(
                data.computer,
                crate::state::ComputerAccess::default(),
            )]),
            granted_computers: Vec::new(),
            thinking: data.thinking,
            model: data.model,
            model_name,
            owner_memory_count: None,
            uses_personal_model: None,
            skills: Vec::new(),
            mcps: Vec::new(),
            picture: data.picture,
            response_mode: data.response_mode,
            description: data.description,
            starter_prompts: data.starter_prompts,
            usage: Default::default(),
        },
    );
    let mut used_workspace_dirs = state.used_bot_workspace_dirs();
    used_workspace_dirs.insert(used_workspace_dir.clone());
    state.set_used_bot_workspace_dirs(used_workspace_dirs);
    let mut by_computer = state.used_bot_workspace_dirs_by_computer();
    by_computer
        .entry(data.computer)
        .or_default()
        .insert(used_workspace_dir.clone());
    state.set_used_bot_workspace_dirs_by_computer(by_computer);
    let mut owners = state.used_bot_workspace_dir_owners_by_computer();
    owners
        .entry(data.computer)
        .or_default()
        .insert(used_workspace_dir, data.bot);
    state.set_used_bot_workspace_dir_owners_by_computer(owners);
    state.remove_screen_moved_from(&data.bot);
    Ok(())
}

/// Moves a Bot to another Computer and remembers the screen it left.
pub(super) fn apply_moved<S: StateAccess>(state: &mut S, data: BotMoved) -> Result<(), String> {
    let Some(current) = state.bot(&data.bot) else {
        return Err("a moved Bot must exist".to_owned());
    };
    if current.computer != data.from {
        return Err("a move starts from the Bot's Computer".to_owned());
    }
    let folder = current.effective_workspace_dir().to_ascii_lowercase();
    let target = state
        .computer(&data.to)
        .ok_or("a move goes to an existing Computer")?;
    let occupied = state
        .bots()
        .any(|bot| bot.computer == data.to && bot.id != data.bot)
        || state
            .computer_grants_iter()
            .any(|(granted, bot)| *granted == data.to && *bot != data.bot);
    // Per-Computer folder uniqueness is enforced by the command that authors
    // a move. The reducer must stay tolerant here: an N-1 Pod can still
    // append a BotMoved event (its own command has no per-Computer check),
    // and a record that already holds that event must remain readable and
    // replayable. The target reservation below records the committed event.
    let exclusive = target.sharing == ComputerSharing::Exclusive;
    let target_access = state
        .bot(&data.bot)
        .and_then(|bot| bot.computer_access.get(&data.to))
        .cloned()
        .unwrap_or_default();
    // A grant for the Computer the Bot now lives on is redundant: the Home
    // Computer reaches it without one.
    state.remove_computer_grant(&(data.to, data.bot));
    let Some(bot) = state.bot_mut(&data.bot) else {
        return Err("a moved Bot must exist".to_owned());
    };
    if exclusive && occupied {
        return Err("an exclusive Computer cannot hold more than one Bot".to_owned());
    }
    bot.computer = data.to;
    // The top-level fields mirror the Home Computer's access, so a move puts
    // the new Home's entry there and leaves the old Computer's entry alone.
    bot.full_access = target_access.full_access;
    bot.grants = target_access.grants;
    bot.read_grants = target_access.read_grants;
    // The end of the screen's control follows this event, and it belongs to
    // the screen the Bot left.
    state.insert_screen_moved_from(data.bot, data.from);
    // The Bot keeps its folder name, so the target Computer now reserves it.
    let mut used_workspace_dirs = state.used_bot_workspace_dirs();
    used_workspace_dirs.insert(folder.clone());
    state.set_used_bot_workspace_dirs(used_workspace_dirs);
    let mut by_computer = state.used_bot_workspace_dirs_by_computer();
    // Keep the source reservation too. New writers already recorded it at
    // creation, but an N-1 move event may be the first proof of a former
    // Computer that the old writer never added to the per-Computer marker.
    by_computer
        .entry(data.from)
        .or_default()
        .insert(folder.clone());
    by_computer
        .entry(data.to)
        .or_default()
        .insert(folder.clone());
    state.set_used_bot_workspace_dirs_by_computer(by_computer);
    let mut owners = state.used_bot_workspace_dir_owners_by_computer();
    owners
        .entry(data.from)
        .or_default()
        .entry(folder.clone())
        .or_insert(data.bot);
    owners.entry(data.to).or_default().insert(folder, data.bot);
    state.set_used_bot_workspace_dir_owners_by_computer(owners);
    Ok(())
}

/// Applies a Bot's access, grants, Model, and thinking settings.
pub(super) fn apply_updated<S: StateAccess>(state: &mut S, data: BotUpdated) -> Result<(), String> {
    let model_name = data
        .model
        .and_then(|model| state.model(&model))
        .map(|model| model.name.clone());
    let bot = state
        .bot_mut(&data.bot)
        .ok_or("an updated Bot must exist")?;
    // Absent names the Bot's Home Computer, so every older record keeps
    // writing the fields a reader already knows.
    let computer = data.computer.unwrap_or(bot.computer);
    if let Some(full_access) = data.full_access {
        // Full access widened the record without a versioned answer before
        // this rule: such a record replays as granted, and only the owner's
        // new explicit answer turns it on again.
        let consented = data
            .full_access_version
            .is_some_and(|version| version == FULL_ACCESS_CONSENT_VERSION);
        let access = bot
            .computer_access
            .entry(computer)
            .or_insert_with(crate::state::ComputerAccess::default);
        access.full_access = full_access && consented;
        if computer == bot.computer {
            bot.full_access = access.full_access;
        }
    }
    if let Some(grants) = data.grants {
        let access = bot
            .computer_access
            .entry(computer)
            .or_insert_with(crate::state::ComputerAccess::default);
        access.grants = grants;
        if computer == bot.computer {
            bot.grants = access.grants.clone();
        }
    }
    if let Some(read_grants) = data.read_grants {
        let access = bot
            .computer_access
            .entry(computer)
            .or_insert_with(crate::state::ComputerAccess::default);
        access.read_grants = read_grants;
        if computer == bot.computer {
            bot.read_grants = access.read_grants.clone();
        }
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
        // Historical records keep replaying this retired field into the view;
        // it no longer grants anything, because `manages_space` follows the
        // owner's Primary Bot alone.
        bot.manage_bots = manage_bots;
    }
    if data.clear_instructions {
        bot.instructions = None;
    } else if let Some(instructions) = data.instructions {
        bot.instructions = Some(instructions);
    }
    if data.clear_description {
        bot.description = None;
    } else if let Some(description) = data.description {
        bot.description = Some(description);
    }
    // A Bot hydrated from a record written before per-Computer tracking still
    // reserves its folder on its Home Computer after any update.
    let (home, folder) = state
        .bot(&data.bot)
        .map(|view| {
            (
                view.computer,
                view.effective_workspace_dir().to_ascii_lowercase(),
            )
        })
        .ok_or("an updated Bot must exist")?;
    let mut by_computer = state.used_bot_workspace_dirs_by_computer();
    by_computer.entry(home).or_default().insert(folder.clone());
    state.set_used_bot_workspace_dirs_by_computer(by_computer);
    let mut used_workspace_dirs = state.used_bot_workspace_dirs();
    used_workspace_dirs.insert(folder);
    state.set_used_bot_workspace_dirs(used_workspace_dirs);
    Ok(())
}

/// Renames a Bot.
pub(super) fn apply_renamed<S: StateAccess>(state: &mut S, data: BotRenamed) -> Result<(), String> {
    let bot = state.bot_mut(&data.bot).ok_or("a renamed Bot must exist")?;
    bot.name = data.name;
    Ok(())
}

/// Changes who may use a Bot, as its owner.
pub(super) fn apply_access_changed<S>(
    state: &mut S,
    event: &Event,
    data: BotAccessChanged,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Bot's access must be authored by a User".to_owned());
    };
    let bot = state
        .bot(&data.bot)
        .ok_or("a Bot whose access changed must exist")?;
    if author != bot.owner {
        return Err("only a Bot's owner changes its access".to_owned());
    }
    // A stale writer may append a share after its named Member left. Replay
    // must not put that identifier back, and an empty list is owner-only.
    let access = data.access.normalized(|user| state.user(&user).is_some());
    state
        .bot_mut(&data.bot)
        .expect("the Bot was checked above")
        .access = access;
    Ok(())
}

/// Deletes a Bot and the private state that belongs to it.
pub(super) fn apply_deleted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: BotDeleted,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Bot is deleted by a User".to_owned());
    };
    let bot = state.bot(&data.bot).ok_or("a deleted Bot must exist")?;
    if bot.owner != author || data.deleted_by != author {
        return Err("only a Bot's owner deletes it".to_owned());
    }
    let name = bot.name.clone();
    let (home, folder) = (
        bot.computer,
        bot.effective_workspace_dir().to_ascii_lowercase(),
    );
    let chats = state
        .chats_entries()
        .filter(|(_, chat)| chat.bot == data.bot)
        .map(|(chat, _)| *chat)
        .collect::<HashSet<_>>();
    // The reducer removes every Run whose Bot is the deleted Bot or whose Chat
    // the deletion removes. State that scope with the same predicate the
    // projection and entity writers use (#657), so a cold read can name the Runs
    // without scanning the resident Run history.
    let mut scope_chats = chats.iter().copied().collect::<Vec<_>>();
    scope_chats.sort_unstable();
    let scope = RunScope::Bot {
        bot: data.bot,
        chats: scope_chats,
    };
    let cold_read_runs = match cold.cascaded_run_ids() {
        Some(cold_read) => Some(
            cold_read
                .get(&scope)
                .ok_or("the cold read omitted the Run scope of a Bot deletion")?
                .clone(),
        ),
        None => None,
    };
    // A cold-read batch may not walk the resident Run history, so the
    // projection names the Bot's own still-active Runs. A Run the deletion
    // would remove while it is still live therefore refuses the cascade,
    // unless an earlier event in this batch already ended or removed it. The
    // complete-State path keeps its historical walk.
    let active = match cold.cascaded_run_ids() {
        Some(_) => {
            let active = cold
                .cascaded_active_run_ids()
                .and_then(|scopes| scopes.get(&scope))
                .ok_or("the cold read omitted the active Runs of a Bot deletion")?;
            let mut blocked = false;
            for run in active {
                // The projection named this Run as active when the batch
                // began. An earlier event in the same batch may have ended or
                // removed it, so the overlay decides: a terminal view or a
                // removed Run no longer blocks, and a Run the partial State
                // does not carry still counts because the cold read proved it.
                let still_active = match state.run(run) {
                    Some(view) => view.status.is_active(),
                    None => state.run_absent_without_removal(run),
                };
                blocked |= still_active;
                if blocked {
                    break;
                }
            }
            blocked
                || state
                    .runs()
                    .any(|run| run.status.is_active() && run.bot == data.bot)
        }
        None => state
            .runs()
            .any(|run| run.status.is_active() && run.bot == data.bot),
    };
    if active {
        return Err("a deleted Bot cannot still have active Runs".to_owned());
    }
    let typed_runs = cold_read_runs.is_some();
    let removed_runs = match cold_read_runs {
        Some(runs) => runs,
        None => state
            .runs_entries()
            .filter(|(_, run)| run.bot == data.bot || chats.contains(&run.chat))
            .map(|(run, _)| *run)
            .collect::<BTreeSet<_>>(),
    };
    for container in &data.groups {
        if let Some(group) = state.group_mut(container) {
            if !group.deleted_bots.iter().any(|known| known.bot == data.bot) {
                group.deleted_bots.push(crate::state::BotTombstone {
                    bot: data.bot,
                    name: name.clone(),
                });
            }
        } else if let Some(board) = state.board_mut(container).filter(|board| board.standalone) {
            if !board.deleted_bots.iter().any(|known| known.bot == data.bot) {
                board.deleted_bots.push(crate::state::BotTombstone {
                    bot: data.bot,
                    name: name.clone(),
                });
            }
        } else {
            return Err("a deleted Bot names an existing Group".to_owned());
        }
    }
    state.retain_chats(|chat, _| !chats.contains(chat));
    for chat in &chats {
        state.remove_chat_runs(chat);
    }
    cold.remove_messages_in_chats(&chats, event.seq);
    cold.remove_files_in_chats(&chats, event.seq);
    // The ACL index names the Pages this Bot leaves no read-only archive for,
    // so deleting them never scans Page bodies a later batch may not load.
    super::pages::sync_bot_deleted_page_acls(cold, data.bot);
    if typed_runs {
        // The projection named every Run this deletion removes; the Base State
        // may not carry those views, so each key is tombstoned by id. Also
        // include any Run inserted earlier in this same batch.
        let mut all_removed = removed_runs;
        let same_batch = state
            .runs_entries()
            .filter(|(_, run)| run.bot == data.bot || chats.contains(&run.chat))
            .map(|(run, _)| *run)
            .collect::<Vec<_>>();
        all_removed.extend(same_batch);
        state.discard_runs(&all_removed);
    } else {
        // A complete State still finds the Runs by walking its Run history.
        state.clear_discarded_run_state(&removed_runs);
        state.retain_runs(|_, run| run.bot != data.bot && !chats.contains(&run.chat));
    }
    cold.retain_terminal_runs(|_, run| run.bot != data.bot && !chats.contains(&run.chat));
    cold.retain_approvals(|_, approval| approval.bot != data.bot);
    cold.retain_vault_requests(|_, request| request.bot != data.bot);
    // A deleted Bot leaves no grant behind: an entry that named it in a chosen
    // list drops it, and an entry shared with nobody stays until its owner
    // grants another Bot.
    let vault_entries: Vec<Id> = state.vault().map(|entry| entry.entry).collect();
    for entry in vault_entries {
        if let Some(view) = state.vault_entry_mut(&entry)
            && let neha::vault::VaultBots::Chosen(chosen) = &mut view.bots
        {
            chosen.retain(|bot| *bot != data.bot);
        }
    }
    cold.retain_memories(|_, memory| memory.bot != data.bot);
    state.retain_rules(|rule| rule.bot != data.bot);
    state.retain_computer_grants(|(_, bot)| *bot != data.bot);
    state.retain_first_use_allowed(|(bot, _, _)| *bot != data.bot);
    state.retain_screen_generations(|(_, bot), _| *bot != Some(data.bot));
    state.retain_notification_mutes(|(_, scope), _| {
        *scope != neha::record::NotificationScope::Bot { bot: data.bot }
    });
    let removed_bot_skills: std::collections::HashSet<Id> = state
        .skills()
        .filter_map(|skill| (skill.bot == Some(data.bot)).then_some(skill.id))
        .collect();
    state.retain_skills(|skill| skill.bot != Some(data.bot));
    if !removed_bot_skills.is_empty() {
        // Preserve Space-library skill consents (`script_run_allowed` ignores
        // Bot for Space-library skills), removing only consents belonging to
        // Bot-private skills deleted with this Bot.
        state.retain_script_runs(|(_, _, skill, _)| !removed_bot_skills.contains(skill));
    }
    cold.retain_compactions(|(chat, _, bot), _| !chats.contains(chat) && *bot != data.bot);
    // The commit observer purges this Bot's process-local credentials.
    state.retain_standing_work(|_, work| work.bot != data.bot);
    state.remove_screen_moved_from(&data.bot);
    // A deleted Bot leaves no pointer. The init event that gave it stays in
    // the record, so the Space does not offer another one; the resolver can
    // still choose another Bot the User already owns.
    state.retain_primary_bots(|_, bot| *bot != data.bot);
    // The deleted Bot's folder name stays in `used_bot_workspace_dirs`: the
    // directory may still hold its files, so no later Bot may inherit it.
    {
        let mut by_computer = state.used_bot_workspace_dirs_by_computer();
        by_computer.entry(home).or_default().insert(folder.clone());
        state.set_used_bot_workspace_dirs_by_computer(by_computer);
        let mut owners = state.used_bot_workspace_dir_owners_by_computer();
        owners
            .entry(home)
            .or_default()
            .insert(folder.clone(), data.bot);
        state.set_used_bot_workspace_dir_owners_by_computer(owners);
        let mut used_workspace_dirs = state.used_bot_workspace_dirs();
        used_workspace_dirs.insert(folder);
        state.set_used_bot_workspace_dirs(used_workspace_dirs);
    }
    state.remove_bot(&data.bot);
    Ok(())
}

impl State {
    /// Returns every folder name reserved in one Computer's Workspace.
    ///
    /// The answer combines the recorded per-Computer tombstones, the folders
    /// its live Bots hold, and — for a record written before per-Computer
    /// tracking — the flat Space-wide names that no per-Computer map claims.
    /// Those legacy names are conservative reservations on every Computer; a
    /// name already claimed by any Computer's map belongs only to that
    /// Computer, so two Computers can still hold same-named Bots.
    #[must_use]
    pub fn used_bot_workspace_dirs_for_computer(&self, computer: Id) -> BTreeSet<String> {
        used_workspace_dirs_for_computer(self, computer)
    }

    /// Returns the Bot that last reserved one folder on one Computer.
    ///
    /// A live Bot using the folder always owns it; otherwise the recorded
    /// owner (which may be a moved or deleted Bot) answers. Absent for a
    /// legacy reservation whose owner was never recorded.
    #[must_use]
    pub fn workspace_folder_owner(&self, computer: Id, folder: &str) -> Option<Id> {
        folder_owner_for_computer(self, computer, folder)
    }

    /// Returns a Bot the User owns.
    #[must_use]
    pub fn owned_bot(&self, bot: Id, owner: Id) -> Option<&BotView> {
        self.bots.get(&bot).filter(|bot| bot.owner == owner)
    }

    /// Returns whether a Bot may manage the owner's Space for this acting User.
    ///
    /// This is the single authority for offering, approving, and executing the
    /// Space management tools: only the acting User's Primary Bot may manage,
    /// and `primary_bot` already guarantees that Bot belongs to the User. The
    /// per-Bot `manage_bots` field is retired and never grants it; sharing a
    /// Bot never shares it, and a Subagent never has it.
    #[must_use]
    pub fn manages_space(&self, bot: Id, acting: Id) -> bool {
        self.primary_bot(acting) == Some(bot)
    }

    /// Returns whether a User may answer a management Approval.
    ///
    /// In a Group the acting User or the Bot's owner may answer. Other Group
    /// writers cannot authorize the owner's Bots and Groups.
    #[must_use]
    pub fn may_answer_space_management(&self, bot: Id, acting: Id, user: Id) -> bool {
        StateAccess::may_answer_space_management(self, bot, acting, user)
    }

    /// Returns a Bot the User may use, whether it owns it or was allowed it.
    #[must_use]
    pub fn can_use_bot(&self, bot: Id, account: Id) -> Option<&BotView> {
        StateAccess::can_use_bot(self, bot, account)
    }

    /// Returns whether a User who joins without a Bot receives one.
    ///
    /// The Space setting is retired: every joining User receives their
    /// Primary Bot. `welcome_bot_setting` stays hydrated and exported so
    /// historical records replay and the projection stays consistent.
    #[must_use]
    pub fn welcome_bot(&self) -> bool {
        true
    }

    /// Returns whether Members may configure Personal Providers in this Space.
    #[must_use]
    pub fn allow_personal_providers(&self) -> bool {
        self.allow_personal_providers_setting.unwrap_or(true)
    }

    /// Returns whether the Bot's selected Model uses a Personal Provider.
    #[must_use]
    pub fn bot_uses_personal_model(&self, bot: &BotView) -> bool {
        bot.model
            .and_then(|model_id| self.models.get(&model_id))
            .is_some_and(|model| {
                self.providers
                    .get(&model.provider)
                    .is_some_and(|provider| provider.owner.is_some())
            })
    }

    /// A Personal Model cannot be selected on a shared Bot or a Bot in a
    /// shared container.
    ///
    /// A solo Group or Board stays private to its Owner, so a Bot there may
    /// still select a Personal Model. Whether one Run may use it is decided
    /// at the Run's container boundary.
    #[must_use]
    pub fn bot_is_private(&self, bot: &BotView) -> bool {
        bot.access == BotAccess::OwnerOnly
            && !self.groups.values().any(|group| {
                self.is_shared_container(group.id) && group.grants().bot_role(bot.id).is_some()
            })
            && !self.boards.values().any(|board| {
                self.is_shared_container(board.board)
                    && (board.claimants.contains(&bot.id)
                        || board.grants().bot_role(bot.id).is_some())
            })
    }

    /// Returns whether a run can still act, so a credential is issued for it.
    ///
    /// A run that has not started yet can, because the environment is minted
    /// as it starts; one that succeeded, failed, or was cancelled takes no
    /// action, and neither does one the record lost.
    pub fn run_accepts_actions(&self, run: Id) -> bool {
        self.runs
            .get(&run)
            .is_some_and(|run| run.status.is_active())
    }
}

impl State {
    /// Conservatively reserves every legacy flat folder name on every
    /// Computer that already exists in this Space.
    ///
    /// Pre-per-Computer records only carried a global folder set. A Bot that
    /// once lived on one Computer and was moved to another leaves files on
    /// the former Computer, but hydration only knows the Bot's current
    /// Computer. Once per-Computer names became legal, treating the flat name
    /// as claimed only by the current Computer would let a new Bot reuse the
    /// moved Bot's old folder. Expanding the legacy names over the existing
    /// Computers preserves that history. Computers created later could not
    /// have held the old files, so they stay free.
    ///
    /// When exactly one live Bot uses a folder name, it owns the expanded
    /// reservation: a legacy record could not have two live Bots with the
    /// same folder, and the same Bot may return to its former folder. Names
    /// with no unique live owner keep no owner and stay closed to every Bot.
    pub fn reserve_legacy_bot_workspace_dirs(&mut self) {
        if self.used_bot_workspace_dirs.is_empty() || self.computers.is_empty() {
            return;
        }
        let mut live_owner: BTreeMap<String, Option<Id>> = BTreeMap::new();
        for bot in self.bots.values() {
            let folder = bot.effective_workspace_dir().to_ascii_lowercase();
            live_owner
                .entry(folder)
                .and_modify(|owner| *owner = None)
                .or_insert(Some(bot.id));
        }
        let computers: Vec<Id> = self.computers.keys().copied().collect();
        let names: Vec<String> = self.used_bot_workspace_dirs.iter().cloned().collect();
        for computer in computers {
            for name in &names {
                self.used_bot_workspace_dirs_by_computer
                    .entry(computer)
                    .or_default()
                    .insert(name.clone());
                if let Some(Some(owner)) = live_owner.get(name) {
                    self.used_bot_workspace_dir_owners_by_computer
                        .entry(computer)
                        .or_default()
                        .entry(name.clone())
                        .or_insert(*owner);
                }
            }
        }
    }
}

fn used_workspace_dirs_for_computer<S: StateAccess>(state: &S, computer: Id) -> BTreeSet<String> {
    let by_computer = state.used_bot_workspace_dirs_by_computer();
    let mut used = by_computer.get(&computer).cloned().unwrap_or_default();
    let mut claimed: BTreeSet<String> = by_computer.values().flatten().cloned().collect();
    for bot in state.bots() {
        let folder = bot.effective_workspace_dir().to_ascii_lowercase();
        claimed.insert(folder.clone());
        if bot.computer == computer {
            used.insert(folder);
        }
    }
    for legacy in state.used_bot_workspace_dirs() {
        if !claimed.contains(&legacy) {
            used.insert(legacy);
        }
    }
    used
}

fn folder_owner_for_computer<S: StateAccess>(state: &S, computer: Id, folder: &str) -> Option<Id> {
    if let Some(bot) = state.bots().find(|bot| {
        bot.computer == computer && bot.effective_workspace_dir().eq_ignore_ascii_case(folder)
    }) {
        return Some(bot.id);
    }
    state
        .used_bot_workspace_dir_owners_by_computer()
        .get(&computer)
        .and_then(|owners| owners.get(folder))
        .copied()
}
