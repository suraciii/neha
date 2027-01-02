//! Backend-neutral materialization of the canonical Space tables and projections.
//!
//! Both SQLite and PostgreSQL write these owned rows atomically in the append
//! transaction alongside the bounded event stream and command receipt.
//! Canonical tables are the truth read back on open; no read-path switch lives
//! here.

pub mod manifest;
pub mod mutate;

pub use manifest::HOT_STATE_MANIFEST_VERSION;
pub use manifest::MARKER_RETIREMENT_SCHEMA_VERSION;
pub use manifest::MIN_COMPATIBLE_MANIFEST_VERSION;
pub use manifest::ProjectionTrust;
pub use manifest::manifest_version_compatible;
pub use manifest::projection_markers_retired;
pub use manifest::{
    HotProjectionRows, HydratedProjectionTrust, MAX_AUTHORITY_KIND_VERSION, ProjectionMetadata,
    StoredActiveRunChildrenRow, StoredVaultRunGrantRow,
};
pub use mutate::ProjectionBase;
pub use mutate::{ProjectionMaterializeError, ProjectionPlanner};

use crate::state::ChatView;
use neha::id::Id;
use neha::record::{Event, EventData, EventKind};
use neha::search::fold_search_text;
use neha::seq::Seq;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use thiserror::Error;

/// A scalar stored in a portable TEXT/BIGINT/INTEGER projection column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionValue {
    Text(String),
    Integer(i64),
    Null,
    NullInteger,
}

/// Converts one typed projection column directly to its portable scalar.
///
/// Rows implement [`ProjectionRow::values`] and [`ProjectionRow::key`] through
/// this trait, so binding a row never builds an intermediate JSON tree.
pub(crate) trait ToProjectionValue {
    fn to_projection_value(&self) -> ProjectionValue;
}

impl ToProjectionValue for String {
    fn to_projection_value(&self) -> ProjectionValue {
        ProjectionValue::Text(self.clone())
    }
}

impl ToProjectionValue for Option<String> {
    fn to_projection_value(&self) -> ProjectionValue {
        match self {
            Some(value) => ProjectionValue::Text(value.clone()),
            None => ProjectionValue::Null,
        }
    }
}

impl ToProjectionValue for i64 {
    fn to_projection_value(&self) -> ProjectionValue {
        ProjectionValue::Integer(*self)
    }
}

impl ToProjectionValue for Option<i64> {
    fn to_projection_value(&self) -> ProjectionValue {
        match self {
            Some(value) => ProjectionValue::Integer(*value),
            None => ProjectionValue::NullInteger,
        }
    }
}

fn projection_key(value: ProjectionValue) -> ProjectionKey {
    match value {
        ProjectionValue::Text(value) => ProjectionKey::Text(value),
        ProjectionValue::Integer(value) => ProjectionKey::Integer(value),
        ProjectionValue::Null | ProjectionValue::NullInteger => {
            panic!("projection primary keys are not nullable")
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
    AutomationFirings,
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
    Automations,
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
    BotUsageTotals,
    BotUsageCostTotals,
    BotWorkspaceDirReservations,
    MemoryTombstones,
    RunSteers,
}

impl ProjectionTable {
    pub const ALL: [Self; 53] = [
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
        Self::AutomationFirings,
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
        Self::Automations,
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
        Self::BotUsageTotals,
        Self::BotUsageCostTotals,
        Self::BotWorkspaceDirReservations,
        Self::MemoryTombstones,
        Self::RunSteers,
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
            Self::AutomationFirings => "standing_firings",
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
            Self::Automations => "standing_works",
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
            Self::BotUsageTotals => "bot_usage_totals",
            Self::BotUsageCostTotals => "bot_usage_cost_totals",
            Self::BotWorkspaceDirReservations => "bot_workspace_dir_reservations",
            Self::MemoryTombstones => "memory_tombstones",
            Self::RunSteers => "run_steers",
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
    /// A database missing a table its schema version requires is corrupt or
    /// unverified, never a fresh Space. The offline migrator exempts the
    /// additive tables a trusted N-1/N-2 SQLite source predates.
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
            Self::AutomationFirings => &["work_id", "scheduled_at"],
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
            Self::Automations => &["work_id"],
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
            Self::BotUsageTotals => &["bot_id"],
            Self::BotUsageCostTotals => &["acting_user_id", "bot_id"],
            Self::BotWorkspaceDirReservations => &["computer_id", "folder_name"],
            Self::MemoryTombstones => &[
                "bot_id",
                "scope",
                "scope_id",
                "acting_user_id",
                "match_hash",
            ],
            Self::RunSteers => &["run_id", "message_id"],
        }
    }

    pub fn is_integer_column(self, column: &str) -> bool {
        match self {
            Self::Messages => matches!(column, "at" | "seq" | "all_bots" | "compacted"),
            Self::Threads => matches!(
                column,
                "created"
                    | "created_seq"
                    | "reply_count"
                    | "last_activity"
                    | "last_activity_seq"
                    | "archived_at"
                    | "plan_updated_at"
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
                    | "usage_web_search_requests"
                    | "delivered"
                    | "tainted"
                    | "finished_at"
                    | "queued_at"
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
            Self::Tasks => matches!(
                column,
                "created" | "changed_seq" | "external_taint" | "archived_at" | "state_changed_at"
            ),
            Self::AutomationFirings => matches!(column, "scheduled_at" | "fired_at" | "seq"),
            Self::GroupBotActivity => matches!(column, "last_seq"),
            Self::Memories => matches!(column, "author_bot" | "at" | "seq" | "superseded"),
            Self::MemoryTombstones => matches!(column, "removed_seq"),
            Self::RunSteers => matches!(column, "seq"),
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
            Self::Computers => matches!(column, "is_space" | "require_foreground_consent"),
            Self::Chats => matches!(column, "failed" | "work_plan_updated_at"),
            Self::Groups => matches!(column, "created" | "failed" | "archived"),
            Self::GroupMembers | Self::BoardGrants => matches!(column, "ordinal"),
            Self::Boards => matches!(column, "created" | "standalone" | "archived" | "failed"),
            Self::Automations => matches!(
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
            Self::BotUsageTotals => matches!(
                column,
                "since_started_at"
                    | "uncached_input_hi"
                    | "uncached_input_lo"
                    | "cache_read_hi"
                    | "cache_read_lo"
                    | "cache_write_hi"
                    | "cache_write_lo"
                    | "output_hi"
                    | "output_lo"
                    | "reasoning_hi"
                    | "reasoning_lo"
                    | "web_search_requests_hi"
                    | "web_search_requests_lo"
            ),
            Self::BotUsageCostTotals => matches!(
                column,
                "total_cost_hi" | "total_cost_lo" | "cache_savings_hi" | "cache_savings_lo"
            ),
            Self::BotWorkspaceDirReservations => false,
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
    fn key(&self) -> ProjectionRowKey;
    fn mutation(&self) -> ProjectionMutation;
    fn values(&self) -> Vec<ProjectionValue>;
}

/// Resolves one row field for a macro column entry. An entry may name a field
/// differently from its SQL column (`tainted as taint_code`); the column list
/// still carries the SQL name.
macro_rules! projection_field_value {
    ($row:expr, $column:ident) => {
        $crate::projection::ToProjectionValue::to_projection_value(&$row.$column)
    };
    ($row:expr, $column:ident as $field:ident) => {
        $crate::projection::ToProjectionValue::to_projection_value(&$row.$field)
    };
}

macro_rules! projection_row {
    ($row:ident, $table:ident, $variant:ident, [$($column:ident $(as $field:ident)?),+ $(,)?]) => {
        impl ProjectionRow for $row {
            fn table(&self) -> ProjectionTable { ProjectionTable::$table }
            fn columns(&self) -> &'static [&'static str] { &[$(stringify!($column)),+] }
            fn key(&self) -> ProjectionRowKey {
                ProjectionRowKey {
                    table: ProjectionTable::$table,
                    parts: ProjectionTable::$table.primary_key().iter().map(|column| {
                        let value = match *column {
                            $(stringify!($column) => projection_field_value!(self, $column $(as $field)?),)+
                            _ => panic!("primary key column"),
                        };
                        $crate::projection::projection_key(value)
                    }).collect(),
                }
            }

            fn values(&self) -> Vec<ProjectionValue> {
                vec![$(projection_field_value!(self, $column $(as $field)?)),+]
            }

            fn mutation(&self) -> ProjectionMutation {
                ProjectionMutation::$variant(Box::new(self.clone()))
            }
        }
    };
}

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

// Declared below `projection_row!` so both row modules inherit the macro.
mod cold_rows;
mod hot_rows;
mod memory_tombstones;
mod mutation;
#[cfg(test)]
mod tests;

pub use cold_rows::{
    ActionRow, ApprovalRow, AutomationFiringRow, BotTemplateLinkProjectionRow, CompactionRow,
    FileRow, FileScopeRow, GroupBotActivityRow, MemoryRow, MemoryTombstoneRow, MessageRow,
    PagePublicLinkProjectionRow, PageRow, PageVersionRow, QuestionRow, RunRow, RunSteerRow,
    TaskRow, ThreadRow, VaultRequestRow, VaultUseRow,
};
pub use hot_rows::{
    ActiveRunEntryRow, ActiveRunRow, ApprovalExceptionRow, ApprovalRuleRow, AutomationRow,
    BoardGrantRow, BoardRow, BotRow, ChatRow, ComputerGrantRow, ComputerRow, FirstUseConsentRow,
    GroupMemberRow, GroupRow, LabsOverrideRow, McpRow, ModelRow, NotificationMuteRow,
    OwnerComputerConsentRow, PluginRow, ProviderRow, ScreenGenerationRow, ScreenMoveRow,
    ScriptRunConsentRow, SkillRow, SpaceSettingsRow, SpaceUserRow, UserPreferenceRow,
    VaultEntryRow,
};
pub use memory_tombstones::MemoryTombstoneBackfill;
pub use mutation::ProjectionMutation;
