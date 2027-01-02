//! The Space database schema.
//!
//! One SQLite database holds the record and the Space's secret-adjacent
//! tables. A home keeps it at a fixed name; the schema version lives inside
//! the database and is upgraded in place.
//!
//! The fresh baseline is the schema 69 layout folded into one canonical DDL
//! list. The additive schema 70 through 87 rollout objects upgrade an existing
//! database; anything older than the oldest supported baseline (schema 69) is
//! refused instead of half-upgraded.

use std::collections::{BTreeMap, BTreeSet};

use neha::seq::Seq;
use sqlx::{Connection, SqliteConnection};

use crate::db::DbExec;

pub use neha::schema::{
    BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION, BOT_TEMPLATE_LINKS_SCHEMA_VERSION,
    BOT_USAGE_TOTALS_SCHEMA_VERSION, BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION,
    CODING_CONVERSATION_SCHEMA_VERSION, COMMAND_ACTOR_SCHEMA_VERSION,
    COMPUTE_POOLS_SPACE_SCHEMA_VERSION, COMPUTER_APP_POLICY_SCHEMA_VERSION,
    COMPUTER_UPDATE_POLICY_SCHEMA_VERSION, DEFERRED_WAKES_SCHEMA_VERSION,
    DIGEST_WATERMARKS_SCHEMA_VERSION, EVENT_FACTS_SCHEMA_VERSION, EVENT_RETENTION_SCHEMA_VERSION,
    MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION, MEMORY_TOMBSTONES_SCHEMA_VERSION,
    P2P_PEERS_SCHEMA_VERSION, READ_WATERMARKS_SCHEMA_VERSION, SCHEMA_VERSION,
    SPACE_LIMITS_SCHEMA_VERSION, SchemaError, TASK_STATUS_HONESTY_SCHEMA_VERSION,
    THREAD_ARCHIVE_SCHEMA_VERSION, WORK_PLAN_SCHEMA_VERSION,
    WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION, build_schema_version, parse_schema_build_label,
    schema_build_label,
};

pub use neha_sql::db::schema_database;

/// The dead Space-local identity tables retired by schema 39.
///
/// SQLite drops them in the schema 39 migration; PostgreSQL keeps them across
/// `--expand` for rolling N-1 compatibility and drops them during `--contract`.
pub const RETIRED_V39_TABLES: [&str; 7] = [
    "tokens",
    "sessions",
    "device_logins",
    "invitations",
    "invitation_notices",
    "authenticators",
    "passkeys",
];

/// The 14 legacy `proj_*` table names mapped to their canonical schema 54 names.
///
/// Kept as the single authoritative mapping for PostgreSQL zero-downtime
/// `--expand`/`--contract` mirror bridges and offline schema 53 -> 54
/// migration; the SQLite baseline no longer renames in place.
pub const V54_TABLE_RENAMES: [(&str, &str); 14] = [
    ("proj_messages", "messages"),
    ("proj_threads", "threads"),
    ("proj_files", "files"),
    ("proj_file_scopes", "file_scopes"),
    ("proj_runs", "runs"),
    ("proj_run_actions", "run_actions"),
    ("proj_approvals", "approvals"),
    ("proj_questions", "questions"),
    ("proj_pages", "pages"),
    ("proj_page_versions", "page_versions"),
    ("proj_compactions", "compactions"),
    ("proj_tasks", "tasks"),
    ("proj_standing_firings", "standing_firings"),
    ("proj_group_bot_activity", "group_bot_activity"),
];

/// The business tables added by the additive schema 37 expansion (excluding
/// `space_entities`, retired in schema 53, and using canonical schema 54 names).
///
/// SQLite adds the `messages_fts` virtual table separately. Its shadow
/// tables are implementation details and are not Space business tables.
pub const V37_TABLES: [&str; 13] = [
    "messages",
    "threads",
    "files",
    "runs",
    "run_actions",
    "approvals",
    "questions",
    "pages",
    "page_versions",
    "compactions",
    "tasks",
    "standing_firings",
    "group_bot_activity",
];

/// The auxiliary tables added by the additive schema 38 expansion.
///
/// These tables are not projections: replay rebuilds neither reasoning text,
/// Run metadata, immutable usage billing records, nor quota configuration.
pub const V38_TABLES: [&str; 5] = [
    "run_reasoning",
    "run_metadata",
    "usage_records",
    "space_quota_policy",
    "space_member_quotas",
];

/// The auxiliary tables added by the additive schema 40 expansion.
///
/// `compute_usage_records` is not a projection: replay never rebuilds the
/// immutable Hosted Compute billing ledger, and ending a Run or a Computer
/// keeps its rows.
pub const V40_TABLES: [&str; 1] = ["compute_usage_records"];

/// The auxiliary tables added by the additive schema 42 expansion.
///
/// `channel_connections` holds one external chat connection per
/// `(user_id, channel_kind)`; `channel_run_origins` maps a Run back to the
/// connection that started it so a reply can reach the external account;
/// `channel_inbound_messages` records the external message ids this Space
/// already routed; `channel_approval_tags` keeps the final Approval tag
/// assignment across a restart. They are not projections: replay rebuilds none, and
/// deleting a connection deletes its origin and inbound rows explicitly.
pub const V42_TABLES: [&str; 4] = [
    "channel_approval_tags",
    "channel_connections",
    "channel_inbound_messages",
    "channel_run_origins",
];

/// The auxiliary tables added by the additive schema 44 expansion.
///
/// `background_processes` is the durable metadata of a Bot's background
/// process that outlives its Run. It carries no ciphertext: the launch secrets
/// keep living in `space_secrets` under the same master key. The table is not a
/// projection, so replay never rebuilds it and ending a process deletes its row
/// explicitly.
pub const V44_TABLES: [&str; 1] = ["background_processes"];

/// The auxiliary table added by the additive schema 45 expansion.
///
/// `computer_workspace_archives` is the durable archive ledger of one Hosted
/// Computer's Workspace: its archive state, when the Computer was last awake,
/// when its last Bot was removed, the archive generation, and the verified S3
/// object metadata. It is not a projection, so replay never rebuilds it, and
/// it is not part of the Event Record. The table carries no ciphertext and no
/// archive bytes; the object lives in the deployment's File store.
pub const V45_TABLES: [&str; 1] = ["computer_workspace_archives"];

/// The canonical entity/fact tables promoted out of `space_entities` in schema 50.
pub const V50_TABLES: [&str; 3] = ["memories", "vault_requests", "vault_uses"];

/// The canonical core runtime entity tables promoted out of `space_entities` in schema 51.
pub const V51_TABLES: [&str; 9] = [
    "bots",
    "computers",
    "computer_grants",
    "chats",
    "groups",
    "group_members",
    "boards",
    "board_grants",
    "standing_works",
];

/// The canonical config, security, preference, consent, screen, and active-run
/// tables promoted out of `space_entities` in schema 52.
pub const V52_TABLES: [&str; 18] = [
    "space_settings",
    "space_users",
    "providers",
    "models",
    "approval_rules",
    "skills",
    "mcps",
    "plugins",
    "vault_entries",
    "user_preferences",
    "notification_mutes",
    "first_use_consents",
    "script_run_consents",
    "owner_computer_consents",
    "screen_generations",
    "screen_moves",
    "active_runs",
    "active_run_entries",
];

/// The clean projection table added by the additive schema 56 expansion.
///
/// `page_public_links` holds the active public link of every Page whose owner
/// enabled one: the digest of the token it carries and the event that enabled
/// it. It is projected from `neha.page.public_link_enabled` and
/// `neha.page.public_link_revoked` alone, so replay rebuilds it identically.
pub const V56_TABLES: [&str; 1] = ["page_public_links"];

/// The auxiliary table added by the additive schema 58 expansion.
///
/// `library_pins` holds each User's pinned Files and Pages per Library scope.
/// It is a preference written and read directly, never an event projection:
/// replay and projection resets leave it untouched.
pub const V58_TABLES: [&str; 1] = ["library_pins"];

/// The clean projection table added by the additive schema 59 expansion.
///
/// `approval_exceptions` holds each User's per-user exception rules for the
/// approval prompt: one row per rule with its effect, human-readable text, and
/// enabled bit. It is projected from the schema 59 ApprovalException events
/// alone, so replay rebuilds it identically. It is a standard rowid table so
/// the offline migrator can page it.
pub const V59_TABLES: [&str; 1] = ["approval_exceptions"];

/// The clean projection table added by the additive schema 60 expansion.
///
/// `labs_overrides` holds per-User and Space-wide experimental (`Labs`) feature
/// flag overrides. It is projected from `neha.labs.set` events alone, so replay
/// rebuilds it identically. It is a standard rowid table so the offline migrator
/// can page it.
pub const V60_TABLES: [&str; 1] = ["labs_overrides"];

/// The three independent auxiliary tables added by the additive schema 61
/// expansion.
///
/// `channel_delivered_cards` persists delivered waiting cards and optional
/// Telegram `external_message_id` mappings across restarts and Cluster
/// passivations; `channel_missed_notices` holds a bounded digest of WeChat
/// notices skipped while the 24-hour window was closed; `user_locales` holds
/// each User's synced UI locale (`en-US` / `zh-CN`). None is projected from
/// events, so replay and projection resets leave them untouched. All three are
/// standard rowid tables so the offline migrator can page them.
pub const V61_TABLES: [&str; 3] = [
    "channel_delivered_cards",
    "channel_missed_notices",
    "user_locales",
];
/// The auxiliary table added by the additive schema 63 expansion.
///
/// `digest_watermarks` holds each User's Attention Digest read position: the
/// record cursor and wall time they last marked every recent Board Task result
/// seen. It is a preference written and read directly, never an event
/// projection: replay and projection resets leave it untouched.
pub const V63_TABLES: [&str; 1] = ["digest_watermarks"];
/// The auxiliary table added by the additive schema 64 expansion.
///
/// `p2p_peers` holds the paired direct-access P2P peer endpoints of the
/// Space: the base64url endpoint identifier, its Client or Computer kind, the
/// owning User, any bound session or Computer, the device name, and the
/// creation and revocation instants. It is written and read directly, never an
/// event projection: replay and projection resets leave it untouched, and a
/// restored backup clears every row.
pub const V64_TABLES: [&str; 1] = ["p2p_peers"];
/// The projection table added by the additive schema 65 expansion.
///
/// `bot_template_links` holds each Bot's current public template link: the
/// published snapshot's token digest, when it was published and updated, an
/// optional revocation tombstone, and the event sequence. It is projected
/// from the Bot template link events, so replay rebuilds it identically, and
/// it is a standard rowid table so the offline migrator can page it.
pub const V65_TABLES: [&str; 1] = ["bot_template_links"];
/// The two projection tables added by the additive schema 69 expansion.
///
/// `bot_usage_totals` holds one row per Bot with the exact all-time usage
/// counters split into `(hi, lo)` `BIGINT` pairs at radix `1_000_000_000`, and
/// the first instant a Run with a recorded start ran; `bot_usage_cost_totals`
/// holds one row per `(acting User, Bot)` with the exact billed cost and cache
/// savings pairs. Both are projected from the record (`runs`, `usage_records`),
/// so replay and a projection rebuild recreate them identically. PostgreSQL
/// prefixes each table with `space_id`; SQLite keys the rows without it.
pub const V69_TABLES: [&str; 2] = ["bot_usage_totals", "bot_usage_cost_totals"];
/// The projection table added by the additive schema 70 expansion.
///
/// `bot_workspace_dir_reservations` holds one row per reserved
/// `(Computer, folder)` pair: the folder name normalized by full Unicode
/// lowercase (matching `derive_bot_workspace_dir`) and the optional Bot that
/// last reserved it (`NULL` for a legacy tombstone with no recorded owner).
/// It is projected from the Bot and Computer events, so replay and a
/// projection rebuild recreate it identically. PostgreSQL prefixes the table
/// with `space_id`; SQLite keys the rows without it.
pub const V70_TABLES: [&str; 1] = ["bot_workspace_dir_reservations"];
/// The auxiliary table added by the additive schema 74 expansion.
///
/// `read_watermarks` holds each User's persisted read position (`read_seq`)
/// and optional manual-unread marker for a Conversation or Thread (plus the
/// User's cold-start baseline row). Like `digest_watermarks`, it is written
/// and read directly beside the record, never projected from events: replay
/// and projection resets leave it untouched.
pub const V74_TABLES: [&str; 1] = ["read_watermarks"];
/// The projection table added by the additive schema 76 expansion.
///
/// `memory_tombstones` holds one row per Memory entry a User removed: the Bot,
/// Memory scope and scope id, the acting User (empty for shared Group/Board
/// containers), the SHA-256 hex digest of the normalized match text, the
/// original text, and the removing event's sequence. It is projected from the
/// Memory and permanent-deletion events, so replay and a projection rebuild
/// recreate it identically. PostgreSQL prefixes the table with `space_id`;
/// SQLite keys the rows without it.
pub const V76_TABLES: [&str; 1] = ["memory_tombstones"];
/// The projection table added by the additive schema 77 expansion.
///
/// `run_steers` holds one row per `RunSteered` fact a User recorded: the Run,
/// the steering Message, and the steering event's sequence. It is projected
/// from the record so replay and a projection rebuild recreate it identically.
/// PostgreSQL prefixes the table with `space_id`; SQLite keys the rows without
/// it.
pub const V77_TABLES: [&str; 1] = ["run_steers"];
/// The auxiliary table added by the additive schema 83 expansion.
///
/// `deferred_wakes` holds at most one per-`(bot, chat, thread)` one-shot
/// deferred self-wake slot (`schedule_wake`) plus its `consecutive_wakes`
/// counter. Like `background_processes` and `read_watermarks`, it is written
/// and read directly beside the record, never projected from events.
pub const V83_TABLES: [&str; 1] = ["deferred_wakes"];
/// Tables the current schema's additive expansions create and the former
/// current-schema repair path used to recreate.
///
/// `ProjectionTable::ALL` covers the projected tables (their absence is checked
/// by `missing_core`), and this list is the single authority for the remaining
/// auxiliary tables that a current schema-67 open must find: a missing one is
/// corruption, not a rebuildable projection, and the open path refuses it
/// before trust or manifest signing. `approval_exceptions` and
/// `labs_overrides` are projected tables too, but they are listed here as well
/// because the old ensure path recreated them with `IF NOT EXISTS`; listing
/// them makes a current-schema `migrate`/`verify_current_reader` fail early
/// with the same clear error. Core schema-1 record and credential tables are
/// intentionally not listed, because restoring a backup tolerates their
/// absence while invalidating credentials.
pub const REQUIRED_AUXILIARY_TABLES: [&str; 22] = [
    "approval_exceptions",
    "background_processes",
    "channel_approval_tags",
    "channel_connections",
    "channel_delivered_cards",
    "channel_inbound_messages",
    "channel_missed_notices",
    "channel_run_origins",
    "compute_usage_records",
    "computer_workspace_archives",
    "deferred_wakes",
    "digest_watermarks",
    "labs_overrides",
    "library_pins",
    "p2p_peers",
    "read_watermarks",
    "run_metadata",
    "run_reasoning",
    "space_member_quotas",
    "space_quota_policy",
    "usage_records",
    "user_locales",
];

/// Required columns the old `ensure_v37_columns` repair path added or
/// recreated in place, plus the columns of the schema 58-66 auxiliary and
/// preference tables. An entry is only checked when its table is present, so a
/// missing projection table stays a projection-layer failure.
pub const REQUIRED_AUXILIARY_COLUMNS: &[(&str, &[&str])] = &[
    (
        "runs",
        &[
            "subagent",
            "subagent_title",
            "subagent_parent",
            "input",
            "result",
            "delivered",
            "standing_command",
            "standing_interval",
            "standing_generation",
            "standing_manual",
            "tainted",
            "finished_at",
            "usage_web_search_requests",
            "origin_automation_id",
            "queued_at",
            "locale",
        ],
    ),
    ("space_settings", &["web_search_json", "limits_json"]),
    ("user_preferences", &["web_search_json"]),
    ("usage_records", &["web_search_requests"]),
    ("run_actions", &["computer_id", "screenshot_generation"]),
    ("standing_firings", &["seq"]),
    (
        "messages",
        &["automation_json", "bot_id", "files_json", "source_channel"],
    ),
    (
        "questions",
        &[
            "call_index",
            "answer_app_context_seq",
            "answer_app_context_json",
        ],
    ),
    ("commands", &["created_at", "actor_id"]),
    (
        "library_pins",
        &["user_id", "scope_id", "item_kind", "item_id", "pinned_at"],
    ),
    (
        "approval_exceptions",
        &["user_id", "id", "effect", "text", "enabled", "created_at"],
    ),
    (
        "labs_overrides",
        &["scope", "user_id", "flag_key", "enabled", "updated_seq"],
    ),
    (
        "channel_delivered_cards",
        &[
            "connection_id",
            "card_kind",
            "card_id",
            "chat_id",
            "external_message_id",
            "created_at",
        ],
    ),
    (
        "channel_missed_notices",
        &["id", "connection_id", "kind", "summary", "created_at"],
    ),
    ("user_locales", &["user_id", "locale", "updated_at"]),
    ("digest_watermarks", &["user_id", "seen_seq", "seen_at"]),
    (
        "deferred_wakes",
        &[
            "bot_id",
            "chat_id",
            "thread_key",
            "thread_id",
            "acting_user_id",
            "origin_run_id",
            "origin_message_id",
            "origin_automation_id",
            "origin_attended",
            "externally_tainted",
            "reason",
            "due_at",
            "consecutive_wakes",
            "status",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "p2p_peers",
        &[
            "peer_endpoint_id",
            "kind",
            "owner_user_id",
            "session_id",
            "computer_id",
            "device_name",
            "created_at",
            "revoked_at",
        ],
    ),
    ("bots", &["starter_prompts_json"]),
    (
        "computers",
        &[
            "update_policy",
            "app_grants_json",
            "require_foreground_consent",
        ],
    ),
    ("computer_workspace_archives", &["multipart_upload_id"]),
    (
        "background_processes",
        &[
            "origin_run_id",
            "externally_tainted",
            "agent_tool",
            "agent_session_id",
            "conversation_snapshot",
        ],
    ),
    (
        "tasks",
        &[
            "title",
            "external_taint",
            "origin_message_id",
            "state_reason",
            "state_history_json",
            "archived_at",
            "state_changed_at",
        ],
    ),
    (
        "threads",
        &[
            "archived_at",
            "plan_json",
            "plan_updated_at",
            "plan_updated_by",
        ],
    ),
    (
        "chats",
        &[
            "plan_json",
            "waiting_json",
            "failed",
            "work_plan_json",
            "work_plan_updated_at",
        ],
    ),
    ("groups", &["archived"]),
    ("mcps", &["user_oauth_clients_json"]),
    (
        "read_watermarks",
        &[
            "user_id",
            "conversation_id",
            "thread_id",
            "read_seq",
            "manual_unread",
            "updated_at",
        ],
    ),
];

/// Every static index in the folded schema 65 baseline plus the additive
/// schema 67 lookup indexes, paired with its owning table.
///
/// The old `ensure_v37_columns` repair path recreated all of these, so a
/// current schema-67 open must fail closed when any is missing. An index is
/// only required when its owner table is present, so a missing projection
/// table stays a projection-layer failure instead of being masked by its
/// cascaded indexes.
pub const REQUIRED_AUXILIARY_INDEXES: &[(&str, &str)] = &[
    ("accounts_name_lower", "accounts"),
    ("active_runs_bot", "active_runs"),
    ("active_runs_chat", "active_runs"),
    ("approval_rules_bot_user", "approval_rules"),
    ("approval_rules_ordinal", "approval_rules"),
    ("approvals_bot", "approvals"),
    ("approvals_chat_seq", "approvals"),
    ("approvals_pending", "approvals"),
    ("approvals_run", "approvals"),
    ("background_processes_chat", "background_processes"),
    ("background_processes_owner", "background_processes"),
    ("background_processes_owner_key", "background_processes"),
    ("deferred_wakes_due", "deferred_wakes"),
    ("deferred_wakes_chat", "deferred_wakes"),
    ("board_grants_board_ordinal", "board_grants"),
    ("board_grants_principal", "board_grants"),
    ("boards_owner", "boards"),
    ("bot_template_links_token", "bot_template_links"),
    ("bots_computer", "bots"),
    ("bots_owner", "bots"),
    ("channel_approval_tags_tag", "channel_approval_tags"),
    ("channel_connections_user_kind", "channel_connections"),
    ("channel_delivered_cards_card", "channel_delivered_cards"),
    (
        "channel_missed_notices_conn_created",
        "channel_missed_notices",
    ),
    ("chats_bot", "chats"),
    ("chats_owner_bot", "chats"),
    ("commands_created_at", "commands"),
    ("compactions_bot", "compactions"),
    ("compactions_chat_bot", "compactions"),
    ("compute_usage_created", "compute_usage_records"),
    ("compute_usage_idempotency", "compute_usage_records"),
    ("compute_usage_month_owner", "compute_usage_records"),
    ("compute_usage_owner_created", "compute_usage_records"),
    ("compute_usage_unsynced_deployment", "compute_usage_records"),
    ("computer_codes_unclaimed_code", "computer_codes"),
    ("computer_grants_bot", "computer_grants"),
    ("computers_owner", "computers"),
    ("events_at", "events"),
    ("events_kind_seq", "events"),
    ("file_scopes_author_chat", "file_scopes"),
    ("file_scopes_file", "file_scopes"),
    ("files_author_seq", "files"),
    ("files_chat_seq", "files"),
    ("files_sha256", "files"),
    ("group_bot_activity_bot_group", "group_bot_activity"),
    ("group_bot_activity_bot_seq", "group_bot_activity"),
    ("group_members_group_ordinal", "group_members"),
    ("group_members_member", "group_members"),
    ("groups_owner", "groups"),
    ("idx_channel_connections_poll", "channel_connections"),
    (
        "idx_channel_inbound_messages_created",
        "channel_inbound_messages",
    ),
    ("idx_channel_run_origins_connection", "channel_run_origins"),
    ("library_pins_item", "library_pins"),
    ("library_pins_scope", "library_pins"),
    ("mcps_ordinal", "mcps"),
    ("memories_bot_active_seq", "memories"),
    ("memories_bot_seq", "memories"),
    ("memory_tombstones_scope_seq", "memory_tombstones"),
    ("messages_bot_chat", "messages"),
    ("messages_chat_file_seq", "messages"),
    ("messages_chat_seq", "messages"),
    ("messages_chat_thread_seq", "messages"),
    ("messages_handoff_chat", "messages"),
    ("messages_run_seq", "messages"),
    ("models_provider", "models"),
    ("p2p_peers_computer", "p2p_peers"),
    ("p2p_peers_owner", "p2p_peers"),
    ("p2p_peers_session", "p2p_peers"),
    ("page_public_links_token", "page_public_links"),
    ("page_versions_page_seq", "page_versions"),
    ("pages_bot_updated", "pages"),
    ("pages_chat_updated", "pages"),
    ("pages_owner_updated", "pages"),
    ("plugins_ordinal", "plugins"),
    ("questions_chat_seq", "questions"),
    ("questions_pending", "questions"),
    ("questions_run", "questions"),
    ("run_actions_run_action", "run_actions"),
    ("run_actions_run_step_seq", "run_actions"),
    ("run_steers_seq", "run_steers"),
    ("runs_active_bot", "runs"),
    ("runs_active_bot_chat", "runs"),
    ("runs_active_subagent", "runs"),
    ("runs_bot_started", "runs"),
    ("runs_chat_seq", "runs"),
    ("runs_chat_thread_seq", "runs"),
    ("runs_history", "runs"),
    ("runs_pending_delivery", "runs"),
    ("runs_queued_at", "runs"),
    ("runs_seq_desc", "runs"),
    ("runs_standing_active", "runs"),
    ("runs_standing_baseline", "runs"),
    ("runs_standing_quiet", "runs"),
    ("runs_status_started", "runs"),
    ("runs_started_at", "runs"),
    ("runs_subagent_history", "runs"),
    ("runs_subagent_parent", "runs"),
    ("runs_subagent_thread", "runs"),
    ("skills_bot", "skills"),
    ("skills_ordinal", "skills"),
    ("standing_firings_admitted", "standing_firings"),
    ("standing_firings_run", "standing_firings"),
    ("standing_firings_work_fired", "standing_firings"),
    ("standing_works_bot", "standing_works"),
    ("standing_works_conversation", "standing_works"),
    ("standing_works_next_due", "standing_works"),
    ("tasks_active_run", "tasks"),
    ("tasks_group_archived", "tasks"),
    ("tasks_assignee", "tasks"),
    ("tasks_bound", "tasks"),
    ("tasks_group_ready", "tasks"),
    ("tasks_group_state_changed", "tasks"),
    ("tasks_group_thread", "tasks"),
    ("tasks_owner_changed", "tasks"),
    ("threads_group_activity", "threads"),
    ("threads_group_archived_activity", "threads"),
    ("threads_group_status_activity", "threads"),
    ("usage_records_bot_created", "usage_records"),
    ("usage_records_idempotency", "usage_records"),
    ("usage_records_month_user_scope", "usage_records"),
    ("usage_records_run", "usage_records"),
    ("usage_records_scope_created", "usage_records"),
    ("usage_records_unsynced_deployment", "usage_records"),
    ("usage_records_user_created", "usage_records"),
    ("vault_entries_ordinal", "vault_entries"),
    ("vault_entries_owner", "vault_entries"),
    ("vault_requests_acting_chat_seq", "vault_requests"),
    ("vault_requests_bot", "vault_requests"),
    ("vault_requests_chat", "vault_requests"),
    ("vault_requests_pending", "vault_requests"),
    ("vault_requests_run_call", "vault_requests"),
    ("vault_uses_computer", "vault_uses"),
];
/// The projection table added by the additive schema 38 expansion.
///
/// `file_scopes` keys a File by `(chat_id, file_id)`, so a cold read can
/// restore the exact FileView one Conversation holds. The legacy `files`
/// keeps its single row per File ID for the download path.
/// The former `proj_message_cursors` table was retired in schema 51 (Phase B).
pub const V38_PROJECTION_TABLES: [&str; 1] = ["file_scopes"];

/// The oldest Space SQLite schema the current build upgrades in place
/// (fixed Required Upgrade Stop rather than a sliding `SCHEMA_VERSION - 2`).
const OLDEST_SUPPORTED_SCHEMA_VERSION: i64 = 69;

const _: () = assert!(OLDEST_SUPPORTED_SCHEMA_VERSION <= SCHEMA_VERSION);

/// The single fresh baseline: the complete schema 69 layout, in creation order.
///
/// The schema 62 `runs_active_bot_chat` index, the schema 63
/// `digest_watermarks` preference table, the schema 64 `p2p_peers` auxiliary
/// table, the schema 65 `bot_template_links` projection table and
/// `bots.starter_prompts_json` column, the schema 66 web-search columns, and
/// the schema 67 lookup indexes are folded in here, together with the schema 68
/// `computers.update_policy` column and the schema 69 usage-total tables and
/// `runs.started_at` index. The additive schema 70 reservation table and
/// schema 71 coding-conversation columns are applied after this baseline, so a
/// version-0 database reaches the current schema through the same upgrade path
/// as a schema 69/70 database.
const BASELINE_V69_STATEMENTS: &[&str] = &[
    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE events (seq INTEGER PRIMARY KEY, kind TEXT NOT NULL, class TEXT NOT NULL, version INTEGER NOT NULL, at INTEGER NOT NULL, author TEXT NOT NULL, acting TEXT, command TEXT, data TEXT NOT NULL)",
    "CREATE TABLE commands (command_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, first_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL, result TEXT, created_at INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE accounts (id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, is_admin INTEGER NOT NULL, created_at INTEGER NOT NULL, role TEXT NOT NULL DEFAULT 'member')",
    "CREATE TABLE computer_codes (device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, machine TEXT NOT NULL, workspace TEXT NOT NULL, owner TEXT, computer TEXT, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, tries INTEGER NOT NULL, source TEXT NOT NULL DEFAULT '')",
    "CREATE TABLE computer_tokens (token_hash BLOB PRIMARY KEY, computer_id TEXT NOT NULL, created_at INTEGER NOT NULL, finalized INTEGER NOT NULL DEFAULT 1)",
    "CREATE TABLE computer_tickets (ticket_hash BLOB PRIMARY KEY, owner BLOB NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)",
    "CREATE TABLE run_continuations (        run TEXT NOT NULL, step INTEGER NOT NULL, protocol TEXT NOT NULL,         provider TEXT NOT NULL, model TEXT NOT NULL, state TEXT NOT NULL,         PRIMARY KEY (run, step))",
    "CREATE UNIQUE INDEX computer_codes_unclaimed_code ON computer_codes(code_hash) WHERE owner IS NULL",
    "CREATE TABLE vault_values (entry TEXT PRIMARY KEY, owner TEXT NOT NULL, sealed TEXT NOT NULL, ciphertext BLOB NOT NULL)",
    "CREATE TABLE account_identities (account_id TEXT PRIMARY KEY, issuer TEXT NOT NULL, subject TEXT NOT NULL, created_at INTEGER NOT NULL, UNIQUE(issuer, subject))",
    "CREATE TABLE push_subscriptions (endpoint TEXT PRIMARY KEY, account_id TEXT NOT NULL, session_id TEXT, p256dh TEXT NOT NULL, auth TEXT NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE TABLE space_secrets (name TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, updated_at INTEGER NOT NULL)",
    "CREATE TABLE space_master_keys (space_id TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, created_at INTEGER NOT NULL, kek_version INTEGER NOT NULL DEFAULT 1 CHECK(kek_version = 1))",
    "CREATE TABLE messages (message_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, run_id TEXT, author TEXT NOT NULL, acting_id TEXT, text TEXT NOT NULL, text_folded TEXT NOT NULL, file_id TEXT, card_json TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, reply_to_id TEXT, handoff_json TEXT, runs_json TEXT NOT NULL, mentions_json TEXT NOT NULL, all_bots INTEGER NOT NULL, compacted INTEGER NOT NULL, compacted_summary TEXT, automation_json TEXT, bot_id TEXT, files_json TEXT, PRIMARY KEY (message_id))",
    "CREATE INDEX messages_chat_seq ON messages(chat_id, seq DESC)",
    "CREATE INDEX messages_chat_thread_seq ON messages(chat_id, thread_id, seq DESC)",
    "CREATE INDEX messages_run_seq ON messages(run_id, seq)",
    "CREATE TABLE threads (thread_id TEXT NOT NULL, group_id TEXT NOT NULL, author TEXT NOT NULL, preview TEXT NOT NULL, card_kind TEXT, file_id TEXT, created BIGINT NOT NULL, created_seq BIGINT NOT NULL, reply_count INTEGER NOT NULL, latest_json TEXT, participants_json TEXT NOT NULL, last_activity BIGINT NOT NULL, last_activity_seq BIGINT NOT NULL, last_run_status TEXT NOT NULL, PRIMARY KEY (thread_id))",
    "CREATE INDEX threads_group_activity ON threads(group_id, last_activity_seq DESC)",
    "CREATE INDEX threads_group_status_activity ON threads(group_id, last_run_status, last_activity_seq DESC)",
    "CREATE TABLE files (file_id TEXT NOT NULL, chat_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY (file_id))",
    "CREATE INDEX files_chat_seq ON files(chat_id, seq DESC)",
    "CREATE INDEX files_author_seq ON files(author, seq DESC)",
    "CREATE INDEX files_sha256 ON files(sha256)",
    "CREATE TABLE runs (run_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, command_id TEXT NOT NULL, message_id TEXT NOT NULL, origin TEXT NOT NULL, quiet INTEGER NOT NULL, standing_work_id TEXT, standing_scheduled_at BIGINT, status TEXT NOT NULL, started_at BIGINT, standing_command TEXT, standing_interval BIGINT, standing_generation BIGINT, standing_manual INTEGER NOT NULL DEFAULT 0, started_seq BIGINT, seq BIGINT NOT NULL, usage_seq BIGINT NOT NULL, reply_id TEXT, error TEXT, approval_id TEXT, vault_request_id TEXT, question_id TEXT, cwd TEXT, cwd_writable INTEGER NOT NULL, computer_id TEXT, access_json TEXT, usage_uncached_input BIGINT NOT NULL, usage_cache_read BIGINT NOT NULL, usage_cache_write BIGINT NOT NULL, usage_output BIGINT NOT NULL, usage_reasoning BIGINT NOT NULL, steps_json TEXT NOT NULL, plan_json TEXT NOT NULL, waiting_json TEXT, subagent TEXT, subagent_title TEXT, subagent_parent TEXT, input TEXT, result TEXT, delivered INTEGER NOT NULL DEFAULT 0, tainted INTEGER, finished_at BIGINT, usage_web_search_requests BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (run_id))",
    "CREATE INDEX runs_bot_started ON runs(bot_id, started_at)",
    "CREATE INDEX runs_chat_seq ON runs(chat_id, seq DESC)",
    "CREATE INDEX runs_status_started ON runs(status, started_at)",
    "CREATE TABLE run_actions (action_id TEXT NOT NULL, run_id TEXT NOT NULL, step INTEGER NOT NULL, seq BIGINT NOT NULL, tool TEXT NOT NULL, arguments_json TEXT NOT NULL, server_id TEXT, computer_id TEXT, skill_id TEXT, script TEXT, script_sha256 TEXT, finished INTEGER NOT NULL, status TEXT NOT NULL, output TEXT NOT NULL, shell_json TEXT, truncated INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL, error TEXT, image_sha256 TEXT, screenshot_generation BIGINT, PRIMARY KEY (action_id))",
    "CREATE INDEX run_actions_run_step_seq ON run_actions(run_id, step, seq)",
    "CREATE INDEX run_actions_run_action ON run_actions(run_id, action_id)",
    "CREATE TABLE approvals (approval_id TEXT NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, action_id TEXT NOT NULL, tool TEXT NOT NULL, summary TEXT NOT NULL, reason TEXT NOT NULL, decided INTEGER, expired INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, handoff INTEGER NOT NULL, card_json TEXT NOT NULL, PRIMARY KEY (approval_id))",
    "CREATE INDEX approvals_chat_seq ON approvals(chat_id, seq DESC)",
    "CREATE INDEX approvals_pending ON approvals(chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
    "CREATE TABLE questions (question_id TEXT NOT NULL, message_id TEXT, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, call TEXT NOT NULL, input_json TEXT NOT NULL, decision_json TEXT, answer_id TEXT, expired INTEGER NOT NULL, closed INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, call_index INTEGER NOT NULL DEFAULT 0, answer_app_context_seq BIGINT, answer_app_context_json TEXT, PRIMARY KEY (question_id))",
    "CREATE INDEX questions_chat_seq ON questions(chat_id, seq DESC)",
    "CREATE INDEX questions_pending ON questions(chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    "CREATE INDEX questions_run ON questions(run_id)",
    "CREATE TABLE pages (page_id TEXT NOT NULL, chat_id TEXT NOT NULL, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, title TEXT NOT NULL, access TEXT NOT NULL, read_only INTEGER NOT NULL, current_version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, created BIGINT NOT NULL, updated BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY (page_id))",
    "CREATE INDEX pages_owner_updated ON pages(owner_id, updated DESC)",
    "CREATE INDEX pages_bot_updated ON pages(bot_id, updated DESC)",
    "CREATE INDEX pages_chat_updated ON pages(chat_id, updated DESC)",
    "CREATE TABLE page_versions (page_id TEXT NOT NULL, version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY (page_id, version))",
    "CREATE INDEX page_versions_page_seq ON page_versions(page_id, seq DESC)",
    "CREATE TABLE compactions (chat_id TEXT NOT NULL, thread_id TEXT, thread_key TEXT NOT NULL, bot_id TEXT NOT NULL, up_to_seq BIGINT NOT NULL, summary TEXT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY (chat_id, thread_key, bot_id))",
    "CREATE INDEX compactions_chat_bot ON compactions(chat_id, bot_id)",
    "CREATE TABLE tasks (task_id TEXT NOT NULL, group_id TEXT NOT NULL, root_message_id TEXT NOT NULL, thread_id TEXT NOT NULL, owner_id TEXT NOT NULL, assignee_id TEXT, state TEXT NOT NULL, active_run_id TEXT, claimed_by_id TEXT, created BIGINT NOT NULL, changed_seq BIGINT NOT NULL, tags_json TEXT NOT NULL, needs_json TEXT NOT NULL, PRIMARY KEY (task_id))",
    "CREATE INDEX tasks_group_state_changed ON tasks(group_id, state, changed_seq DESC)",
    "CREATE INDEX tasks_active_run ON tasks(active_run_id)",
    "CREATE INDEX tasks_owner_changed ON tasks(owner_id, changed_seq DESC)",
    "CREATE TABLE standing_firings (work_id TEXT NOT NULL, scheduled_at BIGINT NOT NULL, fired_at BIGINT NOT NULL, seq BIGINT, outcome_json TEXT NOT NULL, run_id TEXT, run_status TEXT, run_error TEXT, PRIMARY KEY (work_id, scheduled_at))",
    "CREATE INDEX standing_firings_run ON standing_firings(run_id)",
    "CREATE INDEX standing_firings_work_fired ON standing_firings(work_id, fired_at DESC)",
    "CREATE TABLE group_bot_activity (group_id TEXT NOT NULL, bot_id TEXT NOT NULL, last_message_id TEXT NOT NULL, last_seq BIGINT NOT NULL, PRIMARY KEY (group_id, bot_id))",
    "CREATE INDEX group_bot_activity_bot_group ON group_bot_activity(bot_id, group_id)",
    "CREATE INDEX group_bot_activity_bot_seq ON group_bot_activity(bot_id, last_seq DESC)",
    "CREATE VIRTUAL TABLE messages_fts USING fts5(message_id UNINDEXED, chat_id UNINDEXED, text_folded, tokenize = 'trigram case_sensitive 1')",
    "CREATE TABLE run_reasoning (run TEXT NOT NULL, step INTEGER NOT NULL, text TEXT, preview TEXT NOT NULL, text_bytes INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL DEFAULT 0, redacted INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (run, step))",
    "CREATE TABLE run_metadata (run TEXT NOT NULL, model_name TEXT NOT NULL, thinking_level TEXT, PRIMARY KEY (run))",
    "CREATE TABLE file_scopes (chat_id TEXT NOT NULL, file_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY (chat_id, file_id))",
    "CREATE INDEX file_scopes_file ON file_scopes(file_id)",
    "CREATE TABLE usage_records (id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL, acting_user_id TEXT NOT NULL, bot_id TEXT, bot_name TEXT, run_id TEXT, call_kind TEXT NOT NULL, provider_scope TEXT NOT NULL, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL, model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, pricing_status TEXT NOT NULL, deployment_synced INTEGER NOT NULL DEFAULT 1, web_search_requests BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (id))",
    "CREATE UNIQUE INDEX usage_records_idempotency ON usage_records(idempotency_key)",
    "CREATE INDEX usage_records_month_user_scope ON usage_records(month_key, acting_user_id, provider_scope)",
    "CREATE INDEX usage_records_user_created ON usage_records(acting_user_id, created_at DESC)",
    "CREATE INDEX usage_records_scope_created ON usage_records(provider_scope, created_at DESC)",
    "CREATE INDEX usage_records_run ON usage_records(run_id)",
    "CREATE INDEX usage_records_unsynced_deployment ON usage_records(created_at ASC) WHERE provider_scope = 'deployment' AND deployment_synced = 0",
    "CREATE TABLE space_quota_policy (policy_key TEXT NOT NULL, default_monthly_limit_micro_usd BIGINT, default_deployment_model TEXT, updated_at BIGINT NOT NULL, updated_by TEXT, PRIMARY KEY (policy_key))",
    "CREATE TABLE space_member_quotas (user_id TEXT NOT NULL, mode TEXT NOT NULL, monthly_limit_micro_usd BIGINT, updated_at BIGINT NOT NULL, updated_by TEXT NOT NULL, PRIMARY KEY (user_id))",
    "CREATE TABLE compute_usage_records (id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL, owner_user_id TEXT NOT NULL, computer_id TEXT NOT NULL, computer_name TEXT NOT NULL, is_default INTEGER NOT NULL DEFAULT 0, session_id TEXT NOT NULL, slice_index INTEGER NOT NULL, duration_seconds INTEGER NOT NULL, billing_scope TEXT NOT NULL, rate_micro_usd_per_hour INTEGER NOT NULL, cost_micro_usd INTEGER NOT NULL, deployment_synced INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (id))",
    "CREATE UNIQUE INDEX compute_usage_idempotency ON compute_usage_records(idempotency_key)",
    "CREATE INDEX compute_usage_month_owner ON compute_usage_records(month_key, owner_user_id)",
    "CREATE INDEX compute_usage_owner_created ON compute_usage_records(owner_user_id, created_at DESC)",
    "CREATE INDEX compute_usage_created ON compute_usage_records(created_at DESC)",
    "CREATE INDEX compute_usage_unsynced_deployment ON compute_usage_records(created_at ASC) WHERE billing_scope = 'deployment' AND deployment_synced = 0",
    "CREATE TABLE channel_connections (id TEXT PRIMARY KEY, user_id TEXT NOT NULL, channel_kind TEXT NOT NULL, target_bot_id TEXT, external_bot_id TEXT NOT NULL, external_user_id TEXT NOT NULL, base_url TEXT NOT NULL, sync_cursor TEXT NOT NULL DEFAULT '', last_context_token TEXT NOT NULL DEFAULT '', last_inbound_at INTEGER, sync_mode TEXT NOT NULL DEFAULT 'smart', status TEXT NOT NULL DEFAULT 'active', token_generation INTEGER NOT NULL DEFAULT 1, paused_until INTEGER, last_error TEXT, poller_pod_id TEXT, poller_lease_until INTEGER, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX channel_connections_user_kind ON channel_connections(user_id, channel_kind)",
    "CREATE INDEX idx_channel_connections_poll ON channel_connections(status, poller_lease_until)",
    "CREATE TABLE channel_run_origins (run_id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE INDEX idx_channel_run_origins_connection ON channel_run_origins(connection_id)",
    "CREATE TABLE channel_inbound_messages (connection_id TEXT NOT NULL, message_id TEXT NOT NULL, action TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(connection_id, message_id))",
    "CREATE INDEX idx_channel_inbound_messages_created ON channel_inbound_messages(created_at)",
    "CREATE TABLE channel_approval_tags (connection_id TEXT NOT NULL, approval_id TEXT NOT NULL, tag TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(connection_id, approval_id))",
    "CREATE UNIQUE INDEX channel_approval_tags_tag ON channel_approval_tags(connection_id, tag)",
    "CREATE TABLE background_processes (computer_id TEXT NOT NULL, session_id TEXT NOT NULL, bot_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, origin_message_id TEXT NOT NULL, acting_user_id TEXT NOT NULL, owner_key TEXT NOT NULL, label TEXT NOT NULL DEFAULT '', command_summary TEXT NOT NULL, cwd TEXT NOT NULL, pty INTEGER NOT NULL, notify_on_exit INTEGER NOT NULL, watch_id INTEGER, watch_idle_secs INTEGER, watch_max_secs INTEGER, consecutive_auto_wakes INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, exit_code INTEGER, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, exited_at INTEGER, expires_at INTEGER, PRIMARY KEY(computer_id, session_id))",
    "CREATE INDEX background_processes_owner ON background_processes(bot_id, owner_key)",
    "CREATE INDEX background_processes_chat ON background_processes(chat_id, thread_id)",
    "CREATE TABLE computer_workspace_archives (computer_id TEXT NOT NULL, state TEXT NOT NULL, last_awake_at INTEGER NOT NULL, unassigned_since INTEGER, archive_generation INTEGER NOT NULL DEFAULT 0, object_key TEXT, sha256 TEXT, bytes INTEGER, updated_at INTEGER NOT NULL, PRIMARY KEY(computer_id))",
    "CREATE TABLE page_public_links (page_id TEXT PRIMARY KEY, token_hash TEXT NOT NULL, enabled_at BIGINT NOT NULL, seq BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX page_public_links_token ON page_public_links(token_hash)",
    "CREATE TABLE library_pins (user_id TEXT NOT NULL, scope_id TEXT NOT NULL, item_kind TEXT NOT NULL, item_id TEXT NOT NULL, pinned_at INTEGER NOT NULL, PRIMARY KEY (user_id, scope_id, item_kind, item_id))",
    "CREATE TABLE approval_exceptions (user_id TEXT NOT NULL, id TEXT NOT NULL, effect TEXT NOT NULL, text TEXT NOT NULL, enabled INTEGER NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY (user_id, id))",
    "CREATE TABLE labs_overrides (scope TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', flag_key TEXT NOT NULL, enabled INTEGER NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY (scope, user_id, flag_key), CHECK (scope IN ('space', 'user')), CHECK ((scope = 'space' AND user_id = '') OR (scope = 'user' AND user_id <> '')))",
    "CREATE UNIQUE INDEX accounts_name_lower ON accounts(lower(display_name))",
    "CREATE INDEX events_kind_seq ON events(kind, seq)",
    "CREATE INDEX events_at ON events(at)",
    "CREATE INDEX messages_chat_file_seq ON messages(chat_id, file_id, seq) WHERE file_id IS NOT NULL",
    "CREATE INDEX tasks_group_ready ON tasks(group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL",
    "CREATE INDEX commands_created_at ON commands(created_at)",
    "CREATE INDEX standing_firings_admitted ON standing_firings(fired_at DESC) WHERE run_id IS NOT NULL",
    "CREATE TABLE memories (memory_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, kind TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT, author_id TEXT NOT NULL, author_bot INTEGER NOT NULL, acting_id TEXT NOT NULL, source_id TEXT NOT NULL, source_kind TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL, seq INTEGER NOT NULL, superseded INTEGER NOT NULL DEFAULT 0, superseded_by TEXT)",
    "CREATE INDEX memories_bot_seq ON memories(bot_id, seq ASC)",
    "CREATE INDEX memories_bot_active_seq ON memories(bot_id, seq ASC) WHERE superseded = 0",
    "CREATE TABLE vault_requests (request_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, call_index INTEGER NOT NULL, call_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL, purpose TEXT NOT NULL, replace_id TEXT, template TEXT, schema_json TEXT, defaults_json TEXT, ephemeral_only INTEGER NOT NULL DEFAULT 0, granted_entry_id TEXT, granted_persistent INTEGER NOT NULL DEFAULT 0, saved INTEGER NOT NULL DEFAULT 0, declined INTEGER NOT NULL DEFAULT 0, expired INTEGER NOT NULL DEFAULT 0, answered INTEGER NOT NULL DEFAULT 0, expires_at INTEGER, seq INTEGER NOT NULL)",
    "CREATE INDEX vault_requests_acting_chat_seq ON vault_requests(acting_id, chat_id, seq ASC)",
    "CREATE INDEX vault_requests_run_call ON vault_requests(run_id, step, call_id)",
    "CREATE INDEX vault_requests_bot ON vault_requests(bot_id)",
    "CREATE INDEX vault_requests_chat ON vault_requests(chat_id)",
    "CREATE INDEX vault_requests_pending ON vault_requests(seq ASC) WHERE saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 AND granted_entry_id IS NULL",
    "CREATE TABLE vault_uses (entry_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(entry_id, computer_id))",
    "CREATE INDEX vault_uses_computer ON vault_uses(computer_id, entry_id)",
    "CREATE INDEX tasks_group_thread ON tasks(group_id, thread_id)",
    "CREATE INDEX tasks_bound ON tasks(claimed_by_id, group_id) WHERE state IN ('claimed', 'blocked')",
    "CREATE INDEX tasks_assignee ON tasks(assignee_id) WHERE assignee_id IS NOT NULL",
    "CREATE TABLE bots (bot_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, access_json TEXT NOT NULL, manage_bots INTEGER NOT NULL, name TEXT NOT NULL, description TEXT, instructions TEXT, workspace_dir TEXT, computer_id TEXT NOT NULL, chat_id TEXT NOT NULL, created INTEGER NOT NULL, full_access INTEGER NOT NULL, grants_json TEXT NOT NULL, read_grants_json TEXT NOT NULL, computer_access_json TEXT NOT NULL, thinking TEXT, model_id TEXT, model_name TEXT, skills_json TEXT NOT NULL, mcps_json TEXT NOT NULL, picture_json TEXT, response_mode TEXT NOT NULL)",
    "CREATE INDEX bots_owner ON bots(owner_id)",
    "CREATE INDEX bots_computer ON bots(computer_id)",
    "CREATE TABLE computers (computer_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, kind TEXT NOT NULL, workspace TEXT, name TEXT NOT NULL, sharing TEXT NOT NULL, is_space INTEGER NOT NULL, ssh_json TEXT, execution_policy TEXT, screen_geometry TEXT, update_policy TEXT)",
    "CREATE INDEX computers_owner ON computers(owner_id)",
    "CREATE TABLE computer_grants (computer_id TEXT NOT NULL, bot_id TEXT NOT NULL, PRIMARY KEY(computer_id, bot_id))",
    "CREATE INDEX computer_grants_bot ON computer_grants(bot_id, computer_id)",
    "CREATE TABLE chats (chat_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, status TEXT NOT NULL, active_run_id TEXT, plan_json TEXT, waiting_json TEXT, failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX chats_owner_bot ON chats(owner_id, bot_id)",
    "CREATE INDEX chats_bot ON chats(bot_id)",
    "CREATE TABLE groups (group_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, name TEXT NOT NULL, description TEXT, created INTEGER NOT NULL, everyone_role TEXT, status TEXT NOT NULL, active_runs_json TEXT NOT NULL, deleted_bots_json TEXT NOT NULL, board_id TEXT, canvas_json TEXT, failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX groups_owner ON groups(owner_id)",
    "CREATE TABLE group_members (group_id TEXT NOT NULL, member_kind TEXT NOT NULL, member_id TEXT NOT NULL, role TEXT NOT NULL, added_by TEXT, subscription TEXT, ordinal INTEGER NOT NULL, PRIMARY KEY(group_id, member_kind, member_id))",
    "CREATE INDEX group_members_group_ordinal ON group_members(group_id, ordinal ASC)",
    "CREATE INDEX group_members_member ON group_members(member_kind, member_id, group_id)",
    "CREATE TABLE boards (board_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, name TEXT NOT NULL, description TEXT, claimants_json TEXT NOT NULL, tags_json TEXT NOT NULL, created INTEGER NOT NULL, standalone INTEGER NOT NULL, everyone_role TEXT, archived INTEGER NOT NULL, canvas_json TEXT, deleted_bots_json TEXT NOT NULL, failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX boards_owner ON boards(owner_id)",
    "CREATE TABLE board_grants (board_id TEXT NOT NULL, principal_kind TEXT NOT NULL, principal_id TEXT NOT NULL, role TEXT NOT NULL, added_by TEXT, subscription TEXT, ordinal INTEGER NOT NULL, PRIMARY KEY(board_id, principal_kind, principal_id))",
    "CREATE INDEX board_grants_board_ordinal ON board_grants(board_id, ordinal ASC)",
    "CREATE INDEX board_grants_principal ON board_grants(principal_kind, principal_id, board_id)",
    "CREATE TABLE standing_works (work_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, conversation_id TEXT NOT NULL, creator_id TEXT NOT NULL, name TEXT NOT NULL, trigger_json TEXT NOT NULL, prompt TEXT NOT NULL, prompt_author_id TEXT, time_zone TEXT NOT NULL, paused INTEGER NOT NULL, done INTEGER NOT NULL, next_due INTEGER, failures INTEGER NOT NULL, seq INTEGER NOT NULL, trigger_generation INTEGER NOT NULL, last_failed_run_id TEXT, fingerprint TEXT)",
    "CREATE INDEX standing_works_bot ON standing_works(bot_id)",
    "CREATE INDEX standing_works_conversation ON standing_works(conversation_id)",
    "CREATE INDEX standing_works_next_due ON standing_works(next_due ASC) WHERE paused = 0 AND done = 0 AND next_due IS NOT NULL",
    "CREATE TABLE space_settings (singleton TEXT PRIMARY KEY, default_thinking TEXT, review_model_id TEXT, welcome_bot_setting INTEGER, standing_work_paused INTEGER NOT NULL, allow_personal_providers_setting INTEGER, desktop_quotas_json TEXT, user_order_json TEXT NOT NULL, computer_order_json TEXT NOT NULL, group_order_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, web_search_json TEXT)",
    "CREATE TABLE space_users (user_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, role TEXT NOT NULL, authenticator INTEGER NOT NULL, updated_seq BIGINT NOT NULL)",
    "CREATE TABLE providers (provider_id TEXT PRIMARY KEY, protocol TEXT NOT NULL, base_url TEXT NOT NULL, vendor TEXT, metadata_vendor TEXT, discovery_mode TEXT, owner_id TEXT, scope TEXT NOT NULL, name TEXT, enabled INTEGER)",
    "CREATE TABLE models (model_id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, reads_images INTEGER NOT NULL, thinks INTEGER NOT NULL, tools INTEGER NOT NULL, thinking_json TEXT, thinking_levels_json TEXT NOT NULL, source_json TEXT, overrides_json TEXT, display_name TEXT, status TEXT, release_date TEXT, metadata_unavailable INTEGER, field_sources_json TEXT, pricing_json TEXT, scope TEXT NOT NULL, is_default INTEGER NOT NULL)",
    "CREATE INDEX models_provider ON models(provider_id)",
    "CREATE TABLE approval_rules (rule_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, user_id TEXT NOT NULL, effect TEXT NOT NULL, tool TEXT NOT NULL, command_prefix TEXT, path_prefix TEXT, server_id TEXT, skill_id TEXT, script TEXT, screen INTEGER NOT NULL, app_computer_id TEXT, computer_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX approval_rules_ordinal ON approval_rules(ordinal ASC)",
    "CREATE INDEX approval_rules_bot_user ON approval_rules(bot_id, user_id)",
    "CREATE TABLE skills (skill_id TEXT PRIMARY KEY, library TEXT NOT NULL, bot_id TEXT, name TEXT NOT NULL, description TEXT NOT NULL, body TEXT NOT NULL, scripts_json TEXT NOT NULL, references_json TEXT NOT NULL, assets_json TEXT NOT NULL, by_user_id TEXT NOT NULL, plugin_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX skills_ordinal ON skills(ordinal ASC)",
    "CREATE INDEX skills_bot ON skills(bot_id) WHERE bot_id IS NOT NULL",
    "CREATE TABLE mcps (server_id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT, command TEXT, args_json TEXT NOT NULL, env_json TEXT NOT NULL, cwd TEXT, data_cwd INTEGER NOT NULL, scope TEXT NOT NULL, user_id TEXT, by_user_id TEXT NOT NULL, plugin_id TEXT, headers_json TEXT NOT NULL, oauth_client_json TEXT, auth_required INTEGER NOT NULL, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX mcps_ordinal ON mcps(ordinal ASC)",
    "CREATE TABLE plugins (plugin_id TEXT PRIMARY KEY, name TEXT NOT NULL, version TEXT, digest TEXT NOT NULL, commit_sha TEXT, source TEXT NOT NULL, source_identity TEXT, enabled INTEGER NOT NULL, servers_json TEXT NOT NULL, skills_json TEXT NOT NULL, skipped_json TEXT NOT NULL, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX plugins_ordinal ON plugins(ordinal ASC)",
    "CREATE TABLE vault_entries (entry_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL, hint TEXT NOT NULL, bots_json TEXT NOT NULL, template TEXT, schema_json TEXT, values_json TEXT, ephemeral_run_id TEXT, sealed_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, last_used_at BIGINT, last_used_by_bot_id TEXT)",
    "CREATE INDEX vault_entries_ordinal ON vault_entries(ordinal ASC)",
    "CREATE INDEX vault_entries_owner ON vault_entries(owner_id)",
    "CREATE TABLE user_preferences (user_id TEXT PRIMARY KEY, in_flight_mode TEXT, approval_mode TEXT, primary_bot_id TEXT, primary_bot_initialized INTEGER NOT NULL DEFAULT 0, web_search_json TEXT)",
    "CREATE TABLE notification_mutes (user_id TEXT NOT NULL, scope_json TEXT NOT NULL, muted INTEGER NOT NULL, PRIMARY KEY(user_id, scope_json))",
    "CREATE TABLE first_use_consents (bot_id TEXT NOT NULL, user_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(bot_id, user_id, computer_id))",
    "CREATE TABLE script_run_consents (bot_id TEXT NOT NULL, user_id TEXT NOT NULL, skill_id TEXT NOT NULL, script TEXT NOT NULL, PRIMARY KEY(bot_id, user_id, skill_id, script))",
    "CREATE TABLE owner_computer_consents (owner_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(owner_id, computer_id))",
    "CREATE TABLE screen_generations (computer_id TEXT NOT NULL, bot_key TEXT NOT NULL, generation BIGINT NOT NULL, PRIMARY KEY(computer_id, bot_key))",
    "CREATE TABLE screen_moves (bot_id TEXT PRIMARY KEY, from_computer_id TEXT NOT NULL)",
    "CREATE TABLE active_runs (run_id TEXT PRIMARY KEY, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, status TEXT NOT NULL, state_json TEXT NOT NULL)",
    "CREATE INDEX active_runs_bot ON active_runs(bot_id)",
    "CREATE INDEX active_runs_chat ON active_runs(chat_id)",
    "CREATE TABLE active_run_entries (run_id TEXT NOT NULL, entry_kind TEXT NOT NULL, entry_key TEXT NOT NULL, data_json TEXT NOT NULL, PRIMARY KEY(run_id, entry_kind, entry_key))",
    "CREATE INDEX messages_bot_chat ON messages(bot_id, chat_id) WHERE bot_id IS NOT NULL",
    "CREATE INDEX messages_handoff_chat ON messages(chat_id) WHERE handoff_json IS NOT NULL",
    "CREATE INDEX file_scopes_author_chat ON file_scopes(author, chat_id)",
    "CREATE INDEX runs_standing_baseline ON runs(standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')",
    "CREATE INDEX runs_seq_desc ON runs(seq DESC)",
    "CREATE INDEX runs_subagent_history ON runs(subagent, chat_id, bot_id, acting_id, seq DESC)",
    "CREATE INDEX runs_history ON runs(acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')",
    "CREATE INDEX runs_subagent_thread ON runs(chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL",
    "CREATE INDEX runs_active_bot ON runs(bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')",
    "CREATE INDEX runs_pending_delivery ON runs(bot_id, seq) WHERE subagent IS NOT NULL AND delivered = 0 AND status IN ('succeeded', 'failed', 'cancelled')",
    "CREATE INDEX runs_active_subagent ON runs(bot_id, subagent, seq) WHERE subagent IS NOT NULL AND status IN ('queued', 'running', 'waiting')",
    "CREATE INDEX runs_standing_active ON runs(standing_work_id, seq) WHERE origin IN ('automation', 'standing_work') AND status IN ('queued', 'running', 'waiting')",
    "CREATE INDEX runs_standing_quiet ON runs(standing_work_id, standing_scheduled_at, seq) WHERE quiet = 1",
    "CREATE INDEX runs_chat_thread_seq ON runs(chat_id, thread_id, seq DESC) WHERE subagent IS NULL",
    "CREATE INDEX runs_subagent_parent ON runs(subagent_parent) WHERE subagent IS NOT NULL",
    "CREATE INDEX approvals_run ON approvals(run_id)",
    // Schema 61 folded into the baseline: the three channel/locale auxiliary tables.
    "CREATE TABLE IF NOT EXISTS channel_delivered_cards (\
        connection_id TEXT NOT NULL, card_kind TEXT NOT NULL, card_id TEXT NOT NULL, \
        chat_id TEXT NOT NULL, external_message_id TEXT, created_at BIGINT NOT NULL, \
        PRIMARY KEY (connection_id, card_kind, card_id))",
    "CREATE INDEX IF NOT EXISTS channel_delivered_cards_card \
        ON channel_delivered_cards(card_kind, card_id)",
    "CREATE TABLE IF NOT EXISTS channel_missed_notices (\
        id TEXT NOT NULL, connection_id TEXT NOT NULL, kind TEXT NOT NULL, \
        summary TEXT NOT NULL, created_at BIGINT NOT NULL, \
        PRIMARY KEY (connection_id, id))",
    "CREATE INDEX IF NOT EXISTS channel_missed_notices_conn_created \
        ON channel_missed_notices(connection_id, created_at, id)",
    "CREATE TABLE IF NOT EXISTS user_locales (\
        user_id TEXT NOT NULL, locale TEXT NOT NULL, updated_at BIGINT NOT NULL, \
        PRIMARY KEY (user_id))",
    // Schema 62 folded into the baseline: the additive per-(bot, chat) index.
    V62_ACTIVE_BOT_CHAT_INDEX,
    // Schema 63 folded into the baseline: the digest_watermarks preference table.
    "CREATE TABLE IF NOT EXISTS digest_watermarks (\
        user_id TEXT PRIMARY KEY, seen_seq BIGINT NOT NULL, seen_at BIGINT NOT NULL)",
    // Schema 64 folded into the baseline: the paired direct-access P2P peers.
    "CREATE TABLE IF NOT EXISTS p2p_peers (\
        peer_endpoint_id TEXT NOT NULL, \
        kind TEXT NOT NULL CHECK (kind IN ('client', 'computer')), \
        owner_user_id TEXT NOT NULL, session_id TEXT, computer_id TEXT, \
        device_name TEXT NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT, \
        PRIMARY KEY (peer_endpoint_id))",
    "CREATE INDEX IF NOT EXISTS p2p_peers_session ON p2p_peers(session_id)",
    "CREATE INDEX IF NOT EXISTS p2p_peers_computer ON p2p_peers(computer_id)",
    // Schema 65 folded into the baseline: the Bot template link projection
    // table, its unique token index, and the nullable starter prompts column.
    "CREATE TABLE IF NOT EXISTS bot_template_links (\
        bot_id TEXT PRIMARY KEY, token_hash TEXT, published_at BIGINT NOT NULL, \
        updated_at BIGINT NOT NULL, revoked_at BIGINT, seq BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS bot_template_links_token \
        ON bot_template_links(token_hash)",
    "ALTER TABLE bots ADD COLUMN starter_prompts_json TEXT",
    // Schema 67 folded into the baseline: the seven additive lookup indexes.
    "CREATE INDEX IF NOT EXISTS approvals_bot ON approvals(bot_id)",
    "CREATE INDEX IF NOT EXISTS compactions_bot ON compactions(bot_id)",
    "CREATE INDEX IF NOT EXISTS library_pins_item ON library_pins(item_kind, item_id)",
    "CREATE INDEX IF NOT EXISTS library_pins_scope ON library_pins(scope_id)",
    "CREATE INDEX IF NOT EXISTS background_processes_owner_key ON background_processes(owner_key)",
    "CREATE INDEX IF NOT EXISTS p2p_peers_owner ON p2p_peers(owner_user_id)",
    "CREATE INDEX IF NOT EXISTS usage_records_bot_created ON usage_records(bot_id, created_at DESC)",
    // Schema 69 folded into the baseline: the usage-total projection tables
    // and the `runs.started_at` index.
    VERSION_SIXTY_NINE_STATEMENTS[0],
    VERSION_SIXTY_NINE_STATEMENTS[1],
    VERSION_SIXTY_NINE_STATEMENTS[2],
    "INSERT INTO meta (key, value) VALUES ('last_seq', '0')",
];

/// The additive schema 62 `runs_active_bot_chat` partial index for per-`(bot,
/// chat)` Main-lane scheduling, queue-place, and active-lane-count queries.
pub const V62_ACTIVE_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot_chat ON runs(bot_id, chat_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

/// Version 66 adds web-search configuration and request counters. The nullable
/// JSON columns hold only public configuration; API keys remain in the
/// Space's sealed secret store. Counters are additive with a zero default so
/// existing Runs and billing rows remain readable during rolling upgrades.
pub const VERSION_SIXTY_SIX_STATEMENTS: &[&str] = &[
    "ALTER TABLE space_settings ADD COLUMN web_search_json TEXT",
    "ALTER TABLE user_preferences ADD COLUMN web_search_json TEXT",
    "ALTER TABLE runs ADD COLUMN usage_web_search_requests BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE usage_records ADD COLUMN web_search_requests BIGINT NOT NULL DEFAULT 0",
];

/// Version 67 adds the lookup indexes the hot read and write paths were
/// missing: pin pruning by item or scope, background-process owner reset,
/// Bot-scoped approval and compaction cleanup, P2P revocation by owner, and
/// per-Bot usage history.
///
/// Index-only additions keep the migration forward-compatible: schema 66
/// readers ignore the extra indexes, and every statement is idempotent.
pub const VERSION_SIXTY_SEVEN_STATEMENTS: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS approvals_bot ON approvals(bot_id)",
    "CREATE INDEX IF NOT EXISTS compactions_bot ON compactions(bot_id)",
    "CREATE INDEX IF NOT EXISTS library_pins_item ON library_pins(item_kind, item_id)",
    "CREATE INDEX IF NOT EXISTS library_pins_scope ON library_pins(scope_id)",
    "CREATE INDEX IF NOT EXISTS background_processes_owner_key ON background_processes(owner_key)",
    "CREATE INDEX IF NOT EXISTS p2p_peers_owner ON p2p_peers(owner_user_id)",
    "CREATE INDEX IF NOT EXISTS usage_records_bot_created ON usage_records(bot_id, created_at DESC)",
];

/// Version 68 adds the nullable `computers.update_policy` column: a Local
/// Computer's owner choosing whether the Space may update the machine without
/// asking. `NULL` reads as `Ask`, so a writer that never names the column stays
/// compatible and no row needs rewriting.
pub const VERSION_SIXTY_EIGHT_STATEMENTS: &[&str] =
    &["ALTER TABLE computers ADD COLUMN update_policy TEXT"];

/// The radix and high-word clamp used by every schema 69 `(hi, lo)` sum.
///
/// A counter is `hi * 1_000_000_000 + lo` with `0 <= lo < 1_000_000_000`; the
/// largest high word that can still represent a `u64` is 18,446,744,074
/// (`u64::MAX / 1_000_000_000`), so anything above it saturates to
/// [`u64::MAX`] on read.
pub const USAGE_TOTALS_RADIX: i64 = 1_000_000_000;
/// The clamped high word of an exact saturating `u64` usage total.
pub const USAGE_TOTALS_SAT_HI: i64 = 18_446_744_074;

/// Version 69 adds the `bot_usage_totals` and `bot_usage_cost_totals`
/// projection tables, the `runs.started_at` index, and their overflow-safe
/// backfill.
///
/// The backfill never uses a raw `SUM(column)`: two `i64::MAX` rows would make
/// SQLite raise `integer overflow`. Every counter is split before summing
/// (`value / 1_000_000_000` and `value % 1_000_000_000`), the remainder carry
/// is folded into the high word, and the high word clamps at
/// [`USAGE_TOTALS_SAT_HI`] with a zero low word, matching the exact
/// [`u64::MAX`] saturation the read path reports.
pub const VERSION_SIXTY_NINE_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_usage_totals (\
        bot_id TEXT NOT NULL, \
        since_started_at BIGINT NOT NULL, \
        uncached_input_hi BIGINT NOT NULL DEFAULT 0, \
        uncached_input_lo BIGINT NOT NULL DEFAULT 0, \
        cache_read_hi BIGINT NOT NULL DEFAULT 0, \
        cache_read_lo BIGINT NOT NULL DEFAULT 0, \
        cache_write_hi BIGINT NOT NULL DEFAULT 0, \
        cache_write_lo BIGINT NOT NULL DEFAULT 0, \
        output_hi BIGINT NOT NULL DEFAULT 0, \
        output_lo BIGINT NOT NULL DEFAULT 0, \
        reasoning_hi BIGINT NOT NULL DEFAULT 0, \
        reasoning_lo BIGINT NOT NULL DEFAULT 0, \
        web_search_requests_hi BIGINT NOT NULL DEFAULT 0, \
        web_search_requests_lo BIGINT NOT NULL DEFAULT 0, \
        PRIMARY KEY (bot_id))",
    "CREATE TABLE IF NOT EXISTS bot_usage_cost_totals (\
        acting_user_id TEXT NOT NULL, \
        bot_id TEXT NOT NULL, \
        total_cost_hi BIGINT NOT NULL DEFAULT 0, \
        total_cost_lo BIGINT NOT NULL DEFAULT 0, \
        cache_savings_hi BIGINT NOT NULL DEFAULT 0, \
        cache_savings_lo BIGINT NOT NULL DEFAULT 0, \
        PRIMARY KEY (acting_user_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS runs_started_at ON runs(started_at)",
    "INSERT INTO bot_usage_totals (\
        bot_id, since_started_at, \
        uncached_input_hi, uncached_input_lo, \
        cache_read_hi, cache_read_lo, \
        cache_write_hi, cache_write_lo, \
        output_hi, output_lo, \
        reasoning_hi, reasoning_lo, \
        web_search_requests_hi, web_search_requests_lo) \
     SELECT bot_id, since_started_at, \
        CASE WHEN uncached_input_hi > 18446744074 THEN 18446744074 ELSE uncached_input_hi END, \
        CASE WHEN uncached_input_hi > 18446744074 THEN 0 ELSE uncached_input_lo END, \
        CASE WHEN cache_read_hi > 18446744074 THEN 18446744074 ELSE cache_read_hi END, \
        CASE WHEN cache_read_hi > 18446744074 THEN 0 ELSE cache_read_lo END, \
        CASE WHEN cache_write_hi > 18446744074 THEN 18446744074 ELSE cache_write_hi END, \
        CASE WHEN cache_write_hi > 18446744074 THEN 0 ELSE cache_write_lo END, \
        CASE WHEN output_hi > 18446744074 THEN 18446744074 ELSE output_hi END, \
        CASE WHEN output_hi > 18446744074 THEN 0 ELSE output_lo END, \
        CASE WHEN reasoning_hi > 18446744074 THEN 18446744074 ELSE reasoning_hi END, \
        CASE WHEN reasoning_hi > 18446744074 THEN 0 ELSE reasoning_lo END, \
        CASE WHEN web_search_requests_hi > 18446744074 THEN 18446744074 ELSE web_search_requests_hi END, \
        CASE WHEN web_search_requests_hi > 18446744074 THEN 0 ELSE web_search_requests_lo END \
     FROM (SELECT bot_id, MIN(started_at) AS since_started_at, \
        SUM(usage_uncached_input / 1000000000) + SUM(usage_uncached_input % 1000000000) / 1000000000 AS uncached_input_hi, \
        SUM(usage_uncached_input % 1000000000) % 1000000000 AS uncached_input_lo, \
        SUM(usage_cache_read / 1000000000) + SUM(usage_cache_read % 1000000000) / 1000000000 AS cache_read_hi, \
        SUM(usage_cache_read % 1000000000) % 1000000000 AS cache_read_lo, \
        SUM(usage_cache_write / 1000000000) + SUM(usage_cache_write % 1000000000) / 1000000000 AS cache_write_hi, \
        SUM(usage_cache_write % 1000000000) % 1000000000 AS cache_write_lo, \
        SUM(usage_output / 1000000000) + SUM(usage_output % 1000000000) / 1000000000 AS output_hi, \
        SUM(usage_output % 1000000000) % 1000000000 AS output_lo, \
        SUM(usage_reasoning / 1000000000) + SUM(usage_reasoning % 1000000000) / 1000000000 AS reasoning_hi, \
        SUM(usage_reasoning % 1000000000) % 1000000000 AS reasoning_lo, \
        SUM(usage_web_search_requests / 1000000000) + SUM(usage_web_search_requests % 1000000000) / 1000000000 AS web_search_requests_hi, \
        SUM(usage_web_search_requests % 1000000000) % 1000000000 AS web_search_requests_lo \
        FROM runs WHERE started_at IS NOT NULL GROUP BY bot_id) split",
    "INSERT INTO bot_usage_cost_totals (\
        acting_user_id, bot_id, \
        total_cost_hi, total_cost_lo, \
        cache_savings_hi, cache_savings_lo) \
     SELECT acting_user_id, bot_id, \
        CASE WHEN total_cost_hi > 18446744074 THEN 18446744074 ELSE total_cost_hi END, \
        CASE WHEN total_cost_hi > 18446744074 THEN 0 ELSE total_cost_lo END, \
        CASE WHEN cache_savings_hi > 18446744074 THEN 18446744074 ELSE cache_savings_hi END, \
        CASE WHEN cache_savings_hi > 18446744074 THEN 0 ELSE cache_savings_lo END \
     FROM (SELECT acting_user_id, bot_id, \
        SUM(cost / 1000000000) + SUM(cost % 1000000000) / 1000000000 AS total_cost_hi, \
        SUM(cost % 1000000000) % 1000000000 AS total_cost_lo, \
        SUM(savings / 1000000000) + SUM(savings % 1000000000) / 1000000000 AS cache_savings_hi, \
        SUM(savings % 1000000000) % 1000000000 AS cache_savings_lo \
        FROM (SELECT acting_user_id, bot_id, \
            CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END AS cost, \
            CASE WHEN cache_savings_micro_usd > 0 THEN cache_savings_micro_usd ELSE 0 END AS savings \
            FROM usage_records WHERE bot_id IS NOT NULL) recorded \
        GROUP BY acting_user_id, bot_id) split",
];

/// Version 70 adds the `bot_workspace_dir_reservations` projection table.
///
/// Folder names are normalized by full Unicode `.to_lowercase()` in Rust (not
/// SQLite's ASCII-only `lower()`) when the migration backfills the table from
/// the canonical `bots`/`computers` rows and the legacy
/// `meta.used_bot_workspace_dirs*` markers.
pub const VERSION_SEVENTY_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_workspace_dir_reservations (\
        computer_id TEXT NOT NULL, \
        folder_name TEXT NOT NULL, \
        owner_bot_id TEXT, \
        PRIMARY KEY (computer_id, folder_name))",
];

/// Version 71 adds the coding-conversation columns to `background_processes`.
///
/// All three columns are nullable and additive, so a schema 70 reader keeps
/// its explicit column lists and a missing value reads as "no conversation
/// captured yet": `agent_tool` names one of the six recognized coding agents,
/// `agent_session_id` is an allowlisted session id, and
/// `conversation_snapshot` is the scrubbed, size-bounded JSON of one turn.
pub const VERSION_SEVENTY_ONE_STATEMENTS: &[&str] = &[
    "ALTER TABLE background_processes ADD COLUMN agent_tool TEXT",
    "ALTER TABLE background_processes ADD COLUMN agent_session_id TEXT",
    "ALTER TABLE background_processes ADD COLUMN conversation_snapshot TEXT",
];

/// Version 72 adds the `messages.source_channel` column.
///
/// The column is nullable and additive, so a schema 71 reader keeps its
/// explicit column lists and a missing value reads as "no external channel
/// delivered this Message".
pub const VERSION_SEVENTY_TWO_STATEMENTS: &[&str] =
    &["ALTER TABLE messages ADD COLUMN source_channel TEXT"];

/// Version 73 adds `tasks.title` and `groups.archived`.
///
/// Both columns are additive with safe defaults (`NULL` and `0`), so a schema
/// 72 reader keeps its explicit column lists during rolling rollout until
/// `--contract` advances `min_reader_version` to 73.
pub const VERSION_SEVENTY_THREE_STATEMENTS: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN title TEXT",
    "ALTER TABLE groups ADD COLUMN archived INTEGER NOT NULL DEFAULT 0",
];

/// Version 74 adds the `read_watermarks` auxiliary table for persisted
/// per-User Conversation and Thread read positions and manual-unread markers.
///
/// The table is additive and written beside the record, so a schema 73 reader
/// ignores it during rolling rollout.
pub const VERSION_SEVENTY_FOUR_STATEMENTS: &[&str] =
    &["CREATE TABLE IF NOT EXISTS read_watermarks (\
        user_id TEXT NOT NULL, \
        conversation_id TEXT NOT NULL, \
        thread_id TEXT NOT NULL, \
        read_seq BIGINT NOT NULL, \
        manual_unread INTEGER NOT NULL DEFAULT 0, \
        updated_at BIGINT NOT NULL, \
        PRIMARY KEY (user_id, conversation_id, thread_id))"];

/// Version 75 adds the nullable `origin_run_id` and defaulted
/// `externally_tainted` columns to `background_processes` so process wakes
/// trace trust along the starting Run's causal lineage while preventing taint
/// laundering via `process_write`.
pub const VERSION_SEVENTY_FIVE_STATEMENTS: &[&str] = &[
    "ALTER TABLE background_processes ADD COLUMN origin_run_id TEXT",
    "ALTER TABLE background_processes ADD COLUMN externally_tainted INTEGER NOT NULL DEFAULT 0",
];

/// Version 76 adds the `memory_tombstones` projection table and its scope
/// lookup index for Memory removals that must survive event pruning.
///
/// The table is additive and written beside the record, so a schema 75 reader
/// ignores it during rolling rollout; PostgreSQL reads fall back to the event
/// log until `min_reader_version` reaches 76.
pub const VERSION_SEVENTY_SIX_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS memory_tombstones (\
        bot_id TEXT NOT NULL, \
        scope TEXT NOT NULL, \
        scope_id TEXT NOT NULL DEFAULT '', \
        acting_user_id TEXT NOT NULL DEFAULT '', \
        match_hash TEXT NOT NULL, \
        text TEXT NOT NULL, \
        removed_seq BIGINT NOT NULL, \
        PRIMARY KEY (bot_id, scope, scope_id, acting_user_id, match_hash))",
    "CREATE INDEX IF NOT EXISTS memory_tombstones_scope_seq ON memory_tombstones(\
        bot_id, scope, scope_id, acting_user_id, removed_seq DESC)",
];

/// Version 77 materializes event-only facts into nullable columns, the
/// `run_steers` projection table, and the `runs_queued_at` lookup index.
///
/// `tasks.external_taint` is nullable `0`/`1`/`NULL` (never a `BOOLEAN`, so
/// transfer import accepts it), `tasks.origin_message_id` names the Message
/// that created a Task, and `runs` gains `origin_automation_id`, `queued_at`,
/// and `locale`. `run_steers` records each `RunSteered` fact and is indexed by
/// `seq`; `runs_queued_at` bounds automation admission-window reads. All of
/// these are additive, so a schema 76 reader keeps its explicit column lists
/// during a mixed-version rollout.
pub const VERSION_SEVENTY_SEVEN_STATEMENTS: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN external_taint INTEGER",
    "ALTER TABLE tasks ADD COLUMN origin_message_id TEXT",
    "ALTER TABLE runs ADD COLUMN origin_automation_id TEXT",
    "ALTER TABLE runs ADD COLUMN queued_at BIGINT",
    "ALTER TABLE runs ADD COLUMN locale TEXT",
    "CREATE TABLE IF NOT EXISTS run_steers (\
        run_id TEXT NOT NULL, \
        message_id TEXT NOT NULL, \
        seq BIGINT NOT NULL, \
        PRIMARY KEY (run_id, message_id))",
    "CREATE INDEX IF NOT EXISTS run_steers_seq ON run_steers(seq)",
    "CREATE INDEX IF NOT EXISTS runs_queued_at ON runs(queued_at)",
];

/// Version 78 adds the nullable `commands.actor_id` column.
///
/// A receipt's actor is the User who ran the command. Writers fill it when
/// they record the receipt; readers authorize an idempotent replay from it and
/// fall back to the legacy `result["user"]` marker only while the column reads
/// `NULL`. The column is additive, so a schema 77 reader keeps its explicit
/// column lists during a mixed-version rollout. The fresh baseline does not
/// name it: a version-0 database reaches the column through this same step,
/// so a fresh and an upgraded Space share one shape.
pub const VERSION_SEVENTY_EIGHT_STATEMENTS: &[&str] =
    &["ALTER TABLE commands ADD COLUMN actor_id TEXT"];

/// Version 79 adds the nullable `computer_workspace_archives.multipart_upload_id`
/// column.
///
/// The column persists the in-flight S3 multipart upload of a Workspace
/// archive. Writers start a multipart archive and fill it only once
/// `min_reader_version` reaches [`WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION`],
/// so a schema 78 reader keeps its explicit column lists during a mixed-version
/// rollout. The fresh baseline does not name it: a version-0 database reaches
/// the column through this same step, so a fresh and an upgraded Space share
/// one shape.
pub const VERSION_SEVENTY_NINE_STATEMENTS: &[&str] =
    &["ALTER TABLE computer_workspace_archives ADD COLUMN multipart_upload_id TEXT"];

/// Version 80 adds the nullable `space_settings.limits_json` column holding
/// the Space's concurrency-limit overrides.
///
/// The column is additive and nullable, so a schema 79 reader keeps its
/// explicit column lists during a mixed-version rollout. Writers wait for
/// `min_reader_version` to reach this version before emitting
/// `EventKind::SpaceLimitsUpdated`.
pub const VERSION_EIGHTY_STATEMENTS: &[&str] =
    &["ALTER TABLE space_settings ADD COLUMN limits_json TEXT"];

/// Version 81 adds the nullable `tasks.state_reason` and
/// `tasks.state_history_json` columns for the honest Task lifecycle and its
/// bounded state-change timeline.
///
/// Both columns are additive and nullable, so a schema 80 reader keeps its
/// explicit column lists during a mixed-version rollout. Writers wait for
/// `min_reader_version` to reach this version before emitting
/// `TaskState::InProgress`, an unbound `Blocked`, or the `source` field on
/// `TaskStateChanged`.
pub const VERSION_EIGHTY_ONE_STATEMENTS: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN state_reason TEXT",
    "ALTER TABLE tasks ADD COLUMN state_history_json TEXT",
];

/// Version 82 adds the nullable `computers.app_grants_json` and
/// `computers.require_foreground_consent` application policy columns.
///
/// Both columns are additive and nullable, so a schema 81 reader keeps its
/// explicit column lists during a mixed-version rollout: a missing grant list
/// reads as no grants and a missing foreground policy reads as asking first.
/// Writers wait for `min_reader_version` to reach this version before emitting
/// `EventKind::ComputerAppGrantSet`, `EventKind::ComputerAppGrantRevoked`, and
/// `EventKind::ComputerAppForegroundPolicySet`.
pub const VERSION_EIGHTY_TWO_STATEMENTS: &[&str] = &[
    "ALTER TABLE computers ADD COLUMN app_grants_json TEXT",
    "ALTER TABLE computers ADD COLUMN require_foreground_consent INTEGER",
];
/// Version 83 adds the `deferred_wakes` auxiliary table and its due-time and
/// conversation lookup indexes for per-Conversation/Thread one-shot deferred
/// self-wakes (`schedule_wake`).
///
/// The table is additive and written directly beside the record (never
/// projected from events), so a schema 82 reader keeps working during a
/// mixed-version rollout.
pub const VERSION_EIGHTY_THREE_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS deferred_wakes (\
        bot_id TEXT NOT NULL, \
        chat_id TEXT NOT NULL, \
        thread_key TEXT NOT NULL, \
        thread_id TEXT, \
        acting_user_id TEXT NOT NULL, \
        origin_run_id TEXT NOT NULL, \
        origin_message_id TEXT NOT NULL, \
        origin_automation_id TEXT, \
        origin_attended INTEGER NOT NULL DEFAULT 0, \
        externally_tainted INTEGER NOT NULL DEFAULT 0, \
        reason TEXT NOT NULL, \
        due_at BIGINT, \
        consecutive_wakes INTEGER NOT NULL DEFAULT 0, \
        status TEXT NOT NULL, \
        created_at BIGINT NOT NULL, \
        updated_at BIGINT NOT NULL, \
        PRIMARY KEY (bot_id, chat_id, thread_key))",
    "CREATE INDEX IF NOT EXISTS deferred_wakes_due ON deferred_wakes(status, due_at)",
    "CREATE INDEX IF NOT EXISTS deferred_wakes_chat ON deferred_wakes(chat_id, thread_key, status)",
];

/// Version 84 adds the Thread/Task archive columns and the Task state-change
/// timestamp.
///
/// `threads.archived_at` is the single archive carrier; `tasks.archived_at`
/// mirrors it for a Task bound 1:1 to the Thread; `tasks.state_changed_at`
/// records when a Task last entered another state and falls back to its
/// Thread's last activity (or its creation time for old rows). The columns are
/// additive and nullable, so a schema 83 reader keeps its explicit column
/// lists during a mixed-version rollout. Writers wait for
/// `min_reader_version` to reach this version before emitting
/// `EventKind::ThreadArchived`.
pub const VERSION_EIGHTY_FOUR_STATEMENTS: &[&str] = &[
    "ALTER TABLE threads ADD COLUMN archived_at BIGINT",
    "ALTER TABLE tasks ADD COLUMN archived_at BIGINT",
    "ALTER TABLE tasks ADD COLUMN state_changed_at BIGINT",
    "CREATE INDEX threads_group_archived_activity ON threads(group_id, archived_at, last_activity_seq DESC)",
    "CREATE INDEX tasks_group_archived ON tasks(group_id, archived_at)",
    "UPDATE tasks SET state_changed_at = COALESCE((SELECT t.last_activity FROM threads t WHERE t.group_id = tasks.group_id AND t.thread_id = tasks.thread_id), created) WHERE state_changed_at IS NULL",
];

/// Version 85 adds no SQL objects: it advances the Space schema for the
/// event-only `RunFinished.stop_cause` and `TaskState::Paused` changes. The
/// writers gate those values on `min_reader_version` reaching this version.
pub const VERSION_EIGHTY_FIVE_STATEMENTS: &[&str] = &[];

/// Version 86 adds the nullable `mcps.user_oauth_clients_json` column holding
/// each member's personal OAuth client override on a Space server.
///
/// The column is additive and nullable, so a schema 85 reader keeps its
/// explicit column lists and the existing `mcps.oauth_client_json` shape stays
/// untouched. Writers wait for `min_reader_version` to reach this version
/// before emitting `McpOAuthClientSet`/`McpOAuthClientCleared` with `user`,
/// because a schema 85 reader refuses the unknown field.
pub const VERSION_EIGHTY_SIX_STATEMENTS: &[&str] =
    &["ALTER TABLE mcps ADD COLUMN user_oauth_clients_json TEXT"];

/// Version 87 adds the work progress columns on `threads` and `chats`.
///
/// `threads.plan_json`, `threads.plan_updated_at`, and
/// `threads.plan_updated_by` hold one Group or Board Thread's work progress;
/// `chats.work_plan_json` and `chats.work_plan_updated_at` hold a 1:1 Chat's
/// work progress. The legacy `chats.plan_json` column stays for N-1 readers
/// and still carries the derived `PlanProgress`. The columns are additive and
/// nullable, so a schema 86 reader keeps its explicit column lists during a
/// mixed-version rollout.
pub const VERSION_EIGHTY_SEVEN_STATEMENTS: &[&str] = &[
    "ALTER TABLE threads ADD COLUMN plan_json TEXT",
    "ALTER TABLE threads ADD COLUMN plan_updated_at BIGINT",
    "ALTER TABLE threads ADD COLUMN plan_updated_by TEXT",
    "ALTER TABLE chats ADD COLUMN work_plan_json TEXT",
    "ALTER TABLE chats ADD COLUMN work_plan_updated_at BIGINT",
];
/// Backfills one Space's schema 84 `tasks.state_changed_at` from each bound
/// Thread's last activity (or the Task's creation time when no Thread row
/// exists), leaving already-populated timestamps untouched.
///
/// PostgreSQL callers must run inside a transaction with the Space's
/// `neha.space_id` scope set and pass a Space-scoped [`DbExec`] so the update
/// satisfies forced row-level security under a `NOBYPASSRLS` role. SQLite
/// runs the same fallback without the tenant column.
pub async fn backfill_task_state_changed_at(exec: &mut DbExec<'_>) -> Result<u64, SchemaError> {
    let mut query = exec.sql();
    if exec.dialect().is_postgres() {
        query
            .push(
                "UPDATE tasks SET state_changed_at = COALESCE((SELECT t.last_activity \
                 FROM threads t WHERE t.space_id = tasks.space_id \
                 AND t.group_id = tasks.group_id AND t.thread_id = tasks.thread_id), \
                 tasks.created) WHERE ",
            )
            .where_space_of("tasks")
            .push("tasks.state_changed_at IS NULL");
    } else {
        query.push(
            "UPDATE tasks SET state_changed_at = COALESCE((SELECT t.last_activity \
             FROM threads t WHERE t.group_id = tasks.group_id \
             AND t.thread_id = tasks.thread_id), tasks.created) \
             WHERE tasks.state_changed_at IS NULL",
        );
    }
    exec.execute(query).await.map_err(schema_database)
}
fn parse_workspace_meta_seq(value: &str, key: &str) -> Result<Seq, SchemaError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SchemaError::Database(format!(
            "{key} is not a valid cursor"
        )));
    }
    value
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| SchemaError::Database(format!("{key} is not a valid cursor")))
}

/// Normalizes one Bot workspace folder name for the reservation primary key.
///
/// Full Unicode lowercase, matching `derive_bot_workspace_dir` so `"Über"` and
/// `"über"` collide on every platform.
#[must_use]
pub fn normalize_bot_workspace_folder(folder: &str) -> String {
    folder.to_lowercase()
}

/// Computes the normalized schema 70 `bot_workspace_dir_reservations` rows
/// from the canonical `bots`/`computers` tables and the retired legacy
/// `meta.used_bot_workspace_dirs*` markers.
///
/// Inputs mirror the retired Hot State hydration rules with full Unicode
/// lowercase normalization:
/// - the raw per-Computer maps and owner maps are normalized;
/// - a missing or lagging `used_bot_workspace_dirs_complete_seq`, missing
///   maps, or any flat name / live Bot folder the maps cannot prove triggers
///   the conservative `reserve_legacy_bot_workspace_dirs` expansion over the
///   Computers that exist now (so former Computers of moved Bots are never
///   resurrected);
/// - live Bots always reserve their effective folder on their current
///   Computer and own it there.
#[allow(clippy::too_many_arguments)]
pub fn workspace_dir_reservations_from_legacy(
    computers: &[String],
    bots: &[(String, String, Option<String>)],
    flat_json: Option<&str>,
    by_computer_json: Option<&str>,
    owners_by_computer_json: Option<&str>,
    complete_seq: Option<&str>,
    last_seq: Option<&str>,
) -> Result<BTreeMap<(String, String), Option<String>>, SchemaError> {
    let flat: Vec<String> = match flat_json {
        Some(value) => serde_json::from_str(value).map_err(|_| {
            SchemaError::Database("used_bot_workspace_dirs is not a folder list".to_owned())
        })?,
        None => Vec::new(),
    };
    let raw_by_computer: BTreeMap<String, BTreeSet<String>> = match by_computer_json {
        Some(value) => serde_json::from_str(value).map_err(|_| {
            SchemaError::Database(
                "used_bot_workspace_dirs_by_computer is not a Computer folder map".to_owned(),
            )
        })?,
        None => BTreeMap::new(),
    };
    let raw_owners: BTreeMap<String, BTreeMap<String, String>> = match owners_by_computer_json {
        Some(value) => serde_json::from_str(value).map_err(|_| {
            SchemaError::Database(
                "used_bot_workspace_dir_owners_by_computer is not a Computer folder owner map"
                    .to_owned(),
            )
        })?,
        None => BTreeMap::new(),
    };
    let flat: BTreeSet<String> = flat
        .into_iter()
        .map(|folder| normalize_bot_workspace_folder(&folder))
        .collect();
    let mut by_computer: BTreeMap<String, BTreeSet<String>> = raw_by_computer
        .into_iter()
        .map(|(computer, folders)| {
            (
                computer,
                folders
                    .into_iter()
                    .map(|folder| normalize_bot_workspace_folder(&folder))
                    .collect(),
            )
        })
        .collect();
    let mut owners: BTreeMap<String, BTreeMap<String, String>> = raw_owners
        .into_iter()
        .map(|(computer, owners)| {
            (
                computer,
                owners
                    .into_iter()
                    .map(|(folder, owner)| (normalize_bot_workspace_folder(&folder), owner))
                    .collect(),
            )
        })
        .collect();
    let existing: BTreeSet<String> = computers.iter().cloned().collect();
    let complete_seq = complete_seq
        .map(|value| parse_workspace_meta_seq(value, "used_bot_workspace_dirs_complete_seq"))
        .transpose()?;
    let last_seq = last_seq
        .map(|value| parse_workspace_meta_seq(value, "last_seq"))
        .transpose()
        .ok()
        .flatten();
    let mut live: Vec<(String, String, String)> = bots
        .iter()
        .map(|(bot, computer, workspace_dir)| {
            let folder =
                normalize_bot_workspace_folder(workspace_dir.as_deref().unwrap_or(bot.as_str()));
            (bot.clone(), computer.clone(), folder)
        })
        .collect();
    // Hydration visited `State::bots` (a `BTreeMap` keyed by Bot id) and
    // overwrote earlier owners; sort so the same Bot wins deterministically.
    live.sort();

    let mut legacy = last_seq.is_none() || complete_seq != last_seq;
    legacy |= by_computer.is_empty() || owners.is_empty();
    if !legacy {
        legacy = flat.iter().any(|folder| {
            !by_computer.values().any(|folders| folders.contains(folder))
                || !owners.values().any(|owners| owners.contains_key(folder))
        });
    }
    if !legacy {
        legacy = live.iter().any(|(bot, computer, folder)| {
            !by_computer
                .get(computer)
                .is_some_and(|folders| folders.contains(folder))
                || owners.get(computer).and_then(|owners| owners.get(folder)) != Some(bot)
        });
    }

    for (bot, computer, folder) in &live {
        by_computer
            .entry(computer.clone())
            .or_default()
            .insert(folder.clone());
        owners
            .entry(computer.clone())
            .or_default()
            .insert(folder.clone(), bot.clone());
    }

    if legacy {
        let mut all_flat = flat;
        for (_, _, folder) in &live {
            all_flat.insert(folder.clone());
        }
        if !all_flat.is_empty() && !existing.is_empty() {
            let mut live_owner: BTreeMap<String, Option<String>> = BTreeMap::new();
            for (bot, _, folder) in &live {
                live_owner
                    .entry(folder.clone())
                    .and_modify(|owner| *owner = None)
                    .or_insert_with(|| Some(bot.clone()));
            }
            for computer in &existing {
                for folder in &all_flat {
                    by_computer
                        .entry(computer.clone())
                        .or_default()
                        .insert(folder.clone());
                    if let Some(Some(owner)) = live_owner.get(folder) {
                        owners
                            .entry(computer.clone())
                            .or_default()
                            .entry(folder.clone())
                            .or_insert_with(|| owner.clone());
                    }
                }
            }
        }
    }

    let mut rows = BTreeMap::new();
    for computer in &existing {
        let Some(folders) = by_computer.get(computer) else {
            continue;
        };
        for folder in folders {
            let owner = owners
                .get(computer)
                .and_then(|owners| owners.get(folder))
                .cloned();
            rows.insert((computer.clone(), folder.clone()), owner);
        }
    }
    Ok(rows)
}

/// Renders the retired legacy `meta.used_bot_workspace_dirs*` JSON maps from
/// the normalized schema 70 reservation rows, for the N-1 bridge only.
pub fn legacy_workspace_dir_meta_json(
    rows: &[(String, String, Option<String>)],
) -> Result<(String, String, String), SchemaError> {
    let mut flat: BTreeSet<String> = BTreeSet::new();
    let mut by_computer: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut owners: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (computer, folder, owner) in rows {
        flat.insert(folder.clone());
        by_computer
            .entry(computer.clone())
            .or_default()
            .insert(folder.clone());
        if let Some(owner) = owner {
            owners
                .entry(computer.clone())
                .or_default()
                .insert(folder.clone(), owner.clone());
        }
    }
    let encode = |error: serde_json::Error| {
        SchemaError::Database(format!(
            "used Bot folder metadata is not encodable: {error}"
        ))
    };
    Ok((
        serde_json::to_string(&flat).map_err(encode)?,
        serde_json::to_string(&by_computer).map_err(encode)?,
        serde_json::to_string(&owners).map_err(encode)?,
    ))
}

/// Reads the schema 70 reservation rows for the current Space.
pub async fn read_workspace_dir_reservation_rows(
    exec: &mut DbExec<'_>,
) -> Result<Vec<(String, String, Option<String>)>, SchemaError> {
    let mut q = exec.sql();
    q.push(
        "SELECT computer_id, folder_name, owner_bot_id \
            FROM bot_workspace_dir_reservations",
    )
    .where_space_only();
    let rows = exec.fetch_all(q).await.map_err(schema_database)?;
    let mut reservations = Vec::with_capacity(rows.len());
    for row in rows {
        reservations.push((
            row.get_str("computer_id").map_err(schema_database)?,
            row.get_str("folder_name").map_err(schema_database)?,
            row.get_opt_str("owner_bot_id").map_err(schema_database)?,
        ));
    }
    reservations.sort();
    Ok(reservations)
}

/// Writes the legacy workspace markers when offline migration targets an
/// expanded database whose minimum reader still predates schema 70.
pub async fn rewrite_legacy_workspace_dir_meta(
    exec: &mut DbExec<'_>,
    seq: &str,
) -> Result<(), SchemaError> {
    let rows = read_workspace_dir_reservation_rows(exec).await?;
    let (flat, by_computer, owners) = legacy_workspace_dir_meta_json(&rows)?;
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'used_bot_workspace_dirs', ")
        .bind(flat)
        .push("), (")
        .bind_space_col()
        .push("'used_bot_workspace_dirs_by_computer', ")
        .bind(by_computer)
        .push("), (")
        .bind_space_col()
        .push("'used_bot_workspace_dir_owners_by_computer', ")
        .bind(owners)
        .push("), (")
        .bind_space_col()
        .push("'used_bot_workspace_dirs_complete_seq', ")
        .bind(seq)
        .push(")");
    q.on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await.map_err(schema_database)?;
    Ok(())
}

/// Sets `meta.workspace_dir_table_seq` equal to the record cursor.
pub async fn set_workspace_dir_table_seq(
    exec: &mut DbExec<'_>,
    last_seq: Option<&str>,
) -> Result<(), SchemaError> {
    match last_seq {
        Some(seq) => {
            let mut q = exec.sql();
            q.push("INSERT INTO meta (")
                .push_space_col()
                .push("key, value) VALUES (")
                .bind_space_col()
                .push("'workspace_dir_table_seq', ")
                .bind(seq)
                .push(")");
            q.on_conflict(&["key"])
                .push(" DO UPDATE SET value = excluded.value");
            exec.execute(q).await.map_err(schema_database)?;
        }
        None => {
            let mut q = exec.sql();
            q.push("DELETE FROM meta WHERE ")
                .where_space()
                .push("key = 'workspace_dir_table_seq'");
            exec.execute(q).await.map_err(schema_database)?;
        }
    }
    Ok(())
}

/// Reads `last_seq` and aligns `meta.workspace_dir_table_seq`.
pub async fn sync_workspace_dir_table_seq_from_meta(
    exec: &mut DbExec<'_>,
) -> Result<Option<String>, SchemaError> {
    let last_seq = crate::store::auxiliary::read_last_seq(exec)
        .await
        .map_err(|error| SchemaError::Database(error.to_string()))?;
    let last_seq = last_seq.to_string();
    set_workspace_dir_table_seq(exec, Some(&last_seq)).await?;
    Ok(Some(last_seq))
}

/// Rebuilds the schema 70 reservation rows for the current Space from the
/// canonical `bots`/`computers` tables and the legacy
/// `meta.used_bot_workspace_dirs*` markers, then aligns
/// `meta.workspace_dir_table_seq` to `last_seq`.
///
/// Used by the SQLite v69 -> v70 migration, PostgreSQL `--expand`,
/// `open()`/`--contract` reconciliation, and the offline `migrate-db`
/// backfill for an N-1/N-2 SQLite source.
pub async fn backfill_workspace_dir_reservations(
    exec: &mut DbExec<'_>,
) -> Result<usize, SchemaError> {
    let mut bots_q = exec.sql();
    bots_q
        .push("SELECT bot_id, computer_id, workspace_dir FROM bots")
        .where_space_only();
    let bot_rows = exec.fetch_all(bots_q).await.map_err(schema_database)?;
    let mut bots = Vec::with_capacity(bot_rows.len());
    for row in bot_rows {
        bots.push((
            row.get_str("bot_id").map_err(schema_database)?,
            row.get_str("computer_id").map_err(schema_database)?,
            row.get_opt_str("workspace_dir").map_err(schema_database)?,
        ));
    }
    let mut computers_q = exec.sql();
    computers_q
        .push("SELECT computer_id FROM computers")
        .where_space_only();
    let computer_rows = exec.fetch_all(computers_q).await.map_err(schema_database)?;
    let mut computers = Vec::with_capacity(computer_rows.len());
    for row in computer_rows {
        computers.push(row.get_str("computer_id").map_err(schema_database)?);
    }
    let mut meta_q = exec.sql();
    meta_q
        .push("SELECT key, value FROM meta WHERE ")
        .where_space()
        .push(
            "key IN ('used_bot_workspace_dirs', \
             'used_bot_workspace_dirs_by_computer', \
             'used_bot_workspace_dir_owners_by_computer', \
             'used_bot_workspace_dirs_complete_seq')",
        );
    let meta_rows = exec.fetch_all(meta_q).await.map_err(schema_database)?;
    let mut flat = None;
    let mut by_computer = None;
    let mut owners_by_computer = None;
    let mut complete_seq = None;
    for row in meta_rows {
        let key = row.get_str("key").map_err(schema_database)?;
        let value = row.get_str("value").map_err(schema_database)?;
        match key.as_str() {
            "used_bot_workspace_dirs" => flat = Some(value),
            "used_bot_workspace_dirs_by_computer" => by_computer = Some(value),
            "used_bot_workspace_dir_owners_by_computer" => owners_by_computer = Some(value),
            "used_bot_workspace_dirs_complete_seq" => complete_seq = Some(value),
            _ => {}
        }
    }
    let last_seq = crate::store::auxiliary::read_last_seq(exec)
        .await
        .map_err(|error| SchemaError::Database(error.to_string()))?
        .to_string();
    let reservations = workspace_dir_reservations_from_legacy(
        &computers,
        &bots,
        flat.as_deref(),
        by_computer.as_deref(),
        owners_by_computer.as_deref(),
        complete_seq.as_deref(),
        Some(&last_seq),
    )?;
    let mut delete_q = exec.sql();
    delete_q
        .push("DELETE FROM bot_workspace_dir_reservations")
        .where_space_only();
    exec.execute(delete_q).await.map_err(schema_database)?;
    for ((computer, folder), owner) in &reservations {
        let mut q = exec.sql();
        q.push("INSERT INTO bot_workspace_dir_reservations (")
            .push_space_col()
            .push("computer_id, folder_name, owner_bot_id) VALUES (")
            .bind_space_col()
            .bind(computer.as_str())
            .push(", ")
            .bind(folder.as_str())
            .push(", ")
            .bind(owner.clone())
            .push(")");
        exec.execute(q).await.map_err(schema_database)?;
    }
    set_workspace_dir_table_seq(exec, Some(&last_seq)).await?;
    Ok(reservations.len())
}

/// The statements for each schema version after the schema 69 baseline, in
/// upgrade order.
const MIGRATIONS: [&[&str]; (SCHEMA_VERSION - OLDEST_SUPPORTED_SCHEMA_VERSION) as usize] = [
    VERSION_SEVENTY_STATEMENTS,
    VERSION_SEVENTY_ONE_STATEMENTS,
    VERSION_SEVENTY_TWO_STATEMENTS,
    VERSION_SEVENTY_THREE_STATEMENTS,
    VERSION_SEVENTY_FOUR_STATEMENTS,
    VERSION_SEVENTY_FIVE_STATEMENTS,
    VERSION_SEVENTY_SIX_STATEMENTS,
    VERSION_SEVENTY_SEVEN_STATEMENTS,
    VERSION_SEVENTY_EIGHT_STATEMENTS,
    VERSION_SEVENTY_NINE_STATEMENTS,
    VERSION_EIGHTY_STATEMENTS,
    VERSION_EIGHTY_ONE_STATEMENTS,
    VERSION_EIGHTY_TWO_STATEMENTS,
    VERSION_EIGHTY_THREE_STATEMENTS,
    VERSION_EIGHTY_FOUR_STATEMENTS,
    VERSION_EIGHTY_FIVE_STATEMENTS,
    VERSION_EIGHTY_SIX_STATEMENTS,
    VERSION_EIGHTY_SEVEN_STATEMENTS,
];

async fn read_version_and_gate(
    connection: &mut SqliteConnection,
) -> Result<(i64, Option<i64>), SchemaError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if version > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    let stored_min_reader_version = read_min_reader_version(connection).await?;
    let min_reader_version = stored_min_reader_version.unwrap_or(version);
    if min_reader_version > SCHEMA_VERSION {
        return Err(SchemaError::ReaderTooNew {
            found: min_reader_version,
            supported: SCHEMA_VERSION,
        });
    }
    Ok((version, stored_min_reader_version))
}

/// Verifies that a current SQLite Space carries every required
/// auxiliary table, column, and index. Older schema versions are allowed to
/// lack the later additive objects and are upgraded by [`migrate`], so the
/// check is a no-op unless `PRAGMA user_version` is already current.
pub(crate) async fn verify_current_sqlite_catalog(
    connection: &mut SqliteConnection,
) -> Result<(), SchemaError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .map_err(schema_database)?;
    if version != SCHEMA_VERSION {
        return Ok(());
    }
    verify_sqlite_catalog(connection).await
}

/// Verifies the required auxiliary catalog without consulting the schema
/// version; used by an in-flight upgrade before the version header advances.
async fn verify_sqlite_catalog(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type IN ('table', 'view')")
            .fetch_all(&mut *connection)
            .await
            .map_err(schema_database)?;
    let mut missing = Vec::new();
    for table in REQUIRED_AUXILIARY_TABLES {
        if !tables.iter().any(|present| present == table) {
            missing.push(format!("table {table}"));
        }
    }
    for (table, columns) in REQUIRED_AUXILIARY_COLUMNS {
        if !tables.iter().any(|present| present == table) {
            continue;
        }
        let present: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&mut *connection)
        .await
        .map_err(schema_database)?;
        for column in *columns {
            if !present.iter().any(|name| name == column) {
                missing.push(format!("column {table}.{column}"));
            }
        }
    }
    let indexes: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index'")
            .fetch_all(&mut *connection)
            .await
            .map_err(schema_database)?;
    for (index, table) in REQUIRED_AUXILIARY_INDEXES {
        if tables.iter().any(|present| present == table)
            && !indexes.iter().any(|present| present == index)
        {
            missing.push(format!("index {index}"));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(SchemaError::Database(format!(
            "the SQLite Space schema {SCHEMA_VERSION} is missing required auxiliary objects: {}; restore a supported backup or rebuild the Space schema",
            missing.join(", ")
        )))
    }
}

/// Checks whether an existing SQLite database is already at [`SCHEMA_VERSION`]
/// and readable by this build, without opening a write transaction.
///
/// Rejects databases that are newer than [`SCHEMA_VERSION`] or require a newer
/// reader (`min_reader_version > SCHEMA_VERSION`). Returns `Ok(false)` when
/// the caller must run [`migrate`] to create, upgrade, or record the reader
/// gate.
pub async fn verify_current_reader(connection: &mut SqliteConnection) -> Result<bool, SchemaError> {
    let (version, stored_min_reader_version) = read_version_and_gate(connection).await?;
    if version == SCHEMA_VERSION {
        verify_current_sqlite_catalog(connection).await?;
    }
    Ok(version == SCHEMA_VERSION && stored_min_reader_version.is_some())
}

fn unsupported_version(version: i64) -> SchemaError {
    SchemaError::Database(format!(
        "unsupported SQLite Space schema version {version}; supported versions are \
         {OLDEST_SUPPORTED_SCHEMA_VERSION} through {SCHEMA_VERSION}; restore a supported \
         backup or open it with the supported baseline build"
    ))
}

async fn record_current_reader(
    connection: &mut SqliteConnection,
    replace: bool,
) -> Result<(), SchemaError> {
    let statement = if replace {
        "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value"
    } else {
        "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
         ON CONFLICT(key) DO NOTHING"
    };
    sqlx::query(statement)
        .bind(SCHEMA_VERSION.to_string())
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

const SQLITE_RUNS_STANDING_ACTIVE_INDEX: &str = "CREATE INDEX runs_standing_active ON runs(standing_work_id, seq) WHERE origin IN ('automation', 'standing_work') AND status IN ('queued', 'running', 'waiting')";

async fn runs_standing_active_needs_recreate(
    connection: &mut SqliteConnection,
) -> Result<bool, SchemaError> {
    let sql: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'runs_standing_active'",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(sql.is_none_or(|ddl| !ddl.contains("'automation'") || !ddl.contains("'standing_work'")))
}

async fn recreate_runs_standing_active(
    connection: &mut SqliteConnection,
) -> Result<(), SchemaError> {
    sqlx::query("DROP INDEX IF EXISTS runs_standing_active")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    sqlx::query(SQLITE_RUNS_STANDING_ACTIVE_INDEX)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates or upgrades the Space database.
///
/// A current database that already records its reader gate opens without a
/// write transaction. A version 0 database receives `BASELINE_V69_STATEMENTS`
/// and then the additive migration steps; schema 69 and schema 70 databases
/// receive only the additive steps they are missing. A database older than
/// `OLDEST_SUPPORTED_SCHEMA_VERSION` is refused.
pub async fn migrate(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let (version, stored_min_reader_version) = read_version_and_gate(connection).await?;
    if version == SCHEMA_VERSION {
        verify_current_sqlite_catalog(connection).await?;
        let needs_standing_index = runs_standing_active_needs_recreate(connection).await?;
        if stored_min_reader_version.is_some() && !needs_standing_index {
            return Ok(());
        }
        let mut transaction = connection
            .begin()
            .await
            .map_err(crate::schema::schema_database)?;
        if stored_min_reader_version.is_none() {
            ensure_pre_retirement_sqlite_trust(
                &mut transaction,
                version,
                stored_min_reader_version,
            )
            .await?;
        }
        if needs_standing_index {
            recreate_runs_standing_active(&mut transaction).await?;
        }
        if stored_min_reader_version.is_none() {
            record_current_reader(&mut transaction, false).await?;
        }
        transaction
            .commit()
            .await
            .map_err(crate::schema::schema_database)?;
        return Ok(());
    }
    if version > 0 && version < OLDEST_SUPPORTED_SCHEMA_VERSION {
        return Err(unsupported_version(version));
    }
    let start = if version == 0 {
        0
    } else {
        usize::try_from(version - OLDEST_SUPPORTED_SCHEMA_VERSION)
            .map_err(|_| unsupported_version(version))?
    };
    let remaining = MIGRATIONS
        .get(start..)
        .ok_or_else(|| unsupported_version(version))?;
    let mut transaction = connection
        .begin()
        .await
        .map_err(crate::schema::schema_database)?;
    if version > 0 {
        ensure_pre_retirement_sqlite_trust(&mut transaction, version, stored_min_reader_version)
            .await?;
    }
    if version == 0 {
        for statement in BASELINE_V69_STATEMENTS {
            sqlx::query(sqlx::AssertSqlSafe(*statement))
                .execute(&mut *transaction)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    for statements in remaining {
        for statement in *statements {
            sqlx::query(sqlx::AssertSqlSafe(*statement))
                .execute(&mut *transaction)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    if version > 0 && runs_standing_active_needs_recreate(&mut transaction).await? {
        recreate_runs_standing_active(&mut transaction).await?;
    }
    if version < BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
        backfill_workspace_dir_reservations(&mut DbExec::Sqlite(&mut transaction)).await?;
    }
    if version < MEMORY_TOMBSTONES_SCHEMA_VERSION {
        // Seed tombstones from the retained record so removals of already
        // pruned Memory entries keep blocking compaction at schema 76.
        crate::projection::backfill_memory_tombstones(&mut DbExec::Sqlite(&mut transaction))
            .await
            .map_err(|error| match error {
                crate::store::SqlError::Database(error) => schema_database(error),
                other => SchemaError::Database(other.to_string()),
            })?;
    }
    if version < EVENT_FACTS_SCHEMA_VERSION {
        // Seed the schema 77 event-fact columns and run_steers table from the
        // retained record. A pre-77 writer never populated them.
        crate::projection::backfill_event_facts(&mut DbExec::Sqlite(&mut transaction))
            .await
            .map_err(|error| match error {
                crate::store::SqlError::Database(error) => schema_database(error),
                other => SchemaError::Database(other.to_string()),
            })?;
        crate::projection::backfill_run_steers(&mut DbExec::Sqlite(&mut transaction))
            .await
            .map_err(|error| match error {
                crate::store::SqlError::Database(error) => schema_database(error),
                other => SchemaError::Database(other.to_string()),
            })?;
    }
    if version < COMMAND_ACTOR_SCHEMA_VERSION {
        // Seed each pre-78 receipt's actor from its legacy `result["user"]`
        // marker. A row whose marker is absent or malformed keeps `NULL`, and
        // the update never overwrites a value a newer writer already stored.
        crate::store::backfill_command_actor_ids(&mut DbExec::Sqlite(&mut transaction))
            .await
            .map_err(|error| match error {
                crate::store::SqlError::Database(error) => schema_database(error),
                other => SchemaError::Database(other.to_string()),
            })?;
    }
    verify_sqlite_catalog(&mut transaction).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {SCHEMA_VERSION}"
    )))
    .execute(&mut *transaction)
    .await
    .map_err(crate::schema::schema_database)?;
    record_current_reader(&mut transaction, true).await?;
    transaction
        .commit()
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Refuses to advance an existing pre-78 SQLite Space across the marker
/// retirement gate when its saved markers are missing, lagging, or interrupted.
///
/// `Store::open` runs `schema::migrate` before `ProjectedStore::open` inspects
/// `ProjectionMetadata`. Once `migrate` sets `meta.min_reader_version = 78`,
/// `manifest.rs` treats `projection_seq` as retired; verifying the pre-78 trust
/// markers before mutating the schema keeps an untrusted database untouched and
/// refuses cleanly instead of silently promoting lagging tables to `Trusted`.
async fn ensure_pre_retirement_sqlite_trust(
    transaction: &mut SqliteConnection,
    version: i64,
    stored_min_reader_version: Option<i64>,
) -> Result<(), SchemaError> {
    if version >= neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION
        && neha_record::projection::projection_markers_retired(stored_min_reader_version)
    {
        return Ok(());
    }
    let has_meta: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'")
            .fetch_optional(&mut *transaction)
            .await
            .map_err(crate::schema::schema_database)?;
    if has_meta.is_none() {
        return Ok(());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM meta \
         WHERE key IN ('last_seq', 'floor_seq', 'projection_seq', 'rebuild_cursor')",
    )
    .fetch_all(&mut *transaction)
    .await
    .map_err(crate::schema::schema_database)?;

    let mut last_seq_raw: Option<String> = None;
    let mut floor_seq_raw: Option<String> = None;
    let mut projection_seq_raw: Option<String> = None;
    let mut rebuild_cursor: Option<String> = None;
    for (key, value) in rows {
        match key.as_str() {
            "last_seq" => last_seq_raw = Some(value),
            "floor_seq" => floor_seq_raw = Some(value),
            "projection_seq" => projection_seq_raw = Some(value),
            "rebuild_cursor" => rebuild_cursor = Some(value),
            _ => {}
        }
    }
    let last_seq = match last_seq_raw.as_deref() {
        Some(raw) => parse_pre_retirement_seq(raw, "last_seq")?,
        None => Seq::ZERO,
    };
    verify_pre_retirement_trust_markers(
        last_seq,
        floor_seq_raw.as_deref(),
        projection_seq_raw.as_deref(),
        rebuild_cursor.as_deref(),
    )
}

fn parse_pre_retirement_seq(raw: &str, name: &str) -> Result<Seq, SchemaError> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SchemaError::Refused(format!(
            "the saved {name} is unreadable"
        )));
    }
    raw.parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| SchemaError::Refused(format!("the saved {name} is unreadable")))
}

/// Verifies that a pre-78 Space's saved projection markers (`floor_seq`,
/// `projection_seq`, `rebuild_cursor`) certify its `last_seq` before
/// retiring `projection_seq` at schema 78.
pub fn verify_pre_retirement_trust_markers(
    last_seq: Seq,
    floor_seq_raw: Option<&str>,
    projection_seq_raw: Option<&str>,
    rebuild_cursor: Option<&str>,
) -> Result<(), SchemaError> {
    if rebuild_cursor.is_some() {
        return Err(SchemaError::Refused(
            "previous projection rebuild did not finish".to_owned(),
        ));
    }
    let floor_seq = match floor_seq_raw {
        Some(raw) => parse_pre_retirement_seq(raw, "floor_seq")?,
        None => Seq::ZERO,
    };
    if floor_seq > last_seq {
        return Err(SchemaError::Refused(format!(
            "floor_seq {} exceeds last_seq {}",
            floor_seq.as_i64(),
            last_seq.as_i64(),
        )));
    }
    if last_seq == Seq::ZERO {
        return Ok(());
    }
    let Some(marker) = projection_seq_raw else {
        return Err(SchemaError::Refused(
            "the saved state cursor is missing".to_owned(),
        ));
    };
    let projection_seq = parse_pre_retirement_seq(marker, "state cursor")?;
    if projection_seq > last_seq {
        return Err(SchemaError::Refused(format!(
            "the saved state cursor {projection_seq:?} is ahead of last_seq {last_seq:?}",
        )));
    }
    if projection_seq < floor_seq {
        return Err(SchemaError::Refused(format!(
            "the saved state cursor {projection_seq:?} is behind pruned floor_seq {floor_seq:?}",
        )));
    }
    if projection_seq != last_seq {
        return Err(SchemaError::Refused(format!(
            "the saved state cursor {projection_seq:?} does not match last_seq {last_seq:?}",
        )));
    }
    Ok(())
}

async fn read_min_reader_version(
    connection: &mut SqliteConnection,
) -> Result<Option<i64>, SchemaError> {
    let has_meta: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if has_meta.is_none() {
        return Ok(None);
    }
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    stored
        .map(|value| {
            value
                .parse::<i64>()
                .map_err(|_| SchemaError::InvalidMinReaderVersion)
        })
        .transpose()
}

/// A pre-migrated, empty SQLite database shared by test processes.
///
/// `nextest` runs every test in its own process, so an in-memory cache cannot
/// skip the baseline DDL across tests. A template built once in `$TMPDIR` and
/// copied into each test's private home skips recreating the baseline tables
/// per fixture. The template is built through the real [`migrate`] path into
/// a sibling temporary file and published with an atomic rename, so a reader
/// never sees a partial database; every test still runs on its own copy.
///
/// A failed copy or a damaged template falls back to the real cold migration
/// in the caller, so tests never depend on the cache being present.
#[cfg(any(test, feature = "test-support"))]
pub mod sqlite_template {
    use std::path::{Path, PathBuf};

    use neha::id::Id;
    use sqlx::Connection as _;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};

    use super::{SCHEMA_VERSION, SchemaError, migrate, schema_database};

    const fn schema_fingerprint() -> u64 {
        // Hash the full schema module source so any change to the baseline,
        // migration steps, or meta markers invalidates the template file
        // automatically without manual lists that can drift.
        let bytes = include_bytes!("schema.rs");
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut index = 0;
        while index < bytes.len() {
            hash ^= bytes[index] as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            index += 1;
        }
        hash
    }

    /// The name of the template for this build's schema version and SQL.
    #[must_use]
    pub fn path() -> PathBuf {
        const FINGERPRINT: u64 = schema_fingerprint();
        std::env::temp_dir().join(format!(
            "neha-test-sqlite-template-v{SCHEMA_VERSION}-{FINGERPRINT:016x}.sqlite3"
        ))
    }

    /// Confirms a copied template connection is readable at [`SCHEMA_VERSION`]
    /// so test fixtures can skip recreating the baseline tables.
    pub async fn verify_copy(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .map_err(schema_database)?;
        if version != SCHEMA_VERSION {
            return Err(SchemaError::Database(format!(
                "template user_version {version} did not match {SCHEMA_VERSION}"
            )));
        }
        Ok(())
    }

    fn temp_sibling(template: &Path) -> PathBuf {
        let unique = Id::new();
        let name = template
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("neha-test-sqlite-template");
        template.with_file_name(format!(".{name}.{}.{unique}.tmp", std::process::id()))
    }

    fn remove_if_present(path: &Path) {
        let _ = std::fs::remove_file(path);
    }

    /// Removes a database and every SQLite sidecar file it may have left.
    pub fn remove_database_files(path: &Path) {
        remove_if_present(path);
        let base = path.as_os_str().to_string_lossy();
        for suffix in ["-wal", "-shm", "-journal"] {
            remove_if_present(Path::new(&format!("{base}{suffix}")));
        }
    }

    async fn build(path: &Path) -> bool {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Off);
        let Ok(mut connection) = SqliteConnection::connect_with(&options).await else {
            return false;
        };
        let migrated = migrate(&mut connection).await.is_ok();
        let checkpointed = migrated
            && sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_one(&mut connection)
                .await
                .is_ok_and(|(busy, _, _)| busy == 0);
        let closed = connection.close().await.is_ok();
        if !checkpointed || !closed {
            return false;
        }
        // Only publish a self-contained single-file template: a leftover
        // non-empty WAL sidecar would mean the checkpoint did not flush.
        let wal = PathBuf::from(format!("{}-wal", path.as_os_str().to_string_lossy()));
        !wal.exists()
    }

    async fn publish_template(template: &Path) -> bool {
        let temp = temp_sibling(template);
        if !build(&temp).await {
            remove_database_files(&temp);
            return false;
        }
        match std::fs::rename(&temp, template) {
            Ok(()) => true,
            Err(_) => {
                // Another process published a complete template first (on
                // Windows the rename fails when the destination exists).
                remove_database_files(&temp);
                std::fs::metadata(template)
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
            }
        }
    }

    fn copy_into(template: &Path, db_path: &Path) -> bool {
        if db_path.exists() {
            return false;
        }
        if let Some(parent) = db_path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return false;
        }
        let temp = temp_sibling(db_path);
        if std::fs::copy(template, &temp).is_err() {
            remove_if_present(&temp);
            return false;
        }
        // Never replace a database another opener created in the meantime.
        if db_path.exists() {
            remove_if_present(&temp);
            return false;
        }
        match std::fs::rename(&temp, db_path) {
            Ok(()) => true,
            Err(_) => {
                remove_if_present(&temp);
                false
            }
        }
    }

    /// Copies the prepared template to `db_path`, building it first if needed.
    ///
    /// Returns `false` when the caller must create the database itself; the
    /// template is an optimization, never a requirement.
    pub async fn copy_to(db_path: &Path) -> bool {
        let template = path();
        if let Ok(metadata) = std::fs::metadata(&template)
            && metadata.is_file()
            && metadata.len() > 0
            && copy_into(&template, db_path)
        {
            return true;
        }
        if !publish_template(&template).await {
            return false;
        }
        copy_into(&template, db_path)
    }
}

#[cfg(test)]
mod tests;
