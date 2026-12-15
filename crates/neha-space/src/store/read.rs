//! SQL decoding and helpers for both Record backends.
//!
//! The pure request/response types and the `StoreReader` front half live in
//! `neha-record::store::read`; the row decoders stay beside `DbRow`.

use neha::id::Id;
use neha::record::RunStatus;
use neha::usage::Usage;

use super::sql_error::SqlError as StoreError;
use crate::db::DbRow;
use crate::entities::{ENTITY_DTO_VERSION, EntityKindName};
use crate::projection::{
    ActionRow, CompactionRow, FileRow, MessageRow, PageRow, RunRow, TaskRow, ThreadRow,
};
#[cfg(test)]
use neha::record::{Author, EventDraft, EventKind, StandingOutcome};
#[cfg(test)]
use neha::seq::Seq;
#[cfg(test)]
use neha::time::Timestamp;
pub(crate) use neha_record::store::read::*;

/// Decodes a SQL row into a projection or record type.
pub(crate) trait FromDbRow: Sized {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError>;
}

pub(crate) const MESSAGE_COLUMNS: &str = "message_id, chat_id, thread_id, run_id, author, acting_id, text, text_folded, file_id, card_json, at, seq, reply_to_id, handoff_json, runs_json, mentions_json, all_bots, compacted, compacted_summary, automation_json";
pub(crate) const THREAD_COLUMNS: &str = "thread_id, group_id, author, preview, card_kind, file_id, created, created_seq, reply_count, latest_json, participants_json, last_activity, last_activity_seq, last_run_status";
pub(crate) const FILE_COLUMNS: &str =
    "file_id, chat_id, name, name_folded, media_type, sha256, size, author, acting_id, at, seq";
pub(crate) const TASK_COLUMNS: &str = "task_id, group_id, root_message_id, thread_id, owner_id, assignee_id, state, active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json";
pub(crate) const RUN_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, standing_interval, standing_generation, standing_manual, status, started_at, started_seq, seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, delivered, tainted";
pub(crate) const ACTION_COLUMNS: &str = "action_id, run_id, step, seq, tool, arguments_json, server_id, computer_id, skill_id, script, script_sha256, finished, status, output, shell_json, truncated, omitted_bytes, error, image_sha256";
pub(crate) const PAGE_COLUMNS: &str = "page_id, chat_id, owner_id, bot_id, title, access, read_only, current_version, media_type, size, sha256, created, updated, seq";
pub(crate) const PAGE_VERSION_COLUMNS: &str = "page_id, version, media_type, size, sha256, at, seq";
pub(crate) const QUESTION_COLUMNS: &str = "question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, input_json, decision_json, answer_id, expired, closed, expires_at, seq";
pub(crate) const MESSAGE_CURSOR_COLUMNS: &str = "chat_id, message_id, seq, at, thread_id, author, reply_to_id, handoff_json, text, file_id, card_json";

impl FromDbRow for ActionImageRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            acting_id: row.get_str("acting_id")?,
            status: row.get_str("status")?,
            seq: row.get_i64("seq")?,
            image_sha256: row.get_opt_str("image_sha256")?,
        })
    }
}

impl FromDbRow for RunIdentityRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            subagent: row.get_opt_str("subagent")?,
            origin: row.get_str("origin")?,
            status: row.get_str("status")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for RunReadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run: RunRow::from_db_row(row)?,
            finished_at: row.get_opt_i64("finished_at")?,
            model_name: row.get_opt_str("model_name")?,
            thinking_level: row.get_opt_str("thinking_level")?,
            reasoning_present: row.get_int("reasoning_present")?,
        })
    }
}

impl FromDbRow for SubagentReadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            subagent: row.get_str("subagent")?,
            chat_id: row.get_str("chat_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            origin: row.get_str("origin")?,
            seq: row.get_i64("seq")?,
            started_at: row.get_opt_i64("started_at")?,
            status: row.get_str("status")?,
            subagent_title: row.get_opt_str("subagent_title")?,
            result: row.get_opt_str("result")?,
            error: row.get_opt_str("error")?,
            step_count: row.get_int("step_count")?,
            plan_count: row.get_int("plan_count")?,
            tainted: row.get_opt_int("tainted")?,
        })
    }
}

pub(crate) const ACTIVE_RUN_STATUSES: &str = "'queued', 'running', 'waiting'";
pub(crate) const TERMINAL_RUN_STATUSES: &str = "'succeeded', 'failed', 'cancelled'";

impl FromDbRow for MessageRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            message_id: row.get_str("message_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            run_id: row.get_opt_str("run_id")?,
            author: row.get_str("author")?,
            acting_id: row.get_opt_str("acting_id")?,
            text: row.get_str("text")?,
            text_folded: row.get_str("text_folded")?,
            file_id: row.get_opt_str("file_id")?,
            card_json: row.get_opt_str("card_json")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
            reply_to_id: row.get_opt_str("reply_to_id")?,
            handoff_json: row.get_opt_str("handoff_json")?,
            runs_json: row.get_str("runs_json")?,
            mentions_json: row.get_str("mentions_json")?,
            all_bots: row.get_int("all_bots")?,
            compacted: row.get_int("compacted")?,
            compacted_summary: row.get_opt_str("compacted_summary")?,
            automation_json: row.get_opt_str("automation_json")?,
        })
    }
}

impl FromDbRow for ThreadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            thread_id: row.get_str("thread_id")?,
            group_id: row.get_str("group_id")?,
            author: row.get_str("author")?,
            preview: row.get_str("preview")?,
            card_kind: row.get_opt_str("card_kind")?,
            file_id: row.get_opt_str("file_id")?,
            created: row.get_i64("created")?,
            created_seq: row.get_i64("created_seq")?,
            reply_count: row.get_int("reply_count")?,
            latest_json: row.get_opt_str("latest_json")?,
            participants_json: row.get_str("participants_json")?,
            last_activity: row.get_i64("last_activity")?,
            last_activity_seq: row.get_i64("last_activity_seq")?,
            last_run_status: row.get_str("last_run_status")?,
        })
    }
}

impl FromDbRow for FileRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            file_id: row.get_str("file_id")?,
            chat_id: row.get_str("chat_id")?,
            name: row.get_str("name")?,
            name_folded: row.get_str("name_folded")?,
            media_type: row.get_str("media_type")?,
            sha256: row.get_str("sha256")?,
            size: row.get_i64("size")?,
            author: row.get_str("author")?,
            acting_id: row.get_opt_str("acting_id")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for TaskRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            task_id: row.get_str("task_id")?,
            group_id: row.get_str("group_id")?,
            root_message_id: row.get_str("root_message_id")?,
            thread_id: row.get_str("thread_id")?,
            owner_id: row.get_str("owner_id")?,
            assignee_id: row.get_opt_str("assignee_id")?,
            state: row.get_str("state")?,
            active_run_id: row.get_opt_str("active_run_id")?,
            claimed_by_id: row.get_opt_str("claimed_by_id")?,
            created: row.get_i64("created")?,
            changed_seq: row.get_i64("changed_seq")?,
            tags_json: row.get_str("tags_json")?,
            needs_json: row.get_str("needs_json")?,
        })
    }
}

impl FromDbRow for CompactionRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            thread_key: row.get_str("thread_key")?,
            bot_id: row.get_str("bot_id")?,
            up_to_seq: row.get_i64("up_to_seq")?,
            summary: row.get_str("summary")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for RunRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            command_id: row.get_str("command_id")?,
            message_id: row.get_str("message_id")?,
            origin: row.get_str("origin")?,
            quiet: row.get_int("quiet")?,
            standing_work_id: row.get_opt_str("standing_work_id")?,
            standing_scheduled_at: row.get_opt_i64("standing_scheduled_at")?,
            standing_command: row.get_opt_str("standing_command")?,
            standing_interval: row.get_opt_i64("standing_interval")?,
            standing_generation: row.get_opt_i64("standing_generation")?,
            standing_manual: row.get_int("standing_manual")?,
            status: row.get_str("status")?,
            started_at: row.get_opt_i64("started_at")?,
            started_seq: row.get_opt_i64("started_seq")?,
            seq: row.get_i64("seq")?,
            usage_seq: row.get_i64("usage_seq")?,
            reply_id: row.get_opt_str("reply_id")?,
            error: row.get_opt_str("error")?,
            approval_id: row.get_opt_str("approval_id")?,
            vault_request_id: row.get_opt_str("vault_request_id")?,
            question_id: row.get_opt_str("question_id")?,
            cwd: row.get_opt_str("cwd")?,
            cwd_writable: row.get_int("cwd_writable")?,
            computer_id: row.get_opt_str("computer_id")?,
            access_json: row.get_opt_str("access_json")?,
            usage_uncached_input: row.get_i64("usage_uncached_input")?,
            usage_cache_read: row.get_i64("usage_cache_read")?,
            usage_cache_write: row.get_i64("usage_cache_write")?,
            usage_output: row.get_i64("usage_output")?,
            usage_reasoning: row.get_i64("usage_reasoning")?,
            steps_json: row.get_str("steps_json")?,
            actions_json: row.get_str("actions_json")?,
            plan_json: row.get_str("plan_json")?,
            waiting_json: row.get_opt_str("waiting_json")?,
            subagent: row.get_opt_str("subagent")?,
            subagent_title: row.get_opt_str("subagent_title")?,
            subagent_parent: row.get_opt_str("subagent_parent")?,
            input: row.get_opt_str("input")?,
            result: row.get_opt_str("result")?,
            delivered: row.get_int("delivered")?,
            tainted: row.get_opt_int("tainted")?,
        })
    }
}

impl FromDbRow for ActionRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            action_id: row.get_str("action_id")?,
            run_id: row.get_str("run_id")?,
            step: row.get_int("step")?,
            seq: row.get_i64("seq")?,
            tool: row.get_str("tool")?,
            arguments_json: row.get_str("arguments_json")?,
            server_id: row.get_opt_str("server_id")?,
            computer_id: row.get_opt_str("computer_id")?,
            skill_id: row.get_opt_str("skill_id")?,
            script: row.get_opt_str("script")?,
            script_sha256: row.get_opt_str("script_sha256")?,
            finished: row.get_int("finished")?,
            status: row.get_str("status")?,
            output: row.get_str("output")?,
            shell_json: row.get_opt_str("shell_json")?,
            truncated: row.get_int("truncated")?,
            omitted_bytes: row.get_i64("omitted_bytes")?,
            error: row.get_opt_str("error")?,
            image_sha256: row.get_opt_str("image_sha256")?,
        })
    }
}

impl FromDbRow for PageRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            page_id: row.get_str("page_id")?,
            chat_id: row.get_str("chat_id")?,
            owner_id: row.get_str("owner_id")?,
            bot_id: row.get_str("bot_id")?,
            title: row.get_str("title")?,
            access: row.get_str("access")?,
            read_only: row.get_int("read_only")?,
            current_version: row.get_int("current_version")?,
            media_type: row.get_str("media_type")?,
            size: row.get_i64("size")?,
            sha256: row.get_str("sha256")?,
            created: row.get_i64("created")?,
            updated: row.get_i64("updated")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for RunUsageRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            bot_id: row.get_str("bot_id")?,
            started_at: row.get_i64("started_at")?,
            uncached_input: row.get_i64("uncached_input")?,
            cache_read: row.get_i64("cache_read")?,
            cache_write: row.get_i64("cache_write")?,
            output: row.get_i64("output")?,
            reasoning: row.get_i64("reasoning")?,
        })
    }
}

impl FromDbRow for StandingHistoryRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            scheduled_at: row.get_i64("scheduled_at")?,
            fired_at: row.get_i64("fired_at")?,
            outcome_json: row.get_str("outcome_json")?,
            run_status: row.get_opt_str("run_status")?,
            run_error: row.get_opt_str("run_error")?,
        })
    }
}

impl FromDbRow for PageVersionReadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            page_id: row.get_str("page_id")?,
            version: row.get_int("version")?,
            media_type: row.get_str("media_type")?,
            size: row.get_i64("size")?,
            sha256: row.get_str("sha256")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for QuestionReadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            question_id: row.get_str("question_id")?,
            message_id: row.get_opt_str("message_id")?,
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            step: row.get_int("step")?,
            call: row.get_str("call")?,
            input_json: row.get_str("input_json")?,
            decision_json: row.get_opt_str("decision_json")?,
            answer_id: row.get_opt_str("answer_id")?,
            expired: row.get_int("expired")?,
            closed: row.get_int("closed")?,
            expires_at: row.get_opt_i64("expires_at")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl FromDbRow for MessageCursorReadRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            chat_id: row.get_str("chat_id")?,
            message_id: row.get_str("message_id")?,
            seq: row.get_i64("seq")?,
            at: row.get_i64("at")?,
            thread_id: row.get_opt_str("thread_id")?,
            author: row.get_str("author")?,
            reply_to_id: row.get_opt_str("reply_to_id")?,
            handoff_json: row.get_opt_str("handoff_json")?,
            text: row.get_str("text")?,
            file_id: row.get_opt_str("file_id")?,
            card_json: row.get_opt_str("card_json")?,
        })
    }
}

impl FromDbRow for PushRun {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let origin = row.get_str("origin")?;
        Ok(Self {
            id: id(row.get_str("run_id")?)?,
            chat: id(row.get_str("chat_id")?)?,
            thread: optional_id(row.get_opt_str("thread_id")?)?,
            bot: id(row.get_str("bot_id")?)?,
            acting: id(row.get_str("acting_id")?)?,
            message: id(row.get_str("message_id")?)?,
            source_reply_to: optional_id(row.get_opt_str("source_reply_to_id")?)?,
            origin: scalar(origin)?,
            quiet: boolean(row.get_int("quiet")?)?,
            subagent: optional_id(row.get_opt_str("subagent")?)?,
            subagent_parent: optional_id(row.get_opt_str("subagent_parent")?)?,
            reply: optional_id(row.get_opt_str("reply_id")?)?,
        })
    }
}

impl FromDbRow for PushMessage {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let author = row.get_str("author")?;
        let mentions = row.get_str("mentions_json")?;
        Ok(Self {
            id: id(row.get_str("message_id")?)?,
            chat: id(row.get_str("chat_id")?)?,
            thread: optional_id(row.get_opt_str("thread_id")?)?,
            author: json(&author)?,
            mentions: json(&mentions)?,
            reply_to: optional_id(row.get_opt_str("reply_to_id")?)?,
        })
    }
}

pub(crate) fn push_bot_name_from_row(row: &DbRow) -> Result<(Id, String), StoreError> {
    // Push needs only the display name. Validate the authoritative DTO version
    // and row identity without decoding or returning instructions and the rest
    // of the Bot configuration.
    let bot = id(row.get_str("entity_id")?)?;
    let dto_version = row.get_int("dto_version")?;
    if dto_version != i64::from(ENTITY_DTO_VERSION) {
        return Err(corrupt("a projected Bot has an unsupported DTO version").into());
    }
    let entity = row.get_opt_str("entity")?;
    let identity = row.get_opt_str("identity")?;
    if entity.as_deref() != Some(EntityKindName::Bot.as_str())
        || identity.as_deref() != Some(bot.to_string().as_str())
    {
        return Err(corrupt("a projected Bot identity does not match its row").into());
    }
    let name_type = row.get_opt_str("name_type")?;
    let name = row.get_opt_str("name")?;
    if name_type.as_deref() != Some("string") {
        return Err(corrupt("a projected Bot has no string name").into());
    }
    let name = name.ok_or_else(|| StoreError::from(corrupt("a projected Bot has no name")))?;
    Ok((bot, name))
}

impl FromDbRow for ProjectionRecentRun {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let status = row.get_str("status")?;
        let usage = Usage {
            uncached_input: bytes(row.get_i64("usage_uncached_input")?)?,
            cache_read: bytes(row.get_i64("usage_cache_read")?)?,
            cache_write: bytes(row.get_i64("usage_cache_write")?)?,
            output: bytes(row.get_i64("usage_output")?)?,
            reasoning: bytes(row.get_i64("usage_reasoning")?)?,
        };
        Ok(Self {
            id: id(row.get_str("run_id")?)?,
            bot: id(row.get_str("bot_id")?)?,
            status: scalar(status)?,
            queued_seq: seq(row.get_i64("seq")?)?,
            started_seq: optional_seq(row.get_opt_i64("started_seq")?)?,
            usage: Some(usage),
        })
    }
}

pub(crate) fn run_status_count_from_row(row: &DbRow) -> Result<(RunStatus, u64), StoreError> {
    let status = scalar(row.get_str("status")?)?;
    let count = u64::try_from(row.get_i64("count")?)
        .map_err(|_| corrupt("projected Run count is negative"))?;
    Ok((status, count))
}

impl FromDbRow for StandingBaselineCandidateRow {
    fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            actions_json: row.get_str("actions_json")?,
            standing_command: row.get_opt_str("standing_command")?,
            standing_interval: row.get_opt_i64("standing_interval")?,
            standing_generation: row.get_opt_i64("standing_generation")?,
            standing_manual: row.get_opt_int("standing_manual")?,
        })
    }
}

/// Selects a projected baseline without allowing an older complete row to hide
/// a newer legacy row whose Watcher identity cannot be compared.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct HistoryFixture {
    pub(crate) user: Id,
    pub(crate) computer: Id,
    pub(crate) bot: Id,
    pub(crate) chat: Id,
    pub(crate) message: Id,
    pub(crate) run: Id,
    pub(crate) command: Id,
    pub(crate) initial_message_seq: Seq,
    pub(crate) file: Id,
    pub(crate) update_message: Id,
    pub(crate) child: Id,
    pub(crate) subagent: Id,
}

#[cfg(test)]
pub(crate) fn history_fixture_events() -> (Vec<EventDraft>, HistoryFixture) {
    let fixture = HistoryFixture {
        user: Id::new(),
        computer: Id::new(),
        bot: Id::new(),
        chat: Id::new(),
        message: Id::new(),
        run: Id::new(),
        command: Id::new(),
        initial_message_seq: Seq::from_i64(5).unwrap(),
        file: Id::new(),
        update_message: Id::new(),
        child: Id::new(),
        subagent: Id::new(),
    };
    let draft = |kind, author, acting: Option<Id>, data| {
        let draft = EventDraft::new(kind, author, data);
        match acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    };
    let events = vec![
        draft(
            EventKind::UserJoined,
            Author::User(fixture.user),
            None,
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        draft(
            EventKind::ComputerCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "computer": fixture.computer,
                "owner": fixture.user,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "bot": fixture.bot,
                "owner": fixture.user,
                "name": "Scout",
                "computer": fixture.computer,
                "chat": fixture.chat,
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({"chat": fixture.chat, "owner": fixture.user, "bot": fixture.bot}),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "message": fixture.message,
                "chat": fixture.chat,
                "text": "before",
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.command,
                "message": fixture.message,
            }),
        ),
        draft(
            EventKind::RunStarted,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.command,
                "message": fixture.message,
            }),
        ),
    ];
    (events, fixture)
}

#[cfg(test)]
pub(crate) fn history_update_events(
    fixture: &HistoryFixture,
) -> (Vec<EventDraft>, Vec<EventDraft>) {
    let draft = |kind, author, acting: Option<Id>, data| {
        let draft = EventDraft::new(kind, author, data);
        match acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    };
    let content = vec![
        draft(
            EventKind::FileAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "file": fixture.file,
                "chat": fixture.chat,
                "name": "after.txt",
                "media_type": "text/plain",
                "sha256": "a".repeat(64),
                "size": 5,
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "message": fixture.update_message,
                "chat": fixture.chat,
                "text": "after",
                "file": fixture.file,
            }),
        ),
    ];
    let subagent = vec![
        draft(
            EventKind::ChatCompacted,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "chat": fixture.chat,
                "bot": fixture.bot,
                "up_to_seq": fixture.initial_message_seq,
                "summary": "after summary",
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.child,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.child,
                "message": fixture.message,
                "settles_command": false,
                "origin": "subagent",
                "subagent": fixture.subagent,
                "subagent_title": "Research",
                "subagent_parent": fixture.run,
                "input": "Find X",
            }),
        ),
    ];
    (content, subagent)
}

#[cfg(test)]
pub(crate) mod standing_baseline_fixture {
    use super::*;
    use serde_json::json;

    #[derive(Clone, Debug)]
    pub(crate) struct Seed {
        pub(crate) run: Id,
        pub(crate) scheduled_at: i64,
        pub(crate) firing_scheduled_at: i64,
        pub(crate) seq: i64,
        pub(crate) command: Option<&'static str>,
        pub(crate) interval: Option<i64>,
        pub(crate) generation: Option<i64>,
        pub(crate) manual: i64,
        pub(crate) quiet: i64,
        pub(crate) status: &'static str,
        pub(crate) outcome_json: Option<String>,
        pub(crate) actions_json: String,
        pub(crate) legacy: bool,
    }

    impl Seed {
        fn new(
            run: Id,
            scheduled_at: i64,
            seq: i64,
            outcome: Option<StandingOutcome>,
            outputs: &[Option<&str>],
        ) -> Self {
            Self {
                run,
                scheduled_at,
                firing_scheduled_at: scheduled_at,
                seq,
                command: Some("check"),
                interval: Some(300),
                generation: Some(0),
                manual: 0,
                quiet: 1,
                status: "succeeded",
                outcome_json: outcome.map(|outcome| serde_json::to_string(&outcome).unwrap()),
                actions_json: json!(
                    outputs
                        .iter()
                        .map(|output| match output {
                            Some(stdout) => json!({"shell": {
                                "exit_code": 0,
                                "stdout_sha256": "a".repeat(64),
                                "stdout": stdout,
                                "stdout_truncated": false,
                                "stdout_complete": true,
                            }}),
                            None => json!({}),
                        })
                        .collect::<Vec<_>>()
                )
                .to_string(),
                legacy: false,
            }
        }
    }

    pub(crate) struct Fixture {
        pub(crate) work: Id,
        pub(crate) current_run: Id,
        pub(crate) seeds: Vec<Seed>,
    }

    impl Fixture {
        pub(crate) fn request(&self, seq: i64, manual: bool) -> StandingBaselineRequest {
            StandingBaselineRequest {
                work: self.work,
                current_run: self.current_run,
                command: Some("check".to_owned()),
                interval: Some(300),
                generation: Some(0),
                manual,
                scheduled_at: Timestamp::from_microseconds(1_000).unwrap(),
                seq: Seq::from_i64(seq).unwrap(),
            }
        }
    }

    pub(crate) fn contract_fixture() -> Fixture {
        let same_time = Id::new();
        let started = Id::new();
        let tie = Id::new();
        let older = Id::new();
        let manual = Id::new();
        let mut seeds = vec![
            Seed::new(
                same_time,
                1_000,
                99,
                Some(StandingOutcome::Checked { run: same_time }),
                &[Some("same-time")],
            ),
            Seed::new(
                started,
                950,
                40,
                Some(StandingOutcome::Started {
                    run: Id::new(),
                    check: Some(started),
                }),
                &[Some("first"), Some("last")],
            ),
            Seed::new(
                tie,
                950,
                30,
                Some(StandingOutcome::Checked { run: tie }),
                &[Some("tie-loser")],
            ),
            Seed::new(
                older,
                900,
                20,
                Some(StandingOutcome::Checked { run: older }),
                &[Some("older")],
            ),
            Seed::new(
                manual,
                980,
                50,
                Some(StandingOutcome::Checked { run: manual }),
                &[Some("manual")],
            ),
        ];
        seeds[4].manual = 1;
        seeds[2].firing_scheduled_at = 951;
        let mut decoys = Vec::new();
        for index in 0..7 {
            let run = Id::new();
            decoys.push(Seed::new(
                run,
                995,
                90,
                Some(StandingOutcome::Checked { run }),
                &[Some("decoy")],
            ));
            let seed = decoys.last_mut().expect("decoy");
            seed.firing_scheduled_at = 2_000 + index as i64;
            match index {
                0 => seed.command = Some("other"),
                1 => seed.interval = Some(301),
                2 => seed.generation = Some(1),
                3 => seed.manual = 1,
                4 => seed.quiet = 0,
                5 => seed.status = "running",
                6 => seed.scheduled_at = 1_100,
                _ => unreachable!(),
            }
        }
        let missing_firing = Id::new();
        decoys.push(Seed::new(missing_firing, 960, 80, None, &[Some("missing")]));
        decoys.push(Seed::new(
            Id::new(),
            970,
            70,
            Some(StandingOutcome::Started {
                run: Id::new(),
                check: None,
            }),
            &[Some("not-a-check")],
        ));
        seeds.extend(decoys);
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds,
        }
    }

    pub(crate) fn legacy_fixture() -> Fixture {
        let run = Id::new();
        let mut seed = Seed::new(
            run,
            900,
            20,
            Some(StandingOutcome::Checked { run }),
            &[Some("legacy")],
        );
        seed.legacy = true;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![seed],
        }
    }

    pub(crate) fn mixed_legacy_fixture() -> Fixture {
        let older = Id::new();
        let newer = Id::new();
        let mut legacy = Seed::new(
            newer,
            990,
            90,
            Some(StandingOutcome::Checked { run: newer }),
            &[Some("newer-legacy")],
        );
        legacy.legacy = true;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![
                Seed::new(
                    older,
                    900,
                    20,
                    Some(StandingOutcome::Checked { run: older }),
                    &[Some("older-complete")],
                ),
                legacy,
            ],
        }
    }

    pub(crate) fn manual_fixture() -> Fixture {
        let run = Id::new();
        let mut seed = Seed::new(
            run,
            980,
            50,
            Some(StandingOutcome::Checked { run }),
            &[Some("manual")],
        );
        seed.manual = 1;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![seed],
        }
    }

    pub(crate) fn malformed_fixture(actions: bool) -> Fixture {
        let older = Id::new();
        let broken = Id::new();
        let mut seed = Seed::new(
            broken,
            990,
            90,
            Some(StandingOutcome::Checked { run: broken }),
            &[Some("broken")],
        );
        if actions {
            seed.actions_json = "{not json".to_owned();
        } else {
            seed.outcome_json = Some("{not json".to_owned());
        }
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![
                seed,
                Seed::new(
                    older,
                    900,
                    20,
                    Some(StandingOutcome::Checked { run: older }),
                    &[Some("older")],
                ),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::StandingOutcome;

    use super::{push_bot_name_from_row, search_like_pattern, sqlite_fts_query};

    #[test]
    fn search_quotes_keep_literal_punctuation() {
        assert_eq!(sqlite_fts_query("budget"), "\"budget\"");
        assert_eq!(sqlite_fts_query("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(sqlite_fts_query("%_\\"), "\"%_\\\"");
        assert_eq!(search_like_pattern("%_\\"), "%\\%\\_\\\\%");
    }

    #[test]
    fn standing_baseline_requires_firing_proof_and_uses_the_last_action() {
        let run = Id::new();
        let started = StandingOutcome::Started {
            run: Id::new(),
            check: Some(run),
        };
        let actions = serde_json::json!([
            {"shell": {"exit_code": 0, "stdout_sha256": "a".repeat(64), "stdout": "first", "stdout_truncated": false, "stdout_complete": true}},
            {"shell": {"exit_code": 0, "stdout_sha256": "b".repeat(64), "stdout": "last", "stdout_truncated": false, "stdout_complete": true}},
        ])
        .to_string();
        let baselines = super::standing_baseline_runs([
            serde_json::to_string(&started).unwrap(),
            serde_json::to_string(&StandingOutcome::Checked { run }).unwrap(),
            serde_json::to_string(&StandingOutcome::Started {
                run: Id::new(),
                check: None,
            })
            .unwrap(),
        ])
        .unwrap();
        assert_eq!(baselines, [run].into_iter().collect());
        assert!(matches!(
            super::standing_baseline_shell(run.to_string(), actions),
            super::StandingBaselineCandidate::Shell(Some(shell)) if shell.stdout == "last"
        ));
        assert!(super::standing_baseline_runs(["{not json".to_owned()]).is_none());
    }

    #[tokio::test]
    async fn push_bot_names_require_the_current_dto_and_matching_identity() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let bot = Id::new();
        for (version, entity, identity, name_type, valid) in [
            (
                1_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("string"),
                true,
            ),
            (
                2_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("user"),
                Some(bot.to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("bot"),
                Some(Id::new().to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("number"),
                false,
            ),
        ] {
            let row = sqlx::query(
                "SELECT ? AS entity_id, ? AS dto_version, ? AS entity, \
                 ? AS identity, ? AS name, ? AS name_type",
            )
            .bind(bot.to_string())
            .bind(version)
            .bind(entity)
            .bind(identity)
            .bind(Some("Scout"))
            .bind(name_type)
            .fetch_one(&pool)
            .await
            .unwrap();
            let decoded = push_bot_name_from_row(&crate::db::DbRow::Sqlite(row));
            if valid {
                assert_eq!(decoded.unwrap(), (bot, "Scout".to_owned()));
            } else {
                assert!(decoded.is_err());
            }
        }
        pool.close().await;
    }
}
