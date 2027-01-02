//! PostgreSQL Space DDL: table catalog, baseline and additive schema statements.

use std::sync::LazyLock;

use crate::schema::{
    RETIRED_V39_TABLES, SCHEMA_VERSION, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES,
    V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V54_TABLE_RENAMES,
    V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES,
    V69_TABLES, V70_TABLES, V74_TABLES, V76_TABLES, V77_TABLES, V83_TABLES,
};

use super::indexes::BASELINE_SPACE_INDEXES;

/// Oldest Space schema version accepted by this build for online startup and
/// rolling `--expand`/`--contract`.
///
/// The online rolling rollout window stays fixed at N-2 so mixed-version
/// Cluster Pods only carry bounded runtime compatibility branches.
pub const OLDEST_SUPPORTED_SPACE_VERSION: i64 = SCHEMA_VERSION - 2;

/// Oldest Space schema version accepted by single-shot offline migration
/// (`migrate-schema --offline`) and Standalone automatic startup upgrade.
///
/// This is a fixed Required Upgrade Stop rather than a sliding `N - 2` window:
/// every additive upgrade from schema 63 through `SCHEMA_VERSION` (`ensure_v62`
/// through `ensure_v77`, concurrent indexes, and pre-contract backfills) lives
/// idempotently in this build, so maintenance-window and Standalone upgrades
/// can cross multiple schema bumps in one step without widening Cluster
/// mixed-version runtime compatibility.
pub const OLDEST_MIGRATABLE_SPACE_VERSION: i64 = 63;

const _: () = assert!(OLDEST_MIGRATABLE_SPACE_VERSION <= OLDEST_SUPPORTED_SPACE_VERSION);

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

pub(crate) const BASELINE_V36_TABLE_NAMES: [&str; 16] = [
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
    + V69_TABLES.len()
    + V70_TABLES.len()
    + V74_TABLES.len()
    + V76_TABLES.len()
    + V77_TABLES.len()
    + V83_TABLES.len()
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
    let v69_base = v65_base + V65_TABLES.len();
    let mut index = v69_base;
    while index < v69_base + V69_TABLES.len() {
        tables[index] = V69_TABLES[index - v69_base];
        index += 1;
    }
    let v70_base = v69_base + V69_TABLES.len();
    let mut index = v70_base;
    while index < v70_base + V70_TABLES.len() {
        tables[index] = V70_TABLES[index - v70_base];
        index += 1;
    }
    let v74_base = v70_base + V70_TABLES.len();
    let mut index = v74_base;
    while index < v74_base + V74_TABLES.len() {
        tables[index] = V74_TABLES[index - v74_base];
        index += 1;
    }
    let v76_base = v74_base + V74_TABLES.len();
    let mut index = v76_base;
    while index < v76_base + V76_TABLES.len() {
        tables[index] = V76_TABLES[index - v76_base];
        index += 1;
    }
    let v77_base = v76_base + V76_TABLES.len();
    while index < v77_base + V77_TABLES.len() {
        tables[index] = V77_TABLES[index - v77_base];
        index += 1;
    }
    let v83_base = v77_base + V77_TABLES.len();
    while index < v83_base + V83_TABLES.len() {
        tables[index] = V83_TABLES[index - v83_base];
        index += 1;
    }
    tables[tables.len() - 1] = "space_worker_cleanups";
    tables
}

/// Every Space table protected by RLS and removed by a cold-Space purge.
pub const SPACE_TABLES: &[&str] = &all_space_tables();

const CREATE_SPACE_MASTER_KEYS: &str = "CREATE TABLE IF NOT EXISTS space_master_keys (space_id UUID PRIMARY KEY, ciphertext BYTEA NOT NULL, created_at BIGINT NOT NULL, kek_version BIGINT NOT NULL DEFAULT 1 CHECK(kek_version = 1))";

pub(crate) const CREATE_CURRENT_SPACE_ID_FUNCTION_SQL: &str = "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID LANGUAGE sql STABLE AS $$ SELECT NULLIF(current_setting('neha.space_id', true), '')::UUID $$";

/// Extracts the exact function body literal from [`CREATE_CURRENT_SPACE_ID_FUNCTION_SQL`]
/// so convergence verification shares one authoritative definition with DDL.
pub(super) fn current_space_id_function_body() -> &'static str {
    let (_, rest) = CREATE_CURRENT_SPACE_ID_FUNCTION_SQL
        .split_once("$$")
        .expect("CREATE_CURRENT_SPACE_ID_FUNCTION_SQL must contain opening $$");
    let (body, _) = rest
        .split_once("$$")
        .expect("CREATE_CURRENT_SPACE_ID_FUNCTION_SQL must contain closing $$");
    body
}

pub(crate) const SPACE_SCHEMA: &[&str] = &[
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
pub(crate) const V37_SCHEMA: &[&str] = &[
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
pub(crate) const V38_FILE_SCOPES_INDEX: &str =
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
pub(crate) const V38_SCHEMA: &[&str] = &[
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
pub(crate) const V40_SCHEMA: &[&str] = &[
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
pub(crate) const V42_SCHEMA: &[&str] = &[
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
pub(crate) const V44_SCHEMA: &[&str] = &[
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
pub(crate) const V45_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS computer_workspace_archives (space_id UUID NOT NULL, computer_id TEXT NOT NULL, state TEXT NOT NULL, last_awake_at BIGINT NOT NULL, unassigned_since BIGINT, archive_generation BIGINT NOT NULL DEFAULT 0, object_key TEXT, sha256 TEXT, bytes BIGINT, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, computer_id))",
];

/// The schema 50 canonical tables (`memories`, `vault_requests`, `vault_uses`)
/// and their indexes (baseline/convergence DDL).
pub(crate) const V50_SCHEMA: &[&str] = &[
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
pub(crate) const V51_SCHEMA: &[&str] = &[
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
pub(crate) const V52_SCHEMA: &[&str] = &[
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
pub(crate) const V56_SCHEMA: &[&str] = &[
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
pub(crate) const V58_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS library_pins (space_id UUID NOT NULL, user_id TEXT NOT NULL, scope_id TEXT NOT NULL, item_kind TEXT NOT NULL, item_id TEXT NOT NULL, pinned_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id, scope_id, item_kind, item_id))",
];

/// The additive schema 59 `approval_exceptions` projection table, also used by
/// `--expand`.
///
/// One row per approval-prompt exception rule a User configured. It is
/// projected from the schema 59 approval-exception events, so replay rebuilds
/// it identically. Forced RLS, the runtime grants, and the cold-Space purge
/// follow from [`SPACE_TABLES`].
pub(crate) const V59_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS approval_exceptions (space_id UUID NOT NULL, user_id TEXT NOT NULL, id TEXT NOT NULL, effect TEXT NOT NULL, text TEXT NOT NULL, enabled INTEGER NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id, id))",
];

/// The additive schema 60 `labs_overrides` projection table, also used by
/// `--expand`.
///
/// One row per persisted Space-wide or per-User experimental (`Labs`) override.
/// Forced RLS (`neha_current_space_id()`), runtime grants, and cold-Space purge
/// follow from [`SPACE_TABLES`].
pub(crate) const V60_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS labs_overrides (space_id UUID NOT NULL, scope TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', flag_key TEXT NOT NULL, enabled INTEGER NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, scope, user_id, flag_key), CHECK (scope IN ('space', 'user')), CHECK ((scope = 'space' AND user_id = '') OR (scope = 'user' AND user_id <> '')))",
];

/// The schema 61 channel auxiliary and user-locale tables, folded into the
/// baseline.
///
/// None of these tables is projected from events, so replay and projection
/// resets leave them untouched. Forced RLS, runtime grants, and cold-Space
/// purge follow from [`SPACE_TABLES`].
pub(crate) static V61_SCHEMA: &[&str] = &[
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
pub(crate) const V63_SCHEMA: &[&str] = &[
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
pub(crate) const V64_SCHEMA: &[&str] = &[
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
pub(crate) const V65_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_template_links (space_id UUID NOT NULL, bot_id TEXT NOT NULL, token_hash TEXT, published_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, revoked_at BIGINT, seq BIGINT NOT NULL, PRIMARY KEY(space_id, bot_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS bot_template_links_token ON bot_template_links(space_id, token_hash)",
    "ALTER TABLE bots ADD COLUMN IF NOT EXISTS starter_prompts_json TEXT",
];

/// The additive schema 66 web-search configuration and usage columns, also
/// used by `--expand`. API keys never enter these JSON columns.
pub(crate) const V66_SCHEMA: &[&str] = &[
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
pub(crate) const V67_APPROVALS_BOT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS approvals_bot ON approvals(space_id, bot_id)";
pub(crate) const V67_COMPACTIONS_BOT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS compactions_bot ON compactions(space_id, bot_id)";
pub(crate) const V67_LIBRARY_PINS_ITEM_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS library_pins_item ON library_pins(space_id, item_kind, item_id)";
pub(crate) const V67_LIBRARY_PINS_SCOPE_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS library_pins_scope ON library_pins(space_id, scope_id)";
pub(crate) const V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX: &str = "CREATE INDEX IF NOT EXISTS background_processes_owner_key ON background_processes(space_id, owner_key)";
pub(crate) const V67_P2P_PEERS_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS p2p_peers_owner ON p2p_peers(space_id, owner_user_id)";
pub(crate) const V67_USAGE_RECORDS_BOT_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS usage_records_bot_created ON usage_records(space_id, bot_id, created_at DESC)";
pub(crate) const V67_SCHEMA: &[&str] = &[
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
pub(crate) const V68_SCHEMA: &[&str] =
    &["ALTER TABLE computers ADD COLUMN IF NOT EXISTS update_policy TEXT"];

/// The additive schema 69 usage-total projection tables, installed inside
/// `--expand` without taking a blocking `SHARE` lock on `runs` for the index
/// (Phase 3 `ensure_concurrent_space_indexes` builds `runs_started_at`
/// concurrently on online upgrades).
pub(crate) const V69_TABLE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_usage_totals (space_id UUID NOT NULL, bot_id TEXT NOT NULL, since_started_at BIGINT NOT NULL, uncached_input_hi BIGINT NOT NULL DEFAULT 0, uncached_input_lo BIGINT NOT NULL DEFAULT 0, cache_read_hi BIGINT NOT NULL DEFAULT 0, cache_read_lo BIGINT NOT NULL DEFAULT 0, cache_write_hi BIGINT NOT NULL DEFAULT 0, cache_write_lo BIGINT NOT NULL DEFAULT 0, output_hi BIGINT NOT NULL DEFAULT 0, output_lo BIGINT NOT NULL DEFAULT 0, reasoning_hi BIGINT NOT NULL DEFAULT 0, reasoning_lo BIGINT NOT NULL DEFAULT 0, web_search_requests_hi BIGINT NOT NULL DEFAULT 0, web_search_requests_lo BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(space_id, bot_id))",
    "CREATE TABLE IF NOT EXISTS bot_usage_cost_totals (space_id UUID NOT NULL, acting_user_id TEXT NOT NULL, bot_id TEXT NOT NULL, total_cost_hi BIGINT NOT NULL DEFAULT 0, total_cost_lo BIGINT NOT NULL DEFAULT 0, cache_savings_hi BIGINT NOT NULL DEFAULT 0, cache_savings_lo BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(space_id, acting_user_id, bot_id))",
];

/// The additive schema 69 usage-total projection tables and the
/// `runs.started_at` index, used by fresh baseline installs and offline
/// convergence.
///
/// `bot_usage_totals` keeps one exact all-time usage row per Bot with every
/// counter split into a `(hi, lo)` pair at radix `1_000_000_000`;
/// `bot_usage_cost_totals` keeps one exact cost row per `(acting User, Bot)`.
/// Forced RLS, the runtime grants, and the cold-Space purge follow from
/// [`SPACE_TABLES`].
pub(crate) const V69_SCHEMA: &[&str] = &[
    V69_TABLE_SCHEMA[0],
    V69_TABLE_SCHEMA[1],
    "CREATE INDEX IF NOT EXISTS runs_started_at ON runs(space_id, started_at)",
];

/// The additive schema 70 `bot_workspace_dir_reservations` projection table,
/// also used by `--expand` and convergence.
///
/// One row per reserved `(Computer, folder)` pair with the folder name
/// normalized by full Unicode lowercase and the optional recorded owner Bot
/// (`NULL` for a legacy tombstone with no recorded owner). Forced RLS, the
/// runtime grants, and the cold-Space purge follow from [`SPACE_TABLES`].
pub(crate) const V70_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS bot_workspace_dir_reservations (space_id UUID NOT NULL, computer_id TEXT NOT NULL, folder_name TEXT NOT NULL, owner_bot_id TEXT, PRIMARY KEY(space_id, computer_id, folder_name))",
];

/// The additive schema 71 coding-conversation columns on
/// `background_processes`, also used by `--expand` and convergence.
///
/// Every column is nullable and additive, so a schema 70 writer keeps its
/// explicit column lists during a rolling rollout and a missing value reads as
/// "no conversation captured yet".
pub(crate) const V71_SCHEMA: &[&str] = &[
    "ALTER TABLE background_processes ADD COLUMN IF NOT EXISTS agent_tool TEXT",
    "ALTER TABLE background_processes ADD COLUMN IF NOT EXISTS agent_session_id TEXT",
    "ALTER TABLE background_processes ADD COLUMN IF NOT EXISTS conversation_snapshot TEXT",
];

/// The additive schema 72 `messages.source_channel` column, also used by
/// `--expand` and convergence.
///
/// The column is nullable and additive, so a schema 71 reader keeps its
/// explicit column lists during a rolling rollout and a missing value reads
/// as "no external channel delivered this Message".
pub(crate) const V72_SCHEMA: &[&str] =
    &["ALTER TABLE messages ADD COLUMN IF NOT EXISTS source_channel TEXT"];

/// The additive schema 73 `tasks.title` and `groups.archived` columns, also
/// used by `--expand` and convergence.
///
/// Both columns are additive with safe defaults (`NULL` and `0`), so a schema
/// 72 reader keeps its explicit column lists during a rolling rollout.
pub(crate) const V73_SCHEMA: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS title TEXT",
    "ALTER TABLE groups ADD COLUMN IF NOT EXISTS archived INTEGER NOT NULL DEFAULT 0",
];

/// The additive schema 74 `read_watermarks` preference table, also used by
/// `--expand` and convergence.
///
/// One row per `(User, Conversation, Thread)` holding the persisted read
/// cursor and optional manual-unread marker (with `conversation_id = ''` and
/// `thread_id = ''` holding the User's cold-start baseline). Forced RLS, the
/// runtime grants, and the cold-Space purge follow from [`SPACE_TABLES`].
pub(crate) const V74_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS read_watermarks (space_id UUID NOT NULL, user_id TEXT NOT NULL, conversation_id TEXT NOT NULL, thread_id TEXT NOT NULL, read_seq BIGINT NOT NULL, manual_unread INTEGER NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, user_id, conversation_id, thread_id))",
];

/// The additive schema 75 `background_processes.origin_run_id` and
/// `background_processes.externally_tainted` columns, also used by `--expand`
/// and convergence.
///
/// Both columns are additive with safe defaults (`NULL` and `0`) so a schema
/// 74 reader keeps its explicit column lists during a rolling rollout.
pub(crate) const V75_SCHEMA: &[&str] = &[
    "ALTER TABLE background_processes ADD COLUMN IF NOT EXISTS origin_run_id TEXT",
    "ALTER TABLE background_processes ADD COLUMN IF NOT EXISTS externally_tainted BIGINT NOT NULL DEFAULT 0",
];

/// The additive schema 76 `memory_tombstones` projection table and its scope
/// lookup index, also used by `--expand` and convergence.
///
/// One row per Memory entry a User removed: the Bot, Memory scope and scope id,
/// the acting User (empty for shared Group/Board containers), the normalized
/// match hash, the original text, and the removing event sequence. The
/// fixed-size hash keeps long Unicode memory text within the PostgreSQL B-tree
/// key bound. Forced RLS, the runtime grants, and the cold-Space purge follow
/// from [`SPACE_TABLES`].
pub(crate) const V76_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS memory_tombstones (space_id UUID NOT NULL, bot_id TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT NOT NULL DEFAULT '', acting_user_id TEXT NOT NULL DEFAULT '', match_hash TEXT NOT NULL, text TEXT NOT NULL, removed_seq BIGINT NOT NULL, PRIMARY KEY(space_id, bot_id, scope, scope_id, acting_user_id, match_hash))",
    "CREATE INDEX IF NOT EXISTS memory_tombstones_scope_seq ON memory_tombstones(space_id, bot_id, scope, scope_id, acting_user_id, removed_seq DESC)",
];

/// The additive schema 77 event-fact columns, `run_steers` projection table,
/// and `runs_queued_at` lookup index, also used by `--expand` and convergence.
///
/// `tasks.external_taint` is a nullable `INTEGER` (`0`/`1`/`NULL`, never a
/// `BOOLEAN`, so transfer import accepts it), `tasks.origin_message_id` names
/// the creating Message, and `runs` gains `origin_automation_id`, `queued_at`,
/// and `locale`. `run_steers` keeps one row per `RunSteered` fact and is
/// indexed by `seq`; `runs_queued_at` bounds automation admission-window
/// reads. Forced RLS, the runtime grants, and the cold-Space purge for
/// `run_steers` follow from [`SPACE_TABLES`].
pub(crate) const V77_SCHEMA: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS external_taint INTEGER",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS origin_message_id TEXT",
    "ALTER TABLE runs ADD COLUMN IF NOT EXISTS origin_automation_id TEXT",
    "ALTER TABLE runs ADD COLUMN IF NOT EXISTS queued_at BIGINT",
    "ALTER TABLE runs ADD COLUMN IF NOT EXISTS locale TEXT",
    "CREATE TABLE IF NOT EXISTS run_steers (space_id UUID NOT NULL, run_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, PRIMARY KEY(space_id, run_id, message_id))",
    "CREATE INDEX IF NOT EXISTS run_steers_seq ON run_steers(space_id, seq)",
    "CREATE INDEX IF NOT EXISTS runs_queued_at ON runs(space_id, queued_at)",
];

/// The additive schema 78 `commands.actor_id` column, also used by `--expand`
/// and convergence.
///
/// The column is nullable: a schema 77 writer inserts receipts without it, and
/// the contract and offline phases backfill it from the legacy `result["user"]`
/// marker once those writers have drained.
pub(crate) const V78_SCHEMA: &[&str] =
    &["ALTER TABLE commands ADD COLUMN IF NOT EXISTS actor_id TEXT"];

/// The additive schema 79 `computer_workspace_archives.multipart_upload_id`
/// column, also used by `--expand` and convergence.
///
/// The column is nullable: a schema 78 writer keeps its explicit column lists,
/// and a schema-79 writer fills it only once `min_reader_version` reaches 79.
pub(crate) const V79_SCHEMA: &[&str] =
    &["ALTER TABLE computer_workspace_archives ADD COLUMN IF NOT EXISTS multipart_upload_id TEXT"];

/// The additive schema 80 `space_settings.limits_json` column, also used by
/// `--expand` and convergence.
///
/// The column is nullable: a schema 79 writer never names it, and the write
/// side gates `SpaceLimitsUpdated` on `min_reader_version` reaching schema 80
/// so older readers never replay that Authority event.
pub(crate) const V80_SCHEMA: &[&str] =
    &["ALTER TABLE space_settings ADD COLUMN IF NOT EXISTS limits_json TEXT"];

/// The additive schema 81 `tasks.state_reason` and `tasks.state_history_json`
/// columns, also used by `--expand` and convergence.
///
/// Both columns are nullable: a schema 80 writer keeps its explicit column
/// lists, and a schema-81 writer fills them only once `min_reader_version`
/// reaches 81.
pub(crate) const V81_SCHEMA: &[&str] = &[
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS state_reason TEXT",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS state_history_json TEXT",
];

/// The additive schema 82 `computers.app_grants_json` and
/// `computers.require_foreground_consent` application policy columns, also
/// used by `--expand` and convergence.
///
/// Both columns are nullable: a schema 81 writer keeps its explicit column
/// lists, and the write side gates the application policy Authority events on
/// `min_reader_version` reaching schema 82 so older readers never replay them.
pub(crate) const V82_SCHEMA: &[&str] = &[
    "ALTER TABLE computers ADD COLUMN IF NOT EXISTS app_grants_json TEXT",
    "ALTER TABLE computers ADD COLUMN IF NOT EXISTS require_foreground_consent INTEGER",
];

/// The additive schema 83 `deferred_wakes` auxiliary table and its due-time
/// and conversation lookup indexes, also used by `--expand` and convergence.
pub(crate) const V83_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS deferred_wakes (\
        space_id UUID NOT NULL, \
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
        PRIMARY KEY (space_id, bot_id, chat_id, thread_key))",
    "CREATE INDEX IF NOT EXISTS deferred_wakes_due ON deferred_wakes(space_id, status, due_at)",
    "CREATE INDEX IF NOT EXISTS deferred_wakes_chat ON deferred_wakes(space_id, chat_id, thread_key, status)",
];

/// The additive schema 84 Thread/Task archive columns and Task state-change
/// timestamp, also used by `--expand` and convergence.
///
/// The columns are nullable: a schema 83 writer keeps its explicit column
/// lists, and a schema-84 writer fills them only once `min_reader_version`
/// reaches 84. Existing Tasks get their fallback state-change time from the
/// scoped [`backfill_task_state_changed_at`](crate::schema::backfill_task_state_changed_at)
/// helper at contract and offline migration, never from an unscoped DDL
/// `UPDATE` under forced row-level security.
pub(crate) const V84_SCHEMA: &[&str] = &[
    "ALTER TABLE threads ADD COLUMN IF NOT EXISTS archived_at BIGINT",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS archived_at BIGINT",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS state_changed_at BIGINT",
];

/// The additive schema 86 per-member MCP OAuth client override column, also
/// used by `--expand` and convergence.
///
/// The column is nullable and additive, so a schema 85 writer keeps its
/// explicit column lists and the existing `oauth_client_json` shape stays
/// untouched. Writers fill it only once `min_reader_version` reaches 86.
pub(crate) const V86_SCHEMA: &[&str] =
    &["ALTER TABLE mcps ADD COLUMN IF NOT EXISTS user_oauth_clients_json TEXT"];

/// The additive schema 87 work progress columns on Threads and 1:1 Chats,
/// also used by `--expand` and convergence.
pub(crate) const V87_SCHEMA: &[&str] = &[
    "ALTER TABLE threads ADD COLUMN IF NOT EXISTS plan_json TEXT",
    "ALTER TABLE threads ADD COLUMN IF NOT EXISTS plan_updated_at BIGINT",
    "ALTER TABLE threads ADD COLUMN IF NOT EXISTS plan_updated_by TEXT",
    "ALTER TABLE chats ADD COLUMN IF NOT EXISTS work_plan_json TEXT",
    "ALTER TABLE chats ADD COLUMN IF NOT EXISTS work_plan_updated_at BIGINT",
];
/// The table locks the schema 69 `Contract` backfill takes before rewriting
/// each totals table, in the same order as the live writer.
///
/// The live `bot_usage_totals` writer updates `runs` before it upserts the
/// totals row, so the rebuild holds `runs` in SHARE mode and the totals table
/// in EXCLUSIVE mode: no `runs` row can change between the aggregate's
/// snapshot and the rewrite, and no concurrent `+delta` upsert can interleave.
pub const BOT_USAGE_TOTALS_BACKFILL_LOCKS: &str =
    "LOCK TABLE runs IN SHARE MODE; LOCK TABLE bot_usage_totals IN EXCLUSIVE MODE";
/// The `usage_records`/`bot_usage_cost_totals` counterpart of
/// [`BOT_USAGE_TOTALS_BACKFILL_LOCKS`].
pub const BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS: &str =
    "LOCK TABLE usage_records IN SHARE MODE; LOCK TABLE bot_usage_cost_totals IN EXCLUSIVE MODE";
/// Removes one Space's rebuilt usage totals inside the locked transaction.
pub const BOT_USAGE_TOTALS_BACKFILL_DELETE: &str =
    "DELETE FROM bot_usage_totals WHERE space_id = $1::uuid";
/// Rebuilds one Space's exact usage totals from `runs`.
///
/// The aggregate splits each counter before summing so no `BIGINT` overflow
/// is possible, folds the remainder carry into the high word, and clamps the
/// high word at 18,446,744,074 (`u64::MAX / 1_000_000_000`) with a zero low
/// word. Never replace this with a raw `SUM(column)`.
pub const BOT_USAGE_TOTALS_BACKFILL_INSERT: &str = concat!(
    "INSERT INTO bot_usage_totals (space_id, bot_id, since_started_at, ",
    "uncached_input_hi, uncached_input_lo, cache_read_hi, cache_read_lo, ",
    "cache_write_hi, cache_write_lo, output_hi, output_lo, reasoning_hi, reasoning_lo, ",
    "web_search_requests_hi, web_search_requests_lo) ",
    "SELECT $1::uuid, bot_id, since_started_at, ",
    "CASE WHEN uncached_input_hi > 18446744074 THEN 18446744074 ELSE uncached_input_hi END, ",
    "CASE WHEN uncached_input_hi > 18446744074 THEN 0 ELSE uncached_input_lo END, ",
    "CASE WHEN cache_read_hi > 18446744074 THEN 18446744074 ELSE cache_read_hi END, ",
    "CASE WHEN cache_read_hi > 18446744074 THEN 0 ELSE cache_read_lo END, ",
    "CASE WHEN cache_write_hi > 18446744074 THEN 18446744074 ELSE cache_write_hi END, ",
    "CASE WHEN cache_write_hi > 18446744074 THEN 0 ELSE cache_write_lo END, ",
    "CASE WHEN output_hi > 18446744074 THEN 18446744074 ELSE output_hi END, ",
    "CASE WHEN output_hi > 18446744074 THEN 0 ELSE output_lo END, ",
    "CASE WHEN reasoning_hi > 18446744074 THEN 18446744074 ELSE reasoning_hi END, ",
    "CASE WHEN reasoning_hi > 18446744074 THEN 0 ELSE reasoning_lo END, ",
    "CASE WHEN web_search_requests_hi > 18446744074 THEN 18446744074 ",
    "ELSE web_search_requests_hi END, ",
    "CASE WHEN web_search_requests_hi > 18446744074 THEN 0 ",
    "ELSE web_search_requests_lo END ",
    "FROM (SELECT bot_id, MIN(started_at) AS since_started_at, ",
    "SUM(usage_uncached_input / 1000000000) + ",
    "FLOOR(SUM(usage_uncached_input % 1000000000) / 1000000000)::bigint AS uncached_input_hi, ",
    "SUM(usage_uncached_input % 1000000000) % 1000000000 AS uncached_input_lo, ",
    "SUM(usage_cache_read / 1000000000) + ",
    "FLOOR(SUM(usage_cache_read % 1000000000) / 1000000000)::bigint AS cache_read_hi, ",
    "SUM(usage_cache_read % 1000000000) % 1000000000 AS cache_read_lo, ",
    "SUM(usage_cache_write / 1000000000) + ",
    "FLOOR(SUM(usage_cache_write % 1000000000) / 1000000000)::bigint AS cache_write_hi, ",
    "SUM(usage_cache_write % 1000000000) % 1000000000 AS cache_write_lo, ",
    "SUM(usage_output / 1000000000) + ",
    "FLOOR(SUM(usage_output % 1000000000) / 1000000000)::bigint AS output_hi, ",
    "SUM(usage_output % 1000000000) % 1000000000 AS output_lo, ",
    "SUM(usage_reasoning / 1000000000) + ",
    "FLOOR(SUM(usage_reasoning % 1000000000) / 1000000000)::bigint AS reasoning_hi, ",
    "SUM(usage_reasoning % 1000000000) % 1000000000 AS reasoning_lo, ",
    "SUM(usage_web_search_requests / 1000000000) + ",
    "FLOOR(SUM(usage_web_search_requests % 1000000000) / 1000000000)::bigint ",
    "AS web_search_requests_hi, ",
    "SUM(usage_web_search_requests % 1000000000) % 1000000000 ",
    "AS web_search_requests_lo ",
    "FROM runs WHERE space_id = $1::uuid AND started_at IS NOT NULL ",
    "GROUP BY bot_id) split",
);
/// Removes one Space's rebuilt cost totals inside the locked transaction.
pub const BOT_USAGE_COST_TOTALS_BACKFILL_DELETE: &str =
    "DELETE FROM bot_usage_cost_totals WHERE space_id = $1::uuid";
/// Rebuilds one Space's exact cost totals from `usage_records`.
///
/// Negative ledger amounts clamp to zero exactly like the read path before the
/// overflow-safe split sum, so a refund row never reduces a Bot's billed cost.
pub const BOT_USAGE_COST_TOTALS_BACKFILL_INSERT: &str = concat!(
    "INSERT INTO bot_usage_cost_totals (space_id, acting_user_id, bot_id, ",
    "total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo) ",
    "SELECT $1::uuid, acting_user_id, bot_id, ",
    "CASE WHEN total_cost_hi > 18446744074 THEN 18446744074 ELSE total_cost_hi END, ",
    "CASE WHEN total_cost_hi > 18446744074 THEN 0 ELSE total_cost_lo END, ",
    "CASE WHEN cache_savings_hi > 18446744074 THEN 18446744074 ELSE cache_savings_hi END, ",
    "CASE WHEN cache_savings_hi > 18446744074 THEN 0 ELSE cache_savings_lo END ",
    "FROM (SELECT acting_user_id, bot_id, ",
    "SUM(cost / 1000000000) + FLOOR(SUM(cost % 1000000000) / 1000000000)::bigint AS total_cost_hi, ",
    "SUM(cost % 1000000000) % 1000000000 AS total_cost_lo, ",
    "SUM(savings / 1000000000) + FLOOR(SUM(savings % 1000000000) / 1000000000)::bigint ",
    "AS cache_savings_hi, ",
    "SUM(savings % 1000000000) % 1000000000 AS cache_savings_lo ",
    "FROM (SELECT acting_user_id, bot_id, ",
    "CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END AS cost, ",
    "CASE WHEN cache_savings_micro_usd > 0 THEN cache_savings_micro_usd ELSE 0 END ",
    "AS savings FROM usage_records ",
    "WHERE space_id = $1::uuid AND bot_id IS NOT NULL) recorded ",
    "GROUP BY acting_user_id, bot_id) split",
);

/// Every baseline DDL group installed by a fresh Space schema at the oldest
/// supported core baseline (schema 62).
///
/// The schema 63 `digest_watermarks`, schema 64 `p2p_peers`, and schema 65
/// `bot_template_links` objects stay additive so `--expand` can install the
/// schema 65/66/67/68 rollout objects on an N-1/N-2 database.
pub(crate) static BASELINE_SPACE_DDL: &[&[&str]] = &[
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

pub(crate) static BASELINE_SPACE_DDL_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(20 * 1024);
    for group in BASELINE_SPACE_DDL {
        for statement in *group {
            sql.push_str(statement);
            sql.push_str(";\n");
        }
    }
    sql
});

pub(crate) static BASELINE_SPACE_INDEXES_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(6 * 1024);
    for statement in BASELINE_SPACE_INDEXES {
        sql.push_str(statement);
        sql.push_str(";\n");
    }
    sql
});

/// Sorted, deduplicated list of every index name created by [`FRESH_BASELINE_SQL`].
pub(super) static FRESH_BASELINE_INDEX_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut names = std::collections::BTreeSet::new();
    for statement in FRESH_BASELINE_SQL.split(";\n") {
        let trimmed = statement.trim();
        let rest = trimmed
            .strip_prefix("CREATE INDEX IF NOT EXISTS ")
            .or_else(|| trimmed.strip_prefix("CREATE UNIQUE INDEX IF NOT EXISTS "));
        if let Some(rest) = rest
            && let Some(name) = rest.split_whitespace().next()
        {
            names.insert(name.to_owned());
        }
    }
    names.into_iter().collect()
});

pub(crate) static FRESH_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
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
    for statement in V69_SCHEMA {
        push(statement);
    }
    for statement in V70_SCHEMA {
        push(statement);
    }
    for statement in V71_SCHEMA {
        push(statement);
    }
    for statement in V72_SCHEMA {
        push(statement);
    }
    for statement in V73_SCHEMA {
        push(statement);
    }
    for statement in V74_SCHEMA {
        push(statement);
    }
    for statement in V75_SCHEMA {
        push(statement);
    }
    for statement in V76_SCHEMA {
        push(statement);
    }
    for statement in V77_SCHEMA {
        push(statement);
    }
    for statement in V78_SCHEMA {
        push(statement);
    }
    for statement in V79_SCHEMA {
        push(statement);
    }
    for statement in V80_SCHEMA {
        push(statement);
    }
    for statement in V81_SCHEMA {
        push(statement);
    }
    for statement in V82_SCHEMA {
        push(statement);
    }
    for statement in V83_SCHEMA {
        push(statement);
    }
    for statement in V84_SCHEMA {
        push(statement);
    }
    for statement in V86_SCHEMA {
        push(statement);
    }
    for statement in V87_SCHEMA {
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
