//! How Conversations project the content and Runs a User reads.
//!
//! A Chat or Group follows the runs queued in it. The index keeps every
//! active waiting or working Run in order, plus whether the last Run ended in
//! failure, so a long record costs one entry per Conversation rather than one
//! per ended Run. A view selects the oldest active Run it displays; a Group
//! also lists all of them. This family owns that index, the Chat and Group
//! views projected from it, and the Files, Messages, and compactions beside
//! it.

use std::collections::BTreeSet;

use neha::id::Id;
use neha::record::{
    Author, ChatCreated, Compacted, Event, FileAdded, MessageAdded, PAGE_CARD_KIND,
    PageCardReference,
};
use neha::seq::Seq;
use serde::{Deserialize, Serialize};

use super::{
    ChatStatus, ChatView, CompactionView, FileView, Lookup, MessageView, RunStatus, State,
    StateAccess, ThreadReplyView, ThreadSummary, ThreadView, optional, required,
    speaks_to_the_model,
};

/// The runs one Chat follows, for the state the projection shows.
///
/// The index holds what the state needs and nothing per run that ended: the
/// oldest run waiting for an approval, the oldest queued or working run, and
/// whether the last run event that ended a run ended it in failure. A Space
/// with a long record therefore keeps one index entry per Chat, not one per
/// run, and projecting an event reads no earlier run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ChatRuns {
    /// The runs that wait for an approval, oldest first.
    pub(super) waiting: BTreeSet<(Seq, Id)>,
    /// The runs that are queued or working, oldest first.
    pub(super) working: BTreeSet<(Seq, Id)>,
    /// The active Runs that work beside this Conversation, in no order.
    ///
    /// A quiet watcher and a Subagent Run never name their Conversation's
    /// state, so they stay out of [`Self::waiting`] and [`Self::working`]. They
    /// are still Runs of the Bot that started them, so the index remembers
    /// them: a cascade that deletes that Bot must not miss them, and it may not
    /// scan every Run view to find them.
    #[serde(default)]
    pub(super) beside: BTreeSet<Id>,
    /// Whether the latest event that ended a run in this Chat failed it.
    ///
    /// The flag follows the record's order, not a run's place in the queue:
    /// a later success does not hide an earlier failure and a newer failure
    /// outlives an older success until the next run begins.
    pub(crate) failed: bool,
}

impl ChatRuns {
    /// Follows a run at its current state.
    pub(crate) fn follow(&mut self, run: Id, seq: Seq, status: RunStatus) {
        let entry = (seq, run);
        match status {
            RunStatus::Waiting => {
                self.working.remove(&entry);
                self.waiting.insert(entry);
            }
            RunStatus::Queued | RunStatus::Running => {
                self.waiting.remove(&entry);
                self.working.insert(entry);
            }
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {
                self.waiting.remove(&entry);
                self.working.remove(&entry);
                self.failed = status == RunStatus::Failed;
            }
        }
    }

    /// Follows a Run that works beside its Conversation.
    pub(crate) fn follow_beside(&mut self, run: Id, status: RunStatus) {
        match status {
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting => {
                self.beside.insert(run);
            }
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {
                self.beside.remove(&run);
            }
        }
    }

    /// Whether this Conversation still has any active Run.
    pub(crate) fn has_active(&self) -> bool {
        !self.waiting.is_empty() || !self.working.is_empty() || !self.beside.is_empty()
    }

    /// Whether one of the Runs a cascade removes is still active here.
    pub(crate) fn has_active_in(&self, runs: &BTreeSet<Id>) -> bool {
        self.waiting
            .iter()
            .chain(&self.working)
            .any(|(_, run)| runs.contains(run))
            || self.beside.iter().any(|run| runs.contains(run))
    }

    /// Drops any index entry a cascade removed, reporting whether it did.
    pub(crate) fn remove_runs(&mut self, runs: &BTreeSet<Id>) -> bool {
        let before = self.waiting.len() + self.working.len() + self.beside.len();
        self.waiting.retain(|(_, run)| !runs.contains(run));
        self.working.retain(|(_, run)| !runs.contains(run));
        self.beside.retain(|run| !runs.contains(run));
        before != self.waiting.len() + self.working.len() + self.beside.len()
    }
}

/// Creates the one Chat a User has with a Bot.
pub(super) fn apply_created<S: StateAccess>(
    state: &mut S,
    data: ChatCreated,
) -> Result<(), String> {
    // A Chat belongs to its User: the Bot must exist, the Chat's owner must be
    // one it allows, and one User has at most one Chat with one Bot.
    let bot = state
        .bot(&data.bot)
        .ok_or("a Chat must belong to an existing Bot")?;
    if !bot.access.allows(bot.owner, data.owner) {
        return Err("a Chat's User must be allowed by its Bot".to_owned());
    }
    if state.chat(&data.chat).is_some() {
        return Err("a Chat is created once".to_owned());
    }
    if state
        .chats()
        .any(|chat| chat.bot == data.bot && chat.owner == data.owner)
    {
        return Err("a User has at most one Chat with a Bot".to_owned());
    }
    state.insert_chat(
        data.chat,
        ChatView {
            id: data.chat,
            owner: data.owner,
            bot: data.bot,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
        },
    );
    state.insert_chat_runs(data.chat, ChatRuns::default());
    Ok(())
}

/// Adds a File to an existing Chat or Group.
pub(super) fn apply_file_added<S>(
    state: &mut S,
    event: &Event,
    data: FileAdded,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.chat(&data.chat).is_none() && state.group(&data.chat).is_none() {
        return Err("a File must belong to an existing Conversation".to_owned());
    }
    state.push_file(FileView {
        id: data.file,
        chat: data.chat,
        name: data.name,
        media_type: data.media_type,
        size: data.size,
        sha256: data.sha256,
        author: event.author,
        acting: event.acting,
        at: event.at,
        seq: event.seq,
    });
    Ok(())
}

/// Adds a Message and validates its Conversation, Reply, Files, and Page Card.
pub(super) fn apply_message_added<S>(
    state: &mut S,
    event: &Event,
    data: MessageAdded,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.chat(&data.chat).is_none() && state.group(&data.chat).is_none() {
        return Err("a Message must belong to an existing Conversation".to_owned());
    }
    if data.handoff.is_some()
        && (state.group(&data.chat).is_none() || !matches!(event.author, Author::Bot(_)))
    {
        return Err("a handoff is a Bot Message in a Group".to_owned());
    }
    if let Some(handoff) = &data.handoff {
        let Author::Bot(source) = event.author else {
            return Err("a handoff names its source Bot".to_owned());
        };
        let root = required(
            state.message(handoff.root, data.chat),
            "a handoff root Message must exist",
        )?;
        let Some(target) = handoff.path.last() else {
            return Err("a handoff names its target".to_owned());
        };
        if root.chat != data.chat
            || handoff.path.iter().rev().nth(1) != Some(&source)
            || target == &source
            || data.mentions.len() != 1
            || data.mentions[0] != *target
        {
            return Err("a handoff keeps its root, source, and target in the Group".to_owned());
        }
        if let Some(run_id) = data.run {
            let run = required(state.run(&run_id), "a handoff names its source Run")?;
            let source_message = required(
                state.message(run.message, data.chat),
                "a handoff source Message must exist",
            )?;
            let continues = match &source_message.handoff {
                Some(previous) => {
                    previous.root == handoff.root
                        && previous.hop + 1 == handoff.hop
                        && handoff.path.starts_with(&previous.path)
                }
                None => {
                    handoff.root == source_message.id
                        && handoff.hop == 1
                        && handoff.path == [source, *target]
                }
            };
            if !continues
                || run.bot != source
                || run.chat != data.chat
                || event.acting != Some(run.acting)
            {
                return Err("a handoff keeps its source Run and Acting User".to_owned());
            }
        }
    }
    if let Some(reply) = data.reply_to
        && optional(state.message(reply, data.chat))?.is_none()
    {
        return Err("a Reply must name a Message in the same Conversation".to_owned());
    }
    if let Some(file) = data.file
        && optional(state.file_of(data.chat, file))?.is_none()
    {
        return Err("a Message's File must belong to its Chat".to_owned());
    }
    if let Some(file) = data.card.as_ref().and_then(|card| card.file)
        && optional(state.file_of(data.chat, file))?.is_none()
    {
        return Err("a Card's File must belong to its Message's Chat".to_owned());
    }
    if let Some(card) = &data.card
        && card.kind == PAGE_CARD_KIND
    {
        let Some(input) = &card.input else {
            return Err("a Page Card must name its Page".to_owned());
        };
        let reference: PageCardReference = serde_json::from_value(input.clone())
            .map_err(|_| "a Page Card must name its Page and version".to_owned())?;
        let page = required(
            state.page(&reference.page),
            "a Page Card must name an existing Page",
        )?;
        if reference.version == 0 || reference.version > page.view.current_version {
            return Err("a Page Card must name a saved Page version".to_owned());
        }
    }
    let thread_id = if state.chat(&data.chat).is_some() {
        None
    } else {
        Some(match data.reply_to {
            None => {
                let source = match data.run {
                    Some(run) => optional(state.run(&run))?,
                    None => None,
                };
                match source {
                    Some(run) => optional(state.message(run.message, data.chat))?
                        .and_then(|message| message.thread_id)
                        .unwrap_or(data.message),
                    None => data.message,
                }
            }
            Some(parent) => optional(state.message(parent, data.chat))?
                .and_then(|message| message.thread_id)
                .unwrap_or(parent),
        })
    };
    let message = MessageView {
        id: data.message,
        chat: data.chat,
        author: event.author,
        acting: event.acting,
        text: data.text,
        file: data.file,
        card: data.card,
        app_context: data.app_context,
        at: event.at,
        seq: event.seq,
        run: data.run,
        runs: data.runs,
        mentions: data.mentions,
        all_bots: data.all_bots,
        thread_id,
        reply_to: data.reply_to,
        handoff: data.handoff,
        compacted: Some(false),
        compacted_summary: None,
        run_summary: None,
    };
    // Every MessageAdded applies its Thread update, even when a retried write
    // reuses an ID: the direct replay and a split batch must agree.
    state.push_message(message.clone());
    apply_thread_message(state, &message)?;
    Ok(())
}

/// Records a Group Message in its Thread's summary.
pub(super) fn apply_thread_message<S: StateAccess>(
    state: &mut S,
    message: &MessageView,
) -> Result<(), String> {
    let Some(thread) = message.thread_id else {
        return Ok(());
    };
    let preview = preview_line(&message.text);
    let card = message.card.as_ref().map(|card| card.kind.clone());
    if message.id == thread {
        state.insert_group_thread(
            message.chat,
            thread,
            ThreadView {
                id: thread,
                chat: message.chat,
                author: message.author,
                preview,
                card,
                file: message.file,
                created: message.at,
                created_seq: message.seq,
                reply_count: 0,
                latest: None,
                participants: vec![message.author],
                last_activity: message.at,
                last_activity_seq: message.seq,
            },
        );
        return Ok(());
    }
    let Some(view) = optional(state.group_thread_mut(message.chat, thread))? else {
        return Ok(());
    };
    view.reply_count = view.reply_count.saturating_add(1);
    if !view.participants.contains(&message.author) {
        view.participants.push(message.author);
    }
    view.latest = Some(ThreadReplyView {
        author: message.author,
        preview,
        card,
        file: message.file,
        at: message.at,
        seq: message.seq,
    });
    view.last_activity = message.at;
    view.last_activity_seq = message.seq;
    Ok(())
}

/// The first line of a Message, bounded for a Thread's list row.
fn preview_line(text: &str) -> String {
    const MAX_PREVIEW_BYTES: usize = 240;
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut end = line.len().min(MAX_PREVIEW_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

/// Moves a compaction boundary forward over one of the Chat's Messages.
pub(super) fn apply_compacted<S>(
    state: &mut S,
    event: &Event,
    data: Compacted,
) -> Result<(), String>
where
    S: StateAccess,
{
    let acting = event
        .acting
        .ok_or("a compaction names the User the Bot acts for")?;
    if !matches!(event.author, Author::Bot(author) if author == data.bot) {
        return Err("a compaction is written by its Bot".to_owned());
    }
    let key = if state.group(&data.chat).is_some() {
        let thread = data.thread.ok_or("a Group compaction names its Thread")?;
        if state.user(&acting).is_none()
            || !state
                .bot_role(data.chat, data.bot)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err("a Group compaction names an existing Bot and User".to_owned());
        }
        let message = state
            .message_at(data.chat, data.up_to_seq)
            .map_err(|error| error.to_string())?
            .ok_or("a compaction ends at one of the Group's Messages")?;
        if message.thread_id != Some(thread) {
            return Err("a Group compaction ends inside its Thread".to_owned());
        }
        (data.chat, Some(thread), data.bot)
    } else {
        if data.thread.is_some() {
            return Err("a Chat compaction names no Thread".to_owned());
        }
        let chat = state
            .chat(&data.chat)
            .ok_or("a compaction must belong to an existing Chat")?;
        if chat.bot != data.bot {
            return Err("a compaction names the Chat's Bot".to_owned());
        }
        if chat.owner != acting {
            return Err("a compaction is written for the Chat's owner".to_owned());
        }
        if state
            .message_at(data.chat, data.up_to_seq)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("a compaction ends at one of the Chat's Messages".to_owned());
        }
        (data.chat, None, data.bot)
    };
    if let Some(current) = optional(state.compaction(&key))?
        && data.up_to_seq <= current.up_to_seq
    {
        return Err("a compaction advances the boundary".to_owned());
    }
    state.insert_compaction(
        key,
        CompactionView {
            chat: data.chat,
            thread: data.thread,
            bot: data.bot,
            up_to_seq: data.up_to_seq,
            summary: data.summary,
            seq: event.seq,
        },
    );
    Ok(())
}

impl State {
    /// Shows the state a Chat's runs project.
    #[cfg(test)]
    pub(super) fn project_chat_view(&mut self, chat: Id) -> Result<(), String> {
        StateAccess::project_chat_view(self, chat)
    }

    /// Rebuilds the beside-Run index a snapshot written before it existed
    /// omits, from the Run views the snapshot still carries.
    #[cfg(feature = "postgres")]
    pub(crate) fn rebuild_beside_runs(&mut self) {
        let beside = self
            .runs
            .values()
            .filter(|run| run.quiet || run.subagent.is_some())
            .filter(|run| {
                matches!(
                    run.status,
                    RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                )
            })
            .map(|run| (run.chat, run.id))
            .collect::<Vec<_>>();
        for (chat, run) in beside {
            self.chat_runs.entry(chat).or_default().beside.insert(run);
        }
    }
}

impl State {
    /// Returns the User's own Chat with a Bot, when it exists.
    #[must_use]
    pub fn chat_with(&self, bot: Id, account: Id) -> Option<&ChatView> {
        self.chats
            .values()
            .find(|chat| chat.bot == bot && chat.owner == account)
    }

    /// Returns a File in a Conversation the User can read.
    #[must_use]
    pub fn owned_file(&self, file: Id, owner: Id) -> Option<&FileView> {
        self.files.iter().find(|view| {
            view.id == file
                && (self.owned_chat(view.chat, owner).is_some()
                    || self.reads_group(view.chat, owner).is_some())
        })
    }

    /// Returns a File of a Chat.
    #[must_use]
    pub fn file_of(&self, chat: Id, file: Id) -> Option<&FileView> {
        match StateAccess::file_of(self, chat, file) {
            Lookup::Loaded(view) => Some(view),
            Lookup::Absent | Lookup::NotLoaded(_) => None,
        }
    }

    /// Returns a Chat's Messages after a cursor.
    ///
    /// Every Message stays in the collection; the one a compaction ends at carries
    /// `compacted: true` so a reader sees where the summary starts, and
    /// carries that summary as `compacted_summary`.
    #[must_use]
    pub fn messages_of(&self, chat: Id, from: Option<Seq>) -> Vec<MessageView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.messages
            .iter()
            .filter(|message| message.chat == chat && message.seq > after)
            .map(|message| {
                let boundary = if self.groups.contains_key(&chat) {
                    None
                } else {
                    self.compaction(chat)
                };
                let at_boundary = boundary.is_some_and(|view| view.up_to_seq == message.seq);
                MessageView {
                    compacted: Some(at_boundary),
                    compacted_summary: boundary
                        .filter(|_| at_boundary)
                        .map(|view| view.summary.clone()),
                    ..message.clone()
                }
            })
            .collect()
    }

    /// Returns one Message in a Conversation.
    ///
    /// A repeated Message ID may name several cursors. This is the old
    /// positional read: the earliest entry, in cursor order.
    #[must_use]
    pub fn message(&self, id: Id, chat: Id) -> Option<&MessageView> {
        self.messages.get_first(id, chat)
    }

    /// Returns one Thread of a Group.
    #[must_use]
    pub fn thread(&self, group: Id, root: Id) -> Option<&ThreadView> {
        self.group_threads
            .get(&group)
            .and_then(|threads| threads.get(&root))
    }

    /// Returns a Group's Threads, most recently active first.
    #[must_use]
    pub fn threads_of(&self, group: Id) -> Vec<ThreadSummary> {
        let mut threads = self
            .group_threads
            .get(&group)
            .map(|threads| threads.values().collect::<Vec<_>>())
            .unwrap_or_default();
        threads.sort_by(|left, right| {
            right
                .last_activity_seq
                .cmp(&left.last_activity_seq)
                .then_with(|| right.id.cmp(&left.id))
        });
        threads
            .into_iter()
            .map(|thread| ThreadSummary {
                thread: thread.clone(),
                status: self.thread_status(group, thread.id),
                background: Some(self.background_for_thread(group, thread.id, None)),
            })
            .collect()
    }

    /// Returns a Chat's current compaction boundary, when it has one.
    #[must_use]
    pub fn compaction(&self, chat: Id) -> Option<&CompactionView> {
        self.compactions
            .iter()
            .find_map(|((entry_chat, thread, _), view)| {
                (*entry_chat == chat && thread.is_none()).then_some(view)
            })
    }

    /// Returns a Group Thread's current compaction boundary for one Bot.
    #[must_use]
    pub fn thread_compaction(&self, chat: Id, thread: Id, bot: Id) -> Option<&CompactionView> {
        self.compactions.get(&(chat, Some(thread), bot))
    }

    /// Returns a Chat's Files after a cursor.
    #[must_use]
    pub fn files_of(&self, chat: Id, from: Option<Seq>) -> Vec<&FileView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.files
            .iter()
            .filter(|file| file.chat == chat && file.seq > after)
            .collect()
    }

    /// Builds the Model history for a Chat between two cursors.
    ///
    /// The span starts after `after` and ends at `until`, both inclusive of
    /// the text a request already projects: a compaction replaces everything
    /// up to its boundary with one summary, so the Messages after it are the
    /// ones a request reads.
    #[must_use]
    pub fn history_between(&self, chat: Id, after: Seq, until: Seq) -> Vec<(Author, String)> {
        self.messages
            .iter()
            .filter(|message| message.chat == chat && message.seq > after && message.seq <= until)
            .filter(|message| speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Builds the Model history for a Chat, oldest first.
    ///
    /// A Message that carries a File ends with a line that names the File, so
    /// the Model can take it into its Workspace. A Message that carries only
    /// a Card says nothing the Model could read, so it is left out.
    #[must_use]
    pub fn history(&self, chat: Id) -> Vec<(Author, String)> {
        self.messages
            .iter()
            .filter(|message| message.chat == chat)
            .filter(|message| speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Returns what the Model reads for one Message.
    pub(crate) fn model_text(&self, message: &MessageView) -> String {
        let mut text = self.message_text(message.chat, &message.text, message.file);
        // The context travels with this Message, so a steer or a history read
        // sees it exactly when it consumes the Message.
        text.push_str(&super::app_context_prompt(&message.app_context));

        text
    }

    /// Renders Message text and an optional File from the same Conversation.
    pub(crate) fn message_text(&self, chat: Id, text: &str, file_id: Option<Id>) -> String {
        let Some(file) = file_id.and_then(|file| self.file_of(chat, file)) else {
            return text.to_owned();
        };
        let line = format!(
            "[File id={} name={:?} type={} size={}]",
            file.id, file.name, file.media_type, file.size
        );
        if text.trim().is_empty() {
            line
        } else {
            format!("{text}\n\n{line}")
        }
    }
}
