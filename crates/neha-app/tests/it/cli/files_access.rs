//! Files, downloads, grants, run directories and full-access rules through the built CLI.

use super::*;
use neha::id::Id;

#[tokio::test(flavor = "multi_thread")]
async fn a_file_travels_between_a_user_and_a_bot() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let downloads = directory.path().join("downloads");
    std::fs::create_dir(&downloads).unwrap();
    let notes = directory.path().join("notes.txt");
    std::fs::write(&notes, "the quick brown fox\n").unwrap();
    let notes = notes.to_str().unwrap();
    let (base, script, provider_task) = scripted_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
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
    let computer = field(&created, "Computer:");
    let chat = field(&created, "Chat:");

    // A Message needs text, a File, or both.
    let nothing = cli(&home, &credential, &["chat", "send"]);
    assert!(!nothing.status.success());
    assert!(
        String::from_utf8_lossy(&nothing.stderr).contains("--file"),
        "stderr: {}",
        String::from_utf8_lossy(&nothing.stderr)
    );

    // A File alone is a Message.
    script.say("Got the file.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "--file", notes],
    );
    assert!(sent.contains("Got the file."), "{sent}");
    let file = field(&sent, "file ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains(&format!("User:\n  file {file}")), "{read}");
    let listed = run(&home, &credential, &["chat", "files", "--bot", &bot]);
    assert!(
        listed.contains(&format!("{file}  notes.txt  20 bytes  text/plain")),
        "{listed}"
    );

    // The default destination is the current directory, under the File's name.
    let got = cli_in(
        Some(&downloads),
        &home,
        &credential,
        &["file", "get", &file],
    );
    assert!(
        got.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&got.stderr)
    );
    assert!(
        String::from_utf8_lossy(&got.stdout).contains("notes.txt"),
        "stdout: {}",
        String::from_utf8_lossy(&got.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(downloads.join("notes.txt")).unwrap(),
        "the quick brown fox\n"
    );
    // It never replaces a file the User already has.
    let again = cli_in(
        Some(&downloads),
        &home,
        &credential,
        &["file", "get", &file],
    );
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    // The Bot uses its CLI instead of File tools: it gets the File into its
    // Workspace, then sends one back as a Bot Message.
    // Run from another directory: without --out, the CLI still writes into
    // the Bot's Workspace (its HOME), not the shell's current directory.
    let get = format!("cd /tmp && neha file get {file} > \"$HOME/get.log\" 2>&1");
    script.call("shell", serde_json::json!({"command": get}));
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'hosted result' > result.txt"}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "neha chat send --file result.txt 'Here is the result.'"}),
    );
    script.say("Done.");
    let answered = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "please answer"],
    );
    assert!(answered.contains("Done."), "{answered}");
    let workspace = deployed_space_home(&home, &credential)
        .join("workspaces")
        .join(&computer)
        .join("Scout");
    // The implicit download landed in the Bot's Workspace even though the
    // shell's current directory was /tmp.
    assert_eq!(
        std::fs::read_to_string(workspace.join("notes.txt")).unwrap_or_else(|error| {
            let log = std::fs::read_to_string(workspace.join("get.log"))
                .unwrap_or_else(|error| format!("cannot read the download log: {error}"));
            panic!(
                "cannot read {}: {error}; download log: {log}; workspace entries: {:?}",
                workspace.display(),
                std::fs::read_dir(&workspace)
                    .map(|entries| entries
                        .flatten()
                        .map(|entry| entry.file_name())
                        .collect::<Vec<_>>())
                    .unwrap_or_default()
            )
        }),
        "the quick brown fox\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("result.txt")).unwrap(),
        "hosted result"
    );
    let read = run(&home, &credential, &["chat", "read", &chat]);
    let delivered = bot_file_id(&read, "Here is the result.");
    assert_ne!(delivered, file, "the Bot delivered a new File");
    let out = downloads.join("fetched.txt");
    run(
        &home,
        &credential,
        &["file", "get", &delivered, "--out", out.to_str().unwrap()],
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "hosted result");

    // A File the Space cannot hold never leaves this machine.
    let big = directory.path().join("big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(neha::file::MAX_FILE_BYTES + 1)
        .unwrap();
    let refused = cli(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--file",
            big.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("at most"));
    let listed = run(&home, &credential, &["chat", "files", "--chat", &chat]);
    assert_eq!(
        listed.lines().count(),
        2,
        "the user's File and the Bot's result: {listed}"
    );

    // A File the Space does not hold is refused by name.
    let missing = cli(
        &home,
        &credential,
        &["file", "get", &neha::id::Id::new().to_string()],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("not_found"));

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_travels_through_a_local_computers_cli() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-file-")
        .tempdir_in("/var/tmp")
        .expect("the File test needs a writable /var/tmp");
    let computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join("Scout");
    let notes = computer.path().join("notes.txt");
    std::fs::write(&notes, "over the channel\n").unwrap();

    script.say("Got the note.");
    run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--file",
            notes.to_str().unwrap(),
        ],
    );
    let listed = run(
        &computer.home,
        &computer.credential,
        &["chat", "files", "--bot", &computer.bot],
    );
    let file = first_word(listed.lines().next().expect("the uploaded File is listed"));

    // The skill's commands run by name in the bwrap sandbox and use the run
    // token from the shell environment, not the User's saved credential.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("neha file get {file}")}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'local result' > result.txt"}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "neha chat send --file result.txt 'Local result.'"}),
    );
    script.say("Sent it back.");
    let answered = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "send it back"],
    );
    assert!(answered.contains("Sent it back."), "{answered}");
    let run_id = first_word(&field(&answered, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("[redacted]"),
        "the token is redacted in the record: {shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    let delivered = bot_file_id(&read, "Local result.");
    let out = computer.path().join("downloaded.txt");
    run(
        &computer.home,
        &computer.credential,
        &["file", "get", &delivered, "--out", out.to_str().unwrap()],
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "local result");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.txt")).unwrap(),
        "over the channel\n"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_needs_a_space_name_only_when_the_destination_is_implicit() {
    let directory = tempfile::tempdir().unwrap();
    let credential = directory.path().join("session").join("credential.json");
    std::fs::create_dir_all(credential.parent().unwrap()).unwrap();
    let (space, space_task) = unnamed_file_server(b"the unnamed bytes").await;
    std::fs::write(
        &credential,
        serde_json::json!({
            "version": 1,
            "kind": "host",
            "url": space.clone(),
            "token": "test-token",
            "account": {
                "id": neha::id::Id::new().to_string(),
                "display_name": "Ada",
                "is_operator": true,
            },
            "space_id": "space-1",
            "spaces": [{
                "id": "space-1",
                "address": "default",
                "name": "Ada",
                "url": space,
                "role": "owner",
            }],
        })
        .to_string(),
    )
    .unwrap();
    let file = neha::id::Id::new().to_string();

    // A path named with --out is the destination, so the missing name is fine.
    let out = directory.path().join("explicit.bin");
    let got = cli_in(
        Some(directory.path()),
        directory.path(),
        &credential,
        &["file", "get", &file, "--out", out.to_str().unwrap()],
    );
    assert!(
        got.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&got.stderr)
    );
    assert_eq!(std::fs::read(&out).unwrap(), b"the unnamed bytes");
    assert!(
        String::from_utf8_lossy(&got.stdout).contains("explicit.bin"),
        "stdout: {}",
        String::from_utf8_lossy(&got.stdout)
    );

    // Without --out the name would become the destination, so the CLI asks for one.
    let got = cli_in(
        Some(directory.path()),
        directory.path(),
        &credential,
        &["file", "get", &file],
    );
    assert!(!got.status.success());
    let stderr = String::from_utf8_lossy(&got.stderr);
    assert!(stderr.contains("did not name the File"), "{stderr}");
    assert!(stderr.contains("--out"), "{stderr}");

    space_task.abort();
}

/// The File the `neha file put` stub Space records for one upload.
const BOT_PUT_FILE_ID: &str = "0190a5d0-0000-7000-8000-000000000201";

/// One request the `neha file put` stub Space received.
#[derive(Clone, Debug)]
struct BotUploadRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

/// Answers the `/api/bot/*` endpoints a Bot shell's `neha file put` reaches:
/// an upload is recorded under the name and media type the Bot sent, and any
/// other request is only recorded, so a test can prove none was made.
async fn bot_upload_stub_answer(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<BotUploadRequest>>>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::Json<serde_json::Value> {
    let path = uri.path();
    let query = uri.query().unwrap_or("");
    requests.lock().unwrap().push(BotUploadRequest {
        method: method.to_string(),
        path: if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{query}")
        },
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: body.to_vec(),
    });
    let query_value = |name: &str| {
        let prefix = format!("{name}=");
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(prefix.as_str()))
            .map(percent_decoded)
    };
    axum::Json(json!({
        "id": BOT_PUT_FILE_ID,
        "chat": Id::new(),
        "name": query_value("name").unwrap_or_else(|| "notes.txt".to_owned()),
        "media_type": query_value("media_type").unwrap_or_else(|| "text/plain".to_owned()),
        "size": body.len(),
        "sha256": "00",
        "author": {"kind": "bot", "id": Id::new()},
        "at": "2026-01-01T00:00:00Z",
        "seq": "1",
    }))
}

/// Decodes the percent-escapes a query value carries, such as the `/` of a
/// media type.
fn percent_decoded(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3);
        if bytes[index] == b'%'
            && let Some(high) = hex.and_then(|hex| (hex[0] as char).to_digit(16))
            && let Some(low) = hex.and_then(|hex| (hex[1] as char).to_digit(16))
        {
            decoded.push(u8::try_from(high * 16 + low).unwrap());
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_shell_uploads_a_file_with_file_put_and_sends_no_message() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(bot_upload_stub_answer)
        .with_state(Arc::clone(&requests));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the upload stub listens");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let chat = Id::new().to_string();
    const PNG_BYTES: &str = "png-bytes";
    let shot = directory.path().join("checkout.png");
    std::fs::write(&shot, PNG_BYTES).unwrap();
    let path = shot.to_string_lossy().into_owned();
    let environment = [
        ("NEHA_BOT_TOKEN", "run-token"),
        ("NEHA_SPACE_URL", url.as_str()),
        ("NEHA_CHAT", chat.as_str()),
    ];

    // The one line names the File for a Card, with the media type its
    // extension gave it and the size the Space received.
    let put = cli_with_env(&home, &credential, &["file", "put", &path], &environment);
    assert!(
        put.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&put.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&put.stdout),
        format!(
            "Uploaded {BOT_PUT_FILE_ID} (checkout.png, image/png, {} bytes)\n",
            PNG_BYTES.len()
        )
    );
    // Only the upload reached the Space, under the run token: no Message
    // follows it.
    {
        let requests = requests.lock().unwrap();
        let [upload] = requests.as_slice() else {
            panic!("one request, not {requests:?}")
        };
        assert_eq!(upload.method, "POST");
        assert!(
            upload.path.starts_with("/api/bot/files?"),
            "{}",
            upload.path
        );
        assert!(upload.path.contains("name=checkout.png"), "{}", upload.path);
        assert_eq!(upload.body, PNG_BYTES.as_bytes());
        assert_eq!(upload.authorization.as_deref(), Some("Bearer run-token"));
    }

    // `--json` prints the File record alone.
    let put = cli_with_env(
        &home,
        &credential,
        &["file", "put", "--json", &path],
        &environment,
    );
    assert!(
        put.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&put.stderr)
    );
    let text = String::from_utf8_lossy(&put.stdout);
    assert!(!text.contains("Uploaded"), "{text}");
    let record: serde_json::Value = serde_json::from_str(&text).expect("valid File JSON");
    assert_eq!(record["id"], json!(BOT_PUT_FILE_ID));
    assert_eq!(record["name"], json!("checkout.png"));
    assert_eq!(record["media_type"], json!("image/png"));
    assert_eq!(record["size"], json!(PNG_BYTES.len()));

    // Every request was an upload; none was a Message.
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(
            requests.iter().all(|request| {
                request.method == "POST" && request.path.starts_with("/api/bot/files?")
            }),
            "{requests:?}"
        );
    }

    // Outside a Bot's shell the command points a User at `chat send` instead
    // of reading a credential.
    let user = cli(&home, &credential, &["file", "put", &path]);
    assert!(!user.status.success());
    let stderr = String::from_utf8_lossy(&user.stderr);
    assert!(stderr.contains("Bot"), "{stderr}");
    assert!(stderr.contains("neha chat send --file"), "{stderr}");

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_reads_native_access_and_a_run_can_name_its_directory() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-access-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let computer = local_computer(directory, &base, &script);

    // A native Local Computer runs Bots as the machine user: the listing says
    // so instead of printing a retired folder fence.
    let access = run(
        &computer.home,
        &computer.credential,
        &["bot", "access", &computer.bot],
    );
    assert!(access.contains("file access: native"), "{access}");
    assert!(!access.contains("full access:"), "{access}");
    assert!(!access.contains("grants:"), "{access}");

    // A run's working directory is where its shell starts: the relative write
    // below lands there because the run named it.
    let work = computer.path().join("run-directory");
    std::fs::create_dir(&work).unwrap();
    script.call("shell", serde_json::json!({"command": "pwd > started.txt"}));
    script.say("I worked in the directory.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            work.to_str().unwrap(),
            "where are you?",
        ],
    );
    assert!(sent.contains("I worked in the directory"), "{sent}");
    assert_eq!(
        std::fs::read_to_string(work.join("started.txt"))
            .unwrap()
            .trim(),
        work.to_str().unwrap()
    );

    provider_task.abort();
}

/// Writes a credential for a fake Space whose account is `owner`.
fn access_credential(directory: &std::path::Path, url: &str, owner: neha::id::Id) -> PathBuf {
    let path = directory.join("credential.json");
    let credential = serde_json::json!({
        "version": 1,
        "kind": "host",
        "url": url,
        "token": "token",
        "account": {
            "id": owner,
            "display_name": "Ada",
            "is_operator": false,
        },
        "space_id": "space-1",
        "spaces": [{
            "id": "space-1",
            "address": "default",
            "name": "Ada",
            "url": url,
            "role": "member",
        }],
    });
    std::fs::write(&path, serde_json::to_vec(&credential).unwrap()).unwrap();
    path
}

/// The identifiers one fake access answer names.
#[derive(Clone, Copy)]
struct AccessIds {
    owner: Id,
    bot: Id,
    home: Id,
    granted: Id,
    chat: Id,
}

impl AccessIds {
    fn new() -> Self {
        Self {
            owner: Id::new(),
            bot: Id::new(),
            home: Id::new(),
            granted: Id::new(),
            chat: Id::new(),
        }
    }
}

/// The Bot projection one fake access answer carries.
///
/// The top-level fields repeat the Home Computer's access, as `bot_show`
/// projects them; the granted Computer has its own entry.
fn access_bot(
    ids: &AccessIds,
    home_full_access: bool,
    home_grants: &[&str],
    granted_grants: &[&str],
) -> serde_json::Value {
    let AccessIds {
        owner,
        bot,
        home,
        granted,
        chat,
    } = *ids;
    let mut computer_access = serde_json::Map::new();
    computer_access.insert(
        home.to_string(),
        serde_json::json!({
            "full_access": home_full_access,
            "grants": home_grants,
            "read_grants": [],
        }),
    );
    computer_access.insert(
        granted.to_string(),
        serde_json::json!({
            "full_access": false,
            "grants": granted_grants,
            "read_grants": [],
        }),
    );
    serde_json::json!({
        "id": bot,
        "owner": owner,
        "name": "Scout",
        "computer": home,
        "chat": chat,
        "full_access": home_full_access,
        "grants": home_grants,
        "read_grants": [],
        "computer_access": computer_access,
        "granted_computers": [granted],
    })
}

/// One Computer in a fake `bot_show` answer.
fn access_computer(
    id: neha::id::Id,
    owner: neha::id::Id,
    kind: &str,
    sandboxed: Option<bool>,
) -> serde_json::Value {
    let mut computer = serde_json::json!({
        "id": id,
        "owner": owner,
        "kind": kind,
        "online": true,
        "workspace": "/home/ada",
        "name": "Machine",
        "sharing": "exclusive",
        "space": true,
    });
    if let Some(sandboxed) = sandboxed {
        computer["sandboxed"] = serde_json::json!(sandboxed);
    }
    computer
}

/// A `bot_show` answer from one Bot projection and its Computer.
fn access_show(bot: serde_json::Value, computer: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"bot": bot, "computer": computer, "chat": null})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_local_bot_access_prints_its_native_access() {
    use neha::surface::CommandCall;

    let ids = AccessIds::new();
    let AccessIds {
        owner,
        bot,
        home,
        granted,
        chat: _,
    } = ids;
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::BotShow { .. } => Ok(access_show(
            access_bot(&ids, false, &[], &["/data/shared"]),
            access_computer(ids.home, ids.owner, "local", Some(false)),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home_dir = directory.path().join("home");
    let credential = access_credential(directory.path(), &url, owner);
    let bot_text = bot.to_string();

    let output = run(&home_dir, &credential, &["bot", "access", &bot_text]);
    let expected = format!(
        "Bot {bot} (Scout)\n  home computer: {home} (native)\n  file access: native to the Local Computer's machine user\n  granted computer: {granted}\n    full access: off\n    grant /data/shared\n"
    );
    assert_eq!(output, expected);
    space.abort();
}
