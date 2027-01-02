//! Cold-table projection rows: historical collections, cascade deletes,
//! and the Runs that enter or leave the terminal cold snapshot.

use neha::id::Id;
use neha::memory::MemoryScope;
use neha::seq::Seq;
use serde::Serialize;

use crate::state::MemoryTombstoneKey;

use super::{
    ProjectionKey, ProjectionMaterializeError, ProjectionMutation, ProjectionRow, ProjectionRowKey,
    ProjectionTable, ProjectionValue, ToProjectionValue, encode_json, scalar_str,
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MessageRow {
    pub message_id: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub run_id: Option<String>,
    pub author: String,
    pub acting_id: Option<String>,
    pub text: String,
    pub text_folded: String,
    pub file_id: Option<String>,
    pub card_json: Option<String>,
    pub at: i64,
    pub seq: i64,
    pub reply_to_id: Option<String>,
    pub handoff_json: Option<String>,
    pub runs_json: String,
    pub mentions_json: String,
    pub all_bots: i64,
    pub compacted: i64,
    pub compacted_summary: Option<String>,
    pub automation_json: Option<String>,
    pub bot_id: Option<String>,
    pub files_json: Option<String>,
    pub source_channel: Option<String>,
}
projection_row!(
    MessageRow,
    Messages,
    MessageUpsert,
    [
        message_id,
        chat_id,
        thread_id,
        run_id,
        author,
        acting_id,
        text,
        text_folded,
        file_id,
        card_json,
        at,
        seq,
        reply_to_id,
        handoff_json,
        runs_json,
        mentions_json,
        all_bots,
        compacted,
        compacted_summary,
        automation_json,
        bot_id,
        files_json,
        source_channel
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ThreadRow {
    pub thread_id: String,
    pub group_id: String,
    pub author: String,
    pub preview: String,
    pub card_kind: Option<String>,
    pub file_id: Option<String>,
    pub created: i64,
    pub created_seq: i64,
    pub reply_count: i64,
    pub latest_json: Option<String>,
    pub participants_json: String,
    pub last_activity: i64,
    pub last_activity_seq: i64,
    pub last_run_status: String,
    pub archived_at: Option<i64>,
    pub plan_json: Option<String>,
    pub plan_updated_at: Option<i64>,
    pub plan_updated_by: Option<String>,
}
projection_row!(
    ThreadRow,
    Threads,
    ThreadUpsert,
    [
        thread_id,
        group_id,
        author,
        preview,
        card_kind,
        file_id,
        created,
        created_seq,
        reply_count,
        latest_json,
        participants_json,
        last_activity,
        last_activity_seq,
        last_run_status,
        archived_at,
        plan_json,
        plan_updated_at,
        plan_updated_by
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FileRow {
    pub file_id: String,
    pub chat_id: String,
    pub name: String,
    pub name_folded: String,
    pub media_type: String,
    pub sha256: String,
    pub size: i64,
    pub author: String,
    pub acting_id: Option<String>,
    pub at: i64,
    pub seq: i64,
}
projection_row!(
    FileRow,
    Files,
    FileUpsert,
    [
        file_id,
        chat_id,
        name,
        name_folded,
        media_type,
        sha256,
        size,
        author,
        acting_id,
        at,
        seq
    ]
);

/// One File in one Conversation.
///
/// `files` keeps a single row per File ID for the download path, while a
/// File ID may legitimately exist in several Conversations. This row is keyed
/// by both, so a cold read restores the exact FileView one Conversation holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FileScopeRow {
    pub chat_id: String,
    pub file_id: String,
    pub name: String,
    pub name_folded: String,
    pub media_type: String,
    pub sha256: String,
    pub size: i64,
    pub author: String,
    pub acting_id: Option<String>,
    pub at: i64,
    pub seq: i64,
}
projection_row!(
    FileScopeRow,
    FileScopes,
    FileScopeUpsert,
    [
        chat_id,
        file_id,
        name,
        name_folded,
        media_type,
        sha256,
        size,
        author,
        acting_id,
        at,
        seq
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunRow {
    pub run_id: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub bot_id: String,
    pub acting_id: String,
    pub command_id: String,
    pub message_id: String,
    pub origin: String,
    pub quiet: i64,
    /// Physical SQL column names stay `standing_*` for N-1 schema compatibility.
    #[serde(rename = "standing_work_id")]
    pub automation_id: Option<String>,
    #[serde(rename = "standing_scheduled_at")]
    pub automation_scheduled_at: Option<i64>,
    #[serde(rename = "standing_command")]
    pub automation_command: Option<String>,
    #[serde(rename = "standing_interval")]
    pub automation_interval: Option<i64>,
    #[serde(rename = "standing_generation")]
    pub automation_generation: Option<i64>,
    #[serde(rename = "standing_manual")]
    pub automation_manual: i64,
    pub status: String,
    pub started_at: Option<i64>,
    pub started_seq: Option<i64>,
    pub seq: i64,
    pub usage_seq: i64,
    pub reply_id: Option<String>,
    pub error: Option<String>,
    pub approval_id: Option<String>,
    pub vault_request_id: Option<String>,
    pub question_id: Option<String>,
    pub cwd: Option<String>,
    pub cwd_writable: i64,
    pub computer_id: Option<String>,
    pub access_json: Option<String>,
    pub usage_uncached_input: i64,
    pub usage_cache_read: i64,
    pub usage_cache_write: i64,
    pub usage_output: i64,
    pub usage_reasoning: i64,
    /// Requests the Run's steps billed to a per-request web search backend.
    pub usage_web_search_requests: i64,
    pub steps_json: String,
    pub plan_json: String,
    pub waiting_json: Option<String>,
    pub subagent: Option<String>,
    pub subagent_title: Option<String>,
    pub subagent_parent: Option<String>,
    pub input: Option<String>,
    pub result: Option<String>,
    pub delivered: i64,
    /// The raw projection code carrying both taint levels.
    ///
    /// Read it only through [`crate::state::taint::decode_projection`]; every
    /// other consumer works with the decoded `tainted` and `external_taint`
    /// on [`crate::state::RunView`]. The SQL column name stays `tainted`.
    #[serde(rename = "tainted")]
    pub taint_code: Option<i64>,
    pub finished_at: Option<i64>,
    pub origin_automation_id: Option<String>,
    pub queued_at: Option<i64>,
    pub locale: Option<String>,
}
projection_row!(
    RunRow,
    Runs,
    RunUpsert,
    [
        run_id,
        chat_id,
        thread_id,
        bot_id,
        acting_id,
        command_id,
        message_id,
        origin,
        quiet,
        standing_work_id as automation_id,
        standing_scheduled_at as automation_scheduled_at,
        standing_command as automation_command,
        standing_interval as automation_interval,
        standing_generation as automation_generation,
        standing_manual as automation_manual,
        status,
        started_at,
        started_seq,
        seq,
        usage_seq,
        reply_id,
        error,
        approval_id,
        vault_request_id,
        question_id,
        cwd,
        cwd_writable,
        computer_id,
        access_json,
        usage_uncached_input,
        usage_cache_read,
        usage_cache_write,
        usage_output,
        usage_reasoning,
        usage_web_search_requests,
        steps_json,
        plan_json,
        waiting_json,
        subagent,
        subagent_title,
        subagent_parent,
        input,
        result,
        delivered,
        tainted as taint_code,
        finished_at,
        origin_automation_id,
        queued_at,
        locale
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActionRow {
    pub action_id: String,
    pub run_id: String,
    pub step: i64,
    pub seq: i64,
    pub tool: String,
    pub arguments_json: String,
    pub server_id: Option<String>,
    pub computer_id: Option<String>,
    pub skill_id: Option<String>,
    pub script: Option<String>,
    pub script_sha256: Option<String>,
    pub finished: i64,
    pub status: String,
    pub output: String,
    pub shell_json: Option<String>,
    pub truncated: i64,
    pub omitted_bytes: i64,
    pub error: Option<String>,
    pub image_sha256: Option<String>,
    pub screenshot_generation: Option<i64>,
}
projection_row!(
    ActionRow,
    Actions,
    ActionUpsert,
    [
        action_id,
        run_id,
        step,
        seq,
        tool,
        arguments_json,
        server_id,
        computer_id,
        skill_id,
        script,
        script_sha256,
        finished,
        status,
        output,
        shell_json,
        truncated,
        omitted_bytes,
        error,
        image_sha256,
        screenshot_generation
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalRow {
    pub approval_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub action_id: String,
    pub tool: String,
    pub summary: String,
    pub reason: String,
    pub decided: Option<i64>,
    pub expired: i64,
    pub expires_at: Option<i64>,
    pub seq: i64,
    pub handoff: i64,
    pub card_json: String,
}
projection_row!(
    ApprovalRow,
    Approvals,
    ApprovalUpsert,
    [
        approval_id,
        run_id,
        chat_id,
        bot_id,
        action_id,
        tool,
        summary,
        reason,
        decided,
        expired,
        expires_at,
        seq,
        handoff,
        card_json
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QuestionRow {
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
    pub answer_app_context_seq: Option<i64>,
    pub answer_app_context_json: Option<String>,
}
projection_row!(
    QuestionRow,
    Questions,
    QuestionUpsert,
    [
        question_id,
        message_id,
        run_id,
        chat_id,
        bot_id,
        acting_id,
        step,
        call_index,
        call,
        input_json,
        decision_json,
        answer_id,
        expired,
        closed,
        expires_at,
        seq,
        answer_app_context_seq,
        answer_app_context_json
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PageRow {
    pub page_id: String,
    pub chat_id: String,
    pub owner_id: String,
    pub bot_id: String,
    pub title: String,
    pub access: String,
    pub read_only: i64,
    pub current_version: i64,
    pub media_type: String,
    pub size: i64,
    pub sha256: String,
    pub created: i64,
    pub updated: i64,
    pub seq: i64,
}
projection_row!(
    PageRow,
    Pages,
    PageUpsert,
    [
        page_id,
        chat_id,
        owner_id,
        bot_id,
        title,
        access,
        read_only,
        current_version,
        media_type,
        size,
        sha256,
        created,
        updated,
        seq
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PageVersionRow {
    pub page_id: String,
    pub version: i64,
    pub media_type: String,
    pub size: i64,
    pub sha256: String,
    pub at: i64,
    pub seq: i64,
}
projection_row!(
    PageVersionRow,
    PageVersions,
    PageVersionUpsert,
    [page_id, version, media_type, size, sha256, at, seq]
);

/// One Page's active public link: the digest of the token it carries and the
/// event that enabled it.
///
/// The row is projected from `neha.page.public_link_enabled` and
/// `neha.page.public_link_revoked` alone; the State keeps nothing for it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PagePublicLinkProjectionRow {
    pub page_id: String,
    pub token_hash: String,
    pub enabled_at: i64,
    pub seq: i64,
}
projection_row!(
    PagePublicLinkProjectionRow,
    PagePublicLinks,
    PagePublicLinkUpsert,
    [page_id, token_hash, enabled_at, seq]
);

/// One Bot's public template link: an active link or a tombstone.
///
/// The row is projected from `neha.bot.template_link_published` and
/// `neha.bot.template_link_revoked` alone; the State keeps nothing for it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BotTemplateLinkProjectionRow {
    pub bot_id: String,
    pub token_hash: Option<String>,
    pub published_at: i64,
    pub updated_at: i64,
    pub revoked_at: Option<i64>,
    pub seq: i64,
}

impl ProjectionRow for BotTemplateLinkProjectionRow {
    fn table(&self) -> ProjectionTable {
        ProjectionTable::BotTemplateLinks
    }

    fn columns(&self) -> &'static [&'static str] {
        &[
            "bot_id",
            "token_hash",
            "published_at",
            "updated_at",
            "revoked_at",
            "seq",
        ]
    }

    fn key(&self) -> ProjectionRowKey {
        ProjectionRowKey {
            table: ProjectionTable::BotTemplateLinks,
            parts: vec![ProjectionKey::Text(self.bot_id.clone())],
        }
    }

    fn values(&self) -> Vec<ProjectionValue> {
        vec![
            self.bot_id.to_projection_value(),
            self.token_hash.to_projection_value(),
            self.published_at.to_projection_value(),
            self.updated_at.to_projection_value(),
            self.revoked_at.to_projection_value(),
            self.seq.to_projection_value(),
        ]
    }

    fn mutation(&self) -> ProjectionMutation {
        ProjectionMutation::BotTemplateLinkUpsert {
            row: Box::new(self.clone()),
            preserve_published_at: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CompactionRow {
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub thread_key: String,
    pub bot_id: String,
    pub up_to_seq: i64,
    pub summary: String,
    pub seq: i64,
}
projection_row!(
    CompactionRow,
    Compactions,
    CompactionUpsert,
    [
        chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TaskRow {
    pub task_id: String,
    pub group_id: String,
    pub root_message_id: String,
    pub thread_id: String,
    pub owner_id: String,
    pub assignee_id: Option<String>,
    pub state: String,
    pub active_run_id: Option<String>,
    pub claimed_by_id: Option<String>,
    pub created: i64,
    pub changed_seq: i64,
    pub tags_json: String,
    pub needs_json: String,
    pub title: Option<String>,
    pub external_taint: Option<i64>,
    pub origin_message_id: Option<String>,
    pub state_reason: Option<String>,
    pub state_history_json: Option<String>,
    pub archived_at: Option<i64>,
    pub state_changed_at: Option<i64>,
}
projection_row!(
    TaskRow,
    Tasks,
    TaskUpsert,
    [
        task_id,
        group_id,
        root_message_id,
        thread_id,
        owner_id,
        assignee_id,
        state,
        active_run_id,
        claimed_by_id,
        created,
        changed_seq,
        tags_json,
        needs_json,
        title,
        external_taint,
        origin_message_id,
        state_reason,
        state_history_json,
        archived_at,
        state_changed_at
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AutomationFiringRow {
    pub work_id: String,
    pub scheduled_at: i64,
    pub fired_at: i64,
    pub seq: Option<i64>,
    pub outcome_json: String,
    pub run_id: Option<String>,
    pub run_status: Option<String>,
    pub run_error: Option<String>,
}
projection_row!(
    AutomationFiringRow,
    AutomationFirings,
    AutomationFiringUpsert,
    [
        work_id,
        scheduled_at,
        fired_at,
        seq,
        outcome_json,
        run_id,
        run_status,
        run_error
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupBotActivityRow {
    pub group_id: String,
    pub bot_id: String,
    pub last_message_id: String,
    pub last_seq: i64,
}
projection_row!(
    GroupBotActivityRow,
    GroupBotActivity,
    GroupBotActivityUpsert,
    [group_id, bot_id, last_message_id, last_seq]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MemoryRow {
    pub memory_id: String,
    pub bot_id: String,
    pub kind: String,
    pub scope: String,
    pub scope_id: Option<String>,
    pub author_id: String,
    pub author_bot: i64,
    pub acting_id: String,
    pub source_id: String,
    pub source_kind: String,
    pub text: String,
    pub at: i64,
    pub seq: i64,
    pub superseded: i64,
    pub superseded_by: Option<String>,
}
projection_row!(
    MemoryRow,
    Memories,
    MemoryUpsert,
    [
        memory_id,
        bot_id,
        kind,
        scope,
        scope_id,
        author_id,
        author_bot,
        acting_id,
        source_id,
        source_kind,
        text,
        at,
        seq,
        superseded,
        superseded_by
    ]
);

impl MemoryRow {
    pub fn from_view(view: &crate::state::MemoryView) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            memory_id: view.memory.to_string(),
            bot_id: view.bot.to_string(),
            kind: scalar_str(&view.kind)?,
            scope: scalar_str(&view.scope)?,
            scope_id: view.scope_id.map(|id| id.to_string()),
            author_id: view.author.to_string(),
            author_bot: i64::from(view.author_bot),
            acting_id: view.acting.to_string(),
            source_id: view.source.to_string(),
            source_kind: scalar_str(&view.source_kind)?,
            text: view.text.clone(),
            at: view.at.as_microseconds(),
            seq: view.seq.as_i64(),
            superseded: i64::from(view.superseded),
            superseded_by: view.superseded_by.map(|id| id.to_string()),
        })
    }
}

/// One durable tombstone of a Memory entry a User removed.
///
/// The row outlives both the `memories` row and the `memory.added` event that
/// carried its text after event pruning. Shared containers (Group and Board)
/// store an empty `acting_user_id`, so every member's removal and re-add meet
/// on the same row; private scopes keep the acting User.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MemoryTombstoneRow {
    pub bot_id: String,
    pub scope: String,
    pub scope_id: String,
    pub acting_user_id: String,
    pub match_hash: String,
    pub text: String,
    pub removed_seq: i64,
}
projection_row!(
    MemoryTombstoneRow,
    MemoryTombstones,
    MemoryTombstoneUpsert,
    [
        bot_id,
        scope,
        scope_id,
        acting_user_id,
        match_hash,
        text,
        removed_seq
    ]
);

impl MemoryTombstoneRow {
    /// Hashes an entry's normalized match text for the stored `match_hash`.
    ///
    /// A normalized legal memory text can exceed the PostgreSQL B-tree key
    /// bound, so the index carries this fixed-size digest while `text` keeps
    /// the original words for the Model.
    #[must_use]
    pub(crate) fn match_hash(normalized_text: &str) -> String {
        neha::blob::digest(normalized_text.as_bytes())
    }

    /// Builds one tombstone row from its canonical match key, the removed
    /// entry's original text, and the removing event's cursor.
    #[must_use]
    pub fn from_key(key: &MemoryTombstoneKey, text: &str, removed_seq: Seq) -> Self {
        Self {
            bot_id: key.bot.to_string(),
            scope: key.scope.as_str().to_owned(),
            scope_id: key.scope_id.clone(),
            acting_user_id: key.acting_user_id.clone(),
            match_hash: Self::match_hash(&key.normalized_text),
            text: text.to_owned(),
            removed_seq: removed_seq.as_i64(),
        }
    }

    /// Builds one tombstone row from a removed entry's fields.
    ///
    /// Returns `None` when the text normalizes to nothing: an empty match key
    /// names no tombstone. `removed_seq` is the removing event's cursor.
    #[must_use]
    pub fn new(
        bot: Id,
        scope: MemoryScope,
        scope_id: Option<Id>,
        acting: Id,
        text: &str,
        removed_seq: Seq,
    ) -> Option<Self> {
        let key = MemoryTombstoneKey::new(bot, scope, scope_id, acting, text)?;
        Some(Self::from_key(&key, text, removed_seq))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VaultRequestRow {
    pub request_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub acting_id: String,
    pub step: i64,
    pub call_index: i64,
    pub call_id: String,
    pub kind: String,
    pub name: String,
    pub label: String,
    pub purpose: String,
    pub replace_id: Option<String>,
    pub template: Option<String>,
    pub schema_json: Option<String>,
    pub defaults_json: Option<String>,
    pub ephemeral_only: i64,
    pub granted_entry_id: Option<String>,
    pub granted_persistent: i64,
    pub saved: i64,
    pub declined: i64,
    pub expired: i64,
    pub answered: i64,
    pub expires_at: Option<i64>,
    pub seq: i64,
}
projection_row!(
    VaultRequestRow,
    VaultRequests,
    VaultRequestUpsert,
    [
        request_id,
        run_id,
        chat_id,
        bot_id,
        acting_id,
        step,
        call_index,
        call_id,
        kind,
        name,
        label,
        purpose,
        replace_id,
        template,
        schema_json,
        defaults_json,
        ephemeral_only,
        granted_entry_id,
        granted_persistent,
        saved,
        declined,
        expired,
        answered,
        expires_at,
        seq
    ]
);

impl VaultRequestRow {
    pub fn from_view(
        view: &crate::state::VaultRequestView,
    ) -> Result<Self, ProjectionMaterializeError> {
        let template = view.template.as_ref().map(scalar_str).transpose()?;
        let schema_json = view.schema.as_ref().map(encode_json).transpose()?;
        let defaults_json = view.defaults.as_ref().map(encode_json).transpose()?;
        Ok(Self {
            request_id: view.request.to_string(),
            run_id: view.run.to_string(),
            chat_id: view.chat.to_string(),
            bot_id: view.bot.to_string(),
            acting_id: view.acting.to_string(),
            step: i64::from(view.step),
            call_index: i64::from(view.index),
            call_id: view.call.clone(),
            kind: scalar_str(&view.kind)?,
            name: view.name.clone(),
            label: view.label.clone(),
            purpose: view.purpose.clone(),
            replace_id: view.replace.map(|id| id.to_string()),
            template,
            schema_json,
            defaults_json,
            ephemeral_only: i64::from(view.ephemeral_only),
            granted_entry_id: view.granted_entry.map(|id| id.to_string()),
            granted_persistent: i64::from(view.granted_persistent),
            saved: i64::from(view.saved),
            declined: i64::from(view.declined),
            expired: i64::from(view.expired),
            answered: i64::from(view.answered),
            expires_at: view.expires_at.map(|ts| ts.as_microseconds()),
            seq: view.seq.as_i64(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VaultUseRow {
    pub entry_id: String,
    pub computer_id: String,
}
projection_row!(
    VaultUseRow,
    VaultUses,
    VaultUseUpsert,
    [entry_id, computer_id]
);

impl VaultUseRow {
    pub fn from_pair(entry: Id, computer: Id) -> Self {
        Self {
            entry_id: entry.to_string(),
            computer_id: computer.to_string(),
        }
    }
}

/// One durable `RunSteered` fact: the steering Message and the steering
/// event's sequence.
///
/// The row outlives both the Run's Hot state (including `active_run_entries`)
/// and the pruned event stream, so a stopped Run's input reads stay complete
/// without the record events.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunSteerRow {
    pub run_id: String,
    pub message_id: String,
    pub seq: i64,
}
projection_row!(
    RunSteerRow,
    RunSteers,
    RunSteerUpsert,
    [run_id, message_id, seq]
);
