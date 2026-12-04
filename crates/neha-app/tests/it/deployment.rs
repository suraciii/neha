//! Offline deployment backup and restore through the real CLI.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const SPACE_ID: &str = "11111111-1111-4111-8111-111111111111";
const CONFIG_SECRET: &str = "config-secret-that-must-not-be-printed";
const WORKER_SECRET: &str = "worker-secret-that-must-not-be-printed";
const HOST_TABLES: [&str; 7] = [
    "sessions",
    "space_sessions",
    "handoffs",
    "operator_tokens",
    "email_codes",
    "account_invitations",
    "space_invitations",
];
const SPACE_TABLES: [&str; 7] = [
    "sessions",
    "computer_tokens",
    "computer_codes",
    "computer_tickets",
    "device_logins",
    "invitations",
    "invitation_notices",
];

struct Fixture {
    _root: TempDir,
    data: PathBuf,
    snapshot: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a temporary directory");
        let data = root.path().join("data");
        let snapshot = root.path().join("snapshot");
        fs::create_dir(&data).expect("the data directory");
        Self {
            _root: root,
            data,
            snapshot,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_and_restore_round_trip_data_permissions_and_invalidate_credentials() {
    let fixture = seeded_fixture().await;
    fs::create_dir(&fixture.snapshot).expect("an empty snapshot target");
    set_mode(&fixture.snapshot, 0o500);

    let backup = deploy(&[
        "deployment",
        "backup",
        "--data",
        path(&fixture.data),
        "--to",
        path(&fixture.snapshot),
    ]);
    assert_success(&backup);
    assert_no_secret(&backup);

    let manifest_bytes = fs::read(fixture.snapshot.join("MANIFEST.json")).expect("the manifest");
    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest JSON");
    assert_eq!(manifest["format"], "neha-deployment-backup/1");
    assert_eq!(manifest["source"], path(&fixture.data));
    manifest["created_at"]
        .as_str()
        .expect("created_at")
        .parse::<jiff::Timestamp>()
        .expect("a valid creation timestamp");
    assert!(!String::from_utf8_lossy(&manifest_bytes).contains(CONFIG_SECRET));
    assert!(!String::from_utf8_lossy(&manifest_bytes).contains(WORKER_SECRET));

    let files = manifest["files"].as_array().expect("manifest files");
    let mut listed = BTreeMap::new();
    for file in files {
        let relative = file["path"].as_str().expect("a relative path");
        assert!(!relative.starts_with('/') && !relative.contains(".."));
        assert_ne!(relative, "MANIFEST.json");
        assert!(!relative.ends_with(".sock") && !relative.ends_with(".pid"));
        let bytes = fs::read(fixture.snapshot.join(relative)).expect("a listed snapshot file");
        assert_eq!(file["size"], bytes.len());
        assert_eq!(file["sha256"], hex_digest(&Sha256::digest(bytes)));
        listed.insert(relative.to_owned(), file);
    }
    for required in [
        "config/secret.env",
        "host/neha.sqlite3",
        "runtime.sock",
        "server.pid",
    ] {
        if required.ends_with(".sock") || required.ends_with(".pid") {
            assert!(!listed.contains_key(required));
            assert!(!fixture.snapshot.join(required).exists());
        } else {
            assert!(listed.contains_key(required));
        }
    }
    assert!(listed.contains_key(&format!("spaces/{SPACE_ID}/db/neha.sqlite3")));
    assert!(listed.contains_key(&format!("spaces/{SPACE_ID}/state/workers/worker.token")));
    assert_eq!(mode(&fixture.snapshot), 0o700);
    assert_eq!(mode(&fixture.snapshot.join("MANIFEST.json")), 0o600);
    assert_eq!(mode(&fixture.snapshot.join("config/secret.env")), 0o600);

    let restored = fixture._root.path().join("restored");
    fs::create_dir(&restored).expect("an empty restore target");
    let restore = deploy(&[
        "deployment",
        "restore",
        "--from",
        path(&fixture.snapshot),
        "--data",
        path(&restored),
    ]);
    assert_success(&restore);
    assert_no_secret(&restore);
    let stdout = String::from_utf8_lossy(&restore.stdout);
    assert!(stdout.contains("Old sessions, invitations, and Worker tokens"));
    assert!(stdout.contains("docs/deploying.md"));

    assert_eq!(
        fs::read_to_string(restored.join("config/secret.env")).expect("restored config"),
        CONFIG_SECRET
    );
    assert!(!restored.join("runtime.sock").exists());
    assert!(!restored.join("server.pid").exists());
    assert!(
        restored
            .join("spaces")
            .join(SPACE_ID)
            .join("empty")
            .is_dir()
    );
    assert!(
        !restored
            .join("spaces")
            .join(SPACE_ID)
            .join("state/workers/worker.token")
            .exists()
    );

    let mut host = connect(&restored.join("host/neha.sqlite3")).await;
    for table in HOST_TABLES {
        assert_eq!(count(&mut host, table).await, 0, "Host {table}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT email FROM accounts WHERE id = 'host-account'")
            .fetch_one(&mut host)
            .await
            .expect("the Host account"),
        "owner@example.com"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT address FROM spaces WHERE id = 'host-space'")
            .fetch_one(&mut host)
            .await
            .expect("the Host Space"),
        "home"
    );
    host.close().await.expect("close the Host database");

    let space_database = restored
        .join("spaces")
        .join(SPACE_ID)
        .join("db/neha.sqlite3");
    let mut space = connect(&space_database).await;
    for table in SPACE_TABLES {
        assert_eq!(count(&mut space, table).await, 0, "Space {table}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT display_name FROM accounts WHERE id = 'space-account'"
        )
        .fetch_one(&mut space)
        .await
        .expect("the Space account"),
        "Owner"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT data FROM events WHERE seq = 1")
            .fetch_one(&mut space)
            .await
            .expect("the recorded event"),
        "keep this event"
    );
    space.close().await.expect("close the Space database");

    assert_eq!(mode(&restored), 0o700);
    assert_eq!(mode(&restored.join("host/neha.sqlite3")), 0o600);
    assert_eq!(mode(&restored.join("config/secret.env")), 0o600);
    assert_eq!(mode(&space_database), 0o600);
    assert_eq!(
        mode(&restored.join("spaces").join(SPACE_ID).join("empty")),
        0o700
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_handles_sqlite_wal_sidecars_without_restoring_stale_credentials() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.data.join("host")).expect("the Host directory");
    let mut host = connect_new(&fixture.data.join("host/neha.sqlite3")).await;
    sqlx::query_scalar::<_, String>("PRAGMA journal_mode=WAL")
        .fetch_one(&mut host)
        .await
        .expect("WAL mode");
    for statement in [
        "CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)",
        "CREATE TABLE sessions (id TEXT PRIMARY KEY)",
        "INSERT INTO accounts VALUES ('account', 'owner@example.com')",
        "INSERT INTO sessions VALUES ('stale-session')",
    ] {
        sqlx::query(statement)
            .execute(&mut host)
            .await
            .expect(statement);
    }

    assert_success(&backup(&fixture.data, &fixture.snapshot));
    assert!(fixture.snapshot.join("host/neha.sqlite3-wal").exists());
    host.close().await.expect("close the source database");

    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&fixture.snapshot, &restored, false));
    let mut host = connect(&restored.join("host/neha.sqlite3")).await;
    assert_eq!(count(&mut host, "sessions").await, 0);
    assert_eq!(count(&mut host, "accounts").await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_rejects_unsafe_sources_and_targets_without_leaving_partials() {
    let linked = seeded_fixture().await;
    let outside = linked._root.path().join("outside.txt");
    fs::write(&outside, CONFIG_SECRET).expect("an outside file");
    std::os::unix::fs::symlink(&outside, linked.data.join("linked-secret"))
        .expect("a source symbolic link");
    let output = backup(&linked.data, &linked.snapshot);
    assert_failure(&output);
    assert_no_secret(&output);
    assert!(!linked.snapshot.exists());
    assert!(!with_suffix(&linked.snapshot, ".partial").exists());

    let nonempty = seeded_fixture().await;
    fs::create_dir(&nonempty.snapshot).expect("a non-empty snapshot");
    fs::write(nonempty.snapshot.join("keep"), "keep").expect("existing snapshot data");
    assert_failure(&backup(&nonempty.data, &nonempty.snapshot));
    assert_eq!(
        fs::read_to_string(nonempty.snapshot.join("keep")).expect("existing data"),
        "keep"
    );

    let missing = Fixture::new();
    fs::write(missing.data.join("config"), "config").expect("a data file");
    assert_failure(&backup(&missing.data, &missing.snapshot));
    assert!(!missing.snapshot.exists());

    let nested = seeded_fixture().await;
    let inside = nested.data.join("nested-snapshot");
    assert_failure(&backup(&nested.data, &inside));
    assert!(!inside.exists());

    let source_link = Fixture::new();
    let real = seeded_fixture().await;
    fs::remove_dir(&source_link.data).expect("remove the empty data directory");
    std::os::unix::fs::symlink(&real.data, &source_link.data).expect("a source root link");
    assert_failure(&backup(&source_link.data, &source_link.snapshot));
    assert!(!source_link.snapshot.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_rejects_tampered_missing_extra_traversing_and_linked_snapshot_entries() {
    let baseline = seeded_fixture().await;
    assert_success(&backup(&baseline.data, &baseline.snapshot));

    for case in [
        "tampered",
        "missing-file",
        "extra-file",
        "traversal",
        "absolute",
        "symlink",
        "missing-manifest",
        "wrong-version",
    ] {
        let root = tempfile::tempdir().expect("a case directory");
        let snapshot = root.path().join("snapshot");
        clone_directory(&baseline.snapshot, &snapshot);
        let target = root.path().join("restored");
        match case {
            "tampered" => fs::write(snapshot.join("config/secret.env"), "tampered")
                .expect("tamper with a file"),
            "missing-file" => {
                fs::remove_file(snapshot.join("config/secret.env")).expect("remove a listed file")
            }
            "extra-file" => {
                fs::write(snapshot.join("unknown.txt"), "unknown").expect("add an unlisted file")
            }
            "traversal" => change_manifest(&snapshot, |manifest| {
                manifest["files"][0]["path"] = json!("../escape.txt");
            }),
            "absolute" => change_manifest(&snapshot, |manifest| {
                manifest["files"][0]["path"] = json!("/tmp/escape.txt");
            }),
            "symlink" => {
                fs::remove_file(snapshot.join("config/secret.env")).expect("remove a file");
                let outside = root.path().join("outside.txt");
                fs::write(&outside, CONFIG_SECRET).expect("an outside file");
                std::os::unix::fs::symlink(outside, snapshot.join("config/secret.env"))
                    .expect("a snapshot symbolic link");
            }
            "missing-manifest" => {
                fs::remove_file(snapshot.join("MANIFEST.json")).expect("remove the manifest")
            }
            "wrong-version" => change_manifest(&snapshot, |manifest| {
                manifest["format"] = json!("neha-deployment-backup/999");
            }),
            _ => unreachable!(),
        }

        let output = restore(&snapshot, &target, false);
        assert_failure(&output);
        assert_no_secret(&output);
        assert!(!target.exists(), "{case} left a restore target");
        assert!(!root.path().join("escape.txt").exists(), "{case} escaped");
        assert_no_staging(root.path());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_requires_force_and_keeps_the_previous_data_beside_the_target() {
    let fixture = seeded_fixture().await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let target = fixture._root.path().join("restored");
    fs::create_dir(&target).expect("a non-empty target");
    fs::write(target.join("old.txt"), "old data").expect("old data");

    assert_failure(&restore(&fixture.snapshot, &target, false));
    assert_eq!(
        fs::read_to_string(target.join("old.txt")).expect("old data after refusal"),
        "old data"
    );
    assert_no_previous_data(fixture._root.path(), &target);

    let output = restore(&fixture.snapshot, &target, true);
    assert_success(&output);
    assert!(!target.join("old.txt").exists());
    assert!(target.join("config/secret.env").is_file());
    let previous = previous_data_directories(fixture._root.path(), &target);
    assert_eq!(previous.len(), 1);
    assert_eq!(
        fs::read_to_string(previous[0].join("old.txt")).expect("preserved old data"),
        "old data"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_restore_leaves_no_half_target_and_preserves_forced_old_data() {
    let fixture = seeded_fixture().await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let database = format!("spaces/{SPACE_ID}/db/neha.sqlite3");
    let invalid = b"this is not a sqlite database";
    fs::write(fixture.snapshot.join(&database), invalid).expect("an invalid restored database");
    change_manifest(&fixture.snapshot, |manifest| {
        let file = manifest["files"]
            .as_array_mut()
            .expect("manifest files")
            .iter_mut()
            .find(|file| file["path"] == database)
            .expect("the Space database entry");
        file["size"] = json!(invalid.len());
        file["sha256"] = json!(hex_digest(&Sha256::digest(invalid)));
    });

    let absent = fixture._root.path().join("absent");
    assert_failure(&restore(&fixture.snapshot, &absent, false));
    assert!(!absent.exists());
    assert_no_staging(fixture._root.path());

    let old = fixture._root.path().join("old");
    fs::create_dir(&old).expect("old data");
    fs::write(old.join("old.txt"), "old data").expect("old data");
    assert_failure(&restore(&fixture.snapshot, &old, true));
    assert_eq!(
        fs::read_to_string(old.join("old.txt")).expect("old data after failure"),
        "old data"
    );
    assert_no_previous_data(fixture._root.path(), &old);
    assert_no_staging(fixture._root.path());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_ignores_credential_tables_that_do_not_exist() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.data.join("host")).expect("the Host directory");
    fs::create_dir_all(fixture.data.join("spaces").join(SPACE_ID).join("db"))
        .expect("the Space database directory");
    let mut host = connect_new(&fixture.data.join("host/neha.sqlite3")).await;
    sqlx::query("CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)")
        .execute(&mut host)
        .await
        .expect("Host accounts");
    sqlx::query("INSERT INTO accounts VALUES ('account', 'owner@example.com')")
        .execute(&mut host)
        .await
        .expect("a Host account");
    host.close().await.expect("close the Host database");
    let mut space = connect_new(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("db/neha.sqlite3"),
    )
    .await;
    sqlx::query("CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL)")
        .execute(&mut space)
        .await
        .expect("Space events");
    sqlx::query("INSERT INTO events VALUES (1, 'keep')")
        .execute(&mut space)
        .await
        .expect("an event");
    space.close().await.expect("close the Space database");

    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&fixture.snapshot, &restored, false));
    let mut host = connect(&restored.join("host/neha.sqlite3")).await;
    assert_eq!(count(&mut host, "accounts").await, 1);
    host.close()
        .await
        .expect("close the restored Host database");
    let mut space = connect(
        &restored
            .join("spaces")
            .join(SPACE_ID)
            .join("db/neha.sqlite3"),
    )
    .await;
    assert_eq!(count(&mut space, "events").await, 1);
}

async fn seeded_fixture() -> Fixture {
    let fixture = Fixture::new();
    for directory in [
        fixture.data.join("host"),
        fixture.data.join("config"),
        fixture.data.join("spaces").join(SPACE_ID).join("db"),
        fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("state/workers"),
        fixture.data.join("spaces").join(SPACE_ID).join("empty"),
    ] {
        fs::create_dir_all(&directory).expect("a data directory");
        set_mode(&directory, 0o700);
    }
    set_mode(&fixture.data, 0o700);
    write_private(
        &fixture.data.join("config/secret.env"),
        CONFIG_SECRET.as_bytes(),
    );
    write_private(&fixture.data.join("runtime.sock"), b"socket");
    write_private(&fixture.data.join("server.pid"), b"1234");
    write_private(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("state/workers/worker.token"),
        WORKER_SECRET.as_bytes(),
    );

    let mut host = connect_new(&fixture.data.join("host/neha.sqlite3")).await;
    for statement in [
        "CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)",
        "CREATE TABLE spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL)",
        "INSERT INTO accounts VALUES ('host-account', 'owner@example.com')",
        "INSERT INTO spaces VALUES ('host-space', 'home')",
    ] {
        sqlx::query(statement)
            .execute(&mut host)
            .await
            .expect(statement);
    }
    for table in HOST_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {table} (id TEXT PRIMARY KEY); INSERT INTO {table} VALUES ('old')"
        )))
        .execute(&mut host)
        .await
        .expect("a Host credential table");
    }
    host.close().await.expect("close the Host database");
    set_mode(&fixture.data.join("host/neha.sqlite3"), 0o600);

    let mut space = connect_new(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("db/neha.sqlite3"),
    )
    .await;
    for statement in [
        "CREATE TABLE accounts (id TEXT PRIMARY KEY, display_name TEXT NOT NULL)",
        "CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL)",
        "INSERT INTO accounts VALUES ('space-account', 'Owner')",
        "INSERT INTO events VALUES (1, 'keep this event')",
    ] {
        sqlx::query(statement)
            .execute(&mut space)
            .await
            .expect(statement);
    }
    for table in SPACE_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {table} (id TEXT PRIMARY KEY); INSERT INTO {table} VALUES ('old')"
        )))
        .execute(&mut space)
        .await
        .expect("a Space credential table");
    }
    space.close().await.expect("close the Space database");
    set_mode(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("db/neha.sqlite3"),
        0o600,
    );
    fixture
}

fn deploy(arguments: &[&str]) -> Output {
    Command::new(BIN)
        .args(arguments)
        .env("NEHA_LOG", "warn")
        .env("NEHA_LOG_FORMAT", "json")
        .env_remove("NEHA_TARGET")
        .output()
        .expect("the CLI runs")
}

fn backup(data: &Path, snapshot: &Path) -> Output {
    deploy(&[
        "deployment",
        "backup",
        "--data",
        path(data),
        "--to",
        path(snapshot),
    ])
}

fn restore(snapshot: &Path, data: &Path, force: bool) -> Output {
    let mut arguments = vec![
        "deployment",
        "restore",
        "--from",
        path(snapshot),
        "--data",
        path(data),
    ];
    if force {
        arguments.push("--force");
    }
    deploy(&arguments)
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_failure(output: &Output) {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).is_empty(),
        "a failed command explains its refusal"
    );
}

fn assert_no_secret(output: &Output) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!text.contains(CONFIG_SECRET));
    assert!(!text.contains(WORKER_SECRET));
}

async fn connect_new(path: &Path) -> SqliteConnection {
    fs::create_dir_all(path.parent().expect("a database parent")).expect("the database directory");
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true),
    )
    .await
    .expect("open a test database")
}

async fn connect(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false),
    )
    .await
    .expect("open a restored database")
}

async fn count(connection: &mut SqliteConnection, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(connection)
        .await
        .unwrap_or_else(|error| panic!("cannot count {table}: {error}"))
}

fn write_private(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write a private file");
    set_mode(path, 0o600);
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).expect("set test permissions");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path)
        .expect("metadata for a permission assertion")
        .permissions()
        .mode()
        & 0o777
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn path(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 test path")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().expect("a file name").to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn change_manifest(snapshot: &Path, change: impl FnOnce(&mut Value)) {
    let path = snapshot.join("MANIFEST.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).expect("read the manifest"))
        .expect("parse the manifest");
    change(&mut manifest);
    fs::write(
        path,
        serde_json::to_vec_pretty(&manifest).expect("encode the manifest"),
    )
    .expect("write the manifest");
}

fn clone_directory(source: &Path, destination: &Path) {
    fs::create_dir(destination).expect("create a cloned directory");
    for entry in fs::read_dir(source).expect("read a cloned directory") {
        let entry = entry.expect("a cloned entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("a cloned file type").is_dir() {
            clone_directory(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy a cloned file");
        }
    }
    set_mode(destination, mode(source));
}

fn assert_no_staging(parent: &Path) {
    for entry in fs::read_dir(parent).expect("read the staging parent") {
        let name = entry
            .expect("a staging entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(!name.starts_with(".neha-restore-"), "leaked staging {name}");
    }
}

fn previous_data_directories(parent: &Path, target: &Path) -> Vec<PathBuf> {
    let prefix = format!(
        "{}.before-restore-",
        target.file_name().expect("a target name").to_string_lossy()
    );
    fs::read_dir(parent)
        .expect("read the previous-data parent")
        .map(|entry| entry.expect("a previous-data entry").path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with(&prefix))
                .unwrap_or(false)
        })
        .collect()
}

fn assert_no_previous_data(parent: &Path, target: &Path) {
    assert!(previous_data_directories(parent, target).is_empty());
}
