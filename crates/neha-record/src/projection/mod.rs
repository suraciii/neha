//! Backend-neutral materialization of the fifteen `proj_*` tables.
//!
//! Events remain authoritative. The planner consumes the same touched delta as
//! the entity writer; both SQLite and PostgreSQL write these owned rows in the
//! append transaction. Trust markers certify those writes; no read-path switch
//! lives here.

pub mod manifest;
pub mod mutate;

pub use manifest::HOT_STATE_MANIFEST_VERSION;
pub use manifest::MIN_COMPATIBLE_MANIFEST_VERSION;
pub use manifest::ProjectionTrust;
pub use manifest::manifest_version_compatible;
pub use manifest::validate_append_marker;
pub use manifest::validate_legacy_append_marker;
pub use manifest::{
    HotProjectionRows, HydratedProjectionTrust, MAX_AUTHORITY_KIND_VERSION, ProjectionMetadata,
    StoredActiveRunChildrenRow, StoredEntityRow, StoredVaultRunGrantRow,
};
pub use mutate::ProjectionBase;
pub use mutate::{ProjectionMaterializeError, ProjectionPlanner};

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use neha::seq::Seq;
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

use crate::state::ChatView;
use neha::search::fold_search_text;

/// A scalar stored in a portable TEXT/BIGINT/INTEGER projection column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionValue {
    Text(String),
    Integer(i64),
    Null,
    NullInteger,
}

impl ProjectionValue {
    fn from_json(value: Value, integer: bool) -> Self {
        match value {
            Value::Null if integer => Self::NullInteger,
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Integer(i64::from(value)),
            Value::Number(value) => Self::Integer(
                value
                    .as_i64()
                    .expect("projection numbers fit SQLite and PostgreSQL BIGINT"),
            ),
            Value::String(value) => Self::Text(value),
            _ => panic!("projection JSON columns must be encoded before row binding"),
        }
    }
}

/// A row serialized once for both chunk sizing and parameter binding.
pub struct ProjectionRowData<'a> {
    pub row: &'a dyn ProjectionRow,
    pub values: Vec<ProjectionValue>,
}

impl<'a> ProjectionRowData<'a> {
    pub fn new(row: &'a dyn ProjectionRow) -> Self {
        Self {
            row,
            values: row.values(),
        }
    }
}

/// The static table catalog. The order is the deterministic write order within
/// each phase; deletes always run before upserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProjectionTable {
    Messages,
    Files,
    FileScopes,
    MessageCursors,
    Pages,
    PageVersions,
    Runs,
    Actions,
    Approvals,
    Questions,
    Compactions,
    Tasks,
    StandingFirings,
    GroupBotActivity,
    Threads,
    Memories,
    VaultRequests,
    VaultUses,
}

impl ProjectionTable {
    pub const ALL: [Self; 18] = [
        Self::Messages,
        Self::Files,
        Self::FileScopes,
        Self::MessageCursors,
        Self::Pages,
        Self::PageVersions,
        Self::Runs,
        Self::Actions,
        Self::Approvals,
        Self::Questions,
        Self::Compactions,
        Self::Tasks,
        Self::StandingFirings,
        Self::GroupBotActivity,
        Self::Threads,
        Self::Memories,
        Self::VaultRequests,
        Self::VaultUses,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Messages => "proj_messages",
            Self::Threads => "proj_threads",
            Self::Files => "proj_files",
            Self::FileScopes => "proj_file_scopes",
            Self::MessageCursors => "proj_message_cursors",
            Self::Runs => "proj_runs",
            Self::Actions => "proj_run_actions",
            Self::Approvals => "proj_approvals",
            Self::Questions => "proj_questions",
            Self::Pages => "proj_pages",
            Self::PageVersions => "proj_page_versions",
            Self::Compactions => "proj_compactions",
            Self::Tasks => "proj_tasks",
            Self::StandingFirings => "proj_standing_firings",
            Self::GroupBotActivity => "proj_group_bot_activity",
            Self::Memories => "memories",
            Self::VaultRequests => "vault_requests",
            Self::VaultUses => "vault_uses",
        }
    }

    /// Returns the projection table named `name`, if the catalog has one.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|table| table.name() == name)
    }

    pub const fn child_first(self) -> bool {
        matches!(self, Self::Actions | Self::PageVersions)
    }

    /// Whether a projection read may tolerate this table's absence.
    ///
    /// The File-scope and Message-cursor tables arrived in later additive
    /// schema 38 expansions, so a legacy database can miss them and rebuild
    /// them. Every core projection table is part of the baseline and a missing
    /// one is corruption, not a fresh Space.
    pub const fn is_optional(self) -> bool {
        matches!(self, Self::FileScopes | Self::MessageCursors)
    }

    /// Returns the first core projection table `known` does not contain.
    pub fn missing_core(known: impl Fn(&str) -> bool) -> Option<&'static str> {
        Self::ALL
            .iter()
            .copied()
            .find(|table| !table.is_optional() && !known(table.name()))
            .map(Self::name)
    }

    pub const fn primary_key(self) -> &'static [&'static str] {
        match self {
            Self::Messages => &["message_id"],
            Self::Threads => &["thread_id"],
            Self::Files => &["file_id"],
            Self::FileScopes => &["chat_id", "file_id"],
            Self::MessageCursors => &["chat_id", "message_id", "seq"],
            Self::Runs => &["run_id"],
            Self::Actions => &["action_id"],
            Self::Approvals => &["approval_id"],
            Self::Questions => &["question_id"],
            Self::Pages => &["page_id"],
            Self::PageVersions => &["page_id", "version"],
            Self::Compactions => &["chat_id", "thread_key", "bot_id"],
            Self::Tasks => &["task_id"],
            Self::StandingFirings => &["work_id", "scheduled_at"],
            Self::GroupBotActivity => &["group_id", "bot_id"],
            Self::Memories => &["memory_id"],
            Self::VaultRequests => &["request_id"],
            Self::VaultUses => &["entry_id", "computer_id"],
        }
    }

    pub fn is_integer_column(self, column: &str) -> bool {
        match self {
            Self::Messages => matches!(column, "at" | "seq" | "all_bots" | "compacted"),
            Self::Threads => matches!(
                column,
                "created" | "created_seq" | "reply_count" | "last_activity" | "last_activity_seq"
            ),
            Self::Files | Self::FileScopes => matches!(column, "size" | "at" | "seq"),
            Self::MessageCursors => matches!(column, "at" | "seq"),
            Self::Runs => matches!(
                column,
                "standing_scheduled_at"
                    | "standing_interval"
                    | "standing_generation"
                    | "standing_manual"
                    | "started_at"
                    | "started_seq"
                    | "seq"
                    | "usage_seq"
                    | "quiet"
                    | "cwd_writable"
                    | "usage_uncached_input"
                    | "usage_cache_read"
                    | "usage_cache_write"
                    | "usage_output"
                    | "usage_reasoning"
                    | "delivered"
                    | "tainted"
            ),
            Self::Actions => matches!(
                column,
                "step"
                    | "seq"
                    | "finished"
                    | "truncated"
                    | "omitted_bytes"
                    | "screenshot_generation"
            ),
            Self::Approvals => matches!(
                column,
                "decided" | "expired" | "expires_at" | "seq" | "handoff"
            ),
            Self::Questions => {
                matches!(column, "step" | "expired" | "closed" | "expires_at" | "seq")
            }
            Self::Pages => matches!(
                column,
                "read_only" | "current_version" | "size" | "created" | "updated" | "seq"
            ),
            Self::PageVersions => matches!(column, "version" | "size" | "at" | "seq"),
            Self::Compactions => matches!(column, "up_to_seq" | "seq"),
            Self::Tasks => matches!(column, "created" | "changed_seq"),
            Self::StandingFirings => matches!(column, "scheduled_at" | "fired_at" | "seq"),
            Self::GroupBotActivity => matches!(column, "last_seq"),
            Self::Memories => matches!(column, "author_bot" | "at" | "seq" | "superseded"),
            Self::VaultRequests => matches!(
                column,
                "step"
                    | "call_index"
                    | "ephemeral_only"
                    | "granted_persistent"
                    | "saved"
                    | "declined"
                    | "expired"
                    | "answered"
                    | "expires_at"
                    | "seq"
            ),
            Self::VaultUses => false,
        }
    }
}

/// A typed primary key. Text is the canonical ID or enum string; integer keys
/// are page versions and microsecond timestamps.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProjectionKey {
    Text(String),
    Integer(i64),
    /// Internal cascade keys live outside the real row-key namespace.
    Reconcile(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProjectionRowKey {
    pub table: ProjectionTable,
    pub parts: Vec<ProjectionKey>,
}

impl ProjectionRowKey {
    pub fn text(table: ProjectionTable, id: Id) -> Self {
        Self {
            table,
            parts: vec![ProjectionKey::Text(id.to_string())],
        }
    }
}

pub use crate::state::RunScope;

/// A cascade event whose data could not be decoded into a Run scope.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("event {kind:?} at sequence {seq} could not be scoped: {message}")]
pub struct RunScopeError {
    kind: EventKind,
    seq: Seq,
    message: String,
}

/// Derives the Run-deletion scopes of one event batch in event order.
///
/// The reducer removes Runs from the private Chats that exist when the
/// removal event applies. A Chat created earlier in the same batch therefore
/// counts, including a Group identifier reused as a Chat identifier, and a
/// Chat removed earlier in the batch no longer does. `base_chats` is the
/// committed Chat map; the Runs themselves are never enumerated, so a base
/// State without resident Run views can still state the deletion completely.
pub fn run_scopes(
    base_chats: &HashMap<Id, ChatView>,
    events: &[Event],
) -> Result<Vec<RunScope>, RunScopeError> {
    // A batch that removes no Runs pays no Chat copy; only these two kinds
    // delete Runs.
    if !events
        .iter()
        .any(|event| matches!(event.kind, EventKind::BotDeleted | EventKind::UserRemoved))
    {
        return Ok(Vec::new());
    }
    let mut chats = base_chats
        .iter()
        .map(|(id, chat)| (*id, (chat.owner, chat.bot)))
        .collect::<BTreeMap<_, _>>();
    let mut scopes = Vec::new();
    for event in events {
        if !matches!(
            event.kind,
            EventKind::ChatCreated | EventKind::BotDeleted | EventKind::UserRemoved
        ) {
            continue;
        }
        match event.kind.decode(&event.data) {
            Ok(EventData::BotDeleted(deleted)) => {
                let chats = take_chats(&mut chats, |_, (_, bot)| *bot == deleted.bot);
                scopes.push(RunScope::Bot {
                    bot: deleted.bot,
                    chats,
                });
            }
            Ok(EventData::UserRemoved(removed)) => {
                let chats = take_chats(&mut chats, |_, (owner, _)| *owner == removed.user);
                if !chats.is_empty() {
                    scopes.push(RunScope::Chats(chats));
                }
            }
            Ok(EventData::ChatCreated(created)) => {
                chats.insert(created.chat, (created.owner, created.bot));
            }
            Ok(_) => unreachable!("a decoded event keeps its own kind"),
            Err(error) => {
                return Err(RunScopeError {
                    kind: event.kind,
                    seq: event.seq,
                    message: error.to_string(),
                });
            }
        }
    }
    Ok(scopes)
}

/// Removes and returns the sorted Chats one cascade event deletes.
fn take_chats(
    chats: &mut BTreeMap<Id, (Id, Id)>,
    mut matches: impl FnMut(&Id, &(Id, Id)) -> bool,
) -> Vec<Id> {
    let taken = chats
        .iter()
        .filter(|(id, chat)| matches(id, chat))
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    for id in &taken {
        chats.remove(id);
    }
    taken
}

/// One typed row. Field names and order exactly match the projection column catalog.
pub trait ProjectionRow: Send + Sync {
    fn table(&self) -> ProjectionTable;
    fn columns(&self) -> &'static [&'static str];
    fn json_value(&self) -> Value;
    fn key(&self) -> ProjectionRowKey;
    fn mutation(&self) -> ProjectionMutation;
    fn values(&self) -> Vec<ProjectionValue> {
        let value = self.json_value();
        let object = value.as_object().expect("projection row is an object");
        let columns = self.columns();
        assert_eq!(object.len(), columns.len());
        columns
            .iter()
            .map(|column| {
                ProjectionValue::from_json(
                    object
                        .get(*column)
                        .unwrap_or_else(|| panic!("missing projection column {column}"))
                        .clone(),
                    self.table().is_integer_column(column),
                )
            })
            .collect()
    }
}

macro_rules! projection_row {
    ($row:ident, $table:ident, $variant:ident, [$($column:ident),+ $(,)?]) => {
        impl ProjectionRow for $row {
            fn table(&self) -> ProjectionTable { ProjectionTable::$table }
            fn columns(&self) -> &'static [&'static str] { &[$(stringify!($column)),+] }
            fn json_value(&self) -> Value {
                serde_json::to_value(self).expect("projection rows serialize")
            }

            fn key(&self) -> ProjectionRowKey {
                let value = self.json_value();
                let object = value.as_object().expect("projection row is an object");
                ProjectionRowKey {
                    table: ProjectionTable::$table,
                    parts: ProjectionTable::$table.primary_key().iter().map(|column| {
                          match ProjectionValue::from_json(
                              object.get(*column).expect("primary key column").clone(),
                              ProjectionTable::$table.is_integer_column(column),
                          ) {
                            ProjectionValue::Text(value) => ProjectionKey::Text(value),
                            ProjectionValue::Integer(value) => ProjectionKey::Integer(value),
                            ProjectionValue::Null | ProjectionValue::NullInteger => {
                                panic!("projection primary keys are not nullable")
                            }
                        }
                    }).collect(),
                }
            }

            fn mutation(&self) -> ProjectionMutation {
                ProjectionMutation::$variant(Box::new(self.clone()))
            }
        }
    };
}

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
        bot_id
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
        last_run_status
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
/// `proj_files` keeps a single row per File ID for the download path, while a
/// File ID may legitimately exist in several Conversations. This row is keyed
/// by both, so a preload restores the exact FileView one Conversation holds.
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

/// One `MessageAdded` at the cursor it was recorded at.
///
/// This is an append-only log, not a row per Message ID: a repeated
/// `MessageAdded` for one ID at a later cursor is a second row, so a compaction
/// boundary and a Thread's handoff budget keep addressing the Message they
/// name. Writing the same `(chat, message, seq)` again is idempotent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MessageCursorRow {
    pub chat_id: String,
    pub message_id: String,
    pub seq: i64,
    pub at: i64,
    pub thread_id: Option<String>,
    /// The author when it is a Bot; `None` for a human Message.
    pub bot_id: Option<String>,
    pub author: String,
    pub reply_to_id: Option<String>,
    pub handoff_json: Option<String>,
    pub text: String,
    pub file_id: Option<String>,
    pub card_json: Option<String>,
}
projection_row!(
    MessageCursorRow,
    MessageCursors,
    MessageCursorUpsert,
    [
        chat_id,
        message_id,
        seq,
        at,
        thread_id,
        bot_id,
        author,
        reply_to_id,
        handoff_json,
        text,
        file_id,
        card_json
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
    pub standing_work_id: Option<String>,
    pub standing_scheduled_at: Option<i64>,
    pub standing_command: Option<String>,
    pub standing_interval: Option<i64>,
    pub standing_generation: Option<i64>,
    pub standing_manual: i64,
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
    pub steps_json: String,
    pub actions_json: String,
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
        standing_work_id,
        standing_scheduled_at,
        standing_command,
        standing_interval,
        standing_generation,
        standing_manual,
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
        steps_json,
        actions_json,
        plan_json,
        waiting_json,
        subagent,
        subagent_title,
        subagent_parent,
        input,
        result,
        delivered,
        tainted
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
    pub call: String,
    pub input_json: String,
    pub decision_json: Option<String>,
    pub answer_id: Option<String>,
    pub expired: i64,
    pub closed: i64,
    pub expires_at: Option<i64>,
    pub seq: i64,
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
        call,
        input_json,
        decision_json,
        answer_id,
        expired,
        closed,
        expires_at,
        seq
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
        needs_json
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StandingFiringRow {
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
    StandingFiringRow,
    StandingFirings,
    StandingFiringUpsert,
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

fn scalar_str(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    match serde_json::to_value(value)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))?
    {
        Value::String(text) => Ok(text),
        other => Err(ProjectionMaterializeError::Json(format!(
            "expected scalar string, got {other}"
        ))),
    }
}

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

/// One coalesced backend-neutral projection change.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectionMutation {
    MessageUpsert(Box<MessageRow>),
    MessageDelete(Id),
    /// Appends one cursor row, or rewrites the row at the same cursor.
    MessageCursorUpsert(Box<MessageCursorRow>),
    /// Removes the cursor row of one Message at one cursor.
    MessageCursorDelete {
        message_id: Id,
        seq: Seq,
    },
    /// Removes every cursor and message row of a Conversation a cascade removed.
    MessageScopeDelete {
        chat_id: Id,
    },
    /// Removes every Thread row of a Group a cascade removed.
    GroupThreadsDelete {
        group_id: Id,
    },
    /// Removes every Approval row of a deleted Bot.
    ApprovalBotDelete {
        bot_id: Id,
    },
    /// Removes every Approval row of a Conversation a cascade removed.
    ApprovalScopeDelete {
        chat_id: Id,
    },
    /// Removes every Question row of a Conversation a cascade removed.
    QuestionScopeDelete {
        chat_id: Id,
    },
    /// Removes every Compaction row of a deleted Bot (Chats and Groups alike).
    CompactionBotDelete {
        bot_id: Id,
    },
    /// Removes every Compaction row of a Conversation a cascade removed.
    CompactionScopeDelete {
        chat_id: Id,
    },
    /// A private-chat compaction marker update; text and FTS are unchanged.
    MessageCompaction {
        chat_id: Id,
        boundary_seq: neha::seq::Seq,
        compacted: bool,
        summary: Option<String>,
    },
    ThreadUpsert(Box<ThreadRow>),
    ThreadDelete(Id),
    RefreshThreadRunStatus {
        chat_id: Id,
        thread_id: Id,
    },
    FileUpsert(Box<FileRow>),
    FileDelete(Id),
    FileScopeUpsert(Box<FileScopeRow>),
    FileScopeDelete {
        chat_id: Id,
        file_id: Id,
    },
    RunUpsert(Box<RunRow>),
    /// A real run tombstone. `actions` is the explicit base action list.
    RunDelete {
        run_id: Id,
        chat_id: Id,
        actions: Vec<Id>,
        refresh_status: bool,
    },
    /// Removes every Run a cascade event deletes, with its actions, using one
    /// scoped predicate instead of one `RunDelete` per Run.
    RunScopeDelete {
        scope: RunScope,
    },
    /// Resolves a run's thread from the already written message row by its
    /// primary key, without scanning the in-memory message history.
    ResolveRunThread {
        run_id: Id,
        chat_id: Id,
        message_id: Id,
        refresh_status: bool,
    },
    /// Removes actions left by a previous run incarnation with the same ID.
    RunActionsReconcile {
        run_id: Id,
        final_action_ids: Vec<Id>,
        stale_action_ids: Vec<Id>,
        delete_all: bool,
    },
    /// Clears `screenshot_generation` on all actions of a finished Run.
    RunClearScreenshotGenerations {
        run_id: Id,
    },
    ActionUpsert(Box<ActionRow>),
    ApprovalUpsert(Box<ApprovalRow>),
    ApprovalDelete(Id),
    QuestionUpsert(Box<QuestionRow>),
    QuestionDelete(Id),
    PageUpsert(Box<PageRow>),
    /// Deletes the page and every immutable version by `page_id`.
    PageDelete(Id),
    /// Deletes every writable Page (and its immutable versions) belonging to a
    /// deleted Bot, excluding any Page archived to `read_only` in the same
    /// batch (since deletes run before upserts).
    PageBotDelete {
        bot_id: Id,
        keep_page_ids: Vec<Id>,
    },
    /// Deletes old immutable versions while retaining a recreated Page row.
    PageVersionsDelete(Id),
    PageVersionUpsert(Box<PageVersionRow>),
    CompactionUpsert(Box<CompactionRow>),
    CompactionDelete {
        chat_id: Id,
        thread_key: String,
        bot_id: Id,
    },
    TaskUpsert(Box<TaskRow>),
    TaskDelete(Id),
    /// Deletes every Task of a deleted standalone Board.
    TaskScopeDelete {
        group_id: Id,
    },
    StandingFiringUpsert(Box<StandingFiringRow>),
    GroupBotActivityUpsert(Box<GroupBotActivityRow>),
    MemoryUpsert(Box<MemoryRow>),
    MemoryDelete(Id),
    /// Deletes every Memory entry of a deleted Bot.
    MemoryBotDelete {
        bot_id: Id,
    },
    VaultRequestUpsert(Box<VaultRequestRow>),
    VaultRequestDelete(Id),
    /// Deletes every Vault request of a deleted Bot.
    VaultRequestBotDelete {
        bot_id: Id,
    },
    /// Deletes every Vault request of a deleted standalone Board.
    VaultRequestScopeDelete {
        chat_id: Id,
    },
    VaultUseUpsert(Box<VaultUseRow>),
}

impl ProjectionMutation {
    pub const fn is_delete(&self) -> bool {
        matches!(
            self,
            Self::MessageDelete(_)
                | Self::MessageCursorDelete { .. }
                | Self::MessageScopeDelete { .. }
                | Self::GroupThreadsDelete { .. }
                | Self::ApprovalBotDelete { .. }
                | Self::ApprovalScopeDelete { .. }
                | Self::QuestionScopeDelete { .. }
                | Self::CompactionBotDelete { .. }
                | Self::CompactionScopeDelete { .. }
                | Self::ThreadDelete(_)
                | Self::FileDelete(_)
                | Self::FileScopeDelete { .. }
                | Self::RunDelete { .. }
                | Self::RunScopeDelete { .. }
                | Self::RunActionsReconcile { .. }
                | Self::PageVersionsDelete(_)
                | Self::ApprovalDelete(_)
                | Self::QuestionDelete(_)
                | Self::PageDelete(_)
                | Self::PageBotDelete { .. }
                | Self::CompactionDelete { .. }
                | Self::TaskDelete(_)
                | Self::TaskScopeDelete { .. }
                | Self::MemoryDelete(_)
                | Self::MemoryBotDelete { .. }
                | Self::VaultRequestDelete(_)
                | Self::VaultRequestBotDelete { .. }
                | Self::VaultRequestScopeDelete { .. }
        )
    }

    pub fn key(&self) -> ProjectionRowKey {
        match self {
            Self::MessageUpsert(row) => row.key(),
            Self::MessageDelete(id) => ProjectionRowKey::text(ProjectionTable::Messages, *id),
            Self::MessageCursorUpsert(row) => row.key(),
            Self::MessageCursorDelete { message_id, seq } => ProjectionRowKey {
                table: ProjectionTable::MessageCursors,
                parts: vec![ProjectionKey::Reconcile(format!(
                    "message:{message_id}:{}",
                    seq.as_i64()
                ))],
            },
            Self::MessageScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::MessageCursors,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::GroupThreadsDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::Threads,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::ApprovalBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Approvals,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::ApprovalScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Approvals,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::QuestionScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Questions,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::CompactionBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::CompactionScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::MessageCompaction {
                chat_id,
                boundary_seq,
                ..
            } => ProjectionRowKey {
                table: ProjectionTable::Messages,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Integer(boundary_seq.as_i64()),
                ],
            },
            Self::ThreadUpsert(row) => row.key(),
            Self::ThreadDelete(id) | Self::RefreshThreadRunStatus { thread_id: id, .. } => {
                ProjectionRowKey::text(ProjectionTable::Threads, *id)
            }
            Self::FileUpsert(row) => row.key(),
            Self::FileDelete(id) => ProjectionRowKey::text(ProjectionTable::Files, *id),
            Self::FileScopeUpsert(row) => row.key(),
            Self::FileScopeDelete { chat_id, file_id } => ProjectionRowKey {
                table: ProjectionTable::FileScopes,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Text(file_id.to_string()),
                ],
            },
            Self::RunUpsert(row) => row.key(),
            Self::RunDelete { run_id, .. } | Self::ResolveRunThread { run_id, .. } => {
                ProjectionRowKey::text(ProjectionTable::Runs, *run_id)
            }
            Self::RunScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::Runs,
                parts: vec![ProjectionKey::Reconcile(scope.key())],
            },
            Self::RunActionsReconcile { run_id, .. } => ProjectionRowKey {
                table: ProjectionTable::Actions,
                parts: vec![ProjectionKey::Reconcile(run_id.to_string())],
            },
            Self::RunClearScreenshotGenerations { run_id } => ProjectionRowKey {
                table: ProjectionTable::Actions,
                parts: vec![ProjectionKey::Reconcile(format!(
                    "clear_screenshots:{run_id}"
                ))],
            },
            Self::ActionUpsert(row) => row.key(),
            Self::ApprovalUpsert(row) => row.key(),
            Self::ApprovalDelete(id) => ProjectionRowKey::text(ProjectionTable::Approvals, *id),
            Self::QuestionUpsert(row) => row.key(),
            Self::QuestionDelete(id) => ProjectionRowKey::text(ProjectionTable::Questions, *id),
            Self::PageUpsert(row) => row.key(),
            Self::PageDelete(id) => ProjectionRowKey::text(ProjectionTable::Pages, *id),
            Self::PageBotDelete { bot_id, .. } => ProjectionRowKey {
                table: ProjectionTable::Pages,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::PageVersionsDelete(id) => ProjectionRowKey {
                table: ProjectionTable::PageVersions,
                parts: vec![ProjectionKey::Text(id.to_string())],
            },
            Self::PageVersionUpsert(row) => row.key(),
            Self::CompactionUpsert(row) => row.key(),
            Self::CompactionDelete {
                chat_id,
                thread_key,
                bot_id,
            } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Text(thread_key.clone()),
                    ProjectionKey::Text(bot_id.to_string()),
                ],
            },
            Self::TaskUpsert(row) => row.key(),
            Self::TaskDelete(id) => ProjectionRowKey::text(ProjectionTable::Tasks, *id),
            Self::TaskScopeDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::Tasks,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::StandingFiringUpsert(row) => row.key(),
            Self::GroupBotActivityUpsert(row) => row.key(),
            Self::MemoryUpsert(row) => row.key(),
            Self::MemoryDelete(id) => ProjectionRowKey::text(ProjectionTable::Memories, *id),
            Self::MemoryBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Memories,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::VaultRequestUpsert(row) => row.key(),
            Self::VaultRequestDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::VaultRequests, *id)
            }
            Self::VaultRequestBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::VaultRequests,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::VaultRequestScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::VaultRequests,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::VaultUseUpsert(row) => row.key(),
        }
    }

    pub fn row(&self) -> Option<&dyn ProjectionRow> {
        match self {
            Self::MessageUpsert(row) => Some(row.as_ref()),
            Self::MessageCursorUpsert(row) => Some(row.as_ref()),
            Self::ThreadUpsert(row) => Some(row.as_ref()),
            Self::FileUpsert(row) => Some(row.as_ref()),
            Self::FileScopeUpsert(row) => Some(row.as_ref()),
            Self::RunUpsert(row) => Some(row.as_ref()),
            Self::ActionUpsert(row) => Some(row.as_ref()),
            Self::ApprovalUpsert(row) => Some(row.as_ref()),
            Self::QuestionUpsert(row) => Some(row.as_ref()),
            Self::PageUpsert(row) => Some(row.as_ref()),
            Self::PageVersionUpsert(row) => Some(row.as_ref()),
            Self::CompactionUpsert(row) => Some(row.as_ref()),
            Self::TaskUpsert(row) => Some(row.as_ref()),
            Self::StandingFiringUpsert(row) => Some(row.as_ref()),
            Self::GroupBotActivityUpsert(row) => Some(row.as_ref()),
            Self::MemoryUpsert(row) => Some(row.as_ref()),
            Self::VaultRequestUpsert(row) => Some(row.as_ref()),
            Self::VaultUseUpsert(row) => Some(row.as_ref()),
            _ => None,
        }
    }
}

pub fn encode_json(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    serde_json::to_string(value)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

pub fn folded(value: &str) -> String {
    fold_search_text(value)
}
