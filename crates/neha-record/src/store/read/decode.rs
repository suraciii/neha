//! Query helpers, SQL row types, and the row-to-domain decoders of the
//! projection reads.

use std::collections::HashSet;

use neha::id::Id;
use neha::record::AutomationOutcome;
#[cfg(test)]
use neha::record::RunStatus;
use neha::seq::Seq;
use neha::surface::{PageSummary, PageView};
use neha::time::Timestamp;
use neha::usage::Usage;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{
    ActionImageSnapshot, BotTemplateLinkRow, PagePublicLinkRow, RunIdentity, RunSnapshot,
    SubagentRun, ThreadSnapshot,
};
use crate::entities::StepDto;
use crate::projection::{
    ActionRow, CompactionRow, FileRow, MemoryRow, MessageRow, PageRow, RunRow, TaskRow, ThreadRow,
    VaultRequestRow,
};
use crate::state::{
    ActionView, AutomationFireView, CompactionView, FileView, MemoryView, MessageView, RunView,
    StepView, TaskView, ThreadView, VaultRequestView, WorkPlan, WorkPlanSummary,
};
use crate::store::{StoreError, StoredRunMetadata, thinking_level_from_text};

pub fn read_limit(limit: Option<usize>) -> Result<Option<i64>, StoreError> {
    limit
        .map(|limit| {
            i64::try_from(limit)
                .map_err(|_| StoreError::Corrupt("read limit is too large".to_owned()))
        })
        .transpose()
}

pub fn sorted_unique_ids(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Maximum Unicode scalars passed to SQLite's FTS5 trigram prefilter phrase.
///
/// Every caller pairs `messages_fts MATCH` with an exact `instr(text_folded, query) > 0`
/// check on the full query. Capping the trigram phrase to a prefix has zero
/// false negatives (every match of `query` contains its prefix) and prevents
/// SQLite's trigram tokenizer from doing `O(N^2)` posting-list intersection on
/// multi-kilobyte queries.
const MAX_FTS_TRIGRAM_PREFIX_CHARS: usize = 64;

/// Quotes one folded query (or its bounded trigram prefilter prefix) as an FTS5
/// phrase. Doubling a quote is FTS5's string-literal escape; the query never
/// becomes FTS syntax.
pub fn sqlite_fts_query(query: &str) -> String {
    let prefix = match query.char_indices().nth(MAX_FTS_TRIGRAM_PREFIX_CHARS) {
        Some((byte_index, _)) => &query[..byte_index],
        None => query,
    };
    format!("\"{}\"", prefix.replace('"', "\"\""))
}

/// Makes one folded query a literal SQL LIKE substring. Both backends use the
/// same escape rule so `%`, `_`, and `\\` remain searchable characters.
pub fn search_like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for character in query.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

#[derive(Debug)]
pub struct RunIdentityRow {
    pub run_id: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub bot_id: String,
    pub acting_id: String,
    pub subagent: Option<String>,
    pub origin: String,
    pub status: String,
    pub seq: i64,
}

impl RunIdentityRow {
    pub fn into_identity(self) -> Result<RunIdentity, StoreError> {
        Ok(RunIdentity {
            id: id(self.run_id)?,
            chat: id(self.chat_id)?,
            thread: optional_id(self.thread_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            subagent: optional_id(self.subagent)?,
            origin: scalar(self.origin)?,
            status: scalar(self.status)?,
            seq: seq(self.seq)?,
        })
    }
}

/// The joined SQL row decoded before the route applies its Hot ACL.
#[derive(Debug)]
pub struct ActionImageRow {
    pub run_id: String,
    pub chat_id: String,
    pub acting_id: String,
    pub status: String,
    pub seq: i64,
    pub image_sha256: Option<String>,
}

impl ActionImageRow {
    pub fn into_snapshot(self) -> Result<ActionImageSnapshot, StoreError> {
        Ok(ActionImageSnapshot {
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            acting: id(self.acting_id)?,
            status: scalar(self.status)?,
            seq: seq(self.seq)?,
            digest: self.image_sha256,
        })
    }
}

/// The joined Run row decoded without trusting malformed legacy JSON.
#[derive(Debug)]
pub struct RunReadRow {
    pub run: RunRow,
    pub finished_at: Option<i64>,
    pub model_name: Option<String>,
    pub thinking_level: Option<String>,
    pub reasoning_present: i64,
}

impl RunReadRow {
    pub fn into_snapshot(self) -> Result<RunSnapshot, StoreError> {
        let has_reasoning = boolean(self.reasoning_present)?;
        let metadata = self
            .model_name
            .map(|model_name| {
                Ok::<StoredRunMetadata, StoreError>(StoredRunMetadata {
                    run: id(self.run.run_id.clone())?,
                    model_name,
                    thinking_level: thinking_level_from_text(self.thinking_level)?,
                    has_reasoning,
                })
            })
            .transpose()?;
        let finished_at = optional_timestamp(self.finished_at)?;
        let mut run = self.run.into_view()?;
        run.finished_at = finished_at;
        Ok(RunSnapshot {
            run,
            metadata,
            has_reasoning,
            action_tools: Vec::new(),
        })
    }
}

/// The slim Subagent row returned by both SQL backends.
#[derive(Debug)]
pub struct SubagentReadRow {
    pub run_id: String,
    pub subagent: String,
    pub chat_id: String,
    pub bot_id: String,
    pub acting_id: String,
    pub origin: String,
    pub seq: i64,
    pub started_at: Option<i64>,
    pub status: String,
    pub subagent_title: Option<String>,
    pub result: Option<String>,
    pub error: Option<String>,
    pub step_count: i64,
    pub plan_count: i64,
    /// The raw projection code; decode with `state::taint::decode_projection`.
    pub taint_code: Option<i64>,
}

pub fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

pub fn id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

pub fn optional_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(id).transpose()
}

pub fn timestamp(value: i64) -> Result<Timestamp, StoreError> {
    Timestamp::from_microseconds(value).ok_or_else(|| corrupt("timestamp is out of range"))
}

pub fn optional_timestamp(value: Option<i64>) -> Result<Option<Timestamp>, StoreError> {
    value.map(timestamp).transpose()
}

pub fn seq(value: i64) -> Result<Seq, StoreError> {
    Seq::from_i64(value).ok_or_else(|| corrupt("sequence is out of range"))
}

pub fn optional_seq(value: Option<i64>) -> Result<Option<Seq>, StoreError> {
    value.map(seq).transpose()
}

pub fn boolean(value: i64) -> Result<bool, StoreError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt("projection boolean is not zero or one")),
    }
}

pub fn count(value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| corrupt("projection count is out of range"))
}

pub fn total(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection count is negative"))
}

pub fn bytes(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection byte count is negative"))
}

pub fn json<T: DeserializeOwned>(text: &str) -> Result<T, StoreError> {
    serde_json::from_str(text)
        .map_err(|error| corrupt(format!("projection JSON is invalid: {error}")))
}

pub fn scalar<T: DeserializeOwned>(text: String) -> Result<T, StoreError> {
    serde_json::from_value(Value::String(text))
        .map_err(|error| corrupt(format!("projection scalar is invalid: {error}")))
}

fn optional_json<T: DeserializeOwned>(text: Option<String>) -> Result<Option<T>, StoreError> {
    text.map(|text| json(&text)).transpose()
}

/// Decodes the same Checked/Started proof that Hot `automation_check_is_baseline`
/// uses. A malformed outcome makes the projection fall back rather than guess.
pub fn automation_baseline_runs(outcomes: impl IntoIterator<Item = String>) -> Option<HashSet<Id>> {
    let mut runs = HashSet::new();
    for outcome in outcomes {
        let Ok(outcome) = serde_json::from_str::<AutomationOutcome>(&outcome) else {
            return None;
        };
        match outcome {
            AutomationOutcome::Checked { run } => {
                runs.insert(run);
            }
            AutomationOutcome::Started {
                check: Some(check), ..
            } => {
                runs.insert(check);
            }
            AutomationOutcome::Started { check: None, .. } | AutomationOutcome::Skipped { .. } => {}
        }
    }
    Some(runs)
}

impl MessageRow {
    pub fn into_view(self) -> Result<MessageView, StoreError> {
        let file = optional_id(self.file_id)?;
        let files =
            optional_json::<Vec<Id>>(self.files_json.filter(|json| !json.trim().is_empty()))?
                .unwrap_or_default();
        let files = neha::record::canonical_message_files(file, &files);
        Ok(MessageView {
            id: id(self.message_id)?,
            chat: id(self.chat_id)?,
            author: json(&self.author)?,
            acting: optional_id(self.acting_id)?,
            text: self.text,
            file: files.first().copied(),
            files,
            card: optional_json(self.card_json)?,
            task_status: None,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
            run: optional_id(self.run_id)?,
            runs: json(&self.runs_json)?,
            mentions: json(&self.mentions_json)?,
            all_bots: boolean(self.all_bots)?,
            thread_id: optional_id(self.thread_id)?,
            reply_to: optional_id(self.reply_to_id)?,
            handoff: optional_json(self.handoff_json)?,
            compacted: Some(boolean(self.compacted)?),
            compacted_summary: self.compacted_summary,
            run_summary: None,
            automation: optional_json(self.automation_json)?,
            source_channel: optional_json(self.source_channel)?,

            app_context: Vec::new(),
        })
    }
}

impl ThreadRow {
    pub fn into_snapshot(self) -> Result<ThreadSnapshot, StoreError> {
        let status = scalar(self.last_run_status)?;
        let work_plan = decode_work_plan(
            self.plan_json.as_deref(),
            self.plan_updated_at,
            self.plan_updated_by.as_deref(),
        )?;
        let work_plan_summary = work_plan.as_ref().map(WorkPlanSummary::from);
        Ok(ThreadSnapshot {
            status,
            work_plan: work_plan.clone(),
            thread: ThreadView {
                id: id(self.thread_id)?,
                chat: id(self.group_id)?,
                author: json(&self.author)?,
                preview: self.preview,
                card: self.card_kind,
                file: optional_id(self.file_id)?,
                created: timestamp(self.created)?,
                created_seq: seq(self.created_seq)?,
                reply_count: count(self.reply_count)?,
                latest: optional_json(self.latest_json)?,
                participants: json(&self.participants_json)?,
                last_activity: timestamp(self.last_activity)?,
                last_activity_seq: seq(self.last_activity_seq)?,
                archived_at: optional_timestamp(self.archived_at)?,
                work_plan_summary,
                work_plan,
            },
        })
    }
}

/// Decodes one work surface's persisted progress columns.
///
/// A surface with no stored list has no work plan. A stored list is the whole
/// entry array and carries the time it was written; a blank list clears it.
pub fn decode_work_plan(
    plan_json: Option<&str>,
    updated_at: Option<i64>,
    updated_by: Option<&str>,
) -> Result<Option<WorkPlan>, StoreError> {
    let Some(plan_json) = plan_json else {
        return Ok(None);
    };
    let entries: Vec<neha::record::PlanEntry> =
        serde_json::from_str(plan_json).map_err(|error| corrupt(format!("plan_json: {error}")))?;
    if entries.is_empty() {
        return Ok(None);
    }
    let updated_at = updated_at
        .ok_or_else(|| corrupt("a stored work plan is missing its update time"))
        .and_then(|at| {
            Timestamp::from_microseconds(at)
                .ok_or_else(|| corrupt("a work plan update time is out of range"))
        })?;
    let updated_by = updated_by
        .map(|text| {
            text.parse::<Id>()
                .map_err(|_| corrupt("plan_updated_by is not a UUID"))
        })
        .transpose()?;
    Ok(Some(WorkPlan {
        entries,
        updated_at,
        updated_by,
    }))
}

impl FileRow {
    pub fn into_view(self) -> Result<FileView, StoreError> {
        Ok(FileView {
            id: id(self.file_id)?,
            chat: id(self.chat_id)?,
            name: self.name,
            media_type: self.media_type,
            size: bytes(self.size)?,
            sha256: self.sha256,
            author: json(&self.author)?,
            acting: optional_id(self.acting_id)?,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
        })
    }
}

impl TaskRow {
    pub fn into_view(self) -> Result<TaskView, StoreError> {
        self.into_view_inner(false)
    }

    /// Decodes a Task row with its bounded state timeline hydrated.
    pub fn into_view_with_history(self) -> Result<TaskView, StoreError> {
        self.into_view_inner(true)
    }

    fn into_view_inner(self, with_history: bool) -> Result<TaskView, StoreError> {
        let history_at = self
            .state_history_json
            .as_deref()
            .and_then(|raw| {
                serde_json::from_str::<Vec<crate::state::TaskStateTransition>>(raw).ok()
            })
            .and_then(|history| history.last().map(|transition| transition.at));
        Ok(TaskView {
            task: id(self.task_id)?,
            group: id(self.group_id)?,
            root_message: id(self.root_message_id)?,
            thread: id(self.thread_id)?,
            title: self.title,
            owner: id(self.owner_id)?,
            assignee: optional_id(self.assignee_id)?,
            tags: json(&self.tags_json)?,
            needs: json(&self.needs_json)?,
            origin_message: optional_id(self.origin_message_id)?,
            external_taint: self.external_taint.map(boolean).transpose()?,
            state_changed_at: match self.state_changed_at {
                Some(value) => Some(timestamp(value)?),
                None => Some(history_at.unwrap_or(timestamp(self.created)?)),
            },
            work_plan_summary: None,
            state: scalar(self.state)?,
            active_run: optional_id(self.active_run_id)?,
            claimed_by: optional_id(self.claimed_by_id)?,
            created: timestamp(self.created)?,
            changed_seq: seq(self.changed_seq)?,
            state_reason: self.state_reason,
            state_history: if with_history {
                match self.state_history_json {
                    Some(raw) => Some(json(&raw)?),
                    None => None,
                }
            } else {
                None
            },
            archived_at: optional_timestamp(self.archived_at)?,
        })
    }
}

impl CompactionRow {
    pub fn into_view(self) -> Result<CompactionView, StoreError> {
        Ok(CompactionView {
            chat: id(self.chat_id)?,
            thread: optional_id(self.thread_id)?,
            bot: id(self.bot_id)?,
            up_to_seq: seq(self.up_to_seq)?,
            summary: self.summary,
            seq: seq(self.seq)?,
        })
    }
}

impl AutomationHistoryRow {
    pub fn into_view(self) -> Result<AutomationFireView, StoreError> {
        Ok(AutomationFireView {
            scheduled_at: timestamp(self.scheduled_at)?,
            fired_at: timestamp(self.fired_at)?,
            outcome: json(&self.outcome_json)?,
            run_status: self.run_status.map(scalar).transpose()?,
            run_error: self.run_error,
        })
    }
}

impl RunRow {
    pub fn into_view(self) -> Result<RunView, StoreError> {
        let usage = projected_usage(
            self.usage_uncached_input,
            self.usage_cache_read,
            self.usage_cache_write,
            self.usage_output,
            self.usage_reasoning,
            self.usage_web_search_requests,
        )?;
        let (tainted, external_taint) = crate::state::taint::decode_projection(self.taint_code);
        // The projection keeps no column for the failure class. The fixed
        // sentence the Run's end wrote names it, by the same rule a replay
        // applies to an end that carries none.
        let error_code = self
            .error
            .as_deref()
            .and_then(crate::state::runs::legacy_error_code)
            .map(str::to_owned);
        Ok(RunView {
            cwd_configured: false,
            id: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            command: id(self.command_id)?,
            settles_command: false,
            allow_silent: false,
            origin: scalar(self.origin)?,
            origin_attended: false,
            origin_automation: optional_id(self.origin_automation_id)?,
            automation: optional_id(self.automation_id)?,
            quiet: boolean(self.quiet)?,
            automation_command: self.automation_command,
            automation_interval: self.automation_interval.map(bytes).transpose()?,
            automation_generation: self.automation_generation.map(bytes).transpose()?,
            automation_scheduled_at: optional_timestamp(self.automation_scheduled_at)?,
            automation_manual: boolean(self.automation_manual)?,
            automation_instruction: None,
            session_time_zone: None,
            locale: self.locale,
            queued_at: optional_timestamp(self.queued_at)?,
            budget_deadline: None,
            message: id(self.message_id)?,
            thread_id: optional_id(self.thread_id)?,
            subagent: optional_id(self.subagent)?,
            subagent_title: self.subagent_title,
            subagent_parent: optional_id(self.subagent_parent)?,
            input: self.input,
            result: self.result,
            delivered: boolean(self.delivered)?,
            seq: seq(self.seq)?,
            started: optional_seq(self.started_seq)?,
            started_at: optional_timestamp(self.started_at)?,
            finished_at: optional_timestamp(self.finished_at)?,
            status: scalar(self.status)?,
            reply: optional_id(self.reply_id)?,
            usage: Some(usage),
            usage_seq: seq(self.usage_seq)?,
            error: self.error,
            error_code,
            approval: optional_id(self.approval_id)?,
            vault_request: optional_id(self.vault_request_id)?,
            question: optional_id(self.question_id)?,
            cwd: self.cwd,
            cwd_writable: boolean(self.cwd_writable)?,
            once_grant: None,
            once_read_grant: None,
            computer: optional_id(self.computer_id)?,
            access: optional_json(self.access_json)?,
            tainted,
            external_taint,
            steps: json::<Vec<StepDto>>(&self.steps_json)?
                .into_iter()
                .map(StepView::from)
                .collect(),
            actions: Vec::new(),
            plan: json(&self.plan_json)?,
            waiting: optional_json(self.waiting_json)?,
        })
    }
}

/// Decodes one Run's projected usage columns.
pub fn projected_usage(
    uncached_input: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    reasoning: i64,
    web_search_requests: i64,
) -> Result<Usage, StoreError> {
    Ok(Usage {
        uncached_input: bytes(uncached_input)?,
        cache_read: bytes(cache_read)?,
        cache_write: bytes(cache_write)?,
        output: bytes(output)?,
        reasoning: bytes(reasoning)?,
        web_search_requests: bytes(web_search_requests)?,
    })
}

impl ActionRow {
    pub fn into_view(self) -> Result<ActionView, StoreError> {
        Ok(ActionView {
            id: id(self.action_id)?,
            step: u32::try_from(self.step)
                .map_err(|_| corrupt("projection action step is out of range"))?,
            tool: self.tool,
            arguments: json(&self.arguments_json)?,
            server: optional_id(self.server_id)?,
            computer: optional_id(self.computer_id)?,
            skill: optional_id(self.skill_id)?,
            script: self.script,
            script_sha256: self.script_sha256,
            finished: boolean(self.finished)?,
            status: scalar(self.status)?,
            output: self.output,
            shell: optional_json(self.shell_json)?,
            truncated: boolean(self.truncated)?,
            omitted_bytes: bytes(self.omitted_bytes)?,
            error: self.error,
            image: self.image_sha256,
            refused_reason: None,
            refused_computer: None,
        })
    }
}

impl PageRow {
    pub fn into_view(self) -> Result<PageView, StoreError> {
        Ok(PageView {
            id: id(self.page_id)?,
            chat: id(self.chat_id)?,
            owner: id(self.owner_id)?,
            bot: id(self.bot_id)?,
            title: self.title,
            access: json(&self.access)?,
            read_only: boolean(self.read_only)?,
            current_version: count(self.current_version)?,
            media_type: self.media_type,
            size: bytes(self.size)?,
            sha256: self.sha256,
            created: timestamp(self.created)?,
            updated: timestamp(self.updated)?,
            seq: seq(self.seq)?,
            public_link: None,
        })
    }
}

impl PagePublicLinkRow {
    /// Decodes one `page_public_links` projection row.
    pub fn from_parts(
        page_id: String,
        token_hash: String,
        enabled_at: i64,
        seq_value: i64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            page: id(page_id)?,
            token_hash,
            enabled_at: timestamp(enabled_at)?,
            seq: seq(seq_value)?,
        })
    }
}

impl BotTemplateLinkRow {
    /// Decodes one `bot_template_links` projection row.
    pub fn from_parts(
        bot_id: String,
        token_hash: Option<String>,
        published_at: i64,
        updated_at: i64,
        revoked_at: Option<i64>,
        seq_value: i64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            bot: id(bot_id)?,
            token_hash,
            published_at: timestamp(published_at)?,
            updated_at: timestamp(updated_at)?,
            revoked_at: revoked_at.map(timestamp).transpose()?,
            seq: seq(seq_value)?,
        })
    }
}

impl MemoryRow {
    pub fn into_view(self) -> Result<MemoryView, StoreError> {
        Ok(MemoryView {
            memory: id(self.memory_id)?,
            bot: id(self.bot_id)?,
            kind: scalar(self.kind)?,
            scope: scalar(self.scope)?,
            scope_id: optional_id(self.scope_id)?,
            author: id(self.author_id)?,
            author_bot: boolean(self.author_bot)?,
            acting: id(self.acting_id)?,
            source: id(self.source_id)?,
            source_kind: scalar(self.source_kind)?,
            text: self.text,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
            superseded: boolean(self.superseded)?,
            superseded_by: optional_id(self.superseded_by)?,
        })
    }
}

impl VaultRequestRow {
    pub fn into_view(self) -> Result<VaultRequestView, StoreError> {
        Ok(VaultRequestView {
            request: id(self.request_id)?,
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            step: count(self.step)?,
            index: count(self.call_index)?,
            call: self.call_id,
            kind: scalar(self.kind)?,
            name: self.name,
            label: self.label,
            purpose: self.purpose,
            replace: optional_id(self.replace_id)?,
            template: self.template.map(scalar).transpose()?,
            schema: optional_json(self.schema_json)?,
            defaults: optional_json(self.defaults_json)?,
            ephemeral_only: boolean(self.ephemeral_only)?,
            granted_entry: optional_id(self.granted_entry_id)?,
            granted_persistent: boolean(self.granted_persistent)?,
            saved: boolean(self.saved)?,
            declined: boolean(self.declined)?,
            expired: boolean(self.expired)?,
            answered: boolean(self.answered)?,
            expires_at: optional_timestamp(self.expires_at)?,
            seq: seq(self.seq)?,
        })
    }
}

pub fn page_summary(page: PageView, account: Id) -> PageSummary {
    PageSummary {
        id: page.id,
        chat: page.chat,
        title: page.title,
        current_version: page.current_version,
        owner: page.owner,
        bot: page.bot,
        access: page.access,
        shared: page.owner != account,
        updated: page.updated,
    }
}

/// The Automation firing columns needed to rebuild its public history view.
#[derive(Debug)]
pub struct AutomationHistoryRow {
    pub scheduled_at: i64,
    pub fired_at: i64,
    pub outcome_json: String,
    pub run_status: Option<String>,
    pub run_error: Option<String>,
}

#[derive(Debug)]
pub struct PageVersionReadRow {
    pub page_id: String,
    pub version: i64,
    pub media_type: String,
    pub size: i64,
    pub sha256: String,
    pub at: i64,
    pub seq: i64,
}

#[derive(Debug)]
pub struct QuestionReadRow {
    pub question_id: String,
    pub message_id: Option<String>,
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub acting_id: String,
    pub step: i64,
    pub call_index: i64,
    pub call: String,
    pub input_json: String,
    pub decision_json: Option<String>,
    pub answer_id: Option<String>,
    pub expired: i64,
    pub closed: i64,
    pub expires_at: Option<i64>,
    pub seq: i64,
}

impl SubagentReadRow {
    pub fn into_run(self) -> Result<SubagentRun, StoreError> {
        let (tainted, external_taint) = crate::state::taint::decode_projection(self.taint_code);
        Ok(SubagentRun {
            id: id(self.run_id)?,
            subagent: id(self.subagent)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            origin: scalar(self.origin)?,
            seq: seq(self.seq)?,
            started_at: optional_timestamp(self.started_at)?,
            status: scalar(self.status)?,
            title: self.subagent_title,
            result: self.result,
            error: self.error,
            steps: count(self.step_count)?,
            plan: count(self.plan_count)?,
            tainted,
            external_taint,
        })
    }
}

impl PageVersionReadRow {
    pub fn into_version(self) -> Result<(Id, crate::state::PageVersionView), StoreError> {
        Ok((
            id(self.page_id)?,
            crate::state::PageVersionView {
                version: count(self.version)?,
                media_type: self.media_type,
                size: u64::try_from(self.size)
                    .map_err(|_| corrupt("page version size is negative"))?,
                sha256: self.sha256,
                at: timestamp(self.at)?,
                seq: seq(self.seq)?,
            },
        ))
    }
}

impl QuestionReadRow {
    pub fn into_view(self) -> Result<crate::state::QuestionView, StoreError> {
        Ok(crate::state::QuestionView {
            question: id(self.question_id)?,
            message: id(self
                .message_id
                .ok_or_else(|| corrupt("question row is missing message_id"))?)?,
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            step: count(self.step)?,
            index: count(self.call_index)?,
            call: self.call,
            input: json(&self.input_json)?,
            decision: optional_json(self.decision_json)?,
            answer: optional_id(self.answer_id)?,
            expired: boolean(self.expired)?,
            closed: boolean(self.closed)?,
            expires_at: self.expires_at.map(timestamp).transpose()?,
            seq: seq(self.seq)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One projection row of a Run that failed with `error`.
    fn failed_run_row(error: &str) -> RunRow {
        RunRow {
            run_id: Id::new().to_string(),
            chat_id: Id::new().to_string(),
            thread_id: None,
            bot_id: Id::new().to_string(),
            acting_id: Id::new().to_string(),
            command_id: Id::new().to_string(),
            message_id: Id::new().to_string(),
            origin: "user".to_owned(),
            quiet: 0,
            automation_id: None,
            automation_scheduled_at: None,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_manual: 0,
            status: "failed".to_owned(),
            started_at: Some(1),
            started_seq: Some(2),
            seq: 3,
            usage_seq: 3,
            reply_id: None,
            error: Some(error.to_owned()),
            approval_id: None,
            vault_request_id: None,
            question_id: None,
            cwd: None,
            cwd_writable: 0,
            computer_id: None,
            access_json: None,
            usage_uncached_input: 0,
            usage_cache_read: 0,
            usage_cache_write: 0,
            usage_output: 0,
            usage_reasoning: 0,
            usage_web_search_requests: 0,
            steps_json: "[]".to_owned(),
            plan_json: "[]".to_owned(),
            waiting_json: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: 0,
            taint_code: None,
            finished_at: Some(4),
            origin_automation_id: None,
            queued_at: None,
            locale: None,
        }
    }

    #[test]
    fn a_cold_run_read_names_a_legacy_failure_by_its_sentence() {
        // The projection keeps no column for the class, so an older record
        // and one written now both read their class from the sentence the
        // Space wrote; a failure outside the vocabulary keeps none.
        for (error, code) in [
            (
                "I could not answer: the Provider filtered the reply",
                Some("filtered"),
            ),
            ("The Model returned an empty reply.", Some("empty_reply")),
            (
                "I could not answer: the Provider could not be reached (timeout): timed out",
                Some("provider_unavailable"),
            ),
            (
                "I could not answer: the Deployment's hosted Model service is temporarily \
                 unavailable; ask your Deployment Operator to check upstream status",
                Some("provider_unavailable"),
            ),
            ("I could not finish the run: x", None),
        ] {
            let run = failed_run_row(error).into_view().expect("a valid row");
            assert_eq!(run.status, RunStatus::Failed);
            assert_eq!(run.error.as_deref(), Some(error));
            assert_eq!(run.error_code.as_deref(), code, "{error}");
        }
    }

    #[test]
    fn a_task_row_decodes_the_created_event_facts_and_refuses_an_invalid_taint() {
        let origin = Id::new();
        let row = |external_taint| TaskRow {
            task_id: Id::new().to_string(),
            group_id: Id::new().to_string(),
            root_message_id: Id::new().to_string(),
            thread_id: Id::new().to_string(),
            owner_id: Id::new().to_string(),
            assignee_id: None,
            state: "ready".to_owned(),
            active_run_id: None,
            claimed_by_id: None,
            created: 1,
            changed_seq: 1,
            tags_json: "[]".to_owned(),
            needs_json: "[]".to_owned(),
            title: None,
            external_taint,
            origin_message_id: Some(origin.to_string()),
            state_reason: None,
            state_history_json: None,
            archived_at: None,
            state_changed_at: None,
        };
        for (taint, expected) in [(None, None), (Some(0), Some(false)), (Some(1), Some(true))] {
            let task = row(taint).into_view().expect("a valid task row");
            assert_eq!(task.origin_message, Some(origin));
            assert_eq!(task.external_taint, expected);
        }
        assert!(row(Some(2)).into_view().is_err());
    }

    #[test]
    fn a_run_row_decodes_its_queued_facts() {
        let automation = Id::new();
        let mut row = failed_run_row("The Model returned an empty reply.");
        row.origin_automation_id = Some(automation.to_string());
        row.queued_at = Some(4_242);
        row.locale = Some("zh-CN".to_owned());
        let run = row.into_view().expect("a valid run row");
        assert_eq!(run.origin_automation, Some(automation));
        assert_eq!(run.queued_at.map(|at| at.as_microseconds()), Some(4_242));
        assert_eq!(run.locale.as_deref(), Some("zh-CN"));
    }
}
