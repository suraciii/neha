//! Canonical SQLite Control Plane schema and authoritative Host table catalog.
//!
//! All 25 Control Plane business tables and 17 indexes use identical names and
//! column contracts across SQLite and PostgreSQL.

use std::path::Path;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use super::{DATABASE_FILE, HostError, SCHEMA_VERSION};

/// The 25 shared Control Plane tables present in both SQLite and PostgreSQL.
///
/// Used as the single authoritative catalog by offline SQLite-to-PostgreSQL
/// migration (`migrate.rs`) and dual-backend schema parity/contract tests.
#[cfg(any(feature = "postgres", test))]
pub const HOST_SHARED_TABLES: [&str; 25] = [
    "host_accounts",
    "host_sessions",
    "host_spaces",
    "sealed_addresses",
    "space_sessions",
    "handoffs",
    "operator_tokens",
    "account_invitations",
    "email_codes",
    "space_members",
    "space_invitations",
    "host_passkeys",
    "host_authenticators",
    "host_device_logins",
    "host_deployment_config",
    "host_providers",
    "host_models",
    "host_space_credits",
    "host_account_initial_credits",
    "host_space_credit_grants",
    "host_deployment_usage",
    "host_deployment_compute_usage",
    "host_account_identities",
    "host_plugin_settings",
    "host_mcp_oauth_clients",
];

/// Canonical SQLite schema baseline matching PostgreSQL `HOST_SCHEMA` + `HOST_V12_DIRECTORY_INDEXES`.
const SQLITE_HOST_SCHEMA: [&str; 42] = [
    "CREATE TABLE IF NOT EXISTS host_accounts (\
        id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, \
        display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
        is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
        status TEXT NOT NULL DEFAULT 'active', email_verified INTEGER NOT NULL DEFAULT 0, \
        created_at INTEGER NOT NULL, \
        CONSTRAINT host_accounts_identifier CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_accounts_username \
     ON host_accounts(lower(username)) WHERE username IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS host_sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
        created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, passkey_id BLOB)",
    "CREATE TABLE IF NOT EXISTS host_spaces (\
        id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
        name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
        status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER, \
        directory_synced_seq INTEGER, \
        compute_pool TEXT NOT NULL DEFAULT 'default')",
    "CREATE INDEX IF NOT EXISTS host_spaces_owner ON host_spaces(owner_account_id, status)",
    "CREATE TABLE IF NOT EXISTS sealed_addresses (\
        address TEXT PRIMARY KEY, sealed_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, account_id TEXT NOT NULL, \
        host_session_id TEXT NOT NULL, created_at INTEGER NOT NULL, \
        last_seen INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS handoffs (\
        code_hash BLOB PRIMARY KEY, space_id TEXT NOT NULL, \
        account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        consumed_at INTEGER)",
    "CREATE TABLE IF NOT EXISTS operator_tokens (\
        token_hash BLOB PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER)",
    "CREATE TABLE IF NOT EXISTS account_invitations (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, quota INTEGER NOT NULL, \
        created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        used_at INTEGER, used_by TEXT)",
    "CREATE TABLE IF NOT EXISTS email_codes (\
        id TEXT PRIMARY KEY, purpose TEXT NOT NULL, email TEXT NOT NULL, \
        code_hash BLOB NOT NULL, created_at INTEGER NOT NULL, \
        expires_at INTEGER NOT NULL, used_at INTEGER, \
        attempts INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE TABLE IF NOT EXISTS space_members (\
        space_id TEXT NOT NULL, account_id TEXT NOT NULL, role TEXT NOT NULL, \
        created_at INTEGER, left_at INTEGER, cleanup_completed_at INTEGER, subject TEXT, \
        PRIMARY KEY(space_id, account_id))",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE INDEX IF NOT EXISTS space_members_space_subject \
     ON space_members(space_id, subject) WHERE subject IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS space_members_subject \
     ON space_members(subject) WHERE subject IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS space_invitations (\
        id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
        created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
        revoked_at INTEGER, label TEXT, max_uses INTEGER NOT NULL DEFAULT 1, \
        use_count INTEGER NOT NULL DEFAULT 0, recipient_identifier TEXT, declined_at INTEGER, \
        landing_kind TEXT, landing_id TEXT)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space \
     ON space_invitations(space_id, used_at, expires_at)",
    "CREATE INDEX IF NOT EXISTS space_invitations_recipient \
     ON space_invitations(recipient_identifier, expires_at) \
     WHERE recipient_identifier IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS host_passkeys (\
        credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, \
        passkey_json TEXT NOT NULL, name TEXT, created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_passkeys_account ON host_passkeys(account_id)",
    "CREATE TABLE IF NOT EXISTS host_authenticators (\
        account_id TEXT PRIMARY KEY, sealed_seed BLOB NOT NULL, \
        confirmed INTEGER NOT NULL DEFAULT 0, last_step INTEGER, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_device_logins (\
        device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL UNIQUE, \
        poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
        client_name TEXT NOT NULL, status TEXT NOT NULL, account_id TEXT, \
        expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_device_logins_code_hash ON host_device_logins(code_hash)",
    "CREATE TABLE IF NOT EXISTS host_deployment_config (\
        config_key TEXT PRIMARY KEY, \
        managed_models_paused INTEGER NOT NULL DEFAULT 0, \
        hosted_compute_rate_micro_usd_per_hour INTEGER NOT NULL DEFAULT 0, \
        hosted_compute_rate_configured INTEGER NOT NULL DEFAULT 0, \
        hosted_compute_paused INTEGER NOT NULL DEFAULT 0, \
        default_initial_credit_micro_usd INTEGER NOT NULL DEFAULT 0, \
        default_model_id TEXT, \
        registration_mode TEXT, \
        default_space_quota INTEGER, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_providers (\
        id TEXT PRIMARY KEY, name TEXT NOT NULL, protocol TEXT NOT NULL, \
        base_url TEXT NOT NULL, vendor TEXT, sealed_api_key BLOB NOT NULL, \
        enabled INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_models (\
        id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, \
        display_name TEXT, context_limit INTEGER NOT NULL, max_output INTEGER NOT NULL, \
        reads_images INTEGER NOT NULL, tools INTEGER NOT NULL, thinking_json TEXT, \
        pricing_json TEXT, published INTEGER NOT NULL DEFAULT 0, \
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_models_provider_name \
     ON host_models(provider_id, name)",
    "CREATE TABLE IF NOT EXISTS host_space_credits (\
        space_id TEXT PRIMARY KEY, granted_micro_usd INTEGER NOT NULL DEFAULT 0, \
        spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
        compute_spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
        suspended INTEGER NOT NULL DEFAULT 0, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_initial_credits (\
        account_id TEXT PRIMARY KEY, first_space_id TEXT NOT NULL, \
        granted_micro_usd INTEGER NOT NULL, granted_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_space_credit_grants (\
        id TEXT PRIMARY KEY, space_id TEXT NOT NULL, kind TEXT NOT NULL, \
        amount_micro_usd INTEGER NOT NULL, note TEXT, created_by TEXT, \
        created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_space_credit_grants_space \
     ON host_space_credit_grants(space_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_usage (\
        id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, \
        model_name TEXT NOT NULL, uncached_input INTEGER NOT NULL, \
        cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, \
        output INTEGER NOT NULL, reasoning INTEGER NOT NULL, \
        cost_micro_usd INTEGER NOT NULL, cache_savings_micro_usd INTEGER NOT NULL, \
        created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created \
     ON host_deployment_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_created \
     ON host_deployment_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (\
        id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, \
        slice_index INTEGER NOT NULL, duration_seconds INTEGER NOT NULL, \
        rate_micro_usd_per_hour INTEGER NOT NULL, cost_micro_usd INTEGER NOT NULL, \
        created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created \
     ON host_deployment_compute_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_created \
     ON host_deployment_compute_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_account_identities (\
        id TEXT PRIMARY KEY, account_id TEXT NOT NULL, provider_id TEXT NOT NULL, \
        subject TEXT NOT NULL, email TEXT, created_at INTEGER NOT NULL, \
        UNIQUE (provider_id, subject))",
    "CREATE INDEX IF NOT EXISTS host_account_identities_account \
     ON host_account_identities(account_id)",
    "CREATE TABLE IF NOT EXISTS host_plugin_settings (\
        config_key TEXT PRIMARY KEY, \
        configured INTEGER NOT NULL DEFAULT 0, \
        builtin_index INTEGER NOT NULL DEFAULT 1, \
        hidden_builtins_json TEXT NOT NULL DEFAULT '[]', \
        indexes_json TEXT NOT NULL DEFAULT '[]', \
        sources_json TEXT NOT NULL DEFAULT '[]', \
        public_directory_kind TEXT, \
        public_directory_url TEXT, \
        allow_custom_mcp_urls INTEGER NOT NULL DEFAULT 1, \
        oauth_clients_configured INTEGER NOT NULL DEFAULT 0, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients (\
        id TEXT PRIMARY KEY, \
        url TEXT NOT NULL UNIQUE, \
        label TEXT, \
        client_id TEXT NOT NULL, \
        sealed_client_secret BLOB, \
        auth_method TEXT NOT NULL, \
        scopes TEXT, \
        send_resource INTEGER NOT NULL DEFAULT 1, \
        created_at INTEGER NOT NULL, \
        updated_at INTEGER NOT NULL)",
];

/// Opens and initializes the SQLite Control Plane database under `root/host`.
pub async fn open_sqlite(root: &Path) -> Result<SqlitePool, HostError> {
    let directory = root.join("host");
    std::fs::create_dir_all(&directory)?;
    let options = SqliteConnectOptions::new()
        .filename(directory.join(DATABASE_FILE))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    initialize_sqlite(&pool).await?;
    Ok(pool)
}

/// Opens an existing SQLite Control Plane database without creating or migrating it.
pub(crate) async fn open_sqlite_offline(root: &Path) -> Result<(SqlitePool, i64), HostError> {
    let path = root.join("host").join(DATABASE_FILE);
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            HostError::Invalid(format!(
                "{} does not exist; start the deployment once before recovering an Account",
                path.display()
            ))
        } else {
            HostError::Io(error)
        }
    })?;
    if !metadata.is_file() {
        return Err(HostError::Invalid(format!(
            "{} is not a regular Host database",
            path.display()
        )));
    }
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(false)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await?;
    if version > SCHEMA_VERSION {
        pool.close().await;
        return Err(HostError::Invalid(
            "the Host database is newer than this build".to_owned(),
        ));
    }
    Ok((pool, version))
}

async fn initialize_sqlite(pool: &SqlitePool) -> Result<(), HostError> {
    let mut tx = pool
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *tx)
        .await?;
    if version > SCHEMA_VERSION {
        return Err(HostError::Invalid(
            "the Host database is newer than this build".to_owned(),
        ));
    }
    if version > 0 && version < SCHEMA_VERSION && !unified_layout_present(&mut tx).await? {
        // A database written before the unified Host layout keeps its own
        // table names. Creating the new layout beside it would leave the real
        // rows invisible, so it is refused instead of half-upgraded.
        return Err(HostError::Invalid(format!(
            "unsupported Host SQLite schema version {version}; expected {SCHEMA_VERSION} in the unified layout"
        )));
    }
    // A v13 database already has `space_invitations`, so `CREATE TABLE IF NOT
    // EXISTS` leaves it without the additive v14 columns and the partial index
    // below needs its key column to exist first.
    ensure_space_invitation_columns(&mut tx).await?;
    // A v14 database already has `host_spaces`, so `CREATE TABLE IF NOT EXISTS`
    // leaves it without the additive v15 compute pool column.
    ensure_host_space_columns(&mut tx).await?;
    for statement in SQLITE_HOST_SCHEMA {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    if version != SCHEMA_VERSION {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {SCHEMA_VERSION}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The nullable `space_invitations` columns added by later Host schemas.
const ADDITIVE_SPACE_INVITATION_COLUMNS: [(&str, &str); 4] = [
    ("recipient_identifier", "TEXT"),
    ("declined_at", "INTEGER"),
    ("landing_kind", "TEXT"),
    ("landing_id", "TEXT"),
];

/// Adds any missing [`ADDITIVE_SPACE_INVITATION_COLUMNS`] to an existing
/// `space_invitations` table. A fresh database has no table yet and receives
/// the full baseline instead.
async fn ensure_space_invitation_columns(tx: &mut sqlx::SqliteConnection) -> Result<(), HostError> {
    let exists: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'space_invitations'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(());
    }
    let present: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
            .fetch_all(&mut *tx)
            .await?;
    for (column, data_type) in ADDITIVE_SPACE_INVITATION_COLUMNS {
        if present.iter().any(|name| name == column) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE space_invitations ADD COLUMN {column} {data_type}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// The `host_spaces` columns added by later Host schemas.
const ADDITIVE_HOST_SPACE_COLUMNS: [(&str, &str); 1] =
    [("compute_pool", "TEXT NOT NULL DEFAULT 'default'")];

/// Adds any missing [`ADDITIVE_HOST_SPACE_COLUMNS`] to an existing
/// `host_spaces` table. A fresh database has no table yet and receives the
/// full baseline instead.
async fn ensure_host_space_columns(tx: &mut sqlx::SqliteConnection) -> Result<(), HostError> {
    let exists: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'host_spaces'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(());
    }
    let present: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('host_spaces')")
            .fetch_all(&mut *tx)
            .await?;
    for (column, definition) in ADDITIVE_HOST_SPACE_COLUMNS {
        if present.iter().any(|name| name == column) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE host_spaces ADD COLUMN {column} {definition}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Whether this database already uses the unified `host_*` table names.
///
/// One earlier build wrote the same Host data under `accounts`, `sessions`,
/// and their siblings. Both layouts at the same `user_version` mean the shape
/// says which build wrote the file, so an in-place upgrade may only proceed on
/// the unified one.
async fn unified_layout_present(tx: &mut sqlx::SqliteConnection) -> Result<bool, HostError> {
    let unified: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'host_accounts'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let legacy: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'accounts'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    Ok(unified.is_some() && legacy.is_none())
}

/// One column from a SQLite table snapshot: `(name, type, not_null, pk_order)`.
#[cfg(all(any(test, feature = "test-support"), feature = "postgres"))]
pub(crate) type HostColumnSnapshot = (String, String, bool, i64);

/// One explicit index from a SQLite snapshot: `(name, table, columns, predicate, sql, unique)`.
#[cfg(all(any(test, feature = "test-support"), feature = "postgres"))]
pub(crate) type HostIndexSnapshot = (
    String,
    String,
    Vec<Option<String>>,
    Option<String>,
    String,
    bool,
);

/// The SQLite catalog shape of a freshly initialized Host database.
#[cfg(all(any(test, feature = "test-support"), feature = "postgres"))]
pub struct HostSchemaSnapshot {
    pub tables: std::collections::BTreeMap<String, Vec<HostColumnSnapshot>>,
    pub indexes: Vec<HostIndexSnapshot>,
    pub unique: std::collections::BTreeMap<String, Vec<Vec<String>>>,
}

/// Opens a temporary Host database and returns its initialized SQLite shape.
#[cfg(all(any(test, feature = "test-support"), feature = "postgres"))]
pub async fn schema_snapshot(root: &Path) -> HostSchemaSnapshot {
    let pool = open_sqlite(root)
        .await
        .expect("a fresh SQLite Host database");
    let mut tables = std::collections::BTreeMap::new();
    let mut unique = std::collections::BTreeMap::new();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .expect("the Host catalog");
    for name in names {
        let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?) ORDER BY cid",
        )
        .bind(&name)
        .fetch_all(&pool)
        .await
        .expect("a Host table shape");
        tables.insert(
            name.clone(),
            rows.into_iter()
                .map(|(column, data_type, not_null, primary_key)| {
                    (column, data_type, not_null != 0, primary_key)
                })
                .collect(),
        );
        let unique_indexes: Vec<(String, String)> =
            sqlx::query_as("SELECT name, origin FROM pragma_index_list(?) ORDER BY name")
                .bind(&name)
                .fetch_all(&pool)
                .await
                .expect("Host UNIQUE constraints");
        let mut groups = Vec::new();
        for (index_name, origin) in unique_indexes {
            if origin != "u" {
                continue;
            }
            let columns: Vec<(Option<String>,)> =
                sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                    .bind(&index_name)
                    .fetch_all(&pool)
                    .await
                    .expect("Host UNIQUE columns");
            groups.push(
                columns
                    .into_iter()
                    .map(|(column,)| column.expect("a UNIQUE constraint has plain columns"))
                    .collect(),
            );
        }
        unique.insert(name, groups);
    }
    let index_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_master \
         WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .expect("the Host index catalog");
    let mut indexes = Vec::new();
    for (name, sql) in index_rows {
        let sql = sql.expect("an explicit Host index has SQL text");
        let table = sql
            .split_once(" ON ")
            .and_then(|(_, rest)| rest.split_once('('))
            .map(|(table, _)| table.trim().to_owned())
            .expect("a Host index names its table");
        let columns: Vec<Option<String>> =
            sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                .bind(&name)
                .fetch_all(&pool)
                .await
                .expect("Host index columns")
                .into_iter()
                .map(|(column,): (Option<String>,)| column)
                .collect();
        let predicate = sql
            .split_once(" WHERE ")
            .map(|(_, predicate)| predicate.trim().to_owned());
        let unique = sql.to_ascii_uppercase().starts_with("CREATE UNIQUE INDEX");
        indexes.push((name, table, columns, predicate, sql, unique));
    }
    HostSchemaSnapshot {
        tables,
        indexes,
        unique,
    }
}

#[cfg(test)]
mod tests {
    use sqlx::Connection as _;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    use super::{DATABASE_FILE, HostError, SCHEMA_VERSION, open_sqlite};
    use crate::store::HostStore;

    #[tokio::test]
    async fn an_offline_recovery_refuses_a_newer_host_schema_without_writing() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a newer database");
        sqlx::query("CREATE TABLE host_accounts (id TEXT PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("a host_accounts table");
        sqlx::query("CREATE TABLE host_sessions (id TEXT PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("a host_sessions table");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION + 1
        )))
        .execute(&pool)
        .await
        .expect("a newer schema version");
        pool.close().await;
        let before = std::fs::read(&database).expect("the database bytes");

        let refused = HostStore::open_offline(directory.path()).await;
        assert!(matches!(
            refused,
            Err(HostError::Invalid(message)) if message.contains("newer than this build")
        ));
        assert_eq!(
            std::fs::read(&database).expect("the database bytes"),
            before,
            "a refused recovery never writes the database"
        );
    }

    #[tokio::test]
    async fn a_unified_v13_host_database_adds_space_invitation_columns_in_place() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the previous baseline");
        // The v13 build wrote the unified layout without the recipient
        // targeting columns or their partial index, and predates the v15
        // compute pool column and the v16 plugin tables.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.contains("space_invitations_recipient") {
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_plugin_settings")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients")
            {
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_spaces") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_spaces (\
                     id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
                     name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
                     status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER, \
                     directory_synced_seq INTEGER)",
                )
                .execute(&pool)
                .await
                .expect("the previous host_spaces shape");
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS space_invitations") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS space_invitations (\
                     id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
                     created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
                     revoked_at INTEGER, label TEXT, max_uses INTEGER NOT NULL DEFAULT 1, \
                     use_count INTEGER NOT NULL DEFAULT 0)",
                )
                .execute(&pool)
                .await
                .expect("the previous space_invitations shape");
                continue;
            }
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect("the previous baseline schema");
        }
        sqlx::query("INSERT INTO host_accounts (id, email, display_name, password_hash, is_operator, space_quota, status, email_verified, created_at) VALUES ('account-1', 'kept@example.com', 'Kept', 'hash', 0, 1, 'active', 1, 1)")
            .execute(&pool)
            .await
            .expect("a kept Account");
        sqlx::query("INSERT INTO host_sessions (id, token_hash, account_id, kind, name, created_at, last_seen) VALUES ('session-1', X'00', 'account-1', 'browser', '', 1, 1)")
            .execute(&pool)
            .await
            .expect("a kept Session");
        sqlx::query("INSERT INTO space_invitations (id, token_hash, space_id, created_by, created_at, expires_at) VALUES ('invitation-1', X'01', 'space-1', 'account-1', 1, 2)")
            .execute(&pool)
            .await
            .expect("a kept Space invitation");
        sqlx::query("INSERT INTO host_spaces (id, address, name, owner_account_id, status, created_at) VALUES ('space-1', 'kept-space', 'Kept', 'account-1', 'active', 1)")
            .execute(&pool)
            .await
            .expect("a kept Space");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION - 3
        )))
        .execute(&pool)
        .await
        .expect("the previous version");
        pool.close().await;

        for _ in 0..2 {
            let upgraded = open_sqlite(directory.path())
                .await
                .expect("the upgraded database");
            let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_accounts")
                .fetch_one(&upgraded)
                .await
                .expect("the kept Accounts");
            let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_sessions")
                .fetch_one(&upgraded)
                .await
                .expect("the kept Sessions");
            let identities: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM host_account_identities")
                    .fetch_one(&upgraded)
                    .await
                    .expect("the identity table");
            let invitation: (Option<String>, Option<i64>) = sqlx::query_as(
                "SELECT recipient_identifier, declined_at FROM space_invitations \
                 WHERE id = 'invitation-1'",
            )
            .fetch_one(&upgraded)
            .await
            .expect("the kept Space invitation");
            let index: Option<String> = sqlx::query_scalar(
                "SELECT sql FROM sqlite_master \
                 WHERE type = 'index' AND name = 'space_invitations_recipient'",
            )
            .fetch_optional(&upgraded)
            .await
            .expect("the recipient index");
            let compute_pool: String =
                sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = 'space-1'")
                    .fetch_one(&upgraded)
                    .await
                    .expect("the kept Space compute pool");
            let version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&upgraded)
                .await
                .expect("the upgraded version");
            assert_eq!(accounts, 1);
            assert_eq!(sessions, 1);
            assert_eq!(identities, 0);
            assert_eq!(invitation, (None, None));
            assert_eq!(compute_pool, "default");
            assert!(
                index
                    .as_deref()
                    .is_some_and(|sql| sql.contains("WHERE recipient_identifier IS NOT NULL")),
                "the upgraded database has no recipient partial index: {index:?}"
            );
            assert_eq!(version, SCHEMA_VERSION);
            upgraded.close().await;
        }
    }

    #[tokio::test]
    async fn a_unified_v14_host_database_adds_the_compute_pool_column_in_place() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the previous baseline");
        // The v14 build wrote every current table except the v15 compute pool
        // column on `host_spaces` and the v16 plugin tables.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_plugin_settings")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients")
            {
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_spaces") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_spaces (\
                     id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
                     name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
                     status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER, \
                     directory_synced_seq INTEGER)",
                )
                .execute(&pool)
                .await
                .expect("the previous host_spaces shape");
                continue;
            }
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect("the previous baseline schema");
        }
        sqlx::query("INSERT INTO host_spaces (id, address, name, owner_account_id, status, created_at) VALUES ('space-1', 'kept-space', 'Kept', 'account-1', 'active', 1)")
            .execute(&pool)
            .await
            .expect("a kept Space");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION - 2
        )))
        .execute(&pool)
        .await
        .expect("the previous version");
        pool.close().await;

        for _ in 0..2 {
            let upgraded = open_sqlite(directory.path())
                .await
                .expect("the upgraded database");
            let compute_pool: String =
                sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = 'space-1'")
                    .fetch_one(&upgraded)
                    .await
                    .expect("the kept Space compute pool");
            let version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&upgraded)
                .await
                .expect("the upgraded version");
            assert_eq!(compute_pool, "default");
            assert_eq!(version, SCHEMA_VERSION);
            upgraded.close().await;
        }
    }

    #[tokio::test]
    async fn a_unified_v16_host_database_adds_landing_columns_in_place() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the previous baseline");
        // The v16 build wrote every current table except the two landing
        // columns on `space_invitations`.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.starts_with("CREATE TABLE IF NOT EXISTS space_invitations") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS space_invitations (\
                     id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
                     created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
                     revoked_at INTEGER, label TEXT, max_uses INTEGER NOT NULL DEFAULT 1, \
                     use_count INTEGER NOT NULL DEFAULT 0, recipient_identifier TEXT, declined_at INTEGER)",
                )
                .execute(&pool)
                .await
                .expect("the previous space_invitations shape");
                continue;
            }
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect("the previous baseline schema");
        }
        sqlx::query(
            "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at, label) \
             VALUES ('invitation-1', X'01', 'space-1', 'account-1', 1, 2, 'kept')",
        )
        .execute(&pool)
        .await
        .expect("a kept invitation");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION - 1
        )))
        .execute(&pool)
        .await
        .expect("the previous version");
        pool.close().await;

        for _ in 0..2 {
            let upgraded = open_sqlite(directory.path())
                .await
                .expect("the upgraded database");
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the space_invitations columns");
            assert!(columns.iter().any(|name| name == "landing_kind"));
            assert!(columns.iter().any(|name| name == "landing_id"));
            let kept: (String, Option<String>, Option<String>) = sqlx::query_as(
                "SELECT label, landing_kind, landing_id FROM space_invitations \
                 WHERE id = 'invitation-1'",
            )
            .fetch_one(&upgraded)
            .await
            .expect("the kept invitation");
            assert_eq!(
                kept,
                ("kept".to_owned(), None, None),
                "existing invitations keep their rows with no landing target"
            );
            let version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&upgraded)
                .await
                .expect("the upgraded version");
            assert_eq!(version, SCHEMA_VERSION);
            upgraded.close().await;
        }
    }

    #[tokio::test]
    async fn a_unified_v15_host_database_adds_plugin_tables_in_place() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the previous baseline");
        // The v15 build wrote every current table except the two Host schema
        // 16 plugin tables.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_plugin_settings")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS host_mcp_oauth_clients")
            {
                continue;
            }
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect("the previous baseline schema");
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION - 1
        )))
        .execute(&pool)
        .await
        .expect("the previous version");
        pool.close().await;

        for _ in 0..2 {
            let upgraded = open_sqlite(directory.path())
                .await
                .expect("the upgraded database");
            for table in ["host_plugin_settings", "host_mcp_oauth_clients"] {
                let present: Option<String> = sqlx::query_scalar(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
                )
                .bind(table)
                .fetch_optional(&upgraded)
                .await
                .expect("the plugin table");
                assert_eq!(present.as_deref(), Some(table));
            }
            let version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&upgraded)
                .await
                .expect("the upgraded version");
            assert_eq!(version, SCHEMA_VERSION);
            upgraded.close().await;
        }
    }

    #[tokio::test]
    async fn a_fresh_host_database_has_the_space_invitation_recipient_columns_and_index() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let pool = open_sqlite(directory.path())
            .await
            .expect("a fresh database");
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
                .fetch_all(&pool)
                .await
                .expect("the space_invitations columns");
        assert!(columns.iter().any(|name| name == "recipient_identifier"));
        assert!(columns.iter().any(|name| name == "declined_at"));
        assert!(columns.iter().any(|name| name == "landing_kind"));
        assert!(columns.iter().any(|name| name == "landing_id"));
        let space_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('host_spaces')")
                .fetch_all(&pool)
                .await
                .expect("the host_spaces columns");
        assert!(space_columns.iter().any(|name| name == "compute_pool"));
        let compute_pool_default: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('host_spaces') \
             WHERE name = 'compute_pool'",
        )
        .fetch_one(&pool)
        .await
        .expect("the compute_pool column shape");
        assert_eq!(
            compute_pool_default,
            ("TEXT".to_owned(), 1, Some("'default'".to_owned())),
            "a fresh host_spaces compute_pool is NOT NULL DEFAULT 'default'"
        );
        let index: Option<String> = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'space_invitations_recipient'",
        )
        .fetch_optional(&pool)
        .await
        .expect("the recipient index");
        assert!(
            index
                .as_deref()
                .is_some_and(|sql| sql.contains("WHERE recipient_identifier IS NOT NULL")),
            "the fresh database has no recipient partial index: {index:?}"
        );
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .expect("the fresh version");
        assert_eq!(version, SCHEMA_VERSION);
        pool.close().await;
    }

    #[tokio::test]
    async fn a_legacy_layout_host_database_is_refused_without_the_unified_tables() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = SqliteConnectOptions::new()
            .filename(host.join(DATABASE_FILE))
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("an old database");
        sqlx::query("CREATE TABLE accounts (id TEXT PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("the legacy accounts table");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            SCHEMA_VERSION - 1
        )))
        .execute(&pool)
        .await
        .expect("the same version as the unified layout");
        pool.close().await;

        let refused = open_sqlite(directory.path()).await;
        assert!(matches!(
            refused,
            Err(HostError::Invalid(message)) if message.contains("unified layout")
        ));

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(host.join(DATABASE_FILE))
                    .create_if_missing(false),
            )
            .await
            .expect("the refused database");
        let unified: Option<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'host_accounts'",
        )
        .fetch_optional(&pool)
        .await
        .expect("the table catalog");
        assert!(
            unified.is_none(),
            "a refused database keeps no half-created layout"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn open_sqlite_rejects_unsupported_old_schema_version() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let database = host.join(DATABASE_FILE);
        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("an old database");
        sqlx::query("PRAGMA user_version = 11")
            .execute(&pool)
            .await
            .expect("version 11");
        pool.close().await;

        let refused = open_sqlite(directory.path()).await;
        assert!(matches!(
            refused,
            Err(HostError::Invalid(message))
                if message.contains("unsupported Host SQLite schema version 11")
        ));
    }

    /// An admission-setting write must never freeze the environment rate default.
    ///
    /// `update_admission_settings` reads the effective configuration, changes one
    /// field, and writes the whole struct back. The read merged
    /// `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` into the rate while
    /// `hosted_compute_rate_configured` stayed false, so without a write-entry
    /// invariant the row would keep billing that environment value forever.
    ///
    /// The environment mutation runs in a child process, like the proxy probes, so
    /// a concurrently running test never observes the temporary default.
    #[tokio::test]
    async fn changing_admission_settings_does_not_freeze_the_environment_rate_default() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let write = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "store::schema::tests::environment_rate_default_write_probe_child",
                "--nocapture",
            ])
            .env("NEHA_TEST_HOST_RATE_WRITE_PROBE", "write")
            .env("NEHA_TEST_HOST_RATE_WRITE_DIR", directory.path())
            .env("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR", "0.065")
            .output()
            .expect("the write probe child");
        assert!(
            write.status.success(),
            "the admission-settings write probe failed: {}\n{}",
            String::from_utf8_lossy(&write.stdout),
            String::from_utf8_lossy(&write.stderr)
        );
        assert!(
            String::from_utf8_lossy(&write.stdout).contains("1 passed"),
            "the write probe child did not run: {}",
            String::from_utf8_lossy(&write.stdout)
        );

        let verify = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "store::schema::tests::environment_rate_default_write_probe_child",
                "--nocapture",
            ])
            .env("NEHA_TEST_HOST_RATE_WRITE_PROBE", "verify")
            .env("NEHA_TEST_HOST_RATE_WRITE_DIR", directory.path())
            .env_remove("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
            .output()
            .expect("the verify probe child");
        assert!(
            verify.status.success(),
            "the admission-settings verify probe failed: {}\n{}",
            String::from_utf8_lossy(&verify.stdout),
            String::from_utf8_lossy(&verify.stderr)
        );
        assert!(
            String::from_utf8_lossy(&verify.stdout).contains("1 passed"),
            "the verify probe child did not run: {}",
            String::from_utf8_lossy(&verify.stdout)
        );
    }

    #[tokio::test]
    async fn environment_rate_default_write_probe_child() {
        let Ok(phase) = std::env::var("NEHA_TEST_HOST_RATE_WRITE_PROBE") else {
            return;
        };
        let directory = std::path::PathBuf::from(
            std::env::var_os("NEHA_TEST_HOST_RATE_WRITE_DIR").expect("probe directory"),
        );

        let store = HostStore::open(&directory).await.expect("the Host store");

        match phase.as_str() {
            "write" => {
                let mut config = store
                    .deployment_config()
                    .await
                    .expect("the environment-merged config");
                assert_eq!(
                    config.hosted_compute_rate_micro_usd_per_hour, 65_000,
                    "an unconfigured deployment follows the environment default"
                );
                assert!(!config.hosted_compute_rate_configured);

                config.registration_mode = Some(crate::RegistrationMode::Open);
                config.updated_at = 2;
                store
                    .set_deployment_config(&config)
                    .await
                    .expect("the admission settings write");
                let mut conn = SqliteConnection::connect_with(
                    &SqliteConnectOptions::new()
                        .filename(directory.join("host").join(DATABASE_FILE))
                        .read_only(true),
                )
                .await
                .expect("read-only Host database");
                let stored: i64 = sqlx::query_scalar(
                    "SELECT hosted_compute_rate_micro_usd_per_hour FROM host_deployment_config \
                     WHERE config_key = 'default'",
                )
                .fetch_one(&mut conn)
                .await
                .expect("the stored rate");
                conn.close().await.expect("close read-only connection");
                assert_eq!(
                    stored, 0,
                    "the write entry persists an unconfigured rate as Free"
                );
            }
            "verify" => {
                let reread = store
                    .deployment_config()
                    .await
                    .expect("the config after the default is gone");
                assert_eq!(
                    reread.hosted_compute_rate_micro_usd_per_hour, 0,
                    "removing the environment default leaves Hosted Compute Free"
                );
                assert!(!reread.hosted_compute_rate_configured);
                assert_eq!(
                    reread.registration_mode,
                    Some(crate::RegistrationMode::Open)
                );
            }
            other => panic!("unexpected probe phase: {other}"),
        }
    }
}
