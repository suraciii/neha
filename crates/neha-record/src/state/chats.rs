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
    Author, ChatCreated, Compacted, Event, FileAdded, FileDeleted, MessageAdded, PAGE_CARD_KIND,
    PageCardReference, TASK_CARD_KIND, TASK_DETAIL_CARD_KIND, TASK_LIST_CARD_KIND,
    TaskCardReference, TaskDetailCardInput, TaskListCardInput, VIEW_CARD_KIND, ViewCardInput,
    WIDGET_CARD_KIND, WidgetCardInput,
};
use neha::seq::Seq;
use serde::{Deserialize, Serialize};

use super::{
    ChatStatus, ChatView, ColdAccess, CompactionView, FileView, Lookup, MessageView, RunStatus,
    State, StateAccess, ThreadReplyView, ThreadView, optional, required, required_run, run_at,
    run_mut_at,
};

/// The runs one Chat follows, for the state the projection shows.
///
/// The index holds what the state needs and nothing per run that ended: the
/// oldest waiting run (Approval, Question, Credential request, or screen wait),
/// the oldest queued or working run, and
/// whether the last run event that ended a run ended it in failure. A Space
/// with a long record therefore keeps one index entry per Chat, not one per
/// run, and projecting an event reads no earlier run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatRuns {
    /// The runs currently waiting on a User response or screen control, oldest first.
    pub waiting: BTreeSet<(Seq, Id)>,
    /// The runs that are queued or working, oldest first.
    pub working: BTreeSet<(Seq, Id)>,
    /// Whether the latest event that ended a run in this Chat failed it.
    ///
    /// The flag follows the record's order, not a run's place in the queue:
    /// a later success does not hide an earlier failure and a newer failure
    /// outlives an older success until the next run begins.
    pub failed: bool,
}

impl ChatRuns {
    /// Follows a run at its current state.
    pub fn follow(&mut self, run: Id, seq: Seq, status: RunStatus) {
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
            work_plan_summary: None,
            work_plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
        },
    );
    state.insert_chat_runs(data.chat, ChatRuns::default());
    Ok(())
}

/// Adds a File to an existing Chat or Group.
pub(super) fn apply_file_added<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: FileAdded,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    if state.container_kind(data.chat).is_none() {
        return Err("a File must belong to an existing Conversation".to_owned());
    }
    cold.push_file(FileView {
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

/// Removes one File from a standalone Board's Library.
pub(super) fn apply_file_deleted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: FileDeleted,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Author::User(actor) = event.author else {
        return Err("only a User removes a Library File".to_owned());
    };
    if event.acting.is_some() {
        return Err("a Library File deletion cannot carry an acting User".to_owned());
    }
    let file_author = match cold.file(&(data.file, data.chat)) {
        Lookup::Loaded(file) => file.author,
        Lookup::Absent => return Err("no such File".to_owned()),
        Lookup::NotLoaded(_) => return Err("the File was not loaded".to_owned()),
    };
    if !state.can_delete_board_file(data.chat, file_author, actor) {
        return Err(
            "only the uploader or a Board manager removes a File from an active Board".to_owned(),
        );
    }
    cold.remove_file(&(data.file, data.chat), event.seq);
    Ok(())
}

/// Adds a Message and validates its Conversation, Reply, Files, and Page Card.
pub(super) fn apply_message_added<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: MessageAdded,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    if state.container_kind(data.chat).is_none() {
        return Err("a Message must belong to an existing Conversation".to_owned());
    }
    if data.handoff.is_some()
        // Handoffs require a Thread, whether the container is a Group or Board.
        && (!state.is_threaded_container(data.chat) || !matches!(event.author, Author::Bot(_)))
    {
        return Err("a handoff is a Bot Message in a Group".to_owned());
    }
    if let Some(handoff) = &data.handoff {
        let Author::Bot(source) = event.author else {
            return Err("a handoff names its source Bot".to_owned());
        };
        let root = required(
            cold.message(handoff.root, data.chat),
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
            let run = required_run(state, cold, run_id, "a handoff names its source Run")?;
            let source_message = required(
                cold.message(run.message, data.chat),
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
        && optional(cold.message(reply, data.chat))?.is_none()
    {
        return Err("a Reply must name a Message in the same Conversation".to_owned());
    }
    let files = neha::record::canonical_message_files(data.file, &data.files);
    for file in &files {
        if optional(cold.file_of(data.chat, *file))?.is_none() {
            return Err("a Message's File must belong to its Chat".to_owned());
        }
    }
    if let Some(file) = data.card.as_ref().and_then(|card| card.file)
        && optional(cold.file_of(data.chat, file))?.is_none()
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
            cold.page(&reference.page),
            "a Page Card must name an existing Page",
        )?;
        if reference.version == 0 || reference.version > page.view.current_version {
            return Err("a Page Card must name a saved Page version".to_owned());
        }
    }
    let thread_id = if !state.is_threaded_container(data.chat) {
        None
    } else {
        Some(match data.reply_to {
            None => {
                let source = match data.run {
                    Some(run) => run_at(state, cold, run)?,
                    None => None,
                };
                match source {
                    Some(run) => optional(cold.message(run.message, data.chat))?
                        .and_then(|message| message.thread_id)
                        .or(run.thread_id)
                        .unwrap_or(data.message),
                    None => data.message,
                }
            }
            Some(parent) => optional(cold.message(parent, data.chat))?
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
        file: files.first().copied(),
        files,
        card: data.card,
        task_status: None,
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
        automation: data.automation,
        source_channel: data.source_channel,
    };
    // Every MessageAdded applies its Thread update, even when a retried write
    // reuses an ID: the direct replay and a split batch must agree.
    if message.handoff.is_some()
        && let Some(run_id) = message.run
        && run_at(state, cold, run_id)?.is_some_and(|run| run.status.is_active())
    {
        state.insert_handed_off_run(run_id);
    }
    cold.push_message(message.clone());
    if let Some(tid) = message.thread_id {
        for run_id in message.run.into_iter().chain(message.runs.iter().copied()) {
            let needs_thread = run_at(state, cold, run_id)?.is_some_and(|run| {
                run.chat == message.chat
                    && run.thread_id.is_none()
                    && (run.message == message.id
                        || (message.run == Some(run_id)
                            && (run.origin == neha::record::RunOrigin::Automation
                                || (run.origin == neha::record::RunOrigin::SubagentDelivery
                                    && run.origin_automation.is_some()))
                            && run.status.is_active()))
            });
            if needs_thread {
                let run = run_mut_at(state, cold, run_id, "a Thread run must exist")?;
                run.thread_id = Some(tid);
                let is_active = run.status.is_active();
                if is_active {
                    state.follow_run(run_id)?;
                }
            }
        }
    }
    apply_thread_message(cold, &message)?;
    Ok(())
}

/// Records a Group Message in its Thread's summary.
pub(super) fn apply_thread_message<C: ColdAccess>(
    cold: &mut C,
    message: &MessageView,
) -> Result<(), String> {
    let Some(thread) = message.thread_id else {
        return Ok(());
    };
    let preview = {
        let line = preview_line(&message.text);
        if line.is_empty() {
            card_summary(message.card.as_ref())
                .map(|summary| preview_line(&summary))
                .unwrap_or_default()
        } else {
            line
        }
    };
    let card = message.card.as_ref().map(|card| card.kind.clone());
    if message.id == thread {
        cold.insert_group_thread(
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
                archived_at: None,
                work_plan_summary: None,
                work_plan: None,
            },
        );
        return Ok(());
    }
    let Some(view) = optional(cold.group_thread_mut(message.chat, thread))? else {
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
pub(super) fn apply_compacted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: Compacted,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let acting = event
        .acting
        .ok_or("a compaction names the User the Bot acts for")?;
    if !matches!(event.author, Author::Bot(author) if author == data.bot) {
        return Err("a compaction is written by its Bot".to_owned());
    }
    // Compaction is scoped to the Thread on Boards as well as Groups.
    let key = if state.is_threaded_container(data.chat) {
        let thread = data.thread.ok_or("a Group compaction names its Thread")?;
        if state.user(&acting).is_none()
            || !state
                .bot_container_role(data.chat, data.bot)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err("a Group compaction names an existing Bot and User".to_owned());
        }
        let message = compaction_boundary_message(cold, data.chat, data.up_to_seq)?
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
        if compaction_boundary_message(cold, data.chat, data.up_to_seq)?.is_none() {
            return Err("a compaction ends at one of the Chat's Messages".to_owned());
        }
        (data.chat, None, data.bot)
    };
    if let Some(current) = optional(cold.compaction(&key))?
        && data.up_to_seq <= current.up_to_seq
    {
        return Err("a compaction advances the boundary".to_owned());
    }
    cold.insert_compaction(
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

/// Reads the Message a compaction boundary must end at.
///
/// The projection snapshot carries the cursor rows cold-read for the batch;
/// the cold store answers from the snapshot and any same-batch Message when
/// the snapshot has nothing to show.
fn compaction_boundary_message<C: ColdAccess>(
    cold: &C,
    chat: Id,
    up_to_seq: Seq,
) -> Result<Option<&MessageView>, String> {
    cold.message_at(chat, up_to_seq)
        .map_err(|error| error.to_string())
}

impl State {
    /// Shows the state a Chat's runs project.
    #[cfg(test)]
    pub(super) fn project_chat_view(&mut self, chat: Id) -> Result<(), String> {
        StateAccess::project_chat_view(self, chat)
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
}

/// Returns the authoritative plain-text rendering of a `view` Card, if present.
#[must_use]
pub fn view_card_plain_text(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    if card.kind != VIEW_CARD_KIND {
        return None;
    }
    let input = ViewCardInput::from_json_value(card.input.as_ref()?).ok()?;
    let text = input.plain_text();
    (!text.trim().is_empty()).then_some(text)
}

/// Returns the single-line summary of a `view` Card for Thread previews and
/// model history references.
#[must_use]
pub fn view_card_summary(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    if card.kind != VIEW_CARD_KIND {
        return None;
    }
    let input = ViewCardInput::from_json_value(card.input.as_ref()?).ok()?;
    let summary = input.summary_line();
    (!summary.trim().is_empty()).then_some(summary)
}

/// Returns the authoritative plain-text rendering of a `widget` Card, if present.
#[must_use]
pub fn widget_card_plain_text(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    if card.kind != WIDGET_CARD_KIND {
        return None;
    }
    let input = WidgetCardInput::from_json_value(card.input.as_ref()?).ok()?;
    let text = input.plain_text();
    (!text.trim().is_empty()).then_some(text)
}

/// Returns the single-line summary of a `widget` Card for Thread and Chat previews.
#[must_use]
pub fn widget_card_summary(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    if card.kind != WIDGET_CARD_KIND {
        return None;
    }
    let input = WidgetCardInput::from_json_value(card.input.as_ref()?).ok()?;
    let summary = input.summary_line();
    (!summary.trim().is_empty()).then_some(summary)
}

/// Returns the compact history line for a `widget` Card replayed into later turns.
#[must_use]
pub fn widget_card_model_line(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    if card.kind != WIDGET_CARD_KIND {
        return None;
    }
    let input = WidgetCardInput::from_json_value(card.input.as_ref()?).ok()?;
    Some(input.model_history_line())
}

/// Returns the authoritative plain-text rendering of a Task Status Card, if present.
#[must_use]
pub fn task_status_card_plain_text(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    let input = card.input.as_ref()?;
    let text = match card.kind.as_str() {
        TASK_CARD_KIND => {
            let reference = TaskCardReference::from_json_value(input).ok()?;
            format!("{}\n{}", reference.title, reference.state.as_str())
        }
        TASK_LIST_CARD_KIND => {
            let list = TaskListCardInput::from_json_value(input).ok()?;
            let mut lines = vec![list.title];
            for item in &list.items {
                match item.state {
                    Some(state) => {
                        lines.push(format!("- {} ({})", item.title, state.as_str()));
                    }
                    None => lines.push(format!("- {}", item.title)),
                }
            }
            lines.join("\n")
        }
        TASK_DETAIL_CARD_KIND => {
            let detail = TaskDetailCardInput::from_json_value(input).ok()?;
            let mut lines = Vec::new();
            if let Some(failure) = &detail.failure {
                lines.push(failure.reason.clone());
            }
            for item in &detail.completed {
                lines.push(format!("- {}", item.text));
            }
            for step in &detail.next_steps {
                lines.push(format!("- {}", step.text));
            }
            if lines.is_empty() {
                return None;
            }
            lines.join("\n")
        }
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

/// Returns the single-line summary of a Task Status Card for previews.
#[must_use]
pub fn task_status_card_summary(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    let input = card.input.as_ref()?;
    let summary = match card.kind.as_str() {
        TASK_CARD_KIND => TaskCardReference::from_json_value(input).ok()?.title,
        TASK_LIST_CARD_KIND => TaskListCardInput::from_json_value(input).ok()?.title,
        TASK_DETAIL_CARD_KIND => {
            let detail = TaskDetailCardInput::from_json_value(input).ok()?;
            detail
                .failure
                .as_ref()
                .map(|failure| failure.reason.clone())
                .or_else(|| detail.completed.first().map(|item| item.text.clone()))
                .or_else(|| detail.next_steps.first().map(|step| step.text.clone()))
                .unwrap_or_default()
        }
        _ => return None,
    };
    let summary = preview_line(&summary);
    (!summary.trim().is_empty()).then_some(summary)
}

/// Returns the compact history line for a Task Status Card replayed into later turns.
#[must_use]
pub fn task_status_card_model_line(card: Option<&neha::record::CardData>) -> Option<String> {
    let card = card?;
    let input = card.input.as_ref()?;
    let line = match card.kind.as_str() {
        TASK_CARD_KIND => {
            let reference = TaskCardReference::from_json_value(input).ok()?;
            format!(
                "[Task status: {:?} ({})]",
                reference.title,
                reference.state.as_str()
            )
        }
        TASK_LIST_CARD_KIND => {
            let list = TaskListCardInput::from_json_value(input).ok()?;
            let items = list
                .items
                .iter()
                .map(|item| match item.state {
                    Some(state) => format!("{} ({})", item.title, state.as_str()),
                    None => item.title.clone(),
                })
                .collect::<Vec<_>>()
                .join("; ");
            format!("[Task list: {:?} — {items}]", list.title)
        }
        TASK_DETAIL_CARD_KIND => {
            let detail = TaskDetailCardInput::from_json_value(input).ok()?;
            let mut parts = Vec::new();
            if let Some(failure) = &detail.failure {
                parts.push(format!("failed: {}", failure.reason));
            }
            if !detail.completed.is_empty() {
                parts.push(format!(
                    "completed: {}",
                    detail
                        .completed
                        .iter()
                        .map(|item| item.text.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            if !detail.next_steps.is_empty() {
                parts.push(format!(
                    "next: {}",
                    detail
                        .next_steps
                        .iter()
                        .map(|step| step.text.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            if parts.is_empty() {
                return None;
            }
            format!(
                "[Task detail: {} — {}]",
                detail.state.as_str(),
                parts.join("; ")
            )
        }
        _ => return None,
    };
    Some(line)
}

/// Returns the single-line summary of a `view` or `widget` Card for previews.
#[must_use]
pub fn card_summary(card: Option<&neha::record::CardData>) -> Option<String> {
    view_card_summary(card)
        .or_else(|| widget_card_summary(card))
        .or_else(|| task_status_card_summary(card))
}

/// Returns one Message's searchable text: its prose plus any `view` or `widget` Card.
///
/// Used both when indexing `messages.text_folded` and when extracting search
/// snippets/previews so indexing and snippet rendering cannot drift.
#[must_use]
pub fn searchable_message_text(message: &MessageView) -> std::borrow::Cow<'_, str> {
    let card_text = view_card_plain_text(message.card.as_ref())
        .or_else(|| widget_card_plain_text(message.card.as_ref()))
        .or_else(|| task_status_card_plain_text(message.card.as_ref()));
    match card_text {
        Some(card_text) if message.text.trim().is_empty() => std::borrow::Cow::Owned(card_text),
        Some(card_text) => std::borrow::Cow::Owned(format!("{}\n\n{card_text}", message.text)),
        None => std::borrow::Cow::Borrowed(&message.text),
    }
}

/// Renders one Message (text, any `view` or `widget` Card, and its File lines)
/// as the Model reads it on later turns.
///
/// A `view` Card replays as one quoted single-line reference rather than an
/// expanded `[Card]` label:value block, so history never looks like a template
/// for hand-written Card prose. It falls back to the plain-text rendering when
/// no summary is available. The reference points at `read_history`, which
/// returns the Card's full text when the Model needs its details.
#[must_use]
pub fn format_message_for_model<'a>(
    message: &MessageView,
    files: impl IntoIterator<Item = &'a FileView>,
) -> String {
    let base = format_message_text(&message.text, files);
    let card_block = if let Some(summary) = view_card_summary(message.card.as_ref()) {
        let quoted = serde_json::to_string(&summary).unwrap_or_else(|_| format!("{summary:?}"));
        format!("[Card: {quoted} — details: read_history]")
    } else if let Some(card_text) = view_card_plain_text(message.card.as_ref()) {
        format!("[Card]\n{card_text}")
    } else if let Some(widget_line) = widget_card_model_line(message.card.as_ref()) {
        widget_line
    } else if let Some(task_line) = task_status_card_model_line(message.card.as_ref()) {
        task_line
    } else {
        return base;
    };
    if base.trim().is_empty() {
        card_block
    } else {
        format!("{base}\n\n{card_block}")
    }
}

/// Renders one Message for `search_history`/`read_history`/`group_read` tool
/// results, keeping the full plain text of a `view` Card.
///
/// This matches [`format_message_for_model`] (Files, widget Cards, and Task
/// Status Cards) except that a `view` Card expands through
/// [`view_card_plain_text`] instead of collapsing to its one-line summary, so a
/// later turn can look up Card details through history reads.
#[must_use]
pub fn format_message_for_tool_read<'a>(
    message: &MessageView,
    files: impl IntoIterator<Item = &'a FileView>,
) -> String {
    let base = format_message_text(&message.text, files);
    let card_block = if let Some(card_text) = view_card_plain_text(message.card.as_ref()) {
        format!("[Card]\n{card_text}")
    } else if let Some(widget_line) = widget_card_model_line(message.card.as_ref()) {
        widget_line
    } else if let Some(task_line) = task_status_card_model_line(message.card.as_ref()) {
        task_line
    } else {
        return base;
    };
    if base.trim().is_empty() {
        card_block
    } else {
        format!("{base}\n\n{card_block}")
    }
}

/// Renders Message text and its File lines without requiring Hot `State::files`.
///
/// This is the one place that formats a Message for the Model: every File is
/// named on its own line after the text, in order.
pub fn format_message_text<'a>(
    text: &str,
    files: impl IntoIterator<Item = &'a FileView>,
) -> String {
    let lines: Vec<String> = files
        .into_iter()
        .map(|file| {
            format!(
                "[File id={} name={:?} type={} size={}]",
                file.id, file.name, file.media_type, file.size
            )
        })
        .collect();
    let Some(block) = (!lines.is_empty()).then(|| lines.join("\n")) else {
        return text.to_owned();
    };
    if text.trim().is_empty() {
        block
    } else {
        format!("{text}\n\n{block}")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_thread_message, card_summary, format_message_for_model, format_message_for_tool_read,
        searchable_message_text, task_status_card_model_line,
    };
    use crate::state::{ColdAccess as _, ColdStore, MessageView};
    use neha::id::Id;
    use neha::record::{Author, CardData, VIEW_CARD_KIND};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use serde_json::json;

    #[test]
    fn view_card_formats_for_model_history_and_thread_preview() {
        let group = Id::new();
        let root_id = Id::new();
        let card = CardData {
            kind: VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(json!({
                "title": "Release Checklist",
                "subtitle": "v2.4",
                "body": [
                    {"kind": "detail", "label": "Tests", "value": "Green"}
                ],
                "actions": [{"kind": "prompt", "text": "Ship it"}]
            })),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        let message = MessageView {
            id: root_id,
            chat: group,
            author: Author::Bot(Id::new()),
            acting: None,
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(card),
            task_status: None,
            app_context: Vec::new(),
            at: Timestamp::from_microseconds(1).unwrap(),
            seq: Seq::from_i64(1).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: Some(root_id),
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        };

        let model_text = format_message_for_model(&message, std::iter::empty());
        assert_eq!(
            model_text,
            "[Card: \"Release Checklist — v2.4\" — details: read_history]"
        );
        assert!(
            !model_text.contains("- Tests: Green") && !model_text.contains('\n'),
            "a view Card replays as one quoted line without expanded label:value rows: {model_text}"
        );
        assert_eq!(
            format_message_for_tool_read(&message, std::iter::empty()),
            "[Card]\nRelease Checklist\nv2.4\n- Tests: Green"
        );

        let mut cold = ColdStore::complete();
        apply_thread_message(&mut cold, &message).unwrap();
        let thread = match cold.group_thread(group, root_id) {
            crate::state::Lookup::Loaded(view) => view,
            other => panic!("expected loaded thread, got {other:?}"),
        };
        assert_eq!(thread.preview, "Release Checklist — v2.4");
    }

    #[test]
    fn view_card_history_and_tool_reads_cover_unicode_titles_text_and_fallback() {
        let group = Id::new();
        let root_id = Id::new();
        let card = |input: serde_json::Value| CardData {
            kind: VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(input),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        let message = |text: &str, card: CardData| MessageView {
            id: root_id,
            chat: group,
            author: Author::Bot(Id::new()),
            acting: None,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            card: Some(card),
            task_status: None,
            app_context: Vec::new(),
            at: Timestamp::from_microseconds(1).unwrap(),
            seq: Seq::from_i64(1).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: Some(root_id),
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        };

        // CJK, VS16 emoji, and quotes survive JSON quoting without `\u{...}`.
        let unicode_title = "天气 ☀️ — \"北京\"";
        let unicode = message(
            "",
            card(json!({
                "title": unicode_title,
                "body": [{"kind": "divider"}]
            })),
        );
        let model = format_message_for_model(&unicode, std::iter::empty());
        assert_eq!(
            model,
            format!(
                "[Card: {} — details: read_history]",
                serde_json::to_string(unicode_title).unwrap()
            )
        );
        assert!(
            model.contains("天气 ☀️") && !model.contains("\\u{fe0f}"),
            "emoji and CJK stay readable in history: {model}"
        );
        assert!(
            model.contains("\\\"北京\\\""),
            "quotes stay escaped: {model}"
        );
        assert!(
            format_message_for_tool_read(&unicode, std::iter::empty())
                .contains("天气 ☀️ — \"北京\""),
            "the tool read keeps the raw plain text"
        );

        // A title-only Card keeps its single-line history reference and body.
        let title_only = message(
            "",
            card(json!({
                "title": "Only Title",
                "body": [{"kind": "divider"}]
            })),
        );
        assert_eq!(
            format_message_for_model(&title_only, std::iter::empty()),
            "[Card: \"Only Title\" — details: read_history]"
        );
        let title_only_tool = format_message_for_tool_read(&title_only, std::iter::empty());
        assert!(
            title_only_tool.starts_with("[Card]\nOnly Title\n"),
            "{title_only_tool}"
        );
        assert!(searchable_message_text(&title_only).contains("Only Title"));

        // Prose plus a Card keeps both the prose and the one-line reference.
        let with_text = message(
            "Here is the summary.",
            card(json!({
                "title": "Release Checklist",
                "subtitle": "v2.4",
                "body": [{"kind": "detail", "label": "Tests", "value": "Green"}]
            })),
        );
        assert_eq!(
            format_message_for_model(&with_text, std::iter::empty()),
            "Here is the summary.\n\n[Card: \"Release Checklist — v2.4\" — details: read_history]"
        );
        assert_eq!(
            format_message_for_tool_read(&with_text, std::iter::empty()),
            "Here is the summary.\n\n[Card]\nRelease Checklist\nv2.4\n- Tests: Green"
        );

        // A Card whose summary is empty still falls back to its plain text.
        let fallback = message(
            "",
            card(json!({
                "title": "[](neha:invalid)",
                "body": [{"kind": "detail", "label": "Tests", "value": "Green"}]
            })),
        );
        assert!(super::view_card_summary(fallback.card.as_ref()).is_none());
        assert_eq!(
            format_message_for_model(&fallback, std::iter::empty()),
            "[Card]\n- Tests: Green"
        );
    }

    #[test]
    fn task_status_cards_enter_model_history_recall_and_preview() {
        let group = Id::new();
        let root_id = Id::new();
        let task = Id::new();
        let card = CardData {
            kind: "task_list".to_owned(),
            file: None,
            input: Some(json!({
                "title": "Release train",
                "items": [
                    {
                        "kind": "task",
                        "task": task,
                        "group": group,
                        "thread": root_id,
                        "title": "Ship login",
                        "state": "in_progress"
                    },
                    {
                        "kind": "thread",
                        "group": group,
                        "thread": Id::new(),
                        "title": "Check docs"
                    }
                ],
                "preserve_order": true
            })),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        let message = MessageView {
            id: root_id,
            chat: group,
            author: Author::Bot(Id::new()),
            acting: None,
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(card.clone()),
            task_status: None,
            app_context: Vec::new(),
            at: Timestamp::from_microseconds(1).unwrap(),
            seq: Seq::from_i64(1).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: Some(root_id),
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        };
        assert!(crate::state::speaks_to_the_model(&message));
        assert_eq!(
            format_message_for_model(&message, std::iter::empty()),
            "[Task list: \"Release train\" — Ship login (in_progress); Check docs]"
        );
        assert_eq!(
            format_message_for_tool_read(&message, std::iter::empty()),
            "[Task list: \"Release train\" — Ship login (in_progress); Check docs]"
        );
        assert!(searchable_message_text(&message).contains("Ship login"));
        assert_eq!(
            card_summary(message.card.as_ref()).as_deref(),
            Some("Release train")
        );
        assert!(
            task_status_card_model_line(message.card.as_ref())
                .is_some_and(|line| line.contains("Release train"))
        );
        let mut cold = ColdStore::complete();
        apply_thread_message(&mut cold, &message).unwrap();
        let thread = match cold.group_thread(group, root_id) {
            crate::state::Lookup::Loaded(view) => view,
            other => panic!("expected loaded thread, got {other:?}"),
        };
        assert_eq!(thread.preview, "Release train");

        let failed_detail = CardData {
            kind: "task_detail".to_owned(),
            file: None,
            input: Some(json!({
                "task": task,
                "group": group,
                "thread": root_id,
                "state": "failed",
                "completed": [{"text": "One"}, {"text": "Two"}],
                "failure": {"reason": "Tests failed"}
            })),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        assert_eq!(
            card_summary(Some(&failed_detail)).as_deref(),
            Some("Tests failed")
        );
        assert!(
            task_status_card_model_line(Some(&failed_detail))
                .is_some_and(|line| line.contains("failed: Tests failed"))
        );
    }

    #[test]
    fn automation_group_view_cards_and_prose_share_one_thread() {
        use crate::state::{State, apply_event};
        use neha::record::{Event, EventKind, KIND_VERSION};

        let group = Id::new();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let run_id = Id::new();
        let command_id = Id::new();
        let synthetic_trigger = Id::new();
        let card1_msg = Id::new();
        let prose_msg = Id::new();

        let mut state = State::default();
        let mut cold = ColdStore::complete();
        let make_event =
            |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::from_microseconds(seq).unwrap(),
                author,
                acting: matches!(author, Author::Bot(_)).then_some(owner),
                command: Some(Id::new()),
                data,
            };

        for (seq, kind, author, data) in [
            (
                1,
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            (
                2,
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            (
                3,
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            (
                4,
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Ops"}),
            ),
            (
                5,
                EventKind::GroupMemberAdded,
                Author::User(owner),
                json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner,
                }),
            ),
            (
                6,
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": group,
                    "bot": bot,
                    "command": command_id,
                    "message": synthetic_trigger,
                    "origin": "automation",
                }),
            ),
            (
                7,
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": group,
                    "bot": bot,
                    "command": command_id,
                    "message": synthetic_trigger,
                }),
            ),
        ] {
            apply_event(&mut state, &mut cold, &make_event(seq, kind, author, data)).unwrap();
        }

        let card = CardData {
            kind: VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(json!({
                "title": "Daily Digest",
                "body": [{"kind": "detail", "label": "Alerts", "value": "0"}]
            })),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        apply_event(
            &mut state,
            &mut cold,
            &make_event(
                8,
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": card1_msg,
                    "chat": group,
                    "text": "",
                    "card": card,
                    "run": run_id,
                }),
            ),
        )
        .unwrap();
        assert_eq!(state.runs[&run_id].thread_id, Some(card1_msg));
        assert!(
            state.groups[&group]
                .active_runs
                .iter()
                .any(|summary| summary.run == run_id && summary.thread_id == Some(card1_msg)),
            "GroupView.active_runs refreshes thread_id when Automation backfills it mid-run"
        );

        apply_event(
            &mut state,
            &mut cold,
            &make_event(
                9,
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": prose_msg,
                    "chat": group,
                    "text": "All systems green.",
                    "run": run_id,
                }),
            ),
        )
        .unwrap();
        let second = match cold.message(prose_msg, group) {
            crate::state::Lookup::Loaded(view) => view,
            other => panic!("expected loaded message, got {other:?}"),
        };
        assert_eq!(
            second.thread_id,
            Some(card1_msg),
            "trailing prose stays in the Automation view Card's Thread"
        );
    }

    #[test]
    fn view_may_end_silently_honors_present_card_on_cold_view_and_clears_after_steer() {
        use crate::state::{ActionView, RunStatus, State, apply_event};
        use neha::record::{ActionStatus, Event, EventKind, KIND_VERSION};

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let trigger = Id::new();
        let steer_msg = Id::new();
        let run_id = Id::new();
        let command_id = Id::new();

        let mut state = State::default();
        let mut cold = ColdStore::complete();
        let make_event =
            |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::from_microseconds(seq).unwrap(),
                author,
                acting: matches!(author, Author::Bot(_)).then_some(owner),
                command: Some(Id::new()),
                data,
            };
        for (seq, kind, author, data) in [
            (
                1,
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            (
                2,
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/ws",
                }),
            ),
            (
                3,
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            (
                4,
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            (
                5,
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": trigger, "chat": chat, "text": "status"}),
            ),
            (
                6,
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": chat,
                    "bot": bot,
                    "command": command_id,
                    "message": trigger,
                }),
            ),
            (
                7,
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": chat,
                    "bot": bot,
                    "command": command_id,
                    "message": trigger,
                }),
            ),
        ] {
            apply_event(&mut state, &mut cold, &make_event(seq, kind, author, data)).unwrap();
        }

        // Simulate a RunView holding a succeeded present_card at step 1, even when
        // inspected via a detached/cold copy not present in Hot state.runs.
        let mut detached_view = state.runs[&run_id].clone();
        detached_view.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: neha::tool::PRESENT_CARD.to_owned(),
            arguments: json!({"title": "Summary", "body": [{"kind": "divider"}]}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: "{\"presented\":true}".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
        assert!(
            state.view_may_end_silently(&detached_view),
            "detached RunView with succeeded present_card may end silently"
        );
        let mut empty_hot_state = state.clone();
        empty_hot_state.runs.remove(&run_id);
        assert!(
            empty_hot_state.view_may_end_silently(&detached_view),
            "view_may_end_silently must inspect view.actions even if view is absent from Hot runs"
        );
        // `present_task_status` is a declarative Card presentation too: a Run
        // that ends after posting one is allowed to end without trailing prose.
        let mut task_status_view = detached_view.clone();
        task_status_view.actions[0].tool = neha::tool::PRESENT_TASK_STATUS.to_owned();
        assert!(
            state.view_may_end_silently(&task_status_view),
            "detached RunView with succeeded present_task_status may end silently"
        );
        assert!(
            empty_hot_state.view_may_end_silently(&task_status_view),
            "present_task_status keeps silent completion on a cold Run view"
        );

        // Once a User steer arrives after step 1, silent completion is cleared.
        state.runs.get_mut(&run_id).unwrap().actions = detached_view.actions.clone();
        state.runs.get_mut(&run_id).unwrap().status = RunStatus::Running;
        apply_event(
            &mut state,
            &mut cold,
            &make_event(
                8,
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": steer_msg, "chat": chat, "text": "actually check staging too"}),
            ),
        )
        .unwrap();
        apply_event(
            &mut state,
            &mut cold,
            &make_event(
                9,
                EventKind::RunSteered,
                Author::User(owner),
                json!({"run": run_id, "message": steer_msg}),
            ),
        )
        .unwrap();
        assert!(
            !state.run_may_end_silently(run_id),
            "a User steer after present_card must require prose or a new Card"
        );

        // An allow_silent synthetic wake (such as a ready Hosted Computer wake
        // carrying `input: Some(...)`) may still end silently with NO_REPLY
        // even after calling shell/web tools so literal `NO_REPLY` never leaks.
        let mut wake_view = state.runs[&run_id].clone();
        wake_view.id = Id::new();
        wake_view.allow_silent = true;
        wake_view.input = Some("[Hosted Computer ready] It is online now.".to_owned());
        wake_view.actions.clear();
        wake_view.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: neha::tool::SHELL.to_owned(),
            arguments: json!({"command": "ls"}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: "ok".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
        assert!(
            state.view_may_end_silently(&wake_view),
            "allow_silent synthetic wake must never leak literal NO_REPLY after a tool call"
        );
    }

    #[test]
    fn apply_queued_accepts_ready_wake_for_handoff_target_and_rejects_mismatch() {
        use crate::state::{State, apply_event};
        use neha::record::{Event, EventKind, KIND_VERSION};

        let mut state = State::default();
        let mut cold = ColdStore::complete();
        let owner = Id::new();
        let make_event =
            |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::from_microseconds(seq).unwrap(),
                author,
                acting: matches!(author, Author::Bot(_)).then_some(owner),
                command: Some(Id::new()),
                data,
            };
        let computer = Id::new();
        let bot_a = Id::new();
        let bot_b = Id::new();
        let group = Id::new();
        let root_msg = Id::new();
        let source_run = Id::new();
        let handoff_msg = Id::new();
        let handoff_cmd = Id::new();
        let handoff_run = Id::new();
        for (seq, kind, author, data) in [
            (
                1,
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            (
                2,
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp", "sharing": "shared"}),
            ),
            (
                3,
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot": bot_a, "owner": owner, "name": "Alpha", "computer": computer, "chat": Id::new()}),
            ),
            (
                4,
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot": bot_b, "owner": owner, "name": "Beta", "computer": computer, "chat": Id::new()}),
            ),
            (
                5,
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Desk"}),
            ),
            (
                6,
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({"group": group, "principal": {"kind": "bot", "id": bot_a}, "role": "post"}),
            ),
            (
                7,
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({"group": group, "principal": {"kind": "bot", "id": bot_b}, "role": "post"}),
            ),
            (
                8,
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root_msg, "chat": group, "text": "please handle"}),
            ),
            (
                9,
                EventKind::RunQueued,
                Author::Bot(bot_a),
                json!({
                    "run": source_run,
                    "chat": group,
                    "bot": bot_a,
                    "command": Id::new(),
                    "message": root_msg,
                    "settles_command": false,
                }),
            ),
            (
                10,
                EventKind::MessageAdded,
                Author::Bot(bot_a),
                json!({
                    "message": handoff_msg,
                    "chat": group,
                    "reply_to": root_msg,
                    "text": "over to Beta",
                    "mentions": [bot_b],
                    "run": source_run,
                    "runs": [handoff_run],
                    "handoff": {
                        "root": root_msg,
                        "hop": 1,
                        "path": [bot_a, bot_b],
                        "command": handoff_cmd,
                    },
                }),
            ),
        ] {
            let mut ev = make_event(seq, kind, author, data);
            if matches!(seq, 9 | 10) {
                ev.acting = Some(owner);
            }
            apply_event(&mut state, &mut cold, &ev).unwrap();
        }

        // Ready-Computer wake anchored to the handoff Message with its own
        // deterministic command succeeds for the exact handoff target Bot.
        let mut ok_ev = make_event(
            11,
            EventKind::RunQueued,
            Author::Bot(bot_b),
            json!({
                "run": Id::new(),
                "chat": group,
                "bot": bot_b,
                "command": Id::new(),
                "message": handoff_msg,
                "settles_command": false,
                "allow_silent": true,
                "origin": "user",
                "input": "[Hosted Computer ready] continue",
            }),
        );
        ok_ev.acting = Some(owner);
        apply_event(&mut state, &mut cold, &ok_ev)
            .expect("ready wake for handoff target Bot must be accepted");

        // Wrong target Bot is still rejected even with ready-wake flags.
        let mut wrong_bot_ev = make_event(
            12,
            EventKind::RunQueued,
            Author::Bot(bot_a),
            json!({
                "run": Id::new(),
                "chat": group,
                "bot": bot_a,
                "command": Id::new(),
                "message": handoff_msg,
                "settles_command": false,
                "allow_silent": true,
                "origin": "user",
                "input": "[Hosted Computer ready] continue",
            }),
        );
        wrong_bot_ev.acting = Some(owner);
        assert!(
            apply_event(&mut state, &mut cold, &wrong_bot_ev).is_err(),
            "ready wake for non-target Bot must still be rejected"
        );
    }

    #[test]
    fn apply_message_added_backfills_thread_id_for_automation_subagent_delivery() {
        use crate::state::{State, apply_event};
        use neha::record::{Event, EventKind, KIND_VERSION};

        let mut state = State::default();
        let mut cold = ColdStore::complete();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let work = Id::new();
        let delivery_run = Id::new();
        let plain_delivery_run = Id::new();
        let synthetic_msg = Id::new();
        let anchor_msg = Id::new();
        let plain_anchor_msg = Id::new();

        let make_event =
            |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::from_microseconds(seq).unwrap(),
                author,
                acting: matches!(author, Author::Bot(_)).then_some(owner),
                command: Some(Id::new()),
                data,
            };

        for (seq, kind, author, data) in [
            (
                1,
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            (
                2,
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
            ),
            (
                3,
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": Id::new()}),
            ),
            (
                4,
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Solo Ops"}),
            ),
            (
                5,
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
            ),
            (
                6,
                EventKind::AutomationAdded,
                Author::Bot(bot),
                json!({
                    "work": work,
                    "bot": bot,
                    "conversation": group,
                    "creator": owner,
                    "name": "Main audit",
                    "prompt": "Audit",
                    "trigger": {"kind": "schedule", "every_seconds": 3600},
                    "time_zone": "UTC",
                }),
            ),
            (
                7,
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": delivery_run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": synthetic_msg,
                    "origin": "subagent_delivery",
                    "origin_automation": work,
                }),
            ),
            (
                8,
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": delivery_run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": synthetic_msg,
                }),
            ),
            (
                9,
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": anchor_msg,
                    "chat": group,
                    "text": "Main audit",
                    "run": delivery_run,
                    "automation": {"id": work, "name": "Main audit"},
                }),
            ),
            (
                10,
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": plain_delivery_run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                    "origin": "subagent_delivery",
                }),
            ),
            (
                11,
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": plain_delivery_run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
            ),
            (
                12,
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": plain_anchor_msg,
                    "chat": group,
                    "text": "Non-automation delivery",
                    "run": plain_delivery_run,
                }),
            ),
        ] {
            let ev = make_event(seq, kind, author, data);
            apply_event(&mut state, &mut cold, &ev).unwrap();
        }

        assert_eq!(
            state.runs[&delivery_run].thread_id,
            Some(anchor_msg),
            "active SubagentDelivery with origin_automation must backfill run.thread_id"
        );
        assert_eq!(
            state.runs[&plain_delivery_run].thread_id, None,
            "SubagentDelivery without origin_automation must not backfill run.thread_id"
        );
    }
}
