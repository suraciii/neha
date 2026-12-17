//! Offline deployment backup and restore through the real CLI.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use reqwest::header::{COOKIE, HOST, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const SPACE_ID: &str = "11111111-1111-4111-8111-111111111111";
const CONFIG_SECRET: &str = "config-secret-that-must-not-be-printed";
const WORKER_SECRET: &str = "worker-secret-that-must-not-be-printed";
const HOST_TABLES: [&str; 8] = [
    "host_sessions",
    "space_sessions",
    "handoffs",
    "operator_tokens",
    "email_codes",
    "account_invitations",
    "space_invitations",
    "host_device_logins",
];
const SPACE_TABLES: [&str; 3] = ["computer_tokens", "computer_codes", "computer_tickets"];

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
    // A stray temporary hard link beside a skipped device-owned key must not
    // block backup from skipping `host/relay.key`.
    fs::hard_link(
        fixture.data.join("host/relay.key"),
        fixture._root.path().join("relay.key.link"),
    )
    .expect("a hard link to the skipped relay key");
    set_mode(&fixture.data, 0o755);
    fs::create_dir(&fixture.snapshot).expect("an empty snapshot target");
    set_mode(&fixture.snapshot, 0o500);

    let backup = backup(&fixture.data, &fixture.snapshot);
    assert_success(&backup);
    assert_no_secret(&backup);

    let manifest_bytes = fs::read(fixture.snapshot.join("MANIFEST.json")).expect("the manifest");
    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest JSON");
    assert_eq!(manifest["format"], "neha-deployment-backup/1");
    assert_eq!(manifest["source"], path(&fixture.data));
    assert_eq!(manifest["neha_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        manifest["host_schema_version"],
        neha_host::HOST_SCHEMA_VERSION
    );
    assert_eq!(manifest["space_schema_version"], neha_space::SCHEMA_VERSION);
    assert_eq!(manifest["space_count"], 1);
    assert_eq!(
        manifest["skipped"],
        json!([
            "host/relay-token",
            "host/relay.key",
            "service.pid",
            "service.sock"
        ])
    );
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
        "scripts/run.sh",
        "host/host.db",
        "runtime.sock/keep.txt",
        "server.pid/keep.txt",
        "service.sock",
        "service.pid",
    ] {
        if required == "service.sock" || required == "service.pid" {
            assert!(!listed.contains_key(required));
            assert!(!fixture.snapshot.join(required).exists());
        } else {
            assert!(listed.contains_key(required));
        }
    }
    assert!(!listed.contains_key("host/relay.key"));
    assert!(!fixture.snapshot.join("host/relay.key").exists());
    assert!(!listed.contains_key("host/relay-token"));
    assert!(!fixture.snapshot.join("host/relay-token").exists());
    assert_eq!(listed["scripts/run.sh"]["mode"], 0o755);
    assert_eq!(listed["config/secret.env"]["mode"], 0o600);
    assert!(listed.contains_key(&format!("spaces/{SPACE_ID}/db/neha.sqlite3")));
    assert!(listed.contains_key(&format!(
        "spaces/{SPACE_ID}/state/workers/33333333-3333-7333-8333-333333333333.token"
    )));
    assert_eq!(mode(&fixture.snapshot), 0o700);
    assert_eq!(mode(&fixture.snapshot.join("MANIFEST.json")), 0o600);
    assert_eq!(mode(&fixture.snapshot.join("config/secret.env")), 0o600);
    assert_eq!(mode(&fixture.snapshot.join("scripts/run.sh")), 0o600);
    let verified = deploy(&["deployment", "verify", "--from", path(&fixture.snapshot)]);
    assert_success(&verified);
    assert_no_secret(&verified);
    assert!(String::from_utf8_lossy(&verified.stdout).contains("Snapshot verified"));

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
    assert!(stdout.contains("docs/container.md#clean-up-orphan-workers"));
    assert!(stdout.contains("owned by the user running this command"));
    assert!(stdout.contains("Local Computer must pair again"));
    assert!(stdout.contains("UID 10001"));

    assert_eq!(
        fs::read_to_string(restored.join("config/secret.env")).expect("restored config"),
        CONFIG_SECRET
    );
    assert!(!restored.join("service.sock").exists());
    assert!(!restored.join("service.pid").exists());
    assert!(!restored.join("host/relay.key").exists());
    assert!(!restored.join("host/relay-token").exists());
    assert_eq!(
        fs::read_to_string(restored.join("runtime.sock/keep.txt")).expect("socket directory data"),
        "socket directory"
    );
    assert_eq!(
        fs::read_to_string(restored.join("server.pid/keep.txt")).expect("pid directory data"),
        "pid directory"
    );
    assert_eq!(mode(&restored.join("scripts/run.sh")), 0o755);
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
            .join("state/workers/33333333-3333-7333-8333-333333333333.token")
            .exists()
    );

    let mut host = connect(&restored.join("host/host.db")).await;
    for table in HOST_TABLES {
        assert_eq!(count(&mut host, table).await, 0, "Host {table}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT email FROM host_accounts WHERE id = 'host-account'"
        )
        .fetch_one(&mut host)
        .await
        .expect("the Host account"),
        "owner@example.com"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT address FROM host_spaces WHERE id = 'host-space'")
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
        count(&mut space, "space_secrets").await,
        0,
        "restored Worker secrets are cleared"
    );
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
    assert_eq!(mode(&restored.join("host/host.db")), 0o600);
    assert_eq!(mode(&restored.join("config/secret.env")), 0o600);
    assert_eq!(mode(&space_database), 0o600);
    assert_eq!(
        mode(&restored.join("spaces").join(SPACE_ID).join("empty")),
        0o700
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_uses_snapshot_modes_when_an_old_manifest_omits_them() {
    let fixture = seeded_fixture().await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let legacy = fixture._root.path().join("legacy-snapshot");
    clone_directory(&fixture.snapshot, &legacy);
    change_manifest(&legacy, |manifest| {
        let file = manifest["files"]
            .as_array_mut()
            .expect("manifest files")
            .iter_mut()
            .find(|file| file["path"] == "scripts/run.sh")
            .expect("the executable entry");
        file.as_object_mut().expect("a file entry").remove("mode");
    });
    set_mode(&legacy.join("scripts/run.sh"), 0o711);
    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&legacy, &restored, false));
    assert_eq!(mode(&restored.join("scripts/run.sh")), 0o711);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_handles_sqlite_wal_sidecars_without_restoring_stale_credentials() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.data.join("host")).expect("the Host directory");
    let mut host = connect_new(&fixture.data.join("host/host.db")).await;
    sqlx::query_scalar::<_, String>("PRAGMA journal_mode=WAL")
        .fetch_one(&mut host)
        .await
        .expect("WAL mode");
    for statement in [
        "CREATE TABLE host_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)",
        "CREATE TABLE host_sessions (id TEXT PRIMARY KEY)",
        "INSERT INTO host_accounts VALUES ('account', 'owner@example.com')",
        "INSERT INTO host_sessions VALUES ('stale-session')",
    ] {
        sqlx::query(statement)
            .execute(&mut host)
            .await
            .expect(statement);
    }

    assert_success(&backup(&fixture.data, &fixture.snapshot));
    assert!(fixture.snapshot.join("host/host.db-wal").exists());
    host.close().await.expect("close the source database");

    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&fixture.snapshot, &restored, false));
    let mut host = connect(&restored.join("host/host.db")).await;
    assert_eq!(count(&mut host, "host_sessions").await, 0);
    assert_eq!(count(&mut host, "host_accounts").await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_migrates_a_legacy_space_database_and_rejects_its_old_token() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.data.join("host")).expect("the Host directory");
    let mut host = connect_new(&fixture.data.join("host/host.db")).await;
    sqlx::query("CREATE TABLE host_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)")
        .execute(&mut host)
        .await
        .expect("Host accounts");
    host.close().await.expect("close the Host database");

    let legacy = fixture
        .data
        .join("spaces")
        .join(SPACE_ID)
        .join("db/neha-1.sqlite3");
    create_legacy_space_database(&legacy, "legacy-token").await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));

    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&fixture.snapshot, &restored, false));
    let space = restored.join("spaces").join(SPACE_ID);
    assert!(!space.join("db/neha-1.sqlite3").exists());
    assert!(space.join("db/neha.sqlite3").is_file());
    assert_eq!(mode(&space.join("db/neha.sqlite3")), 0o600);
    let mut database = connect(&space.join("db/neha.sqlite3")).await;
    for retired in ["tokens", "sessions"] {
        let present: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(retired)
                .fetch_optional(&mut database)
                .await
                .expect("check retired legacy table");
        assert!(
            present.is_none(),
            "schema 39 restore migration must drop retired {retired} table"
        );
    }
    assert_eq!(count(&mut database, "accounts").await, 1);
    database.close().await.expect("close the migrated database");

    // Legacy Space tokens and sessions are dropped during v1 -> v39 migration;
    // the assertions above prove neither table survives the restore.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_multi_space_deployment_round_trip_rejects_the_old_cookie() {
    let root = tempfile::tempdir().expect("a deployment directory");
    let data = root.path().join("data");
    let snapshot = root.path().join("snapshot");
    let restored = root.path().join("restored");
    let mut first = RunningDeployment::start(&data);
    let operator_token =
        fs::read_to_string(data.join("host/operator-token")).expect("the one-time Operator token");
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("an HTTP client");
    let mut setup = None;
    for _ in 0..200 {
        match client
            .post(format!("{}/api/host/setup", first.base))
            .header(ORIGIN, "http://localhost")
            .header(HOST, "localhost")
            .json(&json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }))
            .send()
            .await
        {
            Ok(response) => {
                setup = Some(response);
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    }
    let setup = setup.expect("the deployment accepts setup");
    assert!(setup.status().is_success(), "setup: {}", setup.status());
    let old_cookie = response_cookie(&setup);
    let created = client
        .post(format!("{}/api/host/spaces", first.base))
        .header(ORIGIN, "http://localhost")
        .header(HOST, "localhost")
        .header(COOKIE, &old_cookie)
        .json(&json!({ "name": "Home", "address": "home" }))
        .send()
        .await
        .expect("create a real Space");
    assert!(
        created.status().is_success(),
        "create: {}",
        created.status()
    );
    let running = backup_with_runtime(&data, &snapshot, false);
    assert_failure(&running);
    assert!(
        String::from_utf8_lossy(&running.stderr).contains("is running"),
        "{}",
        String::from_utf8_lossy(&running.stderr)
    );
    first.stop();

    assert_success(&backup_with_runtime(&data, &snapshot, false));
    let verified = deploy(&["deployment", "verify", "--from", path(&snapshot)]);
    assert_success(&verified);
    assert_success(&restore(&snapshot, &restored, false));

    let mut second = RunningDeployment::start(&restored);
    let mut old = None;
    for _ in 0..200 {
        match client
            .get(format!("{}/api/host/me", second.base))
            .header(HOST, "localhost")
            .header(COOKIE, &old_cookie)
            .send()
            .await
        {
            Ok(response) => {
                old = Some(response);
                break;
            }
            Err(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    let old = old.expect("the restarted deployment accepts a request");
    assert_eq!(old.status(), reqwest::StatusCode::UNAUTHORIZED);

    let login = client
        .post(format!("{}/api/host/login", second.base))
        .header(ORIGIN, "http://localhost")
        .header(HOST, "localhost")
        .json(&json!({
            "email": "owner@example.com",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .expect("sign in after restore");
    assert!(login.status().is_success(), "login: {}", login.status());
    let new_cookie = response_cookie(&login);
    let me = client
        .get(format!("{}/api/host/me", second.base))
        .header(HOST, "localhost")
        .header(COOKIE, new_cookie)
        .send()
        .await
        .expect("read the restored Account");
    assert!(me.status().is_success(), "me: {}", me.status());
    second.stop();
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

    let hardlinked = seeded_fixture().await;
    fs::hard_link(
        hardlinked.data.join("config/secret.env"),
        hardlinked.data.join("hard-linked-secret"),
    )
    .expect("a source hard link");
    let output = backup(&hardlinked.data, &hardlinked.snapshot);
    assert_failure(&output);
    assert_no_secret(&output);
    assert!(!hardlinked.snapshot.exists());
    assert!(!with_suffix(&hardlinked.snapshot, ".partial").exists());

    let running = seeded_fixture().await;
    let output = backup_with_runtime(&running.data, &running.snapshot, false);
    assert_failure(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("--allow-running"));
    assert!(!running.snapshot.exists());
    assert_success(&backup(&running.data, &running.snapshot));

    let socket = seeded_fixture().await;
    let _listener = UnixListener::bind(socket.data.join("live.sock")).expect("a live Unix socket");
    let output = backup_with_runtime(&socket.data, &socket.snapshot, false);
    assert_failure(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("--allow-running"));
    assert_success(&backup(&socket.data, &socket.snapshot));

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
        "hardlink",
        "missing-manifest",
        "wrong-version",
        "unsafe-mode",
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
            "hardlink" => {
                fs::remove_file(snapshot.join("config/secret.env")).expect("remove a file");
                let outside = root.path().join("outside.txt");
                fs::write(&outside, CONFIG_SECRET).expect("an outside file");
                fs::hard_link(&outside, snapshot.join("config/secret.env"))
                    .expect("a snapshot hard link");
            }
            "missing-manifest" => {
                fs::remove_file(snapshot.join("MANIFEST.json")).expect("remove the manifest")
            }
            "wrong-version" => change_manifest(&snapshot, |manifest| {
                manifest["format"] = json!("neha-deployment-backup/999");
            }),
            "unsafe-mode" => change_manifest(&snapshot, |manifest| {
                manifest["files"][0]["mode"] = json!(0o4755);
            }),
            _ => unreachable!(),
        }

        let output = restore(&snapshot, &target, false);
        assert_failure(&output);
        assert_no_secret(&output);
        let verified = deploy(&["deployment", "verify", "--from", path(&snapshot)]);
        assert_failure(&verified);
        assert_no_secret(&verified);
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
    fs::create_dir(target.join("host")).expect("the target host directory");
    write_private(&target.join("host/relay.key"), b"device-kept-relay-key");
    write_private(&target.join("host/relay-token"), b"device-kept-relay-token");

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
    assert_eq!(
        fs::read(target.join("host/relay.key")).expect("the existing relay key survives"),
        b"device-kept-relay-key"
    );
    assert_eq!(mode(&target.join("host/relay.key")), 0o600);
    assert_eq!(
        fs::read(target.join("host/relay-token")).expect("the existing relay token survives"),
        b"device-kept-relay-token"
    );
    assert_eq!(mode(&target.join("host/relay-token")), 0o600);
    let previous = previous_data_directories(fixture._root.path(), &target);
    assert_eq!(previous.len(), 1);
    assert_eq!(
        fs::read_to_string(previous[0].join("old.txt")).expect("preserved old data"),
        "old data"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_strips_snapshot_device_files_unless_the_target_has_its_own() {
    let fixture = seeded_fixture().await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));
    inject_snapshot_device_files(
        &fixture.snapshot,
        b"snapshot-relay-key",
        b"snapshot-relay-token",
    );

    // A snapshot from an older backup may still carry the two device-owned
    // files; restoring one must never adopt another computer's identity or
    // invite token when the target has none.
    let fresh = fixture._root.path().join("fresh");
    assert_success(&restore(&fixture.snapshot, &fresh, false));
    assert!(!fresh.join("host/relay.key").exists());
    assert!(!fresh.join("host/relay-token").exists());

    // A forced restore keeps the target's own key and token, not the snapshot's.
    let target = fixture._root.path().join("existing");
    fs::create_dir(&target).expect("a non-empty target");
    fs::write(target.join("old.txt"), "old data").expect("old data");
    fs::create_dir(target.join("host")).expect("the target host directory");
    write_private(&target.join("host/relay.key"), b"target-relay-key");
    write_private(&target.join("host/relay-token"), b"target-relay-token");
    assert_success(&restore(&fixture.snapshot, &target, true));
    assert_eq!(
        fs::read(target.join("host/relay.key")).expect("the target relay key survives"),
        b"target-relay-key"
    );
    assert_eq!(
        fs::read(target.join("host/relay-token")).expect("the target relay token survives"),
        b"target-relay-token"
    );
    assert_eq!(mode(&target.join("host/relay.key")), 0o600);
    assert_eq!(mode(&target.join("host/relay-token")), 0o600);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_refuses_a_symlinked_existing_host_directory() {
    let fixture = seeded_fixture().await;
    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let outside = fixture._root.path().join("outside");
    fs::create_dir(&outside).expect("an outside host directory");
    write_private(&outside.join("relay.key"), b"outside-relay-key");
    write_private(&outside.join("relay-token"), b"outside-relay-token");
    let target = fixture._root.path().join("target");
    fs::create_dir(&target).expect("a non-empty target");
    std::os::unix::fs::symlink(&outside, target.join("host"))
        .expect("a symlinked target host directory");

    let output = restore(&fixture.snapshot, &target, true);
    assert_failure(&output);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("symbolic link"),
        "the symlinked host directory is named: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read(outside.join("relay.key")).expect("the outside key is untouched"),
        b"outside-relay-key"
    );
    assert_no_staging(fixture._root.path());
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
    let mut host = connect_new(&fixture.data.join("host/host.db")).await;
    sqlx::query("CREATE TABLE host_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)")
        .execute(&mut host)
        .await
        .expect("Host accounts");
    sqlx::query("INSERT INTO host_accounts VALUES ('account', 'owner@example.com')")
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
    sqlx::query("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .execute(&mut space)
        .await
        .expect("Space metadata");
    sqlx::query("CREATE TABLE space_secrets (name TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, updated_at INTEGER NOT NULL)")
        .execute(&mut space)
        .await
        .expect("Space auxiliary secrets");
    sqlx::query("CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL)")
        .execute(&mut space)
        .await
        .expect("Space events");
    sqlx::query("INSERT INTO events VALUES (1, 'keep')")
        .execute(&mut space)
        .await
        .expect("an event");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {}",
        neha_space::SCHEMA_VERSION
    )))
    .execute(&mut space)
    .await
    .expect("the current schema version");
    space.close().await.expect("close the Space database");

    assert_success(&backup(&fixture.data, &fixture.snapshot));
    let restored = fixture._root.path().join("restored");
    assert_success(&restore(&fixture.snapshot, &restored, false));
    let mut host = connect(&restored.join("host/host.db")).await;
    assert_eq!(count(&mut host, "host_accounts").await, 1);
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
        fixture.data.join("scripts"),
        fixture.data.join("runtime.sock"),
        fixture.data.join("server.pid"),
        fixture.data.join("spaces").join(SPACE_ID).join("db"),
        fixture.data.join("spaces").join(SPACE_ID).join("secrets"),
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
    write_private(
        &fixture.data.join("scripts/run.sh"),
        b"#!/bin/sh\necho ok\n",
    );
    set_mode(&fixture.data.join("scripts/run.sh"), 0o755);
    write_private(&fixture.data.join("host/relay.key"), b"device-relay-key");
    write_private(
        &fixture.data.join("host/relay-token"),
        b"device-relay-token",
    );
    write_private(&fixture.data.join("service.sock"), b"socket");
    write_private(&fixture.data.join("service.pid"), b"1234");
    write_private(
        &fixture.data.join("runtime.sock/keep.txt"),
        b"socket directory",
    );
    write_private(&fixture.data.join("server.pid/keep.txt"), b"pid directory");
    write_private(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("secrets/master.key"),
        &[7_u8; 32],
    );
    write_private(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("state/workers/33333333-3333-7333-8333-333333333333.token"),
        WORKER_SECRET.as_bytes(),
    );

    let mut host = connect_new(&fixture.data.join("host/host.db")).await;
    for statement in [
        "CREATE TABLE host_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL)",
        "CREATE TABLE host_spaces (id TEXT PRIMARY KEY, address TEXT NOT NULL)",
        "INSERT INTO host_accounts VALUES ('host-account', 'owner@example.com')",
        "INSERT INTO host_spaces VALUES ('host-space', 'home')",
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
    set_mode(&fixture.data.join("host/host.db"), 0o600);

    let mut space = connect_new(
        &fixture
            .data
            .join("spaces")
            .join(SPACE_ID)
            .join("db/neha.sqlite3"),
    )
    .await;
    for statement in [
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        "CREATE TABLE space_secrets (name TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, updated_at INTEGER NOT NULL)",
        "CREATE TABLE push_subscriptions (endpoint TEXT PRIMARY KEY, account_id TEXT NOT NULL, session_id TEXT, p256dh TEXT NOT NULL, auth TEXT NOT NULL, created_at INTEGER NOT NULL)",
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
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {}",
        neha_space::SCHEMA_VERSION
    )))
    .execute(&mut space)
    .await
    .expect("the current schema version");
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

async fn create_legacy_space_database(path: &Path, token: &str) {
    fs::create_dir_all(path.parent().expect("a database parent")).expect("the database directory");
    let mut connection = connect_new(path).await;
    for statement in [
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        "INSERT INTO meta (key, value) VALUES ('last_seq', '0')",
        "CREATE TABLE events (seq INTEGER PRIMARY KEY, kind TEXT NOT NULL, class TEXT NOT NULL, version INTEGER NOT NULL, at INTEGER NOT NULL, author TEXT NOT NULL, acting TEXT, command TEXT, data TEXT NOT NULL)",
        "CREATE INDEX events_command ON events(command)",
        "CREATE TABLE commands (command_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, first_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL, result TEXT)",
        "CREATE TABLE accounts (id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, is_admin INTEGER NOT NULL, created_at INTEGER NOT NULL)",
        "CREATE TABLE tokens (token_hash BLOB PRIMARY KEY, account_id TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "PRAGMA user_version = 1",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .expect(statement);
    }
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('22222222-2222-4222-8222-222222222222', 'Legacy Owner', 'unused', 1, 0)",
    )
    .execute(&mut connection)
    .await
    .expect("a legacy account");
    sqlx::query("INSERT INTO tokens (token_hash, account_id, created_at) VALUES (?, ?, ?)")
        .bind(Sha256::digest(token.as_bytes()).as_slice())
        .bind("22222222-2222-4222-8222-222222222222")
        .bind(neha::time::Timestamp::now().as_microseconds())
        .execute(&mut connection)
        .await
        .expect("a legacy token");
    connection.close().await.expect("close the legacy database");
    set_mode(path, 0o600);
}

struct RunningDeployment {
    child: Child,
    base: String,
}

impl RunningDeployment {
    fn start(root: &Path) -> Self {
        let child = Command::new(BIN)
            .args(["serve", "--multi-space", "--port", "0"])
            .env("NEHA_HOME", root)
            .env("NEHA_DOMAIN", "localhost")
            .env("NEHA_PUBLIC_URL", "http://localhost")
            .env("NEHA_LOG", "off")
            .env_remove("NEHA_MASTER_KEY")
            .env_remove("NEHA_UI_DIR")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start a real multi-Space deployment");
        let mut deployment = Self {
            child,
            base: String::new(),
        };
        let stdout = deployment.child.stdout.take().expect("the service stdout");
        let mut line = String::new();
        let mut reader = BufReader::new(stdout);
        loop {
            line.clear();
            let read = reader
                .read_line(&mut line)
                .expect("read the service readiness line");
            if read == 0 {
                let status = deployment.child.wait().expect("the failed service exits");
                panic!("the multi-Space deployment exited before readiness: {status}");
            }
            if line.starts_with("Neha is listening on http://") {
                break;
            }
        }
        deployment.base = line
            .split_whitespace()
            .last()
            .expect("the listening address")
            .to_owned();
        // The service prints a second startup line after the address. Keep
        // draining stdout: dropping the pipe here would turn that write into a
        // broken-pipe panic, and a future log line could fill the pipe and stop
        // the service from accepting requests.
        std::thread::spawn(move || {
            let mut reader = reader;
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        deployment
    }

    fn stop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let status = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status()
                .expect("signal the deployment");
            assert!(status.success(), "the deployment accepts SIGTERM");
        }
        self.child.wait().expect("the deployment stops");
    }
}

impl Drop for RunningDeployment {
    fn drop(&mut self) {
        self.stop();
    }
}

fn response_cookie(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(SET_COOKIE)
        .expect("a session cookie")
        .to_str()
        .expect("a printable session cookie")
        .split(';')
        .next()
        .expect("the cookie pair")
        .to_owned()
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
    backup_with_runtime(data, snapshot, true)
}

fn backup_with_runtime(data: &Path, snapshot: &Path, allow_running: bool) -> Output {
    let mut arguments = vec![
        "deployment",
        "backup",
        "--data",
        path(data),
        "--to",
        path(snapshot),
    ];
    if allow_running {
        arguments.push("--allow-running");
    }
    deploy(&arguments)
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

fn inject_snapshot_device_files(snapshot: &Path, key: &[u8], token: &[u8]) {
    write_private(&snapshot.join("host/relay.key"), key);
    write_private(&snapshot.join("host/relay-token"), token);
    change_manifest(snapshot, |manifest| {
        let skipped = manifest["skipped"]
            .as_array_mut()
            .expect("manifest skipped files");
        skipped.retain(|path| {
            path.as_str()
                .is_some_and(|path| path != "host/relay.key" && path != "host/relay-token")
        });
        let files = manifest["files"].as_array_mut().expect("manifest files");
        for (path, bytes) in [("host/relay.key", key), ("host/relay-token", token)] {
            files.push(json!({
                "path": path,
                "size": bytes.len(),
                "sha256": hex_digest(&Sha256::digest(bytes)),
                "mode": 0o600,
            }));
        }
    });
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

/// A deployment this test starts on its own home and stops before recovery.
struct DeploymentServer {
    child: Child,
    _lines: mpsc::Receiver<String>,
    url: String,
}

impl DeploymentServer {
    /// Starts `neha serve`, waits for its address and, on a fresh home, its
    /// one-time Setup link. A restarted home may race the previous process for
    /// its port, so a start that dies before printing is retried.
    async fn start(home: &Path, port: u16) -> (Self, Option<String>) {
        let mut failures = Vec::new();
        for attempt in 1..=3 {
            match Self::try_start(home, port).await {
                Ok(started) => return started,
                Err(error) => {
                    failures.push(format!("start {attempt}: {error}"));
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        }
        panic!(
            "neha serve did not start after 3 attempts:\n{}",
            failures.join("\n")
        );
    }

    async fn try_start(home: &Path, port: u16) -> Result<(Self, Option<String>), String> {
        let mut child = Command::new(BIN)
            .args(["serve", "--port", &port.to_string()])
            .env("NEHA_HOME", home)
            .env("XDG_CONFIG_HOME", home.join("xdg"))
            .env("NEHA_LOG", "warn")
            .env_remove("NEHA_TARGET")
            .env_remove("NEHA_DATABASE_URL")
            .env_remove("NEHA_WORKER_SUPERVISOR_URL")
            .env_remove("NEHA_WORKER_SUPERVISOR_TOKEN")
            .env_remove("NEHA_WORKER_ALWAYS_ON")
            .env_remove("NEHA_WORKER_IDLE_SECONDS")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot run neha serve: {error}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "neha serve has no stdout".to_owned())?;
        let (lines, received) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        let errors = Arc::new(Mutex::new(Vec::new()));
        if let Some(stderr) = child.stderr.take() {
            let errors = Arc::clone(&errors);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    eprintln!("[neha serve] {line}");
                    if let Ok(mut known) = errors.lock() {
                        known.push(line);
                    }
                }
            });
        }
        let stderr = || {
            errors
                .lock()
                .map(|lines| lines.join("\n"))
                .unwrap_or_default()
        };
        let refuse = |child: &mut Child, reason: String| {
            let _ = child.kill();
            let _ = child.wait();
            format!("{reason}\n{}", stderr())
        };

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut url = None;
        let mut setup = None;
        while url.is_none() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = match received.recv_timeout(remaining) {
                Ok(line) => line,
                Err(error) => {
                    return Err(refuse(
                        &mut child,
                        format!("neha serve did not print its address: {error}"),
                    ));
                }
            };
            if let Some(address) = line.strip_prefix("Neha is listening on ") {
                url = Some(address.to_owned());
            }
            if let Some(link) = line.strip_prefix("Setup: ") {
                setup = Some(link.to_owned());
            }
        }
        // A deployment that already has its Operator prints no Setup link.
        while setup.is_none() {
            match received.recv_timeout(Duration::from_millis(400)) {
                Ok(line) => {
                    if let Some(link) = line.strip_prefix("Setup: ") {
                        setup = Some(link.to_owned());
                    }
                }
                Err(_) => break,
            }
        }
        let Some(url) = url else {
            return Err(refuse(
                &mut child,
                "neha serve printed no address".to_owned(),
            ));
        };
        let client = reqwest::Client::new();
        let mut healthy = false;
        for _ in 0..100 {
            if client
                .get(format!("{url}/healthz"))
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                healthy = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !healthy {
            return Err(refuse(
                &mut child,
                format!("neha serve did not answer /healthz on {url}"),
            ));
        }
        Ok((
            Self {
                child,
                _lines: received,
                url,
            },
            setup,
        ))
    }

    /// Stops the server and returns the port it used.
    fn stop(mut self) -> u16 {
        let port = url_port(&self.url);
        let _ = self.child.kill();
        let _ = self.child.wait();
        port
    }
}

impl Drop for DeploymentServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn url_port(url: &str) -> u16 {
    url.rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("the server URL has no port: {url}"))
}

fn cli_as(home: &Path, credential: &Path, password: &str, arguments: &[&str]) -> Output {
    Command::new(BIN)
        .args(arguments)
        .env("NEHA_HOME", home)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PASSWORD", password)
        .env("NEHA_LOG", "warn")
        .env("NEHA_LOG_FORMAT", "json")
        .env_remove("NEHA_TARGET")
        .env_remove("NEHA_DATABASE_URL")
        .output()
        .expect("the CLI runs")
}

fn deployment_command(home: &Path, arguments: &[&str], input: Option<&str>) -> Output {
    let mut command = Command::new(BIN);
    command
        .args(arguments)
        .env("NEHA_HOME", home)
        .env("NEHA_LOG", "warn")
        .env("NEHA_LOG_FORMAT", "json")
        .env_remove("NEHA_TARGET")
        .env_remove("NEHA_DATABASE_URL")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("the CLI runs");
    if let Some(input) = input {
        child
            .stdin
            .take()
            .expect("the child stdin")
            .write_all(input.as_bytes())
            .expect("the password input");
    }
    child.wait_with_output().expect("the CLI finishes")
}

fn reset_password(home: &Path, account: &str, password: &str) -> Output {
    deployment_command(
        home,
        &[
            "deployment",
            "reset-password",
            "--account",
            account,
            "--data",
            path(home),
            "--password-stdin",
        ],
        Some(&format!("{password}\n")),
    )
}

fn reset_authenticator(home: &Path, account: &str) -> Output {
    deployment_command(
        home,
        &[
            "deployment",
            "reset-authenticator",
            "--account",
            account,
            "--data",
            path(home),
        ],
        None,
    )
}

async fn scalar(home: &Path, query: &'static str) -> i64 {
    let mut database = connect(&home.join("host/host.db")).await;
    let value: i64 = sqlx::query_scalar(query)
        .fetch_one(&mut database)
        .await
        .expect(query);
    database.close().await.expect("close the Host database");
    value
}

async fn authenticator_count(home: &Path, account: &str) -> i64 {
    let mut database = connect(&home.join("host/host.db")).await;
    let value: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM host_authenticators WHERE account_id = ?")
            .bind(account)
            .fetch_one(&mut database)
            .await
            .expect("the Authenticator count");
    database.close().await.expect("close the Host database");
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_password_and_authenticator_recovery_revoke_the_old_credentials() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("the deployment root");
    let credential = root.path().join("credential.json");
    let second = root.path().join("second.json");

    let (server, setup) = DeploymentServer::start(&home, 0).await;
    let setup = setup.expect("a fresh deployment prints its Setup link");
    let saved = cli_as(
        &home,
        &credential,
        "correct horse battery",
        &["join", &setup, "--name", "Ada"],
    );
    assert_success(&saved);
    let url = serde_json::from_slice::<Value>(
        &fs::read(&credential).expect("the saved deployment credential"),
    )
    .expect("credential JSON")["url"]
        .as_str()
        .expect("the deployment URL")
        .to_owned();
    assert_success(&cli_as(
        &home,
        &second,
        "correct horse battery",
        &["login", "--url", &url, "--name", "Ada"],
    ));
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM host_sessions").await, 2);

    // A running deployment is never recovered in place: its Space holds the
    // home lock until it stops.
    let refused = reset_password(&home, "Ada", "a replacement password");
    assert_failure(&refused);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("running"),
        "a running deployment explains its refusal: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let port = server.stop();

    // Seed an Authenticator and a pending handoff that only the recovery
    // transactions clear. They stand in for credentials issued before the
    // backup of a stopped deployment.
    let account_id: String = {
        let mut database = connect(&home.join("host/host.db")).await;
        let id: String = sqlx::query_scalar(
            "SELECT id FROM host_accounts WHERE username = 'ada' AND status = 'active'",
        )
        .fetch_one(&mut database)
        .await
        .expect("the Local Account");
        let session_id: String = sqlx::query_scalar("SELECT id FROM host_sessions LIMIT 1")
            .fetch_one(&mut database)
            .await
            .expect("a Host Session");
        let space_id: String = sqlx::query_scalar("SELECT id FROM host_spaces LIMIT 1")
            .fetch_one(&mut database)
            .await
            .expect("the default Space");
        sqlx::query(
            "INSERT INTO host_authenticators (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES (?, ?, 1, NULL, 0)",
        )
        .bind(&id)
        .bind(vec![1_u8; 16])
        .execute(&mut database)
        .await
        .expect("the seeded Authenticator");
        sqlx::query(
            "INSERT INTO handoffs (code_hash, space_id, account_id, host_session_id, created_at, expires_at) \
             VALUES (?, ?, ?, ?, 0, 0)",
        )
        .bind(vec![9_u8; 32])
        .bind(&space_id)
        .bind(&id)
        .bind(&session_id)
        .execute(&mut database)
        .await
        .expect("the seeded handoff");
        sqlx::query(
            "INSERT INTO space_sessions \
             (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen) \
             VALUES ('44444444-4444-7444-8444-444444444444', ?, ?, ?, ?, 0, 0)",
        )
        .bind(vec![11_u8; 32])
        .bind(&space_id)
        .bind(&id)
        .bind(&session_id)
        .execute(&mut database)
        .await
        .expect("the seeded Space credential");
        database.close().await.expect("close the Host database");
        id
    };

    // A refused recovery leaves every credential in place.
    let unknown = reset_password(&home, "nobody", "a replacement password");
    assert_failure(&unknown);
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("no Account matches"),
        "an unknown Account is reported: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    let short = reset_password(&home, "Ada", "short");
    assert_failure(&short);
    assert!(
        String::from_utf8_lossy(&short.stderr).contains("at least 8"),
        "a short password is refused: {}",
        String::from_utf8_lossy(&short.stderr)
    );
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM host_sessions").await, 2);
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM handoffs").await, 1);

    let recovered = reset_password(&home, "Ada", "a replacement password");
    assert_success(&recovered);
    let stdout = String::from_utf8_lossy(&recovered.stdout).into_owned();
    assert!(stdout.contains("Reset the password for ada."), "{stdout}");
    assert!(stdout.contains("Revoked 2 Host Session(s)"), "{stdout}");
    assert!(stdout.contains("1 Space credential(s)"), "{stdout}");
    assert!(stdout.contains("1 pending handoff"), "{stdout}");
    assert!(stdout.contains("Start the deployment again"), "{stdout}");
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM host_sessions").await, 0);
    assert_eq!(
        scalar(&home, "SELECT COUNT(*) FROM space_sessions").await,
        0
    );
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM handoffs").await, 0);
    // A password recovery keeps the Account's Authenticator; the second
    // command removes it.
    assert_eq!(authenticator_count(&home, &account_id).await, 1);

    // The old password and the saved Session no longer admit the Account. The
    // new password does, but the kept Authenticator still asks for its code.
    let (server, _) = DeploymentServer::start(&home, port).await;
    let old = cli_as(
        &home,
        &root.path().join("old.json"),
        "correct horse battery",
        &["login", "--url", &url, "--name", "Ada"],
    );
    assert_failure(&old);
    let fresh = cli_as(
        &home,
        &root.path().join("fresh.json"),
        "a replacement password",
        &["login", "--url", &url, "--name", "Ada"],
    );
    assert_failure(&fresh);
    let fresh_error = String::from_utf8_lossy(&fresh.stderr).into_owned();
    assert!(
        fresh_error.contains("Authenticator"),
        "the new password reaches the kept Authenticator: {fresh_error}"
    );
    let stale = cli_as(&home, &credential, "correct horse battery", &["whoami"]);
    assert_failure(&stale);
    drop(server);

    let removed = reset_authenticator(&home, "Ada");
    assert_success(&removed);
    let stdout = String::from_utf8_lossy(&removed.stdout).into_owned();
    assert!(
        stdout.contains("Removed the Authenticator for ada."),
        "{stdout}"
    );
    assert_eq!(authenticator_count(&home, &account_id).await, 0);
    assert_eq!(scalar(&home, "SELECT COUNT(*) FROM host_sessions").await, 0);

    // With both credentials recovered, the password alone signs in.
    let (server, _) = DeploymentServer::start(&home, port).await;
    assert_success(&cli_as(
        &home,
        &root.path().join("fresh.json"),
        "a replacement password",
        &["login", "--url", &url, "--name", "Ada"],
    ));
    drop(server);
}

#[test]
fn reset_password_never_accepts_the_password_on_the_command_line() {
    let output = Command::new(BIN)
        .args([
            "deployment",
            "reset-password",
            "--account",
            "ada",
            "--password",
            "hunter2hunter2",
        ])
        .env("NEHA_HOME", "/nonexistent")
        .env_remove("NEHA_TARGET")
        .output()
        .expect("the CLI runs");
    assert_failure(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--password"), "{stderr}");
    assert!(!stderr.contains("hunter2hunter2"), "{stderr}");
}

#[test]
fn offline_recovery_refuses_a_missing_host_database() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let output = deployment_command(
        root.path(),
        &[
            "deployment",
            "reset-password",
            "--account",
            "ada",
            "--data",
            path(root.path()),
            "--password-stdin",
        ],
        Some("a replacement password\n"),
    );
    assert_failure(&output);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("does not exist"),
        "a missing Host database is named: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
