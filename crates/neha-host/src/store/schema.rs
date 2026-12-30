//! Canonical SQLite Control Plane schema and authoritative Host table catalog.
//!
//! All Control Plane business tables and indexes use identical names and
//! column contracts across SQLite and PostgreSQL.

use std::path::Path;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use super::{DATABASE_FILE, HostError, SCHEMA_VERSION};

#[cfg(feature = "postgres")]
#[doc(hidden)]
pub mod postgres;

/// The 29 shared Control Plane tables present in both SQLite and PostgreSQL.
///
/// Used as the single authoritative catalog by offline SQLite-to-PostgreSQL
/// migration (`migrate.rs`) and dual-backend schema parity/contract tests.
#[cfg(any(feature = "postgres", test))]
pub const HOST_SHARED_TABLES: [&str; 29] = [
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
    "host_account_credits",
    "host_account_credit_grants",
    "host_deployment_usage",
    "host_deployment_compute_usage",
    "host_account_identities",
    "host_plugin_settings",
    "host_mcp_oauth_clients",
    "push_relay_channels",
    "push_relay_messages",
];

/// Host v23 indexes shared by SQLite and PostgreSQL. Existing PostgreSQL
/// deployments build them concurrently, outside the schema transaction.
pub const PUSH_RELAY_INDEXES: [(&str, &str); 4] = [
    (
        "push_relay_channels_last_seen",
        "push_relay_channels(last_seen)",
    ),
    (
        "push_relay_channels_session",
        "push_relay_channels(host_session_id)",
    ),
    ("push_relay_channels_space", "push_relay_channels(space_id)"),
    (
        "push_relay_messages_expires",
        "push_relay_messages(expires_at)",
    ),
];

/// Host v24 Session lookup indexes shared by SQLite and PostgreSQL. Existing
/// PostgreSQL deployments build them concurrently, outside the schema
/// transaction.
pub const SESSION_INDEXES: [(&str, &str); 3] = [
    ("host_sessions_account", "host_sessions(account_id)"),
    (
        "space_sessions_host_space",
        "space_sessions(host_session_id, space_id)",
    ),
    (
        "space_sessions_space_account",
        "space_sessions(space_id, account_id)",
    ),
];

/// Canonical SQLite schema baseline matching PostgreSQL
/// `neha_host::store::schema::postgres::HOST_SCHEMA`.
const SQLITE_HOST_SCHEMA: [&str; 52] = [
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
        compute_pool TEXT NOT NULL DEFAULT 'default', \
        custom_host TEXT)",
    "CREATE INDEX IF NOT EXISTS host_spaces_owner ON host_spaces(owner_account_id, status)",
    "CREATE UNIQUE INDEX IF NOT EXISTS host_spaces_custom_host \
     ON host_spaces(custom_host) WHERE custom_host IS NOT NULL",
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
         web_search_json TEXT, \
         sealed_web_search_api_key BLOB, \
         catalog_credits_per_usd INTEGER, \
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
    "CREATE TABLE IF NOT EXISTS host_account_credits (\
        account_id TEXT PRIMARY KEY, granted_micro_usd INTEGER NOT NULL DEFAULT 0, \
        spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
        compute_spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
        suspended INTEGER NOT NULL DEFAULT 0, \
        updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS host_account_credit_grants (\
        id TEXT PRIMARY KEY, account_id TEXT NOT NULL, kind TEXT NOT NULL, \
        amount_micro_usd INTEGER NOT NULL, note TEXT, created_by TEXT, \
        created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_account_credit_grants_account \
     ON host_account_credit_grants(account_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_usage (\
        id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, account_id TEXT, provider_id TEXT NOT NULL, model_id TEXT, \
        model_name TEXT NOT NULL, uncached_input INTEGER NOT NULL, \
         cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, \
         output INTEGER NOT NULL, reasoning INTEGER NOT NULL, \
         web_search_requests INTEGER NOT NULL DEFAULT 0, \
         cost_micro_usd INTEGER NOT NULL, cache_savings_micro_usd INTEGER NOT NULL, \
        created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created \
     ON host_deployment_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_account_created \
     ON host_deployment_usage(account_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_usage_created \
     ON host_deployment_usage(created_at DESC)",
    "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (\
        id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, account_id TEXT, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, \
        slice_index INTEGER NOT NULL, duration_seconds INTEGER NOT NULL, \
        rate_micro_usd_per_hour INTEGER NOT NULL, cost_micro_usd INTEGER NOT NULL, \
        created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created \
     ON host_deployment_compute_usage(space_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_account_created \
     ON host_deployment_compute_usage(account_id, created_at DESC)",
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
    "CREATE TABLE IF NOT EXISTS push_relay_channels (\
        id TEXT PRIMARY KEY, account_id TEXT NOT NULL, host_session_id TEXT, space_id TEXT, \
        stream_token_hash BLOB NOT NULL UNIQUE, created_at INTEGER NOT NULL, \
        last_seen INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_channels_account \
     ON push_relay_channels(account_id)",
    "CREATE TABLE IF NOT EXISTS push_relay_messages (\
        id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, payload BLOB NOT NULL, \
        encoding TEXT NOT NULL, ttl INTEGER NOT NULL, created_at INTEGER NOT NULL, \
        expires_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS push_relay_messages_channel \
     ON push_relay_messages(channel_id, created_at)",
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

#[cfg(any(test, feature = "test-support"))]
struct TempSqliteFiles(std::path::PathBuf);

#[cfg(any(test, feature = "test-support"))]
impl Drop for TempSqliteFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let base = self.0.as_os_str().to_string_lossy();
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{base}{suffix}"));
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
async fn build_sqlite_template_bytes() -> Result<Vec<u8>, HostError> {
    let temp_path = std::env::temp_dir().join(format!(
        "neha-host-sqlite-template-{}-{}.db",
        std::process::id(),
        neha::id::Id::new()
    ));
    let _cleanup = TempSqliteFiles(temp_path.clone());
    let options = SqliteConnectOptions::new()
        .filename(&temp_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Off)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    initialize_sqlite(&pool).await?;
    let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(&pool)
        .await?;
    pool.close().await;
    if busy != 0 {
        return Err(HostError::Invalid(
            "failed to checkpoint Host SQLite template".to_owned(),
        ));
    }
    let wal_path = std::path::PathBuf::from(format!("{}-wal", temp_path.display()));
    if wal_path.exists() {
        return Err(HostError::Invalid(
            "Host SQLite template left an uncheckpointed WAL sidecar".to_owned(),
        ));
    }
    Ok(std::fs::read(&temp_path)?)
}

#[cfg(any(test, feature = "test-support"))]
async fn sqlite_template_bytes() -> Option<&'static [u8]> {
    static TEMPLATE_BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    if let Some(bytes) = TEMPLATE_BYTES.get() {
        return Some(bytes.as_slice());
    }
    let bytes = build_sqlite_template_bytes().await.ok()?;
    let _ = TEMPLATE_BYTES.set(bytes);
    TEMPLATE_BYTES.get().map(Vec::as_slice)
}

#[cfg(any(test, feature = "test-support"))]
fn copy_template_if_missing(db_path: &Path, bytes: &[u8]) -> bool {
    use std::io::Write as _;

    if db_path.exists() {
        return false;
    }
    let temp_path = db_path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        DATABASE_FILE,
        std::process::id(),
        neha::id::Id::new()
    ));
    let _cleanup = TempSqliteFiles(temp_path.clone());
    if std::fs::write(&temp_path, bytes).is_err() {
        return false;
    }
    match std::fs::hard_link(&temp_path, db_path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(_) => {
            // Fall back to atomic create_new when the filesystem disallows hard links.
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(db_path)
            {
                Ok(mut file) => {
                    if file.write_all(bytes).is_ok() {
                        true
                    } else {
                        let _ = std::fs::remove_file(db_path);
                        false
                    }
                }
                Err(_) => false,
            }
        }
    }
}

/// Opens and initializes a disposable test SQLite Control Plane database under
/// `root/host` using a pre-migrated schema template and `PRAGMA synchronous = OFF`.
///
/// Pre-existing databases are never overwritten: they open directly with fast
/// synchronous mode and run [`initialize_sqlite`] so upgrade and corruption
/// checks still execute.
#[cfg(any(test, feature = "test-support"))]
pub async fn open_sqlite_fast_for_test(root: &Path) -> Result<SqlitePool, HostError> {
    let directory = root.join("host");
    std::fs::create_dir_all(&directory)?;
    let db_path = directory.join(DATABASE_FILE);
    let copied_template = if db_path.exists() {
        false
    } else if let Some(bytes) = sqlite_template_bytes().await {
        copy_template_if_missing(&db_path, bytes)
    } else {
        false
    };
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Off)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    if copied_template {
        let version: Option<i64> = sqlx::query_scalar("PRAGMA user_version")
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
        if version == Some(SCHEMA_VERSION) {
            return Ok(pool);
        }
    }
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
    if version > 0 && version < OLDEST_SUPPORTED_SCHEMA_VERSION {
        // Host SQLite upgrades start at the oldest supported schema. Older
        // baselines predate the unified tables and their columns, so they are
        // refused instead of half-upgraded.
        return Err(HostError::Invalid(format!(
            "unsupported Host SQLite schema version {version}; supported versions are {OLDEST_SUPPORTED_SCHEMA_VERSION} through {SCHEMA_VERSION} in the unified layout"
        )));
    }
    if version > 0 && version < SCHEMA_VERSION && !unified_layout_present(&mut tx).await? {
        // A database written before the unified Host layout keeps its own
        // table names. Creating the new layout beside it would leave the real
        // rows invisible, so it is refused instead of half-upgraded.
        return Err(HostError::Invalid(format!(
            "unsupported Host SQLite schema version {version}; expected {SCHEMA_VERSION} in the unified layout"
        )));
    }
    // Existing databases keep their tables under `CREATE TABLE IF NOT EXISTS`,
    // so additive columns from Host schemas 17, 18, 19, 20, and 22 must be installed first.
    ensure_space_invitation_columns(&mut tx).await?;
    ensure_web_search_columns(&mut tx).await?;
    ensure_space_custom_host_column(&mut tx).await?;
    ensure_account_credit_usage_columns(&mut tx).await?;
    ensure_catalog_credits_per_usd_column(&mut tx).await?;
    for statement in SQLITE_HOST_SCHEMA {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    for (name, target) in PUSH_RELAY_INDEXES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX IF NOT EXISTS {name} ON {target}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    for (name, target) in SESSION_INDEXES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX IF NOT EXISTS {name} ON {target}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    if version > 0 && version < 20 {
        backfill_account_credits_from_spaces_sqlite(&mut tx).await?;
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

/// The oldest Host SQLite schema this build upgrades in place
/// (fixed Required Upgrade Stop rather than a sliding `SCHEMA_VERSION - 2`).
const OLDEST_SUPPORTED_SCHEMA_VERSION: i64 = 17;

const _: () = assert!(OLDEST_SUPPORTED_SCHEMA_VERSION <= SCHEMA_VERSION);

/// The nullable `space_invitations` columns added by Host schema 17.
const ADDITIVE_SPACE_INVITATION_COLUMNS: [(&str, &str); 2] =
    [("landing_kind", "TEXT"), ("landing_id", "TEXT")];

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

/// The nullable web-search configuration/key columns and the additive request
/// counter introduced by Host schema 18.
const ADDITIVE_WEB_SEARCH_COLUMNS: [(&str, &str, &str); 3] = [
    ("host_deployment_config", "web_search_json", "TEXT"),
    (
        "host_deployment_config",
        "sealed_web_search_api_key",
        "BLOB",
    ),
    (
        "host_deployment_usage",
        "web_search_requests",
        "INTEGER NOT NULL DEFAULT 0",
    ),
];

/// Adds missing schema 18 columns to an existing unified Host layout. A fresh
/// database has no tables yet and receives the full baseline instead.
async fn ensure_web_search_columns(tx: &mut sqlx::SqliteConnection) -> Result<(), HostError> {
    for (table, column, definition) in ADDITIVE_WEB_SEARCH_COLUMNS {
        let exists: Option<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            continue;
        }
        let present: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&mut *tx)
        .await?;
        if present.iter().any(|name| name == column) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Adds the nullable `host_spaces.custom_host` column introduced by Host
/// schema 19 to an existing unified Host layout before indexes run.
async fn ensure_space_custom_host_column(tx: &mut sqlx::SqliteConnection) -> Result<(), HostError> {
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
    if present.iter().any(|name| name == "custom_host") {
        return Ok(());
    }
    sqlx::query("ALTER TABLE host_spaces ADD COLUMN custom_host TEXT")
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Adds the nullable `account_id` column introduced by Host schema 20 on
/// `host_deployment_usage` and `host_deployment_compute_usage` before indexes run.
async fn ensure_account_credit_usage_columns(
    tx: &mut sqlx::SqliteConnection,
) -> Result<(), HostError> {
    for table in ["host_deployment_usage", "host_deployment_compute_usage"] {
        let exists: Option<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            continue;
        }
        let present: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&mut *tx)
        .await?;
        if present.iter().any(|name| name == "account_id") {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN account_id TEXT"
        )))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Adds the nullable `catalog_credits_per_usd` column introduced by Host
/// schema 22 on `host_deployment_config`.
async fn ensure_catalog_credits_per_usd_column(
    tx: &mut sqlx::SqliteConnection,
) -> Result<(), HostError> {
    let exists: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'host_deployment_config'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(());
    }
    let present: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
            .fetch_all(&mut *tx)
            .await?;
    if present.iter().any(|name| name == "catalog_credits_per_usd") {
        return Ok(());
    }
    sqlx::query("ALTER TABLE host_deployment_config ADD COLUMN catalog_credits_per_usd INTEGER")
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// One-time idempotent migration from Space-scoped credits (schema <= 19) to
/// Account-scoped credits (schema 20): aggregates non-deleted Space balances
/// into each Space Owner's Account, copies their grant audit rows, and fills
/// missing `account_id` values on historical usage rows.
async fn backfill_account_credits_from_spaces_sqlite(
    tx: &mut sqlx::SqliteConnection,
) -> Result<(), HostError> {
    sqlx::query(
        "INSERT INTO host_account_credits \
         (account_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
         SELECT s.owner_account_id, \
                SUM(c.granted_micro_usd), \
                SUM(c.spent_micro_usd), \
                SUM(c.compute_spent_micro_usd), \
                MIN(c.suspended), \
                MAX(c.updated_at) \
         FROM host_space_credits c \
         JOIN host_spaces s ON s.id = c.space_id \
         WHERE s.deleted_at IS NULL AND s.status != 'deleted' \
         GROUP BY s.owner_account_id \
         ON CONFLICT (account_id) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO host_account_credit_grants \
         (id, account_id, kind, amount_micro_usd, note, created_by, created_at) \
         SELECT g.id, s.owner_account_id, g.kind, g.amount_micro_usd, g.note, g.created_by, g.created_at \
         FROM host_space_credit_grants g \
         JOIN host_spaces s ON s.id = g.space_id \
         WHERE s.deleted_at IS NULL AND s.status != 'deleted' \
         ON CONFLICT (id) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE host_deployment_usage \
         SET account_id = (SELECT s.owner_account_id FROM host_spaces s WHERE s.id = host_deployment_usage.space_id) \
         WHERE account_id IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE host_deployment_compute_usage \
         SET account_id = (SELECT s.owner_account_id FROM host_spaces s WHERE s.id = host_deployment_compute_usage.space_id) \
         WHERE account_id IS NULL",
    )
    .execute(&mut *tx)
    .await?;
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
    async fn a_unified_v17_host_database_adds_web_search_columns_in_place() {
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
        // The v17 build wrote every current table except the schema 18
        // web-search columns and schema 20 account-bound credit tables/columns.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_account_credits")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS host_account_credit_grants")
                || statement.contains("host_account_credit_grants_")
                || statement.contains("host_deployment_usage_account_created")
                || statement.contains("host_deployment_compute_usage_account_created")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS push_relay_")
                || statement.contains("push_relay_channels_account")
                || statement.contains("push_relay_messages_channel")
            {
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_deployment_config") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_deployment_config (\
                     config_key TEXT PRIMARY KEY, managed_models_paused INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_rate_micro_usd_per_hour INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_rate_configured INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_paused INTEGER NOT NULL DEFAULT 0, \
                     default_initial_credit_micro_usd INTEGER NOT NULL DEFAULT 0, \
                     default_model_id TEXT, registration_mode TEXT, default_space_quota INTEGER, \
                     updated_at INTEGER NOT NULL)",
                )
                .execute(&pool)
                .await
                .expect("the previous host_deployment_config shape");
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_deployment_usage") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_deployment_usage (\
                     id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
                     space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, \
                     model_name TEXT NOT NULL, uncached_input INTEGER NOT NULL, \
                     cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, \
                     output INTEGER NOT NULL, reasoning INTEGER NOT NULL, \
                     cost_micro_usd INTEGER NOT NULL, cache_savings_micro_usd INTEGER NOT NULL, \
                     created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
                )
                .execute(&pool)
                .await
                .expect("the previous host_deployment_usage shape");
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
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, updated_at) VALUES ('default', 1, 10)",
        )
        .execute(&pool)
        .await
        .expect("a kept deployment config");
        sqlx::query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, provider_id, model_name, uncached_input, \
              cache_read, cache_write, output, reasoning, cost_micro_usd, \
              cache_savings_micro_usd, created_at, month_key, day_key) \
             VALUES ('usage-1', 'usage-key', 'space-1', 'provider-1', 'model-1', 0, 0, 0, 0, \
                     0, 0, 0, 10, '2026-12', '2026-12-23')",
        )
        .execute(&pool)
        .await
        .expect("a kept usage row");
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
            let config_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the deployment config columns");
            assert!(config_columns.iter().any(|name| name == "web_search_json"));
            assert!(
                config_columns
                    .iter()
                    .any(|name| name == "sealed_web_search_api_key")
            );
            let usage_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_usage')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the deployment usage columns");
            assert!(
                usage_columns
                    .iter()
                    .any(|name| name == "web_search_requests")
            );
            let kept_config: (Option<String>, Option<Vec<u8>>) = sqlx::query_as(
                "SELECT web_search_json, sealed_web_search_api_key \
                 FROM host_deployment_config WHERE config_key = 'default'",
            )
            .fetch_one(&upgraded)
            .await
            .expect("the kept deployment config");
            assert_eq!(kept_config, (None, None));
            let kept_usage: i64 = sqlx::query_scalar(
                "SELECT web_search_requests FROM host_deployment_usage WHERE id = 'usage-1'",
            )
            .fetch_one(&upgraded)
            .await
            .expect("the kept usage row");
            assert_eq!(kept_usage, 0);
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
    async fn a_unified_v16_host_database_adds_landing_and_web_search_columns_in_place() {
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
        // The v16 build wrote every current table except the schema 17
        // landing columns, schema 18 web-search columns, and schema 20
        // account-bound credit tables/columns.
        for statement in super::SQLITE_HOST_SCHEMA {
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_account_credits")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS host_account_credit_grants")
                || statement.contains("host_account_credit_grants_")
                || statement.contains("host_deployment_usage_account_created")
                || statement.contains("host_deployment_compute_usage_account_created")
                || statement.starts_with("CREATE TABLE IF NOT EXISTS push_relay_")
                || statement.contains("push_relay_channels_account")
                || statement.contains("push_relay_messages_channel")
            {
                continue;
            }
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
                .expect("the v15 space_invitations shape");
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_deployment_config") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_deployment_config (\
                     config_key TEXT PRIMARY KEY, managed_models_paused INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_rate_micro_usd_per_hour INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_rate_configured INTEGER NOT NULL DEFAULT 0, \
                     hosted_compute_paused INTEGER NOT NULL DEFAULT 0, \
                     default_initial_credit_micro_usd INTEGER NOT NULL DEFAULT 0, \
                     default_model_id TEXT, registration_mode TEXT, default_space_quota INTEGER, \
                     updated_at INTEGER NOT NULL)",
                )
                .execute(&pool)
                .await
                .expect("the v16 host_deployment_config shape");
                continue;
            }
            if statement.starts_with("CREATE TABLE IF NOT EXISTS host_deployment_usage") {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS host_deployment_usage (\
                     id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
                     space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, \
                     model_name TEXT NOT NULL, uncached_input INTEGER NOT NULL, \
                     cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, \
                     output INTEGER NOT NULL, reasoning INTEGER NOT NULL, \
                     cost_micro_usd INTEGER NOT NULL, cache_savings_micro_usd INTEGER NOT NULL, \
                     created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
                )
                .execute(&pool)
                .await
                .expect("the v16 host_deployment_usage shape");
                continue;
            }
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect("the previous baseline schema");
        }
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
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the space_invitations columns");
            assert!(columns.iter().any(|name| name == "landing_kind"));
            assert!(columns.iter().any(|name| name == "landing_id"));
            let config_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the deployment config columns");
            assert!(config_columns.iter().any(|name| name == "web_search_json"));
            assert!(
                config_columns
                    .iter()
                    .any(|name| name == "sealed_web_search_api_key")
            );
            let usage_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_usage')")
                    .fetch_all(&upgraded)
                    .await
                    .expect("the deployment usage columns");
            assert!(
                usage_columns
                    .iter()
                    .any(|name| name == "web_search_requests")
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
        let config_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
                .fetch_all(&pool)
                .await
                .expect("the deployment config columns");
        assert!(config_columns.iter().any(|name| name == "web_search_json"));
        assert!(
            config_columns
                .iter()
                .any(|name| name == "sealed_web_search_api_key")
        );
        let usage_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_usage')")
                .fetch_all(&pool)
                .await
                .expect("the deployment usage columns");
        assert!(
            usage_columns
                .iter()
                .any(|name| name == "web_search_requests")
        );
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
        sqlx::query("CREATE TABLE host_accounts (id TEXT PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("a unified host_accounts table");
        sqlx::query("PRAGMA user_version = 14")
            .execute(&pool)
            .await
            .expect("version 14");
        pool.close().await;

        let refused = open_sqlite(directory.path()).await;
        assert!(matches!(
            refused,
            Err(HostError::Invalid(message))
                if message.contains("unsupported Host SQLite schema version 14")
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

    #[tokio::test]
    async fn sqlite_v18_upgrades_in_place_to_add_custom_host_and_partial_unique_index() {
        let directory = tempfile::tempdir().expect("tempdir");
        // Seed a current DB, downgrade it to v18 without `custom_host`, and
        // reopen through HostStore::open to exercise the in-place upgrade path.
        let seeded = HostStore::open(directory.path()).await.expect("seed store");
        let owner = seeded
            .create_local_account("owner", "Owner", "hash", true, 5)
            .await
            .expect("owner");
        let first_id = neha::id::Id::new();
        let second_id = neha::id::Id::new();
        let pools = vec!["default".to_owned()];
        seeded
            .reserve_space_in_least_loaded_pool(
                first_id, "first", "First", owner.id, 5, None, &pools,
            )
            .await
            .expect("first space");
        seeded
            .reserve_space_in_least_loaded_pool(
                second_id, "second", "Second", owner.id, 5, None, &pools,
            )
            .await
            .expect("second space");
        drop(seeded);

        let db_path = directory.path().join("host").join(DATABASE_FILE);
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .expect("raw sqlite");
        sqlx::query("DROP INDEX IF EXISTS host_spaces_custom_host")
            .execute(&mut conn)
            .await
            .expect("drop index");
        sqlx::query("ALTER TABLE host_spaces DROP COLUMN custom_host")
            .execute(&mut conn)
            .await
            .expect("drop custom_host");
        sqlx::query("PRAGMA user_version = 18")
            .execute(&mut conn)
            .await
            .expect("set v18");
        conn.close().await.expect("close raw sqlite");

        let upgraded = HostStore::open(directory.path())
            .await
            .expect("upgrade v18 -> v19");
        assert_eq!(upgraded.schema_version(), SCHEMA_VERSION);
        let first = upgraded
            .space(first_id)
            .await
            .expect("read first")
            .expect("first exists");
        assert_eq!(first.custom_host, None);

        let updated = upgraded
            .set_space_custom_host(first_id, Some("team.corp.example"))
            .await
            .expect("set custom host");
        assert_eq!(updated.custom_host.as_deref(), Some("team.corp.example"));
        let conflict = upgraded
            .set_space_custom_host(second_id, Some("team.corp.example"))
            .await;
        assert!(matches!(conflict, Err(HostError::CustomHostTaken)));
    }

    #[tokio::test]
    async fn sqlite_v19_upgrades_in_place_to_backfill_account_credits_and_usage() {
        let directory = tempfile::tempdir().expect("tempdir");
        let seeded = HostStore::open(directory.path()).await.expect("seed store");
        let owner = seeded
            .create_local_account("owner", "Owner", "hash", true, 5)
            .await
            .expect("owner");
        let other = seeded
            .create_local_account("other", "Other", "hash", true, 5)
            .await
            .expect("other");
        let space_a = neha::id::Id::new();
        let space_b = neha::id::Id::new();
        let space_c = neha::id::Id::new();
        let pools = vec!["default".to_owned()];
        seeded
            .reserve_space_in_least_loaded_pool(space_a, "a", "A", owner.id, 5, None, &pools)
            .await
            .expect("space a");
        seeded
            .reserve_space_in_least_loaded_pool(space_b, "b", "B", owner.id, 5, None, &pools)
            .await
            .expect("space b");
        seeded
            .reserve_space_in_least_loaded_pool(space_c, "c", "C", other.id, 5, None, &pools)
            .await
            .expect("space c");
        drop(seeded);

        let db_path = directory.path().join("host").join(DATABASE_FILE);
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .expect("raw sqlite");
        sqlx::query("DROP TABLE IF EXISTS host_account_credit_grants")
            .execute(&mut conn)
            .await
            .expect("drop account grants");
        sqlx::query("DROP TABLE IF EXISTS host_account_credits")
            .execute(&mut conn)
            .await
            .expect("drop account credits");
        sqlx::query("DROP INDEX IF EXISTS host_deployment_usage_account_created")
            .execute(&mut conn)
            .await
            .expect("drop usage account index");
        sqlx::query("DROP INDEX IF EXISTS host_deployment_compute_usage_account_created")
            .execute(&mut conn)
            .await
            .expect("drop compute usage account index");
        sqlx::query("ALTER TABLE host_deployment_usage DROP COLUMN account_id")
            .execute(&mut conn)
            .await
            .expect("drop usage account_id");
        sqlx::query("ALTER TABLE host_deployment_compute_usage DROP COLUMN account_id")
            .execute(&mut conn)
            .await
            .expect("drop compute usage account_id");

        // Seed v19 Space-bound credits (two spaces for owner, one suspended for other)
        sqlx::query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
             VALUES (?, 5000000, 1200000, 0, 0, 100), (?, 3000000, 800000, 0, 1, 200), (?, 2000000, 500000, 1000, 1, 150)",
        )
        .bind(space_a.to_string())
        .bind(space_b.to_string())
        .bind(space_c.to_string())
        .execute(&mut conn)
        .await
        .expect("seed v19 space credits");
        let grant_1 = neha::id::Id::new();
        let grant_2 = neha::id::Id::new();
        let usage_1 = neha::id::Id::new();
        let provider_1 = neha::id::Id::new();
        let compute_1 = neha::id::Id::new();
        let computer_1 = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES (?, ?, 'initial', 5000000, 'init', ?, 100), (?, ?, 'grant', 3000000, 'topup', ?, 200)",
        )
        .bind(grant_1.to_string())
        .bind(space_a.to_string())
        .bind(owner.id.to_string())
        .bind(grant_2.to_string())
        .bind(space_b.to_string())
        .bind(owner.id.to_string())
        .execute(&mut conn)
        .await
        .expect("seed v19 space grants");
        sqlx::query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, provider_id, model_name, uncached_input, \
              cache_read, cache_write, output, reasoning, cost_micro_usd, \
              cache_savings_micro_usd, created_at, month_key, day_key, web_search_requests) \
             VALUES (?, 'k1', ?, ?, 'm1', 10, 0, 0, 5, 0, 1200000, 0, 100, '2026-12', '2026-12-25', 0)",
        )
        .bind(usage_1.to_string())
        .bind(space_a.to_string())
        .bind(provider_1.to_string())
        .execute(&mut conn)
        .await
        .expect("seed v19 usage");
        sqlx::query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, \
              month_key, day_key) \
             VALUES (?, 'ck1', ?, ?, 'sess-1', 0, 60, 60000, 1000, 100, '2026-12', '2026-12-25')",
        )
        .bind(compute_1.to_string())
        .bind(space_c.to_string())
        .bind(computer_1.to_string())
        .execute(&mut conn)
        .await
        .expect("seed v19 compute usage");
        sqlx::query("PRAGMA user_version = 19")
            .execute(&mut conn)
            .await
            .expect("set v19");
        conn.close().await.expect("close raw sqlite");

        for _ in 0..2 {
            let upgraded = HostStore::open(directory.path())
                .await
                .expect("upgrade v19 -> v20");
            assert_eq!(upgraded.schema_version(), SCHEMA_VERSION);

            let owner_credit = upgraded
                .account_credit(owner.id)
                .await
                .expect("owner credit")
                .expect("owner credit exists");
            assert_eq!(owner_credit.granted_micro_usd, 8_000_000);
            assert_eq!(owner_credit.spent_micro_usd, 2_000_000);
            // Only one of owner's two spaces was suspended, so Account stays active.
            assert!(!owner_credit.suspended);

            let other_credit = upgraded
                .account_credit(other.id)
                .await
                .expect("other credit")
                .expect("other credit exists");
            assert_eq!(other_credit.granted_micro_usd, 2_000_000);
            assert_eq!(other_credit.spent_micro_usd, 500_000);
            // All of other's spaces were suspended, so Account stays suspended.
            assert!(other_credit.suspended);

            let owner_grants = upgraded
                .list_account_credit_grants(owner.id)
                .await
                .expect("owner grants");
            assert_eq!(owner_grants.len(), 2);

            let usage_rows = upgraded
                .list_deployment_usage(None, Some(space_a))
                .await
                .expect("owner usage");
            assert_eq!(usage_rows.len(), 1);
            assert_eq!(usage_rows[0].account_id, Some(owner.id));

            let compute_rows = upgraded
                .list_host_compute_usage(None, Some(space_c))
                .await
                .expect("other compute usage");
            assert_eq!(compute_rows.len(), 1);
            assert_eq!(compute_rows[0].account_id, Some(other.id));
        }
    }

    #[tokio::test]
    async fn sqlite_v20_upgrades_in_place_to_add_push_relay_tables() {
        use super::*;

        let directory = tempfile::tempdir().expect("tempdir");
        let seeded = HostStore::open(directory.path()).await.expect("seed store");
        drop(seeded);

        let db_path = directory.path().join("host").join(DATABASE_FILE);
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .expect("raw sqlite");
        sqlx::query("DROP TABLE IF EXISTS push_relay_messages")
            .execute(&mut conn)
            .await
            .expect("drop messages");
        sqlx::query("DROP TABLE IF EXISTS push_relay_channels")
            .execute(&mut conn)
            .await
            .expect("drop channels");
        sqlx::query("PRAGMA user_version = 20")
            .execute(&mut conn)
            .await
            .expect("set v20");
        conn.close().await.expect("close raw sqlite");

        for attempt in 0..2 {
            let upgraded = HostStore::open(directory.path())
                .await
                .expect("upgrade v20 -> v21");
            assert_eq!(upgraded.schema_version(), SCHEMA_VERSION);
            let account = upgraded
                .create_local_account(&format!("relay-{attempt}"), "Relay", "hash", true, 1)
                .await
                .expect("account");
            let session_token = [5_u8; 32];
            let session = upgraded
                .create_session(account.id, "browser", "Test", &session_token)
                .await
                .expect("session");
            let super::super::push_relay::CreatePushRelayChannel::Created {
                channel_id,
                stream_token,
            } = upgraded
                .create_push_relay_channel(account.id, Some(session.id), None, 100)
                .await
                .expect("create channel")
            else {
                panic!("expected channel creation below quota");
            };
            assert_eq!(
                upgraded
                    .authenticate_push_relay_channel(&channel_id, &stream_token, 100)
                    .await
                    .expect("authenticate")
                    .expect("the channel is live")
                    .account_id,
                account.id
            );
            let token_hash = upgraded
                .push_relay_channel_token_hash_for_test(&channel_id)
                .await
                .expect("token hash")
                .expect("stored");
            assert_eq!(token_hash, super::super::hash_token(&stream_token).to_vec());

            // The cascade helper also tolerates a physical database whose
            // relay tables are not yet present.
            upgraded.revoke_session(session.id).await.expect("revoke");
            assert!(
                upgraded
                    .authenticate_push_relay_channel(&channel_id, &stream_token, 100)
                    .await
                    .expect("authenticate")
                    .is_none(),
                "revoking the creating Host Session deletes its channels"
            );
        }
    }

    #[tokio::test]
    async fn sqlite_v22_adds_relay_cleanup_indexes_without_losing_channels() {
        let directory = tempfile::tempdir().unwrap();
        let pool = open_sqlite(directory.path()).await.unwrap();
        sqlx::raw_sql(
            "DROP INDEX push_relay_channels_last_seen;
             DROP INDEX push_relay_channels_session;
             DROP INDEX push_relay_channels_space;
             DROP INDEX push_relay_messages_expires;
             INSERT INTO push_relay_channels (id, account_id, stream_token_hash, created_at, last_seen)
                 VALUES ('channel', 'owner', X'ff', 1, 2);
             PRAGMA user_version = 22;",
        ).execute(&pool).await.unwrap();
        pool.close().await;

        let pool = open_sqlite(directory.path()).await.unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        for (name, _) in super::PUSH_RELAY_INDEXES {
            let sql: String = sqlx::query_scalar(
                "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?",
            )
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(sql.contains("ON push_relay_"));
        }
        let seen: i64 =
            sqlx::query_scalar("SELECT last_seen FROM push_relay_channels WHERE id = 'channel'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(seen, 2);
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_v23_adds_session_lookup_indexes_without_losing_sessions() {
        let directory = tempfile::tempdir().unwrap();
        let pool = open_sqlite(directory.path()).await.unwrap();
        sqlx::raw_sql(
            "DROP INDEX host_sessions_account;
             DROP INDEX space_sessions_host_space;
             DROP INDEX space_sessions_space_account;
             INSERT INTO host_sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES ('host-session', X'01', 'account', 'browser', 'Web', 1, 2);
             INSERT INTO space_sessions \
                 (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen) \
                 VALUES ('space-session', X'02', 'space', 'account', 'host-session', 1, 2);
             PRAGMA user_version = 23;",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        let pool = open_sqlite(directory.path()).await.unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        for (name, target) in super::SESSION_INDEXES {
            let sql: String = sqlx::query_scalar(
                "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?",
            )
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap();
            let table = target.split('(').next().unwrap();
            assert!(
                sql.contains(table),
                "index {name} must cover {target}: {sql}"
            );
        }
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(sessions, 1);
        let space_sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(space_sessions, 1);
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_v21_upgrades_in_place_to_add_catalog_credits_per_usd() {
        use super::*;

        let directory = tempfile::tempdir().expect("tempdir");
        let seeded = HostStore::open(directory.path()).await.expect("seed store");
        drop(seeded);

        let db_path = directory.path().join("host").join(DATABASE_FILE);
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .expect("raw sqlite");
        sqlx::query("ALTER TABLE host_deployment_config DROP COLUMN catalog_credits_per_usd")
            .execute(&mut conn)
            .await
            .expect("drop catalog_credits_per_usd");
        sqlx::query("PRAGMA user_version = 21")
            .execute(&mut conn)
            .await
            .expect("set v21");
        conn.close().await.expect("close raw sqlite");

        let upgraded = HostStore::open(directory.path())
            .await
            .expect("upgrade v21 -> v22");
        assert_eq!(upgraded.schema_version(), SCHEMA_VERSION);
        let mut config = upgraded.deployment_config().await.expect("read config");
        assert_eq!(config.catalog_credits_per_usd, 1_000);
        assert!(!config.catalog_credits_per_usd_configured);

        config.catalog_credits_per_usd = 720;
        config.catalog_credits_per_usd_configured = true;
        config.updated_at = 123;
        upgraded
            .set_deployment_config(&config)
            .await
            .expect("save config");
        let reloaded = upgraded.deployment_config().await.expect("reload config");
        assert_eq!(reloaded.catalog_credits_per_usd, 720);
        assert!(reloaded.catalog_credits_per_usd_configured);
    }

    #[tokio::test]
    async fn open_sqlite_fast_for_test_matches_durable_schema_and_preserves_existing_db() {
        use super::{SCHEMA_VERSION, open_sqlite, open_sqlite_fast_for_test};

        let durable_dir = tempfile::tempdir().expect("durable tempdir");
        let fast_dir = tempfile::tempdir().expect("fast tempdir");

        let durable = open_sqlite(durable_dir.path()).await.expect("durable open");
        let fast = open_sqlite_fast_for_test(fast_dir.path())
            .await
            .expect("fast open");

        let durable_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&durable)
            .await
            .unwrap();
        let fast_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&fast)
            .await
            .unwrap();
        assert_eq!(durable_sync, 1, "durable open keeps synchronous = NORMAL");
        assert_eq!(fast_sync, 0, "fast open uses synchronous = OFF");

        let schema_objects = |pool: sqlx::SqlitePool| async move {
            sqlx::query_as::<_, (String, String)>(
                "SELECT type, name FROM sqlite_master \
                 WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite_%' \
                 ORDER BY type, name",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let fast_version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&fast)
            .await
            .unwrap();
        assert_eq!(fast_version, SCHEMA_VERSION);
        assert_eq!(
            schema_objects(durable.clone()).await,
            schema_objects(fast.clone()).await,
            "fast template schema must match cold durable open"
        );

        // Reopening an existing database preserves rows instead of overwriting with the template.
        sqlx::query("INSERT INTO sealed_addresses (address, sealed_at) VALUES ('keep-me', 42)")
            .execute(&fast)
            .await
            .unwrap();
        fast.close().await;
        durable.close().await;

        let reopened = open_sqlite_fast_for_test(fast_dir.path())
            .await
            .expect("fast reopen");
        let preserved: Option<i64> =
            sqlx::query_scalar("SELECT sealed_at FROM sealed_addresses WHERE address = 'keep-me'")
                .fetch_optional(&reopened)
                .await
                .unwrap();
        assert_eq!(preserved, Some(42));
        reopened.close().await;
    }
}
