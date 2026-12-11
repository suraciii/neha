//! Backend-neutral materialization of the fifteen `proj_*` tables.
//!
//! Events remain authoritative. The planner consumes the same touched delta as
//! the entity writer; both SQLite and PostgreSQL write these owned rows in the
//! append transaction. Trust markers certify those writes; no read-path switch
//! lives here.

#[doc(hidden)]
pub mod manifest;
mod mutate;
#[cfg(feature = "postgres")]
mod postgres;
mod sqlite;
#[cfg(test)]
mod tests;

#[doc(hidden)]
pub use manifest::HOT_STATE_MANIFEST_VERSION;
#[cfg(feature = "postgres")]
pub(crate) use manifest::MARKER_KEYS;
#[cfg(any(test, feature = "postgres"))]
#[doc(hidden)]
pub use manifest::ProjectionTrust;
pub(crate) use manifest::validate_append_marker;
#[cfg(test)]
pub(crate) use manifest::validate_legacy_append_marker;
pub(crate) use manifest::{
    HotProjectionRows, HydratedProjectionTrust, MAX_AUTHORITY_KIND_VERSION, ProjectionMetadata,
    StoredActiveRunChildrenRow, StoredApprovalRow, StoredEntityRow, StoredPageAclRow,
    StoredTaskRow,
};
pub(crate) use mutate::ProjectionBase;
pub(crate) use mutate::{ProjectionMaterializeError, ProjectionPlanner};
#[cfg(feature = "postgres")]
#[doc(hidden)]
pub use postgres::write_projections as write_postgres_projections;
#[cfg(feature = "postgres")]
pub(crate) use postgres::{
    invalidate_postgres_marker, reset_postgres_projections, write_postgres_marker,
};
#[doc(hidden)]
pub use sqlite::write_projections as write_sqlite_projections;
#[doc(hidden)]
pub use sqlite::{invalidate_sqlite_marker, reset_sqlite_projections, write_sqlite_marker};

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use neha::seq::Seq;
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

use crate::search::fold_search_text;
use crate::state::ChatView;

/// A scalar stored in a portable TEXT/BIGINT/INTEGER projection column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectionValue {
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
pub(crate) struct ProjectionRowData<'a> {
    pub(crate) row: &'a dyn ProjectionRow,
    pub(crate) values: Vec<ProjectionValue>,
}

impl<'a> ProjectionRowData<'a> {
    pub(crate) fn new(row: &'a dyn ProjectionRow) -> Self {
        Self {
            row,
            values: row.values(),
        }
    }
}

/// The static table catalog. The order is the deterministic write order within
/// each phase; deletes always run before upserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ProjectionTable {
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
}

impl ProjectionTable {
    pub(crate) const ALL: [Self; 15] = [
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
    ];

    pub(crate) const fn name(self) -> &'static str {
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
        }
    }

    const fn child_first(self) -> bool {
        matches!(self, Self::Actions | Self::PageVersions)
    }

    /// Whether a projection read may tolerate this table's absence.
    ///
    /// The File-scope and Message-cursor tables arrived in later additive
    /// schema 38 expansions, so a legacy database can miss them and rebuild
    /// them. Every core projection table is part of the baseline and a missing
    /// one is corruption, not a fresh Space.
    pub(crate) const fn is_optional(self) -> bool {
        matches!(self, Self::FileScopes | Self::MessageCursors)
    }

    /// Returns the first core projection table `known` does not contain.
    pub(crate) fn missing_core(known: impl Fn(&str) -> bool) -> Option<&'static str> {
        Self::ALL
            .iter()
            .copied()
            .find(|table| !table.is_optional() && !known(table.name()))
            .map(Self::name)
    }

    pub(crate) const fn primary_key(self) -> &'static [&'static str] {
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
        }
    }

    pub(crate) fn is_integer_column(self, column: &str) -> bool {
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
            ),
            Self::Actions => matches!(
                column,
                "step" | "seq" | "finished" | "truncated" | "omitted_bytes"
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
        }
    }
}

/// A typed primary key. Text is the canonical ID or enum string; integer keys
/// are page versions and microsecond timestamps.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ProjectionKey {
    Text(String),
    Integer(i64),
    /// Internal cascade keys live outside the real row-key namespace.
    Reconcile(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ProjectionRowKey {
    pub(crate) table: ProjectionTable,
    pub(crate) parts: Vec<ProjectionKey>,
}

impl ProjectionRowKey {
    pub(crate) fn text(table: ProjectionTable, id: Id) -> Self {
        Self {
            table,
            parts: vec![ProjectionKey::Text(id.to_string())],
        }
    }
}

/// The Runs one cascade event removes, as a predicate the SQL writers apply
/// without a Run view from Hot State.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[doc(hidden)]
pub enum RunScope {
    /// Every Run of one Bot, and every Run in a private Chat that Bot owns.
    ///
    /// The reducer removes `run.bot == bot || bot_chats.contains(run.chat)`.
    /// An older `RunStarted` may name a Bot that differs from its Chat's Bot,
    /// so the owned Chats are part of the exact scope rather than implied by
    /// the Bot id.
    Bot { bot: Id, chats: Vec<Id> },
    /// Every Run in the listed private Chats of a removed User.
    Chats(Vec<Id>),
}

impl RunScope {
    /// Whether a Run of `bot` in `chat` belongs to this scope.
    pub(crate) fn covers(&self, bot: Id, chat: Id) -> bool {
        match self {
            Self::Bot { bot: scope, chats } => *scope == bot || chats.contains(&chat),
            Self::Chats(chats) => chats.contains(&chat),
        }
    }

    /// The private Chats whose Messages and Files this cascade removes.
    pub(crate) fn chats(&self) -> &[Id] {
        match self {
            Self::Bot { chats, .. } | Self::Chats(chats) => chats,
        }
    }

    /// A stable identity for coalescing the mutation and naming its entity
    /// delete. Owned Chats arrive sorted and deduplicated, so equal scopes
    /// name equal keys.
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Bot { bot, chats } => format!(
                "bot:{bot}:{}",
                chats
                    .iter()
                    .map(Id::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Self::Chats(chats) => format!(
                "chats:{}",
                chats
                    .iter()
                    .map(Id::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

/// A cascade event whose data could not be decoded into a Run scope.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("event {kind:?} at sequence {seq} could not be scoped: {message}")]
pub(crate) struct RunScopeError {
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
pub(crate) fn run_scopes(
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
pub(crate) trait ProjectionRow: Send + Sync {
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
#[doc(hidden)]
pub struct MessageRow {
    pub(crate) message_id: String,
    pub(crate) chat_id: String,
    pub(crate) thread_id: Option<String>,
    pub(crate) run_id: Option<String>,
    pub(crate) author: String,
    pub(crate) acting_id: Option<String>,
    pub(crate) text: String,
    pub(crate) text_folded: String,
    pub(crate) file_id: Option<String>,
    pub(crate) card_json: Option<String>,
    pub(crate) at: i64,
    pub(crate) seq: i64,
    pub(crate) reply_to_id: Option<String>,
    pub(crate) handoff_json: Option<String>,
    pub(crate) runs_json: String,
    pub(crate) mentions_json: String,
    pub(crate) all_bots: i64,
    pub(crate) compacted: i64,
    pub(crate) compacted_summary: Option<String>,
    pub(crate) automation_json: Option<String>,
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
        automation_json
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
#[doc(hidden)]
pub struct ThreadRow {
    pub(crate) thread_id: String,
    pub(crate) group_id: String,
    pub(crate) author: String,
    pub(crate) preview: String,
    pub(crate) card_kind: Option<String>,
    pub(crate) file_id: Option<String>,
    pub(crate) created: i64,
    pub(crate) created_seq: i64,
    pub(crate) reply_count: i64,
    pub(crate) latest_json: Option<String>,
    pub(crate) participants_json: String,
    pub(crate) last_activity: i64,
    pub(crate) last_activity_seq: i64,
    pub(crate) last_run_status: String,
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
#[doc(hidden)]
pub struct FileRow {
    pub(crate) file_id: String,
    pub(crate) chat_id: String,
    pub(crate) name: String,
    pub(crate) name_folded: String,
    pub(crate) media_type: String,
    pub(crate) sha256: String,
    pub(crate) size: i64,
    pub(crate) author: String,
    pub(crate) acting_id: Option<String>,
    pub(crate) at: i64,
    pub(crate) seq: i64,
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
#[doc(hidden)]
pub struct FileScopeRow {
    pub(crate) chat_id: String,
    pub(crate) file_id: String,
    pub(crate) name: String,
    pub(crate) name_folded: String,
    pub(crate) media_type: String,
    pub(crate) sha256: String,
    pub(crate) size: i64,
    pub(crate) author: String,
    pub(crate) acting_id: Option<String>,
    pub(crate) at: i64,
    pub(crate) seq: i64,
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
#[doc(hidden)]
pub struct MessageCursorRow {
    pub(crate) chat_id: String,
    pub(crate) message_id: String,
    pub(crate) seq: i64,
    pub(crate) at: i64,
    pub(crate) thread_id: Option<String>,
    /// The author when it is a Bot; `None` for a human Message.
    pub(crate) bot_id: Option<String>,
    pub(crate) author: String,
    pub(crate) reply_to_id: Option<String>,
    pub(crate) handoff_json: Option<String>,
    pub(crate) text: String,
    pub(crate) file_id: Option<String>,
    pub(crate) card_json: Option<String>,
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
#[doc(hidden)]
pub struct RunRow {
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) thread_id: Option<String>,
    pub(crate) bot_id: String,
    pub(crate) acting_id: String,
    pub(crate) command_id: String,
    pub(crate) message_id: String,
    pub(crate) origin: String,
    pub(crate) quiet: i64,
    pub(crate) standing_work_id: Option<String>,
    pub(crate) standing_scheduled_at: Option<i64>,
    pub(crate) standing_command: Option<String>,
    pub(crate) standing_interval: Option<i64>,
    pub(crate) standing_generation: Option<i64>,
    pub(crate) standing_manual: i64,
    pub(crate) status: String,
    pub(crate) started_at: Option<i64>,
    pub(crate) started_seq: Option<i64>,
    pub(crate) seq: i64,
    pub(crate) usage_seq: i64,
    pub(crate) reply_id: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) approval_id: Option<String>,
    pub(crate) vault_request_id: Option<String>,
    pub(crate) question_id: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) cwd_writable: i64,
    pub(crate) computer_id: Option<String>,
    pub(crate) access_json: Option<String>,
    pub(crate) usage_uncached_input: i64,
    pub(crate) usage_cache_read: i64,
    pub(crate) usage_cache_write: i64,
    pub(crate) usage_output: i64,
    pub(crate) usage_reasoning: i64,
    pub(crate) steps_json: String,
    pub(crate) actions_json: String,
    pub(crate) plan_json: String,
    pub(crate) waiting_json: Option<String>,
    pub(crate) subagent: Option<String>,
    pub(crate) subagent_title: Option<String>,
    pub(crate) subagent_parent: Option<String>,
    pub(crate) input: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) delivered: i64,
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
        delivered
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
#[doc(hidden)]
pub struct ActionRow {
    pub(crate) action_id: String,
    pub(crate) run_id: String,
    pub(crate) step: i64,
    pub(crate) seq: i64,
    pub(crate) tool: String,
    pub(crate) arguments_json: String,
    pub(crate) server_id: Option<String>,
    pub(crate) computer_id: Option<String>,
    pub(crate) skill_id: Option<String>,
    pub(crate) script: Option<String>,
    pub(crate) script_sha256: Option<String>,
    pub(crate) finished: i64,
    pub(crate) status: String,
    pub(crate) output: String,
    pub(crate) shell_json: Option<String>,
    pub(crate) truncated: i64,
    pub(crate) omitted_bytes: i64,
    pub(crate) error: Option<String>,
    pub(crate) image_sha256: Option<String>,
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
        image_sha256
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
#[doc(hidden)]
pub struct ApprovalRow {
    pub(crate) approval_id: String,
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) bot_id: String,
    pub(crate) action_id: String,
    pub(crate) tool: String,
    pub(crate) summary: String,
    pub(crate) reason: String,
    pub(crate) decided: Option<i64>,
    pub(crate) expired: i64,
    pub(crate) expires_at: Option<i64>,
    pub(crate) seq: i64,
    pub(crate) handoff: i64,
    pub(crate) card_json: String,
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
#[doc(hidden)]
pub struct QuestionRow {
    pub(crate) question_id: String,
    pub(crate) message_id: Option<String>,
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) bot_id: String,
    pub(crate) acting_id: String,
    pub(crate) step: i64,
    pub(crate) call: String,
    pub(crate) input_json: String,
    pub(crate) decision_json: Option<String>,
    pub(crate) answer_id: Option<String>,
    pub(crate) expired: i64,
    pub(crate) closed: i64,
    pub(crate) expires_at: Option<i64>,
    pub(crate) seq: i64,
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
#[doc(hidden)]
pub struct PageRow {
    pub(crate) page_id: String,
    pub(crate) chat_id: String,
    pub(crate) owner_id: String,
    pub(crate) bot_id: String,
    pub(crate) title: String,
    pub(crate) access: String,
    pub(crate) read_only: i64,
    pub(crate) current_version: i64,
    pub(crate) media_type: String,
    pub(crate) size: i64,
    pub(crate) sha256: String,
    pub(crate) created: i64,
    pub(crate) updated: i64,
    pub(crate) seq: i64,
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
#[doc(hidden)]
pub struct PageVersionRow {
    pub(crate) page_id: String,
    pub(crate) version: i64,
    pub(crate) media_type: String,
    pub(crate) size: i64,
    pub(crate) sha256: String,
    pub(crate) at: i64,
    pub(crate) seq: i64,
}
projection_row!(
    PageVersionRow,
    PageVersions,
    PageVersionUpsert,
    [page_id, version, media_type, size, sha256, at, seq]
);

#[derive(Clone, Debug, PartialEq, Serialize)]
#[doc(hidden)]
pub struct CompactionRow {
    pub(crate) chat_id: String,
    pub(crate) thread_id: Option<String>,
    pub(crate) thread_key: String,
    pub(crate) bot_id: String,
    pub(crate) up_to_seq: i64,
    pub(crate) summary: String,
    pub(crate) seq: i64,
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
#[doc(hidden)]
pub struct TaskRow {
    pub(crate) task_id: String,
    pub(crate) group_id: String,
    pub(crate) root_message_id: String,
    pub(crate) thread_id: String,
    pub(crate) owner_id: String,
    pub(crate) assignee_id: Option<String>,
    pub(crate) state: String,
    pub(crate) active_run_id: Option<String>,
    pub(crate) claimed_by_id: Option<String>,
    pub(crate) created: i64,
    pub(crate) changed_seq: i64,
    pub(crate) tags_json: String,
    pub(crate) needs_json: String,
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
#[doc(hidden)]
pub struct StandingFiringRow {
    pub(crate) work_id: String,
    pub(crate) scheduled_at: i64,
    pub(crate) fired_at: i64,
    pub(crate) seq: Option<i64>,
    pub(crate) outcome_json: String,
    pub(crate) run_id: Option<String>,
    pub(crate) run_status: Option<String>,
    pub(crate) run_error: Option<String>,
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
#[doc(hidden)]
pub struct GroupBotActivityRow {
    pub(crate) group_id: String,
    pub(crate) bot_id: String,
    pub(crate) last_message_id: String,
    pub(crate) last_seq: i64,
}
projection_row!(
    GroupBotActivityRow,
    GroupBotActivity,
    GroupBotActivityUpsert,
    [group_id, bot_id, last_message_id, last_seq]
);

/// One coalesced backend-neutral projection change.
#[derive(Clone, Debug, PartialEq)]
#[doc(hidden)]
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
    ActionUpsert(Box<ActionRow>),
    ApprovalUpsert(Box<ApprovalRow>),
    ApprovalDelete(Id),
    QuestionUpsert(Box<QuestionRow>),
    QuestionDelete(Id),
    PageUpsert(Box<PageRow>),
    /// Deletes the page and every immutable version by `page_id`.
    PageDelete(Id),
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
    StandingFiringUpsert(Box<StandingFiringRow>),
    GroupBotActivityUpsert(Box<GroupBotActivityRow>),
}

impl ProjectionMutation {
    pub(crate) const fn is_delete(&self) -> bool {
        matches!(
            self,
            Self::MessageDelete(_)
                | Self::MessageCursorDelete { .. }
                | Self::MessageScopeDelete { .. }
                | Self::GroupThreadsDelete { .. }
                | Self::ApprovalBotDelete { .. }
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
                | Self::CompactionDelete { .. }
                | Self::TaskDelete(_)
        )
    }

    pub(crate) fn key(&self) -> ProjectionRowKey {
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
            Self::ActionUpsert(row) => row.key(),
            Self::ApprovalUpsert(row) => row.key(),
            Self::ApprovalDelete(id) => ProjectionRowKey::text(ProjectionTable::Approvals, *id),
            Self::QuestionUpsert(row) => row.key(),
            Self::QuestionDelete(id) => ProjectionRowKey::text(ProjectionTable::Questions, *id),
            Self::PageUpsert(row) => row.key(),
            Self::PageDelete(id) => ProjectionRowKey::text(ProjectionTable::Pages, *id),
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
            Self::StandingFiringUpsert(row) => row.key(),
            Self::GroupBotActivityUpsert(row) => row.key(),
        }
    }

    pub(crate) fn row(&self) -> Option<&dyn ProjectionRow> {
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
            _ => None,
        }
    }
}

pub(crate) fn encode_json(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    serde_json::to_string(value)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

pub(crate) fn folded(value: &str) -> String {
    fold_search_text(value)
}
