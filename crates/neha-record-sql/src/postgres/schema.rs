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
    CONFIG_ENTITIES_SOT_SCHEMA_VERSION, EVENT_RETENTION_SCHEMA_VERSION, RETIRED_V39_TABLES,
    SCHEMA_VERSION, SchemaError, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES,
    V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V54_TABLE_RENAMES,
    V56_TABLES, V58_TABLES,
};

pub use super::v54_rename::{
    backfill_v54_renamed_tables, drop_v54_mirror_functions_for_contract,
    drop_v54_mirror_triggers_for_contract, finalize_v54_expand_mirror, v54_schema_present,
};

/// Canonical PostgreSQL `to_regprocedure` signatures of the owner-owned
/// `SECURITY DEFINER` functions that guard all `events` deletions.
pub const EVENT_DELETE_GUARD_SIGNATURES: [&str; 3] = [
    "neha_purge_space_events(uuid)",
    "neha_purge_space_events_batch(uuid,integer)",
    "neha_prune_space_events(uuid,bigint,integer)",
];

/// Oldest Space schema version accepted by this build for online startup and
/// rolling `--expand`/`--contract`.
///
/// Schema 53 retires `space_entities` and deletes the v50/v51/v52 dual-write
/// and failover-reconcile bridges; un-contracted pre-52 databases must finish
/// contracting to `52/52` before upgrading to schema 53. Once
/// `SCHEMA_VERSION >= 54`, the normal N-2 window resumes automatically.
pub const OLDEST_SUPPORTED_SPACE_VERSION: i64 =
    if SCHEMA_VERSION - 2 < CONFIG_ENTITIES_SOT_SCHEMA_VERSION {
        CONFIG_ENTITIES_SOT_SCHEMA_VERSION
    } else {
        SCHEMA_VERSION - 2
    };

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

/// The live core tables an issued PostgreSQL baseline already contains
/// (excluding the transitional `space_snapshots` table and the 7 Space-local
/// identity tables retired by schema 39 contract).
pub const BASELINE_V36_TABLES: &[&str] = &BASELINE_V36_TABLE_NAMES;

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

/// The additive schema 38 auxiliary and `file_scopes` tables, also used by
/// `--expand` when no pre-contract `proj_*` bridge is active.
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

/// The additive schema 40 Hosted Compute usage ledger, also used by `--expand`.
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

/// The additive schema 42 external channel tables, also used by `--expand`.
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

/// The additive schema 44 background-process metadata, also used by `--expand`.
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

/// The additive schema 45 Workspace archive ledger, also used by `--expand`.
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

/// The additive schema 50 canonical tables (`memories`, `vault_requests`,
/// `vault_uses`) and their indexes, also used by `--expand`.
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

/// The additive schema 51 canonical core runtime entity tables (`bots`,
/// `computers`, `computer_grants`, `chats`, `groups`, `group_members`,
/// `boards`, `board_grants`, `standing_works`) and their indexes, also used by
/// `--expand`.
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

/// The additive schema 52 canonical Batch 2 entity tables (promoting all
/// remaining 31 entity kinds out of `space_entities`) and their indexes, also
/// used by `--expand`.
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

const V38_RUN_SEQ_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS runs_seq_desc ON runs(space_id, seq DESC)";

const V38_SUBAGENT_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_history ON runs(space_id, subagent, chat_id, bot_id, acting_id, seq DESC)";

const V38_RUN_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_history ON runs(space_id, acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')";

const V38_SUBAGENT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_thread ON runs(space_id, chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL";

const V38_STANDING_BASELINE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_baseline ON runs(space_id, standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')";

const V38_TASK_READY_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_group_ready ON tasks(space_id, group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL";

const V38_ACTIVE_BOT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot ON runs(space_id, bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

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

/// Authoritative catalog of all 53 B-tree secondary indexes across the 14
/// canonical tables renamed in schema 54 (including the 3 Bot/handoff/FileScope
/// indexes added in schema 57). Built non-blockingly with
/// `CREATE INDEX CONCURRENTLY` during `--expand` Phase 3 after backfill, and
/// required `indisvalid = true` before `--contract` may drop `proj_*` or
/// complete rollout.
const CLEAN_TABLE_BTREE_INDEXES: [CleanIndexSpec; 53] = [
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
];

/// All 3 `pg_trgm` GIN search indexes on the schema 54 renamed tables.
const CLEAN_TABLE_TRGM_INDEXES: [(&str, &str, &str); 3] = [
    ("messages_text_trgm", "messages", "text_folded"),
    ("files_name_trgm", "files", "name_folded"),
    ("file_scopes_name_trgm", "file_scopes", "name_folded"),
];

const V54_CLEAN_INDEX_COUNT: usize =
    CLEAN_TABLE_BTREE_INDEXES.len() + CLEAN_TABLE_TRGM_INDEXES.len();

const fn clean_table_index_names() -> [&'static str; V54_CLEAN_INDEX_COUNT] {
    let mut names = [""; V54_CLEAN_INDEX_COUNT];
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

const V54_CLEAN_INDEX_NAMES: [&str; V54_CLEAN_INDEX_COUNT] = clean_table_index_names();

const CONCURRENT_SPACE_INDEX_COUNT: usize = V54_CLEAN_INDEX_COUNT + 2;

const fn concurrent_space_index_names() -> [&'static str; CONCURRENT_SPACE_INDEX_COUNT] {
    let mut names = [""; CONCURRENT_SPACE_INDEX_COUNT];
    let mut i = 0;
    while i < V54_CLEAN_INDEX_COUNT {
        names[i] = V54_CLEAN_INDEX_NAMES[i];
        i += 1;
    }
    names[V54_CLEAN_INDEX_COUNT] = "events_at";
    names[V54_CLEAN_INDEX_COUNT + 1] = "commands_created_at";
    names
}

const CONCURRENT_SPACE_INDEX_NAMES: [&str; CONCURRENT_SPACE_INDEX_COUNT] =
    concurrent_space_index_names();

/// Additive columns applied to an already expanded schema 37 database.
const V37_RUN_COLUMN_SCHEMA: [(&str, &str); 7] = [
    ("subagent", "TEXT"),
    ("subagent_title", "TEXT"),
    ("subagent_parent", "TEXT"),
    ("input", "TEXT"),
    ("result", "TEXT"),
    ("delivered", "INTEGER NOT NULL DEFAULT 0"),
    // The durable taint flag a finished Run carries. A Run that ended before
    // the column existed keeps NULL, and a reader treats that end as tainted.
    ("tainted", "INTEGER"),
];

/// Additive Watcher identity columns kept in the expanded v38 contract.
const V38_RUN_BASELINE_COLUMN_SCHEMA: [(&str, &str); 4] = [
    ("standing_command", "TEXT"),
    ("standing_interval", "BIGINT"),
    ("standing_generation", "BIGINT"),
    ("standing_manual", "INTEGER NOT NULL DEFAULT 0"),
];

static FRESH_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(24 * 1024);
    let mut push = |statement: &str| {
        sql.push_str(statement);
        sql.push_str(";\n");
    };
    for statement in SPACE_SCHEMA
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
    {
        push(statement);
    }
    for statement in [
        V37_EVENT_INDEX,
        V37_SEARCH_INDEX,
        V38_TASK_READY_INDEX,
        V38_RUN_SEQ_INDEX,
        V38_SUBAGENT_HISTORY_INDEX,
        V38_RUN_HISTORY_INDEX,
        V38_SUBAGENT_THREAD_INDEX,
        V38_STANDING_BASELINE_INDEX,
        V38_ACTIVE_BOT_INDEX,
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
    ] {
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

static V37_STATIC_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(16 * 1024);
    for statement in V37_SCHEMA {
        sql.push_str(statement);
        sql.push_str(";\n");
    }
    for (column, definition) in V37_RUN_COLUMN_SCHEMA {
        sql.push_str(&format!(
            "ALTER TABLE runs ADD COLUMN IF NOT EXISTS {column} {definition};\n"
        ));
    }
    // A Run may name the Computer each action ran on. Rows written before the
    // column existed keep NULL, and a reader falls back to the Run's Computer.
    sql.push_str("ALTER TABLE run_actions ADD COLUMN IF NOT EXISTS computer_id TEXT;\n");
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

async fn ensure_search_extensions_in_tx(
    connection: &mut PgConnection,
) -> Result<SearchExtensionSchemas, SchemaError> {
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    if let (Some(pg_trgm), Some(btree_gin)) = (pg_trgm, btree_gin) {
        return Ok(SearchExtensionSchemas { pg_trgm, btree_gin });
    }
    // Serialize database-wide `CREATE EXTENSION` calls across parallel test
    // schemas and concurrent Pod startups so PostgreSQL's `pg_extension`
    // unique catalog index never races.
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_008)")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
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
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    Ok(SearchExtensionSchemas {
        pg_trgm: pg_trgm.ok_or_else(|| {
            SchemaError::Database("pg_trgm extension not present after install".to_owned())
        })?,
        btree_gin: btree_gin.ok_or_else(|| {
            SchemaError::Database("btree_gin extension not present after install".to_owned())
        })?,
    })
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

/// Verifies that all 56 indexes (53 B-tree + 3 `pg_trgm` GIN) on the 14
/// canonical schema 54 renamed tables (including the 3 schema 57 lookup
/// indexes) exist in `current_schema()` and have `indisvalid = true`. Required
/// by `--contract` before dropping `proj_*` or completing rollout.
pub async fn v54_clean_indexes_valid(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&V54_CLEAN_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == V54_CLEAN_INDEX_NAMES.len() as i64)
}

async fn all_concurrent_space_indexes_valid(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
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
    Ok(valid_count == CONCURRENT_SPACE_INDEX_NAMES.len() as i64)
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

/// Ensures all 58 concurrent Space indexes (all 53 B-tree + 3 `pg_trgm` GIN
/// indexes on the 14 canonical schema 54 tables, plus `events_at` and
/// `commands_created_at`) non-blockingly using `CREATE INDEX CONCURRENTLY`.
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
    // queries instead of three round-trips per index across all 55 specs.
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
            (Some(pg_trgm), Some(btree_gin)) => SearchExtensionSchemas { pg_trgm, btree_gin },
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
        for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
            let ddl = trgm_index_ddl(true, index_name, table, col, &ext);
            catalog
                .ensure(connection, index_name, table, &["space_id", col], &ddl)
                .await?;
        }
    }
    Ok(())
}

/// Drops retired Space indexes non-blockingly using `DROP INDEX CONCURRENTLY`
/// scoped explicitly to `current_schema()` so `search_path` fallthrough never
/// drops an index in `public` or another schema.
pub async fn drop_retired_concurrent_space_indexes(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    for index_name in ["events_command", "proj_runs_standing_seq"] {
        let drop_sql = format!("DROP INDEX CONCURRENTLY IF EXISTS {quoted_schema}.{index_name}");
        sqlx::query(sqlx::AssertSqlSafe(drop_sql))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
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
    for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
        let ddl = trgm_index_ddl(false, index_name, table, col, &ext);
        sqlx::query(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Installs the event-delete guard, migration reader, runtime/gateway grants,
/// and immediate event ACL finalization for a fresh schema inside an owner
/// transaction.
pub async fn finalize_fresh_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    grant_runtime_role(connection).await?;
    // A fresh baseline has no N-1 Pod to keep compatible; make its event
    // log append-only immediately.
    finalize_event_delete_guard(connection, false).await?;
    Ok(())
}

/// Verifies that an existing pre-current Space baseline already has its
/// required rollout objects before owner startup converges it.
pub async fn verify_existing_space_objects_in_tx(
    connection: &mut PgConnection,
    space: i64,
) -> Result<(), SchemaError> {
    if !space_tables_present(connection).await? {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                format!("the PostgreSQL schema {space} baseline is incomplete").into(),
            )
            .to_string(),
        ));
    }
    if !v37_tables_present(connection).await?
        || !v38_tables_present(connection).await?
        || !v40_tables_present(connection).await?
        || !v42_tables_present(connection).await?
        || !v44_tables_present(connection).await?
        || !v45_tables_present(connection).await?
        || !v46_schema_present(connection).await?
        || !v48_schema_present(connection).await?
        || !v49_schema_present(connection).await?
        || !v50_schema_present(connection).await?
        || !v51_schema_present(connection).await?
        || !v52_schema_present(connection).await?
        || !v54_schema_present(connection).await?
        || !v55_schema_present(connection).await?
        || !v56_schema_present(connection).await?
        || !v57_schema_present(connection).await?
        || !v58_schema_present(connection).await?
    {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "the PostgreSQL schema has no schema 37, 38, 40, 42, 44, 45, 46, 48, 49, 50, 51, 52, 54, 55, 56, 57, or 58 objects; run migrate-schema --expand before startup"
                .into(),
        ).to_string()));
    }
    Ok(())
}

/// Applies idempotent Space-side object upgrades and security policies inside
/// an existing owner transaction without changing `neha_schema.version`.
pub async fn upgrade_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::query(CREATE_SPACE_MASTER_KEYS)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_cluster_schema(connection).await?;
    ensure_v37_schema(connection).await?;
    ensure_v38_schema(connection).await?;
    ensure_v40_schema(connection).await?;
    ensure_v42_schema(connection).await?;
    ensure_v44_schema(connection).await?;
    ensure_v45_schema(connection).await?;
    ensure_v48_schema(connection).await?;
    ensure_v49_schema(connection).await?;
    ensure_v50_schema(connection).await?;
    ensure_v51_schema(connection).await?;
    Box::pin(ensure_v52_schema(connection)).await?;
    Box::pin(ensure_v55_schema(connection)).await?;
    ensure_v56_schema(connection).await?;
    Box::pin(ensure_v57_schema(connection)).await?;
    ensure_v58_schema(connection).await?;
    ensure_event_delete_guard_for_gate(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    Ok(())
}

/// Runs the Space-side expand steps inside an owner transaction.
///
/// When any legacy `proj_*` table still exists (rolling upgrade from schema
/// 52/53 to 54), Phase 1 creates the 14 clean tables with primary keys only
/// (deferring all 53 secondary indexes to autocommit `CREATE INDEX CONCURRENTLY`
/// in Phase 3 after Phase 2 backfill) and installs forward mirror triggers plus
/// the temporary `_neha_v54_delete_log` capture triggers.
pub async fn expand_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let v54_bridge_active = !existing_tables(connection, &super::v54_rename::V54_LEGACY_TABLES)
        .await?
        .is_empty();
    ensure_cluster_schema(connection).await?;
    if v54_bridge_active {
        for statement in V37_TABLE_STATEMENTS
            .iter()
            .copied()
            .chain(std::iter::once(V38_FILE_SCOPES_TABLE))
        {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        ensure_v37_event_index(connection).await?;
        for statement in V38_AUX_SCHEMA {
            sqlx::query(*statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    } else {
        ensure_v37_schema(connection).await?;
        ensure_v38_schema(connection).await?;
    }
    ensure_v40_schema(connection).await?;
    ensure_v42_schema(connection).await?;
    ensure_v44_schema(connection).await?;
    ensure_v45_schema(connection).await?;
    ensure_v48_schema(connection).await?;
    ensure_v49_schema(connection).await?;
    ensure_v50_schema(connection).await?;
    ensure_v51_schema(connection).await?;
    Box::pin(ensure_v52_schema(connection)).await?;
    Box::pin(ensure_v55_schema(connection)).await?;
    ensure_v56_schema(connection).await?;
    Box::pin(ensure_v57_schema(connection)).await?;
    ensure_v58_schema(connection).await?;
    ensure_event_delete_guard_for_gate(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    grant_runtime_role(connection).await?;
    if v54_bridge_active {
        super::v54_rename::install_v54_expand_forward_bridge_in_tx(connection).await?;
    }
    Ok(())
}

/// Converges all Space-side tables, indexes, version metadata, and RLS policies
/// inside an existing owner transaction.
pub async fn converge_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    for statement in SPACE_SCHEMA.iter().chain(V37_SCHEMA) {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    ensure_v37_event_index(connection).await?;
    ensure_v37_search_index(connection).await?;
    ensure_v38_schema(connection).await?;
    ensure_v40_schema(connection).await?;
    ensure_v42_schema(connection).await?;
    ensure_v44_schema(connection).await?;
    ensure_v45_schema(connection).await?;
    ensure_v48_schema(connection).await?;
    ensure_v49_schema(connection).await?;
    ensure_v50_schema(connection).await?;
    ensure_v51_schema(connection).await?;
    Box::pin(ensure_v52_schema(connection)).await?;
    Box::pin(ensure_v55_schema(connection)).await?;
    ensure_v56_schema(connection).await?;
    Box::pin(ensure_v57_schema(connection)).await?;
    ensure_v58_schema(connection).await?;
    ensure_cluster_schema(connection).await?;
    ensure_event_delete_guard_for_gate(connection).await?;
    check_version(connection, "neha_schema", SCHEMA_VERSION).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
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

/// Creates the additive schema 37 objects without changing either baseline.
pub async fn ensure_v37_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(V37_STATIC_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_v37_event_index(connection).await?;
    ensure_v37_search_index(connection).await?;
    Ok(())
}

/// Creates the additive schema 38 auxiliary tables without changing baselines.
pub async fn ensure_v38_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let file_scopes_present = table_exists(connection, "file_scopes").await?
        || table_exists(connection, "proj_file_scopes").await?;
    for statement in V38_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    // The Automation attribution is an additive column: a baseline created
    // before it gains it in place, and an N-1 reader names its own explicit
    // column list, so neither needs a baseline version change.
    if table_exists(connection, "messages").await? {
        sqlx::query("ALTER TABLE messages ADD COLUMN IF NOT EXISTS automation_json TEXT")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if !file_scopes_present {
        // A projection marker signed before `file_scopes` existed cannot
        // certify its rows. Clear only markers that already claim a manifest
        // promising it; an older marker belongs to a live older writer, which
        // must keep appending until the new build takes the Space over and
        // rebuilds it from seq0.
        reset_stale_manifest_markers(connection).await?;
    }
    ensure_v38_task_index(connection).await?;
    if column_exists(connection, "runs", "seq").await? {
        sqlx::query(V38_RUN_SEQ_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if existing_column_count(
        connection,
        "runs",
        &["subagent", "chat_id", "bot_id", "acting_id", "seq"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_SUBAGENT_HISTORY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if existing_column_count(
        connection,
        "runs",
        &["acting_id", "subagent", "started_seq", "seq", "status"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_RUN_HISTORY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if existing_column_count(
        connection,
        "runs",
        &[
            "chat_id",
            "thread_id",
            "bot_id",
            "acting_id",
            "subagent",
            "seq",
        ],
    )
    .await?
        == 6
    {
        sqlx::query(V38_SUBAGENT_THREAD_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    ensure_v38_columns(connection).await?;
    if existing_column_count(
        connection,
        "runs",
        &["bot_id", "seq", "subagent", "delivered", "status"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_ACTIVE_BOT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        sqlx::query(V38_PENDING_DELIVERY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        sqlx::query(V38_ACTIVE_SUBAGENT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if existing_column_count(
        connection,
        "runs",
        &[
            "origin",
            "status",
            "standing_work_id",
            "standing_scheduled_at",
            "quiet",
            "seq",
        ],
    )
    .await?
        == 6
    {
        sqlx::query(V38_STANDING_ACTIVE_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        sqlx::query(V38_STANDING_QUIET_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    ensure_v38_standing_history_column(connection).await?;
    Ok(())
}

/// Creates the additive schema 40 Hosted Compute usage ledger without changing
/// either baseline.
///
/// The ledger extends the schema 38 Model billing tables, so a database that
/// has not reached schema 38 is left for the normal expand path instead of
/// being given a half-installed billing schema.
pub async fn ensure_v40_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "usage_records").await? {
        return Ok(());
    }
    for statement in V40_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    // An unshipped draft of schema 40 created these columns as `INTEGER`.
    // Widening them is idempotent and keeps a database expanded by that draft
    // from silently clamping the immutable amounts once this build writes i64.
    //
    // Probe the type first: a bare `ALTER ... TYPE` takes an ACCESS EXCLUSIVE
    // lock even when the column is already BIGINT, which would stall every
    // rolling restart of an already-widened database.
    for column in [
        "slice_index",
        "duration_seconds",
        "rate_micro_usd_per_hour",
        "cost_micro_usd",
    ] {
        let data_type: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.format_type(a.atttypid, a.atttypmod) \
             FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'compute_usage_records' \
               AND c.relkind IN ('r', 'p', 'v', 'f') \
               AND a.attname = $1 \
               AND a.attnum > 0 \
               AND NOT a.attisdropped \
               AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                    OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
        )
        .bind(column)
        .fetch_optional(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if data_type
            .as_deref()
            .is_none_or(|data_type| data_type == "bigint")
        {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE compute_usage_records ALTER COLUMN {column} TYPE BIGINT"
        )))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 42 external channel tables without changing
/// either baseline.
///
/// The channel tables extend a database that already reached the schema 40
/// Hosted Compute ledger, so a database that has not reached schema 40 is left
/// for the normal expand path instead of being given a half-installed channel
/// schema.
pub(super) async fn ensure_v42_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "compute_usage_records").await? {
        return Ok(());
    }
    for statement in V42_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 44 background-process table without changing
/// either baseline.
///
/// The table extends a database that already reached the schema 42 external
/// channel tables, so a database that has not reached schema 42 is left for the
/// normal expand path instead of being given a half-installed schema 44.
pub(super) async fn ensure_v44_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "channel_connections").await? {
        return Ok(());
    }
    for statement in V44_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 45 Workspace archive ledger without changing
/// either baseline.
///
/// The table extends a database that already reached the schema 44
/// background-process table, so a database that has not reached schema 44 is
/// left for the normal expand path instead of being given a half-installed
/// schema 45.
pub(super) async fn ensure_v45_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "background_processes").await? {
        return Ok(());
    }
    for statement in V45_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds `commands.created_at BIGINT NOT NULL DEFAULT 0` in place during
/// expand/upgrade (metadata-only on PostgreSQL 11+, non-blocking). The
/// `commands_created_at` index is built non-blockingly outside the transaction
/// by [`ensure_concurrent_space_indexes`].
pub(super) async fn ensure_v48_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "commands").await? {
        return Ok(());
    }
    sqlx::query(
        "ALTER TABLE commands ADD COLUMN IF NOT EXISTS created_at BIGINT NOT NULL DEFAULT 0",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Adds `run_actions.screenshot_generation BIGINT` and `messages.bot_id TEXT`
/// in place during expand/upgrade (nullable metadata-only additions on
/// PostgreSQL 11+, non-blocking). Historical `messages.bot_id` rows are
/// backfilled in bounded autocommit batches by [`backfill_message_bot_ids`].
pub(super) async fn ensure_v49_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if table_exists(connection, "run_actions").await?
        && !column_exists(connection, "run_actions", "screenshot_generation").await?
    {
        sqlx::query(
            "ALTER TABLE run_actions ADD COLUMN IF NOT EXISTS screenshot_generation BIGINT",
        )
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    if table_exists(connection, "messages").await?
        && !column_exists(connection, "messages", "bot_id").await?
    {
        sqlx::query("ALTER TABLE messages ADD COLUMN IF NOT EXISTS bot_id TEXT")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 50 canonical tables (`memories`,
/// `vault_requests`, `vault_uses`) and their indexes without changing either
/// baseline. The 3 `tasks` indexes are built non-blockingly outside the
/// transaction by [`ensure_concurrent_space_indexes`].
pub(super) async fn ensure_v50_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V50_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 51 canonical core runtime entity tables (`bots`,
/// `computers`, `computer_grants`, `chats`, `groups`, `group_members`,
/// `boards`, `board_grants`, `standing_works`) and their indexes without
/// changing either baseline.
pub(super) async fn ensure_v51_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V51_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the 18 additive schema 52 canonical Batch 2 entity tables and adds
/// `call_index`, `answer_app_context_seq`, and `answer_app_context_json` to
/// `questions` without changing either baseline.
pub(super) async fn ensure_v52_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if table_exists(connection, "questions").await? {
        for (column, statement) in [
            (
                "call_index",
                "ALTER TABLE questions ADD COLUMN IF NOT EXISTS call_index INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "answer_app_context_seq",
                "ALTER TABLE questions ADD COLUMN IF NOT EXISTS answer_app_context_seq BIGINT",
            ),
            (
                "answer_app_context_json",
                "ALTER TABLE questions ADD COLUMN IF NOT EXISTS answer_app_context_json TEXT",
            ),
        ] {
            if !column_exists(connection, "questions", column).await? {
                sqlx::query(statement)
                    .execute(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
            }
        }
    }
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V52_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds `messages.files_json` to an existing schema without changing the
/// baseline. The column is nullable so N-1 schema 54 readers keep working.
pub(super) async fn ensure_v55_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "messages").await? {
        return Ok(());
    }
    sqlx::query("ALTER TABLE messages ADD COLUMN IF NOT EXISTS files_json TEXT")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the additive schema 56 `page_public_links` projection without
/// changing the baseline.
///
/// The table belongs to Pages, so a database that has not reached the schema 37
/// `pages` table is left for the normal expand path instead of being given a
/// half-installed projection.
pub(super) async fn ensure_v56_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "pages").await? {
        return Ok(());
    }
    for statement in V56_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds `runs.finished_at` to an existing schema without changing the
/// baseline. The column is nullable so N-1 schema 56 readers keep working, and
/// existing terminal Runs are backfilled in bounded autocommit batches by
/// [`backfill_run_finished_at`].
pub(super) async fn ensure_v57_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    sqlx::query("ALTER TABLE runs ADD COLUMN IF NOT EXISTS finished_at BIGINT")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

const BACKFILL_BATCH_SIZE: u64 = 5_000;

/// Enumerates every Space present in `space_cursors` under `FORCE ROW LEVEL
/// SECURITY` without holding an `ACCESS EXCLUSIVE` policy lock when the owner
/// already bypasses RLS.
async fn list_cursor_spaces(connection: &mut PgConnection) -> Result<Vec<uuid::Uuid>, SchemaError> {
    let bypasses_rls: bool = sqlx::query_scalar(
        "SELECT COALESCE(bool_or(rolsuper OR rolbypassrls), false) \
         FROM pg_catalog.pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if bypasses_rls {
        sqlx::query_scalar("SELECT space_id FROM space_cursors ORDER BY space_id ASC")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)
    } else {
        let mut tx = connection
            .begin()
            .await
            .map_err(crate::schema::schema_database)?;
        let owner: String = sqlx::query_scalar("SELECT current_user")
            .fetch_one(&mut *tx)
            .await
            .map_err(crate::schema::schema_database)?;
        let owner = quote_pg_identifier(&owner);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE POLICY neha_backfill_space_list ON space_cursors FOR SELECT TO {owner} USING (true)"
        )))
        .execute(&mut *tx)
        .await
        .map_err(crate::schema::schema_database)?;
        let rows: Vec<uuid::Uuid> =
            sqlx::query_scalar("SELECT space_id FROM space_cursors ORDER BY space_id ASC")
                .fetch_all(&mut *tx)
                .await
                .map_err(crate::schema::schema_database)?;
        tx.rollback()
            .await
            .map_err(crate::schema::schema_database)?;
        Ok(rows)
    }
}

/// Backfills `messages.bot_id` from `author` JSON in bounded 5,000-row
/// per-Space transactions under `FORCE ROW LEVEL SECURITY`.
///
/// Safe to re-run idempotently during both `migrate-schema --expand` (bulk
/// historical backfill) and `migrate-schema --contract` (final delta catch-up
/// after N-1 pods have drained and before `min_reader_version` advances).
pub async fn backfill_message_bot_ids(connection: &mut PgConnection) -> Result<u64, SchemaError> {
    if !table_exists(connection, "space_cursors").await?
        || !table_exists(connection, "messages").await?
        || !column_exists(connection, "messages", "bot_id").await?
    {
        return Ok(0);
    }
    let spaces = list_cursor_spaces(connection).await?;
    let mut total_updated = 0_u64;
    for space_id in spaces {
        let mut cursor: Option<String> = None;
        loop {
            let mut tx = connection
                .begin()
                .await
                .map_err(crate::schema::schema_database)?;
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(crate::schema::schema_database)?;
            // Keyset-paginate linearly over PK `(space_id, message_id)` and
            // join the UPDATE by PK rather than `ctid`: User messages are
            // scanned at most once (O(N)), and concurrent live updates cannot
            // cause EPQ skips or early loop termination.
            let (scanned, last_id, updated): (i64, Option<String>, i64) = sqlx::query_as(
                "WITH page AS ( \
                     SELECT message_id \
                     FROM messages \
                     WHERE space_id = $1 \
                       AND ($2::text IS NULL OR message_id > $2) \
                     ORDER BY message_id ASC \
                     LIMIT $3 \
                 ), \
                 updated AS ( \
                     UPDATE messages m \
                     SET bot_id = (m.author::jsonb) ->> 'id' \
                     FROM page p \
                     WHERE m.space_id = $1 \
                       AND m.message_id = p.message_id \
                       AND m.bot_id IS NULL \
                       AND ( \
                           CASE WHEN pg_input_is_valid(m.author, 'jsonb') \
                           THEN (m.author::jsonb) ->> 'kind' = 'bot' \
                             AND NULLIF((m.author::jsonb) ->> 'id', '') IS NOT NULL \
                           ELSE false END \
                       ) \
                     RETURNING 1 \
                 ) \
                 SELECT \
                     (SELECT COUNT(*) FROM page) AS scanned, \
                     (SELECT MAX(message_id) FROM page) AS last_id, \
                     (SELECT COUNT(*) FROM updated) AS updated_count",
            )
            .bind(space_id)
            .bind(cursor.as_deref())
            .bind(BACKFILL_BATCH_SIZE as i64)
            .fetch_one(&mut *tx)
            .await
            .map_err(crate::schema::schema_database)?;
            tx.commit().await.map_err(crate::schema::schema_database)?;
            total_updated = total_updated.saturating_add(u64::try_from(updated).unwrap_or(0));
            let Some(next_cursor) = last_id else {
                break;
            };
            cursor = Some(next_cursor);
            if u64::try_from(scanned).unwrap_or(0) < BACKFILL_BATCH_SIZE {
                break;
            }
        }
    }
    Ok(total_updated)
}

/// Backfills `runs.finished_at` from unpruned `events` rows in bounded
/// 5,000-row per-Space transactions under `FORCE ROW LEVEL SECURITY`.
///
/// Keyset-paginates strictly monotonically over PK `(space_id, run_id)` so
/// terminal Runs whose finish event was already pruned (`floor_seq > 0`) are
/// skipped cleanly without stalling, and checks `e.seq = r.usage_seq` inside
/// the `UPDATE` so concurrent live Run transitions can never record a stale
/// timestamp. Safe to re-run during both `--expand` and `--contract`.
pub async fn backfill_run_finished_at(connection: &mut PgConnection) -> Result<u64, SchemaError> {
    if !table_exists(connection, "space_cursors").await?
        || !table_exists(connection, "runs").await?
        || !table_exists(connection, "events").await?
        || !column_exists(connection, "runs", "finished_at").await?
    {
        return Ok(0);
    }
    let spaces = list_cursor_spaces(connection).await?;
    let mut total_updated = 0_u64;
    for space_id in spaces {
        let mut cursor: Option<String> = None;
        loop {
            let mut tx = connection
                .begin()
                .await
                .map_err(crate::schema::schema_database)?;
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(crate::schema::schema_database)?;
            let (scanned, last_id, updated): (i64, Option<String>, i64) = sqlx::query_as(
                "WITH page AS ( \
                     SELECT run_id, usage_seq \
                     FROM runs \
                     WHERE space_id = $1 \
                       AND ($2::text IS NULL OR run_id > $2) \
                     ORDER BY run_id ASC \
                     LIMIT $3 \
                 ), \
                 updated AS ( \
                     UPDATE runs r \
                     SET finished_at = e.at \
                     FROM page p \
                     JOIN events e ON e.space_id = $1 AND e.seq = p.usage_seq \
                     WHERE r.space_id = $1 \
                       AND r.run_id = p.run_id \
                       AND e.seq = r.usage_seq \
                       AND r.status IN ('succeeded', 'failed', 'cancelled') \
                       AND r.finished_at IS NULL \
                     RETURNING 1 \
                 ) \
                 SELECT \
                     (SELECT COUNT(*) FROM page) AS scanned, \
                     (SELECT MAX(run_id) FROM page) AS last_id, \
                     (SELECT COUNT(*) FROM updated) AS updated_count",
            )
            .bind(space_id)
            .bind(cursor.as_deref())
            .bind(BACKFILL_BATCH_SIZE as i64)
            .fetch_one(&mut *tx)
            .await
            .map_err(crate::schema::schema_database)?;
            tx.commit().await.map_err(crate::schema::schema_database)?;
            total_updated = total_updated.saturating_add(u64::try_from(updated).unwrap_or(0));
            let Some(next_cursor) = last_id else {
                break;
            };
            cursor = Some(next_cursor);
            if u64::try_from(scanned).unwrap_or(0) < BACKFILL_BATCH_SIZE {
                break;
            }
        }
    }
    Ok(total_updated)
}

/// Drops the projection marker of each Space that signed a manifest which
/// promised an additive projection table before that table existed.
///
/// A marker reset answers a schema-level question, but `meta` is scoped to one
/// Space. A temporary permissive policy for the owner role lets this one
/// statement see every row without disabling forced RLS or touching any other
/// role. It covers `SELECT` as well, because deleting a row under row-level
/// security also needs a policy that can see it. The policy is dropped before
/// the enclosing transaction commits. Version 2 markers are left untouched so
/// a still-running older writer can append; the new writer rebuilds from seq0
/// when it sees them.
async fn reset_stale_manifest_markers(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "meta").await? {
        return Ok(());
    }
    let owner: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let owner = quote_pg_identifier(&owner);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE POLICY neha_projection_marker_reset ON meta FOR ALL TO {owner} \
         USING (true) WITH CHECK (true)"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let current: u16 = crate::projection::HOT_STATE_MANIFEST_VERSION
        .parse()
        .expect("the projection manifest version is a number");
    // Manifest 3 promised the File-scope table; manifests 3 through the current
    // one cannot certify a database where `file_scopes` was just created.
    let stale: Vec<String> = (3..=current)
        .map(|version| format!("'{version}'"))
        .collect();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM meta AS marker WHERE marker.key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version') \
         AND EXISTS (SELECT 1 FROM meta AS signed \
                     WHERE signed.space_id = marker.space_id \
                       AND signed.key = 'hot_state_manifest_version' \
                       AND signed.value IN ({}))",
        stale.join(", ")
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    sqlx::query("DROP POLICY neha_projection_marker_reset ON meta")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Adds Standing Work history order without advancing either schema baseline.
async fn ensure_v38_standing_history_column(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if table_exists(connection, "standing_firings").await? {
        sqlx::query("ALTER TABLE standing_firings ADD COLUMN IF NOT EXISTS seq BIGINT")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the ready Task index once an expanded legacy table has its columns.
async fn ensure_v38_task_index(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if existing_column_count(
        connection,
        "tasks",
        &["group_id", "task_id", "state", "active_run_id"],
    )
    .await?
        == 4
    {
        sqlx::query(V38_TASK_READY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds Watcher baseline identity without advancing either schema baseline.
async fn ensure_v38_columns(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    let mut alters = String::new();
    for (column, definition) in V38_RUN_BASELINE_COLUMN_SCHEMA {
        alters.push_str(&format!(
            "ALTER TABLE runs ADD COLUMN IF NOT EXISTS {column} {definition};\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(alters))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if existing_column_count(
        connection,
        "runs",
        &[
            "standing_work_id",
            "standing_scheduled_at",
            "seq",
            "quiet",
            "status",
        ],
    )
    .await?
        == 5
    {
        sqlx::query(V38_STANDING_BASELINE_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the plugin-history index only after the events table has its `kind`
/// column. Legacy baseline replacement can temporarily present the older
/// shape; the next normal open finishes this additive index.
async fn ensure_v37_event_index(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if column_exists(connection, "events", "kind").await? {
        sqlx::query(V37_EVENT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the partial File-carrier index only after `messages` has all of its
/// lookup columns. An earlier full index is replaced on convergence.
async fn ensure_v37_search_index(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if existing_column_count(connection, "messages", &["chat_id", "file_id", "seq"]).await? == 3 {
        let definition: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.pg_get_indexdef(c.oid) \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'messages_chat_file_seq' \
               AND c.relkind IN ('i', 'I')",
        )
        .fetch_optional(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if definition.is_some_and(|sql| !sql.to_ascii_uppercase().contains("FILE_ID IS NOT NULL")) {
            sqlx::query("DROP INDEX messages_chat_file_seq")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        sqlx::query(V37_SEARCH_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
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
    current_schema: &str,
    role: Option<&str>,
) -> Result<(), SchemaError> {
    let mut tables = vec!["neha_schema"];
    if table_exists(connection, "host_schema").await? {
        tables.push("host_schema");
    }
    let quoted_role = role.map(quote_pg_identifier);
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
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_prune_space_events(UUID, BIGINT, INT) TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    revoke_schema_version_table_mutation(connection, &current_schema, Some(&role)).await?;
    super::v54_rename::revoke_v54_internal_privileges(connection).await?;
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
    revoke_schema_version_table_mutation(connection, &current_schema, role.as_deref()).await?;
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
    ensure_event_delete_guard_with_resume(connection, false).await
}

/// Installs the event-delete guard appropriate for the database's active
/// `neha_schema.min_reader_version`:
/// - While `min_reader_version < RUN_FINISHED_AT_SCHEMA_VERSION` (an expanded
///   pre-contract rollout where N-1 schema 56 `migrate-db` tools may still
///   run), keeps the temporary `neha.migration_resume = 'events'` bypass.
/// - Once `min_reader_version >= RUN_FINISHED_AT_SCHEMA_VERSION` (fresh or
///   contracted schema 57+), installs the strict `draining`-only guard so an
///   idempotent re-`--expand` or startup convergence never re-opens the GUC
///   bypass.
pub async fn ensure_event_delete_guard_for_gate(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let allow_migration_resume = if table_exists(connection, "neha_schema").await?
        && column_exists(connection, "neha_schema", "min_reader_version").await?
    {
        let min_reader: Option<i64> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema LIMIT 1")
                .fetch_optional(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?
                .flatten();
        min_reader.is_some_and(|version| version < crate::schema::RUN_FINISHED_AT_SCHEMA_VERSION)
    } else {
        false
    };
    ensure_event_delete_guard_with_resume(connection, allow_migration_resume).await
}

async fn ensure_event_delete_guard_with_resume(
    connection: &mut PgConnection,
    allow_migration_resume: bool,
) -> Result<(), SchemaError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = quote_pg_identifier(&schema);
    let purge_guard_check = if allow_migration_resume {
        "IF NOT draining \
            AND current_setting('neha.migration_resume', true) IS DISTINCT FROM 'events' THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events: the Space is not draining and no migration resume scope is set'; \
         END IF;"
    } else {
        "IF NOT draining THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events: the Space is not draining'; \
         END IF;"
    };
    let purge_batch_guard_check = if allow_migration_resume {
        "IF NOT draining \
            AND current_setting('neha.migration_resume', true) IS DISTINCT FROM 'events' THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events_batch: the Space is not draining and no migration resume scope is set'; \
         END IF;"
    } else {
        "IF NOT draining THEN \
           RAISE EXCEPTION \
             'neha_purge_space_events_batch: the Space is not draining'; \
         END IF;"
    };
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

/// Checks only the issued v36 subset so an expanded v36 database is not
/// mistaken for an incomplete legacy baseline.
async fn space_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let required: Vec<&str> = BASELINE_V36_TABLES
        .iter()
        .copied()
        .filter(|table| !matches!(*table, "space_master_keys" | "space_next_wakeups"))
        .collect();
    Ok(existing_table_count(connection, &required).await? == required.len())
}

pub async fn v37_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V37_TABLES).await? != V37_TABLES.len() {
        return Ok(false);
    }
    let columns: [&str; V37_RUN_COLUMN_SCHEMA.len()] =
        std::array::from_fn(|index| V37_RUN_COLUMN_SCHEMA[index].0);
    Ok(existing_column_count(connection, "runs", &columns).await? == columns.len())
}

pub async fn v38_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    // The File-scope table is a runtime read model: a Pod that starts without
    // the owner URL cannot create it, so admission must refuse an old database
    // and point the operator at `migrate-schema --expand`.
    let tables: Vec<&str> = V38_TABLES
        .into_iter()
        .chain(V38_PROJECTION_TABLES)
        .collect();
    if existing_table_count(connection, &tables).await? != tables.len() {
        return Ok(false);
    }
    let columns: [&str; V38_RUN_BASELINE_COLUMN_SCHEMA.len()] =
        std::array::from_fn(|index| V38_RUN_BASELINE_COLUMN_SCHEMA[index].0);
    if existing_column_count(connection, "runs", &columns).await? != columns.len() {
        return Ok(false);
    }
    if !column_exists(connection, "standing_firings", "seq").await? {
        return Ok(false);
    }
    column_exists(connection, "messages", "automation_json").await
}

pub async fn v40_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V40_TABLES).await? != V40_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "compute_usage_records",
        &[
            "space_id",
            "id",
            "idempotency_key",
            "billing_scope",
            "deployment_synced",
        ],
    )
    .await?
        == 5)
}

pub async fn v42_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V42_TABLES).await? != V42_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "channel_connections",
        &[
            "space_id",
            "id",
            "user_id",
            "channel_kind",
            "poller_lease_until",
        ],
    )
    .await?
        == 5)
}

pub async fn v44_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V44_TABLES).await? != V44_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "background_processes",
        &[
            "space_id",
            "computer_id",
            "session_id",
            "owner_key",
            "status",
            "expires_at",
        ],
    )
    .await?
        == 6)
}

/// Returns whether the schema 45 Workspace archive ledger exists with its
/// portable shape.
pub async fn v45_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V45_TABLES).await? != V45_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "computer_workspace_archives",
        &[
            "space_id",
            "computer_id",
            "state",
            "last_awake_at",
            "unassigned_since",
            "archive_generation",
            "object_key",
            "sha256",
            "bytes",
            "updated_at",
        ],
    )
    .await?
        == 10)
}

/// Returns whether the schema 46 Cluster node compute pool column has its
/// `NOT NULL DEFAULT 'default'` contract and its index keys `compute_pool`.
pub async fn v46_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let column: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
                       FROM pg_catalog.pg_attribute a \
                       JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                       JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                       JOIN pg_catalog.pg_attrdef d \
                         ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                       WHERE n.nspname = current_schema() \
                         AND c.relname = 'cluster_nodes' \
                         AND c.relkind IN ('r', 'p', 'v', 'f') \
                         AND a.attname = 'compute_pool' \
                         AND a.attnum > 0 \
                         AND NOT a.attisdropped \
                         AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text' \
                         AND a.attnotnull \
                         AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) = '''default''::text' \
                         AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                              OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if !column {
        return Ok(false);
    }
    sqlx::query_scalar(CLUSTER_COMPUTE_POOL_INDEX_PRESENT)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)
}

/// Checks whether the schema 48 `commands.created_at` column keeps its
/// `BIGINT NOT NULL DEFAULT 0` contract.
pub async fn v48_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
                       FROM pg_catalog.pg_attribute a \
                       JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                       JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                       JOIN pg_catalog.pg_attrdef d \
                         ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                       WHERE n.nspname = current_schema() \
                         AND c.relname = 'commands' \
                         AND c.relkind IN ('r', 'p', 'v', 'f') \
                         AND a.attname = 'created_at' \
                         AND a.attnum > 0 \
                         AND NOT a.attisdropped \
                         AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'bigint' \
                         AND a.attnotnull \
                         AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) IN ('0', '0::bigint') \
                         AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                              OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)
}

/// Checks whether the schema 49 additive columns (`run_actions.screenshot_generation`
/// as nullable `BIGINT` and `messages.bot_id` as nullable `TEXT`) are present
/// and accessible to the active role.
pub async fn v49_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let present_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND NOT a.attnotnull \
           AND ( \
               (c.relname = 'run_actions' \
                AND a.attname = 'screenshot_generation' \
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'bigint') \
               OR \
               (c.relname = 'messages' \
                AND a.attname = 'bot_id' \
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text') \
           ) \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(present_count == 2)
}

/// Checks whether the schema 50 canonical tables (`memories`, `vault_requests`,
/// `vault_uses`) and their key columns are present and accessible to the active role.
pub async fn v50_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V50_TABLES).await? != V50_TABLES.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "memories",
        &["space_id", "memory_id", "bot_id", "seq", "superseded"],
    )
    .await?
        != 5
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "vault_requests",
        &[
            "space_id",
            "request_id",
            "run_id",
            "chat_id",
            "bot_id",
            "acting_id",
            "call_index",
            "call_id",
            "seq",
        ],
    )
    .await?
        != 9
    {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "vault_uses",
        &["space_id", "entry_id", "computer_id"],
    )
    .await?
        == 3)
}

/// Checks whether the 9 schema 51 Batch 1 core runtime entity tables and their
/// key columns are present and accessible to the active role.
pub async fn v51_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V51_TABLES).await? != V51_TABLES.len() {
        return Ok(false);
    }
    for (table, columns) in [
        (
            "bots",
            &[
                "space_id",
                "bot_id",
                "owner_id",
                "name",
                "computer_id",
                "chat_id",
            ][..],
        ),
        (
            "computers",
            &[
                "space_id",
                "computer_id",
                "owner_id",
                "kind",
                "name",
                "sharing",
            ][..],
        ),
        (
            "computer_grants",
            &["space_id", "computer_id", "bot_id"][..],
        ),
        (
            "chats",
            &["space_id", "chat_id", "owner_id", "bot_id", "failed"][..],
        ),
        (
            "groups",
            &["space_id", "group_id", "owner_id", "name", "failed"][..],
        ),
        (
            "group_members",
            &[
                "space_id",
                "group_id",
                "member_kind",
                "member_id",
                "role",
                "ordinal",
            ][..],
        ),
        (
            "boards",
            &[
                "space_id",
                "board_id",
                "owner_id",
                "name",
                "standalone",
                "failed",
            ][..],
        ),
        (
            "board_grants",
            &[
                "space_id",
                "board_id",
                "principal_kind",
                "principal_id",
                "role",
                "ordinal",
            ][..],
        ),
        (
            "standing_works",
            &[
                "space_id",
                "work_id",
                "bot_id",
                "conversation_id",
                "creator_id",
                "next_due",
                "seq",
            ][..],
        ),
    ] {
        if existing_column_count(connection, table, columns).await? != columns.len() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Checks whether the 18 schema 52 Batch 2 canonical entity tables, their key
/// columns, and the 3 additive `questions` columns are present and accessible
/// to the active role.
pub async fn v52_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V52_TABLES).await? != V52_TABLES.len() {
        return Ok(false);
    }
    for (table, columns) in [
        (
            "space_settings",
            &[
                "space_id",
                "singleton",
                "standing_work_paused",
                "user_order_json",
                "updated_seq",
            ][..],
        ),
        (
            "space_users",
            &[
                "space_id",
                "user_id",
                "display_name",
                "role",
                "authenticator",
                "updated_seq",
            ][..],
        ),
        (
            "providers",
            &["space_id", "provider_id", "protocol", "base_url", "scope"][..],
        ),
        (
            "models",
            &[
                "space_id",
                "model_id",
                "provider_id",
                "name",
                "scope",
                "is_default",
            ][..],
        ),
        (
            "approval_rules",
            &[
                "space_id", "rule_id", "bot_id", "user_id", "effect", "tool", "ordinal",
            ][..],
        ),
        (
            "skills",
            &[
                "space_id",
                "skill_id",
                "library",
                "name",
                "by_user_id",
                "ordinal",
            ][..],
        ),
        (
            "mcps",
            &[
                "space_id",
                "server_id",
                "name",
                "scope",
                "by_user_id",
                "ordinal",
            ][..],
        ),
        (
            "plugins",
            &[
                "space_id",
                "plugin_id",
                "name",
                "digest",
                "enabled",
                "ordinal",
            ][..],
        ),
        (
            "vault_entries",
            &[
                "space_id",
                "entry_id",
                "owner_id",
                "kind",
                "name",
                "ordinal",
                "last_used_at",
                "last_used_by_bot_id",
            ][..],
        ),
        (
            "user_preferences",
            &[
                "space_id",
                "user_id",
                "in_flight_mode",
                "approval_mode",
                "primary_bot_id",
                "primary_bot_initialized",
            ][..],
        ),
        (
            "notification_mutes",
            &["space_id", "user_id", "scope_json", "muted"][..],
        ),
        (
            "first_use_consents",
            &["space_id", "bot_id", "user_id", "computer_id"][..],
        ),
        (
            "script_run_consents",
            &["space_id", "bot_id", "user_id", "skill_id", "script"][..],
        ),
        (
            "owner_computer_consents",
            &["space_id", "owner_id", "computer_id"][..],
        ),
        (
            "screen_generations",
            &["space_id", "computer_id", "bot_key", "generation"][..],
        ),
        (
            "screen_moves",
            &["space_id", "bot_id", "from_computer_id"][..],
        ),
        (
            "active_runs",
            &[
                "space_id",
                "run_id",
                "chat_id",
                "bot_id",
                "status",
                "state_json",
            ][..],
        ),
        (
            "active_run_entries",
            &["space_id", "run_id", "entry_kind", "entry_key", "data_json"][..],
        ),
    ] {
        if existing_column_count(connection, table, columns).await? != columns.len() {
            return Ok(false);
        }
    }
    let question_columns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_catalog.pg_attrdef d \
           ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'questions' \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND ( \
               (a.attname = 'call_index' \
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'integer' \
                AND a.attnotnull \
                AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) IN ('0', '0::integer')) \
               OR \
               (a.attname = 'answer_app_context_seq' \
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'bigint' \
                AND NOT a.attnotnull) \
               OR \
               (a.attname = 'answer_app_context_json' \
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text' \
                AND NOT a.attnotnull) \
           ) \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(question_columns == 3)
}

/// Checks for the additive schema 55 `messages.files_json` column.
pub async fn v55_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'messages' \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND a.attname = 'files_json' \
           AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text' \
           AND NOT a.attnotnull \
            AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(present == 1)
}

/// Creates the additive schema 58 `library_pins` preference table without
/// changing the baseline.
///
/// The table names Files and Pages, so a database that has not reached the
/// schema 37 `pages` table is left for the normal expand path instead of being
/// given a half-installed preference table.
pub(super) async fn ensure_v58_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "pages").await? {
        return Ok(());
    }
    for statement in V58_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 56 `page_public_links` projection, its columns,
/// and its valid unique `page_public_links_token` index are present and
/// accessible to the active role.
pub async fn v56_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V56_TABLES).await? != V56_TABLES.len() {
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
    let valid: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_class t ON t.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
         WHERE n.nspname = current_schema() \
           AND t.relname = 'page_public_links' \
           AND c.relname = 'page_public_links_token' \
           AND i.indisvalid \
           AND i.indisunique",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid == 1)
}

/// Checks for the additive schema 57 `runs.finished_at` column.
pub async fn v57_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let present: i64 = sqlx::query_scalar(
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
    Ok(present == 1)
}

/// Checks whether the schema 58 `library_pins` preference table and its six
/// columns are present and accessible to the active role.
pub async fn v58_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V58_TABLES).await? != V58_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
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
        == 6)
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
        statements
            .iter()
            .filter_map(|statement| {
                statement
                    .strip_prefix("CREATE TABLE IF NOT EXISTS ")
                    .map(|_| table_shape(statement))
            })
            .collect()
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
    };
    use crate::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES,
        V44_TABLES, V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V56_TABLES, V58_TABLES,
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

    /// One isolated schema covers the fresh-baseline repair paths that used to
    /// each initialize their own schema: the ready Task index, expanded Run
    /// columns, the Message-cursor projection's forced RLS plus manifest
    /// marker reset, and the Standing firing history column. The Standing
    /// table is dropped last to prove a legacy partial schema stays partial.
    #[tokio::test]
    async fn postgres_fresh_baseline_repairs_are_fresh_expanded_and_legacy_guarded() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();

        assert_task_ready_index_contract(&admin).await;
        assert_expanded_run_columns_idempotently(&admin).await;
        assert_v51_core_tables_rls_and_cursor_retirement(&admin).await;
        assert_standing_firing_seq_contract(&admin).await;

        runtime.close().await;
        admin.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    /// One isolated schema covers the schema-version gating and expansion
    /// paths that used to create separate schemas: the schema 46 compute-pool
    /// contract on a fresh baseline, the schema 42 legacy Run-end upgrade, the
    /// refusal of a schema missing expanded objects until the owner runs the
    /// explicit expansion, and the schema 45 archive-ledger column probe. The
    /// archive probe leaves the schema incomplete and therefore runs last.
    #[tokio::test]
    async fn postgres_version_contracts_guard_expand_and_preserve_legacy_baselines() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();

        assert_v46_cluster_compute_pool_contract(&runtime, &admin).await;
        assert_v48_commands_created_at_contract(&runtime, &admin).await;
        assert_v49_schema_contract(&runtime, &admin).await;
        assert_legacy_run_end_taint_upgrade(&runtime, &admin).await;
        assert_missing_expanded_objects_require_expand(&runtime, &admin).await;
        assert_v45_archive_table_column_contract(&runtime, &admin).await;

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
        assert_eq!(&SPACE_TABLES[v44_start..v45_start], V44_TABLES);
        assert_eq!(&SPACE_TABLES[v45_start..v50_start], V45_TABLES);
        assert_eq!(&SPACE_TABLES[v50_start..v51_start], V50_TABLES);
        assert_eq!(&SPACE_TABLES[v51_start..v52_start], V51_TABLES);
        assert_eq!(&SPACE_TABLES[v52_start..v56_start], V52_TABLES);
        assert_eq!(&SPACE_TABLES[v56_start..v58_start], V56_TABLES);
        assert_eq!(&SPACE_TABLES[v58_start..SPACE_TABLES.len() - 1], V58_TABLES);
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

    async fn assert_task_ready_index_contract(admin: &sqlx::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 1, "a fresh schema has the ready Task index");

        sqlx::query("DROP INDEX tasks_group_ready")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            count, 1,
            "an expanded current schema is repaired idempotently"
        );

        sqlx::query("DROP INDEX tasks_group_ready")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX tasks_active_run")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE tasks DROP COLUMN active_run_id")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 0, "a legacy table has no active_run_id to index");

        sqlx::query("ALTER TABLE tasks ADD COLUMN active_run_id TEXT")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        let predicate = definition.to_ascii_uppercase();
        assert!(predicate.contains("STATE = 'READY'"), "{definition}");
        assert!(predicate.contains("ACTIVE_RUN_ID IS NULL"), "{definition}");
        drop(connection);
    }

    async fn assert_v45_archive_table_column_contract(
        runtime: &sqlx::PgPool,
        admin: &sqlx::PgPool,
    ) {
        let mut connection = admin.acquire().await.unwrap();
        assert!(super::v45_tables_present(&mut connection).await.unwrap());
        sqlx::query("ALTER TABLE computer_workspace_archives DROP COLUMN object_key")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v45_tables_present(&mut connection).await.unwrap(),
            "a half-shaped archive ledger is not ready"
        );
        drop(connection);
        let error = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
    }

    async fn assert_v46_cluster_compute_pool_contract(
        runtime: &sqlx::PgPool,
        admin: &sqlx::PgPool,
    ) {
        let mut connection = admin.acquire().await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        sqlx::query("DROP INDEX cluster_nodes_compute_pool")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v46_schema_present(&mut connection).await.unwrap(),
            "the compute pool index is part of schema 46"
        );
        super::ensure_cluster_schema(&mut connection).await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        sqlx::query("DROP INDEX cluster_nodes_compute_pool")
            .execute(&mut *connection)
            .await
            .unwrap();
        // The right index name over the wrong key must not satisfy schema 46.
        sqlx::query("CREATE INDEX cluster_nodes_compute_pool ON cluster_nodes(pod_addr)")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v46_schema_present(&mut connection).await.unwrap(),
            "a compute pool index on the wrong column must fail the v46 probe"
        );
        super::ensure_cluster_schema(&mut connection).await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        let index_column: String = sqlx::query_scalar(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_catalog.pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = tbl.relnamespace \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = tbl.oid AND a.attnum = i.indkey[0] \
             WHERE n.nspname = current_schema() \
               AND idx.relname = 'cluster_nodes_compute_pool'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(index_column, "compute_pool");
        sqlx::query("ALTER TABLE cluster_nodes ALTER COLUMN compute_pool DROP DEFAULT")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v46_schema_present(&mut connection).await.unwrap(),
            "a compute pool column without DEFAULT 'default' must fail the v46 probe"
        );
        super::ensure_cluster_schema(&mut connection).await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        sqlx::query("ALTER TABLE cluster_nodes ALTER COLUMN compute_pool DROP NOT NULL")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v46_schema_present(&mut connection).await.unwrap(),
            "a nullable compute pool column must fail the v46 probe"
        );
        super::ensure_cluster_schema(&mut connection).await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        sqlx::query("DROP INDEX cluster_nodes_compute_pool")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE cluster_nodes DROP COLUMN compute_pool")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v46_schema_present(&mut connection).await.unwrap(),
            "the compute pool column is part of schema 46"
        );
        drop(connection);
        let error = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let mut connection = admin.acquire().await.unwrap();
        super::ensure_cluster_schema(&mut connection).await.unwrap();
        assert!(super::v46_schema_present(&mut connection).await.unwrap());
        drop(connection);
        crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap();
    }

    async fn assert_v48_commands_created_at_contract(runtime: &sqlx::PgPool, admin: &sqlx::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        assert!(super::v48_schema_present(&mut connection).await.unwrap());
        sqlx::query("ALTER TABLE commands ALTER COLUMN created_at DROP DEFAULT")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v48_schema_present(&mut connection).await.unwrap(),
            "commands.created_at without DEFAULT 0 must fail the v48 probe"
        );
        sqlx::query("ALTER TABLE commands ALTER COLUMN created_at SET DEFAULT 0")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(super::v48_schema_present(&mut connection).await.unwrap());
        sqlx::query("ALTER TABLE commands ALTER COLUMN created_at DROP NOT NULL")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v48_schema_present(&mut connection).await.unwrap(),
            "nullable commands.created_at must fail the v48 probe"
        );
        sqlx::query("ALTER TABLE commands ALTER COLUMN created_at SET NOT NULL")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX IF EXISTS commands_created_at")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE commands DROP COLUMN created_at")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v48_schema_present(&mut connection).await.unwrap(),
            "missing commands.created_at must fail the v48 probe"
        );
        drop(connection);
        let error = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let mut connection = admin.acquire().await.unwrap();
        super::ensure_v48_schema(&mut connection).await.unwrap();
        assert!(super::v48_schema_present(&mut connection).await.unwrap());
        super::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();
        drop(connection);
        crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap();
    }

    async fn assert_v49_schema_contract(runtime: &sqlx::PgPool, admin: &sqlx::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        assert!(super::v49_schema_present(&mut connection).await.unwrap());

        // Dropping either v49 column fails `v49_schema_present` and startup verification.
        sqlx::query("DROP INDEX IF EXISTS standing_firings_admitted")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE run_actions DROP COLUMN screenshot_generation")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v49_schema_present(&mut connection).await.unwrap(),
            "missing run_actions.screenshot_generation must fail the v49 probe"
        );
        drop(connection);
        let error = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );

        let mut connection = admin.acquire().await.unwrap();
        super::ensure_v49_schema(&mut connection).await.unwrap();
        assert!(super::v49_schema_present(&mut connection).await.unwrap());

        sqlx::query("ALTER TABLE messages DROP COLUMN bot_id")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v49_schema_present(&mut connection).await.unwrap(),
            "missing messages.bot_id must fail the v49 probe"
        );
        super::ensure_v49_schema(&mut connection).await.unwrap();
        assert!(super::v49_schema_present(&mut connection).await.unwrap());
        super::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();

        // Backfill works across multiple Spaces under FORCE ROW LEVEL SECURITY
        // while keeping User messages NULL and ignoring malformed JSON safely.
        let space_a = neha::id::Id::new();
        let space_b = neha::id::Id::new();
        for (space, msg_prefix) in [(space_a, "a"), (space_b, "b")] {
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 3)")
                .bind(*space.as_uuid())
                .execute(&mut *connection)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, false)")
                .bind(space.to_string())
                .execute(&mut *connection)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted, bot_id) \
                 VALUES ($1, $2, 'chat', '{\"kind\":\"bot\",\"id\":\"bot-x\"}', 'hi', 'hi', 1, 1, '[]', '[]', 0, 0, NULL), \
                        ($1, $3, 'chat', '{\"kind\":\"user\",\"id\":\"user-x\"}', 'yo', 'yo', 2, 2, '[]', '[]', 0, 0, NULL), \
                        ($1, $4, 'chat', '{bad-json', 'bad', 'bad', 3, 3, '[]', '[]', 0, 0, NULL)",
            )
            .bind(*space.as_uuid())
            .bind(format!("{msg_prefix}-bot"))
            .bind(format!("{msg_prefix}-user"))
            .bind(format!("{msg_prefix}-bad"))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
        sqlx::query("RESET neha.space_id")
            .execute(&mut *connection)
            .await
            .unwrap();
        let updated = super::backfill_message_bot_ids(&mut connection)
            .await
            .unwrap();
        assert_eq!(updated, 2, "must backfill one Bot row per Space");
        assert_eq!(
            super::backfill_message_bot_ids(&mut connection)
                .await
                .unwrap(),
            0,
            "second backfill pass must be a no-op"
        );
        for (space, msg_prefix) in [(space_a, "a"), (space_b, "b")] {
            sqlx::query("SELECT set_config('neha.space_id', $1, false)")
                .bind(space.to_string())
                .execute(&mut *connection)
                .await
                .unwrap();
            let rows: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT message_id, bot_id FROM messages WHERE space_id = $1 ORDER BY seq",
            )
            .bind(*space.as_uuid())
            .fetch_all(&mut *connection)
            .await
            .unwrap();
            assert_eq!(
                rows,
                vec![
                    (format!("{msg_prefix}-bot"), Some("bot-x".to_owned())),
                    (format!("{msg_prefix}-user"), None),
                    (format!("{msg_prefix}-bad"), None),
                ]
            );
            sqlx::query("DELETE FROM messages WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(&mut *connection)
                .await
                .unwrap();
            sqlx::query("DELETE FROM space_cursors WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        sqlx::query("RESET neha.space_id")
            .execute(&mut *connection)
            .await
            .unwrap();

        // Retired `proj_runs_standing_seq` is dropped concurrently by contract.
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS proj_runs_standing_seq \
             ON runs(space_id, standing_work_id, seq DESC)",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        super::drop_retired_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();
        let retired_exists: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_runs_standing_seq') IS NOT NULL")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert!(
            !retired_exists,
            "retired proj_runs_standing_seq must be dropped concurrently"
        );
        drop(connection);
        crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap();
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
        for column in [
            "delivered",
            "result",
            "input",
            "subagent_parent",
            "subagent_title",
            "subagent",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE runs DROP COLUMN IF EXISTS {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
        for table in V38_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        for table in V40_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        for table in V42_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        for table in V44_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        for table in V45_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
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
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'runs' \
             AND column_name = ANY($1)",
        )
        .bind(vec![
            "subagent",
            "subagent_title",
            "subagent_parent",
            "input",
            "result",
            "delivered",
        ])
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 0, "startup must not add missing expanded columns");
        for table in V38_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert!(!present, "startup must not add missing schema 38 tables");
        }

        // The explicit owner-side expand remains the repair path. It must not
        // consult the startup presence gate that just refused this database.
        super::expand_space_in_tx(&mut connection).await.unwrap();
        drop(connection);
        super::initialize(admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_search_indexes(&mut connection).await;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns              WHERE table_schema = current_schema() AND table_name = 'runs'              AND column_name = ANY($1)",
        )
        .bind(vec![
            "subagent",
            "subagent_title",
            "subagent_parent",
            "input",
            "result",
            "delivered",
        ])
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 6);
        for table in V38_TABLES
            .into_iter()
            .chain(V38_PROJECTION_TABLES)
            .chain(V40_TABLES)
            .chain(V42_TABLES)
            .chain(V44_TABLES)
            .chain(V45_TABLES)
        {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
    }

    async fn assert_expanded_run_columns_idempotently(admin: &sqlx::PgPool) {
        use sqlx::Connection as _;

        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        for column in [
            "standing_manual",
            "standing_generation",
            "standing_interval",
            "standing_command",
            "delivered",
            "result",
            "input",
            "subagent_parent",
            "subagent_title",
            "subagent",
            "tainted",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE runs DROP COLUMN IF EXISTS {column}"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }

        super::ensure_v37_schema(&mut transaction).await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();

        for column in [
            "subagent",
            "subagent_title",
            "subagent_parent",
            "input",
            "result",
        ] {
            let (data_type, nullable, default): (String, String, Option<String>) = sqlx::query_as(
                "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'runs' \
                 AND column_name = $1",
            )
            .bind(column)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(data_type, "text");
            assert_eq!(nullable, "YES");
            assert_eq!(default, None);
        }
        let (data_type, nullable, default): (String, String, Option<String>) = sqlx::query_as(
            "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'runs' \
             AND column_name = 'delivered'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(data_type, "integer");
        assert_eq!(nullable, "NO");
        assert_eq!(default.as_deref(), Some("0"));
        for (column, data_type, nullable, default) in [
            ("standing_command", "text", "YES", None),
            ("standing_interval", "bigint", "YES", None),
            ("standing_generation", "bigint", "YES", None),
            ("standing_manual", "integer", "NO", Some("0")),
            ("tainted", "integer", "YES", None),
        ] {
            let shape: (String, String, Option<String>) = sqlx::query_as(
                "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'runs' \
                 AND column_name = $1",
            )
            .bind(column)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(
                shape,
                (
                    data_type.to_owned(),
                    nullable.to_owned(),
                    default.map(str::to_owned)
                )
            );
        }
        let baseline_indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'runs_standing_baseline'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(baseline_indexes, 1);
        let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        transaction.commit().await.unwrap();
        drop(connection);
    }

    async fn assert_legacy_run_end_taint_upgrade(runtime: &sqlx::PgPool, admin: &sqlx::PgPool) {
        use sqlx::Connection as _;

        let mut connection = admin.acquire().await.unwrap();
        // Simulate the previous baseline: no taint column yet.
        sqlx::query("ALTER TABLE runs DROP COLUMN tainted")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = 42, min_reader_version = 42")
            .execute(&mut *connection)
            .await
            .unwrap();
        // A Run ended before the column existed.
        let space = neha::id::Id::new();
        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(runtime, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 steps_json, plan_json\
                 ) VALUES ($1, 'run', 'chat', 'bot', 'acting', 'command', 'message', 'user', 0, \
                 'succeeded', 1, 1, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        let mut transaction = connection.begin().await.unwrap();
        super::upgrade_space_tables_in_tx(&mut transaction)
            .await
            .unwrap();
        // A second expand is idempotent.
        super::upgrade_space_tables_in_tx(&mut transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let shape: (String, String, Option<String>) = sqlx::query_as(
            "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'runs' \
               AND column_name = 'tainted'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(shape, ("integer".to_owned(), "YES".to_owned(), None));
        let tainted: Option<i32> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(runtime, space)
                .await
                .unwrap();
            let value = sqlx::query_scalar(
                "SELECT tainted FROM runs WHERE space_id = $1 AND run_id = 'run'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
            value
        };
        assert_eq!(
            tainted, None,
            "an end written before the column existed fails closed to tainted"
        );
        let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!(
            version, 42,
            "an existing baseline keeps its physical version"
        );
    }

    async fn assert_standing_firing_seq_contract(admin: &sqlx::PgPool) {
        use sqlx::Connection as _;

        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        async fn shape(
            connection: &mut sqlx::postgres::PgConnection,
        ) -> (String, String, Option<String>) {
            sqlx::query_as::<_, (String, String, Option<String>)>(
                "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'standing_firings' \
                 AND column_name = 'seq'",
            )
            .fetch_one(&mut *connection)
            .await
            .unwrap()
        }
        assert_eq!(
            shape(&mut transaction).await,
            ("bigint".to_owned(), "YES".to_owned(), None)
        );
        let space = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO standing_firings \
             (space_id, work_id, scheduled_at, fired_at, outcome_json) \
             VALUES ($1, 'work', 1, 0, '{\"kind\":\"skipped\",\"reason\":\"paused\"}')",
        )
        .bind(*space.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap();
        let before: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        sqlx::query("ALTER TABLE standing_firings DROP COLUMN seq")
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert!(!super::v38_tables_present(&mut transaction).await.unwrap());

        super::ensure_v38_schema(&mut transaction).await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        assert!(super::v38_tables_present(&mut transaction).await.unwrap());

        sqlx::query("ALTER TABLE messages DROP COLUMN automation_json")
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert!(!super::v38_tables_present(&mut transaction).await.unwrap());
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        assert!(super::v38_tables_present(&mut transaction).await.unwrap());

        assert_eq!(
            shape(&mut transaction).await,
            ("bigint".to_owned(), "YES".to_owned(), None)
        );
        let legacy_seq: Option<i64> = sqlx::query_scalar(
            "SELECT seq FROM standing_firings WHERE space_id = $1 AND work_id = 'work'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(legacy_seq, None);
        let after: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert_eq!(after, before);
        assert_eq!(after.0, SCHEMA_VERSION);

        sqlx::query("DROP TABLE standing_firings")
            .execute(&mut *transaction)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('standing_firings') IS NOT NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(!present, "a legacy partial schema stays partial");
        transaction.commit().await.unwrap();
        drop(connection);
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
        for table in V51_TABLES.into_iter().chain(V52_TABLES) {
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
    async fn postgres_owner_expand_preserves_v2_markers_and_clears_only_v3() {
        use sqlx::Connection as _;
        use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let mut superuser = PgConnection::connect(&url).await.unwrap();
        let (is_super, can_create): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolcreaterole FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&mut superuser)
        .await
        .unwrap();
        if !is_super || !can_create {
            eprintln!("skipping PostgreSQL owner probe: the test role cannot create roles");
            return;
        }
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let role = format!("neha_owner_probe_{suffix}");
        let schema = format!("neha_owner_probe_{suffix}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'owner-probe' \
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
        let options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username(&role)
            .password("owner-probe")
            .options([("search_path", format!("{schema},public"))])
            .statement_cache_capacity(0);
        let owner = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .unwrap();
        crate::postgres::initialize(&owner).await.unwrap();

        let v2 = neha::id::Id::new();
        let v3 = neha::id::Id::new();
        for (space, manifest) in [(v2, "2"), (v3, "3")] {
            // The old writer gates an append on projection_seq matching its
            // last_seq, so the fixture models a serving Space.
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&owner, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 1)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES \
                 ($1, 'projection_seq', '1'), ($1, 'hot_state_manifest_version', $2), \
                 ($1, 'max_authority_kind_version', '36')",
            )
            .bind(*space.as_uuid())
            .bind(manifest)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        sqlx::query("DROP TABLE file_scopes")
            .execute(&owner)
            .await
            .unwrap();

        // A failed expansion rolls marker cleanup and DDL back together.
        let mut connection = owner.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass('file_scopes') IS NOT NULL",)
                .fetch_one(&mut *transaction)
                .await
                .unwrap(),
            "the expansion transaction created the table"
        );
        transaction.rollback().await.unwrap();
        drop(connection);
        let present: bool = sqlx::query_scalar("SELECT to_regclass('file_scopes') IS NOT NULL")
            .fetch_one(&owner)
            .await
            .unwrap();
        assert!(!present, "the rolled-back expansion left no table");
        for space in [v2, v3] {
            let markers: i64 = {
                let mut tx = crate::db::ScopedPgTx::begin_read(&owner, space)
                    .await
                    .unwrap();
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
                )
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
            };
            assert_eq!(markers, 1, "the rollback kept every marker");
        }

        // A committed expansion keeps version 2 for a live old writer and
        // clears the version 3 marker that cannot certify the missing table.
        crate::postgres::initialize(&owner).await.unwrap();
        {
            let mut tx = crate::db::ScopedPgTx::begin_read(&owner, v2).await.unwrap();
            let v2_markers: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM meta WHERE space_id = $1")
                    .bind(*v2.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(v2_markers, 3, "the version 2 triple must survive");
            let manifest: String = sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*v2.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(manifest, "2");
            // That is exactly the old writer's append gate: the cursor marker is
            // still present and matches its last cursor.
            let (cursor, last): (String, i64) = sqlx::query_as(
                "SELECT m.value AS cursor, c.last_seq AS last FROM meta m \
                 JOIN space_cursors c ON c.space_id = m.space_id \
                 WHERE m.space_id = $1 AND m.key = 'projection_seq'",
            )
            .bind(*v2.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(cursor, last.to_string(), "the old writer gate would pass");
            let expected = neha::seq::Seq::from_i64(last).unwrap();
            assert!(
                crate::projection::validate_legacy_append_marker(Some(&cursor), expected).is_ok()
            );
            assert!(
                crate::projection::validate_append_marker(Some(&cursor), Some("2"), expected)
                    .is_err()
            );
        }
        let v3_markers: i64 = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&owner, v3).await.unwrap();
            sqlx::query_scalar("SELECT COUNT(*) FROM meta WHERE space_id = $1")
                .bind(*v3.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(v3_markers, 0, "the stale version 3 marker must be cleared");
        let residual_policy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = $1 AND policyname = 'neha_projection_marker_reset'",
        )
        .bind(&schema)
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(residual_policy, 0, "the temporary policy must be dropped");
        let present: bool = sqlx::query_scalar("SELECT to_regclass('file_scopes') IS NOT NULL")
            .fetch_one(&owner)
            .await
            .unwrap();
        assert!(present, "the owner expansion created the table");

        // Verify `backfill_message_bot_ids` enumerates Spaces and backfills
        // `messages.bot_id` as a `NOSUPERUSER NOBYPASSRLS` table owner
        // without leaving any temporary RLS policy behind.
        for (space, prefix) in [(v2, "v2"), (v3, "v3")] {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&owner, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted, bot_id) \
                 VALUES ($1, $2, 'chat', '{\"kind\":\"bot\",\"id\":\"bot-owner\"}', 'hi', 'hi', 1, 1, '[]', '[]', 0, 0, NULL), \
                        ($1, $3, 'chat', '{\"kind\":\"user\",\"id\":\"user-owner\"}', 'yo', 'yo', 2, 2, '[]', '[]', 0, 0, NULL), \
                        ($1, $4, 'chat', '{bad-json', 'bad', 'bad', 3, 3, '[]', '[]', 0, 0, NULL)",
            )
            .bind(*space.as_uuid())
            .bind(format!("{prefix}-bot"))
            .bind(format!("{prefix}-user"))
            .bind(format!("{prefix}-bad"))
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let mut owner_conn = owner.acquire().await.unwrap();
        let backfilled = super::backfill_message_bot_ids(&mut owner_conn)
            .await
            .unwrap();
        assert_eq!(
            backfilled, 2,
            "NOSUPERUSER NOBYPASSRLS table owner must backfill Bot rows across Spaces"
        );
        let residual_backfill_policy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = $1 AND policyname = 'neha_backfill_space_list'",
        )
        .bind(&schema)
        .fetch_one(&mut *owner_conn)
        .await
        .unwrap();
        assert_eq!(
            residual_backfill_policy, 0,
            "temporary space_cursors policy must roll back cleanly"
        );

        // Verify `backfill_run_finished_at` backfills unpruned terminal Runs,
        // skips pruned terminal Runs (without stalling) and active Runs, and
        // leaves no temporary RLS policy behind as a `NOSUPERUSER NOBYPASSRLS`
        // table owner.
        for (space, prefix) in [(v2, "v2"), (v3, "v3")] {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&owner, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO events \
                 (space_id, seq, kind, class, version, at, author, command, data) \
                 VALUES ($1, 10, 'run_finished', 'record', 1, 1700000000777000, '{}', NULL, '{}')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            for (run_id, status, usage_seq) in [
                (format!("{prefix}-done"), "succeeded", 10_i64),
                (format!("{prefix}-pruned"), "failed", 3_i64),
                (format!("{prefix}-running"), "running", 10_i64),
            ] {
                sqlx::query(
                    "INSERT INTO runs \
                     (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                      origin, quiet, status, seq, usage_seq, cwd_writable, \
                      usage_uncached_input, usage_cache_read, usage_cache_write, \
                      usage_output, usage_reasoning, steps_json, plan_json, delivered, finished_at) \
                     VALUES ($1, $2, 'chat', 'bot', 'user', 'cmd', 'msg', 'user', 0, \
                             $3, $4, $4, 0, 0, 0, 0, 0, 0, '[]', '[]', 0, NULL)",
                )
                .bind(*space.as_uuid())
                .bind(run_id)
                .bind(status)
                .bind(usage_seq)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
        }
        let runs_backfilled = super::backfill_run_finished_at(&mut owner_conn)
            .await
            .unwrap();
        assert_eq!(
            runs_backfilled, 2,
            "NOSUPERUSER NOBYPASSRLS owner must backfill unpruned terminal Runs across Spaces"
        );
        assert_eq!(
            super::backfill_run_finished_at(&mut owner_conn)
                .await
                .unwrap(),
            0,
            "second backfill_run_finished_at pass must be a clean no-op even with pruned Runs"
        );
        for (space, prefix) in [(v2, "v2"), (v3, "v3")] {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&owner, space)
                .await
                .unwrap();
            let done: Option<i64> = sqlx::query_scalar(
                "SELECT finished_at FROM runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(format!("{prefix}-done"))
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            let pruned: Option<i64> = sqlx::query_scalar(
                "SELECT finished_at FROM runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(format!("{prefix}-pruned"))
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            let running: Option<i64> = sqlx::query_scalar(
                "SELECT finished_at FROM runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(format!("{prefix}-running"))
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(done, Some(1_700_000_000_777_000));
            assert_eq!(pruned, None);
            assert_eq!(running, None);
        }
        let residual_run_policy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = $1 AND policyname = 'neha_backfill_space_list'",
        )
        .bind(&schema)
        .fetch_one(&mut *owner_conn)
        .await
        .unwrap();
        assert_eq!(
            residual_run_policy, 0,
            "temporary space_cursors policy must roll back cleanly after backfill_run_finished_at"
        );
        drop(owner_conn);
        for (space, prefix) in [(v2, "v2"), (v3, "v3")] {
            let mut tx = crate::db::ScopedPgTx::begin_read(&owner, space)
                .await
                .unwrap();
            let rows: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT message_id, bot_id FROM messages WHERE space_id = $1 ORDER BY seq",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                rows,
                vec![
                    (format!("{prefix}-bot"), Some("bot-owner".to_owned())),
                    (format!("{prefix}-user"), None),
                    (format!("{prefix}-bad"), None),
                ]
            );
        }
        owner.close().await;
        drop(superuser);
        let mut cleanup = PgConnection::connect(&url).await.unwrap();
        for statement in [
            format!("DROP SCHEMA {schema} CASCADE"),
            format!("DROP ROLE {role}"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut cleanup)
                .await
                .unwrap();
        }
        cleanup.close().await.unwrap();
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
            rls: Vec<(String, String, String, bool, bool, String, String)>,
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
            let rls: Vec<(String, String, String, bool, bool, String, String)> = sqlx::query_as(
                "SELECT c.relname::text, COALESCE(p.polname::text, ''), \
                        COALESCE(p.polcmd::text, ''), \
                        c.relrowsecurity, c.relforcerowsecurity, \
                        COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                        COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 LEFT JOIN pg_catalog.pg_policy p ON p.polrelid = c.oid \
                 WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p') \
                 ORDER BY c.relname, p.polname",
            )
            .fetch_all(pool)
            .await
            .unwrap();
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
                space_version,
            }
        }

        let fresh_snap = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        let converged_snap = snapshot_catalog(&converged_admin, &converged_schema).await;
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
    fn v54_table_specs_match_renames_and_clean_ddl_exactly() {
        use std::collections::BTreeSet;

        use super::super::v54_rename::{V54_CLEAN_TABLES, V54_LEGACY_TABLES, V54_TABLES};
        use crate::schema::V54_TABLE_RENAMES;

        let ddl_statements: Vec<&str> = super::V37_TABLE_STATEMENTS
            .into_iter()
            .chain(std::iter::once(super::V38_FILE_SCOPES_TABLE))
            .collect();
        let parsed_tables = postgres_tables(&ddl_statements);
        assert_eq!(V54_TABLES.len(), V54_TABLE_RENAMES.len());
        for (index, spec) in V54_TABLES.iter().enumerate() {
            assert_eq!(
                (spec.legacy, spec.clean),
                V54_TABLE_RENAMES[index],
                "V54_TABLES[{index}] must match V54_TABLE_RENAMES[{index}]"
            );
            assert_eq!(V54_LEGACY_TABLES[index], spec.legacy);
            assert_eq!(V54_CLEAN_TABLES[index], spec.clean);
            let shape = parsed_tables
                .get(spec.clean)
                .unwrap_or_else(|| panic!("missing clean DDL for {}", spec.clean));
            let expected_cols: BTreeSet<&str> = shape
                .columns
                .keys()
                .map(String::as_str)
                .filter(|column| {
                    !(*column == "files_json" && spec.clean == "messages")
                        && !(*column == "finished_at" && spec.clean == "runs")
                })
                .collect();
            let spec_cols: BTreeSet<&str> = spec.clean_columns.iter().copied().collect();
            assert_eq!(
                spec_cols, expected_cols,
                "V54_TABLES[{}].clean_columns drifted from DDL",
                spec.clean
            );
            assert_eq!(
                spec.clean_columns.len(),
                expected_cols.len(),
                "duplicate column in V54_TABLES[{}].clean_columns",
                spec.clean
            );
            let mut expected_pk = vec!["space_id"];
            expected_pk.extend(spec.pk.non_space_columns());
            assert_eq!(
                shape.key, expected_pk,
                "V54_TABLES[{}].pk drifted from DDL",
                spec.clean
            );
        }
        assert!(
            !parsed_tables["runs"].columns.contains_key("actions_json"),
            "runs DDL must not carry retired actions_json"
        );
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
}
