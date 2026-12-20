//! Derives coalesced projection rows from touched after-images and events.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    ActionFinished, ActionStarted, Author, BoardDeleted, Compacted, GroupCreated, PageDeleted,
    PagePublicLinkEnabled, PagePublicLinkRevoked, PageSaved, RunFinished, StandingOutcome,
    StandingWorkFired,
};
use neha::seq::Seq;
use thiserror::Error;

use crate::entities::dto::{
    ActiveRunDto, ReplySeqDto, RunAnswerDto, RunAnswerKind, RunReplyDto, RunSteerDto, WaitSkipDto,
};
use crate::entities::{AccessDto, ApprovalCardDto, StepDto};
use crate::state::{
    ActionView, ApprovalView, BoardView, Change, ChatView, ColdDelta, ColdSnapshot, CompactionView,
    FileView, GroupChange, GroupView, HistoryChange, MessageView, OrderDelta, PageVersionView,
    QuestionView, RunView, State, StateCollections as _, StateDelta, TaskView, ThreadView,
    VecDelta,
};

use super::*;

/// A projection invariant or row-serialization failure. Rejection happens
/// before any append SQL is written.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ProjectionMaterializeError {
    #[error("duplicate projection primary key {key:?}")]
    Duplicate { key: ProjectionRowKey },
    #[error("projection JSON could not be built: {0}")]
    Json(String),
    #[error("projection integer {value} does not fit BIGINT")]
    Integer { value: u64 },
    #[error("event {kind:?} at sequence {seq} could not be projected: {message}")]
    Event {
        kind: neha::record::EventKind,
        seq: Seq,
        message: String,
    },
}

pub struct ProjectionPlanner;

/// The State surface used by the projection planner.
///
/// `state(&self)` supports the transitional entity-to-table cutover before
/// `ProjectionBase` is retired in schema 53; the remaining point-read accessors
/// keep projection planning O(delta) and testable against large base histories.
pub trait ProjectionBase {
    fn state(&self) -> &State;
    fn run(&self, id: &Id) -> Option<&RunView>;
    fn screenshot_generation(&self, id: &Id) -> Option<&u64>;
    fn is_threaded_container(&self, group: &Id) -> bool;
    fn chat(&self, id: &Id) -> Option<&ChatView>;
    fn group(&self, id: &Id) -> Option<&GroupView>;
    fn board(&self, id: &Id) -> Option<&BoardView>;
    fn chat_run_failed(&self, id: &Id) -> bool;
}

impl ProjectionBase for State {
    fn state(&self) -> &State {
        self
    }

    fn run(&self, id: &Id) -> Option<&RunView> {
        self.runs.get(id)
    }

    fn screenshot_generation(&self, id: &Id) -> Option<&u64> {
        self.screenshot_generations.get(id)
    }

    fn is_threaded_container(&self, group: &Id) -> bool {
        crate::state::StateAccess::is_threaded_container(self, *group)
    }

    fn chat(&self, id: &Id) -> Option<&ChatView> {
        self.chats.get(id)
    }

    fn group(&self, id: &Id) -> Option<&GroupView> {
        self.groups.get(id)
    }

    fn board(&self, id: &Id) -> Option<&BoardView> {
        self.boards.get(id)
    }

    fn chat_run_failed(&self, id: &Id) -> bool {
        self.chat_runs.get(id).is_some_and(|runs| runs.failed)
    }
}

impl ProjectionPlanner {
    pub fn mutations(
        base: &dyn ProjectionBase,
        delta: &StateDelta,
        cold_base: &ColdSnapshot,
        cold_delta: &ColdDelta,
        events: &[neha::record::Event],
        scopes: &[RunScope],
    ) -> Result<Vec<ProjectionMutation>, ProjectionMaterializeError> {
        let mut output = MutationSet::default();
        let mut event_rows = EventRows::from_events(events)?;
        collect_messages(cold_delta, &mut output)?;
        collect_files(cold_delta, &mut output)?;
        collect_pages(cold_delta, events, &mut output)?;
        collect_runs(
            base,
            cold_base,
            delta,
            cold_delta,
            &mut event_rows,
            scopes,
            &mut output,
        )?;
        for scope in scopes {
            output.delete(ProjectionMutation::RunScopeDelete {
                scope: scope.clone(),
            });
            output.delete(ProjectionMutation::ActiveRunEntriesScopeDelete {
                scope: scope.clone(),
            });
            output.delete(ProjectionMutation::ActiveRunScopeDelete {
                scope: scope.clone(),
            });
            if let RunScope::Bot { bot, .. } = scope {
                output.delete(ProjectionMutation::ApprovalBotDelete { bot_id: *bot });
                output.delete(ProjectionMutation::CompactionBotDelete { bot_id: *bot });
                let keep_page_ids: Vec<Id> = cold_delta
                    .pages
                    .changes
                    .iter()
                    .filter_map(|(id, change)| match change {
                        Change::Upsert(touch)
                            if touch.value.view.bot == *bot && touch.value.view.read_only =>
                        {
                            Some(*id)
                        }
                        _ => None,
                    })
                    .collect();
                output.delete(ProjectionMutation::PageBotDelete {
                    bot_id: *bot,
                    keep_page_ids,
                });
                output.delete(ProjectionMutation::MemoryBotDelete { bot_id: *bot });
                output.delete(ProjectionMutation::VaultRequestBotDelete { bot_id: *bot });
            }
            // The same cascade removes every Message and Compaction of the
            // private Chats it covers. Naming the Chat clears those tables in
            // one statement instead of requiring resident Hot history.
            for chat in scope.chats() {
                output.delete(ProjectionMutation::MessageScopeDelete { chat_id: *chat });
                output.delete(ProjectionMutation::CompactionScopeDelete { chat_id: *chat });
            }
        }
        let is_deleted_standalone_board = |board: &Id| {
            base.is_threaded_container(board)
                || cold_delta
                    .group_threads
                    .groups
                    .iter()
                    .any(|(group, change)| {
                        group == board && matches!(change, GroupChange::Delete { .. })
                    })
        };
        for board in &event_rows.deleted_boards {
            if is_deleted_standalone_board(board) {
                output.delete(ProjectionMutation::MessageScopeDelete { chat_id: *board });
                output.delete(ProjectionMutation::ApprovalScopeDelete { chat_id: *board });
                output.delete(ProjectionMutation::QuestionScopeDelete { chat_id: *board });
                output.delete(ProjectionMutation::CompactionScopeDelete { chat_id: *board });
                output.delete(ProjectionMutation::TaskScopeDelete { group_id: *board });
                output.delete(ProjectionMutation::VaultRequestScopeDelete { chat_id: *board });
            }
        }
        // `UserRemoved` also deletes solo standalone Boards and removes their Tasks and VaultRequests.
        for (board, change) in &delta.boards.changes {
            if matches!(change, Change::Delete { .. }) && is_deleted_standalone_board(board) {
                output.delete(ProjectionMutation::TaskScopeDelete { group_id: *board });
                output.delete(ProjectionMutation::VaultRequestScopeDelete { chat_id: *board });
            }
        }
        collect_approvals_and_questions(base, cold_base, delta, cold_delta, &mut output)?;
        collect_compactions(cold_base, cold_delta, &mut event_rows, &mut output)?;
        collect_tasks(cold_delta, &mut output)?;
        collect_threads(cold_base, cold_delta, &mut output)?;
        collect_standing_firings(cold_delta, &mut event_rows, &mut output)?;
        collect_group_bot_activity(base, delta, cold_delta, &event_rows, &mut output)?;
        collect_memories(cold_delta, &mut output)?;
        collect_vault_requests(cold_delta, &mut output)?;
        collect_vault_uses(cold_delta, &mut output)?;
        collect_core_entities(base, delta, &mut output)?;
        collect_config_entities(base, delta, &mut output)?;
        collect_active_run_state(base, delta, cold_delta, scopes, &mut output)?;
        Ok(output.finish())
    }
}

#[derive(Default)]
struct MutationSet {
    rows: BTreeMap<ProjectionRowKey, ProjectionMutation>,
    followups: BTreeMap<ProjectionRowKey, ProjectionMutation>,
}

impl MutationSet {
    fn upsert<T: ProjectionRow>(
        &mut self,
        row: &T,
        append_only: bool,
    ) -> Result<(), ProjectionMaterializeError> {
        let key = row.key();
        if append_only && self.rows.contains_key(&key) {
            return Err(ProjectionMaterializeError::Duplicate { key });
        }
        self.rows.insert(key, row.mutation());
        Ok(())
    }

    fn insert(&mut self, mutation: ProjectionMutation) {
        self.followups.insert(mutation.key(), mutation);
    }

    fn delete(&mut self, mutation: ProjectionMutation) {
        let key = mutation.key();
        self.rows.insert(key.clone(), mutation);
        self.followups.remove(&key);
    }

    fn remove(&mut self, key: &ProjectionRowKey) {
        self.rows.remove(key);
    }

    fn delete_page(&mut self, page: Id) {
        self.remove(&ProjectionRowKey::text(ProjectionTable::Pages, page));
        // The `PageDelete` statement removes the Page's public link row too, so
        // a link write queued earlier in this batch must not resurrect it.
        self.remove(&ProjectionRowKey::text(
            ProjectionTable::PagePublicLinks,
            page,
        ));
        self.discard_page_versions(page);
        self.delete(ProjectionMutation::PageDelete(page));
    }

    fn delete_page_versions(&mut self, page: Id) {
        self.discard_page_versions(page);
        self.delete(ProjectionMutation::PageVersionsDelete(page));
    }

    fn discard_page_versions(&mut self, page: Id) {
        self.rows.retain(|key, _| {
            !(key.table == ProjectionTable::PageVersions
                && key.parts.first() == Some(&ProjectionKey::Text(page.to_string())))
        });
    }

    fn delete_run(&mut self, run: Id, chat: Id, actions: Vec<Id>, refresh_status: bool) {
        self.remove(&ProjectionRowKey::text(ProjectionTable::Runs, run));
        for action in &actions {
            self.remove(&ProjectionRowKey::text(ProjectionTable::Actions, *action));
        }
        self.delete(ProjectionMutation::RunDelete {
            run_id: run,
            chat_id: chat,
            actions,
            refresh_status,
        });
    }

    fn finish(self) -> Vec<ProjectionMutation> {
        let deleted = self
            .rows
            .iter()
            .filter_map(|(key, mutation)| mutation.is_delete().then_some(key.clone()))
            .collect::<BTreeSet<_>>();
        self.rows
            .into_values()
            .chain(
                self.followups
                    .into_iter()
                    .filter_map(|(key, mutation)| (!deleted.contains(&key)).then_some(mutation)),
            )
            .collect()
    }
}

#[derive(Default)]
struct EventRows {
    action_seqs: BTreeMap<Id, Seq>,
    fired: BTreeMap<(Id, i64), neha::record::Event>,
    finished_runs: BTreeSet<Id>,
    created_groups: BTreeSet<Id>,
    deleted_boards: BTreeSet<Id>,
    compactions: Vec<(neha::record::Event, Compacted)>,
}

impl EventRows {
    fn from_events(events: &[neha::record::Event]) -> Result<Self, ProjectionMaterializeError> {
        let mut rows = Self::default();
        for event in events {
            match event.kind {
                neha::record::EventKind::ActionStarted => {
                    let data: ActionStarted = decode(event)?;
                    rows.action_seqs.insert(data.action, event.seq);
                }
                neha::record::EventKind::ActionFinished => {
                    let data: ActionFinished = decode(event)?;
                    rows.action_seqs.entry(data.action).or_insert(event.seq);
                }
                neha::record::EventKind::StandingWorkFired => {
                    let data: StandingWorkFired = decode(event)?;
                    rows.fired.insert(
                        (data.work, data.scheduled_at.as_microseconds()),
                        event.clone(),
                    );
                }
                neha::record::EventKind::RunFinished => {
                    let data: RunFinished = decode(event)?;
                    rows.finished_runs.insert(data.run);
                }
                neha::record::EventKind::GroupCreated => {
                    let data: GroupCreated = decode(event)?;
                    rows.created_groups.insert(data.group);
                }
                neha::record::EventKind::BoardDeleted => {
                    let data: BoardDeleted = decode(event)?;
                    rows.deleted_boards.insert(data.board);
                }
                neha::record::EventKind::ChatCompacted => {
                    rows.compactions.push((event.clone(), decode(event)?));
                }
                _ => {}
            }
        }
        Ok(rows)
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    event: &neha::record::Event,
) -> Result<T, ProjectionMaterializeError> {
    serde_json::from_value(event.data.clone()).map_err(|error| ProjectionMaterializeError::Event {
        kind: event.kind,
        seq: event.seq,
        message: error.to_string(),
    })
}

fn text(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    encode_json(value)
}

fn scalar_text(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    let encoded = encode_json(value)?;
    serde_json::from_str(&encoded)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

fn optional_text(
    value: &Option<impl Serialize>,
) -> Result<Option<String>, ProjectionMaterializeError> {
    value.as_ref().map(text).transpose()
}

fn id(value: Option<Id>) -> Option<String> {
    value.map(|id| id.to_string())
}

fn bigint(value: u64) -> Result<i64, ProjectionMaterializeError> {
    i64::try_from(value).map_err(|_| ProjectionMaterializeError::Integer { value })
}

fn changed_value<K: Eq + std::hash::Hash, V: Clone>(
    base: Option<&V>,
    changes: &[(K, Change<V>)],
    key: &K,
) -> Option<V> {
    match changes
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => Some(touch.value.clone()),
        Some(Change::Delete { .. } | Change::Evict(_)) => None,
        None => base.cloned(),
    }
}

fn message_row(message: &MessageView) -> Result<MessageRow, ProjectionMaterializeError> {
    let files = message.file_ids();
    let files_json = if files.is_empty() {
        None
    } else {
        Some(text(&files)?)
    };
    Ok(MessageRow {
        message_id: message.id.to_string(),
        chat_id: message.chat.to_string(),
        thread_id: id(message.thread_id),
        run_id: id(message.run),
        author: text(&message.author)?,
        acting_id: id(message.acting),
        text: message.text.clone(),
        text_folded: folded(&message.text),
        file_id: id(message.file),
        card_json: optional_text(&message.card)?,
        at: message.at.as_microseconds(),
        seq: message.seq.as_i64(),
        reply_to_id: id(message.reply_to),
        handoff_json: optional_text(&message.handoff)?,
        runs_json: text(&message.runs)?,
        mentions_json: text(&message.mentions)?,
        all_bots: i64::from(message.all_bots),
        compacted: 0,
        compacted_summary: None,
        automation_json: optional_text(&message.automation)?,
        bot_id: match message.author {
            Author::Bot(bot) => Some(bot.to_string()),
            Author::User(_) => None,
        },
        files_json,
    })
}

fn collect_messages(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    // `messages.message_id` is a single-column primary key. The history
    // keeps every `(id, seq)` entry, while this log keeps the last actual
    // write or deletion for the ID, so the single row follows the latest
    // cursor whether the writes share a batch or not.
    for (id, change) in &cold_delta.messages.projection {
        match &change.value {
            Some(message) => {
                debug_assert_eq!(message.id, *id);
                output.upsert(&message_row(message)?, false)?;
            }
            None => output.delete(ProjectionMutation::MessageDelete(*id)),
        }
    }
    Ok(())
}

fn file_row(file: &FileView) -> Result<FileRow, ProjectionMaterializeError> {
    Ok(FileRow {
        file_id: file.id.to_string(),
        chat_id: file.chat.to_string(),
        name: file.name.clone(),
        name_folded: folded(&file.name),
        media_type: file.media_type.clone(),
        sha256: file.sha256.clone(),
        size: bigint(file.size)?,
        author: text(&file.author)?,
        acting_id: id(file.acting),
        at: file.at.as_microseconds(),
        seq: file.seq.as_i64(),
    })
}

fn file_scope_row(file: &FileView) -> Result<FileScopeRow, ProjectionMaterializeError> {
    Ok(FileScopeRow {
        chat_id: file.chat.to_string(),
        file_id: file.id.to_string(),
        name: file.name.clone(),
        name_folded: folded(&file.name),
        media_type: file.media_type.clone(),
        sha256: file.sha256.clone(),
        size: bigint(file.size)?,
        author: text(&file.author)?,
        acting_id: id(file.acting),
        at: file.at.as_microseconds(),
        seq: file.seq.as_i64(),
    })
}

fn collect_files(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    // `files.file_id` is the existing single-column primary key. Hot
    // history keeps `(file_id, chat)` keys; this independent log preserves the
    // last actual write or deletion even when the net Hot change is empty.
    for (id, change) in &cold_delta.files.projection {
        match &change.value {
            Some(file) => output.upsert(&file_row(file)?, true)?,
            None => output.delete(ProjectionMutation::FileDelete(*id)),
        }
    }
    // `files` collapses both Conversations of one File ID into a single
    // row, so the per-Conversation rows come from the batch's final compound
    // changes: an upsert or recreation writes this Chat's after-image, and a
    // tombstone removes only this Chat's row.
    for ((file_id, chat_id), change) in &cold_delta.files.changes {
        match change {
            HistoryChange::Upsert(file) | HistoryChange::Recreate(file) => {
                debug_assert_eq!(file.id, *file_id);
                debug_assert_eq!(file.chat, *chat_id);
                output.upsert(&file_scope_row(file)?, false)?;
            }
            HistoryChange::Delete => {
                output.delete(ProjectionMutation::FileScopeDelete {
                    chat_id: *chat_id,
                    file_id: *file_id,
                });
            }
        }
    }
    Ok(())
}

fn run_row(run: &RunView) -> Result<RunRow, ProjectionMaterializeError> {
    let usage = run.usage.unwrap_or_default();
    Ok(RunRow {
        run_id: run.id.to_string(),
        chat_id: run.chat.to_string(),
        // Captured when the Run was queued: a later Message under the same
        // identifier cannot move it into another Thread.
        thread_id: id(run.thread_id),
        bot_id: run.bot.to_string(),
        acting_id: run.acting.to_string(),
        command_id: run.command.to_string(),
        message_id: run.message.to_string(),
        origin: scalar_text(&run.origin)?,
        quiet: i64::from(run.quiet),
        standing_work_id: id(run.standing_work),
        standing_scheduled_at: run.standing_scheduled_at.map(|at| at.as_microseconds()),
        standing_command: run.standing_command.clone(),
        standing_interval: run.standing_interval.map(bigint).transpose()?,
        standing_generation: run.standing_generation.map(bigint).transpose()?,
        standing_manual: i64::from(run.standing_manual),
        status: scalar_text(&run.status)?,
        started_at: run.started_at.map(|at| at.as_microseconds()),
        started_seq: run.started.map(|seq| seq.as_i64()),
        seq: run.seq.as_i64(),
        usage_seq: run.usage_seq.as_i64(),
        reply_id: id(run.reply),
        error: run.error.clone(),
        approval_id: id(run.approval),
        vault_request_id: id(run.vault_request),
        question_id: id(run.question),
        cwd: run.cwd.clone(),
        cwd_writable: i64::from(run.cwd_writable),
        computer_id: id(run.computer),
        access_json: optional_text(&run.access.as_ref().map(AccessDto::from))?,
        usage_uncached_input: bigint(usage.uncached_input)?,
        usage_cache_read: bigint(usage.cache_read)?,
        usage_cache_write: bigint(usage.cache_write)?,
        usage_output: bigint(usage.output)?,
        usage_reasoning: bigint(usage.reasoning)?,
        steps_json: text(
            &run.steps
                .iter()
                .map(|step| StepDto {
                    run: run.id,
                    ..StepDto::from(step)
                })
                .collect::<Vec<_>>(),
        )?,
        plan_json: text(&run.plan)?,
        waiting_json: optional_text(&run.waiting)?,
        subagent: id(run.subagent),
        subagent_title: run.subagent_title.clone(),
        subagent_parent: id(run.subagent_parent),
        input: run.input.clone(),
        result: run.result.clone(),
        delivered: i64::from(run.delivered),
        // Both taint levels share the one historical integer column so the
        // change needs no schema migration; see the codec in `state::taint`.
        taint_code: crate::state::taint::encode_projection(run.tainted, run.external_taint),
        finished_at: run.finished_at.map(|at| at.as_microseconds()),
    })
}

fn action_row(
    run: Id,
    action: &ActionView,
    seq: Seq,
    screenshot_generation: Option<u64>,
) -> Result<ActionRow, ProjectionMaterializeError> {
    Ok(ActionRow {
        action_id: action.id.to_string(),
        run_id: run.to_string(),
        step: i64::from(action.step),
        seq: seq.as_i64(),
        tool: action.tool.clone(),
        arguments_json: text(&action.arguments)?,
        server_id: id(action.server),
        computer_id: id(action.computer),
        skill_id: id(action.skill),
        script: action.script.clone(),
        script_sha256: action.script_sha256.clone(),
        finished: i64::from(action.finished),
        status: scalar_text(&action.status)?,
        output: action.output.clone(),
        shell_json: optional_text(&action.shell)?,
        truncated: i64::from(action.truncated),
        omitted_bytes: bigint(action.omitted_bytes)?,
        error: action.error.clone(),
        image_sha256: action.image.clone(),
        screenshot_generation: screenshot_generation.map(bigint).transpose()?,
    })
}

fn collect_runs(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    scopes: &[RunScope],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (run_id, change) in &delta.runs.changes {
        match change {
            Change::Upsert(touch) => {
                emit_run_upsert(base, cold_base, delta, event_rows, output, &touch.value)?;
            }
            Change::Delete { .. } => {
                // Every Run tombstone in a batch comes from the BotDeleted or
                // UserRemoved event that also produced these scopes. The
                // scoped delete removes the rows and actions in one
                // predicate, so a per-ID tombstone would only duplicate it.
                //
                // A batch with no removal event cannot carry a Run tombstone;
                // the per-ID path stays for such a hand-built delta and for
                // the historical behavior a writer test may replay.
                if !scopes.is_empty() {
                    continue;
                }
                let Some(run) = base.run(run_id) else {
                    continue;
                };
                let actions = run
                    .actions
                    .iter()
                    .map(|action| action.id)
                    .collect::<BTreeSet<_>>();
                output.delete_run(
                    *run_id,
                    run.chat,
                    actions.into_iter().collect(),
                    run.subagent.is_none(),
                );
            }
            Change::Evict(_) => {
                // A terminal Run leaves Hot state through the cold delta; its
                // canonical row is emitted from `cold_delta.terminal_runs`.
            }
        }
    }
    for (_, change) in &cold_delta.terminal_runs.changes {
        match change {
            Change::Upsert(touch) => {
                emit_run_upsert(base, cold_base, delta, event_rows, output, &touch.value)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                // Leaving the cold snapshot means the Run moved back into Hot
                // state (a late revival) or a cascade scope already deletes it.
                // Neither removes the canonical row through this key.
            }
        }
    }
    Ok(())
}

fn emit_run_upsert(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    event_rows: &EventRows,
    output: &mut MutationSet,
    run: &RunView,
) -> Result<(), ProjectionMaterializeError> {
    let row = run_row(run)?;
    output.upsert(&row, false)?;
    let base_run = base
        .run(&run.id)
        .or_else(|| cold_base.terminal_runs.get(&run.id));
    let final_actions = run
        .actions
        .iter()
        .map(|action| action.id)
        .collect::<BTreeSet<_>>();
    let stale_actions = base_run
        .into_iter()
        .flat_map(|run| run.actions.iter())
        .map(|action| action.id)
        .filter(|action| !final_actions.contains(action))
        .collect::<Vec<_>>();
    if final_actions.is_empty() || base_run.is_none() {
        output.delete(ProjectionMutation::RunActionsReconcile {
            run_id: run.id,
            final_action_ids: Vec::new(),
            stale_action_ids: Vec::new(),
            delete_all: true,
        });
    } else if !stale_actions.is_empty() {
        output.delete(ProjectionMutation::RunActionsReconcile {
            run_id: run.id,
            final_action_ids: final_actions.iter().copied().collect(),
            stale_action_ids: stale_actions,
            delete_all: false,
        });
    }
    output.insert(ProjectionMutation::ResolveRunThread {
        run_id: run.id,
        chat_id: run.chat,
        message_id: run.message,
        refresh_status: run.subagent.is_none(),
    });
    for action in &run.actions {
        let generation = changed_value(
            base.screenshot_generation(&action.id),
            &delta.screenshot_generations.changes,
            &action.id,
        );
        let seq = event_rows.action_seqs.get(&action.id).copied().or_else(|| {
            // Persist any in-flight `screenshot_generation` into
            // `run_actions` for active Runs (ON CONFLICT preserves
            // the original ActionStarted seq).
            (run.status.is_active() && generation.is_some()).then_some(run.seq)
        });
        if let Some(seq) = seq {
            output.upsert(&action_row(run.id, action, seq, generation)?, false)?;
        }
    }
    if event_rows.finished_runs.contains(&run.id) || !run.status.is_active() {
        output.insert(ProjectionMutation::RunClearScreenshotGenerations { run_id: run.id });
    }
    Ok(())
}

fn approval_row(approval: &ApprovalView) -> Result<ApprovalRow, ProjectionMaterializeError> {
    Ok(ApprovalRow {
        approval_id: approval.approval.to_string(),
        run_id: approval.run.to_string(),
        chat_id: approval.chat.to_string(),
        bot_id: approval.bot.to_string(),
        action_id: approval.action.to_string(),
        tool: approval.tool.clone(),
        summary: approval.summary.clone(),
        reason: scalar_text(&approval.reason)?,
        decided: approval.decided.map(i64::from),
        expired: i64::from(approval.expired),
        expires_at: approval.expires_at.map(|at| at.as_microseconds()),
        seq: approval.seq.as_i64(),
        handoff: i64::from(approval.handoff),
        card_json: text(&ApprovalCardDto::from(approval))?,
    })
}

fn question_row(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    question: &QuestionView,
) -> Result<QuestionRow, ProjectionMaterializeError> {
    let answer_context = question.answer.and_then(|answer_id| {
        let key = (question.run, answer_id);
        let steer_context = match delta
            .run_steer_contexts
            .changes
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) | None => {
                // `RunFinished` releases every Run-scoped replay context in the
                // same batch that may have decided the Question. The historical
                // Question still records the context its answer carried, so
                // read the committed context rather than the released delta.
                base.state().run_steer_contexts.get(&key).cloned()
            }
        };
        steer_context.or_else(|| {
            // A same-batch `QuestionDecided` + `RunFinished` has no committed
            // steer context yet: the answer Message carries the same sequence
            // and app context the reducer copied before releasing it.
            let message = match cold_delta.messages.projection.get(&answer_id) {
                Some(change) => change
                    .value
                    .as_ref()
                    .filter(|message| message.chat == question.chat),
                None => cold_base.messages.get_first(answer_id, question.chat),
            }?;
            (!message.app_context.is_empty()).then(|| (message.seq, message.app_context.clone()))
        })
    });
    let (answer_app_context_seq, answer_app_context_json) = match answer_context {
        Some((seq, entries)) if !entries.is_empty() => {
            (Some(seq.as_i64()), Some(encode_sorted_json(&entries)?))
        }
        _ => (None, None),
    };
    Ok(QuestionRow {
        question_id: question.question.to_string(),
        message_id: Some(question.message.to_string()),
        run_id: question.run.to_string(),
        chat_id: question.chat.to_string(),
        bot_id: question.bot.to_string(),
        acting_id: question.acting.to_string(),
        step: i64::from(question.step),
        call_index: i64::from(question.index),
        call: question.call.clone(),
        input_json: text(&question.input)?,
        decision_json: optional_text(&question.decision)?,
        answer_id: id(question.answer),
        expired: i64::from(question.expired),
        closed: i64::from(question.closed),
        expires_at: question.expires_at.map(|at| at.as_microseconds()),
        seq: question.seq.as_i64(),
        answer_app_context_seq,
        answer_app_context_json,
    })
}

fn collect_approvals_and_questions(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &cold_delta.approvals.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&approval_row(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ApprovalDelete(*id));
            }
        }
    }
    for (id, change) in &delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &question_row(base, cold_base, delta, cold_delta, &touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::QuestionDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &cold_delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                // A finished Run moves every Question of the Run out of Hot
                // state, including decided and expired ones that already have
                // canonical rows. Skip the redundant upsert when the Question
                // left Hot unchanged; re-writing it after the Run released its
                // steer contexts would clear `answer_app_context_*`. A pending
                // Question closed by `RunFinished` differs from its Hot view
                // and is still written.
                let evicted = delta
                    .questions
                    .changes
                    .iter()
                    .any(|(key, change)| key == id && matches!(change, Change::Evict(_)));
                if evicted && base.state().questions.get(id) == Some(&touch.value) {
                    continue;
                }
                output.upsert(
                    &question_row(base, cold_base, delta, cold_delta, &touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::QuestionDelete(*id));
            }
        }
    }
    Ok(())
}

fn page_row(page: &crate::state::PageRecord) -> Result<PageRow, ProjectionMaterializeError> {
    Ok(PageRow {
        page_id: page.view.id.to_string(),
        chat_id: page.view.chat.to_string(),
        owner_id: page.view.owner.to_string(),
        bot_id: page.view.bot.to_string(),
        title: page.view.title.clone(),
        access: text(&page.view.access)?,
        read_only: i64::from(page.view.read_only),
        current_version: i64::from(page.view.current_version),
        media_type: page.view.media_type.clone(),
        size: bigint(page.view.size)?,
        sha256: page.view.sha256.clone(),
        created: page.view.created.as_microseconds(),
        updated: page.view.updated.as_microseconds(),
        seq: page.view.seq.as_i64(),
    })
}

fn page_version_row(
    page: Id,
    version: &PageVersionView,
) -> Result<PageVersionRow, ProjectionMaterializeError> {
    Ok(PageVersionRow {
        page_id: page.to_string(),
        version: i64::from(version.version),
        media_type: version.media_type.clone(),
        size: bigint(version.size)?,
        sha256: version.sha256.clone(),
        at: version.at.as_microseconds(),
        seq: version.seq.as_i64(),
    })
}

/// The public link one Page holds after the events of a batch.
#[derive(Clone)]
enum PublicLinkChange {
    /// The link an enable event gave it.
    Enabled(PagePublicLinkProjectionRow),
    /// No link. `Some` names the token a revoke retires only while the stored
    /// row still holds it; `None` removes whatever the Page held.
    Revoked(Option<String>),
}

fn collect_pages(
    cold_delta: &ColdDelta,
    events: &[neha::record::Event],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let mut created_pages = BTreeSet::new();
    let mut links: BTreeMap<Id, PublicLinkChange> = BTreeMap::new();
    // Event order matters: PageDeleted → PageCreated(same id) coalesces to one
    // final Page upsert, but the old immutable versions must still be deleted.
    for event in events {
        match event.kind {
            neha::record::EventKind::PageCreated => {
                let created: neha::record::PageCreated = decode(event)?;
                created_pages.insert(created.page);
            }
            neha::record::EventKind::PageSaved => {
                let saved: PageSaved = decode(event)?;
                let version = PageVersionView {
                    version: saved.version,
                    media_type: saved.media_type.clone(),
                    size: saved.size,
                    sha256: saved.sha256.clone(),
                    at: event.at,
                    seq: event.seq,
                };
                output.upsert(&page_version_row(saved.page, &version)?, true)?;
            }
            neha::record::EventKind::PageDeleted => {
                let deleted: PageDeleted = decode(event)?;
                output.delete_page_versions(deleted.page);
                links.insert(deleted.page, PublicLinkChange::Revoked(None));
            }
            neha::record::EventKind::PagePublicLinkEnabled => {
                let enabled: PagePublicLinkEnabled = decode(event)?;
                links.insert(
                    enabled.page,
                    PublicLinkChange::Enabled(PagePublicLinkProjectionRow {
                        page_id: enabled.page.to_string(),
                        token_hash: enabled.token_hash,
                        enabled_at: event.at.as_microseconds(),
                        seq: event.seq.as_i64(),
                    }),
                );
            }
            neha::record::EventKind::PagePublicLinkRevoked => {
                let revoked: PagePublicLinkRevoked = decode(event)?;
                let change = match links.get(&revoked.page) {
                    // An enable earlier in this batch named another token: the
                    // revoke is late and leaves the new link alone.
                    Some(PublicLinkChange::Enabled(row))
                        if row.token_hash != revoked.token_hash =>
                    {
                        continue;
                    }
                    // The revoked link never reaches the table, and whatever
                    // the Page held before this batch goes with it.
                    Some(PublicLinkChange::Enabled(_)) => PublicLinkChange::Revoked(None),
                    Some(PublicLinkChange::Revoked(_)) => continue,
                    // Only the stored row knows whether this is the current
                    // token, so the delete names the token it may remove.
                    None => PublicLinkChange::Revoked(Some(revoked.token_hash)),
                };
                links.insert(revoked.page, change);
            }
            _ => {}
        }
    }
    for (id, change) in &cold_delta.pages.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&page_row(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => output.delete_page(*id),
        }
    }
    let final_pages = cold_delta
        .pages
        .changes
        .iter()
        .map(|(id, _)| *id)
        .collect::<BTreeSet<_>>();
    // A Page created and removed by a parent cascade in the same batch has no
    // final delta entry. Its event-derived versions are therefore orphans.
    for page in created_pages {
        if !final_pages.contains(&page) {
            output.discard_page_versions(page);
        }
    }
    // A Page the batch deleted has no link to write; its `PageDelete` removes
    // the row the cascade takes.
    for (page, change) in links {
        let deleted = cold_delta
            .pages
            .changes
            .iter()
            .any(|(id, change)| *id == page && matches!(change, Change::Delete { .. }));
        if deleted {
            continue;
        }
        match change {
            PublicLinkChange::Enabled(row) => output.upsert(&row, false)?,
            PublicLinkChange::Revoked(None) => {
                output.delete(ProjectionMutation::PagePublicLinkDelete(page));
            }
            PublicLinkChange::Revoked(Some(token_hash)) => {
                output.delete(ProjectionMutation::PagePublicLinkRevoke { page, token_hash });
            }
        }
    }
    Ok(())
}

fn compaction_row(view: &CompactionView) -> CompactionRow {
    CompactionRow {
        chat_id: view.chat.to_string(),
        thread_id: id(view.thread),
        thread_key: view
            .thread
            .map(|thread| thread.to_string())
            .unwrap_or_default(),
        bot_id: view.bot.to_string(),
        up_to_seq: view.up_to_seq.as_i64(),
        summary: view.summary.clone(),
        seq: view.seq.as_i64(),
    }
}

fn collect_compactions(
    cold_base: &ColdSnapshot,
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in &cold_delta.compactions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&compaction_row(&touch.value), false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::CompactionDelete {
                    chat_id: key.0,
                    thread_key: key.1.map(|thread| thread.to_string()).unwrap_or_default(),
                    bot_id: key.2,
                });
            }
        }
    }
    let mut boundaries = BTreeMap::<(Id, Id), Seq>::new();
    for (_event, compacted) in std::mem::take(&mut event_rows.compactions) {
        if compacted.thread.is_some() {
            continue;
        }
        let key = (compacted.chat, compacted.bot);
        let previous = boundaries.get(&key).copied().or_else(|| {
            let old_key = (compacted.chat, None, compacted.bot);
            cold_base
                .compactions
                .get(&old_key)
                .map(|previous| previous.up_to_seq)
        });
        if let Some(previous) = previous {
            output.insert(ProjectionMutation::MessageCompaction {
                chat_id: compacted.chat,
                boundary_seq: previous,
                compacted: false,
                summary: None,
            });
        }
        // The writer updates the boundary through the indexed (chat_id, seq)
        // point lookup, so no message-id history scan is needed here.
        output.insert(ProjectionMutation::MessageCompaction {
            chat_id: compacted.chat,
            boundary_seq: compacted.up_to_seq,
            compacted: true,
            summary: Some(compacted.summary),
        });
        boundaries.insert(key, compacted.up_to_seq);
    }
    Ok(())
}

fn task_row(task: &TaskView) -> Result<TaskRow, ProjectionMaterializeError> {
    Ok(TaskRow {
        task_id: task.task.to_string(),
        group_id: task.group.to_string(),
        root_message_id: task.root_message.to_string(),
        thread_id: task.thread.to_string(),
        owner_id: task.owner.to_string(),
        assignee_id: id(task.assignee),
        state: scalar_text(&task.state)?,
        active_run_id: id(task.active_run),
        claimed_by_id: id(task.claimed_by),
        created: task.created.as_microseconds(),
        changed_seq: task.changed_seq.as_i64(),
        tags_json: text(&task.tags)?,
        needs_json: text(&task.needs)?,
    })
}

fn collect_tasks(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &cold_delta.tasks.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&task_row(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::TaskDelete(*id));
            }
        }
    }
    Ok(())
}

fn thread_row(thread: &ThreadView) -> Result<ThreadRow, ProjectionMaterializeError> {
    Ok(ThreadRow {
        thread_id: thread.id.to_string(),
        group_id: thread.chat.to_string(),
        author: text(&thread.author)?,
        preview: thread.preview.clone(),
        card_kind: thread.card.clone(),
        file_id: id(thread.file),
        created: thread.created.as_microseconds(),
        created_seq: thread.created_seq.as_i64(),
        reply_count: i64::from(thread.reply_count),
        latest_json: optional_text(&thread.latest)?,
        participants_json: text(&thread.participants)?,
        last_activity: thread.last_activity.as_microseconds(),
        last_activity_seq: thread.last_activity_seq.as_i64(),
        last_run_status: "idle".to_owned(),
    })
}

fn collect_threads(
    cold_base: &ColdSnapshot,
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (group, change) in &cold_delta.group_threads.groups {
        match change {
            GroupChange::Replace { removed, .. } => {
                for thread in removed {
                    output.delete(ProjectionMutation::ThreadDelete(*thread));
                }
            }
            GroupChange::Delete { .. } => {
                output.delete(ProjectionMutation::GroupThreadsDelete { group_id: *group });
                if let Some(threads) = cold_base.group_threads.get(group) {
                    for thread in threads.keys() {
                        output.delete(ProjectionMutation::ThreadDelete(*thread));
                    }
                }
            }
        }
    }
    for ((_group, thread), change) in &cold_delta.group_threads.threads {
        match change {
            Change::Upsert(touch) => {
                output.insert(ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: touch.value.chat,
                    thread_id: touch.value.id,
                });
                output.upsert(&thread_row(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ThreadDelete(*thread));
            }
        }
    }
    // Threads first created and then removed with their Group in this batch do
    // not appear in the nested-map delta. Their retained Messages still name
    // the final thread IDs, so delete those explicitly as well.
    for change in cold_delta.messages.changes.values() {
        let (HistoryChange::Upsert(message) | HistoryChange::Recreate(message)) = change else {
            continue;
        };
        if let Some(thread) = message.thread_id
            && cold_delta
                .group_threads
                .groups
                .iter()
                .any(|(group, change)| {
                    *group == message.chat && matches!(change, GroupChange::Delete { .. })
                })
        {
            output.delete(ProjectionMutation::ThreadDelete(thread));
        }
    }
    Ok(())
}

fn outcome_run(outcome: &StandingOutcome) -> Option<Id> {
    match outcome {
        StandingOutcome::Started { run, .. } | StandingOutcome::Checked { run } => Some(*run),
        StandingOutcome::Skipped { .. } => None,
    }
}

fn collect_standing_firings(
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (work, change) in &cold_delta.standing_firings.changes {
        let Change::Upsert(touch) = change else {
            continue;
        };
        for firing in &touch.value {
            let scheduled = firing.scheduled_at.as_microseconds();
            let fired = event_rows.fired.get(&(*work, scheduled));
            let finished = outcome_run(&firing.outcome)
                .is_some_and(|run| event_rows.finished_runs.contains(&run));
            if fired.is_none() && !finished {
                continue;
            }
            output.upsert(
                &StandingFiringRow {
                    work_id: work.to_string(),
                    scheduled_at: scheduled,
                    fired_at: fired
                        .map_or(firing.fired_at, |event| event.at)
                        .as_microseconds(),
                    seq: fired.map(|event| event.seq.as_i64()),
                    outcome_json: text(&firing.outcome)?,
                    run_id: id(outcome_run(&firing.outcome)),
                    run_status: firing
                        .run_status
                        .map(|status| scalar_text(&status))
                        .transpose()?,
                    run_error: firing.run_error.clone(),
                },
                false,
            )?;
        }
    }
    Ok(())
}

fn collect_group_bot_activity(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    event_rows: &EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let is_group = |chat: Id| {
        base.is_threaded_container(&chat)
            || delta.boards.changes.iter().any(|(id, change)| {
                *id == chat && matches!(change, Change::Upsert(touch) if touch.value.standalone)
            })
            || event_rows.created_groups.contains(&chat)
            || delta
                .groups
                .changes
                .iter()
                .any(|(group, change)| *group == chat && matches!(change, Change::Upsert(_)))
    };
    let mut latest = BTreeMap::<(Id, Id), GroupBotActivityRow>::new();
    // Every MessageAdded contributes to its Group's Bot activity, including a
    // repeated ID at a later cursor: the direct replay applies each event and
    // the row keeps the latest cursor either way.
    for change in cold_delta.messages.changes.values() {
        let (HistoryChange::Upsert(message) | HistoryChange::Recreate(message)) = change else {
            continue;
        };
        if !is_group(message.chat) {
            continue;
        }
        let mut bots = BTreeSet::new();
        if let Author::Bot(bot) = message.author {
            bots.insert(bot);
        }
        if let Some(handoff) = &message.handoff {
            bots.extend(handoff.path.iter().copied());
        }
        for bot in bots {
            let row = GroupBotActivityRow {
                group_id: message.chat.to_string(),
                bot_id: bot.to_string(),
                last_message_id: message.id.to_string(),
                last_seq: message.seq.as_i64(),
            };
            match latest.get(&(message.chat, bot)) {
                Some(previous) if previous.last_seq >= row.last_seq => {}
                _ => {
                    latest.insert((message.chat, bot), row);
                }
            }
        }
    }
    for row in latest.into_values() {
        output.upsert(&row, false)?;
    }
    Ok(())
}

fn collect_memories(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.memories.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&MemoryRow::from_view(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::MemoryDelete(*id));
            }
        }
    }
    Ok(())
}

fn collect_vault_requests(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.vault_requests.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&VaultRequestRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::VaultRequestDelete(*id));
            }
        }
    }
    Ok(())
}

fn collect_vault_uses(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for ((entry, computer), inserted, _) in &delta.vault_uses.changes {
        if *inserted {
            output.upsert(&VaultUseRow::from_pair(*entry, *computer), false)?;
        }
    }
    Ok(())
}

fn collect_core_entities(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.bots.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&BotRow::from_view(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::BotDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.computers.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ComputerRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ComputerDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for ((computer, bot), inserted, _) in &delta.computer_grants.changes {
        if *inserted {
            output.upsert(&ComputerGrantRow::from_pair(*computer, *bot), false)?;
        } else {
            output.delete(ProjectionMutation::ComputerGrantDelete {
                computer_id: *computer,
                bot_id: *bot,
            });
        }
    }
    for (id, change) in &delta.standing_work.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&StandingWorkRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::StandingWorkDelete(*id)),
            Change::Evict(_) => {}
        }
    }

    let failed_for = |id: Id| match delta
        .chat_runs
        .changes
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => touch.value.failed,
        Some(Change::Delete { .. } | Change::Evict(_)) => false,
        None => base.chat_run_failed(&id),
    };
    let resolve_chat = |id: Id| -> Option<&ChatView> {
        match delta
            .chats
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.chat(&id),
        }
    };
    let resolve_group = |id: Id| -> Option<&GroupView> {
        match delta
            .groups
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.group(&id),
        }
    };
    let resolve_board = |id: Id| -> Option<&BoardView> {
        match delta
            .boards
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.board(&id),
        }
    };

    let mut touched_chats = BTreeSet::<Id>::new();
    let mut touched_groups = BTreeSet::<Id>::new();
    let mut touched_boards = BTreeSet::<Id>::new();
    for (id, _) in &delta.chats.changes {
        touched_chats.insert(*id);
    }
    for (id, _) in &delta.groups.changes {
        touched_groups.insert(*id);
    }
    for (id, _) in &delta.boards.changes {
        touched_boards.insert(*id);
    }
    for (id, _) in &delta.chat_runs.changes {
        if resolve_chat(*id).is_some() || base.chat(id).is_some() {
            touched_chats.insert(*id);
        } else if resolve_group(*id).is_some() || base.group(id).is_some() {
            touched_groups.insert(*id);
        } else if resolve_board(*id).is_some_and(|board| board.standalone)
            || base.board(id).is_some_and(|board| board.standalone)
        {
            touched_boards.insert(*id);
        }
    }

    for id in touched_chats {
        let Some(chat) = resolve_chat(id) else {
            output.delete(ProjectionMutation::ChatDelete(id));
            continue;
        };
        output.upsert(&ChatRow::from_view(chat, failed_for(id))?, false)?;
    }

    for id in touched_groups {
        let Some(group) = resolve_group(id) else {
            output.delete(ProjectionMutation::GroupMembersDelete { group_id: id });
            output.delete(ProjectionMutation::GroupDelete(id));
            continue;
        };
        output.upsert(&GroupRow::from_view(group, failed_for(id))?, false)?;
        let members_changed = base
            .group(&id)
            .is_none_or(|previous| previous.members != group.members);
        if members_changed {
            output.delete(ProjectionMutation::GroupMembersDelete { group_id: id });
            for (ordinal, member) in group.members.iter().enumerate() {
                output.upsert(&GroupMemberRow::from_view(id, member, ordinal)?, false)?;
            }
        }
    }

    for id in touched_boards {
        let Some(board) = resolve_board(id) else {
            output.delete(ProjectionMutation::BoardGrantsDelete { board_id: id });
            output.delete(ProjectionMutation::BoardDelete(id));
            continue;
        };
        output.upsert(&BoardRow::from_view(board, failed_for(id))?, false)?;
        let grants_changed = base
            .board(&id)
            .is_none_or(|previous| previous.members != board.members);
        if grants_changed {
            output.delete(ProjectionMutation::BoardGrantsDelete { board_id: id });
            for (ordinal, grant) in board.members.iter().enumerate() {
                output.upsert(&BoardGrantRow::from_view(id, grant, ordinal)?, false)?;
            }
        }
    }

    Ok(())
}

fn apply_order(delta: &OrderDelta, base: &[Id]) -> Vec<Id> {
    let removed = delta
        .removed
        .iter()
        .map(|(index, _)| *index)
        .collect::<BTreeSet<_>>();
    base.iter()
        .enumerate()
        .filter(|(index, _)| !removed.contains(index))
        .map(|(_, id)| *id)
        .chain(delta.appended.iter().copied())
        .collect()
}

fn set_contains<K: Eq + std::hash::Hash>(
    base: &HashSet<K>,
    changes: &[(K, bool, Seq)],
    key: &K,
) -> bool {
    changes
        .iter()
        .find(|(known, _, _)| known == key)
        .map_or_else(|| base.contains(key), |(_, inserted, _)| *inserted)
}

fn vec_ordinal(index: usize, removed: &BTreeSet<usize>) -> Result<u32, ProjectionMaterializeError> {
    let final_index = index - removed.range(..index).count();
    u32::try_from(final_index).map_err(|_| ProjectionMaterializeError::Integer {
        value: final_index as u64,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_ordered_vec<T, R: ProjectionRow>(
    base: &[T],
    delta: &VecDelta<T>,
    table: ProjectionTable,
    id: fn(&T) -> Id,
    make_row: impl Fn(&T, u32) -> Result<R, ProjectionMaterializeError>,
    make_delete: impl Fn(Id) -> ProjectionMutation,
    output: &mut MutationSet,
) -> Result<(BTreeSet<Id>, BTreeSet<usize>), ProjectionMaterializeError> {
    if delta.base.is_empty() && delta.appended.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new()));
    }
    let duplicates = delta.duplicate_ids(id);
    if !duplicates.is_empty() {
        return Err(ProjectionMaterializeError::Duplicate {
            key: ProjectionRowKey::text(table, duplicates[0]),
        });
    }
    let removed = delta
        .base
        .iter()
        .filter(|change| matches!(change.change, Change::Delete { .. }))
        .map(|change| change.index)
        .chain(
            delta
                .appended
                .iter()
                .filter_map(|append| append.replaces_base),
        )
        .collect::<BTreeSet<_>>();
    let replacements = delta
        .base
        .iter()
        .filter_map(|change| match &change.change {
            Change::Upsert(touch) => Some((change.index, touch)),
            Change::Delete { .. } | Change::Evict(_) => None,
        })
        .collect::<BTreeMap<_, _>>();
    let suffix_start = removed.first().copied();
    for append in &delta.appended {
        let append_id = id(&append.touch.value);
        if base
            .iter()
            .enumerate()
            .any(|(index, value)| !removed.contains(&index) && id(value) == append_id)
        {
            return Err(ProjectionMaterializeError::Duplicate {
                key: ProjectionRowKey::text(table, append_id),
            });
        }
    }
    let mut emitted = BTreeSet::new();
    for change in &delta.base {
        match &change.change {
            Change::Upsert(touch) => {
                if suffix_start.is_some_and(|start| change.index >= start) {
                    continue;
                }
                let row = make_row(&touch.value, vec_ordinal(change.index, &removed)?)?;
                output.upsert(&row, false)?;
                emitted.insert(change.id);
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(make_delete(change.id));
                emitted.insert(change.id);
            }
        }
    }
    if let Some(start) = suffix_start {
        for (index, value) in base.iter().enumerate().skip(start) {
            if removed.contains(&index) {
                continue;
            }
            let value = replacements.get(&index).map_or(value, |touch| &touch.value);
            let row = make_row(value, vec_ordinal(index, &removed)?)?;
            output.upsert(&row, false)?;
            emitted.insert(id(value));
        }
    }
    let base_len = base.len() - removed.len();
    for (position, append) in delta.appended.iter().enumerate() {
        let ordinal = u32::try_from(base_len + position).map_err(|_| {
            ProjectionMaterializeError::Integer {
                value: (base_len + position) as u64,
            }
        })?;
        let row = make_row(&append.touch.value, ordinal)?;
        output.upsert(&row, false)?;
        emitted.insert(id(&append.touch.value));
    }
    Ok((emitted, removed))
}

fn collect_config_entities(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let state = base.state();

    // 1. Space settings singleton.
    let mut settings_seq = None;
    for seq_opt in [
        delta.default_thinking.value.as_ref().map(|t| t.seq),
        delta.review_model.value.as_ref().map(|t| t.seq),
        delta.welcome_bot_setting.value.as_ref().map(|t| t.seq),
        delta.standing_work_paused.value.as_ref().map(|t| t.seq),
        delta
            .allow_personal_providers_setting
            .value
            .as_ref()
            .map(|t| t.seq),
        delta.desktop_quotas.value.as_ref().map(|t| t.seq),
        delta.user_order.seq,
        delta.computer_order.seq,
        delta.group_order.seq,
    ]
    .into_iter()
    .flatten()
    {
        settings_seq = Some(settings_seq.map_or(seq_opt, |current: Seq| current.max(seq_opt)));
    }
    if let Some(updated_seq) = settings_seq {
        let dto = crate::entities::dto::SpaceSettingsDto {
            singleton: (),
            default_thinking: delta.default_thinking.get(&state.default_thinking),
            review_model: delta.review_model.get(&state.review_model),
            welcome_bot_setting: delta.welcome_bot_setting.get(&state.welcome_bot_setting),
            standing_work_paused: delta.standing_work_paused.get(&state.standing_work_paused),
            allow_personal_providers_setting: delta
                .allow_personal_providers_setting
                .get(&state.allow_personal_providers_setting),
            desktop_quotas: delta.desktop_quotas.get(&state.desktop_quotas),
            used_bot_workspace_dirs: state.used_bot_workspace_dirs.iter().cloned().collect(),
            user_order: apply_order(&delta.user_order, &state.user_order),
            computer_order: apply_order(&delta.computer_order, &state.computer_order),
            group_order: apply_order(&delta.group_order, &state.group_order),
        };
        output.upsert(&SpaceSettingsRow::from_dto(&dto, updated_seq)?, false)?;
    }

    // 2. Simple config/security maps.
    for (id, change) in &delta.users.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&SpaceUserRow::from_view(&touch.value, touch.seq)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::SpaceUserDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.providers.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ProviderRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ProviderDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.models.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ModelRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ModelDelete(*id)),
            Change::Evict(_) => {}
        }
    }

    // 3. Ordered Vec config/security collections (`approval_rules`, `skills`,
    //    `mcps`, `plugins`, `vault_entries`).
    collect_ordered_vec(
        &state.rules,
        &delta.rules,
        ProjectionTable::ApprovalRules,
        |rule| rule.rule,
        ApprovalRuleRow::from_view,
        ProjectionMutation::ApprovalRuleDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.skills,
        &delta.skills,
        ProjectionTable::Skills,
        |skill| skill.id,
        SkillRow::from_view,
        ProjectionMutation::SkillDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.mcps,
        &delta.mcps,
        ProjectionTable::Mcps,
        |server| server.server,
        McpRow::from_view,
        ProjectionMutation::McpDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.plugins,
        &delta.plugins,
        ProjectionTable::Plugins,
        |plugin| plugin.plugin,
        PluginRow::from_view,
        ProjectionMutation::PluginDelete,
        output,
    )?;
    let last_use_for = |entry_id: Id| {
        changed_value(
            state.vault_last_use(entry_id).as_ref(),
            &delta.vault_last_uses.changes,
            &entry_id,
        )
    };
    let (emitted_vault, removed_vault) = collect_ordered_vec(
        &state.vault,
        &delta.vault,
        ProjectionTable::VaultEntries,
        |entry| entry.entry,
        |entry, ordinal| VaultEntryRow::from_view(entry, ordinal, last_use_for(entry.entry)),
        ProjectionMutation::VaultEntryDelete,
        output,
    )?;
    // Standalone `vault_last_uses` updates (when `delta.vault` itself did not
    // touch the entry) still rewrite the canonical `vault_entries` row.
    for (entry_id, _) in &delta.vault_last_uses.changes {
        if emitted_vault.contains(entry_id) {
            continue;
        }
        if let Some((index, entry)) = state
            .vault
            .iter()
            .enumerate()
            .find(|(index, entry)| !removed_vault.contains(index) && entry.entry == *entry_id)
        {
            let ordinal = vec_ordinal(index, &removed_vault)?;
            output.upsert(
                &VaultEntryRow::from_view(entry, ordinal, last_use_for(*entry_id))?,
                false,
            )?;
        }
    }

    // 4. Unified `user_preferences` (`in_flight_mode`, `approval_mode`,
    //    `primary_bot_id`, `primary_bot_initialized`).
    let mut touched_pref_users = BTreeSet::<Id>::new();
    for (user, _) in &delta.in_flight_modes.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _) in &delta.approval_modes.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _) in &delta.primary_bots.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _, _) in &delta.primary_bot_initialized.changes {
        touched_pref_users.insert(*user);
    }
    for user in touched_pref_users {
        let in_flight_mode = changed_value(
            state.in_flight_modes.get(&user),
            &delta.in_flight_modes.changes,
            &user,
        );
        let approval_mode = changed_value(
            state.approval_modes.get(&user),
            &delta.approval_modes.changes,
            &user,
        );
        let primary_bot = changed_value(
            state.primary_bots.get(&user),
            &delta.primary_bots.changes,
            &user,
        );
        let primary_bot_initialized = set_contains(
            &state.primary_bot_initialized,
            &delta.primary_bot_initialized.changes,
            &user,
        );
        if in_flight_mode.is_none()
            && approval_mode.is_none()
            && primary_bot.is_none()
            && !primary_bot_initialized
        {
            output.delete(ProjectionMutation::UserPreferenceDelete(user));
        } else {
            output.upsert(
                &UserPreferenceRow::from_parts(
                    user,
                    in_flight_mode,
                    approval_mode,
                    primary_bot,
                    primary_bot_initialized,
                )?,
                false,
            )?;
        }
    }

    // 5. `notification_mutes`, consent tables, and screen state.
    for ((user, scope), change) in &delta.notification_mutes.changes {
        match change {
            Change::Upsert(touch) if touch.value => {
                output.upsert(
                    &NotificationMuteRow::from_parts(*user, *scope, true)?,
                    false,
                )?;
            }
            Change::Upsert(_) | Change::Delete { .. } | Change::Evict(_) => {
                // The record stores only muted scopes: an unmute deletes the
                // row rather than writing a `muted = 0` tombstone.
                output.delete(ProjectionMutation::NotificationMuteDelete {
                    user_id: *user,
                    scope_json: encode_sorted_json(scope)?,
                });
            }
        }
    }
    for ((bot, user, computer), inserted, _) in &delta.first_use_allowed.changes {
        if *inserted {
            output.upsert(
                &FirstUseConsentRow::from_triple(*bot, *user, *computer),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::FirstUseConsentDelete {
                bot_id: *bot,
                user_id: *user,
                computer_id: *computer,
            });
        }
    }
    for ((bot, user, skill, script), inserted, _) in &delta.script_runs.changes {
        if *inserted {
            output.upsert(
                &ScriptRunConsentRow::from_parts(*bot, *user, *skill, script.clone()),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ScriptRunConsentDelete {
                bot_id: *bot,
                user_id: *user,
                skill_id: *skill,
                script: script.clone(),
            });
        }
    }
    for ((owner, computer), inserted, _) in &delta.owner_computer_allowed.changes {
        if *inserted {
            output.upsert(
                &OwnerComputerConsentRow::from_pair(*owner, *computer),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::OwnerComputerConsentDelete {
                owner_id: *owner,
                computer_id: *computer,
            });
        }
    }
    for ((computer, bot), change) in &delta.screen_generations.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &ScreenGenerationRow::from_parts(*computer, *bot, touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ScreenGenerationDelete {
                    computer_id: *computer,
                    bot_key: bot.map(|id| id.to_string()).unwrap_or_default(),
                });
            }
        }
    }
    for (bot, change) in &delta.screen_moved_from.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ScreenMoveRow::from_pair(*bot, touch.value), false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ScreenMoveDelete(*bot));
            }
        }
    }

    Ok(())
}

fn collect_active_run_state(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    scopes: &[RunScope],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let state = base.state();
    let runs: HashMap<Id, &Change<RunView>> = delta
        .runs
        .changes
        .iter()
        .map(|(id, change)| (*id, change))
        .collect();
    let terminal_runs: HashMap<Id, &Change<RunView>> = cold_delta
        .terminal_runs
        .changes
        .iter()
        .map(|(id, change)| (*id, change))
        .collect();
    let is_active_run = |id: Id| -> bool {
        match runs.get(&id).copied() {
            Some(Change::Upsert(touch)) => touch.value.status.is_active(),
            Some(Change::Delete { .. } | Change::Evict(_)) => false,
            None if terminal_runs.contains_key(&id) => false,
            None => state
                .runs
                .get(&id)
                .is_some_and(|run| run.status.is_active()),
        }
    };

    // 1. Active Runs (`active_runs`).
    let mut touched_runs = BTreeSet::<Id>::new();
    for (id, _) in &delta.runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &cold_delta.terminal_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_observations.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_decisions.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.observation_required.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.resume_notes.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handoff_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.handoff_since.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handoff_observed.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_usage.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.attended_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handed_off_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.addressed_by_steer_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_app_contexts.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_activity.changes {
        touched_runs.insert(*id);
    }

    for id in touched_runs {
        let change = runs.get(&id).copied();
        let (run, active) = match change {
            Some(Change::Upsert(touch)) => (&touch.value, touch.value.status.is_active()),
            Some(Change::Evict(touch)) => (&touch.value, false),
            Some(Change::Delete { .. }) => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                if scopes.iter().any(|scope| scope.covers(run.bot, run.chat)) {
                    continue;
                }
                (run, false)
            }
            None if terminal_runs.contains_key(&id) => {
                output.delete(ProjectionMutation::ActiveRunEntriesDelete { run_id: id });
                output.delete(ProjectionMutation::ActiveRunDelete(id));
                continue;
            }
            None => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                (run, run.status.is_active())
            }
        };
        if !active {
            output.delete(ProjectionMutation::ActiveRunEntriesDelete { run_id: id });
            output.delete(ProjectionMutation::ActiveRunDelete(id));
            continue;
        }
        let mut dto = ActiveRunDto::from(run);
        dto.resume_note = changed_value(
            state.resume_notes.get(&id),
            &delta.resume_notes.changes,
            &id,
        );
        dto.handoff = set_contains(&state.handoff_runs, &delta.handoff_runs.changes, &id);
        dto.handoff_since = changed_value(
            state.handoff_since.get(&id),
            &delta.handoff_since.changes,
            &id,
        );
        dto.handoff_observed = set_contains(
            &state.handoff_observed,
            &delta.handoff_observed.changes,
            &id,
        );
        dto.run_observation = match delta
            .run_observations
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => state.run_observation(&id).copied(),
        };
        dto.run_decision = match delta
            .run_decisions
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => state.run_decision_binding(id),
        };
        dto.observation_required = match delta
            .observation_required
            .changes
            .iter()
            .find(|(known, _, _)| *known == id)
            .map(|(_, required, _)| *required)
        {
            Some(required) => required,
            None => state.observation_required(id),
        };
        dto.attended = set_contains(&state.attended_runs, &delta.attended_runs.changes, &id);
        dto.handed_off = set_contains(&state.handed_off_runs, &delta.handed_off_runs.changes, &id);
        dto.addressed_by_steer = set_contains(
            &state.addressed_by_steer_runs,
            &delta.addressed_by_steer_runs.changes,
            &id,
        );
        if let Some(ledger) =
            changed_value(state.run_usage_ledger(&id), &delta.run_usage.changes, &id)
        {
            let mut replies: Vec<u32> = ledger.replies.iter().copied().collect();
            replies.sort_unstable();
            let mut steps: Vec<u32> = ledger.steps.iter().copied().collect();
            steps.sort_unstable();
            dto.usage_total = Some(ledger.total);
            dto.usage_replies = replies;
            dto.usage_steps = steps;
        }
        if let Some((context_seq, entries)) = changed_value(
            state.run_app_contexts.get(&id),
            &delta.run_app_contexts.changes,
            &id,
        ) {
            dto.message_app_context_seq = Some(context_seq);
            dto.message_app_context = entries;
        }
        dto.last_activity = changed_value(
            state.run_activity.get(&id),
            &delta.run_activity.changes,
            &id,
        );
        output.upsert(&ActiveRunRow::from_dto(&dto)?, false)?;
    }

    // 2. Active Run child entries (`active_run_entries`).
    collect_active_run_vec(
        &is_active_run,
        &delta.replies.changes,
        &state.replies,
        ActiveRunEntryRow::KIND_REPLY,
        |run, ordinal, reply| {
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_REPLY,
                ordinal.to_string(),
                &RunReplyDto {
                    run,
                    ordinal,
                    reply: reply.clone(),
                },
            )
        },
        output,
    )?;
    collect_active_run_vec(
        &is_active_run,
        &delta.run_steers.changes,
        &state.run_steers,
        ActiveRunEntryRow::KIND_STEER,
        |run, ordinal, message| {
            let (message_seq, app_context) = changed_value(
                state.run_steer_contexts.get(&(run, *message)),
                &delta.run_steer_contexts.changes,
                &(run, *message),
            )
            .map_or((None, Vec::new()), |(seq, entries)| (Some(seq), entries));
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_STEER,
                ordinal.to_string(),
                &RunSteerDto {
                    run,
                    ordinal,
                    message: *message,
                    message_seq,
                    app_context,
                },
            )
        },
        output,
    )?;
    collect_active_run_vec(
        &is_active_run,
        &delta.wait_skips.changes,
        &state.wait_skips,
        ActiveRunEntryRow::KIND_WAIT_SKIP,
        |run, ordinal, skipped| {
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_WAIT_SKIP,
                ordinal.to_string(),
                &WaitSkipDto {
                    run,
                    ordinal,
                    skipped: skipped.clone(),
                },
            )
        },
        output,
    )?;

    let check_answer_unique = |key: &(Id, u32, String), kind: RunAnswerKind| {
        let duplicate = kind != RunAnswerKind::Vault
            && changed_value(
                state.vault_answers.get(key),
                &delta.vault_answers.changes,
                key,
            )
            .is_some()
            || kind != RunAnswerKind::Memory
                && changed_value(
                    state.memory_answers.get(key),
                    &delta.memory_answers.changes,
                    key,
                )
                .is_some()
            || kind != RunAnswerKind::Plan
                && changed_value(state.plan_writes.get(key), &delta.plan_writes.changes, key)
                    .is_some()
            || kind != RunAnswerKind::Subagent
                && changed_value(
                    state.subagent_answers.get(key),
                    &delta.subagent_answers.changes,
                    key,
                )
                .is_some();
        if duplicate {
            return Err(ProjectionMaterializeError::Duplicate {
                key: ProjectionRowKey {
                    table: ProjectionTable::ActiveRunEntries,
                    parts: vec![
                        ProjectionKey::Text(key.0.to_string()),
                        ProjectionKey::Text(ActiveRunEntryRow::KIND_ANSWER.to_owned()),
                        ProjectionKey::Text(ActiveRunEntryRow::answer_key(key.1, &key.2)),
                    ],
                },
            });
        }
        Ok(())
    };
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.vault_answers.changes,
        RunAnswerKind::Vault,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.memory_answers.changes,
        RunAnswerKind::Memory,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.plan_writes.changes,
        RunAnswerKind::Plan,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.subagent_answers.changes,
        RunAnswerKind::Subagent,
        output,
    )?;

    for ((run, step), change) in &delta.reply_seqs.changes {
        if !is_active_run(*run) {
            continue;
        }
        let entry_key = step.to_string();
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        *run,
                        ActiveRunEntryRow::KIND_REPLY_SEQ,
                        entry_key,
                        &ReplySeqDto {
                            run: *run,
                            step: *step,
                            seq: touch.value,
                        },
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: *run,
                    entry_kind: ActiveRunEntryRow::KIND_REPLY_SEQ,
                    entry_key,
                });
            }
        }
    }
    for (run, inserted, _) in &delta.local_runs.changes {
        if *inserted {
            if !is_active_run(*run) {
                continue;
            }
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_LOCAL_RUN.to_owned(),
                    entry_key: String::new(),
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_LOCAL_RUN,
                entry_key: String::new(),
            });
        }
    }
    for (run, change) in &delta.run_denied_calls.changes {
        match change {
            Change::Upsert(touch) => {
                if !is_active_run(*run) {
                    continue;
                }
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        *run,
                        ActiveRunEntryRow::KIND_RUN_DENIED_CALLS,
                        String::new(),
                        &touch.value,
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: *run,
                    entry_kind: ActiveRunEntryRow::KIND_RUN_DENIED_CALLS,
                    entry_key: String::new(),
                });
            }
        }
    }
    // `screen_runs` and `app_control_runs` are tracked independently of
    // `is_active_run` so hydration matches replayed state identically.
    for (run, inserted, _) in &delta.screen_runs.changes {
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_SCREEN_RUN.to_owned(),
                    entry_key: String::new(),
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_SCREEN_RUN,
                entry_key: String::new(),
            });
        }
    }
    for ((run, computer), inserted, _) in &delta.app_control_runs.changes {
        let entry_key = computer.to_string();
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_APP_CONTROL_RUN.to_owned(),
                    entry_key,
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_APP_CONTROL_RUN,
                entry_key,
            });
        }
    }

    Ok(())
}

fn collect_active_run_vec<T: Clone>(
    is_active_run: &impl Fn(Id) -> bool,
    changes: &[(Id, Change<Vec<T>>)],
    base: &HashMap<Id, Vec<T>>,
    entry_kind: &'static str,
    make_row: impl Fn(Id, u32, &T) -> Result<ActiveRunEntryRow, ProjectionMaterializeError>,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (run, change) in changes {
        if !is_active_run(*run) {
            continue;
        }
        let previous = base.get(run).map(Vec::as_slice).unwrap_or(&[]);
        let after = match change {
            Change::Upsert(touch) => touch.value.as_slice(),
            Change::Delete { .. } | Change::Evict(_) => &[][..],
        };
        for (position, value) in after.iter().enumerate() {
            let ordinal =
                u32::try_from(position).map_err(|_| ProjectionMaterializeError::Integer {
                    value: position as u64,
                })?;
            output.upsert(&make_row(*run, ordinal, value)?, false)?;
        }
        for position in after.len()..previous.len() {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind,
                entry_key: position.to_string(),
            });
        }
    }
    Ok(())
}

type RunAnswerKey = (Id, u32, String);

fn collect_active_run_answers<T: Clone + Serialize>(
    is_active_run: &impl Fn(Id) -> bool,
    check_unique: &impl Fn(&RunAnswerKey, RunAnswerKind) -> Result<(), ProjectionMaterializeError>,
    changes: &[(RunAnswerKey, Change<T>)],
    kind: RunAnswerKind,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in changes {
        if !is_active_run(key.0) {
            continue;
        }
        let entry_key = ActiveRunEntryRow::answer_key(key.1, &key.2);
        match change {
            Change::Upsert(touch) => {
                check_unique(key, kind)?;
                let dto = RunAnswerDto {
                    run: key.0,
                    step: key.1,
                    call: key.2.clone(),
                    kind,
                    value: serde_json::to_value(&touch.value)
                        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))?,
                };
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        key.0,
                        ActiveRunEntryRow::KIND_ANSWER,
                        entry_key,
                        &dto,
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: key.0,
                    entry_kind: ActiveRunEntryRow::KIND_ANSWER,
                    entry_key,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Touch;
    use neha::record::NotificationScope;

    #[test]
    fn a_false_notification_mute_projects_a_delete_instead_of_a_tombstone_row() {
        let owner = Id::new();
        let unmuted_bot = NotificationScope::Bot { bot: Id::new() };
        let unmuted_group = NotificationScope::Group { group: Id::new() };
        let seq = |value| Seq::from_i64(value).unwrap();
        let base = State::default();
        let mut delta = StateDelta::default();
        delta.notification_mutes.changes.extend([
            (
                (owner, NotificationScope::Space),
                Change::Upsert(Touch {
                    value: true,
                    seq: seq(1),
                }),
            ),
            (
                (owner, unmuted_bot),
                Change::Upsert(Touch {
                    value: false,
                    seq: seq(2),
                }),
            ),
            ((owner, unmuted_group), Change::Delete { seq: seq(3) }),
        ]);

        let mutations = ProjectionPlanner::mutations(
            &base,
            &delta,
            &ColdSnapshot::default(),
            &ColdDelta::default(),
            &[],
            &[],
        )
        .unwrap();

        assert!(
            mutations.iter().all(|mutation| !matches!(
                mutation,
                ProjectionMutation::NotificationMuteUpsert(row) if row.muted == 0
            )),
            "no notification mute row may store a false tombstone"
        );
        assert_eq!(
            mutations
                .iter()
                .filter(|mutation| matches!(
                    mutation,
                    ProjectionMutation::NotificationMuteUpsert(_)
                ))
                .count(),
            1
        );
        assert_eq!(
            mutations
                .iter()
                .filter(|mutation| matches!(
                    mutation,
                    ProjectionMutation::NotificationMuteDelete { .. }
                ))
                .count(),
            2
        );
    }
}
