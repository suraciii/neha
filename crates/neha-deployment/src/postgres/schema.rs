//! Host PostgreSQL baseline schema and unified Space + Host initialization.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_record_sql::postgres::PostgresError;
use neha_record_sql::postgres::schema as space_schema;
use neha_record_sql::schema::{SCHEMA_VERSION, SchemaError, schema_database};
use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use neha_host::HOST_SCHEMA_VERSION;
use neha_host::store::schema::{PUSH_RELAY_INDEXES, SESSION_INDEXES};

use super::migrate_schema::{self, SchemaMigration};

/// Oldest Host schema version accepted for online rolling `--expand`/`--contract`.
pub(crate) const OLDEST_SUPPORTED_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;
/// Oldest Host schema version accepted for Cluster online startup.
pub(crate) const OLDEST_STARTUP_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;
/// Oldest Host schema version accepted by `migrate-schema --offline` and
/// Standalone automatic startup upgrade (fixed Required Upgrade Stop).
pub(crate) const OLDEST_MIGRATABLE_HOST_VERSION: i64 = 15;

const _: () = assert!(OLDEST_MIGRATABLE_HOST_VERSION <= OLDEST_SUPPORTED_HOST_VERSION);

pub(crate) const HOST_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS host_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS host_accounts (id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, is_operator BIGINT NOT NULL, space_quota BIGINT NOT NULL, status TEXT NOT NULL DEFAULT 'active', email_verified BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, CONSTRAINT host_accounts_identifier CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_accounts_username ON host_accounts(lower(username COLLATE \"C\")) WHERE username IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS host_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA)",
    "CREATE TABLE IF NOT EXISTS host_spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, name TEXT NOT NULL, owner_account_id TEXT NOT NULL, status TEXT NOT NULL, created_at BIGINT NOT NULL, deleted_at BIGINT, directory_synced_seq BIGINT, compute_pool TEXT NOT NULL DEFAULT 'default', custom_host TEXT)",
    "CREATE INDEX IF NOT EXISTS host_spaces_owner ON host_spaces(owner_account_id, status)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_spaces_custom_host ON host_spaces(custom_host) WHERE custom_host IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS sealed_addresses (address TEXT PRIMARY KEY, sealed_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS handoffs (code_hash BYTEA PRIMARY KEY, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, consumed_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS operator_tokens (token_hash BYTEA PRIMARY KEY, expires_at BIGINT NOT NULL, used_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS account_invitations (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, quota BIGINT NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, used_by TEXT)",
    "CREATE TABLE IF NOT EXISTS email_codes (id TEXT PRIMARY KEY, purpose TEXT NOT NULL, email TEXT NOT NULL, code_hash BYTEA NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, attempts BIGINT NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE TABLE IF NOT EXISTS space_members (space_id TEXT NOT NULL, account_id TEXT NOT NULL, role TEXT NOT NULL, created_at BIGINT, left_at BIGINT, cleanup_completed_at BIGINT, subject TEXT, PRIMARY KEY(space_id, account_id))",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE INDEX IF NOT EXISTS space_members_space_subject ON space_members(space_id, subject) WHERE subject IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS space_members_subject ON space_members(subject) WHERE subject IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS space_invitations (id TEXT PRIMARY KEY, token_hash BYTEA UNIQUE, space_id TEXT, created_by TEXT, created_at BIGINT, expires_at BIGINT, used_at BIGINT, used_by TEXT, revoked_at BIGINT, label TEXT, max_uses BIGINT NOT NULL DEFAULT 1, use_count BIGINT NOT NULL DEFAULT 0, recipient_identifier TEXT, declined_at BIGINT, landing_kind TEXT, landing_id TEXT)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space ON space_invitations(space_id, used_at, expires_at)",
    "CREATE INDEX IF NOT EXISTS space_invitations_recipient ON space_invitations(recipient_identifier, expires_at) WHERE recipient_identifier IS NOT NULL",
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
    "CREATE TABLE IF NOT EXISTS host_deployment_config (config_key TEXT PRIMARY KEY, managed_models_paused BIGINT NOT NULL DEFAULT 0, hosted_compute_rate_micro_usd_per_hour BIGINT NOT NULL DEFAULT 0, hosted_compute_rate_configured BIGINT NOT NULL DEFAULT 0, hosted_compute_paused BIGINT NOT NULL DEFAULT 0, default_initial_credit_micro_usd BIGINT NOT NULL DEFAULT 0, default_model_id TEXT, registration_mode TEXT, default_space_quota BIGINT, web_search_json TEXT, sealed_web_search_api_key BYTEA, catalog_credits_per_usd BIGINT, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_providers (id TEXT PRIMARY KEY, name TEXT NOT NULL, protocol TEXT NOT NULL, base_url TEXT NOT NULL, vendor TEXT, sealed_api_key BYTEA NOT NULL, enabled BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_models (id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, display_name TEXT, context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, reads_images BIGINT NOT NULL, tools BIGINT NOT NULL, thinking_json TEXT, pricing_json TEXT, published BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_models_provider_name ON host_models(provider_id, name)",
    "CREATE TABLE IF NOT EXISTS host_space_credits (space_id TEXT PRIMARY KEY, granted_micro_usd BIGINT NOT NULL DEFAULT 0, spent_micro_usd BIGINT NOT NULL DEFAULT 0, compute_spent_micro_usd BIGINT NOT NULL DEFAULT 0, suspended BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_initial_credits (account_id TEXT PRIMARY KEY, first_space_id TEXT NOT NULL, granted_micro_usd BIGINT NOT NULL, granted_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_space_credit_grants (id TEXT PRIMARY KEY, space_id TEXT NOT NULL, kind TEXT NOT NULL, amount_micro_usd BIGINT NOT NULL, note TEXT, created_by TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_space_credit_grants_space ON host_space_credit_grants(space_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_account_credits (account_id TEXT PRIMARY KEY, granted_micro_usd BIGINT NOT NULL DEFAULT 0, spent_micro_usd BIGINT NOT NULL DEFAULT 0, compute_spent_micro_usd BIGINT NOT NULL DEFAULT 0, suspended BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_credit_grants (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, kind TEXT NOT NULL, amount_micro_usd BIGINT NOT NULL, note TEXT, created_by TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_account_credit_grants_account ON host_account_credit_grants(account_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, account_id TEXT, provider_id TEXT NOT NULL, model_id TEXT, model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, web_search_requests BIGINT NOT NULL DEFAULT 0, cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created ON host_deployment_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_account_created ON host_deployment_usage(account_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_created ON host_deployment_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, space_id TEXT NOT NULL, account_id TEXT, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, slice_index BIGINT NOT NULL, duration_seconds BIGINT NOT NULL, rate_micro_usd_per_hour BIGINT NOT NULL, cost_micro_usd BIGINT NOT NULL, created_at BIGINT NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created ON host_deployment_compute_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_account_created ON host_deployment_compute_usage(account_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_created ON host_deployment_compute_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_account_identities (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, provider_id TEXT NOT NULL, subject TEXT NOT NULL, email TEXT, created_at BIGINT NOT NULL, UNIQUE (provider_id, subject))",
    "CREATE INDEX IF NOT EXISTS host_account_identities_account ON host_account_identities(account_id)",
    "CREATE TABLE IF NOT EXISTS host_plugin_settings (config_key TEXT PRIMARY KEY, configured BIGINT NOT NULL DEFAULT 0, builtin_index BIGINT NOT NULL DEFAULT 1, hidden_builtins_json TEXT NOT NULL DEFAULT '[]', indexes_json TEXT NOT NULL DEFAULT '[]', sources_json TEXT NOT NULL DEFAULT '[]', public_directory_kind TEXT, public_directory_url TEXT, allow_custom_mcp_urls BIGINT NOT NULL DEFAULT 1, oauth_clients_configured BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients (id TEXT PRIMARY KEY, url TEXT NOT NULL UNIQUE, label TEXT, client_id TEXT NOT NULL, sealed_client_secret BYTEA, auth_method TEXT NOT NULL, scopes TEXT, send_resource BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS push_relay_channels (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, host_session_id TEXT, space_id TEXT, stream_token_hash BYTEA NOT NULL UNIQUE, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_channels_account ON push_relay_channels(account_id)",
    "CREATE TABLE IF NOT EXISTS push_relay_messages (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, payload BYTEA NOT NULL, encoding TEXT NOT NULL, ttl BIGINT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_messages_channel ON push_relay_messages(channel_id, created_at)",
];

/// Sorted, deduplicated Host table and index names derived from [`HOST_SCHEMA`].
static HOST_SCHEMA_OBJECTS: LazyLock<(Vec<String>, Vec<String>)> = LazyLock::new(|| {
    let mut tables = std::collections::BTreeSet::new();
    let mut indexes = std::collections::BTreeSet::new();
    for statement in HOST_SCHEMA {
        let trimmed = statement.trim();
        if let Some(rest) = trimmed.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            if let Some(name) = rest.split(|c: char| c.is_whitespace() || c == '(').next() {
                tables.insert(name.to_owned());
            }
        } else if let Some(rest) = trimmed
            .strip_prefix("CREATE INDEX IF NOT EXISTS ")
            .or_else(|| trimmed.strip_prefix("CREATE UNIQUE INDEX IF NOT EXISTS "))
            && let Some(name) = rest.split_whitespace().next()
        {
            indexes.insert(name.to_owned());
        }
    }
    (tables.into_iter().collect(), indexes.into_iter().collect())
});

/// Read-only verification that a Host schema (at `HOST_SCHEMA_VERSION` or an
/// already-expanded pre-current baseline) has every baseline table, valid
/// index, non-null `min_reader_version`, rollout schema contracts, relay
/// indexes, and Gateway `host_spaces` grant already converged.
///
/// Any discrepancy returns `Ok(false)` so `initialize_connection_with_role`
/// falls through to full convergence and self-heals the schema.
async fn current_host_schema_converged_in_tx(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let (host_tables, host_indexes) = &*HOST_SCHEMA_OBJECTS;
    let table_refs: Vec<&str> = host_tables.iter().map(String::as_str).collect();
    if space_schema::existing_tables(connection, &table_refs)
        .await?
        .len()
        != host_tables.len()
    {
        return Ok(false);
    }
    if !space_schema::column_exists(connection, "host_schema", "min_reader_version").await? {
        return Ok(false);
    }
    let has_min_reader: Option<bool> =
        sqlx::query_scalar("SELECT min_reader_version IS NOT NULL FROM host_schema LIMIT 1")
            .fetch_optional(&mut *connection)
            .await
            .map_err(schema_database)?;
    if has_min_reader != Some(true) {
        return Ok(false);
    }
    let valid_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(host_indexes.as_slice())
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)?;
    if valid_indexes != host_indexes.len() as i64 {
        return Ok(false);
    }
    if !host_rollout_objects_present(connection).await? {
        return Ok(false);
    }
    if let Some(gw) = space_schema::configured_gateway_role_if_exists(connection).await? {
        let gw_host_ok: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND c.relname = 'host_spaces' \
                 AND c.relkind IN ('r', 'p') \
                 AND pg_catalog.has_table_privilege($1, c.oid, 'SELECT') \
             )",
        )
        .bind(&gw)
        .fetch_one(&mut *connection)
        .await
        .map_err(schema_database)?;
        if !gw_host_ok {
            return Ok(false);
        }
    }
    Ok(true)
}

static HOST_SCHEMA_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(12 * 1024);
    for statement in HOST_SCHEMA {
        sql.push_str(statement);
        sql.push_str(";\n");
    }
    sql
});

static FRESH_HOST_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(12 * 1024);
    let mut push = |statement: &str| {
        sql.push_str(statement);
        sql.push_str(";\n");
    };
    for statement in HOST_SCHEMA {
        push(statement);
    }
    for (name, target) in PUSH_RELAY_INDEXES {
        push(&format!("CREATE INDEX IF NOT EXISTS {name} ON {target}"));
    }
    for (name, target) in SESSION_INDEXES {
        push(&format!("CREATE INDEX IF NOT EXISTS {name} ON {target}"));
    }
    push("ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT");
    push(&format!(
        "INSERT INTO host_schema (version, min_reader_version) VALUES ({HOST_SCHEMA_VERSION}, {HOST_SCHEMA_VERSION})"
    ));
    sql
});

/// Additive Host schema 15 compute pool assignment applied to an expanded v14 baseline.
const HOST_V15_SCHEMA: [&str; 3] = [
    "ALTER TABLE host_spaces ADD COLUMN IF NOT EXISTS compute_pool TEXT NOT NULL DEFAULT 'default'",
    "ALTER TABLE host_spaces ALTER COLUMN compute_pool SET DEFAULT 'default'",
    "ALTER TABLE host_spaces ALTER COLUMN compute_pool SET NOT NULL",
];

/// Additive Host schema 16 plugin directory settings and Deployment OAuth clients
/// applied to an expanded v15 baseline.
pub(crate) const HOST_V16_SCHEMA: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS host_plugin_settings (config_key TEXT PRIMARY KEY, configured BIGINT NOT NULL DEFAULT 0, builtin_index BIGINT NOT NULL DEFAULT 1, hidden_builtins_json TEXT NOT NULL DEFAULT '[]', indexes_json TEXT NOT NULL DEFAULT '[]', sources_json TEXT NOT NULL DEFAULT '[]', public_directory_kind TEXT, public_directory_url TEXT, allow_custom_mcp_urls BIGINT NOT NULL DEFAULT 1, oauth_clients_configured BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients (id TEXT PRIMARY KEY, url TEXT NOT NULL UNIQUE, label TEXT, client_id TEXT NOT NULL, sealed_client_secret BYTEA, auth_method TEXT NOT NULL, scopes TEXT, send_resource BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
];

/// Additive Host schema 17 invitation landing target columns applied to an
/// expanded v16 baseline.
pub(crate) const HOST_V17_SCHEMA: [&str; 2] = [
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS landing_kind TEXT",
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS landing_id TEXT",
];

/// Additive Host schema 18 web-search configuration, sealed key, and request
/// counter applied to an expanded v17 baseline.
pub(crate) const HOST_V18_SCHEMA: [&str; 3] = [
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS web_search_json TEXT",
    "ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS sealed_web_search_api_key BYTEA",
    "ALTER TABLE host_deployment_usage ADD COLUMN IF NOT EXISTS web_search_requests BIGINT NOT NULL DEFAULT 0",
];

/// Additive Host schema 19 optional per-Space custom domain column and partial
/// unique index applied to an expanded v18 baseline.
pub(crate) const HOST_V19_SCHEMA: [&str; 2] = [
    "ALTER TABLE host_spaces ADD COLUMN IF NOT EXISTS custom_host TEXT",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_spaces_custom_host ON host_spaces(custom_host) WHERE custom_host IS NOT NULL",
];

/// Additive Host schema 20 Account-bound Deployment credit tables and
/// `account_id` attribution columns applied to an expanded v19 baseline.
pub(crate) const HOST_V20_SCHEMA: [&str; 7] = [
    "CREATE TABLE IF NOT EXISTS host_account_credits (account_id TEXT PRIMARY KEY, granted_micro_usd BIGINT NOT NULL DEFAULT 0, spent_micro_usd BIGINT NOT NULL DEFAULT 0, compute_spent_micro_usd BIGINT NOT NULL DEFAULT 0, suspended BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_credit_grants (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, kind TEXT NOT NULL, amount_micro_usd BIGINT NOT NULL, note TEXT, created_by TEXT, created_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_account_credit_grants_account ON host_account_credit_grants(account_id, created_at DESC)",
    "ALTER TABLE host_deployment_usage ADD COLUMN IF NOT EXISTS account_id TEXT",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_account_created ON host_deployment_usage(account_id, created_at DESC)",
    "ALTER TABLE host_deployment_compute_usage ADD COLUMN IF NOT EXISTS account_id TEXT",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_account_created ON host_deployment_compute_usage(account_id, created_at DESC)",
];

/// Additive Host schema 21 Push Relay channel and bounded message tables
/// applied to an expanded v20 baseline.
pub(crate) const HOST_V21_SCHEMA: [&str; 4] = [
    "CREATE TABLE IF NOT EXISTS push_relay_channels (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, host_session_id TEXT, space_id TEXT, stream_token_hash BYTEA NOT NULL UNIQUE, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_channels_account ON push_relay_channels(account_id)",
    "CREATE TABLE IF NOT EXISTS push_relay_messages (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, payload BYTEA NOT NULL, encoding TEXT NOT NULL, ttl BIGINT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_messages_channel ON push_relay_messages(channel_id, created_at)",
];

/// Additive Host schema 22 Deployment Catalog Credit scale column applied to
/// an expanded v21 baseline.
pub(crate) const HOST_V22_SCHEMA: [&str; 1] =
    ["ALTER TABLE host_deployment_config ADD COLUMN IF NOT EXISTS catalog_credits_per_usd BIGINT"];

/// Locks the four legacy Space-credit and Deployment-usage tables in `SHARE MODE`
/// before running the one-time initial Host v20 snapshot seed so concurrent N-1
/// writes cannot land between copying `host_space_credits` and marking
/// `account_id` on historical usage rows.
pub(crate) const HOST_V20_INITIAL_SEED_LOCKS: &str = "\
LOCK TABLE host_deployment_usage, host_deployment_compute_usage, \
host_space_credits, host_space_credit_grants IN SHARE MODE;\n";

const HOST_V20_BACKFILL_SQL: &str = "\
INSERT INTO host_account_credits \
    (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
SELECT s.owner_account_id, \
       COALESCE(SUM(c.granted_micro_usd), 0)::BIGINT, \
       COALESCE(SUM(c.spent_micro_usd), 0)::BIGINT, \
       COALESCE(SUM(c.compute_spent_micro_usd), 0)::BIGINT, \
       COALESCE(MIN(c.suspended), 0)::BIGINT, \
       COALESCE(MAX(c.updated_at), 0)::BIGINT \
FROM host_space_credits c \
JOIN host_spaces s ON s.id = c.space_id \
WHERE s.deleted_at IS NULL AND s.status != 'deleted' \
GROUP BY s.owner_account_id \
ON CONFLICT (account_id) DO NOTHING;\n\
INSERT INTO host_account_credit_grants \
    (id, account_id, kind, amount_micro_usd, note, created_by, created_at) \
SELECT g.id, s.owner_account_id, g.kind, g.amount_micro_usd, g.note, g.created_by, g.created_at \
FROM host_space_credit_grants g \
JOIN host_spaces s ON s.id = g.space_id \
WHERE s.deleted_at IS NULL AND s.status != 'deleted' \
ON CONFLICT (id) DO NOTHING;\n\
UPDATE host_deployment_usage u \
SET account_id = s.owner_account_id \
FROM host_spaces s \
WHERE u.account_id IS NULL AND s.id = u.space_id;\n\
UPDATE host_deployment_compute_usage c \
SET account_id = s.owner_account_id \
FROM host_spaces s \
WHERE c.account_id IS NULL AND s.id = c.space_id;\n";

/// Exact idempotent delta reconciliation for Host v19 -> v20 rolling upgrades.
///
/// While `host_schema.min_reader_version < 20`, N-1 Pods continue writing grants
/// and revokes to `host_space_credit_grants` and usage rows with `account_id IS NULL`.
/// Each step consumes only previously unmarked deltas (`ON CONFLICT (id) DO NOTHING RETURNING`
/// or `WHERE account_id IS NULL RETURNING`), so repeated `--expand` and `--contract`
/// runs never double-count or overwrite concurrent v20 Account credit writes.
const HOST_V20_DELTA_RECONCILE_SQL: &str = "\
WITH new_grants AS ( \
    INSERT INTO host_account_credit_grants \
        (id, account_id, kind, amount_micro_usd, note, created_by, created_at) \
    SELECT g.id, s.owner_account_id, g.kind, g.amount_micro_usd, g.note, g.created_by, g.created_at \
    FROM host_space_credit_grants g \
    JOIN host_spaces s ON s.id = g.space_id \
    WHERE s.deleted_at IS NULL AND s.status != 'deleted' \
    ON CONFLICT (id) DO NOTHING \
    RETURNING account_id, amount_micro_usd, created_at \
), \
agg AS ( \
    SELECT account_id, \
           SUM(amount_micro_usd)::BIGINT AS delta, \
           MAX(created_at)::BIGINT AS max_at \
    FROM new_grants \
    GROUP BY account_id \
), \
updated AS ( \
    UPDATE host_account_credits a \
    SET granted_micro_usd = GREATEST(a.granted_micro_usd + agg.delta, 0), \
        updated_at = GREATEST(a.updated_at, agg.max_at) \
    FROM agg \
    WHERE a.account_id = agg.account_id \
    RETURNING a.account_id \
) \
INSERT INTO host_account_credits \
    (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
SELECT agg.account_id, agg.delta, 0, 0, 0, agg.max_at \
FROM agg \
LEFT JOIN updated u ON u.account_id = agg.account_id \
WHERE u.account_id IS NULL AND agg.delta > 0 \
ON CONFLICT (account_id) DO UPDATE \
SET granted_micro_usd = GREATEST(host_account_credits.granted_micro_usd + EXCLUDED.granted_micro_usd, 0), \
    updated_at = GREATEST(host_account_credits.updated_at, EXCLUDED.updated_at);\n\
WITH backfilled_model AS ( \
    UPDATE host_deployment_usage u \
    SET account_id = s.owner_account_id \
    FROM host_spaces s \
    WHERE u.account_id IS NULL AND s.id = u.space_id \
    RETURNING u.account_id, u.cost_micro_usd, u.created_at \
), \
agg AS ( \
    SELECT account_id, \
           SUM(cost_micro_usd)::BIGINT AS delta_spent, \
           MAX(created_at)::BIGINT AS max_at \
    FROM backfilled_model \
    WHERE cost_micro_usd > 0 \
    GROUP BY account_id \
) \
INSERT INTO host_account_credits \
    (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
SELECT account_id, 0, delta_spent, 0, 0, max_at \
FROM agg \
ON CONFLICT (account_id) DO UPDATE \
SET spent_micro_usd = host_account_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
    updated_at = GREATEST(host_account_credits.updated_at, EXCLUDED.updated_at);\n\
WITH backfilled_compute AS ( \
    UPDATE host_deployment_compute_usage c \
    SET account_id = s.owner_account_id \
    FROM host_spaces s \
    WHERE c.account_id IS NULL AND s.id = c.space_id \
    RETURNING c.account_id, c.cost_micro_usd, c.created_at \
), \
agg AS ( \
    SELECT account_id, \
           SUM(cost_micro_usd)::BIGINT AS delta_spent, \
           MAX(created_at)::BIGINT AS max_at \
    FROM backfilled_compute \
    WHERE cost_micro_usd > 0 \
    GROUP BY account_id \
) \
INSERT INTO host_account_credits \
    (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
SELECT account_id, 0, delta_spent, delta_spent, 0, max_at \
FROM agg \
ON CONFLICT (account_id) DO UPDATE \
SET spent_micro_usd = host_account_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
    compute_spent_micro_usd = host_account_credits.compute_spent_micro_usd + EXCLUDED.compute_spent_micro_usd, \
    updated_at = GREATEST(host_account_credits.updated_at, EXCLUDED.updated_at);\n\
INSERT INTO host_account_credits \
    (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
SELECT s.owner_account_id, 0, 0, 0, 1, COALESCE(MAX(c.updated_at), 0)::BIGINT \
FROM host_space_credits c \
JOIN host_spaces s ON s.id = c.space_id \
WHERE s.deleted_at IS NULL AND s.status != 'deleted' AND c.suspended != 0 \
GROUP BY s.owner_account_id \
ON CONFLICT (account_id) DO NOTHING;\n";

static HOST_SCHEMA_UPGRADE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::new();
    for statement in HOST_V15_SCHEMA
        .iter()
        .chain(HOST_V16_SCHEMA.iter())
        .chain(HOST_V17_SCHEMA.iter())
        .chain(HOST_V18_SCHEMA.iter())
        .chain(HOST_V19_SCHEMA.iter())
        .chain(HOST_V20_SCHEMA.iter())
        .chain(HOST_V21_SCHEMA.iter())
        .chain(HOST_V22_SCHEMA.iter())
    {
        sql.push_str(statement);
        sql.push_str(";\n");
    }
    sql
});

/// Adds Host cluster-wide transient auth/rate-limit tables and `host_schema.min_reader_version`.
pub(super) async fn ensure_host_cluster_schema(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    sqlx::raw_sql(
        "ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT;\n\
         UPDATE host_schema SET min_reader_version = version WHERE min_reader_version IS NULL;\n\
         CREATE TABLE IF NOT EXISTS auth_state (kind TEXT NOT NULL, key TEXT NOT NULL, value BYTEA NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(kind, key));\n\
         CREATE INDEX IF NOT EXISTS auth_state_expires ON auth_state(expires_at);\n\
         CREATE TABLE IF NOT EXISTS rate_limit_attempts (id BIGSERIAL PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, at BIGINT NOT NULL);\n\
         CREATE INDEX IF NOT EXISTS rate_limit_attempts_key ON rate_limit_attempts(kind, key, at);\n\
         CREATE INDEX IF NOT EXISTS rate_limit_attempts_kind ON rate_limit_attempts(kind, at);\n",
    )
    .execute(&mut *connection)
    .await.map_err(schema_database)?;
    Ok(())
}

/// Runs the idempotent PostgreSQL backfill from legacy Space-bound credits
/// (`host_space_credits` / `host_space_credit_grants`) to Account-bound credits
/// (`host_account_credits` / `host_account_credit_grants`) and fills missing
/// `account_id` columns on historical usage rows.
pub(crate) async fn backfill_account_credits_from_spaces_pg(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    sqlx::raw_sql(HOST_V20_BACKFILL_SQL)
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    Ok(())
}

/// Runs the exact idempotent delta reconciliation for Host v19 -> v20 rolling
/// upgrades, applying only N-1 grants/revokes and `account_id IS NULL` usage
/// deltas that have not yet been folded into `host_account_credits`.
pub(crate) async fn reconcile_v20_account_credits_delta_pg(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    sqlx::raw_sql(HOST_V20_DELTA_RECONCILE_SQL)
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    Ok(())
}

/// Adds Host columns, constraints and tables. Online indexes are built after commit.
pub(crate) async fn ensure_host_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(HOST_SCHEMA_UPGRADE_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    Ok(())
}

/// Grants the separate Gateway role read-only routing access to `host_spaces`.
pub(super) async fn grant_gateway_host_role(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let Some(role) = space_schema::configured_gateway_role_if_exists(connection).await? else {
        return Ok(());
    };
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(schema_database)?;
    let current_schema = space_schema::quote_pg_identifier(&current_schema);
    let quoted_role = space_schema::quote_pg_identifier(&role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT SELECT ON {current_schema}.host_spaces TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(schema_database)?;
    Ok(())
}

/// The same rollout gate applies to runtime admission, import and contract.
pub(crate) async fn host_rollout_objects_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    Ok(host_v15_schema_present(connection).await?
        && host_v16_schema_present(connection).await?
        && host_v17_schema_present(connection).await?
        && host_v18_schema_present(connection).await?
        && host_v19_schema_present(connection).await?
        && host_v20_schema_present(connection).await?
        && host_v21_schema_present(connection).await?
        && host_v22_schema_present(connection).await?
        && host_v23_schema_present(connection).await?
        && host_v24_schema_present(connection).await?)
}

/// Returns whether a Host baseline already has the schema 15 compute pool
/// column with its `NOT NULL DEFAULT 'default'` contract.
pub(crate) async fn host_v15_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
                       FROM pg_catalog.pg_attribute a \
                       JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                       JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                       JOIN pg_catalog.pg_attrdef d \
                         ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                       WHERE n.nspname = current_schema() \
                         AND c.relname = 'host_spaces' \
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
    .map_err(schema_database)
}

/// Returns whether a Host baseline already has every schema 16 object.
pub(crate) async fn host_v16_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname IN ('host_plugin_settings', 'host_mcp_oauth_clients') \
                   AND c.relkind IN ('r', 'p', 'v', 'f') \
                   AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                        OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                        OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))) = 2 \
          AND (SELECT COUNT(*) \
               FROM pg_catalog.pg_attribute a \
               JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND c.relkind IN ('r', 'p', 'v', 'f') \
                 AND ((c.relname = 'host_plugin_settings' AND a.attname IN ( \
                         'config_key', 'configured', 'builtin_index', 'hidden_builtins_json', \
                         'indexes_json', 'sources_json', 'public_directory_kind', \
                         'public_directory_url', 'allow_custom_mcp_urls', \
                         'oauth_clients_configured', 'updated_at')) \
                      OR (c.relname = 'host_mcp_oauth_clients' AND a.attname IN ( \
                         'id', 'url', 'label', 'client_id', 'sealed_client_secret', \
                         'auth_method', 'scopes', 'send_resource', 'created_at', 'updated_at'))) \
                 AND a.attnum > 0 AND NOT a.attisdropped) = 21 \
          AND EXISTS(SELECT 1 \
                     FROM pg_catalog.pg_constraint con \
                     JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     JOIN pg_catalog.pg_attribute att ON att.attrelid = con.conrelid \
                     WHERE n.nspname = current_schema() \
                       AND c.relname = 'host_mcp_oauth_clients' \
                       AND con.contype = 'u' \
                       AND att.attname = 'url' \
                       AND att.attnum = ANY(con.conkey) \
                       AND att.attnum > 0 AND NOT att.attisdropped \
                       AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                            OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                            OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')) \
                       AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                            OR pg_catalog.has_column_privilege(c.oid, att.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Returns whether a Host baseline already has every schema 17 object.
pub(crate) async fn host_v17_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT COUNT(*) = 2 \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'space_invitations' \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname IN ('landing_kind', 'landing_id') \
           AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text' \
           AND a.attnum > 0 AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
        .map_err(|error| SchemaError::Database(error.to_string()))
}

/// Returns whether a Host baseline already has every schema 18 column.
pub(crate) async fn host_v18_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    for (table, column) in [
        ("host_deployment_config", "web_search_json"),
        ("host_deployment_config", "sealed_web_search_api_key"),
        ("host_deployment_usage", "web_search_requests"),
    ] {
        if !space_schema::column_exists(connection, table, column).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Returns whether a Host baseline already has every schema 19 column and index.
pub(crate) async fn host_v19_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    if !space_schema::column_exists(connection, "host_spaces", "custom_host").await? {
        return Ok(false);
    }
    let has_index: bool = sqlx::query_scalar(
        "SELECT EXISTS (\
            SELECT 1 FROM pg_catalog.pg_index i \
            JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
            WHERE n.nspname = current_schema() \
              AND c.relname = 'host_spaces_custom_host' \
              AND i.indisvalid AND i.indisunique\
        )",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| SchemaError::Database(error.to_string()))?;
    Ok(has_index)
}

/// Returns whether a Host baseline already has every schema 21 Push Relay
/// table and index.
pub(crate) async fn host_v21_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let tables = ["push_relay_channels", "push_relay_messages"];
    if space_schema::existing_tables(connection, &tables)
        .await?
        .len()
        != tables.len()
    {
        return Ok(false);
    }
    let valid_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(["push_relay_channels_account", "push_relay_messages_channel"].as_slice())
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| SchemaError::Database(error.to_string()))?;
    Ok(valid_indexes == 2)
}

/// Returns whether a Host baseline already has the schema 22
/// `host_deployment_config.catalog_credits_per_usd` column.
pub(crate) async fn host_v22_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    space_schema::column_exists(
        connection,
        "host_deployment_config",
        "catalog_credits_per_usd",
    )
    .await
}

async fn host_index_status(
    connection: &mut PgConnection,
    indexes: &[(&str, &str)],
) -> Result<Vec<(String, bool)>, SchemaError> {
    let names: Vec<&str> = indexes.iter().map(|(name, _)| *name).collect();
    sqlx::query_as(
        "SELECT c.relname::text, i.indisvalid \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() AND c.relname = ANY($1)",
    )
    .bind(names.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(schema_database)
}

async fn host_indexes_present(
    connection: &mut PgConnection,
    indexes: &[(&str, &str)],
) -> Result<bool, SchemaError> {
    let status = host_index_status(connection, indexes).await?;
    Ok(status.len() == indexes.len() && status.iter().all(|(_, valid)| *valid))
}

pub(crate) async fn host_v23_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    host_indexes_present(connection, &PUSH_RELAY_INDEXES).await
}

/// Returns whether a Host baseline already has every schema 24 Session lookup
/// index.
pub(crate) async fn host_v24_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    host_indexes_present(connection, &SESSION_INDEXES).await
}

async fn ensure_concurrent_host_indexes(
    connection: &mut PgConnection,
    indexes: &[(&str, &str)],
) -> Result<(), SchemaError> {
    let status = host_index_status(connection, indexes).await?;
    for &(name, target) in indexes {
        if let Some((_, valid)) = status.iter().find(|(index, _)| index == name) {
            if *valid {
                continue;
            }
            // A failed concurrent build leaves an INVALID index behind.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP INDEX CONCURRENTLY {name}"
            )))
            .execute(&mut *connection)
            .await
            .map_err(schema_database)?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX CONCURRENTLY IF NOT EXISTS {name} ON {target}"
        )))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    }
    Ok(())
}

/// Called in autocommit mode under the same session lock as the Space indexes.
pub(super) async fn ensure_concurrent_indexes(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    space_schema::ensure_concurrent_space_indexes(connection).await?;
    ensure_concurrent_host_indexes(connection, &PUSH_RELAY_INDEXES).await?;
    ensure_concurrent_host_indexes(connection, &SESSION_INDEXES).await
}

async fn repair_concurrent_indexes(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if host_v23_schema_present(connection).await? && host_v24_schema_present(connection).await? {
        return space_schema::ensure_concurrent_space_indexes_locked(connection).await;
    }
    let lock = space_schema::acquire_schema_session_lock(
        connection,
        space_schema::CONCURRENT_INDEX_SESSION_LOCK_KEY,
    )
    .await?;
    let result = ensure_concurrent_indexes(connection).await;
    let unlock = space_schema::release_schema_session_lock(connection, lock).await;
    result.and(unlock)
}

/// Returns whether a Host baseline already has every schema 20 table, column,
/// and index for Account-bound Deployment credits.
pub(crate) async fn host_v20_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let tables = ["host_account_credits", "host_account_credit_grants"];
    if space_schema::existing_tables(connection, &tables)
        .await?
        .len()
        != tables.len()
    {
        return Ok(false);
    }
    for (table, column) in [
        ("host_deployment_usage", "account_id"),
        ("host_deployment_compute_usage", "account_id"),
    ] {
        if !space_schema::column_exists(connection, table, column).await? {
            return Ok(false);
        }
    }
    let valid_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(
        [
            "host_account_credit_grants_account",
            "host_deployment_usage_account_created",
            "host_deployment_compute_usage_account_created",
        ]
        .as_slice(),
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| SchemaError::Database(error.to_string()))?;
    Ok(valid_indexes == 3)
}

/// Result of unified Space + Host schema initialization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct InitOutcome {
    /// Whether initialization executed DDL/grants (as opposed to taking the
    /// read-only already-converged fast path).
    pub(crate) changed: bool,
    pub(crate) space_version: i64,
    pub(crate) host_version: i64,
}

/// Creates or verifies both the Space and Host baseline schemas in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let _ = initialize_with_outcome(pool).await?;
    Ok(())
}

/// Creates or verifies both the Space and Host baseline schemas, reporting
/// whether DDL ran and the resulting physical Space/Host schema versions.
pub(crate) async fn initialize_with_outcome(pool: &PgPool) -> Result<InitOutcome, SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    let role = space_schema::configured_runtime_role()?;
    initialize_connection_with_role_outcome(&mut connection, role.as_deref()).await
}

fn postgres_error_to_schema_error(error: PostgresError) -> SchemaError {
    match error {
        PostgresError::Schema(schema) => schema,
        PostgresError::Database(db) => schema_database(db),
        PostgresError::Config(message) => SchemaError::Database(message),
        PostgresError::Io(io) => SchemaError::Database(io.to_string()),
    }
}

async fn read_optional_min_reader(
    connection: &mut PgConnection,
    table: &'static str,
) -> Result<Option<i64>, SchemaError> {
    if !space_schema::column_exists(connection, table, "min_reader_version").await? {
        return Ok(None);
    }
    sqlx::query_scalar::<_, Option<i64>>(sqlx::AssertSqlSafe(format!(
        "SELECT min_reader_version FROM {table}"
    )))
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Initializes a Standalone PostgreSQL database, automatically running the
/// single-shot offline upgrade when an existing schema is behind this build.
pub(crate) async fn initialize_standalone(pool: &PgPool) -> Result<(), SchemaError> {
    let wait = Duration::from_secs(u64::try_from(CLUSTER_LEASE_TTL_SECS).unwrap_or(15) + 2);
    initialize_standalone_with_wait(pool, wait).await
}

pub(crate) async fn initialize_standalone_with_wait(
    pool: &PgPool,
    max_heartbeat_wait: Duration,
) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_standalone_with_wait_and_role(pool, max_heartbeat_wait, role.as_deref()).await
}

pub(crate) async fn initialize_standalone_with_wait_and_role(
    pool: &PgPool,
    max_heartbeat_wait: Duration,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    if space_schema::schema_is_empty(&mut connection).await? {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    }
    let space_version = space_schema::table_version(&mut connection, "neha_schema").await?;
    let host_version = space_schema::table_version(&mut connection, "host_schema").await?;
    let (Some(space), Some(host)) = (space_version, host_version) else {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    };
    if space > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: space,
            supported: SCHEMA_VERSION,
        });
    }
    if host > HOST_SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: host,
            supported: HOST_SCHEMA_VERSION,
        });
    }
    let space_min = read_optional_min_reader(&mut connection, "neha_schema").await?;
    let host_min = read_optional_min_reader(&mut connection, "host_schema").await?;
    if let Some(minimum) = space_min.filter(|&version| version > SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: SCHEMA_VERSION,
        });
    }
    if let Some(minimum) = host_min.filter(|&version| version > HOST_SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: HOST_SCHEMA_VERSION,
        });
    }
    if space == SCHEMA_VERSION
        && space_min == Some(SCHEMA_VERSION)
        && host == HOST_SCHEMA_VERSION
        && host_min == Some(HOST_SCHEMA_VERSION)
    {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    }
    if space < space_schema::OLDEST_MIGRATABLE_SPACE_VERSION
        || host < OLDEST_MIGRATABLE_HOST_VERSION
    {
        return Err(SchemaError::Database(format!(
            "unsupported PostgreSQL baseline Space {space}/Host {host}; Standalone automatic upgrade supports Space {} through {} and Host {} through {}; upgrade through an intermediate release or restore a supported backup",
            space_schema::OLDEST_MIGRATABLE_SPACE_VERSION,
            SCHEMA_VERSION,
            OLDEST_MIGRATABLE_HOST_VERSION,
            HOST_SCHEMA_VERSION,
        )));
    }
    if space_schema::validate_runtime_role(runtime_role)?.is_none() {
        return Err(SchemaError::Database(
            "offline migration requires NEHA_PG_RUNTIME_ROLE so the runtime role's grants and event-delete guard can be finalized; set it and restart"
                .to_owned(),
        ));
    }
    // After `docker compose up -d`, the just-stopped container's `cluster_nodes`
    // heartbeat row stays within `CLUSTER_LEASE_TTL_SECS` for a few seconds.
    // Wait up to one lease window for a stopped instance to expire; a live
    // Cluster Pod keeps renewing every 3s, so Standalone still fails closed.
    let deadline = Instant::now() + max_heartbeat_wait;
    let mut logged_wait = false;
    loop {
        let active = migrate_schema::any_active_nodes(&mut connection)
            .await
            .map_err(postgres_error_to_schema_error)?;
        if active == 0 {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if !logged_wait {
            tracing::info!(
                active_nodes = active,
                max_wait_secs = max_heartbeat_wait.as_secs(),
                from_space = space,
                from_host = host,
                "waiting for previous instance heartbeats to expire before upgrading Standalone PostgreSQL schema"
            );
            logged_wait = true;
        }
        let sleep = Duration::from_millis(500).min(deadline.saturating_duration_since(now));
        tokio::time::sleep(sleep).await;
    }
    let report = migrate_schema::run_migrate_schema_on_connection_with_role(
        &mut connection,
        SchemaMigration::Offline,
        runtime_role,
    )
    .await
    .map_err(postgres_error_to_schema_error)?;
    tracing::info!(
        from_space = space,
        from_host = host,
        to_space = report.space_version,
        to_host = report.host_version,
        updated_spaces = report.updated_spaces,
        "standalone PostgreSQL schema upgraded automatically on startup"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn initialize_with_role(
    pool: &PgPool,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    initialize_connection_with_role(&mut connection, runtime_role).await
}

/// Creates or verifies both the Space and Host baseline schemas on one owner connection.
pub async fn initialize_connection(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_connection_with_role(connection, role.as_deref()).await
}

pub(crate) async fn initialize_connection_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let _ = initialize_connection_with_role_outcome(connection, runtime_role).await?;
    Ok(())
}

async fn initialize_connection_with_role_outcome(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<InitOutcome, SchemaError> {
    let mut transaction = connection.begin().await.map_err(schema_database)?;
    space_schema::acquire_init_lock(&mut transaction).await?;
    if space_schema::schema_is_empty(&mut transaction).await? {
        space_schema::install_fresh_space_tables_in_tx(&mut transaction).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_HOST_BASELINE_SQL.as_str()))
            .execute(&mut *transaction)
            .await
            .map_err(schema_database)?;
        space_schema::finalize_fresh_space_in_tx_for(&mut transaction, runtime_role).await?;
        grant_gateway_host_role(&mut transaction).await?;
        transaction.commit().await.map_err(schema_database)?;
        return Ok(InitOutcome {
            changed: true,
            space_version: SCHEMA_VERSION,
            host_version: HOST_SCHEMA_VERSION,
        });
    }
    let space_version = space_schema::table_version(&mut transaction, "neha_schema").await?;
    let host_version = space_schema::table_version(&mut transaction, "host_schema").await?;
    match (space_version, host_version) {
        (Some(space), Some(host)) => {
            if space > SCHEMA_VERSION || host > HOST_SCHEMA_VERSION {
                return Err(SchemaError::TooNew {
                    found: space.max(host),
                    supported: SCHEMA_VERSION.max(HOST_SCHEMA_VERSION),
                });
            }
            if space < space_schema::OLDEST_SUPPORTED_SPACE_VERSION
                || host < OLDEST_STARTUP_HOST_VERSION
            {
                let action = if space >= space_schema::OLDEST_MIGRATABLE_SPACE_VERSION
                    && host >= OLDEST_MIGRATABLE_HOST_VERSION
                {
                    "stop all Neha Pods and run migrate-schema --offline, or restore a supported backup"
                } else {
                    "restore a supported backup or migrate it offline"
                };
                return Err(SchemaError::Database(sqlx::Error::Configuration(
                    format!(
                        "unsupported PostgreSQL baseline Space {space}/Host {host}; supported Space versions are {} through {} and Host versions are {} through {}; {action}",
                        space_schema::OLDEST_SUPPORTED_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_STARTUP_HOST_VERSION,
                        HOST_SCHEMA_VERSION
                    )
                    .into(),
                ).to_string()));
            }
            if space < SCHEMA_VERSION || host < HOST_SCHEMA_VERSION {
                space_schema::verify_existing_space_objects_in_tx(&mut transaction, space).await?;
                if host < HOST_SCHEMA_VERSION
                    && !host_rollout_objects_present(&mut transaction).await?
                {
                    return Err(SchemaError::Database(
                        sqlx::Error::Configuration(
                            format!(
                                "the PostgreSQL Host schema {host} baseline is missing rollout objects; run migrate-schema --expand before startup"
                            )
                            .into(),
                        )
                        .to_string(),
                    ));
                }
                if space_schema::current_space_schema_converged_in_tx(
                    &mut transaction,
                    runtime_role,
                )
                .await?
                    && current_host_schema_converged_in_tx(&mut transaction).await?
                {
                    transaction.commit().await.map_err(schema_database)?;
                    return Ok(InitOutcome {
                        changed: false,
                        space_version: space,
                        host_version: host,
                    });
                }
                // Existing baselines keep their physical version and minimum reader
                // versions. The presence gates above prevent startup from installing
                // missing rollout tables or columns.
                space_schema::upgrade_space_tables_in_tx(&mut transaction).await?;
                ensure_host_cluster_schema(&mut transaction).await?;
                ensure_host_schema(&mut transaction).await?;
                space_schema::grant_runtime_role_for(&mut transaction, runtime_role).await?;
                grant_gateway_host_role(&mut transaction).await?;
                // A shared schema 39 is not proof that contract finalized the
                // event ACL; only the durable marker is.
                space_schema::preserve_finalized_event_delete_guard_for(
                    &mut transaction,
                    runtime_role,
                )
                .await?;
                transaction.commit().await.map_err(schema_database)?;
                repair_concurrent_indexes(connection).await?;
                return Ok(InitOutcome {
                    changed: true,
                    space_version: space,
                    host_version: host,
                });
            }
            space_schema::verify_space_baseline_objects_in_tx(&mut transaction, space).await?;
            if space_schema::current_space_schema_converged_in_tx(&mut transaction, runtime_role)
                .await?
                && current_host_schema_converged_in_tx(&mut transaction).await?
            {
                transaction.commit().await.map_err(schema_database)?;
                return Ok(InitOutcome {
                    changed: false,
                    space_version: space,
                    host_version: host,
                });
            }
        }
        (None, None) => {}
        _ => {
            return Err(SchemaError::Database(
                sqlx::Error::Configuration("the PostgreSQL baseline is incomplete".into())
                    .to_string(),
            ));
        }
    }
    initialize_convergence_with_role(&mut transaction, runtime_role).await?;
    transaction.commit().await.map_err(schema_database)?;
    repair_concurrent_indexes(connection).await?;
    Ok(InitOutcome {
        changed: true,
        space_version: SCHEMA_VERSION,
        host_version: HOST_SCHEMA_VERSION,
    })
}

#[cfg(test)]
async fn initialize_convergence(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_convergence_with_role(connection, role.as_deref()).await
}

async fn initialize_convergence_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    space_schema::converge_space_tables_in_tx(connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(HOST_SCHEMA_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    ensure_host_schema(connection).await?;
    ensure_host_cluster_schema(connection).await?;
    space_schema::check_version(connection, "host_schema", HOST_SCHEMA_VERSION).await?;
    space_schema::grant_runtime_role_for(connection, runtime_role).await?;
    grant_gateway_host_role(connection).await?;
    space_schema::preserve_finalized_event_delete_guard_for(connection, runtime_role).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HOST_SCHEMA, HOST_SCHEMA_VERSION, ensure_host_schema, host_v15_schema_present,
        host_v16_schema_present, host_v17_schema_present, host_v18_schema_present,
        host_v19_schema_present, host_v20_schema_present, host_v21_schema_present,
        host_v22_schema_present, initialize, initialize_convergence,
    };
    use crate::postgres::{test_admin_pool, test_database_url, test_pool, verify_schema_versions};
    use neha_record_sql::postgres::drop_test_schema;

    #[test]
    fn host_schema_names_do_not_collide_with_space_tables() {
        for statement in HOST_SCHEMA {
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS accounts"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS sessions"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS spaces"));
        }
    }

    #[tokio::test]
    async fn postgres_host_oldest_supported_without_expanded_objects_is_refused() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for statement in [
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS web_search_json",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS sealed_web_search_api_key",
            "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS web_search_requests",
            "DROP TABLE IF EXISTS host_deployment_usage",
            "DROP TABLE IF EXISTS host_account_credit_grants",
            "DROP TABLE IF EXISTS host_account_credits",
            "DROP TABLE IF EXISTS push_relay_messages",
            "DROP TABLE IF EXISTS push_relay_channels",
            "DROP TABLE IF EXISTS host_space_credit_grants",
            "DROP TABLE IF EXISTS host_account_initial_credits",
            "DROP TABLE IF EXISTS host_space_credits",
            "DROP TABLE IF EXISTS host_models",
            "DROP TABLE IF EXISTS host_providers",
            "DROP TABLE IF EXISTS host_deployment_config",
            "DROP TABLE IF EXISTS host_device_logins",
            "DROP TABLE IF EXISTS host_authenticators",
            "DROP TABLE IF EXISTS host_passkeys",
            "DROP TABLE IF EXISTS host_deployment_compute_usage",
            "DROP TABLE IF EXISTS host_account_identities",
            "DROP TABLE IF EXISTS host_plugin_settings",
            "DROP TABLE IF EXISTS host_mcp_oauth_clients",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS custom_host",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS compute_pool",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_kind",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_id",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 2)
            .execute(&admin)
            .await
            .unwrap();
        let error = initialize(&admin).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        let error = verify_schema_versions(&pool).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        pool.close().await;
        admin.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_host_v15_through_v19_probes_detect_drops_and_restore() {
        use sqlx::Connection as _;

        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();

        // v15: compute_pool column, DEFAULT 'default', and NOT NULL contract.
        assert!(
            host_v15_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 15 compute_pool contract"
        );
        for (label, statement) in [
            (
                "missing compute_pool column",
                "ALTER TABLE host_spaces DROP COLUMN compute_pool",
            ),
            (
                "compute_pool without DEFAULT 'default'",
                "ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP DEFAULT",
            ),
            (
                "nullable compute_pool column",
                "ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP NOT NULL",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v15_schema_present(&mut connection).await.unwrap(),
                "{label} must fail the v15 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v15_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v16: both plugin tables, unique OAuth client URL, and settings columns.
        assert!(
            host_v16_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have both schema 16 plugin tables"
        );
        for table in ["host_plugin_settings", "host_mcp_oauth_clients"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v16_schema_present(&mut connection).await.unwrap(),
                "a Host without {table} must fail the v16 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v16_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {table}"
            );
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query(
                "ALTER TABLE host_mcp_oauth_clients DROP CONSTRAINT host_mcp_oauth_clients_url_key",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            assert!(
                !host_v16_schema_present(&mut tx).await.unwrap(),
                "a Host without the unique OAuth client URL must fail the v16 probe"
            );
            tx.rollback().await.unwrap();
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query("ALTER TABLE host_plugin_settings DROP COLUMN oauth_clients_configured")
                .execute(&mut *tx)
                .await
                .unwrap();
            assert!(
                !host_v16_schema_present(&mut tx).await.unwrap(),
                "a Host without a schema 16 column must fail the v16 probe"
            );
            tx.rollback().await.unwrap();
        }

        // v17: space_invitations landing columns and their text type.
        assert!(
            host_v17_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 17 landing columns"
        );
        for column in ["landing_kind", "landing_id"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE space_invitations DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                !host_v17_schema_present(&mut connection).await.unwrap(),
                "a Host without {column} must fail the v17 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v17_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {column}"
            );
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query(
                "ALTER TABLE space_invitations ALTER COLUMN landing_kind TYPE BIGINT USING NULL",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            assert!(
                !host_v17_schema_present(&mut tx).await.unwrap(),
                "a non-text landing column must fail the v17 probe"
            );
            tx.rollback().await.unwrap();
        }

        // v18: web-search columns on host_deployment_config and host_deployment_usage.
        assert!(
            host_v18_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 18 web-search columns"
        );
        for (table, column) in [
            ("host_deployment_config", "web_search_json"),
            ("host_deployment_config", "sealed_web_search_api_key"),
            ("host_deployment_usage", "web_search_requests"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                !host_v18_schema_present(&mut connection).await.unwrap(),
                "a Host without {table}.{column} must fail the v18 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v18_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {table}.{column}"
            );
        }

        // v19: custom_host column and unique index on host_spaces.
        assert!(
            host_v19_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 19 custom_host column and index"
        );
        for (label, statement) in [
            (
                "host_spaces_custom_host",
                "DROP INDEX host_spaces_custom_host",
            ),
            (
                "host_spaces.custom_host",
                "ALTER TABLE host_spaces DROP COLUMN custom_host",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v19_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v19 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v19_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v20: Account-bound credit tables and account_id attribution columns.
        assert!(
            host_v20_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 20 Account-credit objects"
        );
        for (label, statement) in [
            ("host_account_credits", "DROP TABLE host_account_credits"),
            (
                "host_account_credit_grants",
                "DROP TABLE host_account_credit_grants",
            ),
            (
                "host_deployment_usage.account_id",
                "ALTER TABLE host_deployment_usage DROP COLUMN account_id",
            ),
            (
                "host_deployment_compute_usage.account_id",
                "ALTER TABLE host_deployment_compute_usage DROP COLUMN account_id",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v20_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v20 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v20_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v21: Push Relay channel and message tables with their indexes.
        assert!(
            host_v21_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 21 Push Relay tables and indexes"
        );
        for (label, statement) in [
            ("push_relay_messages", "DROP TABLE push_relay_messages"),
            ("push_relay_channels", "DROP TABLE push_relay_channels"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v21_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v21 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v21_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v22: host_deployment_config.catalog_credits_per_usd column.
        assert!(
            host_v22_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 22 catalog_credits_per_usd column"
        );
        sqlx::query("ALTER TABLE host_deployment_config DROP COLUMN catalog_credits_per_usd")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !host_v22_schema_present(&mut connection).await.unwrap(),
            "a Host without catalog_credits_per_usd must fail the v22 probe"
        );
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v22_schema_present(&mut connection).await.unwrap(),
            "ensure_host_schema restores catalog_credits_per_usd"
        );

        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_fresh_baseline_matches_full_convergence() {
        use sqlx::Connection as _;

        let Some(base_url) = test_database_url() else {
            return;
        };
        let isolated = crate::postgres::IsolatedTestDatabase::create(&base_url)
            .await
            .unwrap();
        let url = isolated.url().to_owned();
        let (runtime, fresh_schema) = test_pool(&url).await.unwrap();
        let fresh_admin = test_admin_pool(&url, &fresh_schema).await.unwrap();

        let converged_schema = format!("neha_host_converge_{}", uuid::Uuid::new_v4().simple());
        let mut conn = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {converged_schema};\nSET search_path TO {converged_schema}, public;\n"
        )))
        .execute(&mut conn)
        .await
        .unwrap();
        let mut tx = conn.begin().await.unwrap();
        initialize_convergence(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        super::ensure_concurrent_indexes(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        let converged_admin = test_admin_pool(&url, &converged_schema).await.unwrap();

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
            "fresh Space+Host baseline fast path must match full convergence bidirectionally"
        );

        initialize(&fresh_admin).await.unwrap();
        let after_reinit = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        assert_eq!(
            fresh_snap, after_reinit,
            "re-running initialize on a fresh baseline must be idempotent"
        );
        // Confirm the read-only fast path accepts the healthy converged baseline
        // and falls through to self-heal whenever a Space or Host object or
        // runtime-role ACL is damaged at the current version.
        {
            let mut conn = fresh_admin.acquire().await.unwrap();
            assert!(
                super::space_schema::current_space_schema_converged_in_tx(&mut conn, None)
                    .await
                    .unwrap()
                    && super::current_host_schema_converged_in_tx(&mut conn)
                        .await
                        .unwrap(),
                "a freshly initialized baseline must satisfy the read-only fast path"
            );
            let role = Some("neha_runtime");
            super::initialize_connection_with_role(&mut conn, role)
                .await
                .unwrap();
            assert!(
                super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                    .await
                    .unwrap()
                    && super::current_host_schema_converged_in_tx(&mut conn)
                        .await
                        .unwrap(),
                "a baseline initialized with runtime_role must satisfy the read-only fast path"
            );
            let mutated_guard = format!(
                "CREATE OR REPLACE FUNCTION neha_purge_space_events(target_space UUID) \
                 RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
                 SET search_path = \"{fresh_schema}\", pg_catalog, pg_temp \
                 AS $neha$ BEGIN RETURN 0; END $neha$;\n\
                 REVOKE ALL ON FUNCTION neha_purge_space_events(UUID) FROM PUBLIC;\n\
                 GRANT EXECUTE ON FUNCTION neha_purge_space_events(UUID) TO neha_runtime;"
            );
            let mutated_cross_fn = format!(
                "CREATE OR REPLACE FUNCTION neha_pending_worker_cleanups() \
                 RETURNS TABLE(space_id UUID, epoch BIGINT, keep_data BOOLEAN, current_epoch BIGINT) \
                 LANGUAGE sql STABLE SECURITY DEFINER \
                 SET search_path = \"{fresh_schema}\", pg_catalog, pg_temp \
                 SET neha.cross_space_scan = '1' \
                 AS $neha$ SELECT wc.space_id, wc.epoch, wc.keep_data, 0::BIGINT FROM space_worker_cleanups wc $neha$;\n\
                 REVOKE ALL ON FUNCTION neha_pending_worker_cleanups() FROM PUBLIC;\n\
                 GRANT EXECUTE ON FUNCTION neha_pending_worker_cleanups() TO neha_runtime;"
            );
            let damages = [
                ("dropped Host index", "DROP INDEX host_spaces_custom_host"),
                (
                    "dropped relay index",
                    "DROP INDEX push_relay_channels_session",
                ),
                (
                    "dropped Space concurrent index",
                    "DROP INDEX runs_started_at",
                ),
                (
                    "dropped Space v75 column",
                    "ALTER TABLE background_processes DROP COLUMN externally_tainted",
                ),
                (
                    "dropped event-delete guard",
                    "DROP FUNCTION neha_purge_space_events(UUID)",
                ),
                (
                    "unlocked event-delete guard search_path",
                    "ALTER FUNCTION neha_purge_space_events(UUID) RESET search_path",
                ),
                ("mutated event-delete guard body", mutated_guard.as_str()),
                (
                    "mutated neha_current_space_id body",
                    "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID \
                     LANGUAGE sql STABLE AS $$ SELECT NULL::UUID $$",
                ),
                (
                    "mutated cross-Space function body",
                    mutated_cross_fn.as_str(),
                ),
                (
                    "dropped RLS policy",
                    "DROP POLICY neha_space_isolation ON events",
                ),
                (
                    "re-granted DELETE on finalized events",
                    "GRANT DELETE ON events TO neha_runtime",
                ),
            ];
            // Verify every single damage trips the read-only fast path in
            // isolation using transactional DDL rollbacks.
            for (label, damage) in &damages {
                let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
                sqlx::raw_sql(sqlx::AssertSqlSafe(*damage))
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                let converged =
                    super::space_schema::current_space_schema_converged_in_tx(&mut tx, role)
                        .await
                        .unwrap()
                        && super::current_host_schema_converged_in_tx(&mut tx)
                            .await
                            .unwrap();
                assert!(
                    !converged,
                    "read-only fast path must detect {label} and fall through to convergence"
                );
                tx.rollback().await.unwrap();
            }
            // Group non-overlapping damages into three full convergence passes
            // (splitting the three mutually-overlapping mutations of
            // `neha_purge_space_events(UUID)`) so every object's self-heal is
            // verified without repeating ten identical full convergences.
            let heal_passes: [(&str, &[usize]); 3] = [
                (
                    "all independent baseline damages",
                    &[0, 1, 2, 3, 6, 7, 8, 9],
                ),
                ("unlocked event-delete guard search_path", &[4]),
                ("mutated event-delete guard body", &[5]),
            ];
            for (pass_label, indices) in heal_passes {
                for &index in indices {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(damages[index].1))
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                let converged =
                    super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                        .await
                        .unwrap()
                        && super::current_host_schema_converged_in_tx(&mut conn)
                            .await
                            .unwrap();
                assert!(
                    !converged,
                    "read-only fast path must detect {pass_label} and fall through to convergence"
                );
                super::initialize_connection_with_role(&mut conn, role)
                    .await
                    .unwrap();
                assert!(
                    super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                        .await
                        .unwrap()
                        && super::current_host_schema_converged_in_tx(&mut conn)
                            .await
                            .unwrap(),
                    "initialize must self-heal {pass_label}"
                );
            }
        }
        assert_eq!(
            fresh_snap,
            snapshot_catalog(&fresh_admin, &fresh_schema).await,
            "self-healed baseline must match full convergence bit-for-bit"
        );
        verify_schema_versions(&runtime).await.unwrap();

        converged_admin.close().await;
        fresh_admin.close().await;
        runtime.close().await;
        let mut cleanup = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {converged_schema} CASCADE"
        )))
        .execute(&mut cleanup)
        .await
        .unwrap();
        cleanup.close().await.unwrap();
        drop_test_schema(&url, &fresh_schema).await.unwrap();
        isolated.drop_database().await.unwrap();
    }
}
