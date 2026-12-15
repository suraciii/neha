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
        .join(&bot);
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
    let folder = computer.workspace.join(&computer.bot);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_grants_access_and_a_run_can_name_its_directory() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-access-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let granted = directory.path().join("granted");
    std::fs::create_dir(&granted).unwrap();
    let computer = local_computer(directory, &base, &script);

    // The Space refuses a non-absolute grant and one that spells `..`; the CLI
    // checks the input before it is stored.
    for bad in ["relative/path", "/var/tmp/../var/tmp"] {
        let refused = cli(
            &computer.home,
            &computer.credential,
            &["bot", "grant", &computer.bot, bad],
        );
        assert!(!refused.status.success(), "accepted {bad}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("absolute") || stderr.contains("`..`"),
            "stderr: {stderr}"
        );
    }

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

    // A native Local Computer runs with the machine user's own rights, so it
    // has no fence a folder grant could widen: the grant is refused.
    let granted_path = granted.to_str().unwrap().to_owned();
    let refused = cli(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &granted_path],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("does not support granted folders"),
        "stderr: {stderr}"
    );
    let access = run(
        &computer.home,
        &computer.credential,
        &["bot", "access", &computer.bot],
    );
    assert!(
        access.contains("file access: native") && !access.contains("grants:"),
        "a refused grant leaves the access as it was: {access}"
    );
    assert!(granted.is_dir(), "the host folder is untouched");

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

#[test]
fn a_tty_confirms_full_access_before_it_turns_on() {
    if !tty_available() {
        eprintln!("skipping the TTY confirmation test: script(1) is not available");
        return;
    }
    if !local_computer_ready() {
        return;
    }
    // Full access belongs to a Local Computer: a new Bot defaults to Hosted,
    // which has only its Workspace and refuses the change. The provider is
    // never called here.
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let bot = computer.bot.clone();

    // The risk comes before the question, and anything but yes refuses.
    let mut tty = TtyCli::spawn(&home, &credential, &["bot", "full-access", &bot, "on"]);
    let risk = tty.expect_containing("no sandbox");
    assert!(risk.contains("reads and writes"), "{risk}");
    let directory_line = tty.expect_containing("~/.config/neha");
    assert!(
        directory_line.contains("configuration directory"),
        "{directory_line}"
    );
    tty.expect_containing("saved pairing");
    // The question ends without a newline, so it is read with the answer.
    tty.answer("no");
    let (ok, output) = tty.finish();
    assert!(!ok, "a refused confirmation must fail:\n{output}");
    assert!(output.contains("Type yes to confirm"), "{output}");
    assert!(
        output.contains(&bot),
        "the question names the Bot:\n{output}"
    );
    assert!(output.contains("answer yes"), "{output}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("file access: native"), "{access}");
    assert!(!access.contains("full access:"), "{access}");

    // Answering yes turns it on.
    let mut tty = TtyCli::spawn(&home, &credential, &["bot", "full-access", &bot, "on"]);
    tty.expect_containing("saved pairing");
    tty.answer("yes");
    let (ok, output) = tty.finish();
    assert!(ok, "the confirmed command must finish:\n{output}");
    assert!(output.contains("Type yes to confirm"), "{output}");
    assert!(
        output.contains("file access: native to the Local Computer's machine user"),
        "the confirmed command prints the native Local access, not the legacy fence:\n{output}"
    );
    assert!(
        !output
            .lines()
            .any(|line| line.starts_with("  full access:") || line.starts_with("  grants:")),
        "a native Local Computer prints no legacy home full-access or grants block:\n{output}"
    );
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("file access: native"), "{access}");
    assert!(
        !access.contains("full access:"),
        "a native Local Computer ignores the legacy full-access setting: {access}"
    );

    drop(computer);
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

/// A `bot_update` answer from one Bot projection.
fn access_update_result(mut bot: serde_json::Value, owner: neha::id::Id) -> serde_json::Value {
    bot["user"] = serde_json::json!(owner);
    bot
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_local_grant_prints_native_access_like_bot_access() {
    use neha::surface::CommandCall;

    let ids = AccessIds::new();
    let AccessIds {
        owner,
        bot,
        home,
        granted,
        chat: _,
    } = ids;
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotUpdate(_) => Ok(access_update_result(
            access_bot(&ids, false, &[], &["/data/shared"]),
            ids.owner,
        )),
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
    let granted_text = granted.to_string();

    let output = run(
        &home_dir,
        &credential,
        &[
            "bot",
            "grant",
            &bot_text,
            "/data/shared",
            "--computer",
            &granted_text,
        ],
    );
    let expected = format!(
        "Bot {bot} (Scout)\n  home computer: {home} (native)\n  file access: native to the Local Computer's machine user\n  granted computer: {granted}\n    full access: off\n    grant /data/shared\n"
    );
    assert_eq!(output, expected);
    {
        let commands = commands.lock().unwrap();
        assert!(
            matches!(&commands[0], CommandCall::BotUpdate(update) if update.computer == Some(granted) && update.grant_add.as_deref() == Some("/data/shared")),
            "{commands:?}"
        );
        assert!(
            matches!(&commands[1], CommandCall::BotShow { bot: shown } if *shown == bot),
            "the access print reads the Home Computer back: {commands:?}"
        );
    }
    let access = run(&home_dir, &credential, &["bot", "access", &bot_text]);
    assert_eq!(access, output, "grant and access agree");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_local_revoke_prints_native_access_like_bot_access() {
    use neha::surface::CommandCall;
    use std::sync::atomic::{AtomicBool, Ordering};

    let ids = AccessIds::new();
    let AccessIds {
        owner,
        bot,
        home,
        granted,
        chat: _,
    } = ids;
    let updated = std::sync::Arc::new(AtomicBool::new(false));
    let state = std::sync::Arc::clone(&updated);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotShow { .. } => {
            let granted_grants: &[&str] = if state.load(Ordering::SeqCst) {
                &[]
            } else {
                &["/data/shared"]
            };
            Ok(access_show(
                access_bot(&ids, false, &[], granted_grants),
                access_computer(ids.home, ids.owner, "local", Some(false)),
            ))
        }
        CommandCall::BotUpdate(_) => {
            state.store(true, Ordering::SeqCst);
            Ok(access_update_result(
                access_bot(&ids, false, &[], &[]),
                ids.owner,
            ))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home_dir = directory.path().join("home");
    let credential = access_credential(directory.path(), &url, owner);
    let bot_text = bot.to_string();
    let granted_text = granted.to_string();

    let output = run(
        &home_dir,
        &credential,
        &[
            "bot",
            "revoke",
            &bot_text,
            "/data/shared",
            "--computer",
            &granted_text,
        ],
    );
    let expected = format!(
        "Bot {bot} (Scout)\n  home computer: {home} (native)\n  file access: native to the Local Computer's machine user\n  granted computer: {granted}\n    full access: off\n    grants: none\n"
    );
    assert_eq!(output, expected);
    {
        let commands = commands.lock().unwrap();
        assert!(
            matches!(&commands[0], CommandCall::BotShow { bot: shown } if *shown == bot),
            "the revoke reads the recorded grant first: {commands:?}"
        );
        assert!(
            matches!(&commands[1], CommandCall::BotUpdate(update) if update.computer == Some(granted) && update.grant_remove.as_deref() == Some("/data/shared")),
            "{commands:?}"
        );
        assert!(
            matches!(&commands[2], CommandCall::BotShow { bot: shown } if *shown == bot),
            "the access print reads the Home Computer back: {commands:?}"
        );
    }
    let access = run(&home_dir, &credential, &["bot", "access", &bot_text]);
    assert_eq!(access, output, "revoke and access agree");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_local_full_access_change_prints_native_access_like_bot_access() {
    use neha::surface::CommandCall;
    use std::sync::{Arc, Mutex};

    let ids = AccessIds::new();
    let AccessIds {
        owner,
        bot,
        home,
        granted,
        chat: _,
    } = ids;
    let full_access = Arc::new(Mutex::new(false));
    let state = Arc::clone(&full_access);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotUpdate(update) => {
            if let Some(value) = update.full_access {
                *state.lock().unwrap() = value;
            }
            let value = *state.lock().unwrap();
            Ok(access_update_result(
                access_bot(&ids, value, &[], &[]),
                ids.owner,
            ))
        }
        CommandCall::BotShow { .. } => {
            let value = *state.lock().unwrap();
            Ok(access_show(
                access_bot(&ids, value, &[], &[]),
                access_computer(ids.home, ids.owner, "local", Some(false)),
            ))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home_dir = directory.path().join("home");
    let credential = access_credential(directory.path(), &url, owner);
    let bot_text = bot.to_string();
    let expected = format!(
        "Bot {bot} (Scout)\n  home computer: {home} (native)\n  file access: native to the Local Computer's machine user\n  granted computer: {granted}\n    full access: off\n    grants: none\n"
    );

    let on = run(
        &home_dir,
        &credential,
        &["bot", "full-access", &bot_text, "on", "--yes"],
    );
    assert!(on.ends_with(&expected), "{on}");
    assert!(
        !on.lines()
            .any(|line| line.starts_with("  full access:") || line.starts_with("  grants:")),
        "a native Local Computer prints no legacy home full-access or grants block:\n{on}"
    );
    let off = run(
        &home_dir,
        &credential,
        &["bot", "full-access", &bot_text, "off"],
    );
    assert_eq!(off, expected);
    let access = run(&home_dir, &credential, &["bot", "access", &bot_text]);
    assert_eq!(access, expected, "full-access and access agree");
    {
        let commands = commands.lock().unwrap();
        let changes: Vec<_> = commands
            .iter()
            .filter_map(|command| match command {
                CommandCall::BotUpdate(update) => update.full_access,
                _ => None,
            })
            .collect();
        assert_eq!(changes, [true, false], "{commands:?}");
        assert_eq!(
            commands
                .iter()
                .filter(|command| matches!(command, CommandCall::BotShow { .. }))
                .count(),
            3,
            "each change reads the Home Computer back, and access reads it too: {commands:?}"
        );
    }
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fenced_hosted_or_ssh_home_keeps_the_legacy_access_block() {
    use neha::surface::CommandCall;

    for (kind, sandboxed) in [("local", Some(true)), ("hosted", None), ("ssh", None)] {
        let ids = AccessIds::new();
        let AccessIds {
            owner,
            bot,
            home,
            granted,
            chat: _,
        } = ids;
        let (url, _commands, space) = fake_space(move |command| match command {
            CommandCall::BotUpdate(_) => Ok(access_update_result(
                access_bot(&ids, false, &[], &["/data/shared"]),
                ids.owner,
            )),
            CommandCall::BotShow { .. } => Ok(access_show(
                access_bot(&ids, false, &[], &["/data/shared"]),
                access_computer(ids.home, ids.owner, kind, sandboxed),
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
        let granted_text = granted.to_string();

        let output = run(
            &home_dir,
            &credential,
            &[
                "bot",
                "grant",
                &bot_text,
                "/data/shared",
                "--computer",
                &granted_text,
            ],
        );
        let expected = format!(
            "Bot {bot} (Scout)\n  home computer: {home}\n    full access: off\n    grants: none\n  granted computer: {granted}\n    full access: off\n    grant /data/shared\n"
        );
        assert_eq!(output, expected, "a {kind} home keeps its legacy block");
        assert!(!output.contains("(native)"), "{kind}: {output}");
        assert!(!output.contains("file access: native"), "{kind}: {output}");
        space.abort();
    }
}
