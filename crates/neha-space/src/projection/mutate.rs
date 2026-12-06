//! Derives coalesced projection rows from touched after-images and events.

use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::record::{
    ActionFinished, ActionStarted, Author, Compacted, GroupCreated, PageDeleted, PageSaved,
    RunFinished, StandingOutcome, StandingWorkFired,
};
use neha::seq::Seq;
use thiserror::Error;

use crate::entities::{AccessDto, ActionDto, ApprovalDto, StepDto};
use crate::state::{
    ActionView, ApprovalView, Change, CompactionView, FileView, GroupChange, MessageView,
    PageVersionView, QuestionView, RunView, State, StateDelta, TaskView, ThreadView,
};

use super::*;

/// A projection invariant or row-serialization failure. Rejection happens
/// before any append SQL is written.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub(crate) enum ProjectionMaterializeError {
    #[error("duplicate projection primary key {key:?}")]
    Duplicate { key: ProjectionRowKey },
    #[error("projection JSON could not be built: {0}")]
    Json(String),
    #[error("projection integer {value} does not fit BIGINT")]
    Integer { value: u64 },
    #[error("projection ordinal {ordinal} does not fit u32")]
    Ordinal { ordinal: usize },
    #[error("event {kind:?} at sequence {seq} could not be projected: {message}")]
    Event {
        kind: neha::record::EventKind,
        seq: Seq,
        message: String,
    },
}

pub(crate) struct ProjectionPlanner;

impl ProjectionPlanner {
    pub(crate) fn mutations(
        base: &State,
        delta: &StateDelta,
        events: &[neha::record::Event],
    ) -> Result<Vec<ProjectionMutation>, ProjectionMaterializeError> {
        let mut output = MutationSet::default();
        let mut event_rows = EventRows::from_events(events)?;
        collect_messages(delta, &mut output)?;
        collect_files(delta, &mut output)?;
        collect_pages(base, delta, events, &mut output)?;
        collect_runs(base, delta, &mut event_rows, &mut output)?;
        collect_approvals_and_questions(base, delta, &mut output)?;
        collect_compactions(base, delta, &mut event_rows, &mut output)?;
        collect_tasks(delta, &mut output)?;
        collect_threads(base, delta, &mut output)?;
        collect_standing_firings(delta, &mut event_rows, &mut output)?;
        collect_group_bot_activity(base, delta, &event_rows, &mut output)?;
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
        self.delete_page_versions(page);
        self.delete(ProjectionMutation::PageDelete(page));
    }

    fn delete_page_versions(&mut self, page: Id) {
        self.rows.retain(|key, _| {
            !(key.table == ProjectionTable::PageVersions
                && key.parts.first() == Some(&ProjectionKey::Text(page.to_string())))
        });
    }

    fn delete_run(&mut self, run: Id, chat: Id, thread: Option<Id>, actions: Vec<Id>) {
        self.remove(&ProjectionRowKey::text(ProjectionTable::Runs, run));
        for action in &actions {
            self.remove(&ProjectionRowKey::text(ProjectionTable::Actions, *action));
        }
        if let Some(thread) = thread {
            self.insert(ProjectionMutation::RefreshThreadRunStatus {
                chat_id: chat,
                thread_id: thread,
            });
        }
        self.delete(ProjectionMutation::RunDelete {
            run_id: run,
            chat_id: chat,
            thread_id: thread,
            actions,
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
                    rows.action_seqs.insert(data.action, event.seq);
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

fn ordinal(value: usize) -> Result<u32, ProjectionMaterializeError> {
    u32::try_from(value).map_err(|_| ProjectionMaterializeError::Ordinal { ordinal: value })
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
        Some(Change::Delete { .. }) | None => base.cloned(),
    }
}

fn message_row(message: &MessageView) -> Result<MessageRow, ProjectionMaterializeError> {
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
    })
}

fn collect_messages(
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for change in &delta.messages.base {
        match &change.change {
            Change::Upsert(touch) => output.upsert(&message_row(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::MessageDelete(change.id)),
        }
    }
    for append in &delta.messages.appended {
        output.upsert(&message_row(&append.touch.value)?, true)?;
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

fn collect_files(
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for change in &delta.files.base {
        match &change.change {
            Change::Upsert(touch) => output.upsert(&file_row(&touch.value)?, true)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::FileDelete(change.id)),
        }
    }
    for append in &delta.files.appended {
        output.upsert(&file_row(&append.touch.value)?, true)?;
    }
    Ok(())
}

fn final_message<'a>(base: &'a State, delta: &'a StateDelta, id: Id) -> Option<&'a MessageView> {
    if let Some(append) = delta
        .messages
        .appended
        .iter()
        .find(|append| append.touch.value.id == id)
    {
        return Some(&append.touch.value);
    }
    if let Some(change) = delta.messages.base.iter().find(|change| change.id == id) {
        return match &change.change {
            Change::Upsert(touch) => Some(&touch.value),
            Change::Delete { .. } => None,
        };
    }
    base.messages.iter().find(|message| message.id == id)
}

fn thread_for_message(base: &State, delta: &StateDelta, message: Id) -> Option<Id> {
    final_message(base, delta, message).and_then(|message| message.thread_id)
}

fn run_row(
    base: &State,
    delta: &StateDelta,
    run: &RunView,
) -> Result<RunRow, ProjectionMaterializeError> {
    let usage = run.usage.unwrap_or_default();
    Ok(RunRow {
        run_id: run.id.to_string(),
        chat_id: run.chat.to_string(),
        thread_id: id(thread_for_message(base, delta, run.message)),
        bot_id: run.bot.to_string(),
        acting_id: run.acting.to_string(),
        command_id: run.command.to_string(),
        message_id: run.message.to_string(),
        origin: scalar_text(&run.origin)?,
        quiet: i64::from(run.quiet),
        standing_work_id: id(run.standing_work),
        standing_scheduled_at: run.standing_scheduled_at.map(|at| at.as_microseconds()),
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
        actions_json: text(
            &run.actions
                .iter()
                .map(|action| {
                    let generation = changed_value(
                        base.screenshot_generations.get(&action.id),
                        &delta.screenshot_generations.changes,
                        &action.id,
                    );
                    ActionDto {
                        run: run.id,
                        screenshot_generation: generation,
                        ..ActionDto::from(action)
                    }
                })
                .collect::<Vec<_>>(),
        )?,
        plan_json: text(&run.plan)?,
        waiting_json: optional_text(&run.waiting)?,
    })
}

fn action_row(
    run: Id,
    action: &ActionView,
    seq: Seq,
) -> Result<ActionRow, ProjectionMaterializeError> {
    Ok(ActionRow {
        action_id: action.id.to_string(),
        run_id: run.to_string(),
        step: i64::from(action.step),
        seq: seq.as_i64(),
        tool: action.tool.clone(),
        arguments_json: text(&action.arguments)?,
        server_id: id(action.server),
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
    })
}

fn collect_runs(
    base: &State,
    delta: &StateDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (run_id, change) in &delta.runs.changes {
        match change {
            Change::Upsert(touch) => {
                let row = run_row(base, delta, &touch.value)?;
                if let Some(thread) = row.thread_id.as_ref().and_then(|value| value.parse().ok()) {
                    output.insert(ProjectionMutation::RefreshThreadRunStatus {
                        chat_id: touch.value.chat,
                        thread_id: thread,
                    });
                }
                output.upsert(&row, false)?;
                for action in &touch.value.actions {
                    if let Some(seq) = event_rows.action_seqs.get(&action.id) {
                        output.upsert(&action_row(*run_id, action, *seq)?, false)?;
                    }
                }
            }
            Change::Delete { .. } => {
                let Some(run) = base.runs.get(run_id) else {
                    continue;
                };
                let actions = run
                    .actions
                    .iter()
                    .map(|action| action.id)
                    .collect::<BTreeSet<_>>();
                let thread = thread_for_message(base, delta, run.message);
                output.delete_run(*run_id, run.chat, thread, actions.into_iter().collect());
            }
        }
    }
    Ok(())
}

fn approval_row(
    approval: &ApprovalView,
    ordinal: u32,
) -> Result<ApprovalRow, ProjectionMaterializeError> {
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
        card_json: text(&ApprovalDto {
            ordinal,
            ..ApprovalDto::from(approval)
        })?,
    })
}

fn question_row(question: &QuestionView) -> Result<QuestionRow, ProjectionMaterializeError> {
    Ok(QuestionRow {
        question_id: question.question.to_string(),
        message_id: Some(question.message.to_string()),
        run_id: question.run.to_string(),
        chat_id: question.chat.to_string(),
        bot_id: question.bot.to_string(),
        acting_id: question.acting.to_string(),
        step: i64::from(question.step),
        call: question.call.clone(),
        input_json: text(&question.input)?,
        decision_json: optional_text(&question.decision)?,
        answer_id: id(question.answer),
        expired: i64::from(question.expired),
        closed: i64::from(question.closed),
        expires_at: question.expires_at.map(|at| at.as_microseconds()),
        seq: question.seq.as_i64(),
    })
}

fn collect_approvals_and_questions(
    base: &State,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let removed = delta
        .approvals
        .base
        .iter()
        .filter_map(|change| matches!(change.change, Change::Delete { .. }).then_some(change.index))
        .chain(
            delta
                .approvals
                .appended
                .iter()
                .filter_map(|append| append.replaces_base),
        )
        .collect::<BTreeSet<_>>();
    let base_len = base.approvals.len() - removed.len();
    for change in &delta.approvals.base {
        match &change.change {
            Change::Upsert(touch) => {
                let ordinal = ordinal(change.index - removed.range(..change.index).count())?;
                output.upsert(&approval_row(&touch.value, ordinal)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ApprovalDelete(change.id)),
        }
    }
    for (position, append) in delta.approvals.appended.iter().enumerate() {
        let ordinal = ordinal(base_len + position)?;
        output.upsert(&approval_row(&append.touch.value, ordinal)?, false)?;
    }
    for (id, change) in &delta.questions.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&question_row(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::QuestionDelete(*id)),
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

fn collect_pages(
    base: &State,
    delta: &StateDelta,
    events: &[neha::record::Event],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    // Event-derived immutable versions are inserted before final page
    // tombstones, so PageSaved → PageDeleted cannot leave an orphan version.
    for event in events {
        if event.kind == neha::record::EventKind::PageSaved {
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
        } else if event.kind == neha::record::EventKind::PageDeleted {
            let deleted: PageDeleted = decode(event)?;
            output.delete_page_versions(deleted.page);
        }
    }
    for (id, change) in &delta.pages.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&page_row(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete_page(*id),
        }
    }
    let live_pages = base
        .pages
        .keys()
        .map(Id::to_string)
        .chain(
            delta
                .pages
                .changes
                .iter()
                .filter(|(_, change)| matches!(change, Change::Upsert(_)))
                .map(|(id, _)| id.to_string()),
        )
        .collect::<BTreeSet<_>>();
    output.rows.retain(|key, _| {
        key.table != ProjectionTable::PageVersions
            || key.parts.first().is_some_and(|part| match part {
                ProjectionKey::Text(page) => live_pages.contains(page),
                ProjectionKey::Integer(_) => false,
            })
    });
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
    base: &State,
    delta: &StateDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in &delta.compactions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&compaction_row(&touch.value), false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::CompactionDelete {
                chat_id: key.0,
                thread_key: key.1.map(|thread| thread.to_string()).unwrap_or_default(),
                bot_id: key.2,
            }),
        }
    }
    let mut boundaries = BTreeMap::<(Id, Id), Id>::new();
    for (_event, compacted) in std::mem::take(&mut event_rows.compactions) {
        if compacted.thread.is_some() {
            continue;
        }
        let key = (compacted.chat, compacted.bot);
        let previous = boundaries.get(&key).copied().or_else(|| {
            let old_key = (compacted.chat, None, compacted.bot);
            base.compactions.get(&old_key).and_then(|previous| {
                base.messages.iter().find_map(|message| {
                    (message.chat == compacted.chat && message.seq == previous.up_to_seq)
                        .then_some(message.id)
                })
            })
        });
        if let Some(previous) = previous {
            output.insert(ProjectionMutation::MessageCompaction {
                message_id: previous,
                compacted: false,
                summary: None,
            });
        }
        let boundary = delta
            .messages
            .appended
            .iter()
            .map(|append| &append.touch.value)
            .chain(
                delta
                    .messages
                    .base
                    .iter()
                    .filter_map(|change| match &change.change {
                        Change::Upsert(touch) => Some(&touch.value),
                        Change::Delete { .. } => None,
                    }),
            )
            .chain(base.messages.iter())
            .filter(|message| {
                !delta.messages.base.iter().any(|change| {
                    change.id == message.id && matches!(change.change, Change::Delete { .. })
                })
            })
            .find(|message| message.chat == compacted.chat && message.seq == compacted.up_to_seq);
        if let Some(message) = boundary {
            output.insert(ProjectionMutation::MessageCompaction {
                message_id: message.id,
                compacted: true,
                summary: Some(compacted.summary),
            });
            boundaries.insert(key, message.id);
        }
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
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.tasks.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&task_row(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::TaskDelete(*id)),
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
    base: &State,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (group, change) in &delta.group_threads.groups {
        match change {
            GroupChange::Replace { removed, .. } => {
                for thread in removed {
                    output.delete(ProjectionMutation::ThreadDelete(*thread));
                }
            }
            GroupChange::Delete { .. } => {
                if let Some(threads) = base.group_threads.get(group) {
                    for thread in threads.keys() {
                        output.delete(ProjectionMutation::ThreadDelete(*thread));
                    }
                }
            }
        }
    }
    for ((_group, thread), change) in &delta.group_threads.threads {
        match change {
            Change::Upsert(touch) => {
                output.insert(ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: touch.value.chat,
                    thread_id: touch.value.id,
                });
                output.upsert(&thread_row(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ThreadDelete(*thread)),
        }
    }
    // Threads first created and then removed with their Group in this batch do
    // not appear in the nested-map delta. Their retained Messages still name
    // the final thread IDs, so delete those explicitly as well.
    for append in &delta.messages.appended {
        if let Some(thread) = append.touch.value.thread_id
            && delta.group_threads.groups.iter().any(|(group, change)| {
                *group == append.touch.value.chat && matches!(change, GroupChange::Delete { .. })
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
    delta: &StateDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (work, change) in &delta.standing_firings.changes {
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
    base: &State,
    delta: &StateDelta,
    event_rows: &EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let is_group = |chat: Id| {
        base.groups.contains_key(&chat)
            || event_rows.created_groups.contains(&chat)
            || delta
                .groups
                .changes
                .iter()
                .any(|(group, change)| *group == chat && matches!(change, Change::Upsert(_)))
    };
    let mut latest = BTreeMap::<(Id, Id), GroupBotActivityRow>::new();
    for append in &delta.messages.appended {
        let message = &append.touch.value;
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
