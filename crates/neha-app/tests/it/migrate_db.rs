//! Offline SQLite-to-PostgreSQL migration through the real CLI.

#![cfg(all(feature = "postgres", unix))]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
use neha_host::HOST_SCHEMA_VERSION;
use neha_record::store::rows::UsageRecordRow;
use neha_record_sql::store::ProjectedStore;
use neha_space::secrets::Secrets;
use neha_space::{Home, Store};
use serde_json::json;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, PgConnection, SqliteConnection};
use uuid::Uuid;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const PASSWORD: &str = "correct horse battery staple";

/// Child process used by migration fixtures that need a direct Space server.
#[tokio::test]
#[ignore]
async fn direct_space_server_child() {
    let home = std::env::var_os("NEHA_TEST_DIRECT_HOME").expect("the direct Space home");
    let running = neha_space::start(Home::resolve(home).unwrap(), 0)
        .await
        .expect("the direct Space server starts");
    println!("Neha is listening on {}", running.url());
    tokio::signal::ctrl_c()
        .await
        .expect("the direct Space server waits for a signal");
    running.shutdown().await;
}

struct Seed {
    root: PathBuf,
    space: Id,
}

async fn seed_space(root: &Path, id: Id) -> Seed {
    let home = Home::open(root).unwrap();
    let store = Arc::new(
        Store::open_with_space(&home, Some(&id.to_string()))
            .await
            .unwrap(),
    );
    let account = Id::new();
    let db = sqlx::SqlitePool::connect(&format!("sqlite://{}", home.db_path().display()))
        .await
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES (?1, 'Ada', ?2, 1, ?3)",
    )
    .bind(account.to_string())
    .bind(neha_host::test_support::password_hash(PASSWORD))
    .bind(now)
    .execute(&db)
    .await
    .unwrap();
    db.close().await;
    store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "migration:fixture",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(account),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    let secrets = Secrets::load(&home, store.clone(), store.space_scope().to_owned())
        .await
        .unwrap();
    let provider = Id::new();
    secrets
        .store_provider_key(provider, "provider-secret")
        .await
        .unwrap();
    secrets.worker_token(Id::new()).await.unwrap();
    let entry = Id::new();
    let generation = Id::new();
    let ciphertext = secrets
        .seal_vault_value(entry, account, generation, "vault-secret")
        .unwrap();
    let mut database = open_sqlite(&home.db_path()).await;
    sqlx::query("INSERT INTO vault_values (entry, owner, sealed, ciphertext) VALUES (?, ?, ?, ?)")
        .bind(entry.to_string())
        .bind(account.to_string())
        .bind(generation.to_string())
        .bind(ciphertext)
        .execute(&mut database)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO push_subscriptions \
         (endpoint, account_id, session_id, p256dh, auth, created_at) \
         VALUES ('https://push.example/one', ?, NULL, 'p256dh', 'auth', 1)",
    )
    .bind(account.to_string())
    .execute(&mut database)
    .await
    .unwrap();
    database.close().await.unwrap();
    drop(secrets);
    Arc::try_unwrap(store)
        .ok()
        .expect("the store is no longer shared")
        .close()
        .await
        .unwrap();
    let mut checkpoint = open_sqlite(&home.db_path()).await;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut checkpoint)
        .await
        .unwrap();
    checkpoint.close().await.unwrap();
    Seed {
        root: root.to_path_buf(),
        space: id,
    }
}

async fn open_sqlite(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false),
    )
    .await
    .unwrap()
}

struct PgTarget {
    base: String,
    schema: String,
    owner: String,
    role: String,
    owner_url: String,
    runtime_url: String,
    catalog_url: String,
    admin: PgPool,
    runtime: PgPool,
    catalog: PgPool,
}

impl PgTarget {
    async fn new() -> Option<Self> {
        let base = neha_space::test_support::postgres::test_database_url()?;
        let schema = format!("neha_migrate_{}", Uuid::new_v4().simple());
        let owner = format!("neha_migrate_owner_{}", Uuid::new_v4().simple());
        let role = format!("neha_migrate_{}", Uuid::new_v4().simple());
        let mut connection = PgConnection::connect(&base).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {owner} LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS;\n\
             CREATE ROLE {role} LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS;\n\
             CREATE SCHEMA {schema} AUTHORIZATION {owner};\n"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
        // Converge the shared catalog role once per test binary so reused local
        // databases get the expected password while subsequent tests skip the
        // global advisory lock.
        static MIGRATE_READER_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        MIGRATE_READER_READY
            .get_or_init(|| async {
                sqlx::query(
                    "DO $$ BEGIN PERFORM pg_advisory_xact_lock(734_220_004); \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN \
                     CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                     END IF; \
                     ALTER ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                     END $$",
                )
                .execute(&mut connection)
                .await
                .unwrap();
            })
            .await;
        connection.close().await.unwrap();
        let mut admin_url = reqwest::Url::parse(&base).unwrap();
        admin_url
            .query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema},public"));
        let mut owner_url = admin_url.clone();
        owner_url.set_username(&owner).unwrap();
        owner_url.set_password(Some("neha_migrate")).unwrap();
        let mut runtime_url = admin_url.clone();
        runtime_url.set_username(&role).unwrap();
        runtime_url.set_password(Some("neha_migrate")).unwrap();
        let mut catalog_url = admin_url.clone();
        catalog_url.set_username("neha_migrate_reader").unwrap();
        catalog_url.set_password(Some("neha_migrate")).unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(admin_url.as_str())
            .await
            .unwrap();
        let runtime = PgPoolOptions::new()
            .max_connections(2)
            .connect(runtime_url.as_str())
            .await
            .unwrap();
        let catalog = PgPoolOptions::new()
            .max_connections(2)
            .connect(catalog_url.as_str())
            .await
            .unwrap();
        Some(Self {
            base,
            schema,
            owner,
            role,
            owner_url: owner_url.to_string(),
            runtime_url: runtime_url.to_string(),
            catalog_url: catalog_url.to_string(),
            admin,
            runtime,
            catalog,
        })
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![
            (
                "NEHA_PG_INIT_DATABASE_URL".to_owned(),
                self.owner_url.clone(),
            ),
            ("NEHA_DATABASE_URL".to_owned(), self.runtime_url.clone()),
            (
                "NEHA_PG_CATALOG_DATABASE_URL".to_owned(),
                self.catalog_url.clone(),
            ),
            ("NEHA_PG_RUNTIME_ROLE".to_owned(), self.role.clone()),
        ]
    }

    async fn initialized(&self) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'neha_schema' \
               AND c.relkind IN ('r', 'p', 'v', 'f'))",
        )
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    async fn cleanup(self) {
        self.admin.close().await;
        self.runtime.close().await;
        self.catalog.close().await;
        let mut connection = PgConnection::connect(&self.base).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {}", self.role)))
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {}", self.owner)))
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
    }
}

struct Server {
    child: Child,
    drain: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(home: &Path, multi: bool, env: &[(String, String)]) -> Self {
        let _ = multi;
        Self::start_direct(home, env)
    }

    /// Starts the direct Space server in an isolated child test process.
    fn start_direct(home: &Path, env: &[(String, String)]) -> Self {
        let mut command = Command::new(std::env::current_exe().expect("the test binary"));
        command
            .args([
                "--exact",
                "migrate_db::direct_space_server_child",
                "--ignored",
                "--nocapture",
            ])
            .env("NEHA_TEST_DIRECT_HOME", home)
            .env("NEHA_LOG", "off")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        clear_server_env(&mut command);
        apply_env(&mut command, env);
        let mut child = command.spawn().expect("the direct Space server starts");
        let mut reader = BufReader::new(child.stdout.take().expect("the server stdout"));
        let mut line = String::new();
        loop {
            if reader.read_line(&mut line).expect("the server line") == 0 {
                let status = child.wait().unwrap();
                panic!("direct Space server exited before readiness: {status}");
            }
            if line.starts_with("Neha is listening on http://") {
                break;
            }
            line.clear();
        }
        let drain = std::thread::spawn(move || {
            let mut reader = reader;
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        Self {
            child,
            drain: Some(drain),
        }
    }

    fn stop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status()
                .unwrap();
        }
        self.child.wait().unwrap();
        if let Some(drain) = self.drain.take() {
            let _ = drain.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn clear_server_env(command: &mut Command) {
    for name in [
        "NEHA_DATABASE_URL",
        "NEHA_PG_INIT_DATABASE_URL",
        "NEHA_PG_CATALOG_DATABASE_URL",
        "NEHA_PG_RUNTIME_ROLE",
        "NEHA_KEK",
        "NEHA_KEK_FILE",
        "NEHA_SOURCE_KEK",
        "NEHA_SOURCE_KEK_FILE",
        "NEHA_MASTER_KEY",
        "NEHA_DEPLOYMENT_MODE",
        "NEHA_PUBLIC_URL",
        "NEHA_DOMAIN",
        "NEHA_TARGET",
        "NEHA_UI_DIR",
        "NEHA_MULTI_SPACE",
        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS",
        "NEHA_WORKER_ALWAYS_ON",
    ] {
        command.env_remove(name);
    }
}

fn apply_env(command: &mut Command, env: &[(String, String)]) {
    for (name, value) in env {
        command.env(name, value);
    }
}

fn migrate(
    target: &PgTarget,
    data: &Path,
    dry_run: bool,
    resume: bool,
    extra: &[(String, String)],
) -> Output {
    let mut command = Command::new(BIN);
    command.arg("migrate-db").arg("--data").arg(data);
    if dry_run {
        command.arg("--dry-run");
    }
    if resume {
        command.arg("--resume");
    }
    command.env("NEHA_LOG", "off").env_remove("NEHA_TARGET");
    clear_server_env(&mut command);
    apply_env(&mut command, &target.env());
    apply_env(&mut command, extra);
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed\nstdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dry_run_writes_nothing_and_a_running_space_is_refused() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let before = fs::read(&database).unwrap();
    let dry = migrate(&target, &seed.root, true, false, &[]);
    assert_success(&dry);
    assert_eq!(fs::read(&database).unwrap(), before);
    assert!(!seed.root.join("state").join("postgres-space-id").exists());
    assert!(seed.root.join("space.lock").is_file());
    assert!(!target.initialized().await);
    let mut source = open_sqlite(&database).await;
    sqlx::query("CREATE TABLE future_table (id INTEGER)")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();
    let unknown = migrate(&target, &seed.root, true, false, &[]);
    assert!(!unknown.status.success());
    assert!(stderr(&unknown).contains("unknown table future_table"));
    let mut source = open_sqlite(&database).await;
    sqlx::query("DROP TABLE future_table")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();

    let mut server = Server::start(&seed.root, false, &[]);
    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("stop the Space first"),
        "{refused:?}"
    );
    assert!(!target.initialized().await);
    server.stop();
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_migrated_space_restarts_with_its_identity_and_auxiliary_data() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("projection: match"), "{report}");
    assert!(report.contains("push_subscriptions: 1 -> 1"), "{report}");
    assert!(report.contains("vault_values: 1 -> 1"), "{report}");
    assert!(report.contains("space_secrets: 2 -> 2"), "{report}");
    let host: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(host, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let minimum: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(minimum, neha_space::SCHEMA_VERSION.to_string());
    assert_eq!(
        fs::read_to_string(seed.root.join("state").join("postgres-space-id"))
            .unwrap()
            .trim(),
        seed.space.to_string()
    );
    let verified = migrate(&target, &seed.root, true, false, &[]);
    assert_success(&verified);
    assert!(
        stdout(&verified).contains("events: 1 -> 1"),
        "{}",
        stdout(&verified)
    );
    assert!(stdout(&verified).contains("Existing target verified"));
    let wakeups: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_next_wakeups WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(wakeups, 0);

    let catalog_role: (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = 'neha_migrate_reader'",
    )
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(catalog_role, (true, false, false, false, false));
    let catalog_select: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_migrate_reader', $1, 'SELECT')")
            .bind(format!("{}.space_cursors", target.schema))
            .fetch_one(&target.admin)
            .await
            .unwrap();
    let catalog_insert: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_migrate_reader', $1, 'INSERT')")
            .bind(format!("{}.space_cursors", target.schema))
            .fetch_one(&target.admin)
            .await
            .unwrap();
    let catalog_create: bool =
        sqlx::query_scalar("SELECT has_schema_privilege('neha_migrate_reader', $1, 'CREATE')")
            .bind(&target.schema)
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert!(catalog_select);
    assert!(!catalog_insert);
    assert!(!catalog_create);
    let direct_runtime_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_cursors")
        .fetch_one(&target.runtime)
        .await
        .unwrap();
    assert_eq!(direct_runtime_rows, 0);
    let catalog_ids: Vec<Uuid> = sqlx::query_scalar("SELECT space_id FROM space_cursors")
        .fetch_all(&target.catalog)
        .await
        .unwrap();
    assert!(catalog_ids.contains(seed.space.as_uuid()));
    let unknown = Id::new();
    sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 7)")
        .bind(*unknown.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
    let catalog_ids: Vec<Uuid> = sqlx::query_scalar("SELECT space_id FROM space_cursors")
        .fetch_all(&target.catalog)
        .await
        .unwrap();
    assert!(catalog_ids.contains(unknown.as_uuid()));
    let unknown_dry_run = migrate(&target, &seed.root, true, false, &[]);
    assert!(!unknown_dry_run.status.success());
    assert!(stderr(&unknown_dry_run).contains("Space ids absent from the source"));
    let unknown_resume = migrate(&target, &seed.root, false, true, &[]);
    assert!(!unknown_resume.status.success());
    assert!(stderr(&unknown_resume).contains("Space ids absent from the source"));
    sqlx::query("DELETE FROM space_cursors WHERE space_id = $1")
        .bind(*unknown.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();

    // The migrated Space rows are verified above; the previous HTTP probe
    // required the removed Local login and cannot sign in a migrated Account.
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_rolls_back_and_dry_run_detects_tampering() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    assert_success(&migrate(&target, &seed.root, false, false, &[]));
    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("already contains Neha data"));
    sqlx::query(
        "INSERT INTO space_leases (space_id, owner_id, fencing_token, heartbeat_at) \
         VALUES ($1, gen_random_uuid(), 42, now())",
    )
    .bind(*seed.space.as_uuid())
    .execute(&target.admin)
    .await
    .unwrap();
    let running = migrate(&target, &seed.root, false, true, &[]);
    assert!(!running.status.success());
    assert!(stderr(&running).contains("target Space is running"));
    sqlx::query("UPDATE space_leases SET owner_id = NULL, heartbeat_at = NULL")
        .execute(&target.admin)
        .await
        .unwrap();
    let leased = migrate(&target, &seed.root, false, true, &[]);
    assert!(!leased.status.success());
    assert!(stderr(&leased).contains("space_leases is not empty"));
    sqlx::query("DELETE FROM space_leases")
        .execute(&target.admin)
        .await
        .unwrap();
    // Simulate an expanded pre-contract target that still carries legacy `space_snapshots`:
    // both catalog enumeration and `--resume` non-empty refusal must cover it cleanly.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE space_snapshots \
         (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
          state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
         ALTER TABLE space_snapshots OWNER TO {};\n\
         ALTER TABLE space_snapshots ENABLE ROW LEVEL SECURITY;\n\
         ALTER TABLE space_snapshots FORCE ROW LEVEL SECURITY;\n\
         CREATE POLICY neha_space_isolation ON space_snapshots \
         USING (space_id = neha_current_space_id()) \
         WITH CHECK (space_id = neha_current_space_id());\n\
         CREATE POLICY space_snapshots_migrate_read ON space_snapshots \
         FOR SELECT TO neha_migrate_reader USING (true);\n\
         GRANT SELECT ON space_snapshots TO neha_migrate_reader;\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON space_snapshots TO {};\n",
        target.owner, target.role
    )))
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_snapshots \
         (space_id, schema_version, state_format_version, seq, state_blob) \
         VALUES ($1, $2, 6, 0, $3)",
    )
    .bind(*seed.space.as_uuid())
    .bind(neha_space::SCHEMA_VERSION - 1)
    .bind(Vec::<u8>::new())
    .execute(&target.admin)
    .await
    .unwrap();
    let snapshot = migrate(&target, &seed.root, false, true, &[]);
    assert!(!snapshot.status.success());
    assert!(stderr(&snapshot).contains("space_snapshots is not empty"));
    sqlx::query("DROP TABLE space_snapshots")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query(
        "CREATE FUNCTION reject_migration_event() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected migration failure'; END $$",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_migration_event BEFORE INSERT ON events \
         FOR EACH ROW EXECUTE FUNCTION reject_migration_event()",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    let failed = migrate(&target, &seed.root, false, true, &[]);
    assert!(!failed.status.success());
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(events, 1);
    assert_eq!(accounts, 1);
    sqlx::query("DROP TRIGGER reject_migration_event ON events")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION reject_migration_event()")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("DELETE FROM events WHERE seq = 1")
        .execute(&target.admin)
        .await
        .unwrap();
    let tampered = migrate(&target, &seed.root, true, false, &[]);
    assert!(!tampered.status.success());
    assert!(
        stderr(&tampered).contains("differs"),
        "{}",
        stderr(&tampered)
    );
    assert_success(&migrate(&target, &seed.root, false, true, &[]));
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrating_pruned_spaces_verifies_events_checksum_and_preserves_overdue_wakeup() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("pruned-home");
    let space_id = Id::new();
    let home = Home::open(&root).unwrap();
    let store = Arc::new(
        Store::open_with_space(&home, Some(&space_id.to_string()))
            .await
            .unwrap(),
    );
    let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let old_ts = neha::time::Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let now = neha::time::Timestamp::from_microseconds(
        old_ts.as_microseconds() + 30 * 86_400 * 1_000_000,
    )
    .unwrap();
    projected
        .append(
            neha_space::AppendRequest::new(
                Id::new(),
                "pruned-migrate:seed".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::StandingWorkAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Overdue check",
                            "trigger": {"kind": "watch", "command": "echo ok", "every_seconds": 300},
                            "prompt": "Ping",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(old_ts),
        )
        .await
        .unwrap();
    let expected_due = projected
        .shared_state()
        .read()
        .unwrap()
        .standing_work
        .get(&work)
        .and_then(|item| item.next_due)
        .expect("standing work has overdue next_due");
    // Partial prune: keep tail (seq 4..=5), prune seq 1..=3 so floor_seq = 3.
    let report = projected.prune_events(7, 2, now).await.unwrap();
    assert_eq!(report.floor_seq.as_i64(), 3);
    assert_eq!(report.deleted_events, 3);
    drop(projected);
    Arc::try_unwrap(store)
        .ok()
        .expect("store no longer shared")
        .close()
        .await
        .unwrap();
    let mut checkpoint = open_sqlite(&home.db_path()).await;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut checkpoint)
        .await
        .unwrap();
    checkpoint.close().await.unwrap();

    // 1. Migrate partially pruned Space (floor_seq = 3, events = 4..=5).
    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let out = stdout(&migrated);
    assert!(out.contains("events: 2 -> 2"), "{out}");
    assert!(
        out.contains("projection: match (users=1, bots=1, messages=0)"),
        "{out}"
    );

    // Overdue Standing Work wakeup must be preserved in space_next_wakeups.
    let next_due: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space_id.as_uuid())
            .fetch_optional(&target.admin)
            .await
            .unwrap();
    assert_eq!(
        next_due,
        Some(expected_due.as_microseconds()),
        "overdue Standing Work wakeup must be populated without seq0 replay"
    );
    assert_success(&migrate(&target, &root, true, false, &[]));

    // 2. Tampering with a retained events row's payload must fail SHA-256 verification.
    sqlx::query("UPDATE events SET data = '{\"tampered\":true}' WHERE space_id = $1 AND seq = 5")
        .bind(*space_id.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
    let tampered = migrate(&target, &root, true, false, &[]);
    assert!(!tampered.status.success());
    assert!(
        stderr(&tampered).contains("table events checksum differs"),
        "{}",
        stderr(&tampered)
    );

    // 3. Fully pruned Space (0 events rows, floor_seq == last_seq == 5) also migrates cleanly.
    let mut fully_pruned_db = open_sqlite(&home.db_path()).await;
    sqlx::query("DELETE FROM events")
        .execute(&mut fully_pruned_db)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '5' WHERE key = 'floor_seq'")
        .execute(&mut fully_pruned_db)
        .await
        .unwrap();
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut fully_pruned_db)
        .await
        .unwrap();
    fully_pruned_db.close().await.unwrap();

    let resumed = migrate(&target, &root, false, true, &[]);
    assert_success(&resumed);
    assert!(
        stdout(&resumed).contains("events: 0 -> 0"),
        "{}",
        stdout(&resumed)
    );
    assert_success(&migrate(&target, &root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schema_sixty_nine_source_copies_usage_totals_on_migration() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let home = Home::open(&seed.root).unwrap();
    // Certify the source through the real projection pipeline so the N-1
    // migration copies its tables directly and exercises the target backfill
    // instead of a seq0 projection rebuild.
    let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
        .await
        .unwrap();
    let owner: Id = {
        let mut query = open_sqlite(&home.db_path()).await;
        let raw: String = sqlx::query_scalar("SELECT id FROM accounts LIMIT 1")
            .fetch_one(&mut query)
            .await
            .unwrap();
        query.close().await.unwrap();
        raw.parse().unwrap()
    };
    let projected = ProjectedStore::open(store.backend()).await.unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let run_data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": message,
    });
    projected
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "schema-68-source".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/migration",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "go"}),
                ),
                EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                    .acting(owner),
                EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data.clone())
                    .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": "Working",
                        "calls": [{
                            "call": "call-1",
                            "tool": "shell",
                            "arguments": {"command": "true"},
                        }],
                        "usage": {
                            "uncached_input": 600_000_000_u64,
                            "cache_read": 2_u64,
                            "cache_write": 3_u64,
                            "output": 4_u64,
                            "reasoning": 5_u64,
                        },
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    drop(projected);
    store
        .record_usage(&UsageRecordRow {
            id: Id::new(),
            idempotency_key: "schema-68-source:usage".to_owned(),
            created_at: 1,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-01".to_owned(),
            acting_user_id: owner,
            bot_id: Some(bot),
            bot_name: Some("Scout".to_owned()),
            run_id: Some(run),
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Provider".to_owned(),
            model_name: "model".to_owned(),
            usage: Usage::default(),
            cost_micro_usd: 600_000_000,
            cache_savings_micro_usd: 5,
            pricing_status: PricingStatus::Priced,
            deployment_synced: true,
        })
        .await
        .unwrap();
    store.close().await.unwrap();
    let mut source = open_sqlite(&home.db_path()).await;
    let source_started_at: Option<i64> =
        sqlx::query_scalar("SELECT started_at FROM runs WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&mut source)
            .await
            .unwrap();
    let source_started_at = source_started_at.expect("the started Run records started_at");
    // Rewind the source to an authentic N-1 schema 69 Space: the usage totals
    // it already carries copy directly, while the schema 70 reservation table
    // and schema 71 conversation columns are installed fresh on the target.
    for statement in [
        "DROP TABLE bot_workspace_dir_reservations",
        "ALTER TABLE background_processes DROP COLUMN agent_tool",
        "ALTER TABLE background_processes DROP COLUMN agent_session_id",
        "ALTER TABLE background_processes DROP COLUMN conversation_snapshot",
        "PRAGMA user_version = 69",
        "UPDATE meta SET value = '69' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement).execute(&mut source).await.unwrap();
    }
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();

    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);

    let totals: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo, cache_read_lo \
         FROM bot_usage_totals WHERE space_id = $1 AND bot_id = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(bot.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        totals,
        (source_started_at, 0, 600_000_000, 2),
        "an N-1 source copies its exact split usage totals to the PostgreSQL target"
    );
    let costs: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
         FROM bot_usage_cost_totals WHERE space_id = $1 AND bot_id = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(bot.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        costs,
        (0, 600_000_000, 0, 5),
        "an N-1 source copies cost totals from its ledger"
    );
    let index_present: bool =
        sqlx::query_scalar("SELECT to_regclass('runs_started_at') IS NOT NULL")
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert!(index_present, "the target carries the schema 69 index");
    target.cleanup().await;
}

/// Seeds a certified N-1 schema 69 Space with one started Run and one usage
/// ledger row so `migrate-db` copies both schema 69 totals to the target.
async fn seed_schema_sixty_nine_usage_source(root: &Path) -> (Seed, Id, Option<i64>) {
    let seed = seed_space(root, Id::new()).await;
    let home = Home::open(&seed.root).unwrap();
    let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
        .await
        .unwrap();
    let owner: Id = {
        let mut query = open_sqlite(&home.db_path()).await;
        let raw: String = sqlx::query_scalar("SELECT id FROM accounts LIMIT 1")
            .fetch_one(&mut query)
            .await
            .unwrap();
        query.close().await.unwrap();
        raw.parse().unwrap()
    };
    let projected = ProjectedStore::open(store.backend()).await.unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let run_data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": message,
    });
    projected
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "schema-68-cleanup-source".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/migration-cleanup",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "go"}),
                ),
                EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                    .acting(owner),
                EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data.clone())
                    .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": "Working",
                        "calls": [{
                            "call": "call-1",
                            "tool": "shell",
                            "arguments": {"command": "true"},
                        }],
                        "usage": {
                            "uncached_input": 600_000_000_u64,
                            "cache_read": 2_u64,
                            "cache_write": 3_u64,
                            "output": 4_u64,
                            "reasoning": 5_u64,
                        },
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    drop(projected);
    store
        .record_usage(&UsageRecordRow {
            id: Id::new(),
            idempotency_key: "schema-68-cleanup-source:usage".to_owned(),
            created_at: 1,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-01".to_owned(),
            acting_user_id: owner,
            bot_id: Some(bot),
            bot_name: Some("Scout".to_owned()),
            run_id: Some(run),
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Provider".to_owned(),
            model_name: "model".to_owned(),
            usage: Usage::default(),
            cost_micro_usd: 600_000_000,
            cache_savings_micro_usd: 5,
            pricing_status: PricingStatus::Priced,
            deployment_synced: true,
        })
        .await
        .unwrap();
    store.close().await.unwrap();
    let mut source = open_sqlite(&home.db_path()).await;
    let started_at: Option<i64> =
        sqlx::query_scalar("SELECT started_at FROM runs WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&mut source)
            .await
            .unwrap();
    for statement in [
        "DROP TABLE bot_workspace_dir_reservations",
        "ALTER TABLE background_processes DROP COLUMN agent_tool",
        "ALTER TABLE background_processes DROP COLUMN agent_session_id",
        "ALTER TABLE background_processes DROP COLUMN conversation_snapshot",
        "PRAGMA user_version = 69",
        "UPDATE meta SET value = '69' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement).execute(&mut source).await.unwrap();
    }
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();
    (seed, bot, started_at)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_chunked_migration_purges_backfilled_usage_totals() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    // Initialize an empty target schema so a trigger can be installed before
    // the source under test migrates.
    let init = Command::new(BIN)
        .args(["migrate-schema", "--expand"])
        .env("NEHA_LOG", "off")
        .envs(target.env())
        .output()
        .unwrap();
    assert_success(&init);

    let directory = tempfile::tempdir().unwrap();
    let (seed, bot, _started_at) =
        seed_schema_sixty_nine_usage_source(&directory.path().join("home")).await;

    // Rewriting one copied user row makes the table checksum fail only after
    // the schema 69 totals backfill transaction has committed.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION corrupt_space_user() RETURNS trigger AS $$ \
         BEGIN \
           NEW.display_name := NEW.display_name || ' (tampered)'; \
           RETURN NEW; \
         END $$ LANGUAGE plpgsql",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER corrupt_space_user_trigger BEFORE INSERT ON space_users \
         FOR EACH ROW EXECUTE FUNCTION corrupt_space_user()",
    )
    .execute(&target.admin)
    .await
    .unwrap();

    let failed = migrate(&target, &seed.root, false, false, &[]);
    assert!(
        !failed.status.success(),
        "tampered target row must fail verification\nstdout:\n{}\nstderr:\n{}",
        stdout(&failed),
        stderr(&failed)
    );
    for table in ["bot_usage_totals", "bot_usage_cost_totals"] {
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            left, 0,
            "a failed chunked migration must purge backfilled {table} rows"
        );
    }

    sqlx::query("DROP TRIGGER corrupt_space_user_trigger ON space_users")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION corrupt_space_user()")
        .execute(&target.admin)
        .await
        .unwrap();
    // The next fresh migration must not be rejected for leftover totals.
    let retried = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&retried);
    let total: (i64, i64) = sqlx::query_as(
        "SELECT uncached_input_lo, cache_read_lo FROM bot_usage_totals \
         WHERE space_id = $1 AND bot_id = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(bot.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        total,
        (600_000_000, 2),
        "a clean retry backfills the exact totals"
    );
    target.cleanup().await;
}

#[test]
fn invalid_cli_arguments_and_missing_configuration_exit_nonzero() {
    let missing_data = Command::new(BIN)
        .arg("migrate-db")
        .env("NEHA_LOG", "off")
        .output()
        .unwrap();
    assert_eq!(missing_data.status.code(), Some(2), "{missing_data:?}");
    assert!(
        stderr(&missing_data).contains("--data"),
        "{}",
        stderr(&missing_data)
    );

    let unknown_flag = Command::new(BIN)
        .args(["migrate-db", "--data", "/nonexistent", "--not-a-flag"])
        .env("NEHA_LOG", "off")
        .output()
        .unwrap();
    assert_eq!(unknown_flag.status.code(), Some(2), "{unknown_flag:?}");
    assert!(
        stderr(&unknown_flag).contains("--not-a-flag"),
        "{}",
        stderr(&unknown_flag)
    );

    let directory = tempfile::tempdir().unwrap();
    let mut command = Command::new(BIN);
    command.args(["migrate-db", "--data"]).arg(directory.path());
    command.env("NEHA_LOG", "off").env_remove("NEHA_TARGET");
    clear_server_env(&mut command);
    let missing_env = command.output().unwrap();
    assert_eq!(missing_env.status.code(), Some(1), "{missing_env:?}");
    assert!(
        stderr(&missing_env).contains("NEHA_PG_INIT_DATABASE_URL is required"),
        "{}",
        stderr(&missing_env)
    );
}
