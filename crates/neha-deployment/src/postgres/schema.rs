//! Host PostgreSQL baseline schema and unified Space + Host initialization.

use std::sync::LazyLock;

use neha_space::postgres::schema as space_schema;
use neha_space::schema::{SCHEMA_VERSION, SchemaError, schema_database};
use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use neha_host::HOST_SCHEMA_VERSION;

pub(crate) const OLDEST_SUPPORTED_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;
pub(crate) const OLDEST_STARTUP_HOST_VERSION: i64 = HOST_SCHEMA_VERSION - 2;

pub(crate) const HOST_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS host_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS host_accounts (id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, is_operator BIGINT NOT NULL, space_quota BIGINT NOT NULL, status TEXT NOT NULL DEFAULT 'active', email_verified BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, CONSTRAINT host_accounts_identifier CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_accounts_username ON host_accounts(lower(username COLLATE \"C\")) WHERE username IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS host_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA)",
    "CREATE TABLE IF NOT EXISTS host_spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, name TEXT NOT NULL, owner_account_id TEXT NOT NULL, status TEXT NOT NULL, created_at BIGINT NOT NULL, deleted_at BIGINT, directory_synced_seq BIGINT, compute_pool TEXT NOT NULL DEFAULT 'default')",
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
    "CREATE TABLE IF NOT EXISTS host_account_identities (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, provider_id TEXT NOT NULL, subject TEXT NOT NULL, email TEXT, created_at BIGINT NOT NULL, UNIQUE (provider_id, subject))",
    "CREATE INDEX IF NOT EXISTS host_account_identities_account ON host_account_identities(account_id)",
    "CREATE TABLE IF NOT EXISTS host_plugin_settings (config_key TEXT PRIMARY KEY, configured BIGINT NOT NULL DEFAULT 0, builtin_index BIGINT NOT NULL DEFAULT 1, hidden_builtins_json TEXT NOT NULL DEFAULT '[]', indexes_json TEXT NOT NULL DEFAULT '[]', sources_json TEXT NOT NULL DEFAULT '[]', public_directory_kind TEXT, public_directory_url TEXT, allow_custom_mcp_urls BIGINT NOT NULL DEFAULT 1, oauth_clients_configured BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients (id TEXT PRIMARY KEY, url TEXT NOT NULL UNIQUE, label TEXT, client_id TEXT NOT NULL, sealed_client_secret BYTEA, auth_method TEXT NOT NULL, scopes TEXT, send_resource BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)",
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
pub(crate) const HOST_V12_DIRECTORY_INDEXES: [&str; 2] = [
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

static FRESH_HOST_BASELINE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::with_capacity(12 * 1024);
    let mut push = |statement: &str| {
        sql.push_str(statement);
        sql.push_str(";\n");
    };
    for statement in HOST_SCHEMA.iter().chain(HOST_V12_DIRECTORY_INDEXES.iter()) {
        push(statement);
    }
    push("ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT");
    push(&format!(
        "INSERT INTO host_schema (version, min_reader_version) VALUES ({HOST_SCHEMA_VERSION}, {HOST_SCHEMA_VERSION})"
    ));
    sql
});

/// Additive Host schema 13 external sign-in objects applied to an expanded v12 baseline.
const HOST_V13_SCHEMA: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS host_account_identities (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, provider_id TEXT NOT NULL, subject TEXT NOT NULL, email TEXT, created_at BIGINT NOT NULL, UNIQUE (provider_id, subject))",
    "CREATE INDEX IF NOT EXISTS host_account_identities_account ON host_account_identities(account_id)",
];

/// Additive Host schema 14 Space invitation recipient targeting applied to an expanded v13 baseline.
const HOST_V14_SCHEMA: [&str; 3] = [
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS recipient_identifier TEXT",
    "ALTER TABLE space_invitations ADD COLUMN IF NOT EXISTS declined_at BIGINT",
    "CREATE INDEX IF NOT EXISTS space_invitations_recipient ON space_invitations(recipient_identifier, expires_at) WHERE recipient_identifier IS NOT NULL",
];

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

static HOST_SCHEMA_UPGRADE_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut sql = String::new();
    for statement in HOST_V11_SCHEMA
        .iter()
        .chain(HOST_V12_SCHEMA.iter())
        .chain(HOST_V13_SCHEMA.iter())
        .chain(HOST_V14_SCHEMA.iter())
        .chain(HOST_V15_SCHEMA.iter())
        .chain(HOST_V16_SCHEMA.iter())
        .chain(HOST_V17_SCHEMA.iter())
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

/// Adds the Host schema 11/12/13/14/15/16/17 columns, constraints, tables, and indexes in place.
pub(crate) async fn ensure_host_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let rate_marker_present = space_schema::column_exists(
        connection,
        "host_deployment_config",
        "hosted_compute_rate_configured",
    )
    .await?;
    let rate_present_before = space_schema::column_exists(
        connection,
        "host_deployment_config",
        "hosted_compute_rate_micro_usd_per_hour",
    )
    .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(HOST_SCHEMA_UPGRADE_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    if !rate_marker_present && rate_present_before {
        // A pre-#731 row had no rate column at all: the added column's
        // default 0 is not an Operator choice. A #731 row did have the column,
        // so every stored value (including an explicit 0) is authoritative.
        sqlx::query("UPDATE host_deployment_config SET hosted_compute_rate_configured = 1")
            .execute(&mut *connection)
            .await
            .map_err(schema_database)?;
    }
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

/// Returns whether a Host baseline already has every schema 12 object.
pub(crate) async fn host_v12_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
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
    .await.map_err(schema_database)
}

/// Returns whether a Host baseline already has every schema 13 object.
pub(crate) async fn host_v13_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname = 'host_account_identities' \
                   AND c.relkind IN ('r', 'p', 'v', 'f') \
                   AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                        OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                        OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))) = 1 \
          AND (SELECT COUNT(*) \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND c.relname = 'host_account_identities_account' \
                 AND c.relkind IN ('i', 'I')) = 1",
    )
    .fetch_one(&mut *connection)
    .await.map_err(schema_database)
}

/// Returns whether a Host baseline already has every schema 14 object.
pub(crate) async fn host_v14_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) \
                 FROM pg_catalog.pg_attribute a \
                 JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname = 'space_invitations' \
                   AND c.relkind IN ('r', 'p', 'v', 'f') \
                   AND a.attname IN ('recipient_identifier', 'declined_at') \
                   AND a.attnum > 0 AND NOT a.attisdropped) = 2 \
          AND (SELECT COUNT(*) \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
               WHERE n.nspname = current_schema() \
                 AND c.relname = 'space_invitations_recipient' \
                 AND c.relkind IN ('i', 'I')) = 1",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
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

/// Returns whether a Host baseline already has every schema 11 object.
pub(crate) async fn host_v11_schema_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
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
    .await.map_err(schema_database)
}

/// Creates or verifies both the Space and Host baseline schemas in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    initialize_connection(&mut connection).await
}

/// Creates or verifies both the Space and Host baseline schemas on one owner connection.
pub async fn initialize_connection(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let mut transaction = connection.begin().await.map_err(schema_database)?;
    space_schema::acquire_init_lock(&mut transaction).await?;
    if space_schema::schema_is_empty(&mut transaction).await? {
        space_schema::install_fresh_space_tables_in_tx(&mut transaction).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_HOST_BASELINE_SQL.as_str()))
            .execute(&mut *transaction)
            .await
            .map_err(schema_database)?;
        space_schema::finalize_fresh_space_in_tx(&mut transaction).await?;
        grant_gateway_host_role(&mut transaction).await?;
        transaction.commit().await.map_err(schema_database)?;
        return Ok(());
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
                return Err(SchemaError::Database(sqlx::Error::Configuration(
                    format!(
                        "unsupported PostgreSQL baseline Space {space}/Host {host}; supported Space versions are {} through {} and Host versions are {} through {}; restore a supported backup or migrate it offline",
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
                if host < HOST_SCHEMA_VERSION {
                    let previous_ready = host != HOST_SCHEMA_VERSION - 2
                        || host_v12_schema_present(&mut transaction).await?;
                    if !previous_ready
                        || !host_v13_schema_present(&mut transaction).await?
                        || !host_v14_schema_present(&mut transaction).await?
                        || !host_v15_schema_present(&mut transaction).await?
                        || !host_v16_schema_present(&mut transaction).await?
                        || !host_v17_schema_present(&mut transaction).await?
                    {
                        return Err(SchemaError::Database(sqlx::Error::Configuration(
                            format!(
                                "the PostgreSQL Host schema {host} baseline has no schema 12/13/14/15/16/17 objects; run migrate-schema --expand before startup"
                            )
                            .into(),
                        ).to_string()));
                    }
                }
                // Existing baselines keep their physical version and minimum reader
                // versions. The presence gates above prevent startup from installing
                // missing rollout tables or columns.
                space_schema::upgrade_space_tables_in_tx(&mut transaction).await?;
                ensure_host_cluster_schema(&mut transaction).await?;
                ensure_host_schema(&mut transaction).await?;
                space_schema::grant_runtime_role(&mut transaction).await?;
                grant_gateway_host_role(&mut transaction).await?;
                // A shared schema 39 is not proof that contract finalized the
                // event ACL; only the durable marker is.
                space_schema::preserve_finalized_event_delete_guard(&mut transaction).await?;
                transaction.commit().await.map_err(schema_database)?;
                space_schema::ensure_concurrent_space_indexes_locked(connection).await?;
                return Ok(());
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
    initialize_convergence(&mut transaction).await?;
    transaction.commit().await.map_err(schema_database)?;
    space_schema::ensure_concurrent_space_indexes_locked(connection).await?;
    Ok(())
}

async fn initialize_convergence(connection: &mut PgConnection) -> Result<(), SchemaError> {
    space_schema::converge_space_tables_in_tx(connection).await?;
    for statement in HOST_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(schema_database)?;
    }
    ensure_host_schema(connection).await?;
    ensure_host_cluster_schema(connection).await?;
    space_schema::check_version(connection, "host_schema", HOST_SCHEMA_VERSION).await?;
    space_schema::grant_runtime_role(connection).await?;
    grant_gateway_host_role(connection).await?;
    space_schema::preserve_finalized_event_delete_guard(connection).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HOST_SCHEMA, HOST_SCHEMA_VERSION, ensure_host_schema, host_v12_schema_present,
        host_v14_schema_present, host_v15_schema_present, host_v16_schema_present,
        host_v17_schema_present, initialize, initialize_convergence,
    };
    use crate::postgres::{test_admin_pool, test_database_url, test_pool, verify_schema_versions};
    use neha_space::postgres::drop_test_schema;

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
            "DROP TABLE IF EXISTS host_deployment_compute_usage",
            "DROP TABLE IF EXISTS host_account_identities",
            "DROP TABLE IF EXISTS host_plugin_settings",
            "DROP TABLE IF EXISTS host_mcp_oauth_clients",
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
    async fn postgres_v14_probe_requires_the_recipient_columns_and_index() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        sqlx::query("DROP INDEX space_invitations_recipient")
            .execute(&admin)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert!(
            !host_v14_schema_present(&mut connection).await.unwrap(),
            "a Host without the recipient partial index must fail the v14 probe"
        );
        drop(connection);
        let mut connection = admin.acquire().await.unwrap();
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v14_schema_present(&mut connection).await.unwrap(),
            "the in-place upgrade restores the recipient index the probe requires"
        );
        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v15_probe_requires_the_compute_pool_contract() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
            .execute(&admin)
            .await
            .unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert!(
            !host_v15_schema_present(&mut connection).await.unwrap(),
            "a Host without the compute pool column must fail the v15 probe"
        );
        drop(connection);
        let mut connection = admin.acquire().await.unwrap();
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v15_schema_present(&mut connection).await.unwrap(),
            "the in-place upgrade restores the compute pool column the probe requires"
        );
        sqlx::query("ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP DEFAULT")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !host_v15_schema_present(&mut connection).await.unwrap(),
            "a compute pool column without DEFAULT 'default' must fail the v15 probe"
        );
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v15_schema_present(&mut connection).await.unwrap(),
            "the in-place upgrade restores the compute pool default"
        );
        sqlx::query("ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP NOT NULL")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !host_v15_schema_present(&mut connection).await.unwrap(),
            "a nullable compute pool column must fail the v15 probe"
        );
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v15_schema_present(&mut connection).await.unwrap(),
            "the in-place upgrade restores the compute pool NOT NULL contract"
        );
        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v16_probe_requires_both_plugin_tables() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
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
                "the in-place upgrade restores {table} the probe requires"
            );
        }
        sqlx::query(
            "ALTER TABLE host_mcp_oauth_clients DROP CONSTRAINT host_mcp_oauth_clients_url_key",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !host_v16_schema_present(&mut connection).await.unwrap(),
            "a Host without the unique OAuth client URL must fail the v16 probe"
        );
        sqlx::query("ALTER TABLE host_plugin_settings DROP COLUMN oauth_clients_configured")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !host_v16_schema_present(&mut connection).await.unwrap(),
            "a Host without a schema 16 column must fail the v16 probe"
        );
        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v17_probe_requires_both_landing_columns() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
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
                "the in-place upgrade restores {column} the probe requires"
            );
        }
        sqlx::query(
            "ALTER TABLE space_invitations ALTER COLUMN landing_kind TYPE BIGINT USING NULL",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !host_v17_schema_present(&mut connection).await.unwrap(),
            "a non-text landing column must fail the v17 probe"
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
        super::space_schema::ensure_concurrent_space_indexes(&mut conn)
            .await
            .unwrap();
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

    #[tokio::test]
    async fn postgres_v12_probe_requires_the_explicit_compute_rate_marker() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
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
            !host_v12_schema_present(&mut connection).await.unwrap(),
            "a Host without the explicit rate marker must fail the fast-path probe"
        );
        drop(connection);

        let mut connection = admin.acquire().await.unwrap();
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v12_schema_present(&mut connection).await.unwrap(),
            "the in-place upgrade restores the marker the probe requires"
        );
        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn a_legacy_pg_rate_marker_keeps_every_persisted_rate_authoritative() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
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
        ensure_host_schema(&mut connection).await.unwrap();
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
        ensure_host_schema(&mut connection).await.unwrap();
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
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn a_pre_hosted_compute_pg_config_keeps_the_environment_default() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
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
        ensure_host_schema(&mut connection).await.unwrap();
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
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
