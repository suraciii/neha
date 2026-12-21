//! Shared schema version, build-label, and schema-error vocabulary.
//!
//! The SQL statements and migrations belong to the SQL adapters; the version
//! a build presents and the way it names its schema are shared domain facts.

use thiserror::Error;

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 63;

/// Schema version that introduced the `background_processes` wakeup projection.
///
/// Online background-process persistence is gated on this fixed baseline, not
/// on [`SCHEMA_VERSION`]: a rolling upgrade between newer schema baselines can
/// still share the wakeup projection an N-1 schema 44 reader understands.
pub const BACKGROUND_PROCESSES_SCHEMA_VERSION: i64 = 44;

/// Schema version that introduced `computer_workspace_archives` and archive wakeups.
///
/// Online archive persistence is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`]: a schema 45 reader already preserves archive wakeups,
/// so an expanded 45/45 target stays safe during the v45 to v46 rollout.
pub const WORKSPACE_ARCHIVES_SCHEMA_VERSION: i64 = 45;

/// Space schema version that introduced `cluster_nodes.compute_pool` and pool isolation.
///
/// Cluster pool routing is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`], so a later schema rollout keeps serving both pools.
pub const COMPUTE_POOLS_SPACE_SCHEMA_VERSION: i64 = 46;

/// Space schema version that introduced `events_at`, the PostgreSQL
/// `SECURITY DEFINER` batch prune/purge functions, and `meta.floor_seq`
/// pruning semantics.
///
/// Event retention pruning is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`], so an N-1 schema 46 reader can never encounter a
/// pruned event stream (`floor_seq > 0`) during a rolling upgrade.
pub const EVENT_RETENTION_SCHEMA_VERSION: i64 = 47;

/// Space schema version that introduced `commands.created_at` and its
/// `commands_created_at` index for bounded command-receipt TTL pruning.
///
/// Command receipt TTL cleanup is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`], so an N-1 schema 47 pod never has fresh `created_at = 0`
/// receipts swept prematurely during a rolling upgrade.
pub const COMMAND_TTL_SCHEMA_VERSION: i64 = 48;

/// Space schema version that promoted `run_actions` (formerly `proj_run_actions`,
/// with `screenshot_generation`) to the authoritative action store, added
/// `messages.bot_id` (Phase A retirement of `proj_message_cursors`), and
/// added `standing_firings_admitted`.
///
/// Stopping legacy `actions_json` writes and cutting message-cursor reads
/// over to `messages.bot_id` were gated on this fixed baseline during v48->v49
/// rolling upgrades.
pub const RUN_ACTIONS_SOT_SCHEMA_VERSION: i64 = 49;

/// Space schema version that added the canonical `memories`, `vault_requests`,
/// and `vault_uses` tables plus `tasks` secondary indexes and removed
/// `tasks`, `approvals`, `page_acls`, `memories`, `vault_requests`, and
/// `vault_uses` from cold hydration and hot resident state.
///
/// Stopping dual-writes of `memory`, `vault_request`, and `vault_use` into
/// `space_entities` is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`], so N-1 schema 49 pods keep reading fresh entity rows
/// throughout a rolling upgrade.
pub const LARGE_COLLECTIONS_SOT_SCHEMA_VERSION: i64 = 50;

/// Space schema version that promoted Batch 1 core runtime entities (`bots`,
/// `computers`, `computer_grants`, `chats`, `groups`, `group_members`,
/// `boards`, `board_grants`, `standing_works`) to canonical tables and retired
/// `proj_message_cursors` (Phase B).
///
/// Stopping dual-writes of `bot`, `computer`, `computer_grant`, `chat`,
/// `group`, `board`, and `standing_work` into `space_entities` is gated on
/// this fixed baseline, not on [`SCHEMA_VERSION`], so N-1 schema 50 pods keep
/// reading fresh entity rows throughout a rolling upgrade.
pub const CORE_ENTITIES_SOT_SCHEMA_VERSION: i64 = 51;

/// Space schema version that promoted all remaining configuration, security,
/// preference, consent, screen-state, and active-run execution entities out of
/// `space_entities` into 18 canonical tables plus `questions` columns
/// (`space_settings`, `space_users`, `providers`, `models`, `approval_rules`,
/// `skills`, `mcps`, `plugins`, `vault_entries`, `user_preferences`,
/// `notification_mutes`, `first_use_consents`, `script_run_consents`,
/// `owner_computer_consents`, `screen_generations`, `screen_moves`,
/// `active_runs`, `active_run_entries`).
///
/// Stopping dual-writes of these remaining entity kinds into `space_entities`
/// is gated on this fixed baseline, not on [`SCHEMA_VERSION`], so N-1 schema
/// 51 pods keep reading fresh entity rows throughout a rolling upgrade. Once
/// contracted at `52/52`, `space_entities` receives zero live writes or reads.
pub const CONFIG_ENTITIES_SOT_SCHEMA_VERSION: i64 = 52;

/// Space schema version that retired the legacy `space_entities` KV table,
/// dropping it in-place on SQLite upgrades and during PostgreSQL `--contract`
/// (while preserving it on `--expand` for N-1 schema 52 rolling readers).
pub const SPACE_ENTITIES_RETIRED_SCHEMA_VERSION: i64 = 53;

/// Space schema version that physically renamed the 14 legacy `proj_*` tables
/// (plus SQLite `messages_fts`) to their canonical entity/fact names and
/// dropped the retired `runs.actions_json` column.
pub const PROJ_TABLES_RENAMED_SCHEMA_VERSION: i64 = 54;

/// Space schema version that added the `page_public_links` projection table.
///
/// The table is projected from `neha.page.public_link_enabled` and
/// `neha.page.public_link_revoked` alone. Both kinds are Authority events no
/// older reader accepts, so a record written before this version holds none
/// and an upgraded Space starts with the correct empty table.
pub const PAGE_PUBLIC_LINKS_SCHEMA_VERSION: i64 = 56;

/// Space schema version that persists `runs.finished_at`, installs the three
/// Bot/handoff/FileScope lookup indexes (`messages_bot_chat`,
/// `messages_handoff_chat`, `file_scopes_author_chat`), and drops the
/// `neha.migration_resume` GUC bypass from `neha_purge_space_events*` after
/// contract.
pub const RUN_FINISHED_AT_SCHEMA_VERSION: i64 = 57;
/// Space schema version that added the `library_pins` auxiliary table.
///
/// A pin is a User's Library preference, not a fact about the Space: it is
/// written and read directly beside the record and never projected from
/// events, so the table is rebuilt by nothing and survives a projection reset.
pub const LIBRARY_PINS_SCHEMA_VERSION: i64 = 58;

/// Space schema version that added the `approval_exceptions` projection table.
///
/// The table is projected from `neha.approval_exception.added`,
/// `neha.approval_exception.removed`, and `neha.approval_exception.toggled`.
/// All three are Presentation events an older reader skips, so a record written
/// before this version holds none and an upgraded Space starts with the empty
/// table and the built-in payment exception on by default.
pub const APPROVAL_EXCEPTIONS_SCHEMA_VERSION: i64 = 59;

/// Space schema version that added the `labs_overrides` projection table.
///
/// The table is projected from `neha.labs.set`. It is a Presentation event an
/// older reader skips, so a record written before this version holds none and
/// an upgraded Space starts with the empty table.
pub const LABS_OVERRIDES_SCHEMA_VERSION: i64 = 60;

/// Space schema version that added the three independent channel/locale
/// auxiliary tables (`channel_delivered_cards`, `channel_missed_notices`, and
/// `user_locales`).
///
/// All three are written and read directly beside the record (never projected
/// from events), so replay and projection resets leave them untouched.
pub const CHANNEL_AUX_AND_LOCALE_SCHEMA_VERSION: i64 = 61;

/// Space schema version that added the `runs_active_bot_chat` partial index
/// for per-`(bot, chat)` Main lane scheduling and queue-place reads.
pub const RUNS_ACTIVE_BOT_CHAT_SCHEMA_VERSION: i64 = 62;

/// Space schema version that added the `digest_watermarks` auxiliary table.
///
/// A watermark is a User's Attention Digest read position, not a fact about the
/// Space: it is written and read directly beside the record and never
/// projected from events, so the table is rebuilt by nothing and survives a
/// projection reset.
pub const DIGEST_WATERMARKS_SCHEMA_VERSION: i64 = 63;
const _: () = assert!(BACKGROUND_PROCESSES_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(WORKSPACE_ARCHIVES_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(COMPUTE_POOLS_SPACE_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(EVENT_RETENTION_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(COMMAND_TTL_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(RUN_ACTIONS_SOT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(LARGE_COLLECTIONS_SOT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(CORE_ENTITIES_SOT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(CONFIG_ENTITIES_SOT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(SPACE_ENTITIES_RETIRED_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(PROJ_TABLES_RENAMED_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(PAGE_PUBLIC_LINKS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(RUN_FINISHED_AT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(LIBRARY_PINS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(APPROVAL_EXCEPTIONS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(LABS_OVERRIDES_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(CHANNEL_AUX_AND_LOCALE_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(RUNS_ACTIVE_BOT_CHAT_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(DIGEST_WATERMARKS_SCHEMA_VERSION <= SCHEMA_VERSION);

/// Returns the PostgreSQL schema version this process presents during a
/// mixed-version rollout. Production builds always present [`SCHEMA_VERSION`].
/// The test-only override lets the chaos suite exercise an N-1 reader without
/// maintaining a second binary.
#[must_use]
pub fn build_schema_version() -> i64 {
    #[cfg(feature = "test-support")]
    if let Ok(value) = std::env::var("NEHA_TEST_SCHEMA_BUILD_VERSION")
        && let Ok(version) = value.trim().parse::<i64>()
        && (1..=SCHEMA_VERSION).contains(&version)
    {
        return version;
    }
    SCHEMA_VERSION
}

/// Returns the build label stored in `cluster_nodes.app_version`.
#[must_use]
pub fn schema_build_label() -> String {
    format!(
        "{}-schema{}",
        env!("CARGO_PKG_VERSION"),
        build_schema_version()
    )
}

/// Extracts the schema version from a `cluster_nodes.app_version` build label
/// formatted by [`schema_build_label`] (`"<pkg>-schema<N>"`).
#[must_use]
pub fn parse_schema_build_label(label: &str) -> Option<i64> {
    let (prefix, suffix) = label.rsplit_once("-schema")?;
    if prefix.is_empty() || suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<i64>().ok().filter(|&v| v > 0)
}

/// The database schema cannot be created.
#[derive(Debug, Error)]
pub enum SchemaError {
    /// Accounts whose names differ only in case block the upgrade that keeps
    /// one account per name. The value names them.
    #[error(
        "these accounts share a name in different ASCII cases: {0}; the database is left as it was and this build will not open it"
    )]
    CaseTwins(String),
    /// The database backend failed.
    #[error("database error: {0}")]
    Database(String),
    /// A PostgreSQL deadlock (`40P01`) interrupted a schema operation.
    #[error("database deadlock: {0}")]
    Deadlock(String),
    /// The database is newer than this build.
    #[error("schema version {found} is newer than {supported}")]
    TooNew {
        /// The version found.
        found: i64,
        /// The version supported.
        supported: i64,
    },
    /// The record declares a reader newer than this build.
    #[error("minimum reader version {found} is newer than {supported}")]
    ReaderTooNew {
        /// The minimum reader version found.
        found: i64,
        /// The reader version supported by this build.
        supported: i64,
    },
    /// The stored minimum reader version is not an integer.
    #[error("min_reader_version is not an integer")]
    InvalidMinReaderVersion,
}

impl SchemaError {
    /// Returns whether this error represents a retryable PostgreSQL deadlock (`40P01`).
    #[must_use]
    pub fn is_deadlock(&self) -> bool {
        matches!(self, Self::Deadlock(_))
    }
}
