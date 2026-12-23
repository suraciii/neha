//! Full PostgreSQL baseline schemas.
//!
//! PostgreSQL starts at the current baseline instead of replaying SQLite's
//! historical migrations. Every Space table carries `space_id` as its first
//! column and in every key. Application queries add explicit predicates, and
//! forced row-level security makes a missing or wrong scope fail closed.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use crate::schema::{
    EVENT_RETENTION_SCHEMA_VERSION, RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES,
    V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES,
    V51_TABLES, V52_TABLES, V54_TABLE_RENAMES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES,
    V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES,
};

/// Canonical PostgreSQL `to_regprocedure` signatures of the owner-owned
/// `SECURITY DEFINER` functions that guard all `events` deletions.
pub const EVENT_DELETE_GUARD_SIGNATURES: [&str; 3] = [
    "neha_purge_space_events(uuid)",
    "neha_purge_space_events_batch(uuid,integer)",
    "neha_prune_space_events(uuid,bigint,integer)",
];

/// The operational tables owner-owned cross-Space scan functions read.
pub const CROSS_SPACE_SCAN_TABLES: [&str; 4] = [
    "channel_connections",
    "space_leases",
    "space_next_wakeups",
    "space_worker_cleanups",
];

/// The owner-scoped policy that admits cross-Space SELECT scans only while a
/// `SECURITY DEFINER` function sets the transaction-local GUC.
pub const OWNER_CROSS_SPACE_SCAN_POLICY: &str = "neha_owner_cross_space_scan";

/// The canonical signatures of the additive cross-Space maintenance functions.
pub const DUE_WAKEUPS_FUNCTION: &str = "neha_due_wakeups(integer)";
pub const PENDING_WORKER_CLEANUPS_FUNCTION: &str = "neha_pending_worker_cleanups()";
pub const CHANNEL_POLL_CANDIDATES_FUNCTION: &str = "neha_channel_poll_candidates()";
/// Every additive cross-Space maintenance function, in installation order.
pub const CROSS_SPACE_SCAN_FUNCTIONS: [&str; 3] = [
    DUE_WAKEUPS_FUNCTION,
    PENDING_WORKER_CLEANUPS_FUNCTION,
    CHANNEL_POLL_CANDIDATES_FUNCTION,
];

/// Oldest Space schema version accepted by this build for online startup and
/// rolling `--expand`/`--contract`.
///
/// The supported rollout window is N-2: every supported baseline already
/// contains the contracted schema 62 tables and index plus the schema 63
/// `digest_watermarks` table, schema 64 `p2p_peers` table, and schema 65
/// `bot_template_links` objects and schema 66 web-search columns, so only the
/// additive schema 67 lookup indexes and schema 68 update policy are installed
/// by `--expand`.
pub const OLDEST_SUPPORTED_SPACE_VERSION: i64 = SCHEMA_VERSION - 2;

/// Every retired Space table that may still exist on pre-contract databases.
///
/// Pre-contract expand, security enforcement, and cold-Space purge cover all
/// retired tables (including `proj_message_cursors`, retired in schema 51;
/// `space_entities`, retired in schema 53; and the 14 legacy `proj_*` tables,
/// superseded by clean canonical names in schema 54 while N-1/N-2 Pods still
/// read and write them through bidirectional mirror triggers until `--contract`
/// drops them).
pub const RETIRED_SPACE_TABLES: [&str; 24] = [
    "space_snapshots",
    RETIRED_V39_TABLES[0],
    RETIRED_V39_TABLES[1],
    RETIRED_V39_TABLES[2],
    RETIRED_V39_TABLES[3],
    RETIRED_V39_TABLES[4],
    RETIRED_V39_TABLES[5],
    RETIRED_V39_TABLES[6],
    "proj_message_cursors",
    "space_entities",
    V54_TABLE_RENAMES[0].0,
    V54_TABLE_RENAMES[1].0,
    V54_TABLE_RENAMES[2].0,
    V54_TABLE_RENAMES[3].0,
    V54_TABLE_RENAMES[4].0,
    V54_TABLE_RENAMES[5].0,
    V54_TABLE_RENAMES[6].0,
    V54_TABLE_RENAMES[7].0,
    V54_TABLE_RENAMES[8].0,
    V54_TABLE_RENAMES[9].0,
    V54_TABLE_RENAMES[10].0,
    V54_TABLE_RENAMES[11].0,
    V54_TABLE_RENAMES[12].0,
    V54_TABLE_RENAMES[13].0,
];

const BASELINE_V36_TABLE_NAMES: [&str; 16] = [
    "meta",
    "events",
    "commands",
    "accounts",
    "computer_codes",
    "computer_tokens",
    "computer_tickets",
    "run_continuations",
    "vault_values",
    "account_identities",
    "push_subscriptions",
    "space_secrets",
    "space_master_keys",
    "space_cursors",
    "space_leases",
    "space_next_wakeups",
];

const SPACE_TABLE_COUNT: usize = BASELINE_V36_TABLE_NAMES.len()
    + V37_TABLES.len()
    + V38_TABLES.len()
    + V38_PROJECTION_TABLES.len()
    + V40_TABLES.len()
    + V42_TABLES.len()
    + V44_TABLES.len()
    + V45_TABLES.len()
    + V50_TABLES.len()
    + V51_TABLES.len()
    + V52_TABLES.len()
    + V56_TABLES.len()
    + V58_TABLES.len()
    + V59_TABLES.len()
    + V60_TABLES.len()
    + V61_TABLES.len()
    + V63_TABLES.len()
    + V64_TABLES.len()
    + V65_TABLES.len()
    + 1;

const fn all_space_tables() -> [&'static str; SPACE_TABLE_COUNT] {
    let mut tables = [""; SPACE_TABLE_COUNT];
    let mut index = 0;
    while index < BASELINE_V36_TABLE_NAMES.len() {
        tables[index] = BASELINE_V36_TABLE_NAMES[index];
        index += 1;
    }
    while index < BASELINE_V36_TABLE_NAMES.len() + V37_TABLES.len() {
        tables[index] = V37_TABLES[index - BASELINE_V36_TABLE_NAMES.len()];
        index += 1;
    }
    while index < BASELINE_V36_TABLE_NAMES.len() + V37_TABLES.len() + V38_TABLES.len() {
        tables[index] = V38_TABLES[index - BASELINE_V36_TABLE_NAMES.len() - V37_TABLES.len()];
        index += 1;
    }
    let projection_base = BASELINE_V36_TABLE_NAMES.len() + V37_TABLES.len() + V38_TABLES.len();
    let mut index = projection_base;
    while index < projection_base + V38_PROJECTION_TABLES.len() {
        tables[index] = V38_PROJECTION_TABLES[index - projection_base];
        index += 1;
    }
    let version_base = projection_base + V38_PROJECTION_TABLES.len();
    let mut index = version_base;
    while index < version_base + V40_TABLES.len() {
        tables[index] = V40_TABLES[index - version_base];
        index += 1;
    }
    let channel_base = version_base + V40_TABLES.len();
    let mut index = channel_base;
    while index < channel_base + V42_TABLES.len() {
        tables[index] = V42_TABLES[index - channel_base];
        index += 1;
    }
    let background_base = channel_base + V42_TABLES.len();
    let mut index = background_base;
    while index < background_base + V44_TABLES.len() {
        tables[index] = V44_TABLES[index - background_base];
        index += 1;
    }
    let archive_base = background_base + V44_TABLES.len();
    let mut index = archive_base;
    while index < archive_base + V45_TABLES.len() {
        tables[index] = V45_TABLES[index - archive_base];
        index += 1;
    }
    let v50_base = archive_base + V45_TABLES.len();
    let mut index = v50_base;
    while index < v50_base + V50_TABLES.len() {
        tables[index] = V50_TABLES[index - v50_base];
        index += 1;
    }
    let v51_base = v50_base + V50_TABLES.len();
    let mut index = v51_base;
    while index < v51_base + V51_TABLES.len() {
        tables[index] = V51_TABLES[index - v51_base];
        index += 1;
    }
    let v52_base = v51_base + V51_TABLES.len();
    let mut index = v52_base;
    while index < v52_base + V52_TABLES.len() {
        tables[index] = V52_TABLES[index - v52_base];
        index += 1;
    }
    let v56_base = v52_base + V52_TABLES.len();
    let mut index = v56_base;
    while index < v56_base + V56_TABLES.len() {
        tables[index] = V56_TABLES[index - v56_base];
        index += 1;
    }
    let v58_base = v56_base + V56_TABLES.len();
    let mut index = v58_base;
    while index < v58_base + V58_TABLES.len() {
        tables[index] = V58_TABLES[index - v58_base];
        index += 1;
    }
    let v59_base = v58_base + V58_TABLES.len();
    let mut index = v59_base;
    while index < v59_base + V59_TABLES.len() {
        tables[index] = V59_TABLES[index - v59_base];
        index += 1;
    }
    let v60_base = v59_base + V59_TABLES.len();
    let mut index = v60_base;
    while index < v60_base + V60_TABLES.len() {
        tables[index] = V60_TABLES[index - v60_base];
        index += 1;
    }
    let v61_base = v60_base + V60_TABLES.len();
    let mut index = v61_base;
    while index < v61_base + V61_TABLES.len() {
        tables[index] = V61_TABLES[index - v61_base];
        index += 1;
    }
    let v63_base = v61_base + V61_TABLES.len();
    let mut index = v63_base;
    while index < v63_base + V63_TABLES.len() {
        tables[index] = V63_TABLES[index - v63_base];
        index += 1;
    }
    let v64_base = v63_base + V63_TABLES.len();
    let mut index = v64_base;
    while index < v64_base + V64_TABLES.len() {
        tables[index] = V64_TABLES[index - v64_base];
        index += 1;
    }
    let v65_base = v64_base + V64_TABLES.len();
    let mut index = v65_base;
    while index < v65_base + V65_TABLES.len() {
        tables[index] = V65_TABLES[index - v65_base];
        index += 1;
    }
    tables[tables.len() - 1] = "space_worker_cleanups";
    tables
}

/// Every Space table protected by RLS and removed by a cold-Space purge.
pub const SPACE_TABLES: &[&str] = &all_space_tables();

const CREATE_SPACE_MASTER_KEYS: &str = "CREATE TABLE IF NOT EXISTS space_master_keys (space_id UUID PRIMARY KEY, ciphertext BYTEA NOT NULL, created_at BIGINT NOT NULL, kek_version BIGINT NOT NULL DEFAULT 1 CHECK(kek_version = 1))";

pub const MIGRATE_READER_ROLE: &str = "neha_migrate_reader";
pub const MIGRATE_READER_TABLES: [&str; 4] = [
    "space_cursors",
    "space_leases",
    "space_master_keys",
    "space_next_wakeups",
];

const CREATE_CURRENT_SPACE_ID_FUNCTION_SQL: &str = "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID LANGUAGE sql STABLE AS $$ SELECT NULLIF(current_setting('neha.space_id', true), '')::UUID $$";

const SPACE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS neha_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS meta (space_id UUID NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(space_id, key))",
    "CREATE TABLE IF NOT EXISTS events (space_id UUID NOT NULL, seq BIGINT NOT NULL, kind TEXT NOT NULL, class TEXT NOT NULL, version BIGINT NOT NULL, at BIGINT NOT NULL, author TEXT NOT NULL, acting TEXT, command TEXT, data TEXT NOT NULL, PRIMARY KEY(space_id, seq))",
    "CREATE TABLE IF NOT EXISTS commands (space_id UUID NOT NULL, command_id TEXT NOT NULL, fingerprint TEXT NOT NULL, first_seq BIGINT NOT NULL, last_seq BIGINT NOT NULL, result TEXT, created_at BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(space_id, command_id))",
    "CREATE TABLE IF NOT EXISTS accounts (space_id UUID NOT NULL, id TEXT NOT NULL, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, is_admin BIGINT NOT NULL, created_at BIGINT NOT NULL, role TEXT NOT NULL DEFAULT 'member', PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS accounts_name ON accounts(space_id, lower(display_name))",
    "CREATE TABLE IF NOT EXISTS computer_codes (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, machine TEXT NOT NULL, workspace TEXT NOT NULL, owner TEXT, computer TEXT, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, source TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, device_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS computer_codes_unclaimed_code ON computer_codes(space_id, code_hash) WHERE owner IS NULL",
    "CREATE TABLE IF NOT EXISTS computer_tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, computer_id TEXT NOT NULL, created_at BIGINT NOT NULL, finalized BIGINT NOT NULL DEFAULT 1, PRIMARY KEY(space_id, token_hash))",
    "CREATE TABLE IF NOT EXISTS computer_tickets (space_id UUID NOT NULL, ticket_hash BYTEA NOT NULL, owner BYTEA NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(space_id, ticket_hash))",
    "CREATE TABLE IF NOT EXISTS run_continuations (space_id UUID NOT NULL, run TEXT NOT NULL, step BIGINT NOT NULL, protocol TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(space_id, run, step))",
    "CREATE TABLE IF NOT EXISTS vault_values (space_id UUID NOT NULL, entry TEXT NOT NULL, owner TEXT NOT NULL, sealed TEXT NOT NULL, ciphertext BYTEA NOT NULL, PRIMARY KEY(space_id, entry))",
    "CREATE TABLE IF NOT EXISTS account_identities (space_id UUID NOT NULL, account_id TEXT NOT NULL, issuer TEXT NOT NULL, subject TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS account_identities_subject ON account_identities(space_id, issuer, subject)",
    "CREATE TABLE IF NOT EXISTS push_subscriptions (space_id UUID NOT NULL, endpoint TEXT NOT NULL, account_id TEXT NOT NULL, session_id TEXT, p256dh TEXT NOT NULL, auth TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, endpoint))",
    "CREATE TABLE IF NOT EXISTS space_secrets (space_id UUID NOT NULL, name TEXT NOT NULL, ciphertext BYTEA NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, name))",
    CREATE_SPACE_MASTER_KEYS,
    "CREATE TABLE IF NOT EXISTS space_cursors (space_id UUID PRIMARY KEY, last_seq BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_leases (space_id UUID PRIMARY KEY, owner_id UUID, owner_pod_id UUID, fencing_token BIGINT NOT NULL DEFAULT 0, heartbeat_at TIMESTAMPTZ, draining BOOLEAN NOT NULL DEFAULT false)",
    "CREATE TABLE IF NOT EXISTS space_worker_cleanups (space_id UUID PRIMARY KEY, epoch BIGINT NOT NULL, keep_data BOOLEAN NOT NULL, created_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false, compute_pool TEXT NOT NULL DEFAULT 'default')",
    "CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at)",
    CREATE_CURRENT_SPACE_ID_FUNCTION_SQL,
];

/// PK-only DDL for the 13 schema 37 canonical business tables (using schema 54
/// clean names and omitting retired `runs.actions_json`).
const V37_TABLE_STATEMENTS: [&str; 13] = [
    "CREATE TABLE IF NOT EXISTS messages (space_id UUID NOT NULL, message_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, run_id TEXT, author TEXT NOT NULL, acting_id TEXT, text TEXT NOT NULL, text_folded TEXT NOT NULL, file_id TEXT, card_json TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, reply_to_id TEXT, handoff_json TEXT, runs_json TEXT NOT NULL, mentions_json TEXT NOT NULL, all_bots INTEGER NOT NULL, compacted INTEGER NOT NULL, compacted_summary TEXT, automation_json TEXT, bot_id TEXT, files_json TEXT, PRIMARY KEY(space_id, message_id))",
    "CREATE TABLE IF NOT EXISTS threads (space_id UUID NOT NULL, thread_id TEXT NOT NULL, group_id TEXT NOT NULL, author TEXT NOT NULL, preview TEXT NOT NULL, card_kind TEXT, file_id TEXT, created BIGINT NOT NULL, created_seq BIGINT NOT NULL, reply_count INTEGER NOT NULL, latest_json TEXT, participants_json TEXT NOT NULL, last_activity BIGINT NOT NULL, last_activity_seq BIGINT NOT NULL, last_run_status TEXT NOT NULL, PRIMARY KEY(space_id, thread_id))",
    "CREATE TABLE IF NOT EXISTS files (space_id UUID NOT NULL, file_id TEXT NOT NULL, chat_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, file_id))",
    "CREATE TABLE IF NOT EXISTS runs (space_id UUID NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, command_id TEXT NOT NULL, message_id TEXT NOT NULL, origin TEXT NOT NULL, quiet INTEGER NOT NULL, standing_work_id TEXT, standing_scheduled_at BIGINT, standing_command TEXT, standing_interval BIGINT, standing_generation BIGINT, standing_manual INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, started_at BIGINT, started_seq BIGINT, seq BIGINT NOT NULL, usage_seq BIGINT NOT NULL, reply_id TEXT, error TEXT, approval_id TEXT, vault_request_id TEXT, question_id TEXT, cwd TEXT, cwd_writable INTEGER NOT NULL, computer_id TEXT, access_json TEXT, usage_uncached_input BIGINT NOT NULL, usage_cache_read BIGINT NOT NULL, usage_cache_write BIGINT NOT NULL, usage_output BIGINT NOT NULL, usage_reasoning BIGINT NOT NULL, steps_json TEXT NOT NULL, plan_json TEXT NOT NULL, waiting_json TEXT, subagent TEXT, subagent_title TEXT, subagent_parent TEXT, input TEXT, result TEXT, delivered INTEGER NOT NULL DEFAULT 0, tainted INTEGER, finished_at BIGINT, PRIMARY KEY(space_id, run_id))",
    "CREATE TABLE IF NOT EXISTS run_actions (space_id UUID NOT NULL, action_id TEXT NOT NULL, run_id TEXT NOT NULL, step INTEGER NOT NULL, seq BIGINT NOT NULL, tool TEXT NOT NULL, arguments_json TEXT NOT NULL, server_id TEXT, computer_id TEXT, skill_id TEXT, script TEXT, script_sha256 TEXT, finished INTEGER NOT NULL, status TEXT NOT NULL, output TEXT NOT NULL, shell_json TEXT, truncated INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL, error TEXT, image_sha256 TEXT, screenshot_generation BIGINT, PRIMARY KEY(space_id, action_id))",
    "CREATE TABLE IF NOT EXISTS approvals (space_id UUID NOT NULL, approval_id TEXT NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, action_id TEXT NOT NULL, tool TEXT NOT NULL, summary TEXT NOT NULL, reason TEXT NOT NULL, decided INTEGER, expired INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, handoff INTEGER NOT NULL, card_json TEXT NOT NULL, PRIMARY KEY(space_id, approval_id))",
    "CREATE TABLE IF NOT EXISTS questions (space_id UUID NOT NULL, question_id TEXT NOT NULL, message_id TEXT, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, call TEXT NOT NULL, input_json TEXT NOT NULL, decision_json TEXT, answer_id TEXT, expired INTEGER NOT NULL, closed INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, call_index INTEGER NOT NULL DEFAULT 0, answer_app_context_seq BIGINT, answer_app_context_json TEXT, PRIMARY KEY(space_id, question_id))",
    "CREATE TABLE IF NOT EXISTS pages (space_id UUID NOT NULL, page_id TEXT NOT NULL, chat_id TEXT NOT NULL, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, title TEXT NOT NULL, access TEXT NOT NULL, read_only INTEGER NOT NULL, current_version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, created BIGINT NOT NULL, updated BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, page_id))",
    "CREATE TABLE IF NOT EXISTS page_versions (space_id UUID NOT NULL, page_id TEXT NOT NULL, version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, page_id, version))",
    "CREATE TABLE IF NOT EXISTS compactions (space_id UUID NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, thread_key TEXT NOT NULL, bot_id TEXT NOT NULL, up_to_seq BIGINT NOT NULL, summary TEXT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, chat_id, thread_key, bot_id))",
    "CREATE TABLE IF NOT EXISTS tasks (space_id UUID NOT NULL, task_id TEXT NOT NULL, group_id TEXT NOT NULL, root_message_id TEXT NOT NULL, thread_id TEXT NOT NULL, owner_id TEXT NOT NULL, assignee_id TEXT, state TEXT NOT NULL, active_run_id TEXT, claimed_by_id TEXT, created BIGINT NOT NULL, changed_seq BIGINT NOT NULL, tags_json TEXT NOT NULL, needs_json TEXT NOT NULL, PRIMARY KEY(space_id, task_id))",
    "CREATE TABLE IF NOT EXISTS standing_firings (space_id UUID NOT NULL, work_id TEXT NOT NULL, scheduled_at BIGINT NOT NULL, fired_at BIGINT NOT NULL, seq BIGINT, outcome_json TEXT NOT NULL, run_id TEXT, run_status TEXT, run_error TEXT, PRIMARY KEY(space_id, work_id, scheduled_at))",
    "CREATE TABLE IF NOT EXISTS group_bot_activity (space_id UUID NOT NULL, group_id TEXT NOT NULL, bot_id TEXT NOT NULL, last_message_id TEXT NOT NULL, last_seq BIGINT NOT NULL, PRIMARY KEY(space_id, group_id, bot_id))",
];

/// The additive schema 37 tables and base indexes (canonical schema 54 names,
/// excluding `space_entities`, retired in schema 53, and `runs.actions_json`,
/// retired in schema 54).
const V37_SCHEMA: &[&str] = &[
    V37_TABLE_STATEMENTS[0],
    "CREATE INDEX IF NOT EXISTS messages_chat_seq ON messages(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS messages_chat_thread_seq ON messages(space_id, chat_id, thread_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS messages_run_seq ON messages(space_id, run_id, seq)",
    V37_TABLE_STATEMENTS[1],
    "CREATE INDEX IF NOT EXISTS threads_group_activity ON threads(space_id, group_id, last_activity_seq DESC)",
    "CREATE INDEX IF NOT EXISTS threads_group_status_activity ON threads(space_id, group_id, last_run_status, last_activity_seq DESC)",
    V37_TABLE_STATEMENTS[2],
    "CREATE INDEX IF NOT EXISTS files_chat_seq ON files(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS files_author_seq ON files(space_id, author, seq DESC)",
    "CREATE INDEX IF NOT EXISTS files_sha256 ON files(space_id, sha256)",
    V37_TABLE_STATEMENTS[3],
    "CREATE INDEX IF NOT EXISTS runs_bot_started ON runs(space_id, bot_id, started_at)",
    "CREATE INDEX IF NOT EXISTS runs_chat_seq ON runs(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS runs_status_started ON runs(space_id, status, started_at)",
    V37_TABLE_STATEMENTS[4],
    "CREATE INDEX IF NOT EXISTS run_actions_run_step_seq ON run_actions(space_id, run_id, step, seq)",
    "CREATE INDEX IF NOT EXISTS run_actions_run_action ON run_actions(space_id, run_id, action_id)",
    V37_TABLE_STATEMENTS[5],
    "CREATE INDEX IF NOT EXISTS approvals_chat_seq ON approvals(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS approvals_pending ON approvals(space_id, chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
    V37_TABLE_STATEMENTS[6],
    "CREATE INDEX IF NOT EXISTS questions_chat_seq ON questions(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS questions_pending ON questions(space_id, chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    V37_TABLE_STATEMENTS[7],
    "CREATE INDEX IF NOT EXISTS pages_owner_updated ON pages(space_id, owner_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS pages_bot_updated ON pages(space_id, bot_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS pages_chat_updated ON pages(space_id, chat_id, updated DESC)",
    V37_TABLE_STATEMENTS[8],
    "CREATE INDEX IF NOT EXISTS page_versions_page_seq ON page_versions(space_id, page_id, seq DESC)",
    V37_TABLE_STATEMENTS[9],
    "CREATE INDEX IF NOT EXISTS compactions_chat_bot ON compactions(space_id, chat_id, bot_id)",
    V37_TABLE_STATEMENTS[10],
    "CREATE INDEX IF NOT EXISTS tasks_group_state_changed ON tasks(space_id, group_id, state, changed_seq DESC)",
    "CREATE INDEX IF NOT EXISTS tasks_active_run ON tasks(space_id, active_run_id)",
    "CREATE INDEX IF NOT EXISTS tasks_owner_changed ON tasks(space_id, owner_id, changed_seq DESC)",
    V37_TABLE_STATEMENTS[11],
    "CREATE INDEX IF NOT EXISTS standing_firings_run ON standing_firings(space_id, run_id)",
    "CREATE INDEX IF NOT EXISTS standing_firings_work_fired ON standing_firings(space_id, work_id, fired_at DESC)",
    V37_TABLE_STATEMENTS[12],
    "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_group ON group_bot_activity(space_id, bot_id, group_id)",
    "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_seq ON group_bot_activity(space_id, bot_id, last_seq DESC)",
];

const V38_FILE_SCOPES_TABLE: &str = "CREATE TABLE IF NOT EXISTS file_scopes (space_id UUID NOT NULL, chat_id TEXT NOT NULL, file_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, chat_id, file_id))";
const V38_FILE_SCOPES_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS file_scopes_file ON file_scopes(space_id, file_id)";

/// Non-projection schema 38 auxiliary tables and their indexes.
const V38_AUX_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS run_reasoning (space_id UUID NOT NULL, run TEXT NOT NULL, step INTEGER NOT NULL, text TEXT, preview TEXT NOT NULL, text_bytes INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL DEFAULT 0, redacted INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, run, step))",
    "CREATE TABLE IF NOT EXISTS run_metadata (space_id UUID NOT NULL, run TEXT NOT NULL, model_name TEXT NOT NULL, thinking_level TEXT, PRIMARY KEY(space_id, run))",
    "CREATE TABLE IF NOT EXISTS usage_records (space_id UUID NOT NULL, id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL, acting_user_id TEXT NOT NULL, bot_id TEXT, bot_name TEXT, run_id TEXT, call_kind TEXT NOT NULL, provider_scope TEXT NOT NULL, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL, model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, pricing_status TEXT NOT NULL, deployment_synced INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS usage_records_idempotency ON usage_records(space_id, idempotency_key)",
    "CREATE INDEX IF NOT EXISTS usage_records_month_user_scope ON usage_records(space_id, month_key, acting_user_id, provider_scope)",
    "CREATE INDEX IF NOT EXISTS usage_records_user_created ON usage_records(space_id, acting_user_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS usage_records_scope_created ON usage_records(space_id, provider_scope, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS usage_records_run ON usage_records(space_id, run_id)",
    "CREATE INDEX IF NOT EXISTS usage_records_unsynced_deployment ON usage_records(space_id, created_at ASC) WHERE provider_scope = 'deployment' AND deployment_synced = 0",
    "CREATE TABLE IF NOT EXISTS space_quota_policy (space_id UUID NOT NULL, policy_key TEXT NOT NULL, default_monthly_limit_micro_usd BIGINT, default_deployment_model TEXT, updated_at BIGINT NOT NULL, updated_by TEXT, PRIMARY KEY(space_id, policy_key))",
    "CREATE TABLE IF NOT EXISTS space_member_quotas (space_id UUID NOT NULL, user_id TEXT NOT NULL, mode TEXT NOT NULL, monthly_limit_micro_usd BIGINT, updated_at BIGINT NOT NULL, updated_by TEXT NOT NULL, PRIMARY KEY(space_id, user_id))",
];

/// The schema 38 auxiliary and `file_scopes` tables (baseline/convergence DDL).
const V38_SCHEMA: &[&str] = &[
    V38_AUX_SCHEMA[0],
    V38_AUX_SCHEMA[1],
    V38_FILE_SCOPES_TABLE,
    V38_FILE_SCOPES_INDEX,
    V38_AUX_SCHEMA[2],
    V38_AUX_SCHEMA[3],
    V38_AUX_SCHEMA[4],
    V38_AUX_SCHEMA[5],
    V38_AUX_SCHEMA[6],
    V38_AUX_SCHEMA[7],
    V38_AUX_SCHEMA[8],
    V38_AUX_SCHEMA[9],
    V38_AUX_SCHEMA[10],
];

/// The schema 40 Hosted Compute usage ledger (baseline/convergence DDL).
///
/// The ledger is not a projection. Every tenant column comes first, as in every
/// other Space table, and the partial index serves the reconciliation scan over
/// unsynced Deployment rows only.
const V40_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS compute_usage_records (space_id UUID NOT NULL, id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL, owner_user_id TEXT NOT NULL, computer_id TEXT NOT NULL, computer_name TEXT NOT NULL, is_default INTEGER NOT NULL DEFAULT 0, session_id TEXT NOT NULL, slice_index BIGINT NOT NULL, duration_seconds BIGINT NOT NULL, billing_scope TEXT NOT NULL, rate_micro_usd_per_hour BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, deployment_synced INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS compute_usage_idempotency ON compute_usage_records(space_id, idempotency_key)",
    "CREATE INDEX IF NOT EXISTS compute_usage_month_owner ON compute_usage_records(space_id, month_key, owner_user_id)",
    "CREATE INDEX IF NOT EXISTS compute_usage_owner_created ON compute_usage_records(space_id, owner_user_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS compute_usage_created ON compute_usage_records(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS compute_usage_unsynced_deployment ON compute_usage_records(space_id, created_at ASC) WHERE billing_scope = 'deployment' AND deployment_synced = 0",
];

/// The schema 42 external channel tables (baseline/convergence DDL).
///
/// `channel_connections` keeps one connection per `(space, user, channel kind)`
/// and the poll index serves the reconciliation scan. `channel_run_origins`
/// maps a Run back to the connection that started it, so deleting a connection
/// deletes its origin rows explicitly rather than through a foreign key.
const V42_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS channel_connections (space_id UUID NOT NULL, id TEXT NOT NULL, user_id TEXT NOT NULL, channel_kind TEXT NOT NULL, target_bot_id TEXT, external_bot_id TEXT NOT NULL, external_user_id TEXT NOT NULL, base_url TEXT NOT NULL, sync_cursor TEXT NOT NULL DEFAULT '', last_context_token TEXT NOT NULL DEFAULT '', last_inbound_at BIGINT, sync_mode TEXT NOT NULL DEFAULT 'smart', status TEXT NOT NULL DEFAULT 'active', token_generation BIGINT NOT NULL DEFAULT 1, paused_until BIGINT, last_error TEXT, poller_pod_id TEXT, poller_lease_until BIGINT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS channel_connections_user_kind ON channel_connections(space_id, user_id, channel_kind)",
    "CREATE INDEX IF NOT EXISTS idx_channel_connections_poll ON channel_connections(space_id, status, poller_lease_until)",
    "CREATE TABLE IF NOT EXISTS channel_run_origins (space_id UUID NOT NULL, run_id TEXT NOT NULL, connection_id TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, run_id))",
    "CREATE INDEX IF NOT EXISTS idx_channel_run_origins_connection ON channel_run_origins(space_id, connection_id)",
    "CREATE TABLE IF NOT EXISTS channel_inbound_messages (space_id UUID NOT NULL, connection_id TEXT NOT NULL, message_id TEXT NOT NULL, action TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, connection_id, message_id))",
    "CREATE INDEX IF NOT EXISTS idx_channel_inbound_messages_created ON channel_inbound_messages(space_id, created_at)",
    "CREATE TABLE IF NOT EXISTS channel_approval_tags (space_id UUID NOT NULL, connection_id TEXT NOT NULL, approval_id TEXT NOT NULL, tag TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, connection_id, approval_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS channel_approval_tags_tag ON channel_approval_tags(space_id, connection_id, tag)",
];

/// The schema 44 background-process metadata (baseline/convergence DDL).
///
/// A process belongs to one Computer and one session identifier on it. The
/// owner and chat indexes mirror the SQLite indexes so the offline logical
/// migration can compare the two portable shapes. Flags and counters stay
/// `BIGINT` because the store decodes them as signed integers on both dialects.
const V44_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS background_processes (space_id UUID NOT NULL, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, bot_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, origin_message_id TEXT NOT NULL, acting_user_id TEXT NOT NULL, owner_key TEXT NOT NULL, label TEXT NOT NULL DEFAULT '', command_summary TEXT NOT NULL, cwd TEXT NOT NULL, pty BIGINT NOT NULL, notify_on_exit BIGINT NOT NULL, watch_id BIGINT, watch_idle_secs BIGINT, watch_max_secs BIGINT, consecutive_auto_wakes BIGINT NOT NULL DEFAULT 0, status TEXT NOT NULL, exit_code BIGINT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, exited_at BIGINT, expires_at BIGINT, PRIMARY KEY(space_id, computer_id, session_id))",
    "CREATE INDEX IF NOT EXISTS background_processes_owner ON background_processes(space_id, bot_id, owner_key)",
    "CREATE INDEX IF NOT EXISTS background_processes_chat ON background_processes(space_id, chat_id, thread_id)",
];

/// The schema 45 Workspace archive ledger (baseline/convergence DDL).
///
/// One row per Hosted Computer holds its archive state, last wake instant, the
/// moment its last Bot was removed, the archive generation, and the verified
/// S3 object metadata. Timestamps are Unix microseconds, matching
/// `space_next_wakeups.next_due_at`, so an archive deadline compares directly
/// with the persistent wakeup index. Every type is portable so the offline
/// logical migration can copy the table between SQLite and PostgreSQL.
const V45_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS computer_workspace_archives (space_id UUID NOT NULL, computer_id TEXT NOT NULL, state TEXT NOT NULL, last_awake_at BIGINT NOT NULL, unassigned_since BIGINT, archive_generation BIGINT NOT NULL DEFAULT 0, object_key TEXT, sha256 TEXT, bytes BIGINT, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, computer_id))",
];

/// The schema 50 canonical tables (`memories`, `vault_requests`, `vault_uses`)
/// and their indexes (baseline/convergence DDL).
const V50_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS memories (space_id UUID NOT NULL, memory_id TEXT NOT NULL, bot_id TEXT NOT NULL, kind TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT, author_id TEXT NOT NULL, author_bot INTEGER NOT NULL, acting_id TEXT NOT NULL, source_id TEXT NOT NULL, source_kind TEXT NOT NULL, text TEXT NOT NULL, at BIGINT NOT NULL, seq BIGINT NOT NULL, superseded INTEGER NOT NULL DEFAULT 0, superseded_by TEXT, PRIMARY KEY(space_id, memory_id))",
    "CREATE INDEX IF NOT EXISTS memories_bot_seq ON memories(space_id, bot_id, seq ASC)",
    "CREATE INDEX IF NOT EXISTS memories_bot_active_seq ON memories(space_id, bot_id, seq ASC) WHERE superseded = 0",
    "CREATE TABLE IF NOT EXISTS vault_requests (space_id UUID NOT NULL, request_id TEXT NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, call_index INTEGER NOT NULL, call_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL, purpose TEXT NOT NULL, replace_id TEXT, template TEXT, schema_json TEXT, defaults_json TEXT, ephemeral_only INTEGER NOT NULL DEFAULT 0, granted_entry_id TEXT, granted_persistent INTEGER NOT NULL DEFAULT 0, saved INTEGER NOT NULL DEFAULT 0, declined INTEGER NOT NULL DEFAULT 0, expired INTEGER NOT NULL DEFAULT 0, answered INTEGER NOT NULL DEFAULT 0, expires_at BIGINT, seq BIGINT NOT NULL, PRIMARY KEY(space_id, request_id))",
    "CREATE INDEX IF NOT EXISTS vault_requests_acting_chat_seq ON vault_requests(space_id, acting_id, chat_id, seq ASC)",
    "CREATE INDEX IF NOT EXISTS vault_requests_run_call ON vault_requests(space_id, run_id, step, call_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_bot ON vault_requests(space_id, bot_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_chat ON vault_requests(space_id, chat_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_pending ON vault_requests(space_id, seq ASC) WHERE saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 AND granted_entry_id IS NULL",
    "CREATE TABLE IF NOT EXISTS vault_uses (space_id UUID NOT NULL, entry_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(space_id, entry_id, computer_id))",
    "CREATE INDEX IF NOT EXISTS vault_uses_computer ON vault_uses(space_id, computer_id, entry_id)",
];

/// The schema 51 canonical core runtime entity tables (`bots`, `computers`,
/// `computer_grants`, `chats`, `groups`, `group_members`, `boards`,
/// `board_grants`, `standing_works`) and their indexes (baseline/convergence DDL).
const V51_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bots (space_id UUID NOT NULL, bot_id TEXT NOT NULL, owner_id TEXT NOT NULL, access_json TEXT NOT NULL, manage_bots INTEGER NOT NULL, name TEXT NOT NULL, description TEXT, instructions TEXT, workspace_dir TEXT, computer_id TEXT NOT NULL, chat_id TEXT NOT NULL, created BIGINT NOT NULL, full_access INTEGER NOT NULL, grants_json TEXT NOT NULL, read_grants_json TEXT NOT NULL, computer_access_json TEXT NOT NULL, thinking TEXT, model_id TEXT, model_name TEXT, skills_json TEXT NOT NULL, mcps_json TEXT NOT NULL, picture_json TEXT, response_mode TEXT NOT NULL, PRIMARY KEY(space_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS bots_owner ON bots(space_id, owner_id)",
    "CREATE INDEX IF NOT EXISTS bots_computer ON bots(space_id, computer_id)",
    "CREATE TABLE IF NOT EXISTS computers (space_id UUID NOT NULL, computer_id TEXT NOT NULL, owner_id TEXT NOT NULL, kind TEXT NOT NULL, workspace TEXT, name TEXT NOT NULL, sharing TEXT NOT NULL, is_space INTEGER NOT NULL, ssh_json TEXT, execution_policy TEXT, screen_geometry TEXT, PRIMARY KEY(space_id, computer_id))",
    "CREATE INDEX IF NOT EXISTS computers_owner ON computers(space_id, owner_id)",
    "CREATE TABLE IF NOT EXISTS computer_grants (space_id UUID NOT NULL, computer_id TEXT NOT NULL, bot_id TEXT NOT NULL, PRIMARY KEY(space_id, computer_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS computer_grants_bot ON computer_grants(space_id, bot_id, computer_id)",
    "CREATE TABLE IF NOT EXISTS chats (space_id UUID NOT NULL, chat_id TEXT NOT NULL, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, status TEXT NOT NULL, active_run_id TEXT, plan_json TEXT, waiting_json TEXT, failed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, chat_id))",
    "CREATE INDEX IF NOT EXISTS chats_owner_bot ON chats(space_id, owner_id, bot_id)",
    "CREATE INDEX IF NOT EXISTS chats_bot ON chats(space_id, bot_id)",
    "CREATE TABLE IF NOT EXISTS groups (space_id UUID NOT NULL, group_id TEXT NOT NULL, owner_id TEXT NOT NULL, name TEXT NOT NULL, description TEXT, created BIGINT NOT NULL, everyone_role TEXT, status TEXT NOT NULL, active_runs_json TEXT NOT NULL, deleted_bots_json TEXT NOT NULL, board_id TEXT, canvas_json TEXT, failed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, group_id))",
    "CREATE INDEX IF NOT EXISTS groups_owner ON groups(space_id, owner_id)",
    "CREATE TABLE IF NOT EXISTS group_members (space_id UUID NOT NULL, group_id TEXT NOT NULL, member_kind TEXT NOT NULL, member_id TEXT NOT NULL, role TEXT NOT NULL, added_by TEXT, subscription TEXT, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, group_id, member_kind, member_id))",
    "CREATE INDEX IF NOT EXISTS group_members_group_ordinal ON group_members(space_id, group_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS group_members_member ON group_members(space_id, member_kind, member_id, group_id)",
    "CREATE TABLE IF NOT EXISTS boards (space_id UUID NOT NULL, board_id TEXT NOT NULL, owner_id TEXT NOT NULL, name TEXT NOT NULL, description TEXT, claimants_json TEXT NOT NULL, tags_json TEXT NOT NULL, created BIGINT NOT NULL, standalone INTEGER NOT NULL, everyone_role TEXT, archived INTEGER NOT NULL, canvas_json TEXT, deleted_bots_json TEXT NOT NULL, failed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, board_id))",
    "CREATE INDEX IF NOT EXISTS boards_owner ON boards(space_id, owner_id)",
    "CREATE TABLE IF NOT EXISTS board_grants (space_id UUID NOT NULL, board_id TEXT NOT NULL, principal_kind TEXT NOT NULL, principal_id TEXT NOT NULL, role TEXT NOT NULL, added_by TEXT, subscription TEXT, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, board_id, principal_kind, principal_id))",
    "CREATE INDEX IF NOT EXISTS board_grants_board_ordinal ON board_grants(space_id, board_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS board_grants_principal ON board_grants(space_id, principal_kind, principal_id, board_id)",
    "CREATE TABLE IF NOT EXISTS standing_works (space_id UUID NOT NULL, work_id TEXT NOT NULL, bot_id TEXT NOT NULL, conversation_id TEXT NOT NULL, creator_id TEXT NOT NULL, name TEXT NOT NULL, trigger_json TEXT NOT NULL, prompt TEXT NOT NULL, prompt_author_id TEXT, time_zone TEXT NOT NULL, paused INTEGER NOT NULL, done INTEGER NOT NULL, next_due BIGINT, failures INTEGER NOT NULL, seq BIGINT NOT NULL, trigger_generation BIGINT NOT NULL, last_failed_run_id TEXT, fingerprint TEXT, PRIMARY KEY(space_id, work_id))",
    "CREATE INDEX IF NOT EXISTS standing_works_bot ON standing_works(space_id, bot_id)",
    "CREATE INDEX IF NOT EXISTS standing_works_conversation ON standing_works(space_id, conversation_id)",
    "CREATE INDEX IF NOT EXISTS standing_works_next_due ON standing_works(space_id, next_due ASC) WHERE paused = 0 AND done = 0 AND next_due IS NOT NULL",
];

/// The schema 52 canonical Batch 2 entity tables (promoting all remaining 31
/// entity kinds out of `space_entities`) and their indexes (baseline/convergence
/// DDL).
const V52_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS space_settings (space_id UUID NOT NULL, singleton TEXT NOT NULL, default_thinking TEXT, review_model_id TEXT, welcome_bot_setting INTEGER, standing_work_paused INTEGER NOT NULL, allow_personal_providers_setting INTEGER, desktop_quotas_json TEXT, user_order_json TEXT NOT NULL, computer_order_json TEXT NOT NULL, group_order_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, singleton))",
    "CREATE TABLE IF NOT EXISTS space_users (space_id UUID NOT NULL, user_id TEXT NOT NULL, display_name TEXT NOT NULL, role TEXT NOT NULL, authenticator INTEGER NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, user_id))",
    "CREATE TABLE IF NOT EXISTS providers (space_id UUID NOT NULL, provider_id TEXT NOT NULL, protocol TEXT NOT NULL, base_url TEXT NOT NULL, vendor TEXT, metadata_vendor TEXT, discovery_mode TEXT, owner_id TEXT, scope TEXT NOT NULL, name TEXT, enabled INTEGER, PRIMARY KEY(space_id, provider_id))",
    "CREATE TABLE IF NOT EXISTS models (space_id UUID NOT NULL, model_id TEXT NOT NULL, provider_id TEXT NOT NULL, name TEXT NOT NULL, context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, reads_images INTEGER NOT NULL, thinks INTEGER NOT NULL, tools INTEGER NOT NULL, thinking_json TEXT, thinking_levels_json TEXT NOT NULL, source_json TEXT, overrides_json TEXT, display_name TEXT, status TEXT, release_date TEXT, metadata_unavailable INTEGER, field_sources_json TEXT, pricing_json TEXT, scope TEXT NOT NULL, is_default INTEGER NOT NULL, PRIMARY KEY(space_id, model_id))",
    "CREATE INDEX IF NOT EXISTS models_provider ON models(space_id, provider_id)",
    "CREATE TABLE IF NOT EXISTS approval_rules (space_id UUID NOT NULL, rule_id TEXT NOT NULL, bot_id TEXT NOT NULL, user_id TEXT NOT NULL, effect TEXT NOT NULL, tool TEXT NOT NULL, command_prefix TEXT, path_prefix TEXT, server_id TEXT, skill_id TEXT, script TEXT, screen INTEGER NOT NULL, app_computer_id TEXT, computer_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, rule_id))",
    "CREATE INDEX IF NOT EXISTS approval_rules_ordinal ON approval_rules(space_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS approval_rules_bot_user ON approval_rules(space_id, bot_id, user_id)",
    "CREATE TABLE IF NOT EXISTS skills (space_id UUID NOT NULL, skill_id TEXT NOT NULL, library TEXT NOT NULL, bot_id TEXT, name TEXT NOT NULL, description TEXT NOT NULL, body TEXT NOT NULL, scripts_json TEXT NOT NULL, references_json TEXT NOT NULL, assets_json TEXT NOT NULL, by_user_id TEXT NOT NULL, plugin_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, skill_id))",
    "CREATE INDEX IF NOT EXISTS skills_ordinal ON skills(space_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS skills_bot ON skills(space_id, bot_id) WHERE bot_id IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS mcps (space_id UUID NOT NULL, server_id TEXT NOT NULL, name TEXT NOT NULL, url TEXT, command TEXT, args_json TEXT NOT NULL, env_json TEXT NOT NULL, cwd TEXT, data_cwd INTEGER NOT NULL, scope TEXT NOT NULL, user_id TEXT, by_user_id TEXT NOT NULL, plugin_id TEXT, headers_json TEXT NOT NULL, oauth_client_json TEXT, auth_required INTEGER NOT NULL, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, server_id))",
    "CREATE INDEX IF NOT EXISTS mcps_ordinal ON mcps(space_id, ordinal ASC)",
    "CREATE TABLE IF NOT EXISTS plugins (space_id UUID NOT NULL, plugin_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT, digest TEXT NOT NULL, commit_sha TEXT, source TEXT NOT NULL, source_identity TEXT, enabled INTEGER NOT NULL, servers_json TEXT NOT NULL, skills_json TEXT NOT NULL, skipped_json TEXT NOT NULL, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY(space_id, plugin_id))",
    "CREATE INDEX IF NOT EXISTS plugins_ordinal ON plugins(space_id, ordinal ASC)",
    "CREATE TABLE IF NOT EXISTS vault_entries (space_id UUID NOT NULL, entry_id TEXT NOT NULL, owner_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL, hint TEXT NOT NULL, bots_json TEXT NOT NULL, template TEXT, schema_json TEXT, values_json TEXT, ephemeral_run_id TEXT, sealed_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL, last_used_at BIGINT, last_used_by_bot_id TEXT, PRIMARY KEY(space_id, entry_id))",
    "CREATE INDEX IF NOT EXISTS vault_entries_ordinal ON vault_entries(space_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS vault_entries_owner ON vault_entries(space_id, owner_id)",
    "CREATE TABLE IF NOT EXISTS user_preferences (space_id UUID NOT NULL, user_id TEXT NOT NULL, in_flight_mode TEXT, approval_mode TEXT, primary_bot_id TEXT, primary_bot_initialized INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, user_id))",
    "CREATE TABLE IF NOT EXISTS notification_mutes (space_id UUID NOT NULL, user_id TEXT NOT NULL, scope_json TEXT NOT NULL, muted INTEGER NOT NULL, PRIMARY KEY(space_id, user_id, scope_json))",
    "CREATE TABLE IF NOT EXISTS first_use_consents (space_id UUID NOT NULL, bot_id TEXT NOT NULL, user_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(space_id, bot_id, user_id, computer_id))",
    "CREATE TABLE IF NOT EXISTS script_run_consents (space_id UUID NOT NULL, bot_id TEXT NOT NULL, user_id TEXT NOT NULL, skill_id TEXT NOT NULL, script TEXT NOT NULL, PRIMARY KEY(space_id, bot_id, user_id, skill_id, script))",
    "CREATE TABLE IF NOT EXISTS owner_computer_consents (space_id UUID NOT NULL, owner_id TEXT NOT NULL, computer_id TEXT NOT NULL, PRIMARY KEY(space_id, owner_id, computer_id))",
    "CREATE TABLE IF NOT EXISTS screen_generations (space_id UUID NOT NULL, computer_id TEXT NOT NULL, bot_key TEXT NOT NULL, generation BIGINT NOT NULL, PRIMARY KEY(space_id, computer_id, bot_key))",
    "CREATE TABLE IF NOT EXISTS screen_moves (space_id UUID NOT NULL, bot_id TEXT NOT NULL, from_computer_id TEXT NOT NULL, PRIMARY KEY(space_id, bot_id))",
    "CREATE TABLE IF NOT EXISTS active_runs (space_id UUID NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, status TEXT NOT NULL, state_json TEXT NOT NULL, PRIMARY KEY(space_id, run_id))",
    "CREATE INDEX IF NOT EXISTS active_runs_bot ON active_runs(space_id, bot_id)",
    "CREATE INDEX IF NOT EXISTS active_runs_chat ON active_runs(space_id, chat_id)",
    "CREATE TABLE IF NOT EXISTS active_run_entries (space_id UUID NOT NULL, run_id TEXT NOT NULL, entry_kind TEXT NOT NULL, entry_key TEXT NOT NULL, data_json TEXT NOT NULL, PRIMARY KEY(space_id, run_id, entry_kind, entry_key))",
];

/// The additive schema 56 `page_public_links` projection and its unique token
/// index, also used by `--expand`.
///
/// One row per Page whose owner enabled a public link. The row holds only the
/// digest of the token the link carries; the unique index keeps a digest with
/// at most one Page of the Space.
const V56_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS page_public_links (space_id UUID NOT NULL, page_id TEXT NOT NULL, token_hash TEXT NOT NULL, enabled_at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, page_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS page_public_links_token ON page_public_links(space_id, token_hash)",
];

/// The additive schema 58 `library_pins` preference table, also used by
/// `--expand`.
///
/// One row per File or Page a User pinned in one Library scope (a Bot or
/// Board). Pins are written directly beside the record, never projected from
/// events, so no rebuild touches them. Forced RLS, the runtime grants, and the
/// cold-Space purge follow from [`SPACE_TABLES`].
const V58_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS library_pins (space_id UUID NOT NULL, user_id TEXT NOT NULL, scope_id TEXT NOT NULL, item_kind TEXT NOT NULL, item_id TEXT NOT NULL, pinned_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id, scope_id, item_kind, item_id))",
];

/// The additive schema 59 `approval_exceptions` projection table, also used by
/// `--expand`.
///
/// One row per approval-prompt exception rule a User configured. It is
/// projected from the schema 59 approval-exception events, so replay rebuilds
/// it identically. Forced RLS, the runtime grants, and the cold-Space purge
/// follow from [`SPACE_TABLES`].
const V59_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS approval_exceptions (space_id UUID NOT NULL, user_id TEXT NOT NULL, id TEXT NOT NULL, effect TEXT NOT NULL, text TEXT NOT NULL, enabled INTEGER NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id, id))",
];

/// The additive schema 60 `labs_overrides` projection table, also used by
/// `--expand`.
///
/// One row per persisted Space-wide or per-User experimental (`Labs`) override.
/// Forced RLS (`neha_current_space_id()`), runtime grants, and cold-Space purge
/// follow from [`SPACE_TABLES`].
const V60_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS labs_overrides (space_id UUID NOT NULL, scope TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', flag_key TEXT NOT NULL, enabled INTEGER NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, scope, user_id, flag_key), CHECK (scope IN ('space', 'user')), CHECK ((scope = 'space' AND user_id = '') OR (scope = 'user' AND user_id <> '')))",
];

/// The schema 61 channel auxiliary and user-locale tables, folded into the
/// baseline.
///
/// None of these tables is projected from events, so replay and projection
/// resets leave them untouched. Forced RLS, runtime grants, and cold-Space
/// purge follow from [`SPACE_TABLES`].
static V61_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS channel_delivered_cards (space_id UUID NOT NULL, connection_id TEXT NOT NULL, card_kind TEXT NOT NULL, card_id TEXT NOT NULL, chat_id TEXT NOT NULL, external_message_id TEXT, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, connection_id, card_kind, card_id))",
    "CREATE INDEX IF NOT EXISTS channel_delivered_cards_card ON channel_delivered_cards(space_id, card_kind, card_id)",
    "CREATE TABLE IF NOT EXISTS channel_missed_notices (space_id UUID NOT NULL, id TEXT NOT NULL, connection_id TEXT NOT NULL, kind TEXT NOT NULL, summary TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, connection_id, id))",
    "CREATE INDEX IF NOT EXISTS channel_missed_notices_conn_created ON channel_missed_notices(space_id, connection_id, created_at, id)",
    "CREATE TABLE IF NOT EXISTS user_locales (space_id UUID NOT NULL, user_id TEXT NOT NULL, locale TEXT NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id))",
];

/// The additive schema 63 `digest_watermarks` preference table, also used by
/// `--expand`.
///
/// One row per User holding the Attention Digest read position: the record
/// cursor they last marked seen and when. Watermarks are written directly
/// beside the record, never projected from events, so no rebuild touches them.
/// Forced RLS, the runtime grants, and the cold-Space purge follow from
/// [`SPACE_TABLES`].
const V63_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS digest_watermarks (space_id UUID NOT NULL, user_id TEXT NOT NULL, seen_seq BIGINT NOT NULL, seen_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id))",
];

/// The additive schema 64 `p2p_peers` auxiliary table and lookup indexes, also
/// used by `--expand`.
///
/// One row per paired direct-access P2P peer endpoint: the base64url endpoint
/// identifier, its Client or Computer kind, the owning User, any bound session
/// or Computer, the device name, and the creation and revocation instants.
/// Peers are written directly beside the record, never projected from events,
/// so no rebuild touches them. Forced RLS, the runtime grants, and the
/// cold-Space purge follow from [`SPACE_TABLES`].
const V64_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS p2p_peers (space_id UUID NOT NULL, peer_endpoint_id TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('client', 'computer')), owner_user_id TEXT NOT NULL, session_id TEXT, computer_id TEXT, device_name TEXT NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT, PRIMARY KEY(space_id, peer_endpoint_id))",
    "CREATE INDEX IF NOT EXISTS p2p_peers_session ON p2p_peers(space_id, session_id)",
    "CREATE INDEX IF NOT EXISTS p2p_peers_computer ON p2p_peers(space_id, computer_id)",
];

/// The additive schema 65 `bot_template_links` projection table and its unique
/// token index, plus the nullable `bots.starter_prompts_json` column, also
/// used by `--expand`.
///
/// One row per Bot with a public template link: the token digest (cleared to
/// NULL on revocation so the tombstone stays readable), the publish/update
/// timestamps, the optional revocation instant, and the event sequence. The
/// unique `(space_id, token_hash)` index keeps a live token digest on at most
/// one Bot of the Space while PostgreSQL's default NULL distinctness allows
/// multiple revoked tombstones. Forced RLS, the runtime grants, and the
/// cold-Space purge follow from [`SPACE_TABLES`].
const V65_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_template_links (space_id UUID NOT NULL, bot_id TEXT NOT NULL, token_hash TEXT, published_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, revoked_at BIGINT, seq BIGINT NOT NULL, PRIMARY KEY(space_id, bot_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS bot_template_links_token ON bot_template_links(space_id, token_hash)",
    "ALTER TABLE bots ADD COLUMN IF NOT EXISTS starter_prompts_json TEXT",
];

/// The additive schema 66 web-search configuration and usage columns, also
/// used by `--expand`. API keys never enter these JSON columns.
const V66_SCHEMA: &[&str] = &[
    "ALTER TABLE space_settings ADD COLUMN IF NOT EXISTS web_search_json TEXT",
    "ALTER TABLE user_preferences ADD COLUMN IF NOT EXISTS web_search_json TEXT",
    "ALTER TABLE runs ADD COLUMN IF NOT EXISTS usage_web_search_requests BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE usage_records ADD COLUMN IF NOT EXISTS web_search_requests BIGINT NOT NULL DEFAULT 0",
];

/// The additive schema 67 lookup indexes for hot read and write paths.
///
/// These are the PostgreSQL counterparts of the SQLite schema 67 indexes:
/// pin pruning by item or scope, background-process owner reset, Bot-scoped
/// approval and compaction cleanup, P2P revocation by owner, and per-Bot usage
/// history. Every index is tenant-scoped with a leading `space_id`.
const V67_APPROVALS_BOT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS approvals_bot ON approvals(space_id, bot_id)";
const V67_COMPACTIONS_BOT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS compactions_bot ON compactions(space_id, bot_id)";
const V67_LIBRARY_PINS_ITEM_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS library_pins_item ON library_pins(space_id, item_kind, item_id)";
const V67_LIBRARY_PINS_SCOPE_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS library_pins_scope ON library_pins(space_id, scope_id)";
const V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX: &str = "CREATE INDEX IF NOT EXISTS background_processes_owner_key ON background_processes(space_id, owner_key)";
const V67_P2P_PEERS_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS p2p_peers_owner ON p2p_peers(space_id, owner_user_id)";
const V67_USAGE_RECORDS_BOT_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS usage_records_bot_created ON usage_records(space_id, bot_id, created_at DESC)";
const V67_SCHEMA: &[&str] = &[
    V67_APPROVALS_BOT_INDEX,
    V67_COMPACTIONS_BOT_INDEX,
    V67_LIBRARY_PINS_ITEM_INDEX,
    V67_LIBRARY_PINS_SCOPE_INDEX,
    V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX,
    V67_P2P_PEERS_OWNER_INDEX,
    V67_USAGE_RECORDS_BOT_CREATED_INDEX,
];

/// The additive schema 68 `computers.update_policy` column, also used by
/// `--expand`. `NULL` reads as `Ask`, so an N-1 writer stays compatible.
const V68_SCHEMA: &[&str] = &["ALTER TABLE computers ADD COLUMN IF NOT EXISTS update_policy TEXT"];
/// Every baseline DDL group installed by a fresh Space schema at the oldest
/// supported core baseline (schema 62).
///
/// The schema 63 `digest_watermarks`, schema 64 `p2p_peers`, and schema 65
/// `bot_template_links` objects stay additive so `--expand` can install the
/// schema 65/66/67/68 rollout objects on an N-1/N-2 database.
static BASELINE_SPACE_DDL: &[&[&str]] = &[
    SPACE_SCHEMA,
    V37_SCHEMA,
    V38_SCHEMA,
    V40_SCHEMA,
    V42_SCHEMA,
    V44_SCHEMA,
    V45_SCHEMA,
    V50_SCHEMA,
    V51_SCHEMA,
    V52_SCHEMA,
    V56_SCHEMA,
    V58_SCHEMA,
    V59_SCHEMA,
    V60_SCHEMA,
    V61_SCHEMA,
];

const V38_RUN_SEQ_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS runs_seq_desc ON runs(space_id, seq DESC)";

const V38_SUBAGENT_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_history ON runs(space_id, subagent, chat_id, bot_id, acting_id, seq DESC)";

const V38_RUN_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_history ON runs(space_id, acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')";

const V38_SUBAGENT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_thread ON runs(space_id, chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL";

const V38_STANDING_BASELINE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_baseline ON runs(space_id, standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')";

const V38_TASK_READY_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_group_ready ON tasks(space_id, group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL";

const V38_ACTIVE_BOT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot ON runs(space_id, bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

const V62_ACTIVE_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot_chat ON runs(space_id, bot_id, chat_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

const V38_PENDING_DELIVERY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_pending_delivery ON runs(space_id, bot_id, seq) WHERE subagent IS NOT NULL AND delivered = 0 AND status IN ('succeeded', 'failed', 'cancelled')";

const V38_ACTIVE_SUBAGENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_subagent ON runs(space_id, bot_id, subagent, seq) WHERE subagent IS NOT NULL AND status IN ('queued', 'running', 'waiting')";

const V38_STANDING_ACTIVE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_active ON runs(space_id, standing_work_id, seq) WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting')";

const V38_STANDING_QUIET_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_quiet ON runs(space_id, standing_work_id, standing_scheduled_at, seq) WHERE quiet = 1";

const V46_APPROVALS_RUN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS approvals_run ON approvals(space_id, run_id)";

const V46_RUNS_CHAT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_chat_thread_seq ON runs(space_id, chat_id, thread_id, seq DESC) WHERE subagent IS NULL";

const V46_RUNS_SUBAGENT_PARENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_parent ON runs(space_id, subagent_parent) WHERE subagent IS NOT NULL";

const V47_EVENTS_AT_INDEX: &str = "CREATE INDEX IF NOT EXISTS events_at ON events(space_id, at)";

const V48_COMMANDS_CREATED_AT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS commands_created_at ON commands(space_id, created_at)";

const V49_STANDING_FIRINGS_ADMITTED_INDEX: &str = "CREATE INDEX IF NOT EXISTS standing_firings_admitted ON standing_firings(space_id, fired_at DESC) WHERE run_id IS NOT NULL";

const V50_TASKS_GROUP_THREAD_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS tasks_group_thread ON tasks(space_id, group_id, thread_id)";

const V50_TASKS_BOUND_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_bound ON tasks(space_id, claimed_by_id, group_id) WHERE state IN ('claimed', 'blocked')";

const V50_TASKS_ASSIGNEE_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_assignee ON tasks(space_id, assignee_id) WHERE assignee_id IS NOT NULL";

const V52_QUESTIONS_RUN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS questions_run ON questions(space_id, run_id)";

const V57_MESSAGES_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_bot_chat ON messages(space_id, bot_id, chat_id) WHERE bot_id IS NOT NULL";

const V57_MESSAGES_HANDOFF_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_handoff_chat ON messages(space_id, chat_id) WHERE handoff_json IS NOT NULL";

const V57_FILE_SCOPES_AUTHOR_CHAT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS file_scopes_author_chat ON file_scopes(space_id, author, chat_id)";

#[cfg(test)]
const V46_MESSAGES_TEXT_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_text_trgm ON messages USING gin (space_id, text_folded gin_trgm_ops)";

#[cfg(test)]
const V46_FILES_NAME_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS files_name_trgm ON files USING gin (space_id, name_folded gin_trgm_ops)";

#[cfg(test)]
const V46_FILE_SCOPES_NAME_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS file_scopes_name_trgm ON file_scopes USING gin (space_id, name_folded gin_trgm_ops)";

const V37_EVENT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS events_kind_seq ON events(space_id, kind, seq)";

const V37_SEARCH_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_chat_file_seq ON messages(space_id, chat_id, file_id, seq) WHERE file_id IS NOT NULL";

struct CleanIndexSpec {
    name: &'static str,
    table: &'static str,
    required_columns: &'static [&'static str],
    ddl: &'static str,
}

/// Authoritative catalog of all 61 B-tree secondary indexes: the 54 indexes
/// on the 14 canonical tables renamed in schema 54 (including the 3
/// Bot/handoff/FileScope indexes added in schema 57), plus the 7 schema 67
/// lookup indexes on canonical and optional auxiliary tables. Built
/// non-blockingly with `CREATE INDEX CONCURRENTLY` during `--expand` Phase 3
/// after backfill, and required `indisvalid = true` before `--contract` may
/// drop `proj_*` or complete rollout.
const CLEAN_TABLE_BTREE_INDEXES: [CleanIndexSpec; 61] = [
    // messages (6 B-tree)
    CleanIndexSpec {
        name: "messages_chat_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_chat_seq ON messages(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "messages_chat_thread_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "thread_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_chat_thread_seq ON messages(space_id, chat_id, thread_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "messages_run_seq",
        table: "messages",
        required_columns: &["space_id", "run_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_run_seq ON messages(space_id, run_id, seq)",
    },
    CleanIndexSpec {
        name: "messages_chat_file_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "file_id", "seq"],
        ddl: V37_SEARCH_INDEX,
    },
    CleanIndexSpec {
        name: "messages_bot_chat",
        table: "messages",
        required_columns: &["space_id", "bot_id", "chat_id"],
        ddl: V57_MESSAGES_BOT_CHAT_INDEX,
    },
    CleanIndexSpec {
        name: "messages_handoff_chat",
        table: "messages",
        required_columns: &["space_id", "chat_id", "handoff_json"],
        ddl: V57_MESSAGES_HANDOFF_CHAT_INDEX,
    },
    // threads (2 B-tree)
    CleanIndexSpec {
        name: "threads_group_activity",
        table: "threads",
        required_columns: &["space_id", "group_id", "last_activity_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS threads_group_activity ON threads(space_id, group_id, last_activity_seq DESC)",
    },
    CleanIndexSpec {
        name: "threads_group_status_activity",
        table: "threads",
        required_columns: &[
            "space_id",
            "group_id",
            "last_run_status",
            "last_activity_seq",
        ],
        ddl: "CREATE INDEX IF NOT EXISTS threads_group_status_activity ON threads(space_id, group_id, last_run_status, last_activity_seq DESC)",
    },
    // files (3 B-tree)
    CleanIndexSpec {
        name: "files_chat_seq",
        table: "files",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS files_chat_seq ON files(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "files_author_seq",
        table: "files",
        required_columns: &["space_id", "author", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS files_author_seq ON files(space_id, author, seq DESC)",
    },
    CleanIndexSpec {
        name: "files_sha256",
        table: "files",
        required_columns: &["space_id", "sha256"],
        ddl: "CREATE INDEX IF NOT EXISTS files_sha256 ON files(space_id, sha256)",
    },
    // file_scopes (2 B-tree)
    CleanIndexSpec {
        name: "file_scopes_file",
        table: "file_scopes",
        required_columns: &["space_id", "file_id"],
        ddl: V38_FILE_SCOPES_INDEX,
    },
    CleanIndexSpec {
        name: "file_scopes_author_chat",
        table: "file_scopes",
        required_columns: &["space_id", "author", "chat_id"],
        ddl: V57_FILE_SCOPES_AUTHOR_CHAT_INDEX,
    },
    // runs (15 B-tree)
    CleanIndexSpec {
        name: "runs_bot_started",
        table: "runs",
        required_columns: &["space_id", "bot_id", "started_at"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_bot_started ON runs(space_id, bot_id, started_at)",
    },
    CleanIndexSpec {
        name: "runs_chat_seq",
        table: "runs",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_chat_seq ON runs(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "runs_status_started",
        table: "runs",
        required_columns: &["space_id", "status", "started_at"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_status_started ON runs(space_id, status, started_at)",
    },
    CleanIndexSpec {
        name: "runs_seq_desc",
        table: "runs",
        required_columns: &["space_id", "seq"],
        ddl: V38_RUN_SEQ_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_history",
        table: "runs",
        required_columns: &[
            "space_id",
            "subagent",
            "chat_id",
            "bot_id",
            "acting_id",
            "seq",
        ],
        ddl: V38_SUBAGENT_HISTORY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_history",
        table: "runs",
        required_columns: &[
            "space_id",
            "acting_id",
            "subagent",
            "started_seq",
            "seq",
            "chat_id",
            "bot_id",
            "status",
        ],
        ddl: V38_RUN_HISTORY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_thread",
        table: "runs",
        required_columns: &[
            "space_id",
            "chat_id",
            "thread_id",
            "bot_id",
            "acting_id",
            "subagent",
            "seq",
        ],
        ddl: V38_SUBAGENT_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_baseline",
        table: "runs",
        required_columns: &[
            "space_id",
            "standing_work_id",
            "standing_scheduled_at",
            "seq",
            "quiet",
            "status",
        ],
        ddl: V38_STANDING_BASELINE_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_bot",
        table: "runs",
        required_columns: &["space_id", "bot_id", "seq", "subagent", "status"],
        ddl: V38_ACTIVE_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_bot_chat",
        table: "runs",
        required_columns: &["space_id", "bot_id", "chat_id", "seq", "subagent", "status"],
        ddl: V62_ACTIVE_BOT_CHAT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_pending_delivery",
        table: "runs",
        required_columns: &[
            "space_id",
            "bot_id",
            "seq",
            "subagent",
            "delivered",
            "status",
        ],
        ddl: V38_PENDING_DELIVERY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_subagent",
        table: "runs",
        required_columns: &["space_id", "bot_id", "subagent", "seq", "status"],
        ddl: V38_ACTIVE_SUBAGENT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_active",
        table: "runs",
        required_columns: &["space_id", "standing_work_id", "seq", "origin", "status"],
        ddl: V38_STANDING_ACTIVE_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_quiet",
        table: "runs",
        required_columns: &[
            "space_id",
            "standing_work_id",
            "standing_scheduled_at",
            "seq",
            "quiet",
        ],
        ddl: V38_STANDING_QUIET_INDEX,
    },
    CleanIndexSpec {
        name: "runs_chat_thread_seq",
        table: "runs",
        required_columns: &["space_id", "chat_id", "thread_id", "seq", "subagent"],
        ddl: V46_RUNS_CHAT_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_parent",
        table: "runs",
        required_columns: &["space_id", "subagent_parent", "subagent"],
        ddl: V46_RUNS_SUBAGENT_PARENT_INDEX,
    },
    // run_actions (2 B-tree)
    CleanIndexSpec {
        name: "run_actions_run_step_seq",
        table: "run_actions",
        required_columns: &["space_id", "run_id", "step", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS run_actions_run_step_seq ON run_actions(space_id, run_id, step, seq)",
    },
    CleanIndexSpec {
        name: "run_actions_run_action",
        table: "run_actions",
        required_columns: &["space_id", "run_id", "action_id"],
        ddl: "CREATE INDEX IF NOT EXISTS run_actions_run_action ON run_actions(space_id, run_id, action_id)",
    },
    // approvals (3 B-tree)
    CleanIndexSpec {
        name: "approvals_chat_seq",
        table: "approvals",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS approvals_chat_seq ON approvals(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "approvals_pending",
        table: "approvals",
        required_columns: &["space_id", "chat_id", "expires_at", "decided", "expired"],
        ddl: "CREATE INDEX IF NOT EXISTS approvals_pending ON approvals(space_id, chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
    },
    CleanIndexSpec {
        name: "approvals_run",
        table: "approvals",
        required_columns: &["space_id", "run_id"],
        ddl: V46_APPROVALS_RUN_INDEX,
    },
    // questions (3 B-tree)
    CleanIndexSpec {
        name: "questions_chat_seq",
        table: "questions",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS questions_chat_seq ON questions(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "questions_pending",
        table: "questions",
        required_columns: &[
            "space_id",
            "chat_id",
            "expires_at",
            "decision_json",
            "expired",
            "closed",
        ],
        ddl: "CREATE INDEX IF NOT EXISTS questions_pending ON questions(space_id, chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    },
    CleanIndexSpec {
        name: "questions_run",
        table: "questions",
        required_columns: &["space_id", "run_id"],
        ddl: V52_QUESTIONS_RUN_INDEX,
    },
    // pages (3 B-tree)
    CleanIndexSpec {
        name: "pages_owner_updated",
        table: "pages",
        required_columns: &["space_id", "owner_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_owner_updated ON pages(space_id, owner_id, updated DESC)",
    },
    CleanIndexSpec {
        name: "pages_bot_updated",
        table: "pages",
        required_columns: &["space_id", "bot_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_bot_updated ON pages(space_id, bot_id, updated DESC)",
    },
    CleanIndexSpec {
        name: "pages_chat_updated",
        table: "pages",
        required_columns: &["space_id", "chat_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_chat_updated ON pages(space_id, chat_id, updated DESC)",
    },
    // page_versions (1 B-tree)
    CleanIndexSpec {
        name: "page_versions_page_seq",
        table: "page_versions",
        required_columns: &["space_id", "page_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS page_versions_page_seq ON page_versions(space_id, page_id, seq DESC)",
    },
    // compactions (1 B-tree)
    CleanIndexSpec {
        name: "compactions_chat_bot",
        table: "compactions",
        required_columns: &["space_id", "chat_id", "bot_id"],
        ddl: "CREATE INDEX IF NOT EXISTS compactions_chat_bot ON compactions(space_id, chat_id, bot_id)",
    },
    // tasks (7 B-tree)
    CleanIndexSpec {
        name: "tasks_group_state_changed",
        table: "tasks",
        required_columns: &["space_id", "group_id", "state", "changed_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_group_state_changed ON tasks(space_id, group_id, state, changed_seq DESC)",
    },
    CleanIndexSpec {
        name: "tasks_active_run",
        table: "tasks",
        required_columns: &["space_id", "active_run_id"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_active_run ON tasks(space_id, active_run_id)",
    },
    CleanIndexSpec {
        name: "tasks_owner_changed",
        table: "tasks",
        required_columns: &["space_id", "owner_id", "changed_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_owner_changed ON tasks(space_id, owner_id, changed_seq DESC)",
    },
    CleanIndexSpec {
        name: "tasks_group_ready",
        table: "tasks",
        required_columns: &["space_id", "group_id", "task_id", "state", "active_run_id"],
        ddl: V38_TASK_READY_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_group_thread",
        table: "tasks",
        required_columns: &["space_id", "group_id", "thread_id"],
        ddl: V50_TASKS_GROUP_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_bound",
        table: "tasks",
        required_columns: &["space_id", "claimed_by_id", "group_id", "state"],
        ddl: V50_TASKS_BOUND_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_assignee",
        table: "tasks",
        required_columns: &["space_id", "assignee_id"],
        ddl: V50_TASKS_ASSIGNEE_INDEX,
    },
    // standing_firings (3 B-tree)
    CleanIndexSpec {
        name: "standing_firings_run",
        table: "standing_firings",
        required_columns: &["space_id", "run_id"],
        ddl: "CREATE INDEX IF NOT EXISTS standing_firings_run ON standing_firings(space_id, run_id)",
    },
    CleanIndexSpec {
        name: "standing_firings_work_fired",
        table: "standing_firings",
        required_columns: &["space_id", "work_id", "fired_at"],
        ddl: "CREATE INDEX IF NOT EXISTS standing_firings_work_fired ON standing_firings(space_id, work_id, fired_at DESC)",
    },
    CleanIndexSpec {
        name: "standing_firings_admitted",
        table: "standing_firings",
        required_columns: &["space_id", "fired_at", "run_id"],
        ddl: V49_STANDING_FIRINGS_ADMITTED_INDEX,
    },
    // group_bot_activity (2 B-tree)
    CleanIndexSpec {
        name: "group_bot_activity_bot_group",
        table: "group_bot_activity",
        required_columns: &["space_id", "bot_id", "group_id"],
        ddl: "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_group ON group_bot_activity(space_id, bot_id, group_id)",
    },
    CleanIndexSpec {
        name: "group_bot_activity_bot_seq",
        table: "group_bot_activity",
        required_columns: &["space_id", "bot_id", "last_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_seq ON group_bot_activity(space_id, bot_id, last_seq DESC)",
    },
    // schema 67 lookup indexes (7 B-tree)
    CleanIndexSpec {
        name: "approvals_bot",
        table: "approvals",
        required_columns: &["space_id", "bot_id"],
        ddl: V67_APPROVALS_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "compactions_bot",
        table: "compactions",
        required_columns: &["space_id", "bot_id"],
        ddl: V67_COMPACTIONS_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "library_pins_item",
        table: "library_pins",
        required_columns: &["space_id", "item_kind", "item_id"],
        ddl: V67_LIBRARY_PINS_ITEM_INDEX,
    },
    CleanIndexSpec {
        name: "library_pins_scope",
        table: "library_pins",
        required_columns: &["space_id", "scope_id"],
        ddl: V67_LIBRARY_PINS_SCOPE_INDEX,
    },
    CleanIndexSpec {
        name: "background_processes_owner_key",
        table: "background_processes",
        required_columns: &["space_id", "owner_key"],
        ddl: V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX,
    },
    CleanIndexSpec {
        name: "p2p_peers_owner",
        table: "p2p_peers",
        required_columns: &["space_id", "owner_user_id"],
        ddl: V67_P2P_PEERS_OWNER_INDEX,
    },
    CleanIndexSpec {
        name: "usage_records_bot_created",
        table: "usage_records",
        required_columns: &["space_id", "bot_id", "created_at"],
        ddl: V67_USAGE_RECORDS_BOT_CREATED_INDEX,
    },
];

/// All 3 `pg_trgm` GIN search indexes on the schema 54 renamed tables.
const CLEAN_TABLE_TRGM_INDEXES: [(&str, &str, &str); 3] = [
    ("messages_text_trgm", "messages", "text_folded"),
    ("files_name_trgm", "files", "name_folded"),
    ("file_scopes_name_trgm", "file_scopes", "name_folded"),
];

const CLEAN_SPACE_INDEX_COUNT: usize =
    CLEAN_TABLE_BTREE_INDEXES.len() + CLEAN_TABLE_TRGM_INDEXES.len();

const fn clean_table_index_names() -> [&'static str; CLEAN_SPACE_INDEX_COUNT] {
    let mut names = [""; CLEAN_SPACE_INDEX_COUNT];
    let mut i = 0;
    while i < CLEAN_TABLE_BTREE_INDEXES.len() {
        names[i] = CLEAN_TABLE_BTREE_INDEXES[i].name;
        i += 1;
    }
    let mut j = 0;
    while j < CLEAN_TABLE_TRGM_INDEXES.len() {
        names[CLEAN_TABLE_BTREE_INDEXES.len() + j] = CLEAN_TABLE_TRGM_INDEXES[j].0;
        j += 1;
    }
    names
}

const CLEAN_SPACE_INDEX_NAMES: [&str; CLEAN_SPACE_INDEX_COUNT] = clean_table_index_names();

const CONCURRENT_SPACE_INDEX_COUNT: usize = CLEAN_SPACE_INDEX_COUNT + 2;

const fn concurrent_space_index_names() -> [&'static str; CONCURRENT_SPACE_INDEX_COUNT] {
    let mut names = [""; CONCURRENT_SPACE_INDEX_COUNT];
    let mut i = 0;
    while i < CLEAN_SPACE_INDEX_COUNT {
        names[i] = CLEAN_SPACE_INDEX_NAMES[i];
        i += 1;
    }
    names[CLEAN_SPACE_INDEX_COUNT] = "events_at";
    names[CLEAN_SPACE_INDEX_COUNT + 1] = "commands_created_at";
    names
}

const CONCURRENT_SPACE_INDEX_NAMES: [&str; CONCURRENT_SPACE_INDEX_COUNT] =
    concurrent_space_index_names();

const BASELINE_SPACE_INDEXES: [&str; 27] = [
    V37_EVENT_INDEX,
    V37_SEARCH_INDEX,
    V38_TASK_READY_INDEX,
    V38_RUN_SEQ_INDEX,
    V38_SUBAGENT_HISTORY_INDEX,
    V38_RUN_HISTORY_INDEX,
    V38_SUBAGENT_THREAD_INDEX,
    V38_STANDING_BASELINE_INDEX,
    V38_ACTIVE_BOT_INDEX,
    V62_ACTIVE_BOT_CHAT_INDEX,
    V38_PENDING_DELIVERY_INDEX,
    V38_ACTIVE_SUBAGENT_INDEX,
    V38_STANDING_ACTIVE_INDEX,
    V38_STANDING_QUIET_INDEX,
    V46_APPROVALS_RUN_INDEX,
    V46_RUNS_CHAT_THREAD_INDEX,
    V46_RUNS_SUBAGENT_PARENT_INDEX,
    V47_EVENTS_AT_INDEX,
    V48_COMMANDS_CREATED_AT_INDEX,
    V49_STANDING_FIRINGS_ADMITTED_INDEX,
    V50_TASKS_GROUP_THREAD_INDEX,
    V50_TASKS_BOUND_INDEX,
    V50_TASKS_ASSIGNEE_INDEX,
    V52_QUESTIONS_RUN_INDEX,
    V57_MESSAGES_BOT_CHAT_INDEX,
    V57_MESSAGES_HANDOFF_CHAT_INDEX,
    V57_FILE_SCOPES_AUTHOR_CHAT_INDEX,
];

static FRESH_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(24 * 1024);
    let mut push = |statement: &str| {
        sql.push_str(statement);
        sql.push_str(";\n");
    };
    for group in BASELINE_SPACE_DDL {
        for statement in *group {
            push(statement);
        }
    }
    for statement in V63_SCHEMA {
        push(statement);
    }
    for statement in V64_SCHEMA {
        push(statement);
    }
    for statement in V65_SCHEMA {
        push(statement);
    }
    for statement in V66_SCHEMA {
        push(statement);
    }
    for statement in V67_SCHEMA {
        push(statement);
    }
    for statement in V68_SCHEMA {
        push(statement);
    }
    for statement in BASELINE_SPACE_INDEXES {
        push(statement);
    }
    for statement in [
        "ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT",
        "CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version)",
        "ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS compute_pool TEXT NOT NULL DEFAULT 'default'",
        "CREATE INDEX IF NOT EXISTS cluster_nodes_compute_pool ON cluster_nodes(compute_pool)",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false",
    ] {
        push(statement);
    }
    push(&format!(
        "INSERT INTO neha_schema (version, min_reader_version) VALUES ({SCHEMA_VERSION}, {SCHEMA_VERSION})"
    ));
    for table in SPACE_TABLES {
        push(&format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY"));
        push(&format!("ALTER TABLE {table} FORCE ROW LEVEL SECURITY"));
        push(&format!(
            "CREATE POLICY neha_space_isolation ON {table} \
             USING (space_id = neha_current_space_id()) \
             WITH CHECK (space_id = neha_current_space_id())"
        ));
    }
    sql
});

/// Checks whether a table or view visible to `current_user` exists in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn table_exists(connection: &mut PgConnection, table: &str) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)
}

/// Returns which tables in `tables` exist and are visible to `current_user` in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<Vec<String>, SchemaError> {
    sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(tables)
    .fetch_all(&mut *connection)
    .await.map_err(crate::schema::schema_database)
}

pub(super) async fn existing_table_count(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<usize, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(tables)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    Ok(count.max(0) as usize)
}

/// Checks whether a live column visible to `current_user` exists on a table or
/// view in `current_schema()`, matching `information_schema.columns` rules.
pub async fn column_exists(
    connection: &mut PgConnection,
    table: &str,
    column: &str,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = $2 \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .bind(column)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)
}

async fn existing_column_count(
    connection: &mut PgConnection,
    table: &str,
    columns: &[&str],
) -> Result<usize, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = ANY($2) \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(table)
    .bind(columns)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    Ok(count.max(0) as usize)
}

/// Acquires the schema-initialization advisory lock for the active transaction.
pub async fn acquire_init_lock(connection: &mut PgConnection) -> Result<(), SchemaError> {
    // Keep the legacy 1-arg advisory lock on `public` so mixed N/N-1 processes
    // remain mutually exclusive; scope non-public schemas by name so isolated
    // test schemas initialize concurrently.
    sqlx::query(
        "DO $$ BEGIN \
           IF current_schema() = 'public' THEN \
             PERFORM pg_advisory_xact_lock(734_220_001); \
           ELSE \
             PERFORM pg_advisory_xact_lock(734_220_001, hashtext(COALESCE(current_schema(), ''))); \
           END IF; \
         END $$",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Session-level advisory lock key serializing `migrate-schema` and all
/// post-commit `CREATE/DROP INDEX CONCURRENTLY` work on one schema.
pub const CONCURRENT_INDEX_SESSION_LOCK_KEY: i64 = 734_220_002;

/// Handle for a held session-level PostgreSQL advisory lock.
#[derive(Debug, Clone)]
pub struct SchemaSessionLock {
    key: i64,
    schema: String,
}

pub(super) async fn current_schema_name(
    connection: &mut PgConnection,
) -> Result<String, SchemaError> {
    let schema: Option<String> = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    schema
        .filter(|name| !name.is_empty())
        .ok_or_else(|| SchemaError::Database("PostgreSQL current_schema() is empty".to_owned()))
}

/// Acquires a session-level PostgreSQL advisory lock sharing the exact same
/// 1-arg (`public`) / 2-arg (non-`public`) keyspace as the corresponding
/// transaction-scoped lock so autocommit `CREATE/DROP INDEX CONCURRENTLY`
/// phases remain mutually exclusive with both N and N-1 binaries.
pub async fn acquire_schema_session_lock(
    connection: &mut PgConnection,
    key: i64,
) -> Result<SchemaSessionLock, SchemaError> {
    let schema = current_schema_name(connection).await?;
    if schema == "public" {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    } else {
        let key_i32 = i32::try_from(key).map_err(|_| {
            SchemaError::Database(format!("advisory lock key {key} exceeds integer range"))
        })?;
        sqlx::query("SELECT pg_advisory_lock($1, hashtext($2))")
            .bind(key_i32)
            .bind(&schema)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(SchemaSessionLock { key, schema })
}

/// Releases a session-level PostgreSQL advisory lock acquired by
/// [`acquire_schema_session_lock`].
pub async fn release_schema_session_lock(
    connection: &mut PgConnection,
    lock: SchemaSessionLock,
) -> Result<(), SchemaError> {
    let unlocked: bool = if lock.schema == "public" {
        sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(lock.key)
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?
    } else {
        let key_i32 = i32::try_from(lock.key).map_err(|_| {
            SchemaError::Database(format!(
                "advisory lock key {} exceeds integer range",
                lock.key
            ))
        })?;
        sqlx::query_scalar("SELECT pg_advisory_unlock($1, hashtext($2))")
            .bind(key_i32)
            .bind(&lock.schema)
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?
    };
    if !unlocked {
        return Err(SchemaError::Database(format!(
            "PostgreSQL advisory lock {} for schema {} was not held on unlock",
            lock.key, lock.schema
        )));
    }
    Ok(())
}

/// Resolved schemas of `pg_trgm` and `btree_gin` (which may live in `public`
/// or a DBA-managed schema such as `extensions`).
#[derive(Debug, Clone)]
struct SearchExtensionSchemas {
    pg_trgm: String,
    btree_gin: String,
}

async fn read_search_extensions(
    connection: &mut PgConnection,
) -> Result<(Option<String>, Option<String>), SchemaError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT e.extname, n.nspname \
         FROM pg_catalog.pg_extension e \
         JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace \
         WHERE e.extname IN ('pg_trgm', 'btree_gin')",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let mut pg_trgm = None;
    let mut btree_gin = None;
    for (name, schema) in rows {
        match name.as_str() {
            "pg_trgm" => pg_trgm = Some(schema),
            "btree_gin" => btree_gin = Some(schema),
            _ => {}
        }
    }
    Ok((pg_trgm, btree_gin))
}

async fn search_extensions_ready(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    Ok(pg_trgm.is_some() && btree_gin.is_some())
}

/// Counts clean lookup indexes whose owner table is absent.
///
/// Optional tables (`library_pins`, `background_processes`, `p2p_peers`, and
/// `usage_records`) are gated by their own schema-version probes; when one is
/// missing its indexes cannot exist, so a clean-index check must not count
/// them against a schema that predates or tests the absence of that table.
async fn absent_lookup_index_count(connection: &mut PgConnection) -> Result<usize, SchemaError> {
    let mut absent = 0;
    if !table_exists(connection, "library_pins").await? {
        absent += 2;
    }
    for table in ["background_processes", "p2p_peers", "usage_records"] {
        if !table_exists(connection, table).await? {
            absent += 1;
        }
    }
    Ok(absent)
}

/// Logs once per process that PostgreSQL trigram search acceleration is
/// unavailable.
///
/// A managed PostgreSQL deployment may not let the schema owner run
/// `CREATE EXTENSION`. That must not block a Space from starting: the three
/// trigram GIN indexes are an acceleration, while search results are produced
/// by the same predicates in every case.
fn warn_search_extensions_unavailable(reason: &str) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.search_extensions.unavailable",
            reason,
            "pg_trgm/btree_gin could not be installed by the schema owner; skipping PostgreSQL trigram search indexes. Install both extensions once as a superuser and rerun migrate-schema --expand to enable them."
        );
    });
}

async fn ensure_search_extensions_in_tx(
    connection: &mut PgConnection,
) -> Result<Option<SearchExtensionSchemas>, SchemaError> {
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    if let (Some(pg_trgm), Some(btree_gin)) = (pg_trgm, btree_gin) {
        return Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin }));
    }
    let available: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_catalog.pg_available_extensions \
         WHERE name IN ('pg_trgm', 'btree_gin')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if available != 2 {
        warn_search_extensions_unavailable("pg_trgm or btree_gin is not installed on the server");
        return Ok(None);
    }
    // Serialize database-wide `CREATE EXTENSION` calls across parallel test
    // schemas and concurrent Pod startups so PostgreSQL's `pg_extension`
    // unique catalog index never races.
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_008)")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    if let (Some(pg_trgm), Some(btree_gin)) = (pg_trgm.clone(), btree_gin.clone()) {
        return Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin }));
    }
    // A permission failure aborts the current PostgreSQL transaction. Guard the
    // CREATE EXTENSION calls with a savepoint so startup/expand can skip the
    // acceleration instead of failing the Space open.
    sqlx::query("SAVEPOINT neha_search_extensions")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let install = async {
        if pg_trgm.is_none() {
            sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA public")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        if btree_gin.is_none() {
            sqlx::query("CREATE EXTENSION IF NOT EXISTS btree_gin SCHEMA public")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        Ok::<(), SchemaError>(())
    }
    .await;
    if let Err(error) = install {
        let _ = sqlx::query("ROLLBACK TO SAVEPOINT neha_search_extensions")
            .execute(&mut *connection)
            .await;
        let _ = sqlx::query("RELEASE SAVEPOINT neha_search_extensions")
            .execute(&mut *connection)
            .await;
        warn_search_extensions_unavailable(&error.to_string());
        return Ok(None);
    }
    sqlx::query("RELEASE SAVEPOINT neha_search_extensions")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    match (pg_trgm, btree_gin) {
        (Some(pg_trgm), Some(btree_gin)) => Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin })),
        _ => {
            warn_search_extensions_unavailable(
                "pg_trgm or btree_gin was not present after installation",
            );
            Ok(None)
        }
    }
}

fn trgm_index_ddl(
    concurrently: bool,
    index_name: &str,
    table: &str,
    column: &str,
    ext: &SearchExtensionSchemas,
) -> String {
    let mode = if concurrently { "CONCURRENTLY " } else { "" };
    let btree_gin = quote_pg_identifier(&ext.btree_gin);
    let pg_trgm = quote_pg_identifier(&ext.pg_trgm);
    format!(
        "CREATE INDEX {mode}IF NOT EXISTS {index_name} ON {table} \
         USING gin (space_id {btree_gin}.uuid_ops, {column} {pg_trgm}.gin_trgm_ops)"
    )
}

/// Verifies that every required B-tree lookup index (61 on the canonical and
/// schema 67 lookup tables, including the schema 57 and schema 60 indexes) and,
/// when `pg_trgm` and `btree_gin` are installed, the 3 `pg_trgm` GIN search
/// indexes exist in `current_schema()` and have `indisvalid = true`.
pub async fn clean_space_indexes_valid(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let trgm_ready = search_extensions_ready(connection).await?;
    let mut required = if trgm_ready {
        CLEAN_SPACE_INDEX_NAMES.len()
    } else {
        CLEAN_TABLE_BTREE_INDEXES.len()
    };
    required -= absent_lookup_index_count(connection).await?;
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&CLEAN_SPACE_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == required as i64)
}

async fn all_concurrent_space_indexes_valid(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let trgm_ready = search_extensions_ready(connection).await?;
    let mut required = if trgm_ready {
        CONCURRENT_SPACE_INDEX_NAMES.len()
    } else {
        CLEAN_TABLE_BTREE_INDEXES.len() + 2
    };
    required -= absent_lookup_index_count(connection).await?;
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&CONCURRENT_SPACE_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == required as i64)
}

struct ConcurrentIndexCatalog {
    quoted_schema: String,
    table_columns: std::collections::HashMap<String, std::collections::HashSet<String>>,
    index_validity: std::collections::HashMap<String, bool>,
}

impl ConcurrentIndexCatalog {
    async fn ensure(
        &self,
        connection: &mut PgConnection,
        index_name: &str,
        table: &str,
        required_columns: &[&str],
        create_sql: &str,
    ) -> Result<(), SchemaError> {
        let Some(columns) = self.table_columns.get(table) else {
            return Ok(());
        };
        if !required_columns.iter().all(|col| columns.contains(*col)) {
            return Ok(());
        }
        match self.index_validity.get(index_name).copied() {
            Some(true) => return Ok(()),
            Some(false) => {
                let quoted = quote_pg_identifier(index_name);
                let drop_sql = format!(
                    "DROP INDEX CONCURRENTLY IF EXISTS {}.{quoted}",
                    self.quoted_schema
                );
                sqlx::query(sqlx::AssertSqlSafe(drop_sql))
                    .execute(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
            }
            None => {}
        }
        sqlx::query(sqlx::AssertSqlSafe(create_sql.to_owned()))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        Ok(())
    }
}

/// Ensures all 66 concurrent Space indexes (all 61 B-tree indexes on canonical
/// and schema 67 lookup tables plus 3 `pg_trgm` GIN indexes, plus `events_at`
/// and `commands_created_at`) non-blockingly using `CREATE INDEX CONCURRENTLY`.
/// Must run outside a transaction on an autocommit connection while holding
/// [`CONCURRENT_INDEX_SESSION_LOCK_KEY`].
pub async fn ensure_concurrent_space_indexes(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if all_concurrent_space_indexes_valid(connection).await? {
        return Ok(());
    }
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    // Bulk-fetch table columns and existing index validity in two catalog
    // queries instead of three round-trips per index across all clean specs.
    let column_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.attname::text \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let mut table_columns: std::collections::HashMap<String, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    for (table, column) in column_rows {
        table_columns.entry(table).or_default().insert(column);
    }
    let index_rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT c.relname::text, i.indisvalid \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1)",
    )
    .bind(&CONCURRENT_SPACE_INDEX_NAMES[..])
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let catalog = ConcurrentIndexCatalog {
        quoted_schema,
        table_columns,
        index_validity: index_rows.into_iter().collect(),
    };

    for spec in CLEAN_TABLE_BTREE_INDEXES {
        let concurrent_sql = spec.ddl.replace(
            "CREATE INDEX IF NOT EXISTS ",
            "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
        );
        catalog
            .ensure(
                connection,
                spec.name,
                spec.table,
                spec.required_columns,
                &concurrent_sql,
            )
            .await?;
    }
    let events_at_sql = V47_EVENTS_AT_INDEX.replace(
        "CREATE INDEX IF NOT EXISTS ",
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
    );
    let commands_created_at_sql = V48_COMMANDS_CREATED_AT_INDEX.replace(
        "CREATE INDEX IF NOT EXISTS ",
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
    );
    catalog
        .ensure(
            connection,
            "events_at",
            "events",
            &["space_id", "at"],
            &events_at_sql,
        )
        .await?;
    catalog
        .ensure(
            connection,
            "commands_created_at",
            "commands",
            &["space_id", "created_at"],
            &commands_created_at_sql,
        )
        .await?;
    let needs_trgm = CLEAN_TABLE_TRGM_INDEXES
        .iter()
        .any(|(index_name, table, col)| {
            catalog
                .table_columns
                .get(*table)
                .is_some_and(|cols| cols.contains("space_id") && cols.contains(*col))
                && catalog.index_validity.get(*index_name).copied() != Some(true)
        });
    if needs_trgm {
        let ext = match read_search_extensions(connection).await? {
            (Some(pg_trgm), Some(btree_gin)) => Some(SearchExtensionSchemas { pg_trgm, btree_gin }),
            _ => {
                let mut tx = connection
                    .begin()
                    .await
                    .map_err(crate::schema::schema_database)?;
                let resolved = match ensure_search_extensions_in_tx(&mut tx).await {
                    Ok(resolved) => resolved,
                    Err(err) => {
                        let _ = tx.rollback().await;
                        return Err(err);
                    }
                };
                tx.commit().await.map_err(crate::schema::schema_database)?;
                resolved
            }
        };
        if let Some(ext) = ext {
            for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
                let ddl = trgm_index_ddl(true, index_name, table, col, &ext);
                catalog
                    .ensure(connection, index_name, table, &["space_id", col], &ddl)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Returns whether the active PostgreSQL schema has no tables or views yet.
pub async fn schema_is_empty(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)
}

/// Installs the fresh Space baseline DDL, version row, and RLS policies inside
/// an existing owner transaction.
pub async fn install_fresh_space_tables_in_tx(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let ext = ensure_search_extensions_in_tx(connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_BASELINE_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if let Some(ext) = ext {
        for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
            let ddl = trgm_index_ddl(false, index_name, table, col, &ext);
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    Ok(())
}

/// Installs the event-delete guard, migration reader, runtime/gateway grants,
/// and immediate event ACL finalization for a fresh schema inside an owner
/// transaction.
pub async fn finalize_fresh_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    ensure_cross_space_scan(connection).await?;
    grant_runtime_role(connection).await?;
    // A fresh baseline has no N-1 Pod to keep compatible; make its event
    // log append-only immediately.
    finalize_event_delete_guard(connection, false).await?;
    Ok(())
}

/// Verifies the Space baseline tables, columns, and token index before startup
/// converges or expands the schema.
///
/// A missing baseline object is a damaged or partial schema; a rollout cannot
/// recreate it and `migrate-schema --expand` cannot repair it.
pub async fn verify_space_baseline_objects_in_tx(
    connection: &mut PgConnection,
    space: i64,
) -> Result<(), SchemaError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                format!(
                    "the PostgreSQL schema {space} is missing required Space baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                )
                .into(),
            )
            .to_string(),
        ));
    }
    Ok(())
}

/// Verifies that an existing pre-current Space baseline already has its
/// required rollout objects before owner startup converges it.
pub async fn verify_existing_space_objects_in_tx(
    connection: &mut PgConnection,
    space: i64,
) -> Result<(), SchemaError> {
    verify_space_baseline_objects_in_tx(connection, space).await?;
    if !v63_schema_present(connection).await?
        || !v64_schema_present(connection).await?
        || !v65_schema_present(connection).await?
        || !v66_schema_present(connection).await?
        || !v68_schema_present(connection).await?
        || !clean_space_indexes_valid(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                format!(
                    "the PostgreSQL schema {space} baseline is missing schema 63/64/65/66 objects, schema 67 indexes, schema 68 update policy, or valid clean indexes; run migrate-schema --expand before startup"
                )
                .into(),
            )
            .to_string(),
        ));
    }
    Ok(())
}

/// Applies idempotent Space-side object upgrades and security policies inside
/// an existing owner transaction without changing `neha_schema.version`.
pub async fn upgrade_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_cluster_schema(connection).await?;
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    Ok(())
}

/// Runs the Space-side expand steps inside an owner transaction.
pub async fn expand_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "the PostgreSQL Space baseline is missing required baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                    .into(),
            )
            .to_string(),
        ));
    }
    ensure_cluster_schema(connection).await?;
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    grant_runtime_role(connection).await?;
    Ok(())
}

/// Converges all Space-side tables, indexes, version metadata, and RLS policies
/// inside an existing owner transaction.
pub async fn converge_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    for group in BASELINE_SPACE_DDL {
        for statement in *group {
            sqlx::query(*statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    for statement in BASELINE_SPACE_INDEXES {
        sqlx::query(statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    let ext = ensure_search_extensions_in_tx(connection).await?;
    if let Some(ext) = ext {
        for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
            let ddl = trgm_index_ddl(false, index_name, table, col, &ext);
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    ensure_cluster_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    check_version(connection, "neha_schema", SCHEMA_VERSION).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    Ok(())
}

/// Creates or verifies the Space baseline schema in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(crate::schema::schema_database)?;
    initialize_connection(&mut connection).await
}

pub(super) async fn initialize_connection(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let mut transaction = connection
        .begin()
        .await
        .map_err(crate::schema::schema_database)?;
    acquire_init_lock(&mut transaction).await?;
    if schema_is_empty(&mut transaction).await? {
        install_fresh_space_tables_in_tx(&mut transaction).await?;
        finalize_fresh_space_in_tx(&mut transaction).await?;
        transaction
            .commit()
            .await
            .map_err(crate::schema::schema_database)?;
        return Ok(());
    }
    if let Some(space) = table_version(&mut transaction, "neha_schema").await? {
        if space > SCHEMA_VERSION {
            return Err(SchemaError::TooNew {
                found: space,
                supported: SCHEMA_VERSION,
            });
        }
        if space < OLDEST_SUPPORTED_SPACE_VERSION {
            return Err(SchemaError::Database(sqlx::Error::Configuration(
                format!(
                    "unsupported PostgreSQL baseline Space {space}; supported Space versions are {} through {}; restore a supported backup or migrate it offline",
                    OLDEST_SUPPORTED_SPACE_VERSION,
                    SCHEMA_VERSION,
                )
                .into(),
            ).to_string()));
        }
        if space < SCHEMA_VERSION {
            verify_existing_space_objects_in_tx(&mut transaction, space).await?;
            // Existing baselines keep their physical version and minimum reader
            // versions. The presence gates above prevent startup from installing
            // missing rollout tables or columns.
            upgrade_space_tables_in_tx(&mut transaction).await?;
            grant_runtime_role(&mut transaction).await?;
            // A shared schema 39 is not proof that contract finalized the
            // event ACL; only the durable marker is.
            preserve_finalized_event_delete_guard(&mut transaction).await?;
            transaction
                .commit()
                .await
                .map_err(crate::schema::schema_database)?;
            ensure_concurrent_space_indexes_locked(connection).await?;
            return Ok(());
        }
        verify_space_baseline_objects_in_tx(&mut transaction, space).await?;
    }
    initialize_convergence(&mut transaction).await?;
    transaction
        .commit()
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_concurrent_space_indexes_locked(connection).await?;
    Ok(())
}

/// Ensures the additive concurrent Space indexes exist and are valid, taking
/// the shared [`CONCURRENT_INDEX_SESSION_LOCK_KEY`] only when at least one
/// index is missing or `indisvalid = false`.
pub async fn ensure_concurrent_space_indexes_locked(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if all_concurrent_space_indexes_valid(connection).await? {
        return Ok(());
    }
    let lock = acquire_schema_session_lock(connection, CONCURRENT_INDEX_SESSION_LOCK_KEY).await?;
    let result = ensure_concurrent_space_indexes(connection).await;
    let unlock = release_schema_session_lock(connection, lock).await;
    match (result, unlock) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(err), _) => Err(err),
        (Ok(()), Err(err)) => Err(err),
    }
}

async fn initialize_convergence(connection: &mut PgConnection) -> Result<(), SchemaError> {
    converge_space_tables_in_tx(connection).await?;
    grant_runtime_role(connection).await?;
    preserve_finalized_event_delete_guard(connection).await?;
    Ok(())
}

/// Adds the Space Cluster placement tables without rewriting an existing baseline.
pub async fn ensure_cluster_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false, app_version TEXT, compute_pool TEXT NOT NULL DEFAULT 'default');\n\
         ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT;\n\
         ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS compute_pool TEXT NOT NULL DEFAULT 'default';\n\
         ALTER TABLE cluster_nodes ALTER COLUMN compute_pool SET DEFAULT 'default';\n\
         ALTER TABLE cluster_nodes ALTER COLUMN compute_pool SET NOT NULL;\n\
         CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL);\n\
         CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at);\n\
         ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS owner_pod_id UUID;\n\
         ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS draining BOOLEAN NOT NULL DEFAULT false;\n\
         CREATE TABLE IF NOT EXISTS space_worker_cleanups (space_id UUID PRIMARY KEY, epoch BIGINT NOT NULL, keep_data BOOLEAN NOT NULL, created_at BIGINT NOT NULL);\n\
         ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT;\n\
         UPDATE neha_schema SET min_reader_version = version WHERE min_reader_version IS NULL;\n\
         ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false;\n\
         CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version);\n\
         CREATE INDEX IF NOT EXISTS cluster_nodes_compute_pool ON cluster_nodes(compute_pool);\n",
    )
    .execute(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    ensure_cluster_compute_pool_index(connection).await?;
    Ok(())
}

/// The exact `cluster_nodes_compute_pool` index shape schema 46 requires.
const CLUSTER_COMPUTE_POOL_INDEX_PRESENT: &str = "SELECT EXISTS(SELECT 1 \
     FROM pg_catalog.pg_index i \
     JOIN pg_catalog.pg_class idx ON idx.oid = i.indexrelid \
     JOIN pg_catalog.pg_class tbl ON tbl.oid = i.indrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = tbl.relnamespace \
     JOIN pg_catalog.pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = i.indkey[0] \
     WHERE n.nspname = current_schema() \
       AND idx.relname = 'cluster_nodes_compute_pool' \
       AND tbl.relname = 'cluster_nodes' \
       AND i.indisvalid AND i.indpred IS NULL AND i.indexprs IS NULL \
       AND i.indnatts = 1 AND a.attname = 'compute_pool')";

/// Repairs the `cluster_nodes_compute_pool` index if an older or partial
/// baseline created it under the right name with the wrong key.
async fn ensure_cluster_compute_pool_index(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let correct: bool = sqlx::query_scalar(CLUSTER_COMPUTE_POOL_INDEX_PRESENT)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if correct {
        return Ok(());
    }
    sqlx::query("DROP INDEX IF EXISTS cluster_nodes_compute_pool")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS cluster_nodes_compute_pool ON cluster_nodes(compute_pool)",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Grants the optional read-only migration catalog role access to Space ids.
///
/// The role is a normal NOSUPERUSER/NOBYPASSRLS login. A permissive SELECT
/// policy lets it enumerate ids without weakening the runtime role's forced
/// row-level security. Standalone deployments that do not run `migrate-db` can
/// omit the role; initialization only emits an actionable warning.
pub async fn ensure_migrate_reader(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role: Option<(bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = $1",
    )
    .bind(MIGRATE_READER_ROLE)
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let Some((login, bypass, superuser, createdb, createrole)) = role else {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.migrate_reader.missing",
            "neha_migrate_reader is absent; migrate-db needs NEHA_PG_CATALOG_DATABASE_URL and the DBA-created role"
        );
        return Ok(());
    };
    if !login || bypass || superuser || createdb || createrole {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.migrate_reader.invalid",
            "neha_migrate_reader must be LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; migration catalog policies were not installed"
        );
        return Ok(());
    }
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = quote_pg_identifier(&schema);
    let migrate_role = quote_pg_identifier(MIGRATE_READER_ROLE);
    let mut script = format!("GRANT USAGE ON SCHEMA {schema} TO {migrate_role};\n");
    let has_legacy_snapshots = table_exists(connection, "space_snapshots").await?;
    for table in MIGRATE_READER_TABLES
        .into_iter()
        .chain(has_legacy_snapshots.then_some("space_snapshots"))
    {
        let policy = format!("{table}_migrate_read");
        script.push_str(&format!(
            "GRANT SELECT ON {schema}.{table} TO {migrate_role};\n\
             DO $neha$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_policy p \
                 JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() AND c.relname = '{table}' AND p.polname = '{policy}') THEN \
                 CREATE POLICY {policy} ON {table} FOR SELECT TO {migrate_role} USING (true); \
               END IF; \
             END $neha$;\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

pub fn quote_pg_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// The runtime role named by `NEHA_PG_RUNTIME_ROLE`, when one is configured.
pub fn configured_runtime_role() -> Result<Option<String>, SchemaError> {
    let Some(role) = std::env::var("NEHA_PG_RUNTIME_ROLE").ok() else {
        return Ok(None);
    };
    if !valid_role(&role) {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "NEHA_PG_RUNTIME_ROLE must be a simple SQL identifier".into(),
            )
            .to_string(),
        ));
    }
    Ok(Some(role))
}

/// Keeps `neha_schema` (and `host_schema`, when present) read-only for the
/// runtime role and `PUBLIC`, so only the schema owner can mutate version or
/// rollout-gate metadata.
async fn revoke_schema_version_table_mutation(
    connection: &mut PgConnection,
    current_schema: String,
    role: Option<String>,
) -> Result<(), SchemaError> {
    let mut tables = vec!["neha_schema"];
    if table_exists(connection, "host_schema").await? {
        tables.push("host_schema");
    }
    let quoted_role = role.map(|role| quote_pg_identifier(&role));
    let mut script = String::new();
    for table in tables {
        match &quoted_role {
            Some(quoted_role) => {
                script.push_str(&format!(
                    "REVOKE ALL ON TABLE {current_schema}.{table} FROM PUBLIC, {quoted_role};\n\
                     GRANT SELECT ON TABLE {current_schema}.{table} TO {quoted_role};\n"
                ));
            }
            None => {
                script.push_str(&format!(
                    "REVOKE ALL ON TABLE {current_schema}.{table} FROM PUBLIC;\n"
                ));
            }
        }
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

pub async fn grant_runtime_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    grant_gateway_role(connection).await?;
    let Some(role) = configured_runtime_role()? else {
        return Ok(());
    };
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    let quoted_role = quote_pg_identifier(&role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events_batch(UUID, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_prune_space_events(UUID, BIGINT, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_due_wakeups(INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_pending_worker_cleanups() TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_channel_poll_candidates() TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    revoke_schema_version_table_mutation(connection, current_schema.clone(), Some(role.clone()))
        .await?;
    Ok(())
}

/// Whether the event ACL finalization ran for this record.
///
/// Schema version 39 predates the guard, so an old 39 binary and this build
/// share it: the physical version cannot mean finalized. This durable marker is
/// set only by the fresh-baseline finalize and by contract.
async fn ensure_event_guard_marker_column(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if !column_exists(connection, "neha_schema", "event_guard_finalized").await? {
        sqlx::query(
            "ALTER TABLE neha_schema \
             ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false",
        )
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

pub async fn event_guard_finalized(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    let finalized: Option<bool> =
        sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    Ok(finalized.unwrap_or(false))
}

async fn mark_event_guard_finalized(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    sqlx::query("UPDATE neha_schema SET event_guard_finalized = true")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Revokes the runtime role's direct event mutation privileges and records the
/// finalization.
///
/// `events` becomes append-only only after every N-1 Pod has exited. Expand
/// keeps the previous binary's `UPDATE`/`DELETE` grant so that binary can still
/// purge an expired Space by direct `DELETE`; contract tightens the grant after
/// the rollout gate passes.
///
/// `require_runtime_role` is set by explicit contract: a missing role cannot
/// remove the runtime grants and must refuse rather than report a finalized
/// rollout. A fresh baseline has no prior runtime grant, so it may finalize
/// without one.
pub async fn finalize_event_delete_guard(
    connection: &mut PgConnection,
    require_runtime_role: bool,
) -> Result<(), SchemaError> {
    // Tighten `neha_purge_space_events*` to draining-only (removing the legacy
    // `neha.migration_resume` GUC bypass) before locking down direct event ACLs.
    ensure_event_delete_guard(connection).await?;
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    // PUBLIC never keeps direct event mutation, even when this owner
    // connection names no runtime role.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let role = configured_runtime_role()?;
    if require_runtime_role && role.is_none() {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "finalizing the event-delete guard requires NEHA_PG_RUNTIME_ROLE; the runtime role's direct UPDATE/DELETE on events cannot be revoked without it"
                .into(),
        ).to_string()));
    }
    if let Some(role) = &role {
        revoke_runtime_event_mutation(connection, &current_schema, role).await?;
    }
    revoke_schema_version_table_mutation(connection, current_schema, role).await?;
    mark_event_guard_finalized(connection).await?;
    Ok(())
}

/// Re-applies the finalized ACL after a code path restores broad runtime
/// grants. Nothing changes until the durable marker says finalization ran, so a
/// shared schema 39 remains compatible with an N-1 binary.
pub async fn preserve_finalized_event_delete_guard(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if !event_guard_finalized(connection).await? {
        return Ok(());
    }
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if let Some(role) = configured_runtime_role()? {
        revoke_runtime_event_mutation(connection, &current_schema, &role).await?;
    }
    Ok(())
}

async fn revoke_runtime_event_mutation(
    connection: &mut PgConnection,
    current_schema: &str,
    role: &str,
) -> Result<(), SchemaError> {
    let quoted_role = quote_pg_identifier(role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events_batch(UUID, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_prune_space_events(UUID, BIGINT, INT) TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the strict owner-owned event-delete guard functions (`draining`
/// Spaces only — no `neha.migration_resume` GUC bypass).
///
/// Once contract finalizes the guard ACL, the runtime role may append events
/// but never update or delete them directly:
/// - `neha_purge_space_events(UUID)` clears a draining Space in one call.
/// - `neha_purge_space_events_batch(UUID, INT)` clears at most `batch_limit`
///   event rows per transaction for a draining Space.
/// - `neha_prune_space_events(UUID, BIGINT, INT)` deletes at most `batch_limit`
///   bounded-retention event rows with `seq <= max_seq` once
///   `neha_schema.min_reader_version >= EVENT_RETENTION_SCHEMA_VERSION` and
///   both `meta.floor_seq` and `meta.projection_seq` are `>= max_seq`.
///
/// Offline `migrate-db --resume` deletes `events` through the owner connection
/// directly and no longer needs any runtime GUC bypass. Every function
/// re-checks the transaction's `neha.space_id` scope against `target_space`
/// and locks `search_path` to `{schema}, pg_catalog, pg_temp`.
pub async fn ensure_event_delete_guard(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = quote_pg_identifier(&schema);
    let purge_guard_check = "IF NOT draining THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events: the Space is not draining'; \
         END IF;";
    let purge_batch_guard_check = "IF NOT draining THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events_batch: the Space is not draining'; \
         END IF;";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION {schema}.neha_purge_space_events(target_space UUID) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ \
         DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           draining BOOLEAN := false; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events: the transaction Space scope does not match the target'; \
           END IF; \
           SELECT COALESCE(bool_or(lease.draining), false) INTO draining \
             FROM space_leases lease WHERE lease.space_id = target_space; \
           {purge_guard_check} \
           DELETE FROM events WHERE space_id = target_space; \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_purge_space_events(UUID) FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {schema}.neha_purge_space_events_batch(target_space UUID, batch_limit INT) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ \
         DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           draining BOOLEAN := false; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events_batch: the transaction Space scope does not match the target'; \
           END IF; \
           IF batch_limit IS NULL OR batch_limit <= 0 THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events_batch: batch_limit must be positive'; \
           END IF; \
           SELECT COALESCE(bool_or(lease.draining), false) INTO draining \
             FROM space_leases lease WHERE lease.space_id = target_space; \
           {purge_batch_guard_check} \
           WITH doomed AS ( \
             SELECT seq FROM events \
             WHERE space_id = target_space \
             ORDER BY seq ASC \
             LIMIT batch_limit \
           ) \
           DELETE FROM events \
           WHERE space_id = target_space AND seq IN (SELECT seq FROM doomed); \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_purge_space_events_batch(UUID, INT) FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {schema}.neha_prune_space_events(target_space UUID, max_seq BIGINT, batch_limit INT) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ \
         DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           min_reader BIGINT := NULL; \
           current_last BIGINT := NULL; \
           current_floor BIGINT := NULL; \
           current_projection BIGINT := NULL; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: the transaction Space scope does not match the target'; \
           END IF; \
           IF max_seq IS NULL OR max_seq <= 0 THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: max_seq must be positive'; \
           END IF; \
           IF batch_limit IS NULL OR batch_limit <= 0 THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: batch_limit must be positive'; \
           END IF; \
           SELECT s.min_reader_version INTO min_reader FROM neha_schema s LIMIT 1; \
           IF min_reader IS NULL OR min_reader < {EVENT_RETENTION_SCHEMA_VERSION} THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: neha_schema.min_reader_version (%) is below required version %', \
               min_reader, {EVENT_RETENTION_SCHEMA_VERSION}; \
           END IF; \
           SELECT c.last_seq INTO current_last \
             FROM space_cursors c WHERE c.space_id = target_space; \
           IF current_last IS NULL OR current_last < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: space_cursors.last_seq (%) must be >= max_seq (%) before pruning', \
               current_last, max_seq; \
           END IF; \
           SELECT NULLIF(m.value, '')::BIGINT INTO current_floor \
             FROM meta m WHERE m.space_id = target_space AND m.key = 'floor_seq'; \
           IF current_floor IS NULL OR current_floor < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: meta.floor_seq (%) must be >= max_seq (%) before pruning', \
               current_floor, max_seq; \
           END IF; \
           SELECT NULLIF(m.value, '')::BIGINT INTO current_projection \
             FROM meta m WHERE m.space_id = target_space AND m.key = 'projection_seq'; \
           IF current_projection IS NULL OR current_projection < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: meta.projection_seq (%) must be >= max_seq (%) before pruning', \
               current_projection, max_seq; \
           END IF; \
           WITH doomed AS ( \
             SELECT seq FROM events \
             WHERE space_id = target_space AND seq <= max_seq \
             ORDER BY seq ASC \
             LIMIT batch_limit \
           ) \
           DELETE FROM events \
           WHERE space_id = target_space AND seq IN (SELECT seq FROM doomed); \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_prune_space_events(UUID, BIGINT, INT) FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Returns the configured Gateway role name when that PostgreSQL role exists.
pub async fn configured_gateway_role_if_exists(
    connection: &mut PgConnection,
) -> Result<Option<String>, SchemaError> {
    let role = std::env::var("NEHA_PG_GATEWAY_ROLE").unwrap_or_else(|_| "neha_gateway".to_owned());
    if !valid_role(&role) {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "NEHA_PG_GATEWAY_ROLE must be a simple SQL identifier".into(),
            )
            .to_string(),
        ));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(&role)
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    Ok(exists.then_some(role))
}

/// Grants the separate Gateway role only the Space metadata needed for routing.
async fn grant_gateway_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let Some(role) = configured_gateway_role_if_exists(connection).await? else {
        return Ok(());
    };
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    let quoted_role = quote_pg_identifier(&role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT SELECT ON cluster_nodes, space_leases TO {quoted_role};\n\
         DROP POLICY IF EXISTS neha_gateway_routing ON space_leases;\n\
         CREATE POLICY neha_gateway_routing ON space_leases FOR SELECT TO {quoted_role} USING (true);\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

const RESERVED_PG_PSEUDO_ROLES: [&str; 6] = [
    "public",
    "none",
    "current_user",
    "session_user",
    "current_role",
    "user",
];

fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && !RESERVED_PG_PSEUDO_ROLES
            .iter()
            .any(|reserved| role.eq_ignore_ascii_case(reserved))
        && role.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        })
}

/// Reads the version from a schema version table when it exists in `current_schema()`.
pub async fn table_version(
    connection: &mut PgConnection,
    table: &str,
) -> Result<Option<i64>, SchemaError> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if !present {
        return Ok(None);
    }
    let version: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    Ok(Some(version))
}

/// Checks that every baseline Space table (plus `cluster_nodes`) exists and is
/// visible to `current_user` in `current_schema()`.
///
/// The additive schema 63 `digest_watermarks`, schema 64 `p2p_peers`, and
/// schema 65 `bot_template_links` tables are gated separately by
/// [`v63_schema_present`], [`v64_schema_present`], and [`v65_schema_present`];
/// schema 66 columns are gated by [`v66_schema_present`] so unexpanded
/// N-1/N-2 databases report the exact rollout requirement; schema 67 lookup
/// indexes are enforced by [`clean_space_indexes_valid`].
pub async fn space_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let mut required: Vec<&str> = SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| {
            !V63_TABLES.contains(table)
                && !V64_TABLES.contains(table)
                && !V65_TABLES.contains(table)
        })
        .collect();
    required.push("cluster_nodes");
    Ok(existing_table_count(connection, &required).await? == required.len())
}

/// Checks whether a named unique index exists on a table in the active
/// schema and is valid.
async fn unique_index_valid(
    connection: &mut PgConnection,
    table: &str,
    index: &str,
) -> Result<bool, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_class t ON t.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
         WHERE n.nspname = current_schema() \
           AND t.relname = $1 \
           AND c.relname = $2 \
           AND i.indisvalid \
           AND i.indisunique",
    )
    .bind(table)
    .bind(index)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(count == 1)
}

/// Checks the schema 62 baseline catalog additions folded with the schema 61
/// layout that are not covered by
/// table presence alone: the channel/locale auxiliary tables and their columns,
/// `runs.finished_at`, the `page_public_links` token index, and the columns of
/// `library_pins`, `approval_exceptions`, and `labs_overrides`.
pub async fn baseline_space_catalog_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let mut tables: Vec<&str> = Vec::new();
    tables.extend(V56_TABLES);
    tables.extend(V58_TABLES);
    tables.extend(V59_TABLES);
    tables.extend(V60_TABLES);
    tables.extend(V61_TABLES);
    if existing_table_count(connection, &tables).await? != tables.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "channel_delivered_cards",
        &[
            "space_id",
            "connection_id",
            "card_kind",
            "card_id",
            "chat_id",
            "external_message_id",
            "created_at",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "channel_missed_notices",
        &[
            "space_id",
            "id",
            "connection_id",
            "kind",
            "summary",
            "created_at",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "user_locales",
        &["space_id", "user_id", "locale", "updated_at"],
    )
    .await?
        != 4
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "page_public_links",
        &["space_id", "page_id", "token_hash", "enabled_at", "seq"],
    )
    .await?
        != 5
    {
        return Ok(false);
    }
    if !unique_index_valid(connection, "page_public_links", "page_public_links_token").await? {
        return Ok(false);
    }
    let finished_at: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'runs' \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND a.attname = 'finished_at' \
           AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'bigint' \
           AND NOT a.attnotnull \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if finished_at != 1 {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "library_pins",
        &[
            "space_id",
            "user_id",
            "scope_id",
            "item_kind",
            "item_id",
            "pinned_at",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "approval_exceptions",
        &[
            "space_id",
            "user_id",
            "id",
            "effect",
            "text",
            "enabled",
            "created_at",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "labs_overrides",
        &[
            "space_id",
            "scope",
            "user_id",
            "flag_key",
            "enabled",
            "updated_seq",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    Ok(true)
}

/// Creates the additive schema 62 `runs_active_bot_chat` partial index without
/// changing the baseline.
pub(super) async fn ensure_v62_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    sqlx::query(V62_ACTIVE_BOT_CHAT_INDEX)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the additive schema 63 `digest_watermarks` preference table without
/// changing the baseline.
pub(super) async fn ensure_v63_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V63_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}
/// Checks whether the schema 63 `digest_watermarks` preference table and its
/// four columns are present and accessible to the active role.
pub async fn v63_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V63_TABLES).await? != V63_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "digest_watermarks",
        &["space_id", "user_id", "seen_seq", "seen_at"],
    )
    .await?
        == 4)
}

/// Creates the additive schema 64 `p2p_peers` auxiliary table and its indexes
/// without changing the baseline.
pub(super) async fn ensure_v64_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V64_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 64 `p2p_peers` auxiliary table and all its columns
/// are present and accessible to the active role.
pub async fn v64_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V64_TABLES).await? != V64_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "p2p_peers",
        &[
            "space_id",
            "peer_endpoint_id",
            "kind",
            "owner_user_id",
            "session_id",
            "computer_id",
            "device_name",
            "created_at",
            "revoked_at",
        ],
    )
    .await?
        == 9)
}

/// Creates the additive schema 65 `bot_template_links` projection table, its
/// unique token index, and the nullable `bots.starter_prompts_json` column
/// without changing the baseline.
pub(super) async fn ensure_v65_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V65_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 65 `bot_template_links` projection table, its
/// columns and valid unique token index, and the nullable
/// `bots.starter_prompts_json` column are present and accessible to the active
/// role.
pub async fn v65_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V65_TABLES).await? != V65_TABLES.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "bot_template_links",
        &[
            "space_id",
            "bot_id",
            "token_hash",
            "published_at",
            "updated_at",
            "revoked_at",
            "seq",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if !column_exists(connection, "bots", "starter_prompts_json").await? {
        return Ok(false);
    }
    unique_index_valid(connection, "bot_template_links", "bot_template_links_token").await
}

/// Creates the additive schema 66 web-search configuration and usage columns
/// without changing the physical baseline version.
pub(super) async fn ensure_v66_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V66_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether all four schema 66 columns are present and accessible to the
/// active role.
pub async fn v66_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    for (table, column) in [
        ("space_settings", "web_search_json"),
        ("user_preferences", "web_search_json"),
        ("runs", "usage_web_search_requests"),
        ("usage_records", "web_search_requests"),
    ] {
        if !column_exists(connection, table, column).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Checks whether the seven schema 67 lookup indexes exist and are valid in
/// the active schema.
pub async fn v67_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let names = [
        "approvals_bot",
        "compactions_bot",
        "library_pins_item",
        "library_pins_scope",
        "background_processes_owner_key",
        "p2p_peers_owner",
        "usage_records_bot_created",
    ];
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&names[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == names.len() as i64)
}

/// Creates the additive schema 68 `computers.update_policy` column without
/// changing the physical baseline version.
pub(super) async fn ensure_v68_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "computers").await? {
        return Ok(());
    }
    for statement in V68_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 68 `computers.update_policy` column is present
/// and accessible to the active role.
pub async fn v68_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(existing_column_count(connection, "computers", &["update_policy"]).await? == 1)
}

pub async fn check_version(
    connection: &mut PgConnection,
    table: &str,
    supported: i64,
) -> Result<(), SchemaError> {
    let stored: Option<i64> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if let Some(found) = stored {
        if found > supported {
            return Err(SchemaError::TooNew { found, supported });
        }
        if found < supported {
            return Err(SchemaError::InvalidMinReaderVersion);
        }
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (version, min_reader_version) VALUES ($1, $2)"
        )))
        .bind(supported)
        .bind(supported)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

fn strip_enclosing_parens(mut expr: &str) -> &str {
    loop {
        expr = expr.trim();
        let Some(inner) = expr
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            return expr;
        };
        let mut depth = 0usize;
        let mut balanced_outer = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        balanced_outer = false;
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        if balanced_outer && depth == 0 {
            expr = inner;
        } else {
            return expr;
        }
    }
}

fn matches_space_isolation_expr(expr: &str, schema: &str) -> bool {
    let expr = strip_enclosing_parens(expr);
    let Some((lhs, rhs)) = expr.split_once('=') else {
        return false;
    };
    let lhs = strip_enclosing_parens(lhs);
    let rhs = strip_enclosing_parens(rhs);
    if lhs != "space_id" {
        return false;
    }
    rhs == "neha_current_space_id()"
        || rhs == format!("{schema}.neha_current_space_id()")
        || rhs == format!("{}.neha_current_space_id()", quote_pg_identifier(schema))
}

pub async fn enable_space_security(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::query(CREATE_CURRENT_SPACE_ID_FUNCTION_SQL)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let existing_retired = existing_tables(connection, &RETIRED_SPACE_TABLES).await?;

    // Process canonical `SPACE_TABLES` FIRST and existing `RETIRED_SPACE_TABLES`
    // SECOND so lock acquisition follows canonical table order, skipping tables
    // that already have forced RLS and the exact `neha_space_isolation` policy.
    let mut target_tables: Vec<&str> =
        Vec::with_capacity(SPACE_TABLES.len() + existing_retired.len());
    target_tables.extend_from_slice(SPACE_TABLES);
    for table in RETIRED_SPACE_TABLES {
        if existing_retired.iter().any(|name| name == table) {
            target_tables.push(table);
        }
    }

    let rls_rows: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p')",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let rls_state: HashMap<String, (bool, bool)> = rls_rows
        .into_iter()
        .map(|(name, enabled, forced)| (name, (enabled, forced)))
        .collect();

    let policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, \
                p.polcmd::text, \
                p.polpermissive, \
                (p.polroles = ARRAY[0::oid]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = 'neha_space_isolation'",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let policy_matches: HashSet<String> = policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, is_public, polqual, polwithcheck)| {
                polcmd == "*"
                    && *permissive
                    && *is_public
                    && matches_space_isolation_expr(polqual, &schema)
                    && matches_space_isolation_expr(polwithcheck, &schema)
            },
        )
        .map(|(name, ..)| name)
        .collect();

    let assign_triggers: HashSet<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_trigger t \
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND NOT t.tgisinternal \
           AND t.tgname = 'neha_assign_space_id'",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?
    .into_iter()
    .collect();

    let mut script = String::new();
    for table in &target_tables {
        let (enabled, forced) = rls_state.get(*table).copied().unwrap_or((false, false));
        if !enabled {
            script.push_str(&format!(
                "ALTER TABLE {quoted_schema}.{table} ENABLE ROW LEVEL SECURITY;\n"
            ));
        }
        if !forced {
            script.push_str(&format!(
                "ALTER TABLE {quoted_schema}.{table} FORCE ROW LEVEL SECURITY;\n"
            ));
        }
        if !policy_matches.contains(*table) {
            script.push_str(&format!(
                "DROP POLICY IF EXISTS neha_space_isolation ON {quoted_schema}.{table};\n\
                 CREATE POLICY neha_space_isolation ON {quoted_schema}.{table} \
                 USING (space_id = neha_current_space_id()) \
                 WITH CHECK (space_id = neha_current_space_id());\n"
            ));
        }
        if assign_triggers.contains(*table) {
            script.push_str(&format!(
                "DROP TRIGGER IF EXISTS neha_assign_space_id ON {quoted_schema}.{table};\n"
            ));
        }
    }

    // Drop the retired assignment function ONLY AFTER triggers have been dropped
    // from both `SPACE_TABLES` and existing `RETIRED_SPACE_TABLES`.
    let assign_fn_exists: bool = sqlx::query_scalar(
        "SELECT pg_catalog.to_regprocedure( \
             pg_catalog.quote_ident(current_schema()) || '.neha_assign_space_id()') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if assign_fn_exists {
        script.push_str(&format!(
            "DROP FUNCTION IF EXISTS {quoted_schema}.neha_assign_space_id();\n"
        ));
    }

    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

const OWNER_CROSS_SPACE_SCAN_EXPR: &str = "current_setting('neha.cross_space_scan', true) = '1'";

/// Whether a rendered policy predicate is the owner cross-Space scan gate.
fn matches_owner_cross_space_scan_expr(expr: &str) -> bool {
    let compact: String = strip_enclosing_parens(expr)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    compact.replace("::text", "") == "current_setting('neha.cross_space_scan',true)='1'"
}

/// Installs the owner-only cross-Space SELECT policies and the additive
/// `SECURITY DEFINER` maintenance functions.
///
/// Every Space rollout path (fresh, upgrade, expand, and convergence) calls
/// this so N/N-1 databases converge to the same catalog. Existing matching
/// policies are left untouched, avoiding `ACCESS EXCLUSIVE` locks on the four
/// hot operational tables during startup; the function definitions are
/// replaced idempotently and kept executable only by their owner until
/// [`grant_runtime_role`] grants the runtime role explicitly.
pub async fn ensure_cross_space_scan(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_owner_cross_space_policies(connection).await?;
    ensure_cross_space_functions(connection).await?;
    Ok(())
}

async fn ensure_owner_cross_space_policies(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, pg_catalog.pg_get_userbyid(c.relowner)::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p')",
    )
    .bind(CROSS_SPACE_SCAN_TABLES.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if tables.is_empty() {
        return Ok(());
    }

    let policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, p.polcmd::text, p.polpermissive, \
                (p.polroles = ARRAY[c.relowner]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = $2",
    )
    .bind(CROSS_SPACE_SCAN_TABLES.as_slice())
    .bind(OWNER_CROSS_SPACE_SCAN_POLICY)
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let matching: HashSet<String> = policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, owner_only, polqual, polwithcheck)| {
                polcmd == "r"
                    && *permissive
                    && *owner_only
                    && polwithcheck.is_empty()
                    && matches_owner_cross_space_scan_expr(polqual)
            },
        )
        .map(|(table, ..)| table)
        .collect();

    let mut script = String::new();
    for (table, owner) in tables {
        if matching.contains(&table) {
            continue;
        }
        let quoted_table = quote_pg_identifier(&table);
        let quoted_owner = quote_pg_identifier(&owner);
        script.push_str(&format!(
            "DROP POLICY IF EXISTS {OWNER_CROSS_SPACE_SCAN_POLICY} ON {quoted_schema}.{quoted_table};\n\
             CREATE POLICY {OWNER_CROSS_SPACE_SCAN_POLICY} ON {quoted_schema}.{quoted_table} \
             FOR SELECT TO {quoted_owner} \
             USING ({OWNER_CROSS_SPACE_SCAN_EXPR});\n"
        ));
    }
    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

async fn ensure_cross_space_functions(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    // A function-level SET clause for a custom GUC is a catalog privilege in
    // PostgreSQL: a NOSUPERUSER owner that has not been granted SET on
    // `neha.cross_space_scan` cannot create it (42501). Use the literal SET
    // clause whenever allowed (superuser or explicitly granted role) and fall
    // back to an equivalent transaction-local `set_config` inside a plpgsql
    // SECURITY DEFINER body so a NOSUPERUSER NOBYPASSRLS owner can still
    // install the functions without any superuser-only precondition.
    let can_set_custom_guc: bool = sqlx::query_scalar(
        "SELECT pg_catalog.has_parameter_privilege( \
             current_user, 'neha.cross_space_scan', 'SET')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let script = if can_set_custom_guc {
        format!(
            "CREATE OR REPLACE FUNCTION {quoted_schema}.neha_due_wakeups(lease_ttl_secs INT) \
             RETURNS TABLE(space_id UUID) \
             LANGUAGE sql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             SET neha.cross_space_scan = '1' \
             AS $neha$ \
               SELECT w.space_id \
               FROM space_next_wakeups w \
               WHERE w.next_due_at <= (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
                 AND NOT EXISTS ( \
                   SELECT 1 FROM space_leases l \
                   JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
                   WHERE l.space_id = w.space_id \
                     AND n.last_heartbeat >= now() - make_interval(secs => lease_ttl_secs) \
                 ) \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_due_wakeups(INT) FROM PUBLIC; \
             CREATE OR REPLACE FUNCTION {quoted_schema}.neha_pending_worker_cleanups() \
             RETURNS TABLE(space_id UUID, epoch BIGINT, keep_data BOOLEAN, current_epoch BIGINT) \
             LANGUAGE sql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             SET neha.cross_space_scan = '1' \
             AS $neha$ \
               SELECT wc.space_id, wc.epoch, wc.keep_data, sl.fencing_token \
               FROM space_worker_cleanups wc \
               JOIN space_leases sl ON sl.space_id = wc.space_id \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_pending_worker_cleanups() FROM PUBLIC; \
             CREATE OR REPLACE FUNCTION {quoted_schema}.neha_channel_poll_candidates() \
             RETURNS TABLE(space_id UUID, connection_id TEXT, status TEXT, paused_until BIGINT, \
                           poller_pod_id TEXT, poller_lease_until BIGINT, token_generation BIGINT) \
             LANGUAGE sql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             SET neha.cross_space_scan = '1' \
             AS $neha$ \
               SELECT c.space_id, c.id, c.status, c.paused_until, \
                      c.poller_pod_id, c.poller_lease_until, c.token_generation \
               FROM channel_connections c \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_channel_poll_candidates() FROM PUBLIC;"
        )
    } else {
        format!(
            "CREATE OR REPLACE FUNCTION {quoted_schema}.neha_due_wakeups(lease_ttl_secs INT) \
             RETURNS TABLE(space_id UUID) \
             LANGUAGE plpgsql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             AS $neha$ \
             DECLARE \
               previous TEXT := current_setting('neha.cross_space_scan', true); \
             BEGIN \
               PERFORM set_config('neha.cross_space_scan', '1', true); \
               RETURN QUERY \
                 SELECT w.space_id \
                 FROM space_next_wakeups w \
                 WHERE w.next_due_at <= (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM space_leases l \
                     JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
                     WHERE l.space_id = w.space_id \
                       AND n.last_heartbeat >= now() - make_interval(secs => lease_ttl_secs) \
                   ); \
               PERFORM set_config( \
                 'neha.cross_space_scan', COALESCE(previous, ''), true); \
             END \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_due_wakeups(INT) FROM PUBLIC; \
             CREATE OR REPLACE FUNCTION {quoted_schema}.neha_pending_worker_cleanups() \
             RETURNS TABLE(space_id UUID, epoch BIGINT, keep_data BOOLEAN, current_epoch BIGINT) \
             LANGUAGE plpgsql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             AS $neha$ \
             DECLARE \
               previous TEXT := current_setting('neha.cross_space_scan', true); \
             BEGIN \
               PERFORM set_config('neha.cross_space_scan', '1', true); \
               RETURN QUERY \
                 SELECT wc.space_id, wc.epoch, wc.keep_data, sl.fencing_token \
                 FROM space_worker_cleanups wc \
                 JOIN space_leases sl ON sl.space_id = wc.space_id; \
               PERFORM set_config( \
                 'neha.cross_space_scan', COALESCE(previous, ''), true); \
             END \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_pending_worker_cleanups() FROM PUBLIC; \
             CREATE OR REPLACE FUNCTION {quoted_schema}.neha_channel_poll_candidates() \
             RETURNS TABLE(space_id UUID, connection_id TEXT, status TEXT, paused_until BIGINT, \
                           poller_pod_id TEXT, poller_lease_until BIGINT, token_generation BIGINT) \
             LANGUAGE plpgsql STABLE SECURITY DEFINER \
             SET search_path = {quoted_schema}, pg_catalog, pg_temp \
             AS $neha$ \
             DECLARE \
               previous TEXT := current_setting('neha.cross_space_scan', true); \
             BEGIN \
               PERFORM set_config('neha.cross_space_scan', '1', true); \
               RETURN QUERY \
                 SELECT c.space_id, c.id, c.status, c.paused_until, \
                        c.poller_pod_id, c.poller_lease_until, c.token_generation \
                 FROM channel_connections c; \
               PERFORM set_config( \
                 'neha.cross_space_scan', COALESCE(previous, ''), true); \
             END \
             $neha$; \
             REVOKE ALL ON FUNCTION {quoted_schema}.neha_channel_poll_candidates() FROM PUBLIC;"
        )
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Whether the current runtime role can execute one additive cross-Space
/// function resolved in `current_schema()`.
///
/// Callers probe this before opening a transaction that must fall back to the
/// N-1 per-Space path: a missing function or denied `EXECUTE` inside an open
/// transaction would abort it (`25P02`).
pub async fn cross_space_function_available(
    pool: &PgPool,
    signature: &str,
) -> Result<bool, SchemaError> {
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
           SELECT 1 FROM pg_catalog.pg_proc p \
           WHERE p.oid = pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) || '.' || $1) \
             AND p.prosecdef \
             AND pg_catalog.has_function_privilege(current_user, p.oid, 'EXECUTE') \
         )",
    )
    .bind(signature)
    .fetch_one(pool)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(available)
}

/// Whether a database error means an additive cross-Space function is missing
/// or not executable, so the caller must use the N/N-1 per-Space fallback.
pub fn is_cross_space_fallback_error(error: &sqlx::Error) -> bool {
    let code = error
        .as_database_error()
        .and_then(|database| database.code());
    matches!(code.as_deref(), Some("42883" | "42501"))
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct Column {
        pub data_type: String,
        pub not_null: bool,
    }

    #[derive(Clone, Debug, Default, Eq, PartialEq)]
    pub struct TableShape {
        pub columns: BTreeMap<String, Column>,
        pub key: Vec<String>,
        pub unique: Vec<Vec<String>>,
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct IndexShape {
        pub table: String,
        pub columns: Vec<String>,
        pub predicate: Option<String>,
        pub unique: bool,
        pub expression: bool,
    }

    /// SQLite and PostgreSQL spell the same portable column differently.
    fn portable_type(data_type: &str) -> String {
        match data_type.trim().to_ascii_uppercase().as_str() {
            "INTEGER" | "BIGINT" => "INTEGER".to_owned(),
            "BLOB" | "BYTEA" => "BLOB".to_owned(),
            other => other.to_owned(),
        }
    }

    pub fn normalize_expression(expression: &str) -> String {
        expression
            .replace(" COLLATE \"C\"", "")
            .replace(" COLLATE \"c\"", "")
            .split_whitespace()
            .collect::<String>()
    }

    /// Index columns compare by expression only: sort direction and the
    /// PostgreSQL `COLLATE "C"` modifier do not change the indexed key.
    fn normalize_index_column(column: &str) -> String {
        let normalized = normalize_expression(column);
        let upper = normalized.to_ascii_uppercase();
        if upper.ends_with("DESC") {
            normalized[..normalized.len() - 4].to_owned()
        } else if upper.ends_with("ASC") {
            normalized[..normalized.len() - 3].to_owned()
        } else {
            normalized
        }
    }

    fn split_top_level(input: &str) -> Vec<&str> {
        let mut parts = Vec::new();
        let mut depth = 0;
        let mut start = 0;
        for (index, character) in input.char_indices() {
            match character {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(input[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            }
        }
        parts.push(input[start..].trim());
        parts
    }

    /// Parses one PostgreSQL `CREATE TABLE` statement into its portable shape.
    ///
    /// Inline and table-level primary keys both count. `space_id` is stripped
    /// later because it is the PostgreSQL-only tenant column.
    fn table_shape(statement: &str) -> (String, TableShape) {
        let (name, body) = statement
            .split_once(" (")
            .unwrap_or_else(|| panic!("not a table statement: {statement}"));
        let name = name
            .split_whitespace()
            .next_back()
            .unwrap_or_else(|| panic!("no table name: {statement}"));
        let body = body
            .strip_suffix(')')
            .unwrap_or_else(|| panic!("unterminated table: {statement}"));
        let mut shape = TableShape::default();
        for definition in split_top_level(body) {
            if definition.starts_with("PRIMARY KEY") {
                let key = definition
                    .strip_prefix("PRIMARY KEY")
                    .and_then(|value| value.trim().strip_prefix('('))
                    .and_then(|value| value.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("unsupported primary key: {definition}"));
                shape.key.extend(
                    split_top_level(key)
                        .into_iter()
                        .map(|column| column.to_owned()),
                );
                continue;
            }
            if let Some(unique) = definition.strip_prefix("UNIQUE") {
                let unique = unique
                    .trim()
                    .strip_prefix('(')
                    .and_then(|value| value.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("unsupported unique constraint: {definition}"));
                shape.unique.push(
                    split_top_level(unique)
                        .into_iter()
                        .map(|column| column.to_owned())
                        .collect(),
                );
                continue;
            }
            let lower = definition.to_ascii_uppercase();
            if lower.starts_with("CHECK ") || lower.starts_with("CONSTRAINT ") {
                continue;
            }
            let mut words = definition.split_whitespace();
            let column = words.next().expect("column name");
            let data_type = words.next().expect("column type");
            let rest = words.collect::<Vec<_>>();
            let not_null = rest.windows(2).any(|pair| {
                pair[0].eq_ignore_ascii_case("NOT") && pair[1].eq_ignore_ascii_case("NULL")
            });
            let inline_key = rest.windows(2).any(|pair| {
                pair[0].eq_ignore_ascii_case("PRIMARY") && pair[1].eq_ignore_ascii_case("KEY")
            });
            if inline_key {
                shape.key.push(column.to_owned());
            }
            if rest.iter().any(|word| word.eq_ignore_ascii_case("UNIQUE")) {
                shape.unique.push(vec![column.to_owned()]);
            }
            shape.columns.insert(
                column.to_owned(),
                Column {
                    data_type: portable_type(data_type),
                    not_null: not_null || inline_key,
                },
            );
        }
        (name.to_owned(), shape)
    }

    /// Parses one PostgreSQL `CREATE [UNIQUE] INDEX` statement.
    fn index_shape(statement: &str) -> Option<(String, IndexShape)> {
        let (body, unique) = match statement.strip_prefix("CREATE UNIQUE INDEX IF NOT EXISTS ") {
            Some(body) => (body, true),
            None => (
                statement.strip_prefix("CREATE INDEX IF NOT EXISTS ")?,
                false,
            ),
        };
        let (name, body) = body.split_once(" ON ")?;
        let (table_and_method, rest) = body.split_once('(')?;
        let table = table_and_method
            .split_whitespace()
            .next()
            .unwrap_or(table_and_method);
        let mut depth = 0;
        let mut close = None;
        for (index, character) in rest.char_indices() {
            match character {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    close = Some(index);
                    break;
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        let close = close.unwrap_or_else(|| panic!("unterminated index: {statement}"));
        let columns = rest[..close].trim();
        let predicate = rest[close + 1..]
            .trim()
            .strip_prefix("WHERE ")
            .map(|predicate| predicate.trim().to_owned());
        Some((
            name.to_owned(),
            IndexShape {
                table: table.to_owned(),
                columns: split_top_level(columns)
                    .into_iter()
                    .map(normalize_index_column)
                    .collect(),
                predicate,
                unique,
                expression: false,
            },
        ))
    }

    /// Returns the complete key expressions of one SQLite or PostgreSQL index
    /// definition, normalized the same way on both dialects.
    ///
    /// SQLite reports a `NULL` column name for every expression key element, so
    /// the DDL is the only source for the complete key. `split_top_level` keeps
    /// calls such as `COALESCE(started_seq, seq)` in one key element.
    pub fn index_expressions(statement: &str) -> Vec<String> {
        let (_, rest) = statement
            .split_once(" ON ")
            .unwrap_or_else(|| panic!("not an index statement: {statement}"));
        let (_, rest) = rest
            .split_once('(')
            .unwrap_or_else(|| panic!("an index names no key: {statement}"));
        let mut depth = 0;
        let mut close = None;
        for (index, character) in rest.char_indices() {
            match character {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    close = Some(index);
                    break;
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        let close = close.unwrap_or_else(|| panic!("unterminated index: {statement}"));
        split_top_level(&rest[..close])
            .into_iter()
            .map(normalize_index_column)
            .collect()
    }

    pub fn postgres_tables(statements: &[&str]) -> BTreeMap<String, TableShape> {
        let mut tables = BTreeMap::new();
        for statement in statements {
            if let Some(_rest) = statement.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
                let (name, shape) = table_shape(statement);
                tables.insert(name, shape);
                continue;
            }
            let Some(rest) = statement.strip_prefix("ALTER TABLE ") else {
                continue;
            };
            let Some((table, definition)) = rest.split_once(" ADD COLUMN ") else {
                continue;
            };
            let table = table.trim();
            let definition = definition
                .strip_prefix("IF NOT EXISTS ")
                .unwrap_or(definition);
            let mut words = definition.split_whitespace();
            let Some(column) = words.next() else {
                continue;
            };
            let Some(data_type) = words.next() else {
                continue;
            };
            let not_null = definition.to_ascii_uppercase().contains("NOT NULL");
            if let Some(shape) = tables.get_mut(table) {
                shape.columns.insert(
                    column.to_owned(),
                    Column {
                        data_type: portable_type(data_type),
                        not_null,
                    },
                );
            }
        }
        tables
    }

    pub fn postgres_indexes(statements: &[&str]) -> BTreeMap<String, IndexShape> {
        statements
            .iter()
            .filter_map(|statement| index_shape(statement))
            .collect()
    }

    pub fn sqlite_table_shape(
        rows: &[(String, String, bool, i64)],
        unique: Vec<Vec<String>>,
    ) -> TableShape {
        let mut shape = TableShape {
            unique,
            ..TableShape::default()
        };
        let mut keys: Vec<(i64, String)> = Vec::new();
        for (name, data_type, not_null, primary_key) in rows {
            let in_key = *primary_key > 0;
            if in_key {
                keys.push((*primary_key, name.clone()));
            }
            shape.columns.insert(
                name.clone(),
                Column {
                    data_type: portable_type(data_type),
                    not_null: *not_null || in_key,
                },
            );
        }
        keys.sort();
        shape.key = keys.into_iter().map(|(_, name)| name).collect();
        shape
    }

    pub fn compare_tables(
        label: &str,
        sqlite: &TableShape,
        postgres: &TableShape,
        strip_space_id: bool,
        sqlite_only_unique: &[(&str, &[&str])],
    ) {
        let mut pg_columns = postgres.columns.clone();
        let mut pg_key = postgres.key.clone();
        let mut sqlite_columns = sqlite.columns.clone();
        let mut sqlite_key = sqlite.key.clone();
        let mut sqlite_unique = sqlite.unique.clone();
        let mut pg_unique = postgres.unique.clone();
        if strip_space_id {
            // PostgreSQL stores every tenant in one table; SQLite's single-Space
            // database only carries an explicit `space_id` on `space_master_keys`.
            // Check the raw primary key before stripping the tenant column: a
            // `PRIMARY KEY(seq)` drift must fail rather than compare equal to
            // SQLite's tenant-free key.
            assert_eq!(
                postgres.key.first().map(String::as_str),
                Some("space_id"),
                "{label} PostgreSQL primary key must start with the tenant key: {:?}",
                postgres.key
            );
            pg_columns.remove("space_id");
            pg_key.retain(|column| column != "space_id");
            sqlite_columns.remove("space_id");
            sqlite_key.retain(|column| column != "space_id");
        }
        assert_eq!(
            sqlite_columns.keys().collect::<Vec<_>>(),
            pg_columns.keys().collect::<Vec<_>>(),
            "{label} column names"
        );
        for (column, pg) in &pg_columns {
            let sq = &sqlite_columns[column];
            assert_eq!(sq.data_type, pg.data_type, "{label}.{column} type");
            assert_eq!(sq.not_null, pg.not_null, "{label}.{column} nullability");
        }
        assert_eq!(sqlite_key, pg_key, "{label} primary key");
        for (table, columns) in sqlite_only_unique {
            if *table == label {
                sqlite_unique
                    .retain(|group| group.iter().map(String::as_str).ne(columns.iter().copied()));
            }
        }
        sqlite_unique.sort();
        pg_unique.sort();
        assert_eq!(sqlite_unique, pg_unique, "{label} UNIQUE constraints");
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use std::collections::BTreeMap;

    use super::{
        BASELINE_V36_TABLE_NAMES, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES,
        SPACE_SCHEMA, SPACE_TABLES, V37_EVENT_INDEX, V37_SCHEMA, V37_SEARCH_INDEX,
        V38_ACTIVE_BOT_INDEX, V38_ACTIVE_SUBAGENT_INDEX, V38_PENDING_DELIVERY_INDEX,
        V38_RUN_HISTORY_INDEX, V38_RUN_SEQ_INDEX, V38_SCHEMA, V38_STANDING_ACTIVE_INDEX,
        V38_STANDING_BASELINE_INDEX, V38_STANDING_QUIET_INDEX, V38_SUBAGENT_HISTORY_INDEX,
        V38_SUBAGENT_THREAD_INDEX, V38_TASK_READY_INDEX, V40_SCHEMA, V42_SCHEMA, V44_SCHEMA,
        V45_SCHEMA, V46_APPROVALS_RUN_INDEX, V46_FILE_SCOPES_NAME_TRGM_INDEX,
        V46_FILES_NAME_TRGM_INDEX, V46_MESSAGES_TEXT_TRGM_INDEX, V46_RUNS_CHAT_THREAD_INDEX,
        V46_RUNS_SUBAGENT_PARENT_INDEX, V50_SCHEMA, V51_SCHEMA, V52_SCHEMA, V56_SCHEMA, V58_SCHEMA,
        V59_SCHEMA, V60_SCHEMA, V61_SCHEMA, V63_SCHEMA, V64_SCHEMA, V65_SCHEMA, V66_SCHEMA,
        V67_SCHEMA, V68_SCHEMA,
    };

    type RlsSnapshotRow = (String, String, String, bool, bool, String, String, String);
    type ChannelCandidateRow = (
        String,
        String,
        String,
        Option<i64>,
        Option<String>,
        Option<i64>,
        i64,
    );
    use crate::schema::{
        V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES,
        V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V56_TABLES, V58_TABLES, V59_TABLES,
        V60_TABLES, V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES,
    };

    async fn assert_search_indexes(connection: &mut sqlx::postgres::PgConnection) {
        let event_indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'events_kind_seq'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(event_indexes, 1);
        let carrier: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'messages_chat_file_seq'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(
            carrier.to_ascii_uppercase().contains("FILE_ID IS NOT NULL"),
            "{carrier}"
        );
    }

    /// One isolated schema verifies fresh-baseline RLS/retirement invariants
    /// and confirms that an unexpanded oldest-supported baseline refuses
    /// startup until `expand_space_in_tx` installs the missing schema 65
    /// objects and schema 66 columns and the concurrent phase installs the
    /// schema 67 indexes.
    #[tokio::test]
    async fn postgres_version_contracts_guard_expand_and_preserve_legacy_baselines() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();

        assert_v51_core_tables_rls_and_cursor_retirement(&admin).await;
        assert_missing_expanded_objects_require_expand(&runtime, &admin).await;
        assert_v66_probe_refuses_gaps(&admin).await;
        assert_v65_probe_refuses_gaps(&admin).await;
        assert_baseline_catalog_probe_refuses_gaps(&runtime, &admin).await;

        runtime.close().await;
        admin.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[test]
    fn every_space_table_is_selected_for_security_and_starts_with_space_id() {
        assert!(SPACE_TABLES.contains(&"space_leases"));
        assert!(SPACE_TABLES.contains(&"space_worker_cleanups"));
        assert!(SPACE_TABLES.contains(&"space_next_wakeups"));
        assert!(!SPACE_TABLES.contains(&"cluster_nodes"));
        for retired in RETIRED_SPACE_TABLES {
            assert!(
                !SPACE_TABLES.contains(&retired),
                "retired table {retired} must not be in SPACE_TABLES"
            );
            let create = format!("CREATE TABLE IF NOT EXISTS {retired} (");
            assert!(
                SPACE_SCHEMA
                    .iter()
                    .all(|statement| !statement.starts_with(&create)),
                "fresh SPACE_SCHEMA must not create retired table {retired}"
            );
        }
        let v37_start = BASELINE_V36_TABLE_NAMES.len();
        let v38_start = v37_start + V37_TABLES.len();
        let v38_proj_start = v38_start + V38_TABLES.len();
        assert_eq!(&SPACE_TABLES[v37_start..v38_start], V37_TABLES);
        assert_eq!(&SPACE_TABLES[v38_start..v38_proj_start], V38_TABLES);
        let v40_start = v38_proj_start + V38_PROJECTION_TABLES.len();
        assert_eq!(
            &SPACE_TABLES[v38_proj_start..v40_start],
            V38_PROJECTION_TABLES
        );
        assert_eq!(
            &SPACE_TABLES[v40_start..v40_start + V40_TABLES.len()],
            V40_TABLES
        );
        let v42_start = v40_start + V40_TABLES.len();
        assert_eq!(
            &SPACE_TABLES[v42_start..v42_start + V42_TABLES.len()],
            V42_TABLES
        );
        let v44_start = v42_start + V42_TABLES.len();
        let v45_start = v44_start + V44_TABLES.len();
        let v50_start = v45_start + V45_TABLES.len();
        let v51_start = v50_start + V50_TABLES.len();
        let v52_start = v51_start + V51_TABLES.len();
        let v56_start = v52_start + V52_TABLES.len();
        let v58_start = v56_start + V56_TABLES.len();
        let v59_start = v58_start + V58_TABLES.len();
        let v60_start = v59_start + V59_TABLES.len();
        let v61_start = v60_start + V60_TABLES.len();
        let v63_start = v61_start + V61_TABLES.len();
        let v64_start = v63_start + V63_TABLES.len();
        let v65_start = v64_start + V64_TABLES.len();
        assert_eq!(&SPACE_TABLES[v44_start..v45_start], V44_TABLES);
        assert_eq!(&SPACE_TABLES[v45_start..v50_start], V45_TABLES);
        assert_eq!(&SPACE_TABLES[v50_start..v51_start], V50_TABLES);
        assert_eq!(&SPACE_TABLES[v51_start..v52_start], V51_TABLES);
        assert_eq!(&SPACE_TABLES[v52_start..v56_start], V52_TABLES);
        assert_eq!(&SPACE_TABLES[v56_start..v58_start], V56_TABLES);
        assert_eq!(&SPACE_TABLES[v58_start..v59_start], V58_TABLES);
        assert_eq!(&SPACE_TABLES[v59_start..v60_start], V59_TABLES);
        assert_eq!(&SPACE_TABLES[v60_start..v61_start], V60_TABLES);
        assert_eq!(&SPACE_TABLES[v61_start..v63_start], V61_TABLES);
        assert_eq!(&SPACE_TABLES[v63_start..v64_start], V63_TABLES);
        assert_eq!(&SPACE_TABLES[v64_start..v65_start], V64_TABLES);
        assert_eq!(&SPACE_TABLES[v65_start..SPACE_TABLES.len() - 1], V65_TABLES);
        assert!(
            SPACE_SCHEMA
                .iter()
                .all(|statement| !statement.contains("neha_assign_space_id"))
        );
        for table in SPACE_TABLES {
            let statement = SPACE_SCHEMA
                .iter()
                .chain(V37_SCHEMA)
                .chain(V38_SCHEMA)
                .chain(V40_SCHEMA)
                .chain(V42_SCHEMA)
                .chain(V44_SCHEMA)
                .chain(V45_SCHEMA)
                .chain(V50_SCHEMA)
                .chain(V51_SCHEMA)
                .chain(V52_SCHEMA)
                .chain(V56_SCHEMA)
                .chain(V58_SCHEMA)
                .chain(V59_SCHEMA)
                .chain(V60_SCHEMA)
                .chain(V61_SCHEMA)
                .chain(V63_SCHEMA)
                .chain(V64_SCHEMA)
                .chain(V65_SCHEMA)
                .chain(V66_SCHEMA)
                .chain(V67_SCHEMA)
                .chain(V68_SCHEMA)
                .find(|statement| {
                    let prefix = format!("CREATE TABLE IF NOT EXISTS {table} (");
                    statement.starts_with(&prefix)
                })
                .unwrap_or_else(|| panic!("missing baseline table {table}"));
            assert!(statement.contains(&format!("{table} (space_id UUID")));
        }
    }

    /// The Space catalog must stay shape-compatible across both SQL
    /// dialects. PostgreSQL adds multi-tenant `space_id` columns, forced row
    /// level security, and a few server-local bookkeeping tables; SQLite adds
    /// the FTS5 search index. Everything else is one portable schema.
    #[tokio::test]
    async fn sqlite_and_postgres_ddl_have_the_same_portable_shape() {
        use sqlx::Connection as _;

        let mut sqlite = sqlx::SqliteConnection::connect("sqlite::memory:")
            .await
            .expect("an in-memory SQLite database");
        crate::schema::migrate(&mut sqlite)
            .await
            .expect("the current SQLite Space schema");

        let mut sqlite_tables = BTreeMap::new();
        let table_names: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master \
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&mut sqlite)
        .await
        .unwrap();
        for name in table_names {
            let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
                "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?) ORDER BY cid",
            )
            .bind(&name)
            .fetch_all(&mut sqlite)
            .await
            .unwrap();
            let rows = rows
                .into_iter()
                .map(|(column, data_type, not_null, primary_key)| {
                    (column, data_type, not_null != 0, primary_key)
                })
                .collect::<Vec<_>>();
            let unique_indexes: Vec<(String, String)> =
                sqlx::query_as("SELECT name, origin FROM pragma_index_list(?) ORDER BY name")
                    .bind(&name)
                    .fetch_all(&mut sqlite)
                    .await
                    .unwrap();
            let mut unique = Vec::new();
            for (index_name, origin) in unique_indexes {
                if origin != "u" {
                    continue;
                }
                let columns: Vec<(Option<String>,)> =
                    sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                        .bind(&index_name)
                        .fetch_all(&mut sqlite)
                        .await
                        .unwrap();
                unique.push(
                    columns
                        .into_iter()
                        .map(|(column,)| column.expect("a UNIQUE constraint has plain columns"))
                        .collect(),
                );
            }
            sqlite_tables.insert(name, sqlite_table_shape(&rows, unique));
        }

        let mut sqlite_indexes = BTreeMap::new();
        let index_rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT name, tbl_name, sql FROM sqlite_master \
             WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
        )
        .fetch_all(&mut sqlite)
        .await
        .unwrap();
        for (name, table, sql) in index_rows {
            let pragma_columns: Vec<Option<String>> =
                sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                    .bind(&name)
                    .fetch_all(&mut sqlite)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|(column,): (Option<String>,)| column)
                    .collect();
            let expression = pragma_columns.iter().any(Option::is_none);
            // An expression key has no per-column pragma name; compare the
            // complete normalized key from the DDL instead of a substring.
            let columns: Vec<String> = if expression {
                let parsed = index_expressions(&sql);
                assert_eq!(
                    parsed.len(),
                    pragma_columns.len(),
                    "SQLite index {name} expression key count: {sql}"
                );
                parsed
            } else {
                pragma_columns
                    .into_iter()
                    .map(|column| column.expect("a plain SQLite index column has a name"))
                    .collect()
            };
            let predicate = sql
                .split_once(" WHERE ")
                .map(|(_, predicate)| predicate.trim().to_owned());
            let unique = sql.to_ascii_uppercase().starts_with("CREATE UNIQUE INDEX");
            sqlite_indexes.insert(
                name,
                IndexShape {
                    table,
                    columns,
                    predicate,
                    unique,
                    expression,
                },
            );
        }
        for index in sqlite_indexes.values() {
            if !index.unique || index.expression {
                continue;
            }
            if let Some(table) = sqlite_tables.get_mut(&index.table) {
                table.unique.push(index.columns.clone());
            }
        }
        assert!(
            sqlite_tables.contains_key("messages_fts"),
            "SQLite keeps its FTS5 search table"
        );

        let pg_table_statements: Vec<&str> = SPACE_SCHEMA
            .iter()
            .chain(V37_SCHEMA)
            .chain(V38_SCHEMA)
            .chain(V40_SCHEMA)
            .chain(V42_SCHEMA)
            .chain(V44_SCHEMA)
            .chain(V45_SCHEMA)
            .chain(V50_SCHEMA)
            .chain(V51_SCHEMA)
            .chain(V52_SCHEMA)
            .chain(V56_SCHEMA)
            .chain(V58_SCHEMA)
            .chain(V59_SCHEMA)
            .chain(V60_SCHEMA)
            .chain(V61_SCHEMA)
            .chain(V63_SCHEMA)
            .chain(V64_SCHEMA)
            .chain(V65_SCHEMA)
            .chain(V66_SCHEMA)
            .chain(V67_SCHEMA)
            .chain(V68_SCHEMA)
            .copied()
            .collect();
        let mut postgres_space_tables = postgres_tables(&pg_table_statements);
        let mut pg_index_statements = pg_table_statements.clone();
        pg_index_statements.extend([
            V37_EVENT_INDEX,
            V37_SEARCH_INDEX,
            V38_RUN_SEQ_INDEX,
            V38_SUBAGENT_HISTORY_INDEX,
            V38_RUN_HISTORY_INDEX,
            V38_SUBAGENT_THREAD_INDEX,
            V38_STANDING_BASELINE_INDEX,
            V38_TASK_READY_INDEX,
            V38_ACTIVE_BOT_INDEX,
            super::V62_ACTIVE_BOT_CHAT_INDEX,
            V38_PENDING_DELIVERY_INDEX,
            V38_ACTIVE_SUBAGENT_INDEX,
            V38_STANDING_ACTIVE_INDEX,
            V38_STANDING_QUIET_INDEX,
            V46_APPROVALS_RUN_INDEX,
            V46_RUNS_CHAT_THREAD_INDEX,
            V46_RUNS_SUBAGENT_PARENT_INDEX,
            super::V47_EVENTS_AT_INDEX,
            super::V48_COMMANDS_CREATED_AT_INDEX,
            super::V49_STANDING_FIRINGS_ADMITTED_INDEX,
            super::V50_TASKS_GROUP_THREAD_INDEX,
            super::V50_TASKS_BOUND_INDEX,
            super::V50_TASKS_ASSIGNEE_INDEX,
            super::V52_QUESTIONS_RUN_INDEX,
            super::V57_MESSAGES_BOT_CHAT_INDEX,
            super::V57_MESSAGES_HANDOFF_CHAT_INDEX,
            super::V57_FILE_SCOPES_AUTHOR_CHAT_INDEX,
            V46_MESSAGES_TEXT_TRGM_INDEX,
            V46_FILES_NAME_TRGM_INDEX,
            V46_FILE_SCOPES_NAME_TRGM_INDEX,
        ]);
        let postgres_space_indexes = postgres_indexes(&pg_index_statements);
        for index in postgres_space_indexes.values().filter(|index| index.unique) {
            let group: Vec<String> = index
                .columns
                .iter()
                .filter(|column| *column != "space_id")
                .cloned()
                .collect();
            // Expression UNIQUE indexes (such as `lower(display_name)`) have no
            // portable per-column constraint shape; the index comparison below
            // still checks them.
            if group.is_empty() || group.iter().any(|column| column.contains('(')) {
                continue;
            }
            if let Some(table) = postgres_space_tables.get_mut(&index.table) {
                table.unique.push(group);
            }
        }

        // PostgreSQL-only tables are the cluster and rollout bookkeeping. The
        // SQLite FTS table (and its shadow tables) are the only SQLite-only
        // objects; the retired schema 39 identity tables exist on neither.
        const PG_ONLY_SPACE_TABLES: [&str; 6] = [
            "neha_schema",
            "space_cursors",
            "space_leases",
            "space_worker_cleanups",
            "space_next_wakeups",
            "cluster_nodes",
        ];
        for table in PG_ONLY_SPACE_TABLES {
            assert!(
                postgres_space_tables.contains_key(table),
                "PostgreSQL must keep its server-local {table} table"
            );
        }
        let shared_pg_tables: BTreeMap<_, _> = postgres_space_tables
            .iter()
            .filter(|(name, _)| {
                !PG_ONLY_SPACE_TABLES.contains(&name.as_str())
                    && !crate::postgres::RETIRED_SPACE_TABLES.contains(&name.as_str())
            })
            .map(|(name, shape)| (name.clone(), shape.clone()))
            .collect();
        assert_eq!(
            shared_pg_tables.len() + PG_ONLY_SPACE_TABLES.len(),
            postgres_space_tables.len(),
            "every PostgreSQL Space table is either shared or on the PG-only whitelist"
        );

        let sqlite_only: Vec<&String> = sqlite_tables
            .keys()
            .filter(|name| !shared_pg_tables.contains_key(name.as_str()))
            .collect();
        for name in &sqlite_only {
            assert!(
                name.starts_with("messages_fts"),
                "unexpected SQLite-only Space table {name}"
            );
        }
        for (table, pg) in &shared_pg_tables {
            let sqlite = sqlite_tables
                .get(table)
                .unwrap_or_else(|| panic!("SQLite is missing the shared table {table}"));
            compare_tables(table, sqlite, pg, true, &[("accounts", &["display_name"])]);
        }

        // Indexes on PostgreSQL-only tables belong to server-local bookkeeping
        // and have no portable counterpart to compare.
        let postgres_space_indexes: BTreeMap<_, _> = postgres_space_indexes
            .into_iter()
            .filter(|(_, index)| shared_pg_tables.contains_key(&index.table))
            .collect();

        // Every shared index has the same name, columns, and partial predicate;
        // expression indexes and version-local indexes are explicit exceptions.
        const SPACE_INDEX_RENAMES: [(&str, &str); 1] = [("accounts_name", "accounts_name_lower")];
        const SPACE_PG_ONLY_INDEXES: [(&str, &str); 4] = [
            (
                "account_identities_subject",
                "SQLite enforces the pair through its table-level UNIQUE constraint",
            ),
            (
                "messages_text_trgm",
                "SQLite uses messages_fts trigram FTS5 instead of pg_trgm GIN",
            ),
            (
                "files_name_trgm",
                "PostgreSQL pg_trgm composite GIN search index has no SQLite equivalent",
            ),
            (
                "file_scopes_name_trgm",
                "PostgreSQL pg_trgm composite GIN search index has no SQLite equivalent",
            ),
        ];
        const SPACE_EXPRESSION_INDEXES: [(&str, &str, &str); 1] = [(
            "accounts_name",
            "accounts_name_lower",
            "lower(display_name)",
        )];
        let mut matched_sqlite = std::collections::BTreeSet::new();
        for (pg_name, pg) in &postgres_space_indexes {
            let renamed = SPACE_INDEX_RENAMES
                .iter()
                .find(|(name, _)| name == pg_name)
                .map(|(_, sqlite_name)| *sqlite_name);
            let sqlite_name = renamed.unwrap_or(pg_name.as_str());
            let Some(sqlite) = sqlite_indexes.get(sqlite_name) else {
                assert!(
                    SPACE_PG_ONLY_INDEXES
                        .iter()
                        .any(|(name, _)| *name == pg_name.as_str()),
                    "PostgreSQL index {pg_name} has no SQLite counterpart"
                );
                continue;
            };
            matched_sqlite.insert(sqlite_name.to_owned());
            if let Some((_, _, expression)) = SPACE_EXPRESSION_INDEXES
                .iter()
                .find(|(name, _, _)| *name == pg_name.as_str())
            {
                assert_eq!(
                    pg.columns.first().map(String::as_str),
                    Some("space_id"),
                    "{pg_name} must be tenant-scoped"
                );
                assert_eq!(
                    pg.columns[1..].to_vec(),
                    vec![normalize_expression(expression)],
                    "{pg_name} expression key"
                );
                assert_eq!(
                    sqlite.columns,
                    vec![normalize_expression(expression)],
                    "{sqlite_name} must index the complete expression {expression}: {sqlite:?}"
                );
            } else if sqlite.expression {
                // SQLite reports no per-column name for an expression key.
                // Compare the complete normalized key expressions on both
                // dialects so a changed or wrapped expression cannot pass.
                assert_eq!(
                    pg.columns.first().map(String::as_str),
                    Some("space_id"),
                    "{pg_name} must be tenant-scoped"
                );
                assert_eq!(
                    pg.columns.len() - 1,
                    sqlite.columns.len(),
                    "{pg_name} column count"
                );
                assert_eq!(
                    pg.columns[1..].to_vec(),
                    sqlite.columns,
                    "{pg_name} expression keys: {sqlite:?}"
                );
            } else {
                assert_eq!(
                    pg.columns.first().map(String::as_str),
                    Some("space_id"),
                    "{pg_name} must be tenant-scoped"
                );
                assert_eq!(
                    pg.columns[1..].to_vec(),
                    sqlite.columns,
                    "{pg_name} columns"
                );
            }
            assert_eq!(pg.predicate, sqlite.predicate, "{pg_name} predicate");
            assert_eq!(pg.unique, sqlite.unique, "{pg_name} uniqueness");
        }
        let unmatched_sqlite: Vec<&String> = sqlite_indexes
            .keys()
            .filter(|name| !matched_sqlite.contains(name.as_str()))
            .collect();
        assert!(
            unmatched_sqlite.is_empty(),
            "SQLite-only Space indexes are not on a whitelist: {unmatched_sqlite:?}"
        );

        // The additive deployment-usage partial index must keep both its scope
        // and its predicate on both dialects.
        for indexes in [&postgres_space_indexes, &sqlite_indexes] {
            let index = indexes
                .get("usage_records_unsynced_deployment")
                .expect("the unsynced deployment-usage index");
            assert_eq!(
                index.predicate.as_deref(),
                Some("provider_scope = 'deployment' AND deployment_synced = 0")
            );
        }
    }

    async fn assert_missing_expanded_objects_require_expand(
        runtime: &sqlx::PgPool,
        admin: &sqlx::PgPool,
    ) {
        let mut connection = admin.acquire().await.unwrap();
        assert_search_indexes(&mut connection).await;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_SUPPORTED_SPACE_VERSION)
            .execute(&mut *connection)
            .await
            .unwrap();
        for table in V65_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
            .execute(&mut *connection)
            .await
            .unwrap();
        for statement in [
            "ALTER TABLE space_settings DROP COLUMN web_search_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
            "ALTER TABLE computers DROP COLUMN update_policy",
        ] {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        for index in [
            "approvals_bot",
            "compactions_bot",
            "library_pins_item",
            "library_pins_scope",
            "background_processes_owner_key",
            "p2p_peers_owner",
            "usage_records_bot_created",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        assert!(
            !super::clean_space_indexes_valid(&mut connection)
                .await
                .unwrap(),
            "missing schema 67 indexes must fail clean-index validation before expand"
        );
        drop(connection);
        let error = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let error = super::initialize(admin).await.unwrap_err();
        assert!(
            matches!(
                &error,
                super::SchemaError::Database(message)
                    if message.contains("migrate-schema --expand")
            ),
            "{error}"
        );
        let mut connection = admin.acquire().await.unwrap();
        assert!(
            super::space_tables_present(&mut connection).await.unwrap(),
            "startup must leave the schema 64 baseline tables in place"
        );
        assert!(
            super::baseline_space_catalog_present(&mut connection)
                .await
                .unwrap(),
            "startup must leave the schema 64 baseline catalog in place"
        );
        assert!(
            super::v63_schema_present(&mut connection).await.unwrap(),
            "startup must keep the schema 63 digest_watermarks table"
        );
        assert!(
            super::v64_schema_present(&mut connection).await.unwrap(),
            "startup must keep the schema 64 p2p_peers table"
        );
        assert!(
            !super::v65_schema_present(&mut connection).await.unwrap(),
            "startup must not add the missing schema 65 objects"
        );
        assert!(
            !super::v66_schema_present(&mut connection).await.unwrap(),
            "startup must not add the missing schema 66 columns"
        );
        assert!(
            !super::v68_schema_present(&mut connection).await.unwrap(),
            "startup must not add the missing schema 68 update policy"
        );

        // The explicit owner-side expand remains the repair path. It must not
        // consult the startup presence gate that just refused this database.
        // Indexes are built by the concurrent phase after the transactional
        // expand, matching migrate-schema --expand.
        super::expand_space_in_tx(&mut connection).await.unwrap();
        super::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();
        drop(connection);
        super::initialize(admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_search_indexes(&mut connection).await;
        assert!(super::v63_schema_present(&mut connection).await.unwrap());
        assert!(super::v64_schema_present(&mut connection).await.unwrap());
        assert!(super::v65_schema_present(&mut connection).await.unwrap());
        assert!(super::v66_schema_present(&mut connection).await.unwrap());
        assert!(super::v68_schema_present(&mut connection).await.unwrap());
        assert!(
            super::clean_space_indexes_valid(&mut connection)
                .await
                .unwrap()
        );
    }

    async fn assert_v66_probe_refuses_gaps(admin: &sqlx::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        for (table, column, definition) in [
            ("space_settings", "web_search_json", "TEXT"),
            ("user_preferences", "web_search_json", "TEXT"),
            (
                "runs",
                "usage_web_search_requests",
                "BIGINT NOT NULL DEFAULT 0",
            ),
            (
                "usage_records",
                "web_search_requests",
                "BIGINT NOT NULL DEFAULT 0",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                !super::v66_schema_present(&mut connection).await.unwrap(),
                "schema 66 probe accepted missing {table}.{column}"
            );
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                super::v66_schema_present(&mut connection).await.unwrap(),
                "schema 66 probe rejected restored {table}.{column}"
            );
        }
    }

    async fn assert_v65_probe_refuses_gaps(admin: &sqlx::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        for case in [
            "missing-starter-prompts-column",
            "missing-token-index",
            "token-nonunique",
            "token-invalid",
        ] {
            match case {
                "missing-starter-prompts-column" => {
                    sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "missing-token-index" => {
                    sqlx::query("DROP INDEX bot_template_links_token")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX bot_template_links_token")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE INDEX bot_template_links_token \
                         ON bot_template_links(space_id, token_hash)",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = false \
                         WHERE indexrelid = 'bot_template_links_token'::regclass",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                other => panic!("unknown schema 65 probe case {other}"),
            }
            assert!(
                !super::v65_schema_present(&mut connection).await.unwrap(),
                "{case}: schema 65 probe accepted a gap"
            );
            match case {
                "missing-starter-prompts-column" => {
                    sqlx::query("ALTER TABLE bots ADD COLUMN starter_prompts_json TEXT")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "missing-token-index" => {
                    sqlx::query(
                        "CREATE UNIQUE INDEX bot_template_links_token \
                         ON bot_template_links(space_id, token_hash)",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX bot_template_links_token")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE UNIQUE INDEX bot_template_links_token \
                         ON bot_template_links(space_id, token_hash)",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = true \
                         WHERE indexrelid = 'bot_template_links_token'::regclass",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                other => panic!("unknown schema 65 probe case {other}"),
            }
            assert!(
                super::v65_schema_present(&mut connection).await.unwrap(),
                "{case}: restored schema 65 object must pass the probe"
            );
        }
    }

    async fn assert_baseline_catalog_probe_refuses_gaps(
        runtime: &sqlx::PgPool,
        admin: &sqlx::PgPool,
    ) {
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(crate::schema::SCHEMA_VERSION)
            .execute(admin)
            .await
            .unwrap();
        for case in [
            "missing-finished-at",
            "token-nonunique",
            "token-invalid",
            "missing-library-pin-column",
            "missing-approval-exception-column",
            "missing-labs-override-column",
            "missing-channel-column",
        ] {
            let mut connection = admin.acquire().await.unwrap();
            match case {
                "missing-finished-at" => {
                    sqlx::query("ALTER TABLE runs DROP COLUMN finished_at")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX page_public_links_token")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE INDEX page_public_links_token \
                         ON page_public_links(space_id, token_hash)",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = false \
                         WHERE indexrelid = 'page_public_links_token'::regclass",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "missing-library-pin-column" => {
                    sqlx::query("ALTER TABLE library_pins DROP COLUMN pinned_at")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "missing-approval-exception-column" => {
                    sqlx::query("ALTER TABLE approval_exceptions DROP COLUMN effect")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "missing-labs-override-column" => {
                    sqlx::query("ALTER TABLE labs_overrides DROP COLUMN updated_seq")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "missing-channel-column" => {
                    sqlx::query("ALTER TABLE channel_missed_notices DROP COLUMN kind")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                other => panic!("unknown baseline catalog case {other}"),
            }
            assert!(
                !super::baseline_space_catalog_present(&mut connection)
                    .await
                    .unwrap(),
                "{case}: baseline catalog probe accepted a gap"
            );
            let offline = super::verify_existing_space_objects_in_tx(
                &mut connection,
                OLDEST_SUPPORTED_SPACE_VERSION,
            )
            .await
            .unwrap_err();
            assert!(
                offline
                    .to_string()
                    .contains("missing required Space baseline objects")
                    && !offline.to_string().contains("--expand"),
                "{case}: {offline}"
            );
            let expand = super::expand_space_in_tx(&mut connection)
                .await
                .unwrap_err();
            assert!(
                expand
                    .to_string()
                    .contains("missing required baseline objects")
                    && !expand.to_string().contains("--expand"),
                "{case}: {expand}"
            );
            drop(connection);

            let startup = crate::postgres::verify_schema_versions(runtime)
                .await
                .unwrap_err();
            assert!(
                startup
                    .to_string()
                    .contains("missing required Space baseline objects")
                    && !startup.to_string().contains("--expand"),
                "{case}: {startup}"
            );
            let owner = super::initialize(admin).await.unwrap_err();
            assert!(
                owner
                    .to_string()
                    .contains("missing required Space baseline objects")
                    && !owner.to_string().contains("--expand"),
                "{case}: {owner}"
            );

            let mut connection = admin.acquire().await.unwrap();
            match case {
                "missing-finished-at" => {
                    sqlx::query("ALTER TABLE runs ADD COLUMN finished_at BIGINT")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX page_public_links_token")
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE UNIQUE INDEX page_public_links_token \
                         ON page_public_links(space_id, token_hash)",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = true \
                         WHERE indexrelid = 'page_public_links_token'::regclass",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "missing-library-pin-column" => {
                    sqlx::query(
                        "ALTER TABLE library_pins ADD COLUMN pinned_at BIGINT NOT NULL DEFAULT 0",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "missing-approval-exception-column" => {
                    sqlx::query(
                        "ALTER TABLE approval_exceptions \
                         ADD COLUMN effect TEXT NOT NULL DEFAULT ''",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "missing-labs-override-column" => {
                    sqlx::query(
                        "ALTER TABLE labs_overrides \
                         ADD COLUMN updated_seq BIGINT NOT NULL DEFAULT 0",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                "missing-channel-column" => {
                    sqlx::query(
                        "ALTER TABLE channel_missed_notices \
                         ADD COLUMN kind TEXT NOT NULL DEFAULT ''",
                    )
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                }
                other => panic!("unknown baseline catalog case {other}"),
            }
            assert!(
                super::baseline_space_catalog_present(&mut connection)
                    .await
                    .unwrap(),
                "{case}: restored baseline catalog must pass the probe"
            );
        }
    }

    async fn assert_v51_core_tables_rls_and_cursor_retirement(admin: &sqlx::PgPool) {
        let cursor_present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_message_cursors') IS NOT NULL")
                .fetch_one(admin)
                .await
                .unwrap();
        assert!(
            !cursor_present,
            "fresh schema 51 baseline must not create retired proj_message_cursors"
        );
        for table in V51_TABLES
            .into_iter()
            .chain(V52_TABLES)
            .chain(V59_TABLES)
            .chain(V60_TABLES)
            .chain(V61_TABLES)
            .chain(V63_TABLES)
            .chain(V64_TABLES)
            .chain(V65_TABLES)
        {
            let (rls, forced): (bool, bool) = sqlx::query_as(
                "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
                 WHERE oid = to_regclass($1)",
            )
            .bind(table)
            .fetch_one(admin)
            .await
            .unwrap();
            assert!(rls && forced, "{table} must enable and force RLS");
            let policies: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_policies \
                 WHERE schemaname = current_schema() AND tablename = $1 \
                   AND policyname = 'neha_space_isolation'",
            )
            .bind(table)
            .fetch_one(admin)
            .await
            .unwrap();
            assert_eq!(policies, 1, "{table} must have neha_space_isolation policy");
        }
    }

    #[tokio::test]
    async fn postgres_fresh_baseline_matches_full_convergence() {
        use sqlx::Connection as _;

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (runtime, fresh_schema) = crate::postgres::test_pool(&url).await.unwrap();
        let fresh_admin = crate::postgres::test_admin_pool(&url, &fresh_schema)
            .await
            .unwrap();

        // Initialize an independent empty schema exclusively through the full
        // convergence path so any drift in either direction is caught.
        let converged_schema = format!("neha_converge_{}", uuid::Uuid::new_v4().simple());
        let mut conn = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {converged_schema};\nSET search_path TO {converged_schema}, public;\n"
        )))
        .execute(&mut conn)
        .await
        .unwrap();
        let mut tx = conn.begin().await.unwrap();
        super::initialize_convergence(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        super::ensure_concurrent_space_indexes(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
        let converged_admin = crate::postgres::test_admin_pool(&url, &converged_schema)
            .await
            .unwrap();

        #[derive(Debug, Eq, PartialEq)]
        struct CatalogSnapshot {
            columns: Vec<(String, String, String, bool, String)>,
            constraints: Vec<(String, String, String, String)>,
            indexes: Vec<(String, String)>,
            rls: Vec<RlsSnapshotRow>,
            cross_space_functions: Vec<(String, String, bool, Vec<String>, String)>,
            space_version: (i64, i64),
        }

        async fn snapshot_catalog(pool: &sqlx::PgPool, schema: &str) -> CatalogSnapshot {
            let schema_prefix = format!("{schema}.");
            let columns: Vec<(String, String, String, bool, String)> = sqlx::query_as(
                "SELECT c.relname::text, a.attname::text, \
                        pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                        COALESCE(pg_catalog.pg_get_expr(ad.adbin, ad.adrelid), '') \
                 FROM pg_catalog.pg_attribute a \
                 JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 LEFT JOIN pg_catalog.pg_attrdef ad \
                   ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum \
                 WHERE n.nspname = current_schema() \
                   AND c.relkind IN ('r', 'p') \
                   AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY c.relname, a.attnum",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let constraints: Vec<(String, String, String, String)> = sqlx::query_as(
                "SELECT c.relname::text, con.conname::text, con.contype::text, \
                        pg_catalog.pg_get_constraintdef(con.oid) \
                 FROM pg_catalog.pg_constraint con \
                 JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                 ORDER BY c.relname, con.conname",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let indexes: Vec<(String, String)> = sqlx::query_as(
                "SELECT indexname::text, indexdef::text \
                 FROM pg_indexes WHERE schemaname = current_schema() \
                 ORDER BY indexname",
            )
            .fetch_all(pool)
            .await
            .unwrap()
            .into_iter()
            .map(|(name, def): (String, String)| (name, def.replace(&schema_prefix, "<schema>.")))
            .collect();
            let rls: Vec<RlsSnapshotRow> = sqlx::query_as(
                "SELECT c.relname::text, COALESCE(p.polname::text, ''), \
                        COALESCE(p.polcmd::text, ''), \
                        c.relrowsecurity, c.relforcerowsecurity, \
                        COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                        COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), ''), \
                        COALESCE((SELECT string_agg( \
                            CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(r) END, ',' \
                            ORDER BY CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(r) END) \
                          FROM unnest(p.polroles) AS r), '') \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 LEFT JOIN pg_catalog.pg_policy p ON p.polrelid = c.oid \
                 WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p') \
                 ORDER BY c.relname, p.polname",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let cross_space_functions: Vec<(String, String, bool, Vec<String>, String)> =
                sqlx::query_as::<_, (String, String, bool, Vec<String>, String)>(
                    "SELECT p.proname::text, \
                            pg_catalog.pg_get_function_identity_arguments(p.oid), \
                            p.prosecdef, COALESCE(p.proconfig, ARRAY[]::text[]), p.prosrc \
                     FROM pg_catalog.pg_proc p \
                     JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                     WHERE n.nspname = current_schema() \
                       AND p.proname = ANY($1) \
                     ORDER BY p.proname",
                )
                .bind(
                    [
                        "neha_due_wakeups",
                        "neha_pending_worker_cleanups",
                        "neha_channel_poll_candidates",
                    ]
                    .as_slice(),
                )
                .fetch_all(pool)
                .await
                .unwrap()
                .into_iter()
                .map(|(name, args, security_definer, config, source)| {
                    (
                        name,
                        args,
                        security_definer,
                        config
                            .into_iter()
                            .map(|item| item.replace(schema, "<schema>"))
                            .collect(),
                        source.replace(schema, "<schema>"),
                    )
                })
                .collect();
            let space_version: (i64, i64) =
                sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                    .fetch_one(pool)
                    .await
                    .unwrap();
            CatalogSnapshot {
                columns,
                constraints,
                indexes,
                rls,
                cross_space_functions,
                space_version,
            }
        }

        let fresh_snap = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        let converged_snap = snapshot_catalog(&converged_admin, &converged_schema).await;
        assert_eq!(
            fresh_snap.cross_space_functions.len(),
            super::CROSS_SPACE_SCAN_FUNCTIONS.len(),
            "fresh baseline must install every additive cross-Space function"
        );
        for table in super::CROSS_SPACE_SCAN_TABLES {
            assert!(
                fresh_snap
                    .rls
                    .iter()
                    .any(|row| { row.0 == table && row.1 == super::OWNER_CROSS_SPACE_SCAN_POLICY }),
                "fresh baseline must install the owner cross-Space policy on {table}"
            );
        }
        assert_eq!(
            fresh_snap, converged_snap,
            "fresh baseline fast path must match full convergence bidirectionally"
        );

        super::initialize(&fresh_admin).await.unwrap();
        let after_reinit = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        assert_eq!(
            fresh_snap, after_reinit,
            "re-running initialize on a fresh baseline must be idempotent"
        );

        // Runtime schema admission must still fail closed when neha_runtime
        // lacks table privileges (matching information_schema privilege checks).
        crate::postgres::verify_schema_versions(&runtime)
            .await
            .unwrap();
        sqlx::query("REVOKE ALL ON TABLE file_scopes FROM neha_runtime")
            .execute(&fresh_admin)
            .await
            .unwrap();
        assert!(
            crate::postgres::verify_schema_versions(&runtime)
                .await
                .is_err(),
            "verify_schema_versions must reject tables inaccessible to neha_runtime"
        );

        converged_admin.close().await;
        let mut cleanup = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {converged_schema} CASCADE"
        )))
        .execute(&mut cleanup)
        .await
        .unwrap();
        cleanup.close().await.unwrap();
        crate::postgres::drop_test_schema(&url, &fresh_schema)
            .await
            .unwrap();
    }

    #[test]
    fn clean_table_btree_indexes_are_present_in_fresh_baseline() {
        // Every B-tree index in CLEAN_TABLE_BTREE_INDEXES must also appear in
        // FRESH_BASELINE_SQL so fresh baselines and expanded databases stay identical.
        for spec in super::CLEAN_TABLE_BTREE_INDEXES {
            assert!(
                super::FRESH_BASELINE_SQL.contains(spec.ddl),
                "FRESH_BASELINE_SQL missing clean index {}",
                spec.name
            );
        }
    }

    #[test]
    fn valid_role_rejects_postgres_pseudo_roles_case_insensitively() {
        for allowed in [
            "neha_runtime",
            "neha_gateway",
            "_custom_role_1",
            "public_app",
        ] {
            assert!(super::valid_role(allowed), "{allowed} should be accepted");
        }
        for rejected in [
            "",
            "1bad",
            "bad-role",
            "bad;drop",
            "public",
            "PUBLIC",
            "Public",
            "none",
            "NONE",
            "None",
            "current_user",
            "CURRENT_USER",
            "Current_User",
            "session_user",
            "SESSION_USER",
            "current_role",
            "CURRENT_ROLE",
            "user",
            "USER",
            "User",
        ] {
            assert!(!super::valid_role(rejected), "{rejected} must be rejected");
        }
    }

    #[test]
    fn space_isolation_expression_matcher_checks_exact_predicate() {
        assert!(super::matches_space_isolation_expr(
            "(space_id = neha_current_space_id())",
            "public",
        ));
        assert!(super::matches_space_isolation_expr(
            "((space_id = neha_current_space_id()))",
            "neha_s1",
        ));
        assert!(super::matches_space_isolation_expr(
            "(space_id = neha_s1.neha_current_space_id())",
            "neha_s1",
        ));
        assert!(super::matches_space_isolation_expr(
            "(space_id = \"my schema\".neha_current_space_id())",
            "my schema",
        ));
        for drifted in [
            "",
            "true",
            "(space_id = other_schema.neha_current_space_id())",
            "(space_id = neha_current_space_id()) OR true",
            "(space_id = neha_current_space_id() AND true)",
        ] {
            assert!(
                !super::matches_space_isolation_expr(drifted, "public"),
                "drifted predicate {drifted:?} must not match"
            );
        }
    }

    #[test]
    fn fresh_baseline_space_tables_match_rls_catalog_exactly() {
        use std::collections::BTreeSet;

        let statements: Vec<&str> = super::FRESH_BASELINE_SQL
            .split(";\n")
            .map(str::trim)
            .filter(|statement| !statement.is_empty())
            .collect();
        let mut baseline_tables: BTreeSet<String> =
            postgres_tables(&statements).into_keys().collect();
        assert!(
            baseline_tables.remove("neha_schema"),
            "FRESH_BASELINE_SQL must define neha_schema"
        );
        assert!(
            baseline_tables.remove("cluster_nodes"),
            "FRESH_BASELINE_SQL must define cluster_nodes"
        );
        let expected: BTreeSet<String> = SPACE_TABLES.iter().map(|t| (*t).to_owned()).collect();
        assert_eq!(
            baseline_tables, expected,
            "FRESH_BASELINE_SQL tables minus {{neha_schema, cluster_nodes}} must equal SPACE_TABLES"
        );
    }

    #[tokio::test]
    async fn postgres_catalog_rls_and_schema_version_read_only_for_runtime_role() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_CATALOG_RLS_RUNTIME_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_catalog_rls_and_schema_version_read_only_for_runtime_role",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "catalog RLS/runtime child failed:\n{stdout}\n{stderr}"
            );
            return;
        }

        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();

        // Re-apply production runtime grants so the test helper's broad
        // `GRANT ... ON ALL TABLES` does not mask production `neha_schema`
        // read-only tightening.
        {
            let mut admin_conn = admin.acquire().await.unwrap();
            super::grant_runtime_role(&mut admin_conn).await.unwrap();
            super::finalize_event_delete_guard(&mut admin_conn, true)
                .await
                .unwrap();
        }

        let rows: Vec<(String, bool, bool, i64)> = sqlx::query_as(
            "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT COUNT(*) FROM pg_catalog.pg_policy p \
                     WHERE p.polrelid = c.oid \
                       AND p.polname = 'neha_space_isolation') \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
             WHERE n.nspname = current_schema() \
               AND c.relkind IN ('r', 'p') \
               AND a.attname = 'space_id' \
               AND a.attnum > 0 \
               AND NOT a.attisdropped \
             ORDER BY c.relname",
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(
            rows.len(),
            SPACE_TABLES.len(),
            "every catalog table carrying space_id must belong to SPACE_TABLES"
        );
        for (table, enabled, forced, policy_count) in rows {
            assert!(
                enabled && forced,
                "table {table} must enable and force row-level security"
            );
            assert_eq!(
                policy_count, 1,
                "table {table} must carry exactly one neha_space_isolation policy"
            );
        }

        let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&*runtime)
            .await
            .unwrap();
        assert_eq!(version, crate::schema::SCHEMA_VERSION);

        let err = sqlx::query("UPDATE neha_schema SET min_reader_version = 99")
            .execute(&*runtime)
            .await
            .expect_err("neha_runtime must not be able to UPDATE neha_schema");
        assert_eq!(
            err.as_database_error().and_then(|db| db.code()).as_deref(),
            Some("42501"),
            "expected SQLSTATE 42501 (insufficient_privilege), got: {err}"
        );

        runtime.close().await;
        admin.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_cross_space_scan_contract_for_non_superuser_owner() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_CROSS_SPACE_CONTRACT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_cross_space_scan_contract_for_non_superuser_owner",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "cross-space contract child failed:\n{stdout}\n{stderr}"
            );
            return;
        }
        use sqlx::Connection as _;
        use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};

        let mut superuser = PgConnection::connect(&url).await.unwrap();
        let (is_super, can_create): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolcreaterole FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&mut superuser)
        .await
        .unwrap();
        if !is_super || !can_create {
            eprintln!(
                "skipping PostgreSQL cross-space owner contract: the test role cannot create roles"
            );
            return;
        }
        neha_sql::postgres::ensure_test_runtime_role(&url, &mut superuser)
            .await
            .unwrap();
        // A NOSUPERUSER owner cannot create extensions; make the test
        // independent of which parallel test initializes the test database.
        let mut extension_tx = superuser.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(734_220_008)")
            .execute(&mut *extension_tx)
            .await
            .unwrap();
        for extension in ["pg_trgm", "btree_gin"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE EXTENSION IF NOT EXISTS {extension} SCHEMA public"
            )))
            .execute(&mut *extension_tx)
            .await
            .unwrap();
        }
        extension_tx.commit().await.unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let role = format!("neha_b2_owner_{suffix}");
        let schema = format!("neha_b2_{suffix}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'b2-owner' \
             NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE"
        )))
        .execute(&mut superuser)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {schema} AUTHORIZATION {role}"
        )))
        .execute(&mut superuser)
        .await
        .unwrap();
        let owner_options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username(&role)
            .password("b2-owner")
            .options([("search_path", format!("{schema},public"))])
            .statement_cache_capacity(0);
        let owner = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(owner_options)
            .await
            .unwrap();
        crate::postgres::initialize(&owner).await.unwrap();
        let (owner_super, owner_bypass): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        assert!(
            !owner_super && !owner_bypass,
            "the schema owner must be a NOSUPERUSER NOBYPASSRLS role"
        );

        let space_a = neha::id::Id::new();
        let space_b = neha::id::Id::new();
        let connection_a = neha::id::Id::new();
        let connection_b = neha::id::Id::new();
        let user = neha::id::Id::new();
        let live_pod = uuid::Uuid::new_v4();
        let live_pod_text = live_pod.to_string();
        for (space, label) in [(space_a, "a"), (space_b, "b")] {
            let mut tx = owner.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            if label == "a" {
                sqlx::query(
                    "INSERT INTO cluster_nodes \
                     (pod_id, pod_addr, last_heartbeat, draining, compute_pool) \
                     VALUES ($1, '127.0.0.1:7001', now(), false, 'default')",
                )
                .bind(live_pod)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            sqlx::query(
                "INSERT INTO space_leases \
                 (space_id, owner_id, owner_pod_id, fencing_token, heartbeat_at, draining) \
                 VALUES ($1, NULL, $2, $3, now(), false)",
            )
            .bind(*space.as_uuid())
            .bind((label == "b").then_some(live_pod))
            .bind(if label == "a" { 5_i64 } else { 8_i64 })
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query("INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2)")
                .bind(*space.as_uuid())
                .bind(if label == "a" { 1_i64 } else { 2_i64 })
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(*space.as_uuid())
            .bind(if label == "a" { 5_i64 } else { 7_i64 })
            .bind(label == "a")
            .bind(if label == "a" { 11_i64 } else { 22_i64 })
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO channel_connections \
                 (space_id, id, user_id, channel_kind, target_bot_id, external_bot_id, \
                  external_user_id, base_url, sync_cursor, last_context_token, last_inbound_at, \
                  sync_mode, status, token_generation, paused_until, last_error, poller_pod_id, \
                  poller_lease_until, created_at, updated_at) \
                 VALUES ($1, $2, $3, 'weixin', NULL, $4, $5, 'http://127.0.0.1:1', $6, $7, NULL, \
                         'smart', $8, $9, $10, NULL, $11, $12, 1, 1)",
            )
            .bind(*space.as_uuid())
            .bind(if label == "a" {
                connection_a.to_string()
            } else {
                connection_b.to_string()
            })
            .bind(user.to_string())
            .bind(format!("secret-ext-bot-{label}"))
            .bind(format!("secret-ext-user-{label}"))
            .bind(format!("secret-cursor-{label}"))
            .bind(format!("secret-context-{label}"))
            .bind(if label == "a" { "active" } else { "paused" })
            .bind(if label == "a" { 4_i64 } else { 6_i64 })
            .bind((label == "b").then_some(99_i64))
            .bind((label == "a").then_some(live_pod_text.as_str()))
            .bind((label == "a").then_some(12345_i64))
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        let runtime_options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username("neha_runtime")
            .password("neha_runtime")
            .options([("search_path", format!("{schema},public"))])
            .statement_cache_capacity(0);
        let runtime = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(runtime_options)
            .await
            .unwrap();

        // ① Metadata: owner-only policies, SECURITY DEFINER functions with
        // fixed search_path and cross-space GUC, no PUBLIC EXECUTE, and no
        // host_spaces reference inside the Space-only functions.
        for table in super::CROSS_SPACE_SCAN_TABLES {
            let rows: Vec<(String, bool, bool, String, String)> = sqlx::query_as(
                "SELECT p.polcmd::text, p.polpermissive, (p.polroles = ARRAY[c.relowner]), \
                        pg_catalog.pg_get_userbyid(c.relowner)::text, \
                        COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), '') \
                 FROM pg_catalog.pg_policy p \
                 JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname = $1 \
                   AND p.polname = $2",
            )
            .bind(table)
            .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
            .fetch_all(&owner)
            .await
            .unwrap();
            assert_eq!(
                rows.len(),
                1,
                "exactly one {table} owner cross-Space policy is installed"
            );
            let (cmd, permissive, owner_only, table_owner, qual) = &rows[0];
            assert_eq!(cmd, "r", "{table} owner policy is SELECT-only");
            assert!(*permissive, "{table} owner policy is permissive");
            assert!(*owner_only, "{table} owner policy targets only the owner");
            assert_eq!(table_owner, &role);
            assert!(
                super::matches_owner_cross_space_scan_expr(qual),
                "{table} owner policy predicate: {qual}"
            );
        }
        for signature in super::CROSS_SPACE_SCAN_FUNCTIONS {
            let row: Option<(bool, Vec<String>, String, String)> = sqlx::query_as(
                "SELECT p.prosecdef, COALESCE(p.proconfig, ARRAY[]::text[]), p.prosrc, \
                        pg_catalog.pg_get_function_result(p.oid) \
                 FROM pg_catalog.pg_proc p \
                 WHERE p.oid = pg_catalog.to_regprocedure( \
                       pg_catalog.quote_ident(current_schema()) || '.' || $1)",
            )
            .bind(signature)
            .fetch_optional(&owner)
            .await
            .unwrap();
            let (security_definer, config, source, result) =
                row.unwrap_or_else(|| panic!("missing cross-space function {signature}"));
            assert!(security_definer, "{signature} must be SECURITY DEFINER");
            assert!(
                config.iter().any(|item| {
                    item.starts_with("search_path=")
                        && item.contains(&schema)
                        && item.contains("pg_catalog")
                        && item.contains("pg_temp")
                }),
                "{signature} fixed search_path: {config:?}"
            );
            let header_sets_guc = config.iter().any(|item| item == "neha.cross_space_scan=1");
            let body_sets_guc = source.contains("set_config('neha.cross_space_scan', '1', true)");
            assert!(
                header_sets_guc || body_sets_guc,
                "{signature} must activate the cross-space scan GUC: config={config:?}, source={source}"
            );
            assert!(
                !source.contains("host_spaces"),
                "{signature} must not reference host_spaces"
            );
            let expected_result = match signature {
                super::DUE_WAKEUPS_FUNCTION => "TABLE(space_id uuid)",
                super::PENDING_WORKER_CLEANUPS_FUNCTION => {
                    "TABLE(space_id uuid, epoch bigint, keep_data boolean, current_epoch bigint)"
                }
                super::CHANNEL_POLL_CANDIDATES_FUNCTION => {
                    "TABLE(space_id uuid, connection_id text, status text, paused_until bigint, poller_pod_id text, poller_lease_until bigint, token_generation bigint)"
                }
                other => panic!("unexpected signature {other}"),
            };
            assert_eq!(result, expected_result, "{signature} result shape");
            let grantees: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                       THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
                 FROM pg_catalog.pg_proc p, \
                      aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
                 WHERE p.oid = to_regprocedure(quote_ident(current_schema()) || '.' || $1) \
                   AND a.privilege_type = 'EXECUTE'",
            )
            .bind(signature)
            .fetch_all(&owner)
            .await
            .unwrap();
            assert!(
                !grantees.iter().any(|grantee| grantee == "PUBLIC"),
                "{signature} must revoke PUBLIC EXECUTE: {grantees:?}"
            );
            assert!(
                grantees.iter().any(|grantee| grantee == "neha_runtime"),
                "{signature} must grant EXECUTE to neha_runtime: {grantees:?}"
            );
            assert!(
                grantees
                    .iter()
                    .all(|grantee| grantee == "neha_runtime" || grantee == &role),
                "{signature} must be executable only by its owner and runtime role: {grantees:?}"
            );
        }

        // ② FORCE RLS still blocks the owner without the function GUC and
        // blocks neha_runtime even when it sets the owner GUC itself.
        let mut owner_conn = owner.acquire().await.unwrap();
        for table in super::CROSS_SPACE_SCAN_TABLES {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *owner_conn)
                    .await
                    .unwrap();
            assert_eq!(
                count, 0,
                "the NOSUPERUSER owner must be blocked by FORCE RLS on {table} without the GUC"
            );
        }
        drop(owner_conn);
        let mut owner_tx = owner.begin().await.unwrap();
        sqlx::query("SET LOCAL neha.cross_space_scan = '1'")
            .execute(&mut *owner_tx)
            .await
            .unwrap();
        for table in super::CROSS_SPACE_SCAN_TABLES {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *owner_tx)
                    .await
                    .unwrap();
            assert_eq!(
                count, 2,
                "the owner cross-Space policy must expose every Space on {table}"
            );
        }
        owner_tx.rollback().await.unwrap();

        let mut runtime_conn = runtime.acquire().await.unwrap();
        sqlx::query("SET neha.cross_space_scan = '1'")
            .execute(&mut *runtime_conn)
            .await
            .unwrap();
        for table in super::CROSS_SPACE_SCAN_TABLES {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *runtime_conn)
                    .await
                    .unwrap();
            assert_eq!(
                count, 0,
                "neha_runtime must still receive 0 rows from {table} after setting the owner GUC"
            );
        }
        sqlx::query("RESET neha.cross_space_scan")
            .execute(&mut *runtime_conn)
            .await
            .unwrap();
        drop(runtime_conn);

        // ③ The three functions return rows across Spaces as the runtime role.
        let due_live: Vec<String> =
            sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
                .fetch_all(&runtime)
                .await
                .unwrap();
        assert_eq!(
            due_live,
            vec![space_a.to_string()],
            "a live lease within the TTL hides its due wakeup"
        );
        sqlx::query("UPDATE cluster_nodes SET last_heartbeat = now() - interval '30 seconds' WHERE pod_id = $1")
            .bind(live_pod)
            .execute(&owner)
            .await
            .unwrap();
        let due_expired: Vec<String> =
            sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
                .fetch_all(&runtime)
                .await
                .unwrap();
        let mut due_expired = due_expired;
        due_expired.sort();
        let mut expected_due = vec![space_a.to_string(), space_b.to_string()];
        expected_due.sort();
        assert_eq!(
            due_expired, expected_due,
            "expired leases in both Spaces are due across the schema"
        );
        let due_long_ttl: Vec<String> =
            sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(45)")
                .fetch_all(&runtime)
                .await
                .unwrap();
        assert_eq!(
            due_long_ttl,
            vec![space_a.to_string()],
            "lease_ttl_secs is applied by the scanning function: a 45-second TTL keeps space B's 30-second-old owner live"
        );

        let cleanups: Vec<(String, i64, bool, i64)> = sqlx::query_as(
            "SELECT space_id::text, epoch, keep_data, current_epoch \
             FROM neha_pending_worker_cleanups()",
        )
        .fetch_all(&runtime)
        .await
        .unwrap();
        assert_eq!(cleanups.len(), 2);
        let cleanup_a = cleanups
            .iter()
            .find(|row| row.0 == space_a.to_string())
            .expect("Space A cleanup row");
        assert_eq!((cleanup_a.1, cleanup_a.2, cleanup_a.3), (5, true, 5));
        let cleanup_b = cleanups
            .iter()
            .find(|row| row.0 == space_b.to_string())
            .expect("Space B cleanup row");
        assert_eq!((cleanup_b.1, cleanup_b.2, cleanup_b.3), (7, false, 8));

        let candidates: Vec<ChannelCandidateRow> = sqlx::query_as(
            "SELECT space_id::text, connection_id, status, paused_until, \
                    poller_pod_id, poller_lease_until, token_generation \
             FROM neha_channel_poll_candidates()",
        )
        .fetch_all(&runtime)
        .await
        .unwrap();
        assert_eq!(candidates.len(), 2);
        let candidate_a = candidates
            .iter()
            .find(|row| row.0 == space_a.to_string())
            .expect("Space A candidate row");
        assert_eq!(candidate_a.1, connection_a.to_string());
        assert_eq!(candidate_a.2, "active");
        assert_eq!(candidate_a.3, None);
        assert_eq!(candidate_a.4.as_deref(), Some(live_pod_text.as_str()));
        assert_eq!(candidate_a.5, Some(12345));
        assert_eq!(candidate_a.6, 4);
        let candidate_b = candidates
            .iter()
            .find(|row| row.0 == space_b.to_string())
            .expect("Space B candidate row");
        assert_eq!(candidate_b.1, connection_b.to_string());
        assert_eq!(candidate_b.2, "paused");
        assert_eq!(candidate_b.3, Some(99));
        assert_eq!(candidate_b.4, None);
        assert_eq!(candidate_b.5, None);
        assert_eq!(candidate_b.6, 6);
        let rendered = format!("{candidates:?}");
        for secret in [
            "secret-cursor-",
            "secret-context-",
            "secret-ext-bot-",
            "secret-ext-user-",
        ] {
            assert!(
                !rendered.contains(secret),
                "neha_channel_poll_candidates must not return sensitive column {secret}"
            );
        }

        // ③b Calling the PL/pgSQL functions inside an owner transaction must
        // restore `neha.cross_space_scan` on normal return and after a
        // rolled-back savepoint so direct unscoped owner queries stay closed.
        let mut owner_tx = owner.begin().await.unwrap();
        let owner_due: Vec<String> =
            sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
                .fetch_all(&mut *owner_tx)
                .await
                .unwrap();
        assert_eq!(owner_due, vec![space_a.to_string(), space_b.to_string()]);
        let leaked_after_call: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
            .fetch_one(&mut *owner_tx)
            .await
            .unwrap();
        assert_eq!(
            leaked_after_call, 0,
            "owner transaction must not retain neha.cross_space_scan after normal return"
        );
        sqlx::query("SAVEPOINT sp_guc_test")
            .execute(&mut *owner_tx)
            .await
            .unwrap();
        let _ = sqlx::query("SELECT set_config('neha.cross_space_scan', '1', true), 1 / 0")
            .execute(&mut *owner_tx)
            .await
            .expect_err("division by zero aborts the savepoint");
        sqlx::query("ROLLBACK TO SAVEPOINT sp_guc_test")
            .execute(&mut *owner_tx)
            .await
            .unwrap();
        let leaked_after_savepoint: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
            .fetch_one(&mut *owner_tx)
            .await
            .unwrap();
        assert_eq!(
            leaked_after_savepoint, 0,
            "rolling back a savepoint must revert transaction-local neha.cross_space_scan"
        );
        owner_tx.rollback().await.unwrap();

        // ④ Reinstalling policies/functions and grants is idempotent and keeps
        // the owner policy identities intact.
        async fn cross_space_oids(pool: &sqlx::PgPool) -> (Vec<(String, i64)>, Vec<(String, i64)>) {
            let policies: Vec<(String, i64)> = sqlx::query_as(
                "SELECT c.relname::text, p.oid::bigint \
                 FROM pg_catalog.pg_policy p \
                 JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() AND p.polname = $1 \
                 ORDER BY c.relname",
            )
            .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
            .fetch_all(pool)
            .await
            .unwrap();
            let functions: Vec<(String, i64)> = sqlx::query_as(
                "SELECT p.proname::text, p.oid::bigint \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = current_schema() \
                   AND p.proname = ANY($1) \
                 ORDER BY p.proname",
            )
            .bind(
                [
                    "neha_due_wakeups",
                    "neha_pending_worker_cleanups",
                    "neha_channel_poll_candidates",
                ]
                .as_slice(),
            )
            .fetch_all(pool)
            .await
            .unwrap();
            (policies, functions)
        }
        let (policy_before, function_before) = cross_space_oids(&owner).await;
        assert_eq!(policy_before.len(), 4);
        assert_eq!(function_before.len(), 3);
        let mut owner_conn = owner.acquire().await.unwrap();
        super::ensure_cross_space_scan(&mut owner_conn)
            .await
            .unwrap();
        super::ensure_cross_space_scan(&mut owner_conn)
            .await
            .unwrap();
        super::grant_runtime_role(&mut owner_conn).await.unwrap();
        super::grant_runtime_role(&mut owner_conn).await.unwrap();
        drop(owner_conn);
        let (policy_after, function_after) = cross_space_oids(&owner).await;
        assert_eq!(
            policy_before, policy_after,
            "idempotent reinstall must not recreate owner policies"
        );
        assert_eq!(
            function_before, function_after,
            "idempotent reinstall must keep function OIDs"
        );

        owner.close().await;
        runtime.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&mut superuser)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
            .execute(&mut superuser)
            .await
            .unwrap();
        superuser.close().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_cross_space_scan_reinstall_is_idempotent_and_skips_locked_policy_ddl() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let policies_before: Vec<(String, i64)> = sqlx::query_as(
            "SELECT c.relname::text, p.oid::bigint \
             FROM pg_catalog.pg_policy p \
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND p.polname = $1 \
             ORDER BY c.relname",
        )
        .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(policies_before.len(), 4);
        let functions_before: Vec<(String, i64)> = sqlx::query_as(
            "SELECT p.proname::text, p.oid::bigint \
             FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = current_schema() AND p.proname = ANY($1) \
             ORDER BY p.proname",
        )
        .bind(
            [
                "neha_due_wakeups",
                "neha_pending_worker_cleanups",
                "neha_channel_poll_candidates",
            ]
            .as_slice(),
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(functions_before.len(), 3);

        let mut lock = admin.begin().await.unwrap();
        sqlx::query(
            "LOCK TABLE channel_connections, space_leases, space_next_wakeups, \
                        space_worker_cleanups IN ACCESS SHARE MODE",
        )
        .execute(&mut *lock)
        .await
        .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::ensure_cross_space_scan(&mut connection),
        )
        .await
        .expect("an idempotent reinstall must not take locks that conflict with readers")
        .unwrap();
        drop(connection);
        lock.rollback().await.unwrap();

        let policies_after: Vec<(String, i64)> = sqlx::query_as(
            "SELECT c.relname::text, p.oid::bigint \
             FROM pg_catalog.pg_policy p \
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND p.polname = $1 \
             ORDER BY c.relname",
        )
        .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
        .fetch_all(&admin)
        .await
        .unwrap();
        let functions_after: Vec<(String, i64)> = sqlx::query_as(
            "SELECT p.proname::text, p.oid::bigint \
             FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = current_schema() AND p.proname = ANY($1) \
             ORDER BY p.proname",
        )
        .bind(
            [
                "neha_due_wakeups",
                "neha_pending_worker_cleanups",
                "neha_channel_poll_candidates",
            ]
            .as_slice(),
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(
            policies_before, policies_after,
            "matching owner policies are left in place"
        );
        assert_eq!(
            functions_before, functions_after,
            "function replacement keeps the installed function identities"
        );
        admin.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
