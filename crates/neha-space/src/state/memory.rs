//! How a Bot's durable Memory entries project the rules and notes it keeps.
//!
//! An entry belongs to its Bot's owner, one User's Chat, or a Group. A write
//! can replace only entries the acting User may remove, and the old entries
//! stay in the record as superseded. Removal and recorded answers keep the
//! same authority rules as the command that wrote them.

use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{Author, Event, GroupRole, MemoryAdded, MemoryAnswered, MemoryRemoved};

use super::*;

/// Adds a Memory entry and supersedes the entries it replaces.
pub(super) fn apply_added(
    state: &mut State,
    event: &Event,
    data: MemoryAdded,
) -> Result<(), String> {
    let owner = state
        .bots
        .get(&data.bot)
        .map(|bot| bot.owner)
        .ok_or("a memory entry must belong to an existing Bot")?;
    if !matches!(event.author, Author::Bot(author) if author == data.bot) {
        return Err("a memory entry is written by its Bot".to_owned());
    }
    if event.acting != Some(data.acting) {
        return Err("a memory entry names the User the Bot acts for".to_owned());
    }
    // The scope follows from the conversation the entry was written in: the
    // owner's entries are `owner`, and a User's entries live in that User's
    // own Chat with the Bot.
    match data.scope {
        MemoryScope::Owner => {
            if data.acting != owner {
                return Err("an owner entry is written for the Bot's owner".to_owned());
            }
        }
        MemoryScope::User => {
            let Some(scope) = data.scope_id else {
                return Err("a user entry names its Chat".to_owned());
            };
            let chat = state
                .chats
                .get(&scope)
                .ok_or("a user entry belongs to one of the Bot's Chats")?;
            if chat.bot != data.bot {
                return Err("a user entry belongs to one of the Bot's Chats".to_owned());
            }
            if chat.owner != data.acting || data.acting == owner {
                return Err("a user entry belongs to the acting User's own Chat".to_owned());
            }
        }
        MemoryScope::Group => {
            let Some(scope) = data.scope_id else {
                return Err("a group entry names its Group".to_owned());
            };
            if !state.groups.contains_key(&scope) {
                return Err("a group entry belongs to an existing Group".to_owned());
            }
        }
    }
    if state
        .memories
        .iter()
        .any(|entry| entry.memory == data.memory)
    {
        return Err("a memory entry is recorded once".to_owned());
    }
    // The write replaces only entries the acting User may remove, so a rule
    // cannot be replaced by someone it does not bind.
    for replaced in &data.replaces {
        let target = state
            .memories
            .iter()
            .find(|entry| entry.memory == *replaced && entry.bot == data.bot)
            .ok_or("a replaced entry must belong to the Bot's memory")?;
        if target.superseded {
            return Err("a replaced entry must still apply".to_owned());
        }
        if !state.memory_orphaned(target) && !state.may_remove_memory(target, data.acting) {
            return Err("only the acting User's entries can be replaced".to_owned());
        }
    }
    for replaced in &data.replaces {
        if let Some(target) = state
            .memories
            .iter_mut()
            .find(|entry| entry.memory == *replaced)
        {
            target.superseded = true;
            target.superseded_by = Some(data.memory);
        }
    }
    state.memories.push(MemoryView {
        memory: data.memory,
        bot: data.bot,
        kind: data.kind,
        scope: data.scope,
        scope_id: data.scope_id,
        author: data.author,
        author_bot: data.author_bot,
        acting: data.acting,
        source: data.source,
        source_kind: data.source_kind,
        text: data.text,
        at: event.at,
        seq: event.seq,
        superseded: false,
        superseded_by: None,
    });
    Ok(())
}

/// Removes a Memory entry under the Bot or User's authority.
pub(super) fn apply_removed(
    state: &mut State,
    event: &Event,
    data: MemoryRemoved,
) -> Result<(), String> {
    let position = state
        .memories
        .iter()
        .position(|entry| entry.memory == data.memory)
        .ok_or("a removed memory entry must exist")?;
    if state.memories[position].superseded {
        return Err("a removed memory entry must still apply".to_owned());
    }
    let entry = state.memories[position].clone();
    let orphaned = state.memory_orphaned(&entry);
    let owner = state
        .bots
        .get(&entry.bot)
        .map(|bot| bot.owner)
        .ok_or("a memory entry must belong to an existing Bot")?;
    match event.author {
        // The Bot removes a note it wrote for the User it acts for; it never
        // removes a rule on its own.
        Author::Bot(bot) => {
            if bot != entry.bot {
                return Err("the Bot removes only its own memory".to_owned());
            }
            let acting = event
                .acting
                .ok_or("a Bot's removal names the User it acts for")?;
            if entry.kind != MemoryKind::Note
                || !entry.author_bot
                || (!orphaned && !state.may_remove_memory(&entry, acting))
            {
                return Err("a Bot removes only a note it may clear".to_owned());
            }
        }
        Author::User(user) => {
            let acting = event.acting.unwrap_or(user);
            if !orphaned && !entry.removable_by(acting, owner) {
                return Err("only an entry its remover may clear".to_owned());
            }
        }
    }
    state.memories.remove(position);
    Ok(())
}

/// Records the answer a Run's Memory call received.
pub(super) fn apply_answered(
    state: &mut State,
    event: &Event,
    data: MemoryAnswered,
) -> Result<(), String> {
    let (bot, acting) = state
        .runs
        .get(&data.run)
        .map(|run| (run.bot, run.acting))
        .ok_or("a memory answer must belong to an existing run")?;
    if !matches!(event.author, Author::Bot(author) if author == bot) {
        return Err("a memory answer is written by the run's Bot".to_owned());
    }
    if event.acting != Some(acting) {
        return Err("a memory answer names the User the run acts for".to_owned());
    }
    if data.call.trim().is_empty() {
        return Err("a memory answer names its call".to_owned());
    }
    if state
        .memory_answers
        .insert((data.run, data.step, data.call), data.answer)
        .is_some()
    {
        return Err("a memory answer is recorded once".to_owned());
    }
    Ok(())
}

impl State {
    /// Returns whether an entry points at a Chat or Group the record no longer
    /// holds.
    ///
    /// Removing a Group or a User leaves the entry in the record so a later
    /// `MemoryRemoved` or `replaces` still applies; every read filters it out.
    #[must_use]
    pub(crate) fn memory_orphaned(&self, entry: &MemoryView) -> bool {
        match entry.scope {
            MemoryScope::Owner => false,
            MemoryScope::User => entry
                .scope_id
                .is_none_or(|chat| !self.chats.contains_key(&chat)),
            MemoryScope::Group => entry
                .scope_id
                .is_none_or(|group| !self.groups.contains_key(&group)),
        }
    }

    /// Returns whether the Bot's memory tool may clear an entry for one User.
    ///
    /// The owner clears any entry. Another User clears the rules their own
    /// words gave, the notes the Bot wrote while acting for them, and, in a
    /// Group they may post in, a Group note another member's turn wrote. A
    /// direct command or the panel asks [`MemoryView::removable_by`] instead,
    /// because a User acting alone does not merge another member's Group note.
    #[must_use]
    pub fn may_remove_memory(&self, entry: &MemoryView, acting: Id) -> bool {
        let Some(bot) = self.bots.get(&entry.bot) else {
            return false;
        };
        if acting == bot.owner {
            return true;
        }
        match entry.kind {
            MemoryKind::Rule => entry.author == acting,
            MemoryKind::Note => {
                entry.author_bot
                    && (entry.acting == acting
                        || (entry.scope == MemoryScope::Group
                            && entry.scope_id.is_some_and(|group| {
                                self.group_role(group, acting)
                                    .is_some_and(|role| role.includes(GroupRole::Post))
                            })))
            }
        }
    }

    /// Returns every memory entry of one Bot, a replaced entry included.
    #[must_use]
    pub fn memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        self.memories
            .iter()
            .filter(|entry| entry.bot == bot && !self.memory_orphaned(entry))
            .collect()
    }

    /// Returns the memory entries of one Bot that still apply.
    #[must_use]
    pub fn active_memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        self.memories
            .iter()
            .filter(|entry| entry.bot == bot && !entry.superseded && !self.memory_orphaned(entry))
            .collect()
    }

    /// Returns the bytes of one kind one Bot's memory holds in one scope.
    ///
    /// Each `(Bot, scope, scope_id)` has its own budget, because a request
    /// injects at most one scope's entries.
    #[must_use]
    pub fn memory_used_in(
        &self,
        bot: Id,
        scope: MemoryScope,
        scope_id: Option<Id>,
        kind: MemoryKind,
    ) -> usize {
        self.memories
            .iter()
            .filter(|entry| {
                entry.bot == bot
                    && !entry.superseded
                    && !self.memory_orphaned(entry)
                    && entry.kind == kind
                    && entry.scope == scope
                    && entry.scope_id == scope_id
            })
            .map(|entry| entry.text.len())
            .sum()
    }

    /// Returns the answer one memory tool call recorded, when it has one.
    ///
    /// The answer is keyed by the run, the step, and the call's identifier, so
    /// a replay finds the exact text the Model read and does not run the call
    /// again.
    #[must_use]
    pub fn memory_answer(&self, run: Id, step: u32, call: &str) -> Option<&str> {
        self.memory_answers
            .get(&(run, step, call.to_owned()))
            .map(String::as_str)
    }

    /// Returns whether a User reads a memory entry's text.
    ///
    /// The owner reads the entries of the owner's Chats; another User reads
    /// the entries that are theirs, including the notes the Bot wrote while
    /// acting for them. Everyone who may remove an entry reads it.
    #[must_use]
    pub fn reads_memory(&self, entry: &MemoryView, viewer: Id) -> bool {
        let Some(bot) = self.bots.get(&entry.bot) else {
            return false;
        };
        if entry.author == viewer || (entry.author_bot && entry.acting == viewer) {
            return true;
        }
        match entry.scope {
            MemoryScope::Owner => viewer == bot.owner,
            MemoryScope::User => entry
                .scope_id
                .and_then(|scope| self.chats.get(&scope))
                .is_some_and(|chat| chat.owner == viewer),
            MemoryScope::Group => entry
                .scope_id
                .is_some_and(|group| self.user_in_group(group, viewer)),
        }
    }
}
