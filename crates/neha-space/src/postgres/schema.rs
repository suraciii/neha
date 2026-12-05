//! Full PostgreSQL baseline schemas.
//!
//! PostgreSQL starts at the current baseline instead of replaying SQLite's
//! historical migrations. Every Space table carries `space_id` as its first
//! column and in every key. Application queries add explicit predicates, and
//! forced row-level security makes a missing or wrong scope fail closed.

use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use crate::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
use crate::schema::{SCHEMA_VERSION, SchemaError};

pub(crate) const SPACE_TABLES: &[&str] = &[
    "meta",
    "events",
    "commands",
    "accounts",
    "tokens",
    "computer_codes",
    "computer_tokens",
    "computer_tickets",
    "run_continuations",
    "device_logins",
    "invitations",
    "invitation_notices",
    "sessions",
    "authenticators",
    "vault_values",
    "passkeys",
    "account_identities",
    "push_subscriptions",
    "space_secrets",
    "space_master_keys",
    "space_cursors",
    "space_snapshots",
    "space_leases",
    "space_next_wakeups",
];

const CREATE_SPACE_MASTER_KEYS: &str = "CREATE TABLE IF NOT EXISTS space_master_keys (space_id UUID PRIMARY KEY, ciphertext BYTEA NOT NULL, created_at BIGINT NOT NULL, kek_version BIGINT NOT NULL DEFAULT 1 CHECK(kek_version = 1))";

const MIGRATE_READER: &str = "neha_migrate_reader";
const MIGRATE_READER_TABLES: [&str; 5] = [
    "space_cursors",
    "space_leases",
    "space_snapshots",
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
    "CREATE TABLE IF NOT EXISTS tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, token_hash))",
    "CREATE TABLE IF NOT EXISTS computer_codes (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, machine TEXT NOT NULL, workspace TEXT NOT NULL, owner TEXT, computer TEXT, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, source TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, device_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS computer_codes_unclaimed_code ON computer_codes(space_id, code_hash) WHERE owner IS NULL",
    "CREATE TABLE IF NOT EXISTS computer_tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, computer_id TEXT NOT NULL, created_at BIGINT NOT NULL, finalized BIGINT NOT NULL DEFAULT 1, PRIMARY KEY(space_id, token_hash))",
    "CREATE TABLE IF NOT EXISTS computer_tickets (space_id UUID NOT NULL, ticket_hash BYTEA NOT NULL, owner BYTEA NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(space_id, ticket_hash))",
    "CREATE TABLE IF NOT EXISTS run_continuations (space_id UUID NOT NULL, run TEXT NOT NULL, step BIGINT NOT NULL, protocol TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(space_id, run, step))",
    "CREATE TABLE IF NOT EXISTS device_logins (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, owner TEXT, command TEXT, denied_at BIGINT, PRIMARY KEY(space_id, device_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS device_logins_unclaimed_code_live ON device_logins(space_id, code_hash) WHERE owner IS NULL AND denied_at IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS device_logins_command ON device_logins(space_id, command) WHERE command IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS invitations (space_id UUID NOT NULL, id TEXT NOT NULL, secret_hash BYTEA NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS invitations_secret ON invitations(space_id, secret_hash)",
    "CREATE INDEX IF NOT EXISTS invitations_expires_at ON invitations(space_id, expires_at)",
    "CREATE TABLE IF NOT EXISTS invitation_notices (space_id UUID NOT NULL, command_id TEXT NOT NULL, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, command_id))",
    "CREATE TABLE IF NOT EXISTS sessions (space_id UUID NOT NULL, id TEXT NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA, PRIMARY KEY(space_id, id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS sessions_token ON sessions(space_id, token_hash)",
    "CREATE INDEX IF NOT EXISTS sessions_account ON sessions(space_id, account_id)",
    "CREATE TABLE IF NOT EXISTS authenticators (space_id UUID NOT NULL, account_id TEXT NOT NULL, sealed BYTEA NOT NULL, confirmed BIGINT NOT NULL, last_step BIGINT NOT NULL DEFAULT -1, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id))",
    "CREATE TABLE IF NOT EXISTS vault_values (space_id UUID NOT NULL, entry TEXT NOT NULL, owner TEXT NOT NULL, sealed TEXT NOT NULL, ciphertext BYTEA NOT NULL, PRIMARY KEY(space_id, entry))",
    "CREATE TABLE IF NOT EXISTS passkeys (space_id UUID NOT NULL, credential_id BYTEA NOT NULL, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at BIGINT NOT NULL, name TEXT, PRIMARY KEY(space_id, credential_id))",
    "CREATE INDEX IF NOT EXISTS passkeys_account ON passkeys(space_id, account_id)",
    "CREATE TABLE IF NOT EXISTS account_identities (space_id UUID NOT NULL, account_id TEXT NOT NULL, issuer TEXT NOT NULL, subject TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS account_identities_subject ON account_identities(space_id, issuer, subject)",
    "CREATE TABLE IF NOT EXISTS push_subscriptions (space_id UUID NOT NULL, endpoint TEXT NOT NULL, account_id TEXT NOT NULL, session_id TEXT, p256dh TEXT NOT NULL, auth TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, endpoint))",
    "CREATE TABLE IF NOT EXISTS space_secrets (space_id UUID NOT NULL, name TEXT NOT NULL, ciphertext BYTEA NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(space_id, name))",
    CREATE_SPACE_MASTER_KEYS,
    "CREATE TABLE IF NOT EXISTS space_cursors (space_id UUID PRIMARY KEY, last_seq BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_snapshots (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_leases (space_id UUID PRIMARY KEY, owner_id UUID, owner_pod_id UUID, fencing_token BIGINT NOT NULL DEFAULT 0, heartbeat_at TIMESTAMPTZ, draining BOOLEAN NOT NULL DEFAULT false)",
    "CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false)",
    "CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at)",
    "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID LANGUAGE sql STABLE AS $$ SELECT NULLIF(current_setting('neha.space_id', true), '')::UUID $$",
];

const HOST_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS host_schema (version BIGINT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS host_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, is_operator BIGINT NOT NULL, space_quota BIGINT NOT NULL, status TEXT NOT NULL DEFAULT 'active', email_verified BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, name TEXT NOT NULL, owner_account_id TEXT NOT NULL, status TEXT NOT NULL, created_at BIGINT NOT NULL, deleted_at BIGINT)",
    "CREATE INDEX IF NOT EXISTS host_spaces_owner ON host_spaces(owner_account_id, status)",
    "CREATE TABLE IF NOT EXISTS sealed_addresses (address TEXT PRIMARY KEY, sealed_at BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_sessions (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS handoffs (code_hash BYTEA PRIMARY KEY, space_id TEXT NOT NULL, account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, consumed_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS operator_tokens (token_hash BYTEA PRIMARY KEY, expires_at BIGINT NOT NULL, used_at BIGINT)",
    "CREATE TABLE IF NOT EXISTS account_invitations (id TEXT PRIMARY KEY, token_hash BYTEA NOT NULL UNIQUE, quota BIGINT NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, used_by TEXT)",
    "CREATE TABLE IF NOT EXISTS email_codes (id TEXT PRIMARY KEY, purpose TEXT NOT NULL, email TEXT NOT NULL, code_hash BYTEA NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, attempts BIGINT NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE TABLE IF NOT EXISTS space_members (space_id TEXT NOT NULL, account_id TEXT NOT NULL, role TEXT NOT NULL, created_at BIGINT, left_at BIGINT, cleanup_completed_at BIGINT, PRIMARY KEY(space_id, account_id))",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE TABLE IF NOT EXISTS space_invitations (id TEXT PRIMARY KEY, token_hash BYTEA UNIQUE, space_id TEXT, created_by TEXT, created_at BIGINT, expires_at BIGINT, used_at BIGINT, used_by TEXT, revoked_at BIGINT)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space ON space_invitations(space_id, used_at, expires_at)",
    "CREATE TABLE IF NOT EXISTS auth_state (kind TEXT NOT NULL, key TEXT NOT NULL, value BYTEA NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(kind, key))",
    "CREATE INDEX IF NOT EXISTS auth_state_expires ON auth_state(expires_at)",
    "CREATE TABLE IF NOT EXISTS rate_limit_attempts (id BIGSERIAL PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS rate_limit_attempts_key ON rate_limit_attempts(kind, key, at)",
    "CREATE INDEX IF NOT EXISTS rate_limit_attempts_kind ON rate_limit_attempts(kind, at)",
];

/// Creates or verifies both baseline schemas in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_001)")
        .execute(&mut *transaction)
        .await?;
    let (space_version, host_version) =
        baseline_versions(&mut transaction, "neha_schema", "host_schema").await?;
    if space_version == Some(SCHEMA_VERSION) && host_version == Some(HOST_SCHEMA_VERSION) {
        ensure_cluster_schema(&mut transaction).await?;
        ensure_device_login_schema(&mut transaction).await?;
        ensure_migrate_reader(&mut transaction).await?;
        enable_space_security(&mut transaction).await?;
        grant_runtime_role(&mut transaction).await?;
        transaction.commit().await?;
        return Ok(());
    }
    // A baseline older than this build but still one the PostgreSQL backend
    // has issued. Both steps below are idempotent, so one branch serves every
    // issued baseline: the fourth version added the master key table, and the
    // fifth adds the column and index a declined device code needs.
    if host_version
        .is_some_and(|version| (HOST_SCHEMA_VERSION - 1..=HOST_SCHEMA_VERSION).contains(&version))
        && space_version.is_some_and(|version| (33..SCHEMA_VERSION).contains(&version))
    {
        if !space_tables_present(&mut transaction).await? {
            return Err(SchemaError::Database(sqlx::Error::Configuration(
                format!(
                    "the PostgreSQL schema {} baseline is incomplete",
                    space_version.unwrap_or_default()
                )
                .into(),
            )));
        }
        sqlx::query(CREATE_SPACE_MASTER_KEYS)
            .execute(&mut *transaction)
            .await?;
        ensure_cluster_schema(&mut transaction).await?;
        ensure_device_login_schema(&mut transaction).await?;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
            .bind(SCHEMA_VERSION)
            .bind(SCHEMA_VERSION - 1)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $2")
            .bind(HOST_SCHEMA_VERSION)
            .bind(HOST_SCHEMA_VERSION - 1)
            .execute(&mut *transaction)
            .await?;
        ensure_migrate_reader(&mut transaction).await?;
        enable_space_security(&mut transaction).await?;
        grant_runtime_role(&mut transaction).await?;
        transaction.commit().await?;
        return Ok(());
    }
    for statement in SPACE_SCHEMA {
        sqlx::query(*statement).execute(&mut *transaction).await?;
    }
    for statement in HOST_SCHEMA {
        sqlx::query(*statement).execute(&mut *transaction).await?;
    }
    ensure_cluster_schema(&mut transaction).await?;
    ensure_device_login_schema(&mut transaction).await?;
    check_version(&mut transaction, "neha_schema", SCHEMA_VERSION).await?;
    check_version(&mut transaction, "host_schema", HOST_SCHEMA_VERSION).await?;
    ensure_migrate_reader(&mut transaction).await?;
    enable_space_security(&mut transaction).await?;
    grant_runtime_role(&mut transaction).await?;
    transaction.commit().await?;
    Ok(())
}

/// Gives `device_logins` the column a denial needs, once.
///
/// The code index keeps a place unique only while the code is unclaimed, so a
/// denied row must not hold one: the replacement index ignores it, and the old
/// index is dropped after the new one exists.
async fn ensure_device_login_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let statements: [&str; 3] = [
        "ALTER TABLE device_logins ADD COLUMN IF NOT EXISTS denied_at BIGINT",
        "CREATE UNIQUE INDEX IF NOT EXISTS device_logins_unclaimed_code_live ON device_logins(space_id, code_hash) WHERE owner IS NULL AND denied_at IS NULL",
        "DROP INDEX IF EXISTS device_logins_unclaimed_code",
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Adds the Cluster placement tables without rewriting an existing baseline.
async fn ensure_cluster_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let statements: [&str; 16] = [
        "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false, app_version TEXT)",
        "ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT",
        "CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at)",
        "ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS owner_pod_id UUID",
        "ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS draining BOOLEAN NOT NULL DEFAULT false",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "UPDATE neha_schema SET min_reader_version = version WHERE min_reader_version IS NULL",
        "ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "UPDATE host_schema SET min_reader_version = version WHERE min_reader_version IS NULL",
        "CREATE TABLE IF NOT EXISTS auth_state (kind TEXT NOT NULL, key TEXT NOT NULL, value BYTEA NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(kind, key))",
        "CREATE INDEX IF NOT EXISTS auth_state_expires ON auth_state(expires_at)",
        "CREATE TABLE IF NOT EXISTS rate_limit_attempts (id BIGSERIAL PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, at BIGINT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS rate_limit_attempts_key ON rate_limit_attempts(kind, key, at)",
        "CREATE INDEX IF NOT EXISTS rate_limit_attempts_kind ON rate_limit_attempts(kind, at)",
        "CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version)",
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await?;
    }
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
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {schema} TO {MIGRATE_READER}"
    )))
    .execute(&mut *connection)
    .await?;
    for table in MIGRATE_READER_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "GRANT SELECT ON {schema}.{table} TO {MIGRATE_READER}"
        )))
        .execute(&mut *connection)
        .await?;
        let policy = format!("{table}_migrate_read");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DO $$ BEGIN \
             IF NOT EXISTS (SELECT 1 FROM pg_policies \
             WHERE schemaname = current_schema() AND tablename = '{table}' AND policyname = '{policy}') THEN \
             CREATE POLICY {policy} ON {schema}.{table} FOR SELECT TO {MIGRATE_READER} USING (true); \
             END IF; END $$"
        )))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

fn quote_pg_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

pub(super) async fn grant_runtime_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    grant_gateway_role(connection).await?;
    let Some(role) = std::env::var("NEHA_PG_RUNTIME_ROLE").ok() else {
        return Ok(());
    };
    if role.is_empty()
        || !role.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        })
    {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "NEHA_PG_RUNTIME_ROLE must be a simple SQL identifier".into(),
        )));
    }
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    for statement in [
        format!("GRANT USAGE ON SCHEMA {current_schema} TO {role}"),
        format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {current_schema} TO {role}"
        ),
        format!("GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {current_schema} TO {role}"),
        format!("GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {current_schema} TO {role}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await?;
    }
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
    for statement in [
        format!("GRANT USAGE ON SCHEMA {current_schema} TO {role}"),
        format!("GRANT SELECT ON cluster_nodes, host_spaces, space_leases TO {role}"),
        "DROP POLICY IF EXISTS neha_gateway_routing ON space_leases".to_owned(),
        format!(
            "CREATE POLICY neha_gateway_routing ON space_leases FOR SELECT TO {role} USING (true)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await?;
    }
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
    let mut versions = [None, None];
    for table in [space_table, host_table] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(&mut *connection)
        .await?;
        if !exists {
            continue;
        }
        let version: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
                .fetch_one(&mut *connection)
                .await?;
        let slot = if table == space_table { 0 } else { 1 };
        versions[slot] = Some(version);
    }
    Ok((versions[0], versions[1]))
}

async fn space_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    for table in SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| !matches!(*table, "space_master_keys" | "space_next_wakeups"))
    {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(&mut *connection)
        .await?;
        if !exists {
            return Ok(false);
        }
    }
    Ok(true)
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
    for table in SPACE_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ENABLE ROW LEVEL SECURITY"
        )))
        .execute(&mut *connection)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} FORCE ROW LEVEL SECURITY"
        )))
        .execute(&mut *connection)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP POLICY IF EXISTS neha_space_isolation ON {table}"
        )))
        .execute(&mut *connection)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE POLICY neha_space_isolation ON {table} USING (space_id = neha_current_space_id()) WITH CHECK (space_id = neha_current_space_id())"
        )))
        .execute(&mut *connection)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TRIGGER IF EXISTS neha_assign_space_id ON {table}"
        )))
        .execute(&mut *connection)
        .await?;
    }
    sqlx::query("DROP FUNCTION IF EXISTS neha_assign_space_id()")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HOST_SCHEMA, SPACE_SCHEMA, SPACE_TABLES};

    #[test]
    fn every_space_table_is_selected_for_security_and_starts_with_space_id() {
        assert!(SPACE_TABLES.contains(&"space_leases"));
        assert!(SPACE_TABLES.contains(&"space_next_wakeups"));
        assert!(!SPACE_TABLES.contains(&"cluster_nodes"));
        assert!(
            SPACE_SCHEMA
                .iter()
                .all(|statement| !statement.contains("neha_assign_space_id"))
        );
        for table in SPACE_TABLES {
            let statement = SPACE_SCHEMA
                .iter()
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
}
