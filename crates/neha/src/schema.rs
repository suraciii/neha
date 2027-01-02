//! Shared schema version, build-label, and schema-error vocabulary.
//!
//! The SQL statements and migrations belong to the SQL adapters; the version
//! a build presents and the way it names its schema are shared domain facts.

use thiserror::Error;

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 87;

/// The Control Plane Host schema version this build writes.
///
/// Defined once in the domain kernel so `neha-host` and portable Space exports
/// in `neha-space` stay single-source without coupling `neha-space` to
/// `neha-host`.
pub const HOST_SCHEMA_VERSION: i64 = 24;

/// Space schema version that introduced `cluster_nodes.compute_pool` and pool isolation.
///
/// Cluster pool routing is gated on this fixed baseline, not on
/// [`SCHEMA_VERSION`], so a later schema rollout keeps serving both pools.
pub const COMPUTE_POOLS_SPACE_SCHEMA_VERSION: i64 = 46;

/// Space schema version that introduced `events_at`, the PostgreSQL
/// `SECURITY DEFINER` batch prune/purge functions, and `meta.floor_seq`
/// pruning semantics.
///
/// The prune functions keep their `min_reader_version` guard at this fixed
/// baseline so a schema 46 reader can never encounter a pruned event stream
/// (`floor_seq > 0`) during a rolling upgrade.
pub const EVENT_RETENTION_SCHEMA_VERSION: i64 = 47;

/// Space schema version that added the `digest_watermarks` auxiliary table.
///
/// A watermark is a User's Attention Digest read position, not a fact about the
/// Space: it is written and read directly beside the record and never
/// projected from events, so the table is rebuilt by nothing and survives a
/// projection reset. Offline migration gates copying the table on this version.
pub const DIGEST_WATERMARKS_SCHEMA_VERSION: i64 = 63;

/// Space schema version that added the `p2p_peers` auxiliary table.
///
/// A paired P2P peer is an auxiliary direct-access grant written and read
/// directly beside the record, never projected from events, so replay and
/// projection resets leave the table untouched. Offline migration gates copying
/// the table on this version, and an offline restore clears it.
pub const P2P_PEERS_SCHEMA_VERSION: i64 = 64;

/// Space schema version that added the `bot_template_links` projection table
/// and the `bots.starter_prompts_json` column.
///
/// The link table is projected from the Bot template link events, while the
/// starter prompts column is additive and nullable so older Bots read as an
/// empty prompt list. Offline migration gates copying the table on this
/// version.
pub const BOT_TEMPLATE_LINKS_SCHEMA_VERSION: i64 = 65;

/// Space schema version that added the web search configuration columns and
/// the per-request web search usage counters.
///
/// `space_settings.web_search_json` and `user_preferences.web_search_json`
/// hold non-secret configuration; `runs.usage_web_search_requests` and
/// `usage_records.web_search_requests` count standalone search requests.
/// Every column is additive and nullable or defaulted so a schema 65 reader
/// keeps working during a mixed-version rollout.
pub const WEB_SEARCH_SCHEMA_VERSION: i64 = 66;

/// Space schema version that added the `computers.update_policy` column.
///
/// A Local Computer's update policy is its owner's standing choice of whether
/// the Space may update it without asking. The column is nullable and a
/// missing value reads as `Ask`, so an N-1 writer that never names it stays
/// compatible. Offline migration supplies the default for a source that
/// predates the column.
pub const COMPUTER_UPDATE_POLICY_SCHEMA_VERSION: i64 = 68;

/// Space schema version that added the `bot_usage_totals` and
/// `bot_usage_cost_totals` projection tables and the `runs.started_at` index.
///
/// The two tables hold exact `u64` usage and cost counters split into a
/// `(hi, lo)` pair with radix `1_000_000_000`, so an aggregate that saturates
/// at [`u64::MAX`] never overflows `BIGINT`. They are projected from the
/// record (`runs` and `usage_records`) and bounded 30-day reads, so a schema
/// 68 reader keeps scanning the source tables during a mixed-version rollout.
pub const BOT_USAGE_TOTALS_SCHEMA_VERSION: i64 = 69;

/// Space schema version that added the `bot_workspace_dir_reservations`
/// projection table.
///
/// The table keeps one row per reserved `(Computer, folder)` pair with the
/// folder name normalized by full Unicode lowercase, matching
/// `derive_bot_workspace_dir`, and an optional recorded owner Bot. It replaces
/// the Hot State sets and `meta.used_bot_workspace_dirs*` JSON maps, so a
/// schema 69 reader keeps its legacy meta markers during a mixed-version
/// rollout while schema 70 reads and writes the table alone.
pub const BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION: i64 = 70;

/// Space schema version that added the coding-conversation columns to
/// `background_processes`.
///
/// `agent_tool`, `agent_session_id`, and `conversation_snapshot` are additive
/// and nullable, so a schema 70 reader keeps working during a mixed-version
/// rollout: its reads and writes name the columns they know, and a missing
/// value reads as "no conversation captured yet".
pub const CODING_CONVERSATION_SCHEMA_VERSION: i64 = 71;

/// Space schema version that added the `messages.source_channel` column.
///
/// All supported online readers understand the field. A missing value in
/// historical data means no external channel delivered this Message.
pub const MESSAGE_SOURCE_CHANNEL_SCHEMA_VERSION: i64 = 72;

/// Space schema version that added the `tasks.title` and `groups.archived`
/// columns for unified Group/Board Task tracking (`Draft` state, readable Task
/// titles, and Group archival).
///
/// Both columns are additive (nullable `tasks.title`, defaulted
/// `groups.archived = 0`), so a schema 72 reader keeps working during a
/// mixed-version rollout. Writers emit `TaskState::Draft`, `TaskCreated.title`,
/// `TaskUpdated.title`/`clear_title`, and `GroupArchived` only once
/// `min_reader_version` reaches this version.
pub const UNIFIED_GROUP_TASK_SCHEMA_VERSION: i64 = 73;

/// Space schema version that added the `read_watermarks` auxiliary table.
///
/// A read watermark holds one User's persisted read position (`read_seq`) and
/// optional manual-unread flag for a Conversation or Thread (plus the User's
/// cold-start baseline row). Like `digest_watermarks`, it is written and read
/// directly beside the record and never projected from events, so replay and
/// projection resets leave it untouched. Offline migration gates copying the
/// table on this version.
pub const READ_WATERMARKS_SCHEMA_VERSION: i64 = 74;

/// Space schema version that added the `background_processes.origin_run_id`
/// column.
///
/// The column is nullable and additive so a schema 74 reader keeps its
/// explicit column lists during a rolling rollout and a legacy row reads as
/// `None` (falling back to session-filtered anchor-message lineage).
pub const BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION: i64 = 75;

/// Space schema version that added the `memory_tombstones` projection table.
///
/// A tombstone records a Memory entry a User removed: the Bot, Memory scope and
/// scope id, the acting User (empty for shared Group/Board containers), the
/// SHA-256 hex digest of the normalized match text, the original text, and the
/// removing event's sequence. Tombstones outlive the `memory.added` event that
/// carried the text, so removals still block compaction after event pruning.
/// Readers use the table once `min_reader_version` reaches this version and
/// fall back to the event log while an older Pod may still serve; offline
/// migration gates copying the table on this version.
pub const MEMORY_TOMBSTONES_SCHEMA_VERSION: i64 = 76;

/// Space schema version that materialized event-only facts into columns and a
/// table.
///
/// Five additive nullable columns keep facts that previously lived only in the
/// event log: `tasks.external_taint` (`0`/`1`/`NULL`), `tasks.origin_message_id`,
/// `runs.origin_automation_id`, `runs.queued_at`, and `runs.locale`. The
/// `run_steers` table records each `RunSteered` fact's run, message, and event
/// sequence so stopping a Run survives event pruning. The columns are nullable
/// and the table is additive, so a schema 76 reader keeps working during a
/// mixed-version rollout; new-table reads gate on this version.
pub const EVENT_FACTS_SCHEMA_VERSION: i64 = 77;

/// Space schema version that added the nullable `commands.actor_id` column.
///
/// A command receipt names the User who ran it. Writers fill the column with
/// `account.id` when they record the receipt; readers authorize an idempotent
/// replay from it and fall back to the legacy `result["user"]` marker only for
/// a pre-78 row whose column is `NULL`. The column is additive, so a schema 77
/// reader keeps working during a mixed-version rollout; SQLite backfills it at
/// open, and PostgreSQL backfills it during `--contract` and offline migration
/// (never during `--expand`, while an N-1 writer still inserts rows without it).
pub const COMMAND_ACTOR_SCHEMA_VERSION: i64 = 78;

/// Space schema version that added the nullable
/// `computer_workspace_archives.multipart_upload_id` column.
///
/// The column persists the S3 multipart upload a Workspace archive is writing
/// so a Space restart, cancellation, failure, or crash sweep can complete or
/// abort that exact upload. It is additive and nullable, so a schema 78 reader
/// keeps its explicit column lists during a mixed-version rollout; writers start
/// a multipart upload and persist this column only once `min_reader_version`
/// reaches this version, because an older writer that never names the column
/// would overwrite the archived row without knowing the pending upload.
pub const WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION: i64 = 79;

/// Space schema version that added the nullable `space_settings.limits_json`
/// column.
///
/// `limits_json` stores the Space Owner/Admin's optional concurrency overrides
/// (`max_concurrent_runs_per_bot`, `max_concurrent_subagents`,
/// `automations_concurrent`). The column is additive and nullable so a schema
/// 79 reader keeps its explicit column lists during a mixed-version rollout;
/// writers must wait for `min_reader_version` to reach this version before
/// emitting `SpaceLimitsUpdated`, because an older reader would treat that
/// Authority event as `UpgradeRequired`.
pub const SPACE_LIMITS_SCHEMA_VERSION: i64 = 80;

/// Space schema version that added `TaskState::InProgress`,
/// `TaskStateChanged.source`, and the nullable `tasks.state_reason` and
/// `tasks.state_history_json` columns.
///
/// The two columns are additive and nullable, so a schema 80 reader keeps its
/// explicit column lists during a mixed-version rollout. `TaskStateChanged`
/// carries `#[serde(deny_unknown_fields)]` and `TaskState` is a closed enum, so
/// writers keep `source` omitted and refuse `InProgress` and unbound `Blocked`
/// until `min_reader_version` reaches this version.
pub const TASK_STATUS_HONESTY_SCHEMA_VERSION: i64 = 81;

/// Space schema version that added the Local Computer application policy
/// columns.
///
/// `computers.app_grants_json` holds the owner's per-application grants and
/// `computers.require_foreground_consent` whether bringing an application to
/// the foreground asks first. Both are additive: a schema 81 reader keeps its
/// explicit column lists during a mixed-version rollout, and a missing
/// foreground policy reads as asking first. Writers must wait for
/// `min_reader_version` to reach this version before emitting
/// `ComputerAppGrantSet`, `ComputerAppGrantRevoked`, or
/// `ComputerAppForegroundPolicySet`, because an older reader would treat those
/// Authority events as `UpgradeRequired`.
pub const COMPUTER_APP_POLICY_SCHEMA_VERSION: i64 = 82;

/// Space schema version that added the `deferred_wakes` auxiliary table for
/// per-Conversation/Thread one-shot deferred self-wakes (`schedule_wake`).
///
/// The table is additive and written directly beside the record (never
/// projected from events), so a schema 82 reader ignores it during a rolling
/// rollout and offline migration gates copying the table on this version.
pub const DEFERRED_WAKES_SCHEMA_VERSION: i64 = 83;

/// Space schema version that added the Thread/Task archive columns and the
/// `ThreadArchived` event.
///
/// `threads.archived_at` is the single archive carrier; `tasks.archived_at`
/// mirrors it for a Task bound 1:1 to the Thread, and `tasks.state_changed_at`
/// records when the Task last entered a new state. The columns are additive
/// and nullable, so a schema 83 reader keeps its explicit column lists during
/// a mixed-version rollout. `ThreadArchived` carries
/// `#[serde(deny_unknown_fields)]`, so writers must wait for
/// `min_reader_version` to reach this version before emitting it.
pub const THREAD_ARCHIVE_SCHEMA_VERSION: i64 = 84;

/// Space schema version that added `RunFinished.stop_cause` and
/// `TaskState::Paused`.
///
/// `RunFinished` and `TaskStateChanged` carry `#[serde(deny_unknown_fields)]`
/// and `TaskState` is a closed enum, so a schema 84 reader cannot decode the
/// new field or state. The new values are written at event versions 2 and 3
/// and only once `min_reader_version` reaches this version, so a rolling
/// upgrade never hands them to an N-1 reader.
pub const PAUSED_TASK_SCHEMA_VERSION: i64 = 85;

/// Space schema version that added the work progress columns on Threads and
/// 1:1 Chats and the `neha.work_plan.updated` event.
///
/// `threads.plan_json`, `threads.plan_updated_at`, and
/// `threads.plan_updated_by` hold one Group or Board Thread's work progress;
/// `chats.work_plan_json` and `chats.work_plan_updated_at` hold a 1:1 Chat's
/// work progress. The columns are additive and nullable, and the event is a
/// Presentation-class event an older reader skips, so a rolling upgrade stays
/// N-1 safe.
pub const WORK_PLAN_SCHEMA_VERSION: i64 = 87;

/// Space schema version that added the nullable
/// `mcps.user_oauth_clients_json` column.
///
/// The column holds the public half of each member's personal OAuth client
/// override on a Space server, keyed by User id, as one JSON map. `NULL` reads
/// as an empty map. The column is additive and nullable, so a schema 85 reader
/// keeps its explicit column lists during a mixed-version rollout and never
/// decodes the new map; the existing `mcps.oauth_client_json` shape is
/// unchanged. Writers emit `McpOAuthClientSet`/`McpOAuthClientCleared` with
/// `user` only once `min_reader_version` reaches this version, because a
/// schema 85 reader carries `#[serde(deny_unknown_fields)]` on those events.
pub const MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION: i64 = 86;
const _: () = assert!(COMPUTE_POOLS_SPACE_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(EVENT_RETENTION_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(DIGEST_WATERMARKS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(P2P_PEERS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(BOT_TEMPLATE_LINKS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(WEB_SEARCH_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(COMPUTER_UPDATE_POLICY_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(BOT_USAGE_TOTALS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(CODING_CONVERSATION_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(MESSAGE_SOURCE_CHANNEL_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(UNIFIED_GROUP_TASK_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(READ_WATERMARKS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(MEMORY_TOMBSTONES_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(EVENT_FACTS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(COMMAND_ACTOR_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(SPACE_LIMITS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(TASK_STATUS_HONESTY_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(COMPUTER_APP_POLICY_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(DEFERRED_WAKES_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(THREAD_ARCHIVE_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(PAUSED_TASK_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION <= SCHEMA_VERSION);
const _: () = assert!(WORK_PLAN_SCHEMA_VERSION <= SCHEMA_VERSION);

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
    /// The Space's saved state cannot be trusted before advancing across a
    /// schema boundary; the operator must restore a backup.
    #[error("{0}")]
    Refused(String),
}

impl SchemaError {
    /// Returns whether this error represents a retryable PostgreSQL deadlock (`40P01`).
    #[must_use]
    pub fn is_deadlock(&self) -> bool {
        matches!(self, Self::Deadlock(_))
    }
}
