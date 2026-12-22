//! Backend-neutral materialization of the canonical Space tables and projections.
//!
//! Both SQLite and PostgreSQL write these owned rows atomically in the append
//! transaction alongside the bounded event stream and command receipt. Trust
//! markers certify those writes; no read-path switch lives here.

pub mod manifest;
pub mod mutate;

pub use manifest::HOT_STATE_MANIFEST_VERSION;
pub use manifest::MIN_COMPATIBLE_MANIFEST_VERSION;
pub use manifest::ProjectionTrust;
pub use manifest::manifest_version_compatible;
pub use manifest::runtime_rebuild_refused;
pub use manifest::validate_append_marker;
pub use manifest::{
    HotProjectionRows, HydratedProjectionTrust, MAX_AUTHORITY_KIND_VERSION, ProjectionMetadata,
    StoredActiveRunChildrenRow, StoredVaultRunGrantRow,
};
pub use mutate::ProjectionBase;
pub use mutate::{ProjectionMaterializeError, ProjectionPlanner};

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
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
    Pages,
    PageVersions,
    PagePublicLinks,
    BotTemplateLinks,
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
    Bots,
    Computers,
    ComputerGrants,
    Chats,
    Groups,
    GroupMembers,
    Boards,
    BoardGrants,
    StandingWorks,
    SpaceSettings,
    SpaceUsers,
    Providers,
    Models,
    ApprovalRules,
    Skills,
    Mcps,
    Plugins,
    VaultEntries,
    UserPreferences,
    NotificationMutes,
    FirstUseConsents,
    ScriptRunConsents,
    OwnerComputerConsents,
    ScreenGenerations,
    ScreenMoves,
    ActiveRuns,
    ActiveRunEntries,
    ApprovalExceptions,
    LabsOverrides,
}

impl ProjectionTable {
    pub const ALL: [Self; 48] = [
        Self::Messages,
        Self::Files,
        Self::FileScopes,
        Self::Pages,
        Self::PageVersions,
        Self::PagePublicLinks,
        Self::BotTemplateLinks,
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
        Self::Bots,
        Self::Computers,
        Self::ComputerGrants,
        Self::Chats,
        Self::Groups,
        Self::GroupMembers,
        Self::Boards,
        Self::BoardGrants,
        Self::StandingWorks,
        Self::SpaceSettings,
        Self::SpaceUsers,
        Self::Providers,
        Self::Models,
        Self::ApprovalRules,
        Self::Skills,
        Self::Mcps,
        Self::Plugins,
        Self::VaultEntries,
        Self::UserPreferences,
        Self::NotificationMutes,
        Self::FirstUseConsents,
        Self::ScriptRunConsents,
        Self::OwnerComputerConsents,
        Self::ScreenGenerations,
        Self::ScreenMoves,
        Self::ActiveRuns,
        Self::ActiveRunEntries,
        Self::ApprovalExceptions,
        Self::LabsOverrides,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::Threads => "threads",
            Self::Files => "files",
            Self::FileScopes => "file_scopes",
            Self::Runs => "runs",
            Self::Actions => "run_actions",
            Self::Approvals => "approvals",
            Self::Questions => "questions",
            Self::Pages => "pages",
            Self::PageVersions => "page_versions",
            Self::PagePublicLinks => "page_public_links",
            Self::BotTemplateLinks => "bot_template_links",
            Self::Compactions => "compactions",
            Self::Tasks => "tasks",
            Self::StandingFirings => "standing_firings",
            Self::GroupBotActivity => "group_bot_activity",
            Self::Memories => "memories",
            Self::VaultRequests => "vault_requests",
            Self::VaultUses => "vault_uses",
            Self::Bots => "bots",
            Self::Computers => "computers",
            Self::ComputerGrants => "computer_grants",
            Self::Chats => "chats",
            Self::Groups => "groups",
            Self::GroupMembers => "group_members",
            Self::Boards => "boards",
            Self::BoardGrants => "board_grants",
            Self::StandingWorks => "standing_works",
            Self::SpaceSettings => "space_settings",
            Self::SpaceUsers => "space_users",
            Self::Providers => "providers",
            Self::Models => "models",
            Self::ApprovalRules => "approval_rules",
            Self::Skills => "skills",
            Self::Mcps => "mcps",
            Self::Plugins => "plugins",
            Self::VaultEntries => "vault_entries",
            Self::UserPreferences => "user_preferences",
            Self::NotificationMutes => "notification_mutes",
            Self::FirstUseConsents => "first_use_consents",
            Self::ScriptRunConsents => "script_run_consents",
            Self::OwnerComputerConsents => "owner_computer_consents",
            Self::ScreenGenerations => "screen_generations",
            Self::ScreenMoves => "screen_moves",
            Self::ActiveRuns => "active_runs",
            Self::ActiveRunEntries => "active_run_entries",
            Self::ApprovalExceptions => "approval_exceptions",
            Self::LabsOverrides => "labs_overrides",
        }
    }

    /// Returns the projection table named `name`, if the catalog has one.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|table| table.name() == name)
    }

    pub const fn child_first(self) -> bool {
        matches!(
            self,
            Self::Actions
                | Self::PageVersions
                | Self::GroupMembers
                | Self::BoardGrants
                | Self::ActiveRunEntries
        )
    }

    /// Returns the first projection table `known` does not contain.
    ///
    /// Every projection table, including `file_scopes`, belongs to the schema
    /// 60 baseline; a database missing any of them is corrupt or unverified,
    /// never a fresh Space.
    pub fn missing_core(known: impl Fn(&str) -> bool) -> Option<&'static str> {
        Self::ALL
            .iter()
            .copied()
            .find(|table| !known(table.name()))
            .map(Self::name)
    }

    pub const fn primary_key(self) -> &'static [&'static str] {
        match self {
            Self::Messages => &["message_id"],
            Self::Threads => &["thread_id"],
            Self::Files => &["file_id"],
            Self::FileScopes => &["chat_id", "file_id"],
            Self::Runs => &["run_id"],
            Self::Actions => &["action_id"],
            Self::Approvals => &["approval_id"],
            Self::Questions => &["question_id"],
            Self::Pages => &["page_id"],
            Self::PageVersions => &["page_id", "version"],
            Self::PagePublicLinks => &["page_id"],
            Self::BotTemplateLinks => &["bot_id"],
            Self::Compactions => &["chat_id", "thread_key", "bot_id"],
            Self::Tasks => &["task_id"],
            Self::StandingFirings => &["work_id", "scheduled_at"],
            Self::GroupBotActivity => &["group_id", "bot_id"],
            Self::Memories => &["memory_id"],
            Self::VaultRequests => &["request_id"],
            Self::VaultUses => &["entry_id", "computer_id"],
            Self::Bots => &["bot_id"],
            Self::Computers => &["computer_id"],
            Self::ComputerGrants => &["computer_id", "bot_id"],
            Self::Chats => &["chat_id"],
            Self::Groups => &["group_id"],
            Self::GroupMembers => &["group_id", "member_kind", "member_id"],
            Self::Boards => &["board_id"],
            Self::BoardGrants => &["board_id", "principal_kind", "principal_id"],
            Self::StandingWorks => &["work_id"],
            Self::SpaceSettings => &["singleton"],
            Self::SpaceUsers => &["user_id"],
            Self::Providers => &["provider_id"],
            Self::Models => &["model_id"],
            Self::ApprovalRules => &["rule_id"],
            Self::Skills => &["skill_id"],
            Self::Mcps => &["server_id"],
            Self::Plugins => &["plugin_id"],
            Self::VaultEntries => &["entry_id"],
            Self::UserPreferences => &["user_id"],
            Self::NotificationMutes => &["user_id", "scope_json"],
            Self::FirstUseConsents => &["bot_id", "user_id", "computer_id"],
            Self::ScriptRunConsents => &["bot_id", "user_id", "skill_id", "script"],
            Self::OwnerComputerConsents => &["owner_id", "computer_id"],
            Self::ScreenGenerations => &["computer_id", "bot_key"],
            Self::ScreenMoves => &["bot_id"],
            Self::ActiveRuns => &["run_id"],
            Self::ActiveRunEntries => &["run_id", "entry_kind", "entry_key"],
            Self::ApprovalExceptions => &["user_id", "id"],
            Self::LabsOverrides => &["scope", "user_id", "flag_key"],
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
                    | "finished_at"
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
            Self::Questions => matches!(
                column,
                "step"
                    | "call_index"
                    | "expired"
                    | "closed"
                    | "expires_at"
                    | "seq"
                    | "answer_app_context_seq"
            ),
            Self::Pages => matches!(
                column,
                "read_only" | "current_version" | "size" | "created" | "updated" | "seq"
            ),
            Self::PageVersions => matches!(column, "version" | "size" | "at" | "seq"),
            Self::PagePublicLinks => matches!(column, "enabled_at" | "seq"),
            Self::BotTemplateLinks => {
                matches!(column, "published_at" | "updated_at" | "revoked_at" | "seq")
            }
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
            Self::VaultUses
            | Self::ComputerGrants
            | Self::FirstUseConsents
            | Self::ScriptRunConsents
            | Self::OwnerComputerConsents
            | Self::ScreenMoves
            | Self::ActiveRuns
            | Self::ActiveRunEntries => false,
            Self::Bots => matches!(column, "manage_bots" | "created" | "full_access"),
            Self::Computers => matches!(column, "is_space"),
            Self::Chats => matches!(column, "failed"),
            Self::Groups => matches!(column, "created" | "failed"),
            Self::GroupMembers | Self::BoardGrants => matches!(column, "ordinal"),
            Self::Boards => matches!(column, "created" | "standalone" | "archived" | "failed"),
            Self::StandingWorks => matches!(
                column,
                "paused" | "done" | "next_due" | "failures" | "seq" | "trigger_generation"
            ),
            Self::SpaceSettings => matches!(
                column,
                "welcome_bot_setting"
                    | "standing_work_paused"
                    | "allow_personal_providers_setting"
                    | "updated_seq"
            ),
            Self::SpaceUsers => matches!(column, "authenticator" | "updated_seq"),
            Self::Providers => matches!(column, "enabled"),
            Self::Models => matches!(
                column,
                "context_limit"
                    | "max_output"
                    | "reads_images"
                    | "thinks"
                    | "tools"
                    | "metadata_unavailable"
                    | "is_default"
            ),
            Self::ApprovalRules => matches!(column, "screen" | "seq" | "ordinal"),
            Self::Skills => matches!(column, "seq" | "ordinal"),
            Self::Mcps => matches!(column, "data_cwd" | "auth_required" | "seq" | "ordinal"),
            Self::Plugins => matches!(column, "enabled" | "seq" | "ordinal"),
            Self::VaultEntries => matches!(column, "seq" | "ordinal" | "last_used_at"),
            Self::UserPreferences => matches!(column, "primary_bot_initialized"),
            Self::NotificationMutes => matches!(column, "muted"),
            Self::ApprovalExceptions => matches!(column, "enabled" | "created_at"),
            Self::LabsOverrides => matches!(column, "enabled" | "updated_seq"),
            Self::ScreenGenerations => matches!(column, "generation"),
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
    pub files_json: Option<String>,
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
        files_json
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
        plan_json,
        waiting_json,
        subagent,
        subagent_title,
        subagent_parent,
        input,
        result,
        delivered,
        tainted,
        finished_at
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

    fn json_value(&self) -> Value {
        serde_json::to_value(self).expect("projection rows serialize")
    }

    fn key(&self) -> ProjectionRowKey {
        ProjectionRowKey {
            table: ProjectionTable::BotTemplateLinks,
            parts: vec![ProjectionKey::Text(self.bot_id.clone())],
        }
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

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BotRow {
    pub bot_id: String,
    pub owner_id: String,
    pub access_json: String,
    pub manage_bots: i64,
    pub name: String,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub workspace_dir: Option<String>,
    pub computer_id: String,
    pub chat_id: String,
    pub created: i64,
    pub full_access: i64,
    pub grants_json: String,
    pub read_grants_json: String,
    pub computer_access_json: String,
    pub thinking: Option<String>,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub skills_json: String,
    pub mcps_json: String,
    pub picture_json: Option<String>,
    pub response_mode: String,
    pub starter_prompts_json: Option<String>,
}
projection_row!(
    BotRow,
    Bots,
    BotUpsert,
    [
        bot_id,
        owner_id,
        access_json,
        manage_bots,
        name,
        description,
        instructions,
        workspace_dir,
        computer_id,
        chat_id,
        created,
        full_access,
        grants_json,
        read_grants_json,
        computer_access_json,
        thinking,
        model_id,
        model_name,
        skills_json,
        mcps_json,
        picture_json,
        response_mode,
        starter_prompts_json
    ]
);

impl BotRow {
    pub fn from_view(view: &crate::state::BotView) -> Result<Self, ProjectionMaterializeError> {
        let sorted_computer_access: BTreeMap<&Id, &crate::state::ComputerAccess> =
            view.computer_access.iter().collect();
        Ok(Self {
            bot_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            access_json: encode_json(&view.access)?,
            manage_bots: i64::from(view.manage_bots),
            name: view.name.clone(),
            description: view.description.clone(),
            instructions: view.instructions.clone(),
            workspace_dir: view.workspace_dir.clone(),
            computer_id: view.computer.to_string(),
            chat_id: view.chat.to_string(),
            created: view.created.as_microseconds(),
            full_access: i64::from(view.full_access),
            grants_json: encode_json(&view.grants)?,
            read_grants_json: encode_json(&view.read_grants)?,
            computer_access_json: encode_json(&sorted_computer_access)?,
            thinking: view.thinking.as_ref().map(scalar_str).transpose()?,
            model_id: view.model.map(|id| id.to_string()),
            model_name: view.model_name.clone(),
            skills_json: encode_json(&view.skills)?,
            mcps_json: encode_json(&view.mcps)?,
            picture_json: view.picture.as_ref().map(encode_json).transpose()?,
            response_mode: scalar_str(&view.response_mode)?,
            starter_prompts_json: if view.starter_prompts.is_empty() {
                None
            } else {
                Some(encode_json(&view.starter_prompts)?)
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ComputerRow {
    pub computer_id: String,
    pub owner_id: String,
    pub kind: String,
    pub workspace: Option<String>,
    pub name: String,
    pub sharing: String,
    pub is_space: i64,
    pub ssh_json: Option<String>,
    pub execution_policy: Option<String>,
    pub screen_geometry: Option<String>,
}
projection_row!(
    ComputerRow,
    Computers,
    ComputerUpsert,
    [
        computer_id,
        owner_id,
        kind,
        workspace,
        name,
        sharing,
        is_space,
        ssh_json,
        execution_policy,
        screen_geometry
    ]
);

impl ComputerRow {
    pub fn from_view(
        view: &crate::state::ComputerView,
    ) -> Result<Self, ProjectionMaterializeError> {
        let workspace =
            matches!(view.kind.as_str(), "local" | "ssh").then(|| view.workspace.clone());
        Ok(Self {
            computer_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            kind: view.kind.clone(),
            workspace,
            name: view.name.clone(),
            sharing: scalar_str(&view.sharing)?,
            is_space: i64::from(view.space),
            ssh_json: view.ssh.as_ref().map(encode_json).transpose()?,
            execution_policy: view.execution_policy.as_ref().map(scalar_str).transpose()?,
            screen_geometry: view.screen_geometry.as_ref().map(scalar_str).transpose()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ComputerGrantRow {
    pub computer_id: String,
    pub bot_id: String,
}
projection_row!(
    ComputerGrantRow,
    ComputerGrants,
    ComputerGrantUpsert,
    [computer_id, bot_id]
);

impl ComputerGrantRow {
    pub fn from_pair(computer: Id, bot: Id) -> Self {
        Self {
            computer_id: computer.to_string(),
            bot_id: bot.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChatRow {
    pub chat_id: String,
    pub owner_id: String,
    pub bot_id: String,
    pub status: String,
    pub active_run_id: Option<String>,
    pub plan_json: Option<String>,
    pub waiting_json: Option<String>,
    pub failed: i64,
}
projection_row!(
    ChatRow,
    Chats,
    ChatUpsert,
    [
        chat_id,
        owner_id,
        bot_id,
        status,
        active_run_id,
        plan_json,
        waiting_json,
        failed
    ]
);

impl ChatRow {
    pub fn from_view(
        view: &crate::state::ChatView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            chat_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            bot_id: view.bot.to_string(),
            status: scalar_str(&view.status)?,
            active_run_id: view.active_run.map(|id| id.to_string()),
            plan_json: view.plan.as_ref().map(encode_json).transpose()?,
            waiting_json: view.waiting.as_ref().map(encode_json).transpose()?,
            failed: i64::from(failed),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupRow {
    pub group_id: String,
    pub owner_id: String,
    pub name: String,
    pub description: Option<String>,
    pub created: i64,
    pub everyone_role: Option<String>,
    pub status: String,
    pub active_runs_json: String,
    pub deleted_bots_json: String,
    pub board_id: Option<String>,
    pub canvas_json: Option<String>,
    pub failed: i64,
}
projection_row!(
    GroupRow,
    Groups,
    GroupUpsert,
    [
        group_id,
        owner_id,
        name,
        description,
        created,
        everyone_role,
        status,
        active_runs_json,
        deleted_bots_json,
        board_id,
        canvas_json,
        failed
    ]
);

impl GroupRow {
    pub fn from_view(
        view: &crate::state::GroupView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            group_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            name: view.name.clone(),
            description: view.description.clone(),
            created: view.created.as_microseconds(),
            everyone_role: view.everyone.as_ref().map(scalar_str).transpose()?,
            status: scalar_str(&view.status)?,
            active_runs_json: encode_json(&view.active_runs)?,
            deleted_bots_json: encode_json(&view.deleted_bots)?,
            board_id: view.board_id.map(|id| id.to_string()),
            canvas_json: view.canvas.as_ref().map(encode_json).transpose()?,
            failed: i64::from(failed),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupMemberRow {
    pub group_id: String,
    pub member_kind: String,
    pub member_id: String,
    pub role: String,
    pub added_by: Option<String>,
    pub subscription: Option<String>,
    pub ordinal: i64,
}
projection_row!(
    GroupMemberRow,
    GroupMembers,
    GroupMemberUpsert,
    [
        group_id,
        member_kind,
        member_id,
        role,
        added_by,
        subscription,
        ordinal
    ]
);

impl GroupMemberRow {
    pub fn from_view(
        group_id: Id,
        member: &crate::state::GroupMemberView,
        ordinal: usize,
    ) -> Result<Self, ProjectionMaterializeError> {
        let ordinal = i64::try_from(ordinal).map_err(|_| ProjectionMaterializeError::Integer {
            value: ordinal as u64,
        })?;
        let (member_kind, member_id) = match member.member {
            neha::record::GroupMemberRef::User { id } => ("user".to_owned(), id.to_string()),
            neha::record::GroupMemberRef::Bot { id } => ("bot".to_owned(), id.to_string()),
        };
        Ok(Self {
            group_id: group_id.to_string(),
            member_kind,
            member_id,
            role: scalar_str(&member.role)?,
            added_by: member.added_by.map(|id| id.to_string()),
            subscription: member.subscription.as_ref().map(scalar_str).transpose()?,
            ordinal,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoardRow {
    pub board_id: String,
    pub owner_id: String,
    pub name: String,
    pub description: Option<String>,
    pub claimants_json: String,
    pub tags_json: String,
    pub created: i64,
    pub standalone: i64,
    pub everyone_role: Option<String>,
    pub archived: i64,
    pub canvas_json: Option<String>,
    pub deleted_bots_json: String,
    pub failed: i64,
}
projection_row!(
    BoardRow,
    Boards,
    BoardUpsert,
    [
        board_id,
        owner_id,
        name,
        description,
        claimants_json,
        tags_json,
        created,
        standalone,
        everyone_role,
        archived,
        canvas_json,
        deleted_bots_json,
        failed
    ]
);

impl BoardRow {
    pub fn from_view(
        view: &crate::state::BoardView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            board_id: view.board.to_string(),
            owner_id: view.owner.to_string(),
            name: view.name.clone(),
            description: view.description.clone(),
            claimants_json: encode_json(&view.claimants)?,
            tags_json: encode_json(&view.tags)?,
            created: view.created.as_microseconds(),
            standalone: i64::from(view.standalone),
            everyone_role: view.everyone.as_ref().map(scalar_str).transpose()?,
            archived: i64::from(view.archived),
            canvas_json: view.canvas.as_ref().map(encode_json).transpose()?,
            deleted_bots_json: encode_json(&view.deleted_bots)?,
            failed: i64::from(view.standalone && failed),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoardGrantRow {
    pub board_id: String,
    pub principal_kind: String,
    pub principal_id: String,
    pub role: String,
    pub added_by: Option<String>,
    pub subscription: Option<String>,
    pub ordinal: i64,
}
projection_row!(
    BoardGrantRow,
    BoardGrants,
    BoardGrantUpsert,
    [
        board_id,
        principal_kind,
        principal_id,
        role,
        added_by,
        subscription,
        ordinal
    ]
);

impl BoardGrantRow {
    pub fn from_view(
        board_id: Id,
        grant: &crate::state::GroupMemberView,
        ordinal: usize,
    ) -> Result<Self, ProjectionMaterializeError> {
        let ordinal = i64::try_from(ordinal).map_err(|_| ProjectionMaterializeError::Integer {
            value: ordinal as u64,
        })?;
        let (principal_kind, principal_id) = match grant.member {
            neha::record::GroupMemberRef::User { id } => ("user".to_owned(), id.to_string()),
            neha::record::GroupMemberRef::Bot { id } => ("bot".to_owned(), id.to_string()),
        };
        Ok(Self {
            board_id: board_id.to_string(),
            principal_kind,
            principal_id,
            role: scalar_str(&grant.role)?,
            added_by: grant.added_by.map(|id| id.to_string()),
            subscription: grant.subscription.as_ref().map(scalar_str).transpose()?,
            ordinal,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StandingWorkRow {
    pub work_id: String,
    pub bot_id: String,
    pub conversation_id: String,
    pub creator_id: String,
    pub name: String,
    pub trigger_json: String,
    pub prompt: String,
    pub prompt_author_id: Option<String>,
    pub time_zone: String,
    pub paused: i64,
    pub done: i64,
    pub next_due: Option<i64>,
    pub failures: i64,
    pub seq: i64,
    pub trigger_generation: i64,
    pub last_failed_run_id: Option<String>,
    pub fingerprint: Option<String>,
}
projection_row!(
    StandingWorkRow,
    StandingWorks,
    StandingWorkUpsert,
    [
        work_id,
        bot_id,
        conversation_id,
        creator_id,
        name,
        trigger_json,
        prompt,
        prompt_author_id,
        time_zone,
        paused,
        done,
        next_due,
        failures,
        seq,
        trigger_generation,
        last_failed_run_id,
        fingerprint
    ]
);

impl StandingWorkRow {
    pub fn from_view(
        view: &crate::state::StandingWorkView,
    ) -> Result<Self, ProjectionMaterializeError> {
        let trigger_generation = i64::try_from(view.trigger_generation).map_err(|_| {
            ProjectionMaterializeError::Integer {
                value: view.trigger_generation,
            }
        })?;
        Ok(Self {
            work_id: view.work.to_string(),
            bot_id: view.bot.to_string(),
            conversation_id: view.conversation.to_string(),
            creator_id: view.creator.to_string(),
            name: view.name.clone(),
            trigger_json: encode_json(&view.trigger)?,
            prompt: view.prompt.clone(),
            prompt_author_id: view.prompt_author.map(|id| id.to_string()),
            time_zone: view.time_zone.clone(),
            paused: i64::from(view.paused),
            done: i64::from(view.done),
            next_due: view.next_due.map(|ts| ts.as_microseconds()),
            failures: i64::from(view.failures),
            seq: view.seq.as_i64(),
            trigger_generation,
            last_failed_run_id: view.last_failed_run.map(|id| id.to_string()),
            fingerprint: view.fingerprint.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceSettingsRow {
    pub singleton: String,
    pub default_thinking: Option<String>,
    pub review_model_id: Option<String>,
    pub welcome_bot_setting: Option<i64>,
    pub standing_work_paused: i64,
    pub allow_personal_providers_setting: Option<i64>,
    pub desktop_quotas_json: Option<String>,
    pub user_order_json: String,
    pub computer_order_json: String,
    pub group_order_json: String,
    pub updated_seq: i64,
}
projection_row!(
    SpaceSettingsRow,
    SpaceSettings,
    SpaceSettingsUpsert,
    [
        singleton,
        default_thinking,
        review_model_id,
        welcome_bot_setting,
        standing_work_paused,
        allow_personal_providers_setting,
        desktop_quotas_json,
        user_order_json,
        computer_order_json,
        group_order_json,
        updated_seq
    ]
);

impl SpaceSettingsRow {
    pub fn from_state(
        state: &crate::state::State,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            singleton: "singleton".to_owned(),
            default_thinking: state
                .default_thinking
                .as_ref()
                .map(scalar_str)
                .transpose()?,
            review_model_id: state.review_model.map(|id| id.to_string()),
            welcome_bot_setting: state.welcome_bot_setting.map(i64::from),
            standing_work_paused: i64::from(state.standing_work_paused),
            allow_personal_providers_setting: state.allow_personal_providers_setting.map(i64::from),
            desktop_quotas_json: state.desktop_quotas.as_ref().map(encode_json).transpose()?,
            user_order_json: encode_json(&state.user_order)?,
            computer_order_json: encode_json(&state.computer_order)?,
            group_order_json: encode_json(&state.group_order)?,
            updated_seq: updated_seq.as_i64(),
        })
    }

    pub fn from_dto(
        dto: &crate::entities::dto::SpaceSettingsDto,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            singleton: "singleton".to_owned(),
            default_thinking: dto.default_thinking.as_ref().map(scalar_str).transpose()?,
            review_model_id: dto.review_model.map(|id| id.to_string()),
            welcome_bot_setting: dto.welcome_bot_setting.map(i64::from),
            standing_work_paused: i64::from(dto.standing_work_paused),
            allow_personal_providers_setting: dto.allow_personal_providers_setting.map(i64::from),
            desktop_quotas_json: dto.desktop_quotas.as_ref().map(encode_json).transpose()?,
            user_order_json: encode_json(&dto.user_order)?,
            computer_order_json: encode_json(&dto.computer_order)?,
            group_order_json: encode_json(&dto.group_order)?,
            updated_seq: updated_seq.as_i64(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceUserRow {
    pub user_id: String,
    pub display_name: String,
    pub role: String,
    pub authenticator: i64,
    pub updated_seq: i64,
}
projection_row!(
    SpaceUserRow,
    SpaceUsers,
    SpaceUserUpsert,
    [user_id, display_name, role, authenticator, updated_seq]
);

impl SpaceUserRow {
    pub fn from_view(
        view: &crate::state::UserView,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: view.id.to_string(),
            display_name: view.display_name.clone(),
            role: scalar_str(&view.role)?,
            authenticator: i64::from(view.authenticator),
            updated_seq: updated_seq.as_i64(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProviderRow {
    pub provider_id: String,
    pub protocol: String,
    pub base_url: String,
    pub vendor: Option<String>,
    pub metadata_vendor: Option<String>,
    pub discovery_mode: Option<String>,
    pub owner_id: Option<String>,
    pub scope: String,
    pub name: Option<String>,
    pub enabled: Option<i64>,
}
projection_row!(
    ProviderRow,
    Providers,
    ProviderUpsert,
    [
        provider_id,
        protocol,
        base_url,
        vendor,
        metadata_vendor,
        discovery_mode,
        owner_id,
        scope,
        name,
        enabled
    ]
);

impl ProviderRow {
    pub fn from_view(
        view: &crate::state::ProviderView,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            provider_id: view.id.to_string(),
            protocol: view.protocol.clone(),
            base_url: view.base_url.clone(),
            vendor: view.vendor.clone(),
            metadata_vendor: view.metadata_vendor.clone(),
            discovery_mode: view.discovery_mode.as_ref().map(scalar_str).transpose()?,
            owner_id: view.owner.map(|id| id.to_string()),
            scope: scalar_str(&view.scope)?,
            name: view.name.clone(),
            enabled: view.enabled.map(i64::from),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelRow {
    pub model_id: String,
    pub provider_id: String,
    pub name: String,
    pub context_limit: i64,
    pub max_output: i64,
    pub reads_images: i64,
    pub thinks: i64,
    pub tools: i64,
    pub thinking_json: Option<String>,
    pub thinking_levels_json: String,
    pub source_json: Option<String>,
    pub overrides_json: Option<String>,
    pub display_name: Option<String>,
    pub status: Option<String>,
    pub release_date: Option<String>,
    pub metadata_unavailable: Option<i64>,
    pub field_sources_json: Option<String>,
    pub pricing_json: Option<String>,
    pub scope: String,
    pub is_default: i64,
}
projection_row!(
    ModelRow,
    Models,
    ModelUpsert,
    [
        model_id,
        provider_id,
        name,
        context_limit,
        max_output,
        reads_images,
        thinks,
        tools,
        thinking_json,
        thinking_levels_json,
        source_json,
        overrides_json,
        display_name,
        status,
        release_date,
        metadata_unavailable,
        field_sources_json,
        pricing_json,
        scope,
        is_default
    ]
);

impl ModelRow {
    pub fn from_view(view: &crate::state::ModelView) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            model_id: view.id.to_string(),
            provider_id: view.provider.to_string(),
            name: view.name.clone(),
            context_limit: i64::from(view.context_limit),
            max_output: i64::from(view.max_output),
            reads_images: i64::from(view.reads_images),
            thinks: i64::from(view.thinks),
            tools: i64::from(view.tools),
            thinking_json: view.thinking.as_ref().map(encode_sorted_json).transpose()?,
            thinking_levels_json: encode_sorted_json(&view.thinking_levels)?,
            source_json: view.source.as_ref().map(encode_sorted_json).transpose()?,
            overrides_json: view
                .overrides
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            display_name: view.display_name.clone(),
            status: view.status.clone(),
            release_date: view.release_date.clone(),
            metadata_unavailable: view.metadata_unavailable.map(i64::from),
            field_sources_json: view
                .field_sources
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            pricing_json: view.pricing.as_ref().map(encode_sorted_json).transpose()?,
            scope: scalar_str(&view.scope)?,
            is_default: i64::from(view.is_default),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalRuleRow {
    pub rule_id: String,
    pub bot_id: String,
    pub user_id: String,
    pub effect: String,
    pub tool: String,
    pub command_prefix: Option<String>,
    pub path_prefix: Option<String>,
    pub server_id: Option<String>,
    pub skill_id: Option<String>,
    pub script: Option<String>,
    pub screen: i64,
    pub app_computer_id: Option<String>,
    pub computer_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    ApprovalRuleRow,
    ApprovalRules,
    ApprovalRuleUpsert,
    [
        rule_id,
        bot_id,
        user_id,
        effect,
        tool,
        command_prefix,
        path_prefix,
        server_id,
        skill_id,
        script,
        screen,
        app_computer_id,
        computer_id,
        seq,
        ordinal
    ]
);

impl ApprovalRuleRow {
    pub fn from_view(
        view: &crate::state::RuleView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            rule_id: view.rule.to_string(),
            bot_id: view.bot.to_string(),
            user_id: view.user.to_string(),
            effect: scalar_str(&view.effect)?,
            tool: view.tool.clone(),
            command_prefix: view.command_prefix.clone(),
            path_prefix: view.path_prefix.clone(),
            server_id: view.server.map(|id| id.to_string()),
            skill_id: view.skill.map(|id| id.to_string()),
            script: view.script.clone(),
            screen: i64::from(view.screen),
            app_computer_id: view.app_computer.map(|id| id.to_string()),
            computer_id: view.computer.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SkillRow {
    pub skill_id: String,
    pub library: String,
    pub bot_id: Option<String>,
    pub name: String,
    pub description: String,
    pub body: String,
    pub scripts_json: String,
    pub references_json: String,
    pub assets_json: String,
    pub by_user_id: String,
    pub plugin_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    SkillRow,
    Skills,
    SkillUpsert,
    [
        skill_id,
        library,
        bot_id,
        name,
        description,
        body,
        scripts_json,
        references_json,
        assets_json,
        by_user_id,
        plugin_id,
        seq,
        ordinal
    ]
);

impl SkillRow {
    pub fn from_view(
        view: &crate::state::SkillView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            skill_id: view.id.to_string(),
            library: scalar_str(&view.library)?,
            bot_id: view.bot.map(|id| id.to_string()),
            name: view.name.clone(),
            description: view.description.clone(),
            body: view.body.clone(),
            scripts_json: if view.script_safety_history.is_empty() {
                encode_sorted_json(&view.scripts)?
            } else {
                encode_sorted_json(&serde_json::json!({
                    "scripts": view.scripts,
                    "script_safety_history": view.script_safety_history,
                }))?
            },
            references_json: encode_sorted_json(&view.references)?,
            assets_json: encode_sorted_json(&view.assets)?,
            by_user_id: view.by.to_string(),
            plugin_id: view.plugin.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct McpRow {
    pub server_id: String,
    pub name: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args_json: String,
    pub env_json: String,
    pub cwd: Option<String>,
    pub data_cwd: i64,
    pub scope: String,
    pub user_id: Option<String>,
    pub by_user_id: String,
    pub plugin_id: Option<String>,
    pub headers_json: String,
    pub oauth_client_json: Option<String>,
    pub auth_required: i64,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    McpRow,
    Mcps,
    McpUpsert,
    [
        server_id,
        name,
        url,
        command,
        args_json,
        env_json,
        cwd,
        data_cwd,
        scope,
        user_id,
        by_user_id,
        plugin_id,
        headers_json,
        oauth_client_json,
        auth_required,
        seq,
        ordinal
    ]
);

impl McpRow {
    pub fn from_view(
        view: &crate::state::McpServerView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            server_id: view.server.to_string(),
            name: view.name.clone(),
            url: view.url.clone(),
            command: view.command.clone(),
            args_json: encode_sorted_json(&view.args)?,
            env_json: encode_sorted_json(&view.env)?,
            cwd: view.cwd.clone(),
            data_cwd: i64::from(view.data_cwd),
            scope: scalar_str(&view.scope)?,
            user_id: view.user.map(|id| id.to_string()),
            by_user_id: view.by.to_string(),
            plugin_id: view.plugin.map(|id| id.to_string()),
            headers_json: encode_sorted_json(&view.headers)?,
            oauth_client_json: view
                .oauth_client
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            auth_required: i64::from(view.auth_required),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginRow {
    pub plugin_id: String,
    pub name: String,
    pub version: Option<String>,
    pub digest: String,
    pub commit_sha: Option<String>,
    pub source: String,
    pub source_identity: Option<String>,
    pub enabled: i64,
    pub servers_json: String,
    pub skills_json: String,
    pub skipped_json: String,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    PluginRow,
    Plugins,
    PluginUpsert,
    [
        plugin_id,
        name,
        version,
        digest,
        commit_sha,
        source,
        source_identity,
        enabled,
        servers_json,
        skills_json,
        skipped_json,
        seq,
        ordinal
    ]
);

impl PluginRow {
    pub fn from_view(
        view: &crate::state::PluginView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            plugin_id: view.plugin.to_string(),
            name: view.name.clone(),
            version: view.version.clone(),
            digest: view.digest.clone(),
            commit_sha: view.commit.clone(),
            source: view.source.clone(),
            source_identity: view.source_identity.clone(),
            enabled: i64::from(view.enabled),
            servers_json: if view.mcp_outgoing_drafts.is_empty() && !view.mcp_outgoing_drafts_forced
            {
                encode_sorted_json(&view.servers)?
            } else {
                encode_sorted_json(&serde_json::json!({
                    "servers": view.servers,
                    "mcp_outgoing_drafts": view.mcp_outgoing_drafts,
                    "mcp_outgoing_drafts_forced": view.mcp_outgoing_drafts_forced,
                }))?
            },
            skills_json: encode_sorted_json(&view.skills)?,
            skipped_json: encode_sorted_json(&view.skipped)?,
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VaultEntryRow {
    pub entry_id: String,
    pub owner_id: String,
    pub kind: String,
    pub name: String,
    pub label: String,
    pub hint: String,
    pub bots_json: String,
    pub template: Option<String>,
    pub schema_json: Option<String>,
    pub values_json: Option<String>,
    pub ephemeral_run_id: Option<String>,
    pub sealed_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
    pub last_used_at: Option<i64>,
    pub last_used_by_bot_id: Option<String>,
}
projection_row!(
    VaultEntryRow,
    VaultEntries,
    VaultEntryUpsert,
    [
        entry_id,
        owner_id,
        kind,
        name,
        label,
        hint,
        bots_json,
        template,
        schema_json,
        values_json,
        ephemeral_run_id,
        sealed_id,
        seq,
        ordinal,
        last_used_at,
        last_used_by_bot_id
    ]
);

impl VaultEntryRow {
    pub fn from_view(
        view: &crate::state::VaultView,
        ordinal: u32,
        last_use: Option<(neha::time::Timestamp, Id)>,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            entry_id: view.entry.to_string(),
            owner_id: view.owner.to_string(),
            kind: scalar_str(&view.kind)?,
            name: view.name.clone(),
            label: view.label.clone(),
            hint: view.hint.clone(),
            bots_json: encode_sorted_json(&view.bots)?,
            template: view.template.as_ref().map(scalar_str).transpose()?,
            schema_json: view.schema.as_ref().map(encode_sorted_json).transpose()?,
            values_json: view.values.as_ref().map(encode_sorted_json).transpose()?,
            ephemeral_run_id: view.ephemeral_run.map(|id| id.to_string()),
            sealed_id: view.sealed.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
            last_used_at: last_use.map(|(at, _)| at.as_microseconds()),
            last_used_by_bot_id: last_use.map(|(_, bot)| bot.to_string()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UserPreferenceRow {
    pub user_id: String,
    pub in_flight_mode: Option<String>,
    pub approval_mode: Option<String>,
    pub primary_bot_id: Option<String>,
    pub primary_bot_initialized: i64,
}
projection_row!(
    UserPreferenceRow,
    UserPreferences,
    UserPreferenceUpsert,
    [
        user_id,
        in_flight_mode,
        approval_mode,
        primary_bot_id,
        primary_bot_initialized
    ]
);

impl UserPreferenceRow {
    pub fn from_parts(
        user: Id,
        in_flight_mode: Option<neha::record::InFlightMode>,
        approval_mode: Option<neha::record::ApprovalMode>,
        primary_bot: Option<Id>,
        primary_bot_initialized: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            in_flight_mode: in_flight_mode.as_ref().map(scalar_str).transpose()?,
            approval_mode: approval_mode.as_ref().map(scalar_str).transpose()?,
            primary_bot_id: primary_bot.map(|id| id.to_string()),
            primary_bot_initialized: i64::from(primary_bot_initialized),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NotificationMuteRow {
    pub user_id: String,
    pub scope_json: String,
    pub muted: i64,
}
projection_row!(
    NotificationMuteRow,
    NotificationMutes,
    NotificationMuteUpsert,
    [user_id, scope_json, muted]
);

impl NotificationMuteRow {
    pub fn from_parts(
        user: Id,
        scope: neha::record::NotificationScope,
        muted: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            scope_json: encode_sorted_json(&scope)?,
            muted: i64::from(muted),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalExceptionRow {
    pub user_id: String,
    pub id: String,
    pub effect: String,
    pub text: String,
    pub enabled: i64,
    pub created_at: i64,
}
projection_row!(
    ApprovalExceptionRow,
    ApprovalExceptions,
    ApprovalExceptionUpsert,
    [user_id, id, effect, text, enabled, created_at]
);

impl ApprovalExceptionRow {
    pub fn from_view(
        user: Id,
        view: &crate::state::ApprovalExceptionView,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            id: view.id.clone(),
            effect: view.effect.as_str().to_owned(),
            text: view.text.clone(),
            enabled: i64::from(view.enabled),
            created_at: view.created_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LabsOverrideRow {
    pub scope: String,
    pub user_id: String,
    pub flag_key: String,
    pub enabled: i64,
    pub updated_seq: i64,
}
projection_row!(
    LabsOverrideRow,
    LabsOverrides,
    LabsOverrideUpsert,
    [scope, user_id, flag_key, enabled, updated_seq]
);

impl LabsOverrideRow {
    #[must_use]
    pub fn from_record(
        scope: neha::flags::LabsScope,
        user_id: Option<Id>,
        flag_key: &str,
        record: crate::state::LabsOverrideRecord,
    ) -> Self {
        Self {
            scope: match scope {
                neha::flags::LabsScope::Space => "space".to_owned(),
                neha::flags::LabsScope::User => "user".to_owned(),
            },
            user_id: user_id.map_or_else(String::new, |id| id.to_string()),
            flag_key: flag_key.to_owned(),
            enabled: i64::from(record.enabled),
            updated_seq: record.updated_seq,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FirstUseConsentRow {
    pub bot_id: String,
    pub user_id: String,
    pub computer_id: String,
}
projection_row!(
    FirstUseConsentRow,
    FirstUseConsents,
    FirstUseConsentUpsert,
    [bot_id, user_id, computer_id]
);

impl FirstUseConsentRow {
    pub fn from_triple(bot: Id, user: Id, computer: Id) -> Self {
        Self {
            bot_id: bot.to_string(),
            user_id: user.to_string(),
            computer_id: computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScriptRunConsentRow {
    pub bot_id: String,
    pub user_id: String,
    pub skill_id: String,
    pub script: String,
}
projection_row!(
    ScriptRunConsentRow,
    ScriptRunConsents,
    ScriptRunConsentUpsert,
    [bot_id, user_id, skill_id, script]
);

impl ScriptRunConsentRow {
    pub fn from_parts(bot: Id, user: Id, skill: Id, script: String) -> Self {
        Self {
            bot_id: bot.to_string(),
            user_id: user.to_string(),
            skill_id: skill.to_string(),
            script,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OwnerComputerConsentRow {
    pub owner_id: String,
    pub computer_id: String,
}
projection_row!(
    OwnerComputerConsentRow,
    OwnerComputerConsents,
    OwnerComputerConsentUpsert,
    [owner_id, computer_id]
);

impl OwnerComputerConsentRow {
    pub fn from_pair(owner: Id, computer: Id) -> Self {
        Self {
            owner_id: owner.to_string(),
            computer_id: computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScreenGenerationRow {
    pub computer_id: String,
    pub bot_key: String,
    pub generation: i64,
}
projection_row!(
    ScreenGenerationRow,
    ScreenGenerations,
    ScreenGenerationUpsert,
    [computer_id, bot_key, generation]
);

impl ScreenGenerationRow {
    pub fn from_parts(
        computer: Id,
        bot: Option<Id>,
        generation: u64,
    ) -> Result<Self, ProjectionMaterializeError> {
        let generation = i64::try_from(generation)
            .map_err(|_| ProjectionMaterializeError::Integer { value: generation })?;
        Ok(Self {
            computer_id: computer.to_string(),
            bot_key: bot.map(|id| id.to_string()).unwrap_or_default(),
            generation,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScreenMoveRow {
    pub bot_id: String,
    pub from_computer_id: String,
}
projection_row!(
    ScreenMoveRow,
    ScreenMoves,
    ScreenMoveUpsert,
    [bot_id, from_computer_id]
);

impl ScreenMoveRow {
    pub fn from_pair(bot: Id, from_computer: Id) -> Self {
        Self {
            bot_id: bot.to_string(),
            from_computer_id: from_computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActiveRunRow {
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub status: String,
    pub state_json: String,
}
projection_row!(
    ActiveRunRow,
    ActiveRuns,
    ActiveRunUpsert,
    [run_id, chat_id, bot_id, status, state_json]
);

impl ActiveRunRow {
    pub fn from_dto(
        dto: &crate::entities::dto::ActiveRunDto,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            run_id: dto.id.to_string(),
            chat_id: dto.chat.to_string(),
            bot_id: dto.bot.to_string(),
            status: scalar_str(&dto.status)?,
            state_json: encode_sorted_json(dto)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActiveRunEntryRow {
    pub run_id: String,
    pub entry_kind: String,
    pub entry_key: String,
    pub data_json: String,
}
projection_row!(
    ActiveRunEntryRow,
    ActiveRunEntries,
    ActiveRunEntryUpsert,
    [run_id, entry_kind, entry_key, data_json]
);

impl ActiveRunEntryRow {
    pub const KIND_REPLY: &'static str = "reply";
    pub const KIND_STEER: &'static str = "steer";
    pub const KIND_ANSWER: &'static str = "answer";
    pub const KIND_REPLY_SEQ: &'static str = "reply_seq";
    pub const KIND_WAIT_SKIP: &'static str = "wait_skip";
    pub const KIND_LOCAL_RUN: &'static str = "local_run";
    pub const KIND_RUN_DENIED_CALLS: &'static str = "run_denied_calls";
    pub const KIND_SCREEN_RUN: &'static str = "screen_run";
    pub const KIND_APP_CONTROL_RUN: &'static str = "app_control_run";

    /// Authoritative `entry_key` for `KIND_ANSWER` rows (`[step, call]`).
    pub fn answer_key(step: u32, call: &str) -> String {
        serde_json::to_string(&(step, call)).expect("answer key serializes")
    }

    pub fn from_payload(
        run_id: Id,
        entry_kind: &'static str,
        entry_key: String,
        value: &impl Serialize,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            run_id: run_id.to_string(),
            entry_kind: entry_kind.to_owned(),
            entry_key,
            data_json: encode_sorted_json(value)?,
        })
    }
}

/// One coalesced backend-neutral projection change.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectionMutation {
    MessageUpsert(Box<MessageRow>),
    MessageDelete(Id),
    /// Removes every message row of a Conversation a cascade removed.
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
    /// Writes a Page's public link, replacing any link the Page held before.
    PagePublicLinkUpsert(Box<PagePublicLinkProjectionRow>),
    /// Deletes a Page's public link, whatever token it holds (a Page delete
    /// cascade; the `PageDelete` statement deletes it too).
    PagePublicLinkDelete(Id),
    /// Revokes a Page's public link only while it still holds `token_hash`: a
    /// revoke that names a token an earlier enable already replaced leaves
    /// the current link alone.
    PagePublicLinkRevoke {
        page: Id,
        token_hash: String,
    },
    /// Writes a Bot's template link row (active when `token_hash` is `Some`,
    /// tombstoned when it is `None`). `preserve_published_at` keeps an active
    /// stored row's first publication time; a tombstone or missing row takes
    /// the row's own `published_at`.
    BotTemplateLinkUpsert {
        row: Box<BotTemplateLinkProjectionRow>,
        preserve_published_at: bool,
    },
    /// Revokes the stored template link in place, preserving `published_at`.
    /// A Bot with no stored row is left alone.
    BotTemplateLinkRevoke {
        bot: Id,
        revoked_at: Timestamp,
        updated_at: Timestamp,
        seq: Seq,
    },
    /// Deletes a Bot's template link row (a Bot deletion cascade).
    BotTemplateLinkDelete(Id),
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
    BotUpsert(Box<BotRow>),
    BotDelete(Id),
    ComputerUpsert(Box<ComputerRow>),
    ComputerDelete(Id),
    ComputerGrantUpsert(Box<ComputerGrantRow>),
    ComputerGrantDelete {
        computer_id: Id,
        bot_id: Id,
    },
    ChatUpsert(Box<ChatRow>),
    ChatDelete(Id),
    GroupUpsert(Box<GroupRow>),
    GroupDelete(Id),
    GroupMemberUpsert(Box<GroupMemberRow>),
    /// Deletes every `group_members` row for `group_id` before replacing or
    /// removing the parent Group.
    GroupMembersDelete {
        group_id: Id,
    },
    BoardUpsert(Box<BoardRow>),
    BoardDelete(Id),
    BoardGrantUpsert(Box<BoardGrantRow>),
    /// Deletes every `board_grants` row for `board_id` before replacing or
    /// removing the parent Board.
    BoardGrantsDelete {
        board_id: Id,
    },
    StandingWorkUpsert(Box<StandingWorkRow>),
    StandingWorkDelete(Id),
    SpaceSettingsUpsert(Box<SpaceSettingsRow>),
    SpaceUserUpsert(Box<SpaceUserRow>),
    SpaceUserDelete(Id),
    ProviderUpsert(Box<ProviderRow>),
    ProviderDelete(Id),
    ModelUpsert(Box<ModelRow>),
    ModelDelete(Id),
    ApprovalRuleUpsert(Box<ApprovalRuleRow>),
    ApprovalRuleDelete(Id),
    SkillUpsert(Box<SkillRow>),
    SkillDelete(Id),
    McpUpsert(Box<McpRow>),
    McpDelete(Id),
    PluginUpsert(Box<PluginRow>),
    PluginDelete(Id),
    VaultEntryUpsert(Box<VaultEntryRow>),
    VaultEntryDelete(Id),
    UserPreferenceUpsert(Box<UserPreferenceRow>),
    UserPreferenceDelete(Id),
    NotificationMuteUpsert(Box<NotificationMuteRow>),
    NotificationMuteDelete {
        user_id: Id,
        scope_json: String,
    },
    ApprovalExceptionUpsert(Box<ApprovalExceptionRow>),
    ApprovalExceptionDelete {
        user_id: Id,
        id: String,
    },
    LabsOverrideUpsert(Box<LabsOverrideRow>),
    LabsOverrideDelete {
        scope: neha::flags::LabsScope,
        user_id: Option<Id>,
        flag_key: String,
    },
    FirstUseConsentUpsert(Box<FirstUseConsentRow>),
    FirstUseConsentDelete {
        bot_id: Id,
        user_id: Id,
        computer_id: Id,
    },
    ScriptRunConsentUpsert(Box<ScriptRunConsentRow>),
    ScriptRunConsentDelete {
        bot_id: Id,
        user_id: Id,
        skill_id: Id,
        script: String,
    },
    OwnerComputerConsentUpsert(Box<OwnerComputerConsentRow>),
    OwnerComputerConsentDelete {
        owner_id: Id,
        computer_id: Id,
    },
    ScreenGenerationUpsert(Box<ScreenGenerationRow>),
    ScreenGenerationDelete {
        computer_id: Id,
        bot_key: String,
    },
    ScreenMoveUpsert(Box<ScreenMoveRow>),
    ScreenMoveDelete(Id),
    ActiveRunUpsert(Box<ActiveRunRow>),
    ActiveRunDelete(Id),
    /// Deletes every `active_runs` row covered by a cascade scope.
    ActiveRunScopeDelete {
        scope: RunScope,
    },
    ActiveRunEntryUpsert(Box<ActiveRunEntryRow>),
    ActiveRunEntryDelete {
        run_id: Id,
        entry_kind: &'static str,
        entry_key: String,
    },
    /// Deletes every `active_run_entries` row belonging to one finished Run.
    ActiveRunEntriesDelete {
        run_id: Id,
    },
    /// Deletes every `active_run_entries` row belonging to active Runs covered
    /// by a cascade scope (runs before `ActiveRunScopeDelete`).
    ActiveRunEntriesScopeDelete {
        scope: RunScope,
    },
}

impl ProjectionMutation {
    pub const fn is_delete(&self) -> bool {
        matches!(
            self,
            Self::MessageDelete(_)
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
                | Self::PagePublicLinkDelete(_)
                | Self::PagePublicLinkRevoke { .. }
                | Self::BotTemplateLinkDelete(_)
                | Self::CompactionDelete { .. }
                | Self::TaskDelete(_)
                | Self::TaskScopeDelete { .. }
                | Self::MemoryDelete(_)
                | Self::MemoryBotDelete { .. }
                | Self::VaultRequestDelete(_)
                | Self::VaultRequestBotDelete { .. }
                | Self::VaultRequestScopeDelete { .. }
                | Self::BotDelete(_)
                | Self::ComputerDelete(_)
                | Self::ComputerGrantDelete { .. }
                | Self::ChatDelete(_)
                | Self::GroupDelete(_)
                | Self::GroupMembersDelete { .. }
                | Self::BoardDelete(_)
                | Self::BoardGrantsDelete { .. }
                | Self::StandingWorkDelete(_)
                | Self::SpaceUserDelete(_)
                | Self::ProviderDelete(_)
                | Self::ModelDelete(_)
                | Self::ApprovalRuleDelete(_)
                | Self::SkillDelete(_)
                | Self::McpDelete(_)
                | Self::PluginDelete(_)
                | Self::VaultEntryDelete(_)
                | Self::UserPreferenceDelete(_)
                | Self::NotificationMuteDelete { .. }
                | Self::ApprovalExceptionDelete { .. }
                | Self::LabsOverrideDelete { .. }
                | Self::FirstUseConsentDelete { .. }
                | Self::ScriptRunConsentDelete { .. }
                | Self::OwnerComputerConsentDelete { .. }
                | Self::ScreenGenerationDelete { .. }
                | Self::ScreenMoveDelete(_)
                | Self::ActiveRunDelete(_)
                | Self::ActiveRunScopeDelete { .. }
                | Self::ActiveRunEntryDelete { .. }
                | Self::ActiveRunEntriesDelete { .. }
                | Self::ActiveRunEntriesScopeDelete { .. }
        )
    }

    pub fn key(&self) -> ProjectionRowKey {
        match self {
            Self::MessageUpsert(row) => row.key(),
            Self::MessageDelete(id) => ProjectionRowKey::text(ProjectionTable::Messages, *id),
            Self::MessageScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Messages,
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
            Self::PagePublicLinkUpsert(row) => row.key(),
            Self::PagePublicLinkDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::PagePublicLinks, *id)
            }
            Self::PagePublicLinkRevoke { page, .. } => ProjectionRowKey {
                table: ProjectionTable::PagePublicLinks,
                parts: vec![ProjectionKey::Text(page.to_string())],
            },
            Self::BotTemplateLinkUpsert { row, .. } => row.key(),
            Self::BotTemplateLinkRevoke { bot, .. } => {
                ProjectionRowKey::text(ProjectionTable::BotTemplateLinks, *bot)
            }
            Self::BotTemplateLinkDelete(bot) => {
                ProjectionRowKey::text(ProjectionTable::BotTemplateLinks, *bot)
            }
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
            Self::BotUpsert(row) => row.key(),
            Self::BotDelete(id) => ProjectionRowKey::text(ProjectionTable::Bots, *id),
            Self::ComputerUpsert(row) => row.key(),
            Self::ComputerDelete(id) => ProjectionRowKey::text(ProjectionTable::Computers, *id),
            Self::ComputerGrantUpsert(row) => row.key(),
            Self::ComputerGrantDelete {
                computer_id,
                bot_id,
            } => ProjectionRowKey {
                table: ProjectionTable::ComputerGrants,
                parts: vec![
                    ProjectionKey::Text(computer_id.to_string()),
                    ProjectionKey::Text(bot_id.to_string()),
                ],
            },
            Self::ChatUpsert(row) => row.key(),
            Self::ChatDelete(id) => ProjectionRowKey::text(ProjectionTable::Chats, *id),
            Self::GroupUpsert(row) => row.key(),
            Self::GroupDelete(id) => ProjectionRowKey::text(ProjectionTable::Groups, *id),
            Self::GroupMemberUpsert(row) => row.key(),
            Self::GroupMembersDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::GroupMembers,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::BoardUpsert(row) => row.key(),
            Self::BoardDelete(id) => ProjectionRowKey::text(ProjectionTable::Boards, *id),
            Self::BoardGrantUpsert(row) => row.key(),
            Self::BoardGrantsDelete { board_id } => ProjectionRowKey {
                table: ProjectionTable::BoardGrants,
                parts: vec![ProjectionKey::Reconcile(format!("board:{board_id}"))],
            },
            Self::StandingWorkUpsert(row) => row.key(),
            Self::StandingWorkDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::StandingWorks, *id)
            }
            Self::SpaceSettingsUpsert(row) => row.key(),
            Self::SpaceUserUpsert(row) => row.key(),
            Self::SpaceUserDelete(id) => ProjectionRowKey::text(ProjectionTable::SpaceUsers, *id),
            Self::ProviderUpsert(row) => row.key(),
            Self::ProviderDelete(id) => ProjectionRowKey::text(ProjectionTable::Providers, *id),
            Self::ModelUpsert(row) => row.key(),
            Self::ModelDelete(id) => ProjectionRowKey::text(ProjectionTable::Models, *id),
            Self::ApprovalRuleUpsert(row) => row.key(),
            Self::ApprovalRuleDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::ApprovalRules, *id)
            }
            Self::SkillUpsert(row) => row.key(),
            Self::SkillDelete(id) => ProjectionRowKey::text(ProjectionTable::Skills, *id),
            Self::McpUpsert(row) => row.key(),
            Self::McpDelete(id) => ProjectionRowKey::text(ProjectionTable::Mcps, *id),
            Self::PluginUpsert(row) => row.key(),
            Self::PluginDelete(id) => ProjectionRowKey::text(ProjectionTable::Plugins, *id),
            Self::VaultEntryUpsert(row) => row.key(),
            Self::VaultEntryDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::VaultEntries, *id)
            }
            Self::UserPreferenceUpsert(row) => row.key(),
            Self::UserPreferenceDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::UserPreferences, *id)
            }
            Self::NotificationMuteUpsert(row) => row.key(),
            Self::NotificationMuteDelete {
                user_id,
                scope_json,
            } => ProjectionRowKey {
                table: ProjectionTable::NotificationMutes,
                parts: vec![
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(scope_json.clone()),
                ],
            },
            Self::ApprovalExceptionUpsert(row) => row.key(),
            Self::ApprovalExceptionDelete { user_id, id } => ProjectionRowKey {
                table: ProjectionTable::ApprovalExceptions,
                parts: vec![
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(id.clone()),
                ],
            },
            Self::LabsOverrideUpsert(row) => row.key(),
            Self::LabsOverrideDelete {
                scope,
                user_id,
                flag_key,
            } => ProjectionRowKey {
                table: ProjectionTable::LabsOverrides,
                parts: vec![
                    ProjectionKey::Text(match scope {
                        neha::flags::LabsScope::Space => "space".to_owned(),
                        neha::flags::LabsScope::User => "user".to_owned(),
                    }),
                    ProjectionKey::Text(user_id.map_or_else(String::new, |id| id.to_string())),
                    ProjectionKey::Text(flag_key.clone()),
                ],
            },
            Self::FirstUseConsentUpsert(row) => row.key(),
            Self::FirstUseConsentDelete {
                bot_id,
                user_id,
                computer_id,
            } => ProjectionRowKey {
                table: ProjectionTable::FirstUseConsents,
                parts: vec![
                    ProjectionKey::Text(bot_id.to_string()),
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(computer_id.to_string()),
                ],
            },
            Self::ScriptRunConsentUpsert(row) => row.key(),
            Self::ScriptRunConsentDelete {
                bot_id,
                user_id,
                skill_id,
                script,
            } => ProjectionRowKey {
                table: ProjectionTable::ScriptRunConsents,
                parts: vec![
                    ProjectionKey::Text(bot_id.to_string()),
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(skill_id.to_string()),
                    ProjectionKey::Text(script.clone()),
                ],
            },
            Self::OwnerComputerConsentUpsert(row) => row.key(),
            Self::OwnerComputerConsentDelete {
                owner_id,
                computer_id,
            } => ProjectionRowKey {
                table: ProjectionTable::OwnerComputerConsents,
                parts: vec![
                    ProjectionKey::Text(owner_id.to_string()),
                    ProjectionKey::Text(computer_id.to_string()),
                ],
            },
            Self::ScreenGenerationUpsert(row) => row.key(),
            Self::ScreenGenerationDelete {
                computer_id,
                bot_key,
            } => ProjectionRowKey {
                table: ProjectionTable::ScreenGenerations,
                parts: vec![
                    ProjectionKey::Text(computer_id.to_string()),
                    ProjectionKey::Text(bot_key.clone()),
                ],
            },
            Self::ScreenMoveUpsert(row) => row.key(),
            Self::ScreenMoveDelete(id) => ProjectionRowKey::text(ProjectionTable::ScreenMoves, *id),
            Self::ActiveRunUpsert(row) => row.key(),
            Self::ActiveRunDelete(id) => ProjectionRowKey::text(ProjectionTable::ActiveRuns, *id),
            Self::ActiveRunScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::ActiveRuns,
                parts: vec![ProjectionKey::Reconcile(scope.key())],
            },
            Self::ActiveRunEntryUpsert(row) => row.key(),
            Self::ActiveRunEntryDelete {
                run_id,
                entry_kind,
                entry_key,
            } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![
                    ProjectionKey::Text(run_id.to_string()),
                    ProjectionKey::Text((*entry_kind).to_owned()),
                    ProjectionKey::Text(entry_key.clone()),
                ],
            },
            Self::ActiveRunEntriesDelete { run_id } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![ProjectionKey::Reconcile(format!("run:{run_id}"))],
            },
            Self::ActiveRunEntriesScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![ProjectionKey::Reconcile(format!("scope:{}", scope.key()))],
            },
        }
    }

    pub fn row(&self) -> Option<&dyn ProjectionRow> {
        match self {
            Self::MessageUpsert(row) => Some(row.as_ref()),
            Self::ThreadUpsert(row) => Some(row.as_ref()),
            Self::FileUpsert(row) => Some(row.as_ref()),
            Self::FileScopeUpsert(row) => Some(row.as_ref()),
            Self::RunUpsert(row) => Some(row.as_ref()),
            Self::ActionUpsert(row) => Some(row.as_ref()),
            Self::ApprovalUpsert(row) => Some(row.as_ref()),
            Self::QuestionUpsert(row) => Some(row.as_ref()),
            Self::PageUpsert(row) => Some(row.as_ref()),
            Self::PageVersionUpsert(row) => Some(row.as_ref()),
            Self::PagePublicLinkUpsert(row) => Some(row.as_ref()),
            Self::CompactionUpsert(row) => Some(row.as_ref()),
            Self::TaskUpsert(row) => Some(row.as_ref()),
            Self::StandingFiringUpsert(row) => Some(row.as_ref()),
            Self::GroupBotActivityUpsert(row) => Some(row.as_ref()),
            Self::MemoryUpsert(row) => Some(row.as_ref()),
            Self::VaultRequestUpsert(row) => Some(row.as_ref()),
            Self::VaultUseUpsert(row) => Some(row.as_ref()),
            Self::BotUpsert(row) => Some(row.as_ref()),
            Self::ComputerUpsert(row) => Some(row.as_ref()),
            Self::ComputerGrantUpsert(row) => Some(row.as_ref()),
            Self::ChatUpsert(row) => Some(row.as_ref()),
            Self::GroupUpsert(row) => Some(row.as_ref()),
            Self::GroupMemberUpsert(row) => Some(row.as_ref()),
            Self::BoardUpsert(row) => Some(row.as_ref()),
            Self::BoardGrantUpsert(row) => Some(row.as_ref()),
            Self::StandingWorkUpsert(row) => Some(row.as_ref()),
            Self::SpaceSettingsUpsert(row) => Some(row.as_ref()),
            Self::SpaceUserUpsert(row) => Some(row.as_ref()),
            Self::ProviderUpsert(row) => Some(row.as_ref()),
            Self::ModelUpsert(row) => Some(row.as_ref()),
            Self::ApprovalRuleUpsert(row) => Some(row.as_ref()),
            Self::SkillUpsert(row) => Some(row.as_ref()),
            Self::McpUpsert(row) => Some(row.as_ref()),
            Self::PluginUpsert(row) => Some(row.as_ref()),
            Self::VaultEntryUpsert(row) => Some(row.as_ref()),
            Self::UserPreferenceUpsert(row) => Some(row.as_ref()),
            Self::NotificationMuteUpsert(row) => Some(row.as_ref()),
            Self::ApprovalExceptionUpsert(row) => Some(row.as_ref()),
            Self::LabsOverrideUpsert(row) => Some(row.as_ref()),
            Self::FirstUseConsentUpsert(row) => Some(row.as_ref()),
            Self::ScriptRunConsentUpsert(row) => Some(row.as_ref()),
            Self::OwnerComputerConsentUpsert(row) => Some(row.as_ref()),
            Self::ScreenGenerationUpsert(row) => Some(row.as_ref()),
            Self::ScreenMoveUpsert(row) => Some(row.as_ref()),
            Self::ActiveRunUpsert(row) => Some(row.as_ref()),
            Self::ActiveRunEntryUpsert(row) => Some(row.as_ref()),
            _ => None,
        }
    }
}

pub fn encode_json(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    serde_json::to_string(value)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

fn sort_json(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, sort_json(value)))
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(sort_json).collect()),
        other => other,
    }
}

pub fn encode_sorted_json(value: &impl Serialize) -> Result<String, ProjectionMaterializeError> {
    let raw = serde_json::to_value(value)
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))?;
    serde_json::to_string(&sort_json(raw))
        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))
}

pub fn folded(value: &str) -> String {
    fold_search_text(value)
}
