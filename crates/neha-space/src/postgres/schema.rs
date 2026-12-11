//! Full PostgreSQL baseline schemas.
//!
//! PostgreSQL starts at the current baseline instead of replaying SQLite's
//! historical migrations. Every Space table carries `space_id` as its first
//! column and in every key. Application queries add explicit predicates, and
//! forced row-level security makes a missing or wrong scope fail closed.

use std::sync::LazyLock;

use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use crate::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
use crate::schema::{
    RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
    V40_TABLES, V42_TABLES,
};

pub(crate) const OLDEST_SUPPORTED_SPACE_VERSION: i64 = SCHEMA_VERSION - 2;
pub(crate) const OLDEST_SUPPORTED_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;
pub(crate) const OLDEST_STARTUP_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;

/// Every retired Space table that may still exist on pre-contract v37 or v38
/// databases.
///
/// Direct N-2 (`v37 -> v39`) rollouts can still carry `space_snapshots` alongside
/// the 7 Space-local identity tables retired by schema 39. Pre-contract expand,
/// security enforcement, and cold-Space purge cover all 8 until `--contract`
/// drops them.
pub(crate) const RETIRED_SPACE_TABLES: [&str; 8] = [
    "space_snapshots",
    RETIRED_V39_TABLES[0],
    RETIRED_V39_TABLES[1],
    RETIRED_V39_TABLES[2],
    RETIRED_V39_TABLES[3],
    RETIRED_V39_TABLES[4],
    RETIRED_V39_TABLES[5],
    RETIRED_V39_TABLES[6],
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
pub(crate) const BASELINE_V36_TABLES: &[&str] = &BASELINE_V36_TABLE_NAMES;

const SPACE_TABLE_COUNT: usize = BASELINE_V36_TABLE_NAMES.len()
    + V37_TABLES.len()
    + V38_TABLES.len()
    + V38_PROJECTION_TABLES.len()
    + V40_TABLES.len()
    + V42_TABLES.len()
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
    tables[tables.len() - 1] = "space_worker_cleanups";
    tables
}

/// Every Space table protected by RLS and removed by a cold-Space purge.
pub(crate) const SPACE_TABLES: &[&str] = &all_space_tables();

const CREATE_SPACE_MASTER_KEYS: &str = "CREATE TABLE IF NOT EXISTS space_master_keys (space_id UUID PRIMARY KEY, ciphertext BYTEA NOT NULL, created_at BIGINT NOT NULL, kek_version BIGINT NOT NULL DEFAULT 1 CHECK(kek_version = 1))";

const MIGRATE_READER: &str = "neha_migrate_reader";
const MIGRATE_READER_TABLES: [&str; 4] = [
    "space_cursors",
    "space_leases",
    "space_master_keys",
    "space_next_wakeups",
];

const SPACE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS neha_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS meta (space_id UUID NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(space_id, key))",
    "CREATE TABLE IF NOT EXISTS events (space_id UUID NOT NULL, seq BIGINT NOT NULL, kind TEXT NOT NULL, class TEXT NOT NULL, version BIGINT NOT NULL, at BIGINT NOT NULL, author TEXT NOT NULL, acting TEXT, command TEXT, data TEXT NOT NULL, PRIMARY KEY(space_id, seq))",
    "CREATE INDEX IF NOT EXISTS events_command ON events(space_id, command)",
    "CREATE TABLE IF NOT EXISTS commands (space_id UUID NOT NULL, command_id TEXT NOT NULL, fingerprint TEXT NOT NULL, first_seq BIGINT NOT NULL, last_seq BIGINT NOT NULL, result TEXT, PRIMARY KEY(space_id, command_id))",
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
    "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false)",
    "CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at)",
    "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID LANGUAGE sql STABLE AS $$ SELECT NULLIF(current_setting('neha.space_id', true), '')::UUID $$",
];

/// The additive schema 37 tables and indexes, also used by `--expand`.
const V37_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS space_entities (space_id UUID NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, kind, entity_id))",
    "CREATE INDEX IF NOT EXISTS space_entities_kind_seq ON space_entities(space_id, kind, updated_seq)",
    "CREATE TABLE IF NOT EXISTS proj_messages (space_id UUID NOT NULL, message_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, run_id TEXT, author TEXT NOT NULL, acting_id TEXT, text TEXT NOT NULL, text_folded TEXT NOT NULL, file_id TEXT, card_json TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, reply_to_id TEXT, handoff_json TEXT, runs_json TEXT NOT NULL, mentions_json TEXT NOT NULL, all_bots INTEGER NOT NULL, compacted INTEGER NOT NULL, compacted_summary TEXT, automation_json TEXT, PRIMARY KEY(space_id, message_id))",
    "CREATE INDEX IF NOT EXISTS proj_messages_chat_seq ON proj_messages(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_messages_chat_thread_seq ON proj_messages(space_id, chat_id, thread_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_messages_run_seq ON proj_messages(space_id, run_id, seq)",
    "CREATE TABLE IF NOT EXISTS proj_threads (space_id UUID NOT NULL, thread_id TEXT NOT NULL, group_id TEXT NOT NULL, author TEXT NOT NULL, preview TEXT NOT NULL, card_kind TEXT, file_id TEXT, created BIGINT NOT NULL, created_seq BIGINT NOT NULL, reply_count INTEGER NOT NULL, latest_json TEXT, participants_json TEXT NOT NULL, last_activity BIGINT NOT NULL, last_activity_seq BIGINT NOT NULL, last_run_status TEXT NOT NULL, PRIMARY KEY(space_id, thread_id))",
    "CREATE INDEX IF NOT EXISTS proj_threads_group_activity ON proj_threads(space_id, group_id, last_activity_seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_threads_group_status_activity ON proj_threads(space_id, group_id, last_run_status, last_activity_seq DESC)",
    "CREATE TABLE IF NOT EXISTS proj_files (space_id UUID NOT NULL, file_id TEXT NOT NULL, chat_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, file_id))",
    "CREATE INDEX IF NOT EXISTS proj_files_chat_seq ON proj_files(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_files_author_seq ON proj_files(space_id, author, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_files_sha256 ON proj_files(space_id, sha256)",
    "CREATE TABLE IF NOT EXISTS proj_runs (space_id UUID NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, command_id TEXT NOT NULL, message_id TEXT NOT NULL, origin TEXT NOT NULL, quiet INTEGER NOT NULL, standing_work_id TEXT, standing_scheduled_at BIGINT, standing_command TEXT, standing_interval BIGINT, standing_generation BIGINT, standing_manual INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, started_at BIGINT, started_seq BIGINT, seq BIGINT NOT NULL, usage_seq BIGINT NOT NULL, reply_id TEXT, error TEXT, approval_id TEXT, vault_request_id TEXT, question_id TEXT, cwd TEXT, cwd_writable INTEGER NOT NULL, computer_id TEXT, access_json TEXT, usage_uncached_input BIGINT NOT NULL, usage_cache_read BIGINT NOT NULL, usage_cache_write BIGINT NOT NULL, usage_output BIGINT NOT NULL, usage_reasoning BIGINT NOT NULL, steps_json TEXT NOT NULL, actions_json TEXT NOT NULL, plan_json TEXT NOT NULL, waiting_json TEXT, subagent TEXT, subagent_title TEXT, subagent_parent TEXT, input TEXT, result TEXT, delivered INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, run_id))",
    "CREATE INDEX IF NOT EXISTS proj_runs_bot_started ON proj_runs(space_id, bot_id, started_at)",
    "CREATE INDEX IF NOT EXISTS proj_runs_standing_seq ON proj_runs(space_id, standing_work_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_runs_chat_seq ON proj_runs(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_runs_status_started ON proj_runs(space_id, status, started_at)",
    "CREATE TABLE IF NOT EXISTS proj_run_actions (space_id UUID NOT NULL, action_id TEXT NOT NULL, run_id TEXT NOT NULL, step INTEGER NOT NULL, seq BIGINT NOT NULL, tool TEXT NOT NULL, arguments_json TEXT NOT NULL, server_id TEXT, computer_id TEXT, skill_id TEXT, script TEXT, script_sha256 TEXT, finished INTEGER NOT NULL, status TEXT NOT NULL, output TEXT NOT NULL, shell_json TEXT, truncated INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL, error TEXT, image_sha256 TEXT, PRIMARY KEY(space_id, action_id))",
    "CREATE INDEX IF NOT EXISTS proj_run_actions_run_step_seq ON proj_run_actions(space_id, run_id, step, seq)",
    "CREATE INDEX IF NOT EXISTS proj_run_actions_run_action ON proj_run_actions(space_id, run_id, action_id)",
    "CREATE TABLE IF NOT EXISTS proj_approvals (space_id UUID NOT NULL, approval_id TEXT NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, action_id TEXT NOT NULL, tool TEXT NOT NULL, summary TEXT NOT NULL, reason TEXT NOT NULL, decided INTEGER, expired INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, handoff INTEGER NOT NULL, card_json TEXT NOT NULL, PRIMARY KEY(space_id, approval_id))",
    "CREATE INDEX IF NOT EXISTS proj_approvals_chat_seq ON proj_approvals(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_approvals_pending ON proj_approvals(space_id, chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
    "CREATE TABLE IF NOT EXISTS proj_questions (space_id UUID NOT NULL, question_id TEXT NOT NULL, message_id TEXT, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, call TEXT NOT NULL, input_json TEXT NOT NULL, decision_json TEXT, answer_id TEXT, expired INTEGER NOT NULL, closed INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, PRIMARY KEY(space_id, question_id))",
    "CREATE INDEX IF NOT EXISTS proj_questions_chat_seq ON proj_questions(space_id, chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_questions_pending ON proj_questions(space_id, chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    "CREATE TABLE IF NOT EXISTS proj_pages (space_id UUID NOT NULL, page_id TEXT NOT NULL, chat_id TEXT NOT NULL, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, title TEXT NOT NULL, access TEXT NOT NULL, read_only INTEGER NOT NULL, current_version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, created BIGINT NOT NULL, updated BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, page_id))",
    "CREATE INDEX IF NOT EXISTS proj_pages_owner_updated ON proj_pages(space_id, owner_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS proj_pages_bot_updated ON proj_pages(space_id, bot_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS proj_pages_chat_updated ON proj_pages(space_id, chat_id, updated DESC)",
    "CREATE TABLE IF NOT EXISTS proj_page_versions (space_id UUID NOT NULL, page_id TEXT NOT NULL, version INTEGER NOT NULL, media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, page_id, version))",
    "CREATE INDEX IF NOT EXISTS proj_page_versions_page_seq ON proj_page_versions(space_id, page_id, seq DESC)",
    "CREATE TABLE IF NOT EXISTS proj_compactions (space_id UUID NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, thread_key TEXT NOT NULL, bot_id TEXT NOT NULL, up_to_seq BIGINT NOT NULL, summary TEXT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, chat_id, thread_key, bot_id))",
    "CREATE INDEX IF NOT EXISTS proj_compactions_chat_bot ON proj_compactions(space_id, chat_id, bot_id)",
    "CREATE TABLE IF NOT EXISTS proj_tasks (space_id UUID NOT NULL, task_id TEXT NOT NULL, group_id TEXT NOT NULL, root_message_id TEXT NOT NULL, thread_id TEXT NOT NULL, owner_id TEXT NOT NULL, assignee_id TEXT, state TEXT NOT NULL, active_run_id TEXT, claimed_by_id TEXT, created BIGINT NOT NULL, changed_seq BIGINT NOT NULL, tags_json TEXT NOT NULL, needs_json TEXT NOT NULL, PRIMARY KEY(space_id, task_id))",
    "CREATE INDEX IF NOT EXISTS proj_tasks_group_state_changed ON proj_tasks(space_id, group_id, state, changed_seq DESC)",
    "CREATE INDEX IF NOT EXISTS proj_tasks_active_run ON proj_tasks(space_id, active_run_id)",
    "CREATE INDEX IF NOT EXISTS proj_tasks_owner_changed ON proj_tasks(space_id, owner_id, changed_seq DESC)",
    "CREATE TABLE IF NOT EXISTS proj_standing_firings (space_id UUID NOT NULL, work_id TEXT NOT NULL, scheduled_at BIGINT NOT NULL, fired_at BIGINT NOT NULL, seq BIGINT, outcome_json TEXT NOT NULL, run_id TEXT, run_status TEXT, run_error TEXT, PRIMARY KEY(space_id, work_id, scheduled_at))",
    "CREATE INDEX IF NOT EXISTS proj_standing_firings_run ON proj_standing_firings(space_id, run_id)",
    "CREATE INDEX IF NOT EXISTS proj_standing_firings_work_fired ON proj_standing_firings(space_id, work_id, fired_at DESC)",
    "CREATE TABLE IF NOT EXISTS proj_group_bot_activity (space_id UUID NOT NULL, group_id TEXT NOT NULL, bot_id TEXT NOT NULL, last_message_id TEXT NOT NULL, last_seq BIGINT NOT NULL, PRIMARY KEY(space_id, group_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS proj_group_bot_activity_bot_group ON proj_group_bot_activity(space_id, bot_id, group_id)",
    "CREATE INDEX IF NOT EXISTS proj_group_bot_activity_bot_seq ON proj_group_bot_activity(space_id, bot_id, last_seq DESC)",
];

/// The additive schema 38 auxiliary tables, also used by `--expand`.
const V38_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS run_reasoning (space_id UUID NOT NULL, run TEXT NOT NULL, step INTEGER NOT NULL, text TEXT, preview TEXT NOT NULL, text_bytes INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL DEFAULT 0, redacted INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(space_id, run, step))",
    "CREATE TABLE IF NOT EXISTS run_metadata (space_id UUID NOT NULL, run TEXT NOT NULL, model_name TEXT NOT NULL, thinking_level TEXT, PRIMARY KEY(space_id, run))",
    "CREATE TABLE IF NOT EXISTS proj_file_scopes (space_id UUID NOT NULL, chat_id TEXT NOT NULL, file_id TEXT NOT NULL, name TEXT NOT NULL, name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, chat_id, file_id))",
    "CREATE INDEX IF NOT EXISTS proj_file_scopes_file ON proj_file_scopes(space_id, file_id)",
    "CREATE TABLE IF NOT EXISTS proj_message_cursors (space_id UUID NOT NULL, chat_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, author TEXT NOT NULL, reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, file_id TEXT, card_json TEXT, PRIMARY KEY(space_id, chat_id, message_id, seq))",
    "CREATE INDEX IF NOT EXISTS proj_message_cursors_chat_seq ON proj_message_cursors(space_id, chat_id, seq)",
    "CREATE INDEX IF NOT EXISTS proj_message_cursors_chat_thread_seq ON proj_message_cursors(space_id, chat_id, thread_id, seq)",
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
];

const V38_RUN_SEQ_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS proj_runs_seq_desc ON proj_runs(space_id, seq DESC)";

const V38_SUBAGENT_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_subagent_history ON proj_runs(space_id, subagent, chat_id, bot_id, acting_id, seq DESC)";

const V38_RUN_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_history ON proj_runs(space_id, acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')";

const V38_SUBAGENT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_subagent_thread ON proj_runs(space_id, chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL";

const V38_STANDING_BASELINE_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_standing_baseline ON proj_runs(space_id, standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')";

const V38_TASK_READY_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_tasks_group_ready ON proj_tasks(space_id, group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL";

const V38_ACTIVE_BOT_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_active_bot ON proj_runs(space_id, bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

const V38_PENDING_DELIVERY_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_pending_delivery ON proj_runs(space_id, bot_id, seq) WHERE subagent IS NOT NULL AND delivered = 0 AND status IN ('succeeded', 'failed', 'cancelled')";

const V38_ACTIVE_SUBAGENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_active_subagent ON proj_runs(space_id, bot_id, subagent, seq) WHERE subagent IS NOT NULL AND status IN ('queued', 'running', 'waiting')";

const V38_STANDING_ACTIVE_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_standing_active ON proj_runs(space_id, standing_work_id, seq) WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting')";

const V38_STANDING_QUIET_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_runs_standing_quiet ON proj_runs(space_id, standing_work_id, standing_scheduled_at, seq) WHERE quiet = 1";

const V37_EVENT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS events_kind_seq ON events(space_id, kind, seq)";

const V37_SEARCH_INDEX: &str = "CREATE INDEX IF NOT EXISTS proj_messages_chat_file_seq ON proj_messages(space_id, chat_id, file_id, seq) WHERE file_id IS NOT NULL";

/// Additive columns applied to an already expanded schema 37 database.
const V37_RUN_COLUMN_SCHEMA: [(&str, &str); 6] = [
    ("subagent", "TEXT"),
    ("subagent_title", "TEXT"),
    ("subagent_parent", "TEXT"),
    ("input", "TEXT"),
    ("result", "TEXT"),
    ("delivered", "INTEGER NOT NULL DEFAULT 0"),
];

/// Additive Watcher identity columns kept in the expanded v38 contract.
const V38_RUN_BASELINE_COLUMN_SCHEMA: [(&str, &str); 4] = [
    ("standing_command", "TEXT"),
    ("standing_interval", "BIGINT"),
    ("standing_generation", "BIGINT"),
    ("standing_manual", "INTEGER NOT NULL DEFAULT 0"),
];

const V37_ENTITY_INDEX: &str = "CREATE INDEX IF NOT EXISTS space_entities_entity_c ON space_entities(space_id, kind, entity_id COLLATE \"C\")";

const HOST_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS host_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS host_accounts (id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, is_operator BIGINT NOT NULL, space_quota BIGINT NOT NULL, status TEXT NOT NULL DEFAULT 'active', email_verified BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, CONSTRAINT host_accounts_identifier CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_accounts_username ON host_accounts(lower(username COLLATE \"C\")) WHERE username IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS host_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA)",
    "CREATE TABLE IF NOT EXISTS host_spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, name TEXT NOT NULL, owner_account_id TEXT NOT NULL, status TEXT NOT NULL, created_at BIGINT NOT NULL, deleted_at BIGINT, directory_synced_seq BIGINT)",
    "CREATE INDEX IF NOT EXISTS host_spaces_owner ON host_spaces(owner_account_id, status)",
    "CREATE TABLE IF NOT EXISTS sealed_addresses (address TEXT PRIMARY KEY, sealed_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS handoffs (code_hash BYTEA PRIMARY KEY, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, consumed_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS operator_tokens (token_hash BYTEA PRIMARY KEY, expires_at BIGINT NOT NULL, used_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS account_invitations (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, quota BIGINT NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, used_by TEXT)",
    "CREATE TABLE IF NOT EXISTS email_codes (id TEXT PRIMARY KEY, purpose TEXT NOT NULL, email TEXT NOT NULL, code_hash BYTEA NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, attempts BIGINT NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE TABLE IF NOT EXISTS space_members (space_id TEXT NOT NULL, account_id TEXT NOT NULL, role TEXT NOT NULL, created_at BIGINT, left_at BIGINT, cleanup_completed_at BIGINT, subject TEXT, PRIMARY KEY(space_id, account_id))",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE TABLE IF NOT EXISTS space_invitations (id TEXT PRIMARY KEY, token_hash BYTEA UNIQUE, space_id TEXT, created_by TEXT, created_at BIGINT, expires_at BIGINT, used_at BIGINT, used_by TEXT, revoked_at BIGINT, label TEXT, max_uses BIGINT NOT NULL DEFAULT 1, use_count BIGINT NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space ON space_invitations(space_id, used_at, expires_at)",
    "CREATE TABLE IF NOT EXISTS auth_state (kind TEXT NOT NULL, key TEXT NOT NULL, value BYTEA NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(kind, key))",
    "CREATE INDEX IF NOT EXISTS auth_state_expires ON auth_state(expires_at)",
    "CREATE TABLE IF NOT EXISTS rate_limit_attempts (id BIGSERIAL PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS rate_limit_attempts_key ON rate_limit_attempts(kind, key, at)",
    "CREATE INDEX IF NOT EXISTS rate_limit_attempts_kind ON rate_limit_attempts(kind, at)",
    "CREATE TABLE IF NOT EXISTS host_passkeys (credential_id BYTEA PRIMARY KEY, account_id TEXT NOT NULL, passkey_json TEXT NOT NULL, name TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_passkeys_account ON host_passkeys(account_id)",
    "CREATE TABLE IF NOT EXISTS host_authenticators (account_id TEXT PRIMARY KEY, sealed_seed BYTEA NOT NULL, confirmed BIGINT NOT NULL DEFAULT 0, last_step BIGINT, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_device_logins (device_id TEXT PRIMARY KEY, code_hash BYTEA NOT NULL UNIQUE, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client_name TEXT NOT NULL, status TEXT NOT NULL, account_id TEXT, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_device_logins_code_hash ON host_device_logins(code_hash)",
    "CREATE TABLE IF NOT EXISTS host_deployment_config (config_key TEXT PRIMARY KEY, managed_models_paused BIGINT NOT NULL DEFAULT 0, hosted_compute_rate_micro_usd_per_hour BIGINT NOT NULL DEFAULT 0, hosted_compute_rate_configured BIGINT NOT NULL DEFAULT 0, hosted_compute_paused BIGINT NOT NULL DEFAULT 0, default_initial_credit_micro_usd BIGINT NOT NULL DEFAULT 0, default_model_id TEXT, registration_mode TEXT, default_space_quota BIGINT, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_providers (id TEXT PRIMARY KEY, name TEXT NOT NULL, protocol TEXT NOT NULL, base_url TEXT NOT NULL, vendor TEXT, sealed_api_key BYTEA NOT NULL, enabled BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_models (id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, display_name TEXT, context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, reads_images BIGINT NOT NULL, tools BIGINT NOT NULL, thinking_json TEXT, pricing_json TEXT, published BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_models_provider_name ON host_models(provider_id, name)",
    "CREATE TABLE IF NOT EXISTS host_space_credits (space_id TEXT PRIMARY KEY, granted_micro_usd BIGINT NOT NULL DEFAULT 0, spent_micro_usd BIGINT NOT NULL DEFAULT 0, compute_spent_micro_usd BIGINT NOT NULL DEFAULT 0, suspended BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_initial_credits (account_id TEXT PRIMARY KEY, first_space_id TEXT NOT NULL, granted_micro_usd BIGINT NOT NULL, granted_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_space_credit_grants (id TEXT PRIMARY KEY, space_id TEXT NOT NULL, kind TEXT NOT NULL, amount_micro_usd BIGINT NOT NULL, note TEXT, created_by TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_space_credit_grants_space ON host_space_credit_grants(space_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created ON host_deployment_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_created ON host_deployment_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, slice_index BIGINT NOT NULL, duration_seconds BIGINT NOT NULL, rate_micro_usd_per_hour BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created ON host_deployment_compute_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_created ON host_deployment_compute_usage(created_at DESC)",
];

/// Additive Host schema 11 objects applied to an expanded v10 baseline.
const HOST_V11_SCHEMA: [&str; 6] = [
    "ALTER TABLE host_accounts ALTER COLUMN email DROP NOT NULL",
    "ALTER TABLE host_accounts ADD COLUMN IF NOT EXISTS username TEXT",
    "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_constraint \
                        WHERE conrelid = 'host_accounts'::regclass \
                        AND conname = 'host_accounts_identifier') THEN \
           ALTER TABLE host_accounts ADD CONSTRAINT host_accounts_identifier \
             CHECK (email IS NOT NULL OR username IS NOT NULL); \
         END IF; \
       END $$",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_accounts_username ON host_accounts(lower(username COLLATE \"C\")) WHERE username IS NOT NULL",
    "ALTER TABLE host_sessions ADD COLUMN IF NOT EXISTS passkey_id BYTEA",
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS label TEXT",
];

/// Partial indexes backing O(1) pairwise subject lookups on `space_members`.
const HOST_V12_DIRECTORY_INDEXES: [&str; 2] = [
    "CREATE INDEX IF NOT EXISTS space_members_space_subject ON space_members(space_id, subject) WHERE subject IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS space_members_subject ON space_members(subject) WHERE subject IS NOT NULL",
];

/// Additive Host schema 12 security and Deployment billing tables applied to an expanded v11 baseline.
const HOST_V12_SCHEMA: [&str; 31] = [
    "CREATE TABLE IF NOT EXISTS host_passkeys (credential_id BYTEA PRIMARY KEY, account_id TEXT NOT NULL, passkey_json TEXT NOT NULL, name TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_passkeys_account ON host_passkeys(account_id)",
    "CREATE TABLE IF NOT EXISTS host_authenticators (account_id TEXT PRIMARY KEY, sealed_seed BYTEA NOT NULL, confirmed BIGINT NOT NULL DEFAULT 0, last_step BIGINT, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_device_logins (device_id TEXT PRIMARY KEY, code_hash BYTEA NOT NULL UNIQUE, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client_name TEXT NOT NULL, status TEXT NOT NULL, account_id TEXT, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_device_logins_code_hash ON host_device_logins(code_hash)",
    "CREATE TABLE IF NOT EXISTS host_deployment_config (config_key TEXT PRIMARY KEY, managed_models_paused BIGINT NOT NULL DEFAULT 0, default_initial_credit_micro_usd BIGINT NOT NULL DEFAULT 0, default_model_id TEXT, registration_mode TEXT, default_space_quota BIGINT, updated_at BIGINT NOT NULL)",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS registration_mode TEXT",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS default_space_quota BIGINT",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS hosted_compute_rate_micro_usd_per_hour BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS hosted_compute_rate_configured BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS hosted_compute_paused BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS max_uses BIGINT NOT NULL DEFAULT 1",
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS use_count BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE host_spaces ADD COLUMN IF NOT EXISTS directory_synced_seq BIGINT",
    "ALTER TABLE space_members ADD COLUMN IF NOT EXISTS subject TEXT",
    HOST_V12_DIRECTORY_INDEXES[0],
    HOST_V12_DIRECTORY_INDEXES[1],
    "CREATE TABLE IF NOT EXISTS host_providers (id TEXT PRIMARY KEY, name TEXT NOT NULL, protocol TEXT NOT NULL, base_url TEXT NOT NULL, vendor TEXT, sealed_api_key BYTEA NOT NULL, enabled BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_models (id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, display_name TEXT, context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, reads_images BIGINT NOT NULL, tools BIGINT NOT NULL, thinking_json TEXT, pricing_json TEXT, published BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_models_provider_name ON host_models(provider_id, name)",
    "CREATE TABLE IF NOT EXISTS host_space_credits (space_id TEXT PRIMARY KEY, granted_micro_usd BIGINT NOT NULL DEFAULT 0, spent_micro_usd BIGINT NOT NULL DEFAULT 0, suspended BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "ALTER TABLE host_space_credits ADD COLUMN IF NOT EXISTS compute_spent_micro_usd BIGINT NOT NULL DEFAULT 0",
    "CREATE TABLE IF NOT EXISTS host_account_initial_credits (account_id TEXT PRIMARY KEY, first_space_id TEXT NOT NULL, granted_micro_usd BIGINT NOT NULL, granted_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_space_credit_grants (id TEXT PRIMARY KEY, space_id TEXT NOT NULL, kind TEXT NOT NULL, amount_micro_usd BIGINT NOT NULL, note TEXT, created_by TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_space_credit_grants_space ON host_space_credit_grants(space_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created ON host_deployment_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_created ON host_deployment_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, slice_index BIGINT NOT NULL, duration_seconds BIGINT NOT NULL, rate_micro_usd_per_hour BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created ON host_deployment_compute_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_created ON host_deployment_compute_usage(created_at DESC)",
];

static FRESH_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(32 * 1024);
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
    {
        push(statement);
    }
    for statement in [
        V37_EVENT_INDEX,
        V37_SEARCH_INDEX,
        V37_ENTITY_INDEX,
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
    ] {
        push(statement);
    }
    for statement in HOST_SCHEMA.iter().chain(HOST_V12_DIRECTORY_INDEXES.iter()) {
        push(statement);
    }
    for statement in [
        "ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT",
        "CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version)",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false",
    ] {
        push(statement);
    }
    push(&format!(
        "INSERT INTO neha_schema (version, min_reader_version) VALUES ({SCHEMA_VERSION}, {SCHEMA_VERSION})"
    ));
    push(&format!(
        "INSERT INTO host_schema (version, min_reader_version) VALUES ({HOST_SCHEMA_VERSION}, {HOST_SCHEMA_VERSION})"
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

static SPACE_SECURITY_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(16 * 1024);
    for table in SPACE_TABLES {
        sql.push_str(&format!(
            "ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;\n\
             ALTER TABLE {table} FORCE ROW LEVEL SECURITY;\n\
             DROP POLICY IF EXISTS neha_space_isolation ON {table};\n\
             CREATE POLICY neha_space_isolation ON {table} \
             USING (space_id = neha_current_space_id()) \
             WITH CHECK (space_id = neha_current_space_id());\n\
             DROP TRIGGER IF EXISTS neha_assign_space_id ON {table};\n"
        ));
    }
    sql.push_str("DROP FUNCTION IF EXISTS neha_assign_space_id();\n");
    sql
});

static HOST_SCHEMA_UPGRADE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::new();
    for statement in HOST_V11_SCHEMA.iter().chain(HOST_V12_SCHEMA.iter()) {
        sql.push_str(statement);
        sql.push_str(";\n");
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
            "ALTER TABLE proj_runs ADD COLUMN IF NOT EXISTS {column} {definition};\n"
        ));
    }
    // A Run may name the Computer each action ran on. Rows written before the
    // column existed keep NULL, and a reader falls back to the Run's Computer.
    sql.push_str("ALTER TABLE proj_run_actions ADD COLUMN IF NOT EXISTS computer_id TEXT;\n");
    sql
});

/// Checks whether a table or view visible to `current_user` exists in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub(crate) async fn table_exists(
    connection: &mut PgConnection,
    table: &str,
) -> Result<bool, SchemaError> {
    Ok(sqlx::query_scalar(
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
    .await?)
}

/// Returns which tables in `tables` exist and are visible to `current_user` in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub(crate) async fn existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<Vec<String>, SchemaError> {
    Ok(sqlx::query_scalar(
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
    .await?)
}

async fn existing_table_count(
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
    .await?;
    Ok(count.max(0) as usize)
}

/// Checks whether a live column visible to `current_user` exists on a table or
/// view in `current_schema()`, matching `information_schema.columns` rules.
pub(super) async fn column_exists(
    connection: &mut PgConnection,
    table: &str,
    column: &str,
) -> Result<bool, SchemaError> {
    Ok(sqlx::query_scalar(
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
    .await?)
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
    .await?;
    Ok(count.max(0) as usize)
}

/// Adds the Host schema 11 columns, constraint, and partial index in place.
pub(super) async fn ensure_host_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let rate_marker_present = column_exists(
        connection,
        "host_deployment_config",
        "hosted_compute_rate_configured",
    )
    .await?;
    let rate_present_before = column_exists(
        connection,
        "host_deployment_config",
        "hosted_compute_rate_micro_usd_per_hour",
    )
    .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(HOST_SCHEMA_UPGRADE_SQL.as_str()))
        .execute(&mut *connection)
        .await?;
    if !rate_marker_present {
        // A pre-#731 row had no rate column at all: the added column's
        // default 0 is not an Operator choice. A #731 row did have the column,
        // so every stored value (including an explicit 0) is authoritative.
        if rate_present_before {
            sqlx::query("UPDATE host_deployment_config SET hosted_compute_rate_configured = 1")
                .execute(&mut *connection)
                .await?;
        }
    }
    Ok(())
}

/// Returns whether a Host baseline already has every schema 12 object.
pub(crate) async fn host_v12_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    Ok(sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname IN ('host_passkeys', 'host_authenticators', 'host_device_logins', \
                                     'host_deployment_config', 'host_providers', 'host_models', \
                                     'host_space_credits', 'host_account_initial_credits', \
                                     'host_space_credit_grants', 'host_deployment_usage', \
                                     'host_deployment_compute_usage') \
                   AND c.relkind IN ('r', 'p', 'v', 'f') \
                   AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                        OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                        OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))) = 11 \
          AND (SELECT COUNT(*) \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND c.relname IN ('host_device_logins_code_hash', \
                                   'space_members_space_subject', \
                                   'space_members_subject', \
                                   'host_deployment_compute_usage_space_created', \
                                   'host_deployment_compute_usage_created') \
                 AND c.relkind IN ('i', 'I')) = 5 \
          AND (SELECT COUNT(*) \
               FROM pg_catalog.pg_attribute a \
               JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND ((c.relname = 'host_deployment_config' AND a.attname IN ('registration_mode', 'default_space_quota', \
                                                                               'hosted_compute_rate_micro_usd_per_hour', \
                                                                               'hosted_compute_rate_configured', \
                                                                               'hosted_compute_paused')) \
                      OR (c.relname = 'host_space_credits' AND a.attname = 'compute_spent_micro_usd') \
                      OR (c.relname = 'space_invitations' AND a.attname IN ('max_uses', 'use_count')) \
                      OR (c.relname = 'host_spaces' AND a.attname = 'directory_synced_seq') \
                      OR (c.relname = 'space_members' AND a.attname = 'subject')) \
                 AND a.attnum > 0 AND NOT a.attisdropped) = 10",
    )
    .fetch_one(&mut *connection)
    .await?)
}

/// Returns whether a Host baseline already has every schema 11 object.
pub(crate) async fn host_v11_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
                       FROM pg_catalog.pg_attribute a \
                       JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                       JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                       WHERE n.nspname = current_schema() AND c.relname = 'host_accounts' \
                         AND c.relkind IN ('r', 'p', 'v', 'f') \
                         AND a.attname = 'email' AND a.attnum > 0 AND NOT a.attisdropped \
                         AND NOT a.attnotnull \
                         AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                              OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))) \
          AND EXISTS(SELECT 1 \
                     FROM pg_catalog.pg_attribute a \
                     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() AND c.relname = 'host_accounts' \
                       AND c.relkind IN ('r', 'p', 'v', 'f') \
                       AND a.attname = 'username' AND a.attnum > 0 AND NOT a.attisdropped \
                       AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                            OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))) \
          AND EXISTS(SELECT 1 \
                     FROM pg_catalog.pg_attribute a \
                     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() AND c.relname = 'host_sessions' \
                       AND c.relkind IN ('r', 'p', 'v', 'f') \
                       AND a.attname = 'passkey_id' AND a.attnum > 0 AND NOT a.attisdropped \
                       AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                            OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))) \
          AND EXISTS(SELECT 1 \
                     FROM pg_catalog.pg_attribute a \
                     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() AND c.relname = 'space_invitations' \
                       AND c.relkind IN ('r', 'p', 'v', 'f') \
                       AND a.attname = 'label' AND a.attnum > 0 AND NOT a.attisdropped \
                       AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                            OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))) \
          AND EXISTS(SELECT 1 FROM pg_catalog.pg_constraint \
                     WHERE conrelid = 'host_accounts'::regclass \
                       AND conname = 'host_accounts_identifier') \
          AND EXISTS(SELECT 1 \
                     FROM pg_catalog.pg_class c \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() \
                       AND c.relname = 'host_accounts_username' \
                       AND c.relkind IN ('i', 'I'))",
    )
    .fetch_one(&mut *connection)
    .await?)
}

/// Creates or verifies both baseline schemas in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await?;
    initialize_connection(&mut connection).await
}

pub(super) async fn initialize_connection(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let mut transaction = connection.begin().await?;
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
    .execute(&mut *transaction)
    .await?;
    let schema_empty: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .fetch_one(&mut *transaction)
    .await?;
    if schema_empty {
        sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_BASELINE_SQL.as_str()))
            .execute(&mut *transaction)
            .await?;
        ensure_event_delete_guard(&mut transaction).await?;
        ensure_migrate_reader(&mut transaction).await?;
        grant_runtime_role(&mut transaction).await?;
        // A fresh baseline has no N-1 Pod to keep compatible; make its event
        // log append-only immediately.
        finalize_event_delete_guard(&mut transaction, false).await?;
        transaction.commit().await?;
        return Ok(());
    }
    let (space_version, host_version) =
        baseline_versions(&mut transaction, "neha_schema", "host_schema").await?;
    match (space_version, host_version) {
        (Some(space), Some(host)) => {
            if space > SCHEMA_VERSION || host > HOST_SCHEMA_VERSION {
                return Err(SchemaError::TooNew {
                    found: space.max(host),
                    supported: SCHEMA_VERSION.max(HOST_SCHEMA_VERSION),
                });
            }
            if space < OLDEST_SUPPORTED_SPACE_VERSION || host < OLDEST_STARTUP_HOST_VERSION {
                return Err(SchemaError::Database(sqlx::Error::Configuration(
                    format!(
                        "unsupported PostgreSQL baseline Space {space}/Host {host}; supported Space versions are {} through {} and Host versions are {} through {}; restore a supported backup or migrate it offline",
                        OLDEST_SUPPORTED_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_STARTUP_HOST_VERSION,
                        HOST_SCHEMA_VERSION
                    )
                    .into(),
                )));
            }
            if space < SCHEMA_VERSION || host < HOST_SCHEMA_VERSION {
                if !space_tables_present(&mut transaction).await? {
                    return Err(SchemaError::Database(sqlx::Error::Configuration(
                        format!("the PostgreSQL schema {space} baseline is incomplete").into(),
                    )));
                }
                if !v37_tables_present(&mut transaction).await?
                    || !v38_tables_present(&mut transaction).await?
                    || !v40_tables_present(&mut transaction).await?
                    || !v42_tables_present(&mut transaction).await?
                {
                    return Err(SchemaError::Database(sqlx::Error::Configuration(
                        "the PostgreSQL schema has no schema 37, 38, 40, or 41 objects; run migrate-schema --expand before startup"
                            .into(),
                    )));
                }
                if host < HOST_SCHEMA_VERSION {
                    let v11_ready = host != HOST_SCHEMA_VERSION - 2
                        || host_v11_schema_present(&mut transaction).await?;
                    if !v11_ready || !host_v12_schema_present(&mut transaction).await? {
                        return Err(SchemaError::Database(sqlx::Error::Configuration(
                            format!(
                                "the PostgreSQL Host schema {host} baseline has no schema 11/12 objects; run migrate-schema --expand before startup"
                            )
                            .into(),
                        )));
                    }
                }
                sqlx::query(CREATE_SPACE_MASTER_KEYS)
                    .execute(&mut *transaction)
                    .await?;
                ensure_cluster_schema(&mut transaction).await?;
                ensure_host_schema(&mut transaction).await?;
                // Existing baselines keep their physical version and minimum reader
                // versions. The presence gates above prevent startup from installing
                // missing rollout tables or columns.
                ensure_v37_schema(&mut transaction).await?;
                ensure_v38_schema(&mut transaction).await?;
                ensure_v40_schema(&mut transaction).await?;
                ensure_v42_schema(&mut transaction).await?;
                ensure_event_delete_guard(&mut transaction).await?;
                ensure_migrate_reader(&mut transaction).await?;
                enable_space_security(&mut transaction).await?;
                grant_runtime_role(&mut transaction).await?;
                // A shared schema 39 is not proof that contract finalized the
                // event ACL; only the durable marker is.
                preserve_finalized_event_delete_guard(&mut transaction).await?;
                transaction.commit().await?;
                return Ok(());
            }
        }
        (None, None) => {}
        _ => {
            return Err(SchemaError::Database(sqlx::Error::Configuration(
                "the PostgreSQL baseline is incomplete".into(),
            )));
        }
    }
    initialize_convergence(&mut transaction).await?;
    transaction.commit().await?;
    Ok(())
}

async fn initialize_convergence(connection: &mut PgConnection) -> Result<(), SchemaError> {
    for statement in SPACE_SCHEMA.iter().chain(V37_SCHEMA) {
        sqlx::query(*statement).execute(&mut *connection).await?;
    }
    ensure_v37_event_index(connection).await?;
    ensure_v37_search_index(connection).await?;
    ensure_v37_entity_index(connection).await?;
    ensure_v38_schema(connection).await?;
    ensure_v40_schema(connection).await?;
    ensure_v42_schema(connection).await?;
    for statement in HOST_SCHEMA {
        sqlx::query(*statement).execute(&mut *connection).await?;
    }
    ensure_host_schema(connection).await?;
    ensure_cluster_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    check_version(connection, "neha_schema", SCHEMA_VERSION).await?;
    check_version(connection, "host_schema", HOST_SCHEMA_VERSION).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    grant_runtime_role(connection).await?;
    preserve_finalized_event_delete_guard(connection).await?;
    Ok(())
}

/// Creates the additive schema 37 objects without changing either baseline.
pub(super) async fn ensure_v37_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(V37_STATIC_SQL.as_str()))
        .execute(&mut *connection)
        .await?;
    ensure_v37_event_index(connection).await?;
    ensure_v37_search_index(connection).await?;
    ensure_v37_entity_index(connection).await?;
    Ok(())
}

/// Creates the additive schema 38 auxiliary tables without changing baselines.
pub(super) async fn ensure_v38_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let file_scopes_present = table_exists(connection, "proj_file_scopes").await?;
    let message_cursors_present = table_exists(connection, "proj_message_cursors").await?;
    for statement in V38_SCHEMA {
        sqlx::query(*statement).execute(&mut *connection).await?;
    }
    // The Automation attribution is an additive projection column: a baseline
    // created before it gains it in place, and an N-1 reader names its own
    // explicit column list, so neither needs a baseline version change.
    if table_exists(connection, "proj_messages").await? {
        sqlx::query("ALTER TABLE proj_messages ADD COLUMN IF NOT EXISTS automation_json TEXT")
            .execute(&mut *connection)
            .await?;
    }
    if !file_scopes_present || !message_cursors_present {
        // A projection marker signed before one of these tables existed cannot
        // certify its rows. Clear only markers that already claim the manifest
        // the missing table was introduced with; an older marker belongs to a
        // live older writer, which must keep appending until the new build
        // takes the Space over and rebuilds it from seq0.
        reset_stale_manifest_markers(connection, file_scopes_present, message_cursors_present)
            .await?;
    }
    ensure_v38_task_index(connection).await?;
    if column_exists(connection, "proj_runs", "seq").await? {
        sqlx::query(V38_RUN_SEQ_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    if existing_column_count(
        connection,
        "proj_runs",
        &["subagent", "chat_id", "bot_id", "acting_id", "seq"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_SUBAGENT_HISTORY_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    if existing_column_count(
        connection,
        "proj_runs",
        &["acting_id", "subagent", "started_seq", "seq", "status"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_RUN_HISTORY_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    if existing_column_count(
        connection,
        "proj_runs",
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
            .await?;
    }
    ensure_v38_columns(connection).await?;
    if existing_column_count(
        connection,
        "proj_runs",
        &["bot_id", "seq", "subagent", "delivered", "status"],
    )
    .await?
        == 5
    {
        sqlx::query(V38_ACTIVE_BOT_INDEX)
            .execute(&mut *connection)
            .await?;
        sqlx::query(V38_PENDING_DELIVERY_INDEX)
            .execute(&mut *connection)
            .await?;
        sqlx::query(V38_ACTIVE_SUBAGENT_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    if existing_column_count(
        connection,
        "proj_runs",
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
            .await?;
        sqlx::query(V38_STANDING_QUIET_INDEX)
            .execute(&mut *connection)
            .await?;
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
pub(super) async fn ensure_v40_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "usage_records").await? {
        return Ok(());
    }
    for statement in V40_SCHEMA {
        sqlx::query(*statement).execute(&mut *connection).await?;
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
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() \
               AND table_name = 'compute_usage_records' \
               AND column_name = $1",
        )
        .bind(column)
        .fetch_optional(&mut *connection)
        .await?;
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
        .await?;
    }
    Ok(())
}

/// Creates the additive schema 41 external channel tables without changing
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
        sqlx::query(*statement).execute(&mut *connection).await?;
    }
    Ok(())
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
async fn reset_stale_manifest_markers(
    connection: &mut PgConnection,
    file_scopes_present: bool,
    message_cursors_present: bool,
) -> Result<(), SchemaError> {
    if !table_exists(connection, "meta").await? {
        return Ok(());
    }
    let owner: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *connection)
        .await?;
    let owner = quote_pg_identifier(&owner);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE POLICY neha_projection_marker_reset ON meta FOR ALL TO {owner} \
         USING (true) WITH CHECK (true)"
    )))
    .execute(&mut *connection)
    .await?;
    let mut stale = Vec::new();
    if !file_scopes_present {
        // Manifest 3 promised the File-scope table; manifests 4 through 14
        // promise every additive projection, so none can certify a missing one.
        stale.push("'3'");
        stale.push("'4'");
        stale.push("'5'");
        stale.push("'6'");
        stale.push("'7'");
        stale.push("'8'");
        stale.push("'9'");
        stale.push("'10'");
        stale.push("'11'");
        stale.push("'12'");
        stale.push("'13'");
        stale.push("'14'");
        stale.push("'15'");
    }
    if !message_cursors_present {
        for version in [
            "'4'", "'5'", "'6'", "'7'", "'8'", "'9'", "'10'", "'11'", "'12'", "'13'", "'14'",
            "'15'",
        ] {
            if !stale.contains(&version) {
                stale.push(version);
            }
        }
    }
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
    .await?;
    sqlx::query("DROP POLICY neha_projection_marker_reset ON meta")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Adds Standing Work history order without advancing either schema baseline.
async fn ensure_v38_standing_history_column(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if table_exists(connection, "proj_standing_firings").await? {
        sqlx::query("ALTER TABLE proj_standing_firings ADD COLUMN IF NOT EXISTS seq BIGINT")
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Adds the ready Task index once an expanded legacy projection has its columns.
async fn ensure_v38_task_index(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if existing_column_count(
        connection,
        "proj_tasks",
        &["group_id", "task_id", "state", "active_run_id"],
    )
    .await?
        == 4
    {
        sqlx::query(V38_TASK_READY_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Adds Watcher baseline identity without advancing either schema baseline.
async fn ensure_v38_columns(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "proj_runs").await? {
        return Ok(());
    }
    let mut alters = String::new();
    for (column, definition) in V38_RUN_BASELINE_COLUMN_SCHEMA {
        alters.push_str(&format!(
            "ALTER TABLE proj_runs ADD COLUMN IF NOT EXISTS {column} {definition};\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(alters))
        .execute(&mut *connection)
        .await?;
    if existing_column_count(
        connection,
        "proj_runs",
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
            .await?;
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
            .await?;
    }
    Ok(())
}

/// Adds the partial File-carrier index only after a legacy projection has all
/// of its lookup columns. An earlier full index is replaced on convergence.
async fn ensure_v37_search_index(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if existing_column_count(connection, "proj_messages", &["chat_id", "file_id", "seq"]).await?
        == 3
    {
        let definition: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.pg_get_indexdef(c.oid) \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'proj_messages_chat_file_seq' \
               AND c.relkind IN ('i', 'I')",
        )
        .fetch_optional(&mut *connection)
        .await?;
        if definition.is_some_and(|sql| !sql.to_ascii_uppercase().contains("FILE_ID IS NOT NULL")) {
            sqlx::query("DROP INDEX proj_messages_chat_file_seq")
                .execute(&mut *connection)
                .await?;
        }
        sqlx::query(V37_SEARCH_INDEX)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Adds the entity prefix index to an already expanded v37 table without
/// changing either schema baseline. This runs on the owner connection; RLS and
/// runtime-role DDL privileges are irrelevant to index creation.
pub(super) async fn ensure_v37_entity_index(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    sqlx::query(V37_ENTITY_INDEX)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Adds the Cluster placement tables without rewriting an existing baseline.
pub(super) async fn ensure_cluster_schema(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false, app_version TEXT);\n\
         ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT;\n\
         CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL);\n\
         CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at);\n\
         ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS owner_pod_id UUID;\n\
         ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS draining BOOLEAN NOT NULL DEFAULT false;\n\
         CREATE TABLE IF NOT EXISTS space_worker_cleanups (space_id UUID PRIMARY KEY, epoch BIGINT NOT NULL, keep_data BOOLEAN NOT NULL, created_at BIGINT NOT NULL);\n\
         ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT;\n\
         UPDATE neha_schema SET min_reader_version = version WHERE min_reader_version IS NULL;\n\
         ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false;\n\
         ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT;\n\
         UPDATE host_schema SET min_reader_version = version WHERE min_reader_version IS NULL;\n\
         CREATE TABLE IF NOT EXISTS auth_state (kind TEXT NOT NULL, key TEXT NOT NULL, value BYTEA NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(kind, key));\n\
         CREATE INDEX IF NOT EXISTS auth_state_expires ON auth_state(expires_at);\n\
         CREATE TABLE IF NOT EXISTS rate_limit_attempts (id BIGSERIAL PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, at BIGINT NOT NULL);\n\
         CREATE INDEX IF NOT EXISTS rate_limit_attempts_key ON rate_limit_attempts(kind, key, at);\n\
         CREATE INDEX IF NOT EXISTS rate_limit_attempts_kind ON rate_limit_attempts(kind, at);\n\
         CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version);\n",
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Grants the optional read-only migration catalog role access to Space ids.
///
/// The role is a normal NOSUPERUSER/NOBYPASSRLS login. A permissive SELECT
/// policy lets it enumerate ids without weakening the runtime role's forced
/// row-level security. Standalone deployments that do not run `migrate-db` can
/// omit the role; initialization only emits an actionable warning.
pub(super) async fn ensure_migrate_reader(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let role: Option<(bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = $1",
    )
    .bind(MIGRATE_READER)
    .fetch_optional(&mut *connection)
    .await?;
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
        .await?;
    let schema = quote_pg_identifier(&schema);
    let mut script = format!("GRANT USAGE ON SCHEMA {schema} TO {MIGRATE_READER};\n");
    let has_legacy_snapshots = table_exists(connection, "space_snapshots").await?;
    for table in MIGRATE_READER_TABLES
        .into_iter()
        .chain(has_legacy_snapshots.then_some("space_snapshots"))
    {
        let policy = format!("{table}_migrate_read");
        script.push_str(&format!(
            "GRANT SELECT ON {schema}.{table} TO {MIGRATE_READER};\n\
             DO $neha$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_policy p \
                 JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() AND c.relname = '{table}' AND p.polname = '{policy}') THEN \
                 CREATE POLICY {policy} ON {table} FOR SELECT TO {MIGRATE_READER} USING (true); \
               END IF; \
             END $neha$;\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

pub(super) fn quote_pg_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// The runtime role named by `NEHA_PG_RUNTIME_ROLE`, when one is configured.
pub(super) fn configured_runtime_role() -> Result<Option<String>, SchemaError> {
    let Some(role) = std::env::var("NEHA_PG_RUNTIME_ROLE").ok() else {
        return Ok(None);
    };
    if !valid_role(&role) {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "NEHA_PG_RUNTIME_ROLE must be a simple SQL identifier".into(),
        )));
    }
    Ok(Some(role))
}

pub(super) async fn grant_runtime_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    grant_gateway_role(connection).await?;
    let Some(role) = configured_runtime_role()? else {
        return Ok(());
    };
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let current_schema = quote_pg_identifier(&current_schema);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {role};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {current_schema} TO {role};\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {current_schema} TO {role};\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {current_schema} TO {role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {role};\n"
    )))
    .execute(&mut *connection)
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
        .await?;
    }
    Ok(())
}

pub(super) async fn event_guard_finalized(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    let finalized: Option<bool> =
        sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_optional(&mut *connection)
            .await?;
    Ok(finalized.unwrap_or(false))
}

async fn mark_event_guard_finalized(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    sqlx::query("UPDATE neha_schema SET event_guard_finalized = true")
        .execute(&mut *connection)
        .await?;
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
pub(super) async fn finalize_event_delete_guard(
    connection: &mut PgConnection,
    require_runtime_role: bool,
) -> Result<(), SchemaError> {
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let current_schema = quote_pg_identifier(&current_schema);
    // PUBLIC never keeps direct event mutation, even when this owner
    // connection names no runtime role.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await?;
    let role = configured_runtime_role()?;
    if require_runtime_role && role.is_none() {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "finalizing the event-delete guard requires NEHA_PG_RUNTIME_ROLE; the runtime role's direct UPDATE/DELETE on events cannot be revoked without it"
                .into(),
        )));
    }
    if let Some(role) = role {
        revoke_runtime_event_mutation(connection, &current_schema, &role).await?;
    }
    mark_event_guard_finalized(connection).await?;
    Ok(())
}

/// Re-applies the finalized ACL after a code path restores broad runtime
/// grants. Nothing changes until the durable marker says finalization ran, so a
/// shared schema 39 remains compatible with an N-1 binary.
pub(super) async fn preserve_finalized_event_delete_guard(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if !event_guard_finalized(connection).await? {
        return Ok(());
    }
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let current_schema = quote_pg_identifier(&current_schema);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await?;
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
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM {role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {role};\n"
    )))
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Creates the owner-owned function that is the only path deleting event rows.
///
/// Once contract finalizes the guard ACL, the runtime role may append events
/// but never update or delete them. An expired-Space purge and
/// `migrate-db --resume` clear history through this `SECURITY DEFINER` function
/// instead of a raw `DELETE FROM events`.
///
/// The function re-checks the transaction's `neha.space_id` scope against the
/// target and requires either a draining Space lease (purge) or an explicit
/// transaction-local `neha.migration_resume = 'events'` scope (offline
/// migration). The runtime process runs trusted code and could set the migration
/// GUC itself, so this is defense in depth against a missing or reordered
/// application check, not an authorization boundary against the runtime binary.
pub(super) async fn ensure_event_delete_guard(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let schema = quote_pg_identifier(&schema);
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
           IF NOT draining \
              AND current_setting('neha.migration_resume', true) IS DISTINCT FROM 'events' THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events: the Space is not draining and no migration resume scope is set'; \
           END IF; \
           DELETE FROM events WHERE space_id = target_space; \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_purge_space_events(UUID) FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Grants the separate Gateway role only the metadata needed for routing.
async fn grant_gateway_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = std::env::var("NEHA_PG_GATEWAY_ROLE").unwrap_or_else(|_| "neha_gateway".to_owned());
    if !valid_role(&role) {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "NEHA_PG_GATEWAY_ROLE must be a simple SQL identifier".into(),
        )));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(&role)
            .fetch_one(&mut *connection)
            .await?;
    if !exists {
        return Ok(());
    }
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let current_schema = quote_pg_identifier(&current_schema);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {role};\n\
         GRANT SELECT ON cluster_nodes, host_spaces, space_leases TO {role};\n\
         DROP POLICY IF EXISTS neha_gateway_routing ON space_leases;\n\
         CREATE POLICY neha_gateway_routing ON space_leases FOR SELECT TO {role} USING (true);\n"
    )))
    .execute(&mut *connection)
    .await?;
    Ok(())
}

fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && role.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        })
}

async fn baseline_versions(
    connection: &mut PgConnection,
    space_table: &str,
    host_table: &str,
) -> Result<(Option<i64>, Option<i64>), SchemaError> {
    let probe = [space_table, host_table];
    let present: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f')",
    )
    .bind(&probe[..])
    .fetch_all(&mut *connection)
    .await?;
    let mut versions = [None, None];
    for (slot, table) in [space_table, host_table].into_iter().enumerate() {
        if !present.iter().any(|name| name == table) {
            continue;
        }
        let version: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
                .fetch_one(&mut *connection)
                .await?;
        versions[slot] = Some(version);
    }
    Ok((versions[0], versions[1]))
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

pub(crate) async fn v37_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V37_TABLES).await? != V37_TABLES.len() {
        return Ok(false);
    }
    let columns: [&str; V37_RUN_COLUMN_SCHEMA.len()] =
        std::array::from_fn(|index| V37_RUN_COLUMN_SCHEMA[index].0);
    Ok(existing_column_count(connection, "proj_runs", &columns).await? == columns.len())
}

pub(crate) async fn v38_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    // The File-scope projection is a runtime read model: a Pod that starts
    // without the owner URL cannot create it, so admission must refuse an old
    // database and point the operator at `migrate-schema --expand`.
    let tables: Vec<&str> = V38_TABLES
        .into_iter()
        .chain(V38_PROJECTION_TABLES)
        .collect();
    if existing_table_count(connection, &tables).await? != tables.len() {
        return Ok(false);
    }
    let columns: [&str; V38_RUN_BASELINE_COLUMN_SCHEMA.len()] =
        std::array::from_fn(|index| V38_RUN_BASELINE_COLUMN_SCHEMA[index].0);
    if existing_column_count(connection, "proj_runs", &columns).await? != columns.len() {
        return Ok(false);
    }
    column_exists(connection, "proj_standing_firings", "seq").await
}

pub(crate) async fn v40_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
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

pub(crate) async fn v42_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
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

async fn check_version(
    connection: &mut PgConnection,
    table: &str,
    supported: i64,
) -> Result<(), SchemaError> {
    let stored: Option<i64> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_optional(&mut *connection)
            .await?;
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
        .await?;
    }
    Ok(())
}

pub(super) async fn enable_space_security(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let existing_retired = existing_tables(connection, &RETIRED_SPACE_TABLES).await?;
    if !existing_retired.is_empty() {
        // Drop any legacy assignment triggers on retired Space tables BEFORE
        // `SPACE_SECURITY_SQL` drops `neha_assign_space_id()`, and keep forced
        // RLS on pre-contract v37/v38 databases until `--contract` drops them.
        let mut retired_sql = String::new();
        for table in RETIRED_SPACE_TABLES {
            if existing_retired.iter().any(|name| name == table) {
                retired_sql.push_str(&format!(
                    "ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;\n\
                     ALTER TABLE {table} FORCE ROW LEVEL SECURITY;\n\
                     DROP POLICY IF EXISTS neha_space_isolation ON {table};\n\
                     CREATE POLICY neha_space_isolation ON {table} \
                     USING (space_id = neha_current_space_id()) \
                     WITH CHECK (space_id = neha_current_space_id());\n\
                     DROP TRIGGER IF EXISTS neha_assign_space_id ON {table};\n"
                ));
            }
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(retired_sql))
            .execute(&mut *connection)
            .await?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(SPACE_SECURITY_SQL.as_str()))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        BASELINE_V36_TABLE_NAMES, HOST_SCHEMA, HOST_V12_DIRECTORY_INDEXES, RETIRED_SPACE_TABLES,
        SPACE_SCHEMA, SPACE_TABLES, V37_ENTITY_INDEX, V37_EVENT_INDEX, V37_SCHEMA,
        V37_SEARCH_INDEX, V38_ACTIVE_BOT_INDEX, V38_ACTIVE_SUBAGENT_INDEX,
        V38_PENDING_DELIVERY_INDEX, V38_RUN_HISTORY_INDEX, V38_RUN_SEQ_INDEX, V38_SCHEMA,
        V38_STANDING_ACTIVE_INDEX, V38_STANDING_BASELINE_INDEX, V38_STANDING_QUIET_INDEX,
        V38_SUBAGENT_HISTORY_INDEX, V38_SUBAGENT_THREAD_INDEX, V38_TASK_READY_INDEX, V40_SCHEMA,
        V42_SCHEMA,
    };
    use crate::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES,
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
               AND indexname = 'proj_messages_chat_file_seq'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(
            carrier.to_ascii_uppercase().contains("FILE_ID IS NOT NULL"),
            "{carrier}"
        );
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
        let v41_start = v40_start + V40_TABLES.len();
        assert_eq!(&SPACE_TABLES[v40_start..v41_start], V40_TABLES);
        assert_eq!(&SPACE_TABLES[v41_start..SPACE_TABLES.len() - 1], V42_TABLES);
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
                .find(|statement| {
                    let prefix = format!("CREATE TABLE IF NOT EXISTS {table} (");
                    statement.starts_with(&prefix)
                })
                .unwrap_or_else(|| panic!("missing baseline table {table}"));
            assert!(statement.contains(&format!("{table} (space_id UUID")));
        }
        for statement in HOST_SCHEMA {
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS accounts"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS sessions"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS spaces"));
        }
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Column {
        data_type: String,
        not_null: bool,
    }

    #[derive(Clone, Debug, Default, Eq, PartialEq)]
    struct TableShape {
        columns: BTreeMap<String, Column>,
        key: Vec<String>,
        unique: Vec<Vec<String>>,
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct IndexShape {
        table: String,
        columns: Vec<String>,
        predicate: Option<String>,
        unique: bool,
        expression: bool,
    }

    /// SQLite and PostgreSQL spell the same portable column differently.
    fn portable_type(data_type: &str) -> String {
        match data_type.trim().to_ascii_uppercase().as_str() {
            "INTEGER" | "BIGINT" => "INTEGER".to_owned(),
            "BLOB" | "BYTEA" => "BLOB".to_owned(),
            other => other.to_owned(),
        }
    }

    fn normalize_expression(expression: &str) -> String {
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
        let (table, rest) = body.split_once('(')?;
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
    fn index_expressions(statement: &str) -> Vec<String> {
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

    fn postgres_tables(statements: &[&str]) -> BTreeMap<String, TableShape> {
        statements
            .iter()
            .filter_map(|statement| {
                statement
                    .strip_prefix("CREATE TABLE IF NOT EXISTS ")
                    .map(|_| table_shape(statement))
            })
            .collect()
    }

    fn postgres_indexes(statements: &[&str]) -> BTreeMap<String, IndexShape> {
        statements
            .iter()
            .filter_map(|statement| index_shape(statement))
            .collect()
    }

    fn sqlite_table_shape(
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

    fn compare_tables(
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

    /// The Space and Host catalogs must stay shape-compatible across both SQL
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
            sqlite_tables.contains_key("proj_messages_fts"),
            "SQLite keeps its FTS5 search table"
        );

        let pg_table_statements: Vec<&str> = SPACE_SCHEMA
            .iter()
            .chain(V37_SCHEMA)
            .chain(V38_SCHEMA)
            .chain(V40_SCHEMA)
            .chain(V42_SCHEMA)
            .copied()
            .collect();
        let mut postgres_space_tables = postgres_tables(&pg_table_statements);
        let mut pg_index_statements = pg_table_statements.clone();
        pg_index_statements.extend([
            V37_EVENT_INDEX,
            V37_SEARCH_INDEX,
            V37_ENTITY_INDEX,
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
                name.starts_with("proj_messages_fts"),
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
        const SPACE_PG_ONLY_INDEXES: [(&str, &str); 2] = [
            (
                "account_identities_subject",
                "SQLite enforces the pair through its table-level UNIQUE constraint",
            ),
            (
                "space_entities_entity_c",
                "the COLLATE \"C\" prefix index has no SQLite equivalent",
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

        // Host tables use different names where a Space table took the plain
        // name first. The six mappings below are the complete exception list.
        let directory = tempfile::tempdir().unwrap();
        let host = crate::hosting::store::sqlite::schema_snapshot(directory.path()).await;
        let postgres_host_tables = postgres_tables(HOST_SCHEMA);
        let mut host_index_statements: Vec<&str> = HOST_SCHEMA.to_vec();
        host_index_statements.extend(HOST_V12_DIRECTORY_INDEXES);
        let postgres_host_indexes = postgres_indexes(&host_index_statements);
        const HOST_TABLE_RENAMES: [(&str, &str); 6] = [
            ("host_accounts", "accounts"),
            ("host_sessions", "sessions"),
            ("host_spaces", "spaces"),
            ("host_passkeys", "passkeys"),
            ("host_authenticators", "authenticators"),
            ("host_device_logins", "device_logins"),
        ];
        const PG_ONLY_HOST_TABLES: [&str; 3] = ["host_schema", "auth_state", "rate_limit_attempts"];
        for table in PG_ONLY_HOST_TABLES {
            assert!(
                postgres_host_tables.contains_key(table),
                "PostgreSQL must keep its server-local {table} table"
            );
        }
        for (pg_name, pg) in &postgres_host_tables {
            if PG_ONLY_HOST_TABLES.contains(&pg_name.as_str()) {
                continue;
            }
            let sqlite_name = HOST_TABLE_RENAMES
                .iter()
                .find(|(name, _)| name == pg_name)
                .map(|(_, sqlite_name)| *sqlite_name)
                .unwrap_or(pg_name.as_str());
            let rows = host
                .tables
                .get(sqlite_name)
                .unwrap_or_else(|| panic!("SQLite is missing the Host table {sqlite_name}"));
            let unique = host.unique.get(sqlite_name).cloned().unwrap_or_default();
            let sqlite = sqlite_table_shape(rows, unique);
            compare_tables(&format!("Host {sqlite_name}"), &sqlite, pg, false, &[]);
        }
        assert_eq!(
            host.tables.len(),
            postgres_host_tables.len() - PG_ONLY_HOST_TABLES.len(),
            "every SQLite Host table is mapped from a PostgreSQL one"
        );

        const HOST_INDEX_RENAMES: [(&str, &str); 3] = [
            ("host_accounts_username", "accounts_username"),
            ("host_spaces_owner", "spaces_owner"),
            ("host_device_logins_code_hash", "device_logins_code_hash"),
        ];
        const HOST_PG_ONLY_INDEXES: [(&str, &str); 1] = [(
            "host_passkeys_account",
            "the SQLite Host table scans its small passkey set instead",
        )];
        const HOST_EXPRESSION_INDEXES: [(&str, &str, &str); 1] = [(
            "host_accounts_username",
            "accounts_username",
            "lower(username)",
        )];
        let mut host_sqlite_indexes = BTreeMap::new();
        for (name, table, columns, predicate, sql, unique) in &host.indexes {
            host_sqlite_indexes.insert(
                name.clone(),
                (
                    table.clone(),
                    columns.clone(),
                    predicate.clone(),
                    sql.clone(),
                    *unique,
                ),
            );
        }
        let mut matched_host_sqlite = std::collections::BTreeSet::new();
        for (pg_name, pg) in &postgres_host_indexes {
            if PG_ONLY_HOST_TABLES.contains(&pg.table.as_str()) {
                continue;
            }
            let renamed = HOST_INDEX_RENAMES
                .iter()
                .find(|(name, _)| name == pg_name)
                .map(|(_, sqlite_name)| *sqlite_name);
            let sqlite_name = renamed.unwrap_or(pg_name.as_str());
            let Some((table, columns, predicate, sql, unique)) =
                host_sqlite_indexes.get(sqlite_name)
            else {
                assert!(
                    HOST_PG_ONLY_INDEXES
                        .iter()
                        .any(|(name, _)| *name == pg_name.as_str()),
                    "PostgreSQL Host index {pg_name} has no SQLite counterpart"
                );
                continue;
            };
            matched_host_sqlite.insert(sqlite_name.to_owned());
            let sqlite_table = HOST_TABLE_RENAMES
                .iter()
                .find(|(name, _)| *name == pg.table)
                .map(|(_, sqlite_name)| *sqlite_name)
                .unwrap_or(pg.table.as_str());
            assert_eq!(sqlite_table, table, "{pg_name} table");
            assert_eq!(&pg.predicate, predicate, "{pg_name} predicate");
            assert_eq!(&pg.unique, unique, "{pg_name} uniqueness");
            if let Some((_, _, expression)) = HOST_EXPRESSION_INDEXES
                .iter()
                .find(|(name, _, _)| *name == pg_name.as_str())
            {
                assert_eq!(
                    pg.columns,
                    vec![normalize_expression(expression)],
                    "{pg_name} expression key"
                );
                assert_eq!(
                    index_expressions(sql),
                    vec![normalize_expression(expression)],
                    "{sqlite_name} must index the complete expression {expression}: {sql}"
                );
            } else {
                let sqlite_columns: Vec<String> = columns
                    .iter()
                    .map(|column| {
                        column
                            .clone()
                            .unwrap_or_else(|| panic!("unexpected expression in {sql}"))
                    })
                    .collect();
                assert_eq!(pg.columns, sqlite_columns, "{pg_name} columns");
            }
        }
        let unmatched_host_sqlite: Vec<&String> = host_sqlite_indexes
            .keys()
            .filter(|name| !matched_host_sqlite.contains(name.as_str()))
            .collect();
        assert!(
            unmatched_host_sqlite.is_empty(),
            "SQLite-only Host indexes are not on a whitelist: {unmatched_host_sqlite:?}"
        );
    }

    #[tokio::test]
    async fn postgres_baseline_gains_the_automation_column() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        sqlx::query("ALTER TABLE proj_messages DROP COLUMN IF EXISTS automation_json")
            .execute(&mut *connection)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'proj_messages' \
               AND column_name = 'automation_json'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 0, "the fixture starts without the additive column");

        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'proj_messages' \
               AND column_name = 'automation_json'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            count, 1,
            "an existing baseline gains the column, idempotently"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_task_ready_index_is_fresh_expanded_and_legacy_guarded() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(count, 1, "a fresh schema has the ready Task index");

        sqlx::query("DROP INDEX proj_tasks_group_ready")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            count, 1,
            "an expanded current schema is repaired idempotently"
        );

        sqlx::query("DROP INDEX proj_tasks_group_ready")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_tasks_active_run")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE proj_tasks DROP COLUMN active_run_id")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            count, 0,
            "a legacy projection has no active_run_id to index"
        );

        sqlx::query("ALTER TABLE proj_tasks ADD COLUMN active_run_id TEXT")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_tasks_group_ready'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        let predicate = definition.to_ascii_uppercase();
        assert!(predicate.contains("STATE = 'READY'"), "{definition}");
        assert!(predicate.contains("ACTIVE_RUN_ID IS NULL"), "{definition}");
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_unsynced_deployment_usage_index_is_fresh_and_idempotently_repaired() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'usage_records_unsynced_deployment'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            count, 1,
            "a fresh v38 schema has usage_records_unsynced_deployment"
        );

        sqlx::query("DROP INDEX usage_records_unsynced_deployment")
            .execute(&mut *connection)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        super::ensure_v38_schema(&mut connection).await.unwrap();
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'usage_records_unsynced_deployment'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        let upper = definition.to_ascii_uppercase();
        assert!(upper.contains("SPACE_ID"), "{definition}");
        assert!(upper.contains("CREATED_AT"), "{definition}");
        assert!(
            upper.contains("PROVIDER_SCOPE") && upper.contains("DEPLOYMENT"),
            "{definition}"
        );
        assert!(upper.contains("DEPLOYMENT_SYNCED = 0"), "{definition}");
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_message_carrier_index_waits_for_legacy_columns_and_is_idempotent() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use sqlx::Connection as _;

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("DROP INDEX IF EXISTS proj_messages_chat_file_seq")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE proj_messages DROP COLUMN file_id")
            .execute(&mut *transaction)
            .await
            .unwrap();

        super::ensure_v37_schema(&mut transaction).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_messages_chat_file_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(indexes, 0, "legacy messages have no file_id to index");

        sqlx::query("ALTER TABLE proj_messages ADD COLUMN file_id TEXT")
            .execute(&mut *transaction)
            .await
            .unwrap();
        super::ensure_v37_schema(&mut transaction).await.unwrap();
        super::ensure_v37_schema(&mut transaction).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_messages_chat_file_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(indexes, 1);
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_messages_chat_file_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert!(
            definition
                .to_ascii_uppercase()
                .contains("FILE_ID IS NOT NULL"),
            "{definition}"
        );

        sqlx::query("DROP INDEX proj_messages_chat_file_seq")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "CREATE INDEX proj_messages_chat_file_seq \
             ON proj_messages(space_id, chat_id, file_id, seq)",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        super::ensure_v37_schema(&mut transaction).await.unwrap();
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_messages_chat_file_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert!(
            definition
                .to_ascii_uppercase()
                .contains("FILE_ID IS NOT NULL"),
            "the old full index was not replaced: {definition}"
        );
        transaction.commit().await.unwrap();
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_v38_with_missing_expanded_objects_requires_expand() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_search_indexes(&mut connection).await;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 2)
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
                "ALTER TABLE proj_runs DROP COLUMN IF EXISTS {column}"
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
        drop(connection);
        let error = crate::postgres::verify_schema_versions(&_pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let error = super::initialize(&admin).await.unwrap_err();
        assert!(
            matches!(
                &error,
                super::SchemaError::Database(sqlx::Error::Configuration(message))
                    if message.to_string().contains("migrate-schema --expand")
            ),
            "{error}"
        );
        let mut connection = admin.acquire().await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'proj_runs' \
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
        crate::postgres::migrate_schema::expand(&mut connection)
            .await
            .unwrap();
        drop(connection);
        super::initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_search_indexes(&mut connection).await;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns              WHERE table_schema = current_schema() AND table_name = 'proj_runs'              AND column_name = ANY($1)",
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
        {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
    }
    #[tokio::test]
    async fn postgres_ensure_adds_expanded_run_columns_idempotently() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use sqlx::Connection as _;

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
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
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE proj_runs DROP COLUMN IF EXISTS {column}"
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
                 WHERE table_schema = current_schema() AND table_name = 'proj_runs' \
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
             WHERE table_schema = current_schema() AND table_name = 'proj_runs' \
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
        ] {
            let shape: (String, String, Option<String>) = sqlx::query_as(
                "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'proj_runs' \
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
               AND indexname = 'proj_runs_standing_baseline'",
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
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_standing_firing_seq_is_fresh_expanded_legacy_guarded_and_idempotent() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use sqlx::Connection as _;

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        async fn shape(
            connection: &mut sqlx::postgres::PgConnection,
        ) -> (String, String, Option<String>) {
            sqlx::query_as::<_, (String, String, Option<String>)>(
                "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'proj_standing_firings' \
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
            "INSERT INTO proj_standing_firings \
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
        sqlx::query("ALTER TABLE proj_standing_firings DROP COLUMN seq")
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert!(!super::v38_tables_present(&mut transaction).await.unwrap());

        super::ensure_v38_schema(&mut transaction).await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();

        assert_eq!(
            shape(&mut transaction).await,
            ("bigint".to_owned(), "YES".to_owned(), None)
        );
        let legacy_seq: Option<i64> = sqlx::query_scalar(
            "SELECT seq FROM proj_standing_firings WHERE space_id = $1 AND work_id = 'work'",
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

        sqlx::query("DROP TABLE proj_standing_firings")
            .execute(&mut *transaction)
            .await
            .unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_standing_firings') IS NOT NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(!present, "a legacy partial schema stays partial");
        transaction.commit().await.unwrap();
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_event_kind_index_waits_for_the_legacy_kind_column() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use sqlx::Connection as _;

        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("DROP INDEX IF EXISTS events_kind_seq")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE events DROP COLUMN kind")
            .execute(&mut *transaction)
            .await
            .unwrap();

        super::ensure_v37_schema(&mut transaction).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'events_kind_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(indexes, 0, "legacy events has no kind column to index");

        sqlx::query("ALTER TABLE events ADD COLUMN kind TEXT NOT NULL DEFAULT 'legacy'")
            .execute(&mut *transaction)
            .await
            .unwrap();
        super::ensure_v37_schema(&mut transaction).await.unwrap();
        super::ensure_v37_schema(&mut transaction).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'events_kind_seq'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(indexes, 1);
        transaction.commit().await.unwrap();
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_runtime_refuses_missing_subagent_columns_with_expand_hint() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE proj_runs DROP COLUMN subagent")
            .execute(&admin)
            .await
            .unwrap();

        let error = crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_host_v11_baseline_requires_expand_and_preserves_rows() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let account_id = neha::id::Id::new().to_string();
        let session_id = neha::id::Id::new().to_string();
        let invitation_id = neha::id::Id::new().to_string();
        let space_id = neha::id::Id::new().to_string();
        let token_hash = [7_u8; 32];
        let invitation_token = "a".repeat(43);
        let invitation_hash = crate::hosting::store::hash_token(&invitation_token);
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO host_accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, status, \
              email_verified, created_at) \
             VALUES ($1, 'owner@example.com', 'Owner', 'hash', 1, 3, 'active', 1, $2)",
        )
        .bind(&account_id)
        .bind(now)
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES ($1, $2, $3, 'cli', 'Workstation', $4, $4)",
        )
        .bind(&session_id)
        .bind(token_hash.as_slice())
        .bind(&account_id)
        .bind(now)
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&invitation_id)
        .bind(invitation_hash.as_slice())
        .bind(&space_id)
        .bind(&account_id)
        .bind(now - 1)
        .bind(now + 60_000_000)
        .execute(&admin)
        .await
        .unwrap();
        for statement in [
            "DROP TABLE IF EXISTS host_deployment_usage",
            "DROP TABLE IF EXISTS host_space_credit_grants",
            "DROP TABLE IF EXISTS host_account_initial_credits",
            "DROP TABLE IF EXISTS host_space_credits",
            "DROP TABLE IF EXISTS host_models",
            "DROP TABLE IF EXISTS host_providers",
            "DROP TABLE IF EXISTS host_deployment_config",
            "DROP TABLE IF EXISTS host_device_logins",
            "DROP TABLE IF EXISTS host_authenticators",
            "DROP TABLE IF EXISTS host_passkeys",
            "UPDATE host_schema SET version = 11, min_reader_version = 11",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }

        let mut connection = admin.acquire().await.unwrap();
        assert!(
            super::host_v11_schema_present(&mut connection)
                .await
                .unwrap()
        );
        assert!(
            !super::host_v12_schema_present(&mut connection)
                .await
                .unwrap()
        );
        drop(connection);
        let error = super::initialize(&admin).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        let error = crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );

        let mut connection = admin.acquire().await.unwrap();
        crate::postgres::migrate_schema::expand(&mut connection)
            .await
            .unwrap();
        let expanded: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(expanded, (11, 11));
        // The production expand command grants newly added tables through
        // NEHA_PG_RUNTIME_ROLE. This fixture connects directly as the owner
        // without that environment setting, so grant its fixed runtime role
        // the same privileges before opening the restricted pool.
        sqlx::query(
            "GRANT SELECT, INSERT, UPDATE, DELETE \
             ON host_passkeys, host_authenticators, host_device_logins, \
                host_deployment_config, host_providers, host_models, \
                host_space_credits, host_account_initial_credits, \
                host_space_credit_grants, host_deployment_usage TO neha_runtime",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        drop(connection);
        crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap();
        super::initialize(&admin).await.unwrap();
        let host_after_start: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        let space_after_start: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(host_after_start, (11, 11));
        assert_eq!(
            space_after_start,
            (crate::schema::SCHEMA_VERSION, crate::schema::SCHEMA_VERSION)
        );
        super::initialize(&admin).await.unwrap();
        let host_after_restart: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        let space_after_restart: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(host_after_restart, host_after_start);
        assert_eq!(space_after_restart, space_after_start);

        let host = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap();
        assert_eq!(host.schema_version(), 11);
        let account = host
            .account(account_id.parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(account.email.as_deref(), Some("owner@example.com"));
        assert_eq!(account.username, None);
        let (_, session) = host.authenticate(&token_hash).await.unwrap().unwrap();
        assert_eq!(session.id.to_string(), session_id);
        assert_eq!(session.kind, "cli");
        assert_eq!(session.name, "Workstation");
        assert_eq!(session.passkey_id, None);
        let invitation = host
            .space_invitation(&invitation_token)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(invitation.id.to_string(), invitation_id);
        assert_eq!(invitation.label, None);
        host.create_local_account("local", "Local", "hash", false, 1)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_host_v10_without_v11_objects_is_refused() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        for statement in [
            "DROP TABLE IF EXISTS host_deployment_usage",
            "DROP TABLE IF EXISTS host_space_credit_grants",
            "DROP TABLE IF EXISTS host_account_initial_credits",
            "DROP TABLE IF EXISTS host_space_credits",
            "DROP TABLE IF EXISTS host_models",
            "DROP TABLE IF EXISTS host_providers",
            "DROP TABLE IF EXISTS host_deployment_config",
            "DROP TABLE IF EXISTS host_device_logins",
            "DROP TABLE IF EXISTS host_authenticators",
            "DROP TABLE IF EXISTS host_passkeys",
            "DROP INDEX IF EXISTS host_accounts_username",
            "ALTER TABLE host_accounts DROP CONSTRAINT IF EXISTS host_accounts_identifier",
            "ALTER TABLE host_accounts DROP COLUMN IF EXISTS username",
            "ALTER TABLE host_accounts ALTER COLUMN email SET NOT NULL",
            "ALTER TABLE host_sessions DROP COLUMN IF EXISTS passkey_id",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS label",
            "UPDATE host_schema SET version = 10, min_reader_version = 10",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        let error = super::initialize(&admin).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        let error = crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_host_v10_with_v11_objects_expands_to_v12_without_advancing() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        for statement in [
            "DROP TABLE IF EXISTS host_deployment_usage",
            "DROP TABLE IF EXISTS host_space_credit_grants",
            "DROP TABLE IF EXISTS host_account_initial_credits",
            "DROP TABLE IF EXISTS host_space_credits",
            "DROP TABLE IF EXISTS host_models",
            "DROP TABLE IF EXISTS host_providers",
            "DROP TABLE IF EXISTS host_deployment_config",
            "DROP TABLE IF EXISTS host_device_logins",
            "DROP TABLE IF EXISTS host_authenticators",
            "DROP TABLE IF EXISTS host_passkeys",
            "UPDATE host_schema SET version = 10, min_reader_version = 10",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        let mut connection = admin.acquire().await.unwrap();
        assert!(
            super::host_v11_schema_present(&mut connection)
                .await
                .unwrap()
        );
        assert!(
            !super::host_v12_schema_present(&mut connection)
                .await
                .unwrap()
        );
        drop(connection);
        assert!(super::initialize(&admin).await.is_err());
        assert!(
            crate::postgres::verify_schema_versions(&pool)
                .await
                .is_err()
        );

        let mut connection = admin.acquire().await.unwrap();
        crate::postgres::migrate_schema::expand(&mut connection)
            .await
            .unwrap();
        sqlx::query(
            "GRANT SELECT, INSERT, UPDATE, DELETE \
             ON host_passkeys, host_authenticators, host_device_logins, \
                host_deployment_config, host_providers, host_models, \
                host_space_credits, host_account_initial_credits, \
                host_space_credit_grants, host_deployment_usage TO neha_runtime",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        drop(connection);
        crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap();
        super::initialize(&admin).await.unwrap();
        let versions: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(versions, (10, 10));
        let host = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap();
        assert_eq!(host.schema_version(), 10);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_expands_file_scopes_with_forced_rls_and_resets_old_markers() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();

        let key: Vec<String> = sqlx::query_scalar(
            "SELECT a.attname FROM pg_index i \
             JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'proj_file_scopes'::regclass AND i.indisprimary \
             ORDER BY a.attnum",
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(key, ["space_id", "chat_id", "file_id"]);
        let (rls, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
             WHERE oid = 'proj_file_scopes'::regclass",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(rls && forced, "the File-scope projection must force RLS");
        let policies: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = current_schema() AND tablename = 'proj_file_scopes' \
             AND policyname = 'neha_space_isolation'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(policies, 1);

        // A marker written before this table existed must be dropped when the
        // expansion creates it, so the next Space open rebuilds from seq0.
        let space = neha::id::Id::new();
        crate::postgres::space_raw_query(
            space,
            "INSERT INTO meta (space_id, key, value) VALUES \
             ($1, 'projection_seq', '1'), ($1, 'hot_state_manifest_version', '3')",
        )
        .bind(*space.as_uuid())
        .execute(&*pool)
        .await
        .unwrap();
        sqlx::query("DROP TABLE proj_file_scopes")
            .execute(&admin)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let cursor: Option<String> = crate::postgres::space_raw_query_scalar(
            space,
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
        )
        .bind(*space.as_uuid())
        .fetch_optional(&*pool)
        .await
        .unwrap();
        assert_eq!(cursor, None, "the missing table must invalidate trust");
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_file_scopes') IS NOT NULL")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert!(present);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_expands_message_cursors_with_forced_rls_and_resets_manifest_four() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();

        let key: Vec<String> = sqlx::query_scalar(
            "SELECT a.attname FROM pg_index i \
             JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'proj_message_cursors'::regclass AND i.indisprimary \
             ORDER BY a.attnum",
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(key, ["space_id", "chat_id", "message_id", "seq"]);
        let index: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_message_cursors_chat_seq'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(index.contains("(space_id, chat_id, seq)"), "{index}");
        let thread_index: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'proj_message_cursors_chat_thread_seq'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            thread_index.contains("(space_id, chat_id, thread_id, seq)"),
            "{thread_index}"
        );
        let (rls, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
             WHERE oid = 'proj_message_cursors'::regclass",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            rls && forced,
            "the Message-cursor projection must force RLS"
        );
        let policies: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = current_schema() AND tablename = 'proj_message_cursors' \
             AND policyname = 'neha_space_isolation'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(policies, 1);

        // A current manifest marker cannot certify a table that is not there.
        // The expansion creates the table and clears the marker so the next
        // Space open rebuilds from seq0.
        let space = neha::id::Id::new();
        crate::postgres::space_raw_query(
            space,
            "INSERT INTO meta (space_id, key, value) VALUES \
             ($1, 'projection_seq', '1'), ($1, 'hot_state_manifest_version', $2)",
        )
        .bind(*space.as_uuid())
        .bind(crate::projection::HOT_STATE_MANIFEST_VERSION)
        .execute(&*pool)
        .await
        .unwrap();
        sqlx::query("DROP TABLE proj_message_cursors")
            .execute(&admin)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let cursor: Option<String> = crate::postgres::space_raw_query_scalar(
            space,
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
        )
        .bind(*space.as_uuid())
        .fetch_optional(&*pool)
        .await
        .unwrap();
        assert_eq!(cursor, None, "the missing table must invalidate trust");
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_message_cursors') IS NOT NULL")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert!(present);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_runtime_refuses_missing_file_scopes_and_owner_expand_repairs() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap();

        sqlx::query("DROP TABLE proj_file_scopes")
            .execute(&admin)
            .await
            .unwrap();
        // A Pod without the owner URL has no DDL rights; admission must name
        // the repair instead of letting the first projection read fail.
        let refused = crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("migrate-schema --expand"),
            "{refused}"
        );
        crate::postgres::initialize(&admin).await.unwrap();
        // The owner repair path recreates the table without the fixture's
        // creation-time runtime grants; production expand restores them with
        // `NEHA_PG_RUNTIME_ROLE`, so the test grants them here too.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO neha_runtime;\n\
             REVOKE UPDATE, DELETE ON {schema}.events FROM neha_runtime"
        )))
        .execute(&admin)
        .await
        .unwrap();
        crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap();
        pool.close().await;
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
            crate::postgres::space_raw_query(
                space,
                "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 1)",
            )
            .bind(*space.as_uuid())
            .execute(&owner)
            .await
            .unwrap();
            crate::postgres::space_raw_query(
                space,
                "INSERT INTO meta (space_id, key, value) VALUES \
                 ($1, 'projection_seq', '1'), ($1, 'hot_state_manifest_version', $2), \
                 ($1, 'max_authority_kind_version', '36')",
            )
            .bind(*space.as_uuid())
            .bind(manifest)
            .execute(&owner)
            .await
            .unwrap();
        }
        sqlx::query("DROP TABLE proj_file_scopes")
            .execute(&owner)
            .await
            .unwrap();

        // A failed expansion rolls marker cleanup and DDL back together.
        let mut connection = owner.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        super::ensure_v38_schema(&mut transaction).await.unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass('proj_file_scopes') IS NOT NULL",)
                .fetch_one(&mut *transaction)
                .await
                .unwrap(),
            "the expansion transaction created the table"
        );
        transaction.rollback().await.unwrap();
        drop(connection);
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_file_scopes') IS NOT NULL")
                .fetch_one(&owner)
                .await
                .unwrap();
        assert!(!present, "the rolled-back expansion left no table");
        for space in [v2, v3] {
            let markers: i64 = crate::postgres::space_raw_query_scalar(
                space,
                "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_one(&owner)
            .await
            .unwrap();
            assert_eq!(markers, 1, "the rollback kept every marker");
        }

        // A committed expansion keeps version 2 for a live old writer and
        // clears the version 3 marker that cannot certify the missing table.
        crate::postgres::initialize(&owner).await.unwrap();
        let v2_markers: i64 = crate::postgres::space_raw_query_scalar(
            v2,
            "SELECT COUNT(*) FROM meta WHERE space_id = $1",
        )
        .bind(*v2.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(v2_markers, 3, "the version 2 triple must survive");
        let manifest: String = crate::postgres::space_raw_query_scalar(
            v2,
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*v2.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(manifest, "2");
        // That is exactly the old writer's append gate: the cursor marker is
        // still present and matches its last cursor.
        let (cursor, last): (String, i64) = crate::postgres::space_raw_query_as::<(String, i64)>(
            v2,
            "SELECT m.value AS cursor, c.last_seq AS last FROM meta m \
             JOIN space_cursors c ON c.space_id = m.space_id \
             WHERE m.space_id = $1 AND m.key = 'projection_seq'",
        )
        .bind(*v2.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(cursor, last.to_string(), "the old writer gate would pass");
        let expected = neha::seq::Seq::from_i64(last).unwrap();
        assert!(crate::projection::validate_legacy_append_marker(Some(&cursor), expected).is_ok());
        assert!(
            crate::projection::validate_append_marker(Some(&cursor), Some("2"), expected).is_err()
        );
        let v3_markers: i64 = crate::postgres::space_raw_query_scalar(
            v3,
            "SELECT COUNT(*) FROM meta WHERE space_id = $1",
        )
        .bind(*v3.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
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
        let present: bool =
            sqlx::query_scalar("SELECT to_regclass('proj_file_scopes') IS NOT NULL")
                .fetch_one(&owner)
                .await
                .unwrap();
        assert!(present, "the owner expansion created the table");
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
            host_version: (i64, i64),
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
            let host_version: (i64, i64) =
                sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                    .fetch_one(pool)
                    .await
                    .unwrap();
            CatalogSnapshot {
                columns,
                constraints,
                indexes,
                rls,
                space_version,
                host_version,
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
        sqlx::query("REVOKE ALL ON TABLE proj_file_scopes FROM neha_runtime")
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
    }

    #[tokio::test]
    async fn postgres_v12_host_schema_converges_directory_watermark_and_subject_indexes_idempotently()
     {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();

        // Simulate an existing v12 deployment before N5-3 PR 2 columns/indexes existed.
        for stmt in [
            "DROP INDEX IF EXISTS space_members_space_subject",
            "DROP INDEX IF EXISTS space_members_subject",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS directory_synced_seq",
            "ALTER TABLE space_members DROP COLUMN IF EXISTS subject",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(stmt))
                .execute(&admin)
                .await
                .unwrap();
        }
        let mut conn = admin.acquire().await.unwrap();
        assert!(
            !super::host_v12_schema_present(&mut conn).await.unwrap(),
            "missing additive directory columns/indexes must fail the fast-path probe"
        );
        drop(conn);

        super::initialize(&admin).await.unwrap();
        let host_version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            host_version,
            (super::HOST_SCHEMA_VERSION, super::HOST_SCHEMA_VERSION)
        );
        let mut conn = admin.acquire().await.unwrap();
        assert!(super::host_v12_schema_present(&mut conn).await.unwrap());
        drop(conn);

        // Runtime role must open and query the upgraded v12 Host schema cleanly.
        let store = crate::hosting::store::HostStore::open_postgres((*runtime).clone())
            .await
            .unwrap();
        assert!(store.all_spaces().await.unwrap().is_empty());

        admin.close().await;
    }

    #[tokio::test]
    async fn postgres_v12_probe_requires_the_explicit_compute_rate_marker() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        // A Host upgraded from #731 without running `migrate-schema --expand`
        // lacks this additive #740 column; admitting it would make startup and
        // the migration commands write a configuration they cannot read back.
        sqlx::query(
            "ALTER TABLE host_deployment_config DROP COLUMN hosted_compute_rate_configured",
        )
        .execute(&admin)
        .await
        .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert!(
            !super::host_v12_schema_present(&mut connection)
                .await
                .unwrap(),
            "a Host without the explicit rate marker must fail the fast-path probe"
        );
        drop(connection);

        let mut connection = admin.acquire().await.unwrap();
        super::ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            super::host_v12_schema_present(&mut connection)
                .await
                .unwrap(),
            "the in-place upgrade restores the marker the probe requires"
        );
        drop(connection);
        admin.close().await;
    }

    #[tokio::test]
    async fn a_legacy_pg_rate_marker_keeps_every_persisted_rate_authoritative() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, hosted_compute_rate_micro_usd_per_hour, \
              hosted_compute_paused, default_initial_credit_micro_usd, updated_at) \
             VALUES ('default', 0, 0, 0, 0, 1), ('legacy-priced', 0, 60000, 0, 0, 1)",
        )
        .execute(&admin)
        .await
        .unwrap();
        // Return the table to the build before the explicit-setting marker.
        sqlx::query(
            "ALTER TABLE host_deployment_config DROP COLUMN hosted_compute_rate_configured",
        )
        .execute(&admin)
        .await
        .unwrap();

        let mut connection = admin.acquire().await.unwrap();
        super::ensure_host_schema(&mut connection).await.unwrap();
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT config_key, hosted_compute_rate_micro_usd_per_hour, \
                    hosted_compute_rate_configured \
             FROM host_deployment_config ORDER BY config_key",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                ("default".to_owned(), 0, 1),
                ("legacy-priced".to_owned(), 60_000, 1),
            ],
            "every legacy rate, including an explicit $0, is marked as configured"
        );

        // A row written after the migration stays unconfigured and follows the
        // environment default; re-running the upgrade must not rewrite it.
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, hosted_compute_rate_micro_usd_per_hour, \
              hosted_compute_paused, default_initial_credit_micro_usd, updated_at) \
             VALUES ('fresh', 0, 0, 0, 0, 2)",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        super::ensure_host_schema(&mut connection).await.unwrap();
        let fresh: i64 = sqlx::query_scalar(
            "SELECT hosted_compute_rate_configured FROM host_deployment_config \
             WHERE config_key = 'fresh'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            fresh, 0,
            "a fresh row keeps following the deployment default"
        );

        drop(connection);
        admin.close().await;
    }

    #[tokio::test]
    async fn a_pre_hosted_compute_pg_config_keeps_the_environment_default() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, hosted_compute_rate_micro_usd_per_hour, \
              hosted_compute_paused, default_initial_credit_micro_usd, updated_at) \
             VALUES ('default', 0, 0, 0, 0, 1)",
        )
        .execute(&admin)
        .await
        .unwrap();
        // A pre-#731 configuration had neither the rate nor its marker. The
        // added columns must not turn their defaults into an explicit Free
        // choice that overrides the deployment default.
        sqlx::query(
            "ALTER TABLE host_deployment_config \
             DROP COLUMN hosted_compute_rate_configured, \
             DROP COLUMN hosted_compute_rate_micro_usd_per_hour",
        )
        .execute(&admin)
        .await
        .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        super::ensure_host_schema(&mut connection).await.unwrap();
        let (rate, configured): (i64, i64) = sqlx::query_as(
            "SELECT hosted_compute_rate_micro_usd_per_hour, \
                    hosted_compute_rate_configured \
             FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(rate, 0);
        assert_eq!(configured, 0);
        drop(connection);
        admin.close().await;
    }

    #[tokio::test]
    async fn v40_expand_widens_a_draft_integer_compute_ledger() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        for column in [
            "slice_index",
            "duration_seconds",
            "rate_micro_usd_per_hour",
            "cost_micro_usd",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE compute_usage_records ALTER COLUMN {column} TYPE INTEGER"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }

        super::ensure_v40_schema(&mut connection).await.unwrap();

        let widened: Vec<String> = sqlx::query_scalar(
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() \
               AND table_name = 'compute_usage_records' \
               AND column_name IN ('slice_index', 'duration_seconds', \
                                   'rate_micro_usd_per_hour', 'cost_micro_usd')",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        assert_eq!(widened.len(), 4);
        assert!(
            widened.iter().all(|data_type| data_type == "bigint"),
            "the v40 expand widens the draft integer columns: {widened:?}"
        );
        drop(connection);
        admin.close().await;
    }
}
