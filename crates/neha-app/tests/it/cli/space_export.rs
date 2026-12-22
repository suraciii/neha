//! Space export and operator import through the built CLI.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use neha::id::Id;
use neha_space::transfer::format::{ArchiveReader, sha256_hex};
use neha_space::transfer::{BlobKind, EXPORT_FORMAT, EXPORT_TABLES, ExportManifest};
use serde_json::Value;

use super::*;

/// Reads every archive entry in order and its bytes, verifying the trailer.
async fn read_archive(path: &Path) -> (Vec<String>, BTreeMap<String, Vec<u8>>) {
    let file = tokio::fs::File::open(path).await.expect("the export file");
    let mut reader = ArchiveReader::open(file)
        .await
        .expect("a valid neha-space-export/1 archive");
    let mut order = Vec::new();
    let mut entries = BTreeMap::new();
    while let Some(header) = reader.next_entry().await.expect("the next archive entry") {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            let read = reader.read_chunk(&mut buffer).await.expect("entry bytes");
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
        }
        order.push(header.path.clone());
        entries.insert(header.path, bytes);
    }
    reader.finish().await.expect("the complete archive");
    (order, entries)
}

fn jsonl(entry: &[u8]) -> Vec<Value> {
    String::from_utf8(entry.to_vec())
        .expect("JSONL entries are UTF-8")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("a JSONL row"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_space_exports_a_verified_redacted_archive_and_selects_its_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Local Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the saved credential"))
            .expect("the credential JSON");
    let host_token = saved["token"]
        .as_str()
        .expect("the Host Session token")
        .to_owned();
    let space_id = saved["space_id"]
        .as_str()
        .expect("the selected Space id")
        .to_owned();

    // A second Member makes the archive carry a multi-member history.
    let invitation = run(
        &home,
        &credential,
        &["invitation", "create", "--for", "Grace"],
    );
    let link = field(&invitation, "Invitation: ");
    run(
        &home,
        &member_credential,
        &["join", &link, "--name", "Grace"],
    );

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));

    // A Page saved from the Bot's shell carries an HTML blob.
    script.call(
        "shell",
        serde_json::json!({
            "command": "printf '%s' '<h1>Quarterly report</h1>' > report.html && neha page save --file report.html --title 'Quarterly report'"
        }),
    );
    script.say("Saved the report page.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "Make the report page."],
    );
    assert!(sent.contains("Saved the report page."), "{sent}");

    // A schedule creates Standing Work.
    script.call(
        "load_tools",
        serde_json::json!({"tools": ["automation_create"]}),
    );
    script.call(
        "automation_create",
        serde_json::json!({
            "name": "Daily report",
            "prompt": "Report the daily status.",
            "when": {"kind": "schedule", "every_seconds": 300}
        }),
    );
    script.say("Scheduled the daily report.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "Report daily."],
    );
    assert!(sent.contains("Scheduled the daily report."), "{sent}");

    // Two uploaded files in one Message.
    let first = directory.path().join("notes.txt");
    let second = directory.path().join("chart.txt");
    std::fs::write(&first, "the first attachment\n").unwrap();
    std::fs::write(&second, "the second attachment\n").unwrap();
    script.say("Got both files.");
    let sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--bot",
            &bot,
            "--file",
            first.to_str().unwrap(),
            "--file",
            second.to_str().unwrap(),
            "See both attachments.",
        ],
    );
    assert!(sent.contains("Got both files."), "{sent}");

    run(
        &home,
        &credential,
        &[
            "bot",
            "memory",
            "add",
            &bot,
            "--kind",
            "note",
            "The deploy log is in eng/deploy.md.",
        ],
    );
    run(&home, &credential, &["board", "create", "--name", "Plan"]);
    run(
        &home,
        &credential,
        &["plugin", "install-index", "builtin://official", "context7"],
    );
    run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );

    // A deleted Bot leaves its workspace folder tombstone in the export meta.
    let old = run(&home, &credential, &["bot", "create", "OldBot"]);
    let old_bot = first_word(&field(&old, "Created Bot "));
    let old_shown = run(&home, &credential, &["bot", "show", &old_bot]);
    let old_workspace = field(&old_shown, "Working directory: ");
    let old_folder = Path::new(&old_workspace)
        .file_name()
        .expect("the Bot folder name")
        .to_string_lossy()
        .into_owned();
    run(&home, &credential, &["bot", "delete", &old_bot, "--yes"]);

    // While the Space runs, the default online CLI export succeeds over HTTP,
    // even when NEHA_HOME is set in the environment.
    let online_archive = directory.path().join("online-export.tar.gz");
    let online_out = run(
        &home,
        &credential,
        &["space", "export", "--to", online_archive.to_str().unwrap()],
    );
    assert!(online_out.contains("online-export.tar.gz"), "{online_out}");
    assert!(online_archive.is_file());

    // While the Space runs, the explicit --offline CLI export refuses before writing.
    let refused_path = directory.path().join("while-running.tar.gz");
    let refused = cli(
        &home,
        &credential,
        &[
            "space",
            "export",
            "--offline",
            "--to",
            refused_path.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("is running"), "{stderr}");
    assert!(stderr.contains("stop the Space"), "{stderr}");
    assert!(!refused_path.exists(), "a refused export writes nothing");

    drop(server);
    // A second Space beside the real one requires --space in offline mode;
    // naming the real Space still exports it.
    let other = Id::new();
    let other_db = home
        .join("spaces")
        .join(other.to_string())
        .join("db")
        .join(neha_space::SPACE_DATABASE_FILE);
    std::fs::create_dir_all(other_db.parent().unwrap()).unwrap();
    std::fs::write(&other_db, b"").unwrap();
    let archive = directory.path().join("space-export.tar.gz");
    let ambiguous = cli(
        &home,
        &credential,
        &[
            "space",
            "export",
            "--offline",
            "--to",
            archive.to_str().unwrap(),
        ],
    );
    assert!(!ambiguous.status.success(), "{ambiguous:?}");
    assert!(
        String::from_utf8_lossy(&ambiguous.stderr).contains("pass --space <id>"),
        "{}",
        String::from_utf8_lossy(&ambiguous.stderr)
    );
    assert!(!archive.exists());

    let exported = run(
        &home,
        &credential,
        &[
            "space",
            "export",
            "--to",
            archive.to_str().unwrap(),
            "--space",
            &space_id,
            "--data",
            home.to_str().unwrap(),
        ],
    );
    assert!(exported.contains("space-export.tar.gz"), "{exported}");
    assert!(!exported.contains(VAULT_VALUE), "{exported}");
    assert!(archive.is_file());

    let (order, entries) = read_archive(&archive).await;
    let manifest_entry = entries.get("manifest.json").expect("the trailing manifest");
    let manifest: ExportManifest =
        serde_json::from_slice(manifest_entry).expect("the manifest JSON");
    assert_eq!(order.last().map(String::as_str), Some("manifest.json"));
    assert_eq!(manifest.format, EXPORT_FORMAT);
    assert_eq!(manifest.source.space_id.to_string(), space_id);
    let expected_name = expected_local_space_name().unwrap_or_else(|| "Ada".to_owned());
    assert_eq!(manifest.source.name, expected_name);
    assert_eq!(manifest.source.address, "default");
    assert_eq!(manifest.source.schema_version, neha_space::SCHEMA_VERSION);
    assert_eq!(
        manifest.source.host_schema_version,
        neha_host::HOST_SCHEMA_VERSION
    );

    // Every table in the fixed whitelist appears once with matching bytes and
    // rows; no other table or stripped state enters the archive.
    assert_eq!(manifest.tables.len(), EXPORT_TABLES.len());
    assert_eq!(
        manifest
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>(),
        EXPORT_TABLES
    );
    let mut rows = BTreeMap::new();
    for table in &manifest.tables {
        let path = format!("data/{}.jsonl", table.name);
        let bytes = entries
            .get(&path)
            .unwrap_or_else(|| panic!("missing {path}"));
        assert_eq!(bytes.len() as u64, table.bytes, "{path}");
        assert_eq!(sha256_hex(bytes), table.sha256, "{path}");
        let parsed = jsonl(bytes);
        assert_eq!(parsed.len() as u64, table.rows, "{path}");
        rows.insert(table.name.clone(), parsed);
    }
    assert_eq!(
        order.len(),
        EXPORT_TABLES.len() + manifest.blobs.len() + 1,
        "the archive carries only whitelisted tables, referenced blobs, and the manifest"
    );
    for path in &order {
        assert!(
            path == "manifest.json"
                || EXPORT_TABLES
                    .iter()
                    .any(|table| *path == format!("data/{table}.jsonl"))
                || manifest
                    .blobs
                    .iter()
                    .any(|blob| *path == format!("blobs/{}", blob.path)),
            "unexpected archive entry {path}"
        );
        for forbidden in [
            "derived/",
            "staging/",
            "workspace",
            "secrets/",
            "master.key",
            "events",
            "commands",
            "vault_values",
            "space_secrets",
            "space_master_keys",
        ] {
            assert!(
                !path.contains(forbidden),
                "archive entry {path} names {forbidden}"
            );
        }
    }

    // The fixture's business entities all travel.
    for (table, minimum) in [
        ("messages", 2),
        ("files", 2),
        ("pages", 1),
        ("boards", 1),
        ("memories", 1),
        ("standing_works", 1),
        ("plugins", 1),
        ("vault_entries", 1),
        ("space_users", 2),
        ("accounts", 2),
        ("computers", 1),
    ] {
        assert!(
            rows.get(table).is_some_and(|lines| lines.len() >= minimum),
            "{table} has fewer than {minimum} rows: {:?}",
            rows.get(table).map(Vec::len)
        );
    }
    let space_users = &rows["space_users"];
    let owner = space_users
        .iter()
        .find(|row| row["role"] == "owner")
        .unwrap_or_else(|| panic!("no owner row: {space_users:?}"));
    let owner_id = owner["user_id"].as_str().expect("the owner user id");
    let identities = &rows["account_identities"];
    assert_eq!(
        identities.len(),
        1,
        "only the source Owner identity travels"
    );
    assert_eq!(identities[0]["account_id"], owner_id);
    assert_eq!(space_users.len(), 2, "history keeps every Member row");
    for account in &rows["accounts"] {
        assert_eq!(
            account["password_hash"], "!",
            "password hashes are placeholders: {account}"
        );
    }
    for entry in &rows["vault_entries"] {
        assert!(entry["sealed_id"].is_null(), "vault ciphertext is stripped");
    }
    assert!(
        manifest
            .meta
            .used_bot_workspace_dirs
            .iter()
            .any(|dir| dir.eq_ignore_ascii_case(&old_folder)),
        "the deleted Bot's folder tombstone travels: {old_folder:?} in {:?}",
        manifest.meta.used_bot_workspace_dirs
    );
    assert_eq!(
        manifest.meta.projection_seq, manifest.meta.last_seq,
        "an export records a current projection"
    );
    assert_eq!(manifest.meta.floor_seq, 0);
    assert_eq!(manifest.meta.hot_state_manifest_version, "32");
    assert!(
        manifest.meta.min_reader_version > 0
            && manifest.meta.min_reader_version <= neha_space::SCHEMA_VERSION
    );

    // Referenced content and Plugin blobs are present and match the manifest.
    let content_blobs: Vec<_> = manifest
        .blobs
        .iter()
        .filter(|blob| blob.kind == BlobKind::Content)
        .collect();
    let plugin_blobs: Vec<_> = manifest
        .blobs
        .iter()
        .filter(|blob| blob.kind == BlobKind::Plugin)
        .collect();
    assert!(content_blobs.len() >= 2, "files and page bytes travel");
    assert!(!plugin_blobs.is_empty(), "installed Plugin archive travels");
    for blob in &manifest.blobs {
        let path = format!("blobs/{}", blob.path);
        let bytes = entries
            .get(&path)
            .unwrap_or_else(|| panic!("missing blob {path}"));
        assert_eq!(bytes.len() as u64, blob.size, "{path}");
        assert_eq!(sha256_hex(bytes), blob.sha256, "{path}");
    }
    for blob in &plugin_blobs {
        assert!(
            blob.path.starts_with("plugins/") && blob.path.ends_with(".tar.gz"),
            "{}",
            blob.path
        );
        assert!(blob.digest.is_some(), "a Plugin blob names its digest");
    }

    // No secret value, password, and Host Session token crosses in any data
    // or blob entry. The manifest's informational stripped list is excluded.
    let mut carried = Vec::new();
    for (path, bytes) in &entries {
        if path != "manifest.json" {
            carried.extend_from_slice(bytes);
        }
    }
    let carried = String::from_utf8_lossy(&carried);
    assert!(!carried.contains(VAULT_VALUE), "the Vault value leaked");
    assert!(!carried.contains(PASSWORD), "the password leaked");
    assert!(
        !carried.contains(&host_token),
        "the Host Session token leaked"
    );
    assert!(!carried.contains("sk-test"), "a Provider key leaked");
    assert!(!carried.contains("$argon2"), "a password hash leaked");
    assert!(
        !manifest
            .stripped
            .iter()
            .any(|word| word.contains(VAULT_VALUE) || word.contains(&host_token)),
        "the manifest names no secret value"
    );

    provider_task.abort();
}

/// What the mock Control Plane saw during one import.
#[derive(Default)]
struct ImportSeen {
    authorization: String,
    origin: String,
    content_type: String,
    content_length: String,
    owner: String,
    name: String,
    address: String,
    body: Vec<u8>,
    imports: usize,
}

/// The import query the mock Control Plane reads.
#[derive(serde::Deserialize)]
struct ImportQuery {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

/// A mock Control Plane answering operator sign-in, accounts, and import.
async fn mock_import_server(
    operator: Id,
    owner: Id,
    created: Id,
    conflict: bool,
) -> (String, Arc<Mutex<ImportSeen>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(ImportSeen::default()));
    let account = |id: Id, email: &str, display_name: &str, is_operator: bool| {
        serde_json::json!({
            "id": id,
            "email": email,
            "username": null,
            "email_verified": true,
            "display_name": display_name,
            "is_operator": is_operator,
            "space_quota": 1,
            "status": "active",
            "created_at": 0,
        })
    };
    let operator_account = account(operator, "operator@example.test", "Operator", true);
    let owner_account = account(owner, "owner@example.test", "Owner", false);
    let me_state = operator_account.clone();
    let accounts_state = owner_account.clone();
    let app = Router::new()
        .route(
            "/api/host/me",
            get(move || {
                let me = me_state.clone();
                async move { axum::Json(me) }
            }),
        )
        .route(
            "/api/host/admin/accounts",
            get(move || {
                let owner = accounts_state.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "accounts": [{
                            "id": owner["id"],
                            "email": owner["email"],
                            "username": owner["username"],
                            "email_verified": owner["email_verified"],
                            "display_name": owner["display_name"],
                            "is_operator": owner["is_operator"],
                            "space_quota": owner["space_quota"],
                            "status": owner["status"],
                            "created_at": owner["created_at"],
                            "has_authenticator": false,
                        }]
                    }))
                }
            }),
        )
        .route(
            "/api/host/admin/spaces/import",
            post(
                move |State(seen): State<Arc<Mutex<ImportSeen>>>,
                      Query(query): Query<ImportQuery>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let seen = seen.clone();
                    async move {
                        let header = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned()
                        };
                        let mut state = seen.lock().unwrap();
                        state.authorization = header("authorization");
                        state.origin = header("origin");
                        state.content_type = header("content-type");
                        state.content_length = header("content-length");
                        state.owner = query.owner.unwrap_or_default();
                        state.name = query.name.unwrap_or_default();
                        state.address = query.address.unwrap_or_default();
                        state.body = body.to_vec();
                        state.imports += 1;
                        if conflict {
                            return (
                                axum::http::StatusCode::CONFLICT,
                                axum::Json(serde_json::json!({
                                    "code": "address_taken",
                                    "message": "that address is already taken"
                                })),
                            );
                        }
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(serde_json::json!({
                                "space_id": created,
                                "address": "work",
                                "name": "Work",
                            })),
                        )
                    }
                },
            ),
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), seen, task)
}

fn operator_credential(path: &Path, url: &str, operator: Id) -> PathBuf {
    let value = serde_json::json!({
        "version": 1,
        "kind": "host",
        "url": url,
        "token": "operator-token",
        "account": {
            "id": operator,
            "email": "operator@example.test",
            "email_verified": true,
            "display_name": "Operator",
            "is_operator": true,
            "space_quota": 1,
            "status": "active",
            "created_at": 0,
        },
        "spaces": [],
    });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    path.to_path_buf()
}

#[tokio::test(flavor = "multi_thread")]
async fn operator_space_import_streams_the_archive_and_maps_refusals() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let operator = Id::new();
    let owner = Id::new();
    let created = Id::new();
    let (url, seen, task) = mock_import_server(operator, owner, created, false).await;
    let credential = operator_credential(&directory.path().join("operator.json"), &url, operator);
    let archive = directory.path().join("space-export.tar.gz");
    let contents = vec![b'x'; 512 * 1024];
    std::fs::write(&archive, &contents).unwrap();

    let output = cli(
        &home,
        &credential,
        &[
            "operator",
            "space",
            "import",
            archive.to_str().unwrap(),
            "--owner",
            "owner@example.test",
            "--name",
            "Work",
            "--address",
            "work",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("Imported Space Work ({created}).")),
        "{stdout}"
    );
    assert!(stdout.contains("Address: work."), "{stdout}");
    assert!(!stdout.contains("operator-token"), "{stdout}");
    assert!(!stdout.contains("xxxxxxxx"), "{stdout}");

    {
        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.imports, 1);
        assert_eq!(recorded.authorization, "Bearer operator-token");
        assert_eq!(recorded.origin, url);
        assert_eq!(recorded.content_type, "application/gzip");
        assert_eq!(recorded.content_length, contents.len().to_string());
        assert_eq!(recorded.owner, owner.to_string());
        assert_eq!(recorded.name, "Work");
        assert_eq!(recorded.address, "work");
        assert_eq!(recorded.body, contents);
    }
    task.abort();

    // A conflict keeps the deployment's code and adds the CLI's likely cause.
    let (url, _seen, task) = mock_import_server(operator, owner, created, true).await;
    let conflict_credential =
        operator_credential(&directory.path().join("conflict.json"), &url, operator);
    let conflict = cli(
        &home,
        &conflict_credential,
        &[
            "operator",
            "space",
            "import",
            archive.to_str().unwrap(),
            "--owner",
            &owner.to_string(),
            "--address",
            "taken",
        ],
    );
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(stderr.contains("address_taken"), "{stderr}");
    assert!(stderr.contains("that address is already taken"), "{stderr}");
    assert!(stderr.contains("already in use"), "{stderr}");
    task.abort();

    // An owner that names no Account is refused before any import request.
    let (url, seen, task) = mock_import_server(operator, owner, created, false).await;
    let missing_credential =
        operator_credential(&directory.path().join("missing.json"), &url, operator);
    let missing = cli(
        &home,
        &missing_credential,
        &[
            "operator",
            "space",
            "import",
            archive.to_str().unwrap(),
            "--owner",
            "nobody@example.test",
        ],
    );
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("no deployment Account matches"), "{stderr}");
    assert_eq!(seen.lock().unwrap().imports, 0);
    task.abort();
}
