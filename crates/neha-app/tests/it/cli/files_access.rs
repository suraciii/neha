//! Files, downloads, grants, run directories and full-access rules through the built CLI.

use super::*;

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
async fn a_write_outside_the_grants_waits_for_the_owner() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-grant-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-grant-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer workspace");
    let outside = outside_dir.path().join("outside.txt");
    let computer = bare_local_computer(directory, &base);
    approve_first_use(
        &computer.home,
        &computer.credential,
        &computer.chat,
        &script,
    );

    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "first",
        }),
    );
    script.say("I wrote it.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write outside"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("grant"), "{shown}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "first");

    // Always allow grants the folder; a later write runs without a card.
    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "second",
        }),
    );
    script.say("Second write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write again"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "second");

    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "third",
        }),
    );
    script.say("Third write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write once more"],
    );
    assert!(sent.contains("Third write."), "{sent}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "third");

    provider_task.abort();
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

    // A fresh Bot writes only its own folder: no full access, no grants.
    let access = run(
        &computer.home,
        &computer.credential,
        &["bot", "access", &computer.bot],
    );
    assert!(access.contains("full access: off"), "{access}");
    assert!(access.contains("grants: none"), "{access}");

    let granted_path = granted.to_str().unwrap().to_owned();
    let granted_access = run(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &granted_path],
    );
    assert!(
        granted_access.contains("full access: off"),
        "{granted_access}"
    );
    assert!(
        granted_access.contains(&format!("grant {granted_path}")),
        "{granted_access}"
    );

    // Granting the same folder twice is refused, and `bot show` prints the
    // same access lines.
    let duplicate = cli(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &granted_path],
    );
    assert!(!duplicate.status.success());
    let stderr = String::from_utf8_lossy(&duplicate.stderr);
    assert!(stderr.contains("already has a grant"), "stderr: {stderr}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(shown.contains("full access: off"), "{shown}");
    assert!(
        shown.contains(&format!("grant {granted_path}")),
        "`bot show` prints the same lines: {shown}"
    );

    // Turning full access on keeps the grants the Bot already has.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    assert!(
        full.contains(&format!("grant {granted_path}")),
        "a grant survives full access: {full}"
    );

    // Turning it off restores the fence without a prompt, grants included.
    let off = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "off"],
    );
    assert!(off.contains("full access: off"), "{off}");
    assert!(
        off.contains(&format!("grant {granted_path}")),
        "a grant survives turning full access off: {off}"
    );

    // A run's working directory is where its shell starts, and with the fence
    // back it is this run's own write root: the relative write below lands
    // there because the run named it, not because a grant covers it.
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

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_directory_is_writable_for_that_run_alone() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // Both folders sit outside `/tmp`, which the sandbox replaces with a fresh
    // tmpfs: what the writes below reach is what the host sees.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the run's directory");
    let work = directory.path().join("run-directory");
    std::fs::create_dir(&work).unwrap();
    let outside = outside_dir.path().join("outside.txt");
    let computer = local_computer(directory, &base, &script);

    // One run names its working directory: a relative shell write lands there
    // and asks for nothing, while a write to a folder outside it still asks.
    script.call(
        "shell",
        serde_json::json!({"command": "printf cwd > note.txt"}),
    );
    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "outside",
        }),
    );
    script.say("Both writes are done.");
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
            "write in the run's directory",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The shell wrote inside the run's directory without a card, so the run is
    // already past that action and waits on the one outside it.
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "cwd",
        "a relative write in the run's directory must reach the machine"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    assert!(
        shown.contains("shell (succeeded)"),
        "a write inside the run's directory asks for no card:\n{shown}"
    );

    // The waiting card names the write outside it, and the folder it needs.
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(card.contains("write_file"), "{card}");
    assert!(card.contains("grant"), "{card}");
    assert!(
        card.contains(outside.to_str().unwrap()),
        "the card names the write it would allow:\n{card}"
    );

    // One allow opens that folder for this action only, and the write lands.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("write_file (succeeded)"),
        "the allowed write must run:\n{shown}"
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");

    // The run's directory granted nothing that outlives the run.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains("grants: none"),
        "a run's directory is no grant:\n{shown}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_name_that_ends_in_a_space_keeps_its_name() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-space-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    // `logs` and `logs ` are two folders. The Space trims and folds a raw path
    // at the edge where the User typed it; every layer after that must keep
    // each component exactly, or the write below lands in the other folder.
    let scratch = tempfile::Builder::new()
        .prefix("neha-e2e-space-name-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer's own folders");
    let plain = scratch.path().join("logs");
    let spaced = scratch.path().join("logs ");
    std::fs::create_dir(&plain).unwrap();
    std::fs::create_dir(&spaced).unwrap();
    // A trailing `.` keeps the space inside the string while the User types
    // it: the Space trims the raw path at its boundary and folds the `.` away,
    // so this spelling names the folder whose name ends in a space.
    let spaced_spelling = format!("{}/.", spaced.display());
    let computer = local_computer(directory, &base, &script);

    // A run's working directory keeps its name.
    script.call("shell", serde_json::json!({"command": "pwd > where.txt"}));
    script.say("I worked in the folder.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            &spaced_spelling,
            "where are you?",
        ],
    );
    assert!(sent.contains("I worked in the folder"), "{sent}");
    let written = spaced.join("where.txt");
    wait_until("the shell to write in the folder with the space", || {
        written.exists()
    });
    assert_eq!(
        std::fs::read_to_string(&written)
            .unwrap()
            .trim_end_matches('\n'),
        spaced.to_str().unwrap(),
        "the run works in the folder its name shows"
    );
    assert!(
        !plain.join("where.txt").exists(),
        "the folder whose name has no space must stay untouched"
    );

    // A granted folder keeps its name the same way.
    let granted = run(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &spaced_spelling],
    );
    assert!(
        granted.contains(&format!("grant {}", spaced.display())),
        "the grant keeps the folder's name: {granted}"
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf granted > '{}'/granted.txt", spaced.display())}),
    );
    script.say("The grant let me write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "write in the granted folder",
        ],
    );
    assert!(sent.contains("The grant let me write"), "{sent}");
    assert_eq!(
        std::fs::read_to_string(spaced.join("granted.txt")).unwrap(),
        "granted"
    );
    assert!(
        !plain.join("granted.txt").exists(),
        "the grant must not open the folder whose name has no space"
    );
    // A rule for the recorded directory matches a relative path resolved
    // against it, and the card shows that directory. The daemon receives the
    // action only after the answer.
    let rule = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "write_file",
            "--path-prefix",
            &format!("{}/.", spaced.display()),
        ],
    );
    assert!(rule.contains("write_file"), "{rule}");
    script.call(
        "write_file",
        serde_json::json!({"path": "asked.txt", "content": "asked"}),
    );
    script.say("The rule let me ask.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            &spaced_spelling,
            "write with a rule",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);
    assert!(
        !spaced.join("asked.txt").exists(),
        "an action the rule asks about must not reach the daemon before the answer"
    );
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(card.contains("write_file"), "{card}");
    assert!(
        card.contains(&format!("{}/asked.txt", spaced.display())),
        "the card shows the recorded directory: {card}"
    );
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        std::fs::read_to_string(spaced.join("asked.txt")).unwrap(),
        "asked"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_access_writes_outside_the_workspace_until_it_is_turned_off() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-full-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-full-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer workspace");
    let outside = outside_dir.path().join("outside.txt");
    let computer = bare_local_computer(directory, &base);

    // Full access starts no sandbox, but the first use of this Computer is
    // still the owner's to allow.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf free > {}", outside.display())}),
    );
    script.say("The write reached the machine.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write outside"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        card.contains("first_use_local"),
        "full access still asks for the first use:\n{card}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("shell (succeeded)"),
        "the shell must run without a sandbox:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "free",
        "the write must reach the machine outside the Workspace"
    );

    // Turning full access off puts the fence back: the same write is refused,
    // and a shell names no folder a card could grant.
    let off = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "off"],
    );
    assert!(off.contains("full access: off"), "{off}");
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf fenced > {}", outside.display())}),
    );
    script.say("The fence is back.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "write outside again",
        ],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "a fenced write asks for no card:\n{sent}"
    );
    assert!(sent.contains("The fence is back."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("shell (failed)"),
        "the sandbox must refuse the write:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "free",
        "the refused write must not reach the machine"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}

#[test]
fn a_bot_owner_manages_file_access_from_the_cli() {
    if !local_computer_ready() {
        return;
    }
    // File access belongs to a Local Computer: a new Bot defaults to Hosted,
    // which has only its Workspace and refuses access changes, so this Bot
    // names the Local Computer. The provider is never called here.
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let base = computer.path().to_path_buf();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let bot = computer.bot.clone();

    // A grant names an absolute folder: a relative path and a `..` climb are
    // refused. The client does not check this machine's filesystem, because
    // the folder belongs to the Computer that runs the Bot.
    let shared = base.join("shared");
    std::fs::create_dir(&shared).unwrap();
    let shared_path = shared.to_str().unwrap().to_owned();
    let bad = ["shared".to_owned(), format!("{shared_path}/../shared")];
    for bad in &bad {
        let refused = cli(&home, &credential, &["bot", "grant", &bot, bad]);
        assert!(!refused.status.success(), "accepted {bad}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("absolute") || stderr.contains("`..`"),
            "{bad}: stderr: {stderr}"
        );
    }

    // A folder that is not on the client's machine is still a valid grant:
    // the Computer resolves it when it opens the write root.
    let elsewhere = base.join("on-the-computer");
    let elsewhere_path = elsewhere.to_str().unwrap().to_owned();
    let granted_elsewhere = run(&home, &credential, &["bot", "grant", &bot, &elsewhere_path]);
    assert!(
        granted_elsewhere.contains(&format!("grant {elsewhere_path}")),
        "{granted_elsewhere}"
    );
    let revoked_elsewhere = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, &elsewhere_path],
    );
    assert!(
        !revoked_elsewhere.contains(&format!("grant {elsewhere_path}")),
        "{revoked_elsewhere}"
    );

    // The first grant is stored, and the Bot reports it.
    let granted = run(&home, &credential, &["bot", "grant", &bot, &shared_path]);
    assert!(granted.contains("full access: off"), "{granted}");
    assert!(
        granted.contains(&format!("grant {shared_path}")),
        "{granted}"
    );

    // Taking a grant the Bot never had is refused.
    let never = "/var/tmp/never-granted";
    let refused = cli(&home, &credential, &["bot", "revoke", &bot, never]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains(&format!("the Bot has no grant for {never}")),
        "stderr: {stderr}"
    );

    // `on` keeps the grants and `off` restores the fence without a prompt.
    let on = run(
        &home,
        &credential,
        &["bot", "full-access", &bot, "on", "--yes"],
    );
    assert!(on.contains("full access: on"), "{on}");
    assert!(on.contains(&format!("grant {shared_path}")), "{on}");
    let off = run(&home, &credential, &["bot", "full-access", &bot, "off"]);
    assert!(off.contains("full access: off"), "{off}");
    assert!(off.contains(&format!("grant {shared_path}")), "{off}");

    // Revoking names the folder the way the grant stored it.
    let revoked = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, &format!("{shared_path}/")],
    );
    assert!(revoked.contains("grants: none"), "{revoked}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("grants: none"), "{access}");

    // A run that is not a terminal must say `--yes` before the sandbox goes.
    let refused = cli(&home, &credential, &["bot", "full-access", &bot, "on"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("--yes"), "stderr: {stderr}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: off"), "{access}");

    // A symlink on this machine is just a path: the grant stores the path as
    // typed, because the folder it names may be on the Computer, and revoking
    // the same path takes that grant away.
    let real = base.join("real-folder");
    std::fs::create_dir(&real).unwrap();
    let link = base.join("linked-folder");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let link_path = link.to_str().unwrap().to_owned();
    let symlinked = run(&home, &credential, &["bot", "grant", &bot, &link_path]);
    assert!(
        symlinked.contains(&format!("grant {link_path}")),
        "a grant stores the path as typed: {symlinked}"
    );
    let revoked = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, link.to_str().unwrap()],
    );
    assert!(
        revoked.contains("grants: none"),
        "the same symlink revokes its grant: {revoked}"
    );

    // A granted folder may become a symlink to another granted folder after
    // it was recorded. Revoking the recorded path takes that grant away, not
    // the folder the link now names.
    let first_folder = base.join("first-folder");
    let second_folder = base.join("second-folder");
    std::fs::create_dir(&first_folder).unwrap();
    std::fs::create_dir(&second_folder).unwrap();
    let first_path = first_folder.to_str().unwrap().to_owned();
    let second_path = second_folder.to_str().unwrap().to_owned();
    for path in [&first_path, &second_path] {
        let granted = run(&home, &credential, &["bot", "grant", &bot, path]);
        assert!(granted.contains(&format!("grant {path}")), "{granted}");
    }
    std::fs::rename(&first_folder, base.join("moved-folder")).unwrap();
    std::os::unix::fs::symlink(&second_folder, &first_folder).unwrap();
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &first_path]);
    assert!(
        revoked.contains(&format!("grant {second_path}")),
        "the other grant must survive: {revoked}"
    );
    assert!(
        !revoked.contains(&format!("grant {first_path}")),
        "the recorded grant is removed, not the link's target: {revoked}"
    );

    // `logs` and `logs ` are two folders the record may show. A revoke names
    // the exact spelling it is given, so a trailing space cannot take the
    // grant for the folder beside it.
    let plain_folder = base.join("logs");
    let spaced_folder = base.join("logs ");
    std::fs::create_dir(&plain_folder).unwrap();
    std::fs::create_dir(&spaced_folder).unwrap();
    let plain_path = plain_folder.to_str().unwrap().to_owned();
    let spaced_path = spaced_folder.to_str().unwrap().to_owned();
    let spaced_spelling = format!("{spaced_path}/.");
    for path in [&plain_path, &spaced_spelling] {
        let granted = run(&home, &credential, &["bot", "grant", &bot, path]);
        assert!(granted.contains("grant "), "{granted}");
    }
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &spaced_path]);
    assert!(
        revoked.contains(&format!("grant {plain_path}")),
        "the folder without the space keeps its grant: {revoked}"
    );
    assert!(
        !revoked.contains(&format!("grant {spaced_path}\n")),
        "the exact spelling removes the folder with the space: {revoked}"
    );
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &plain_path]);
    assert!(
        !revoked.contains(&format!("grant {plain_path}\n")),
        "the folder without the space is removed by its own name: {revoked}"
    );
    assert!(
        revoked.contains(&format!("grant {second_path}")),
        "only the earlier grant remains: {revoked}"
    );

    // Two grants that arrive together both survive: each command adds to the
    // list the Space holds instead of writing back a stale copy.
    let concurrent_first = base.join("concurrent-a");
    let concurrent_second = base.join("concurrent-b");
    std::fs::create_dir(&concurrent_first).unwrap();
    std::fs::create_dir(&concurrent_second).unwrap();
    let spawn_grant = |path: &Path| {
        Command::new(BIN)
            .args(["bot", "grant", &bot, path.to_str().unwrap()])
            .env("NEHA_HOME", &home)
            .env("NEHA_CREDENTIAL", &credential)
            .env("NEHA_PASSWORD", PASSWORD)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("neha runs")
    };
    let first_grant = spawn_grant(&concurrent_first);
    let second_grant = spawn_grant(&concurrent_second);
    let first_output = first_grant.wait_with_output().unwrap();
    let second_output = second_grant.wait_with_output().unwrap();
    assert!(
        first_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first_output.stderr)
    );
    assert!(
        second_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second_output.stderr)
    );
    let access = run(&home, &credential, &["bot", "access", &bot]);
    for path in [&concurrent_first, &concurrent_second] {
        assert!(
            access.contains(&format!("grant {}", path.display())),
            "a concurrent grant must survive: {access}"
        );
    }

    drop(computer);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_access_is_fixed_when_it_starts() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-pinned-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    // The writes land in a folder of their own: the fixture's directory holds
    // the hidden session directory, and a grant may not contain a hidden path.
    let outside_directory = tempfile::Builder::new()
        .prefix("neha-e2e-pinned-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside /tmp");
    let outside = outside_directory.path().join("outside.txt");
    let outside_again = outside_directory.path().join("outside-again.txt");
    let outside_next = outside_directory.path().join("outside-next.txt");
    let computer = bare_local_computer(directory, &base);

    // The run asks twice: the first write is allowed once, and the second is
    // another card while the run's access stays the one it began with.
    script.call(
        "write_file",
        serde_json::json!({"path": outside.to_string_lossy(), "content": "one"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": outside_again.to_string_lossy(), "content": "two"}),
    );
    script.say("Both writes are done.");
    // The next run starts after the access changed.
    script.call(
        "write_file",
        serde_json::json!({"path": outside_next.to_string_lossy(), "content": "three"}),
    );
    script.say("The next run ran with full access.");

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write twice"],
    );
    let (run_id, first_approval) = waiting_run(&sent);

    // The owner turns full access on while the run waits on the first card.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &first_approval],
    );
    wait_until("the allowed write to land", || outside.exists());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "one");

    // The pinned access still fences the run, so the second write asks again
    // although the Bot's current access is full.
    let second_approval = wait_for_approval_of_run(&computer.home, &computer.credential, &run_id);
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &second_approval],
    );
    assert!(
        card.contains("grant"),
        "the run's pinned access asks for the folder:\n{card}"
    );
    assert!(
        card.contains(outside_again.to_str().unwrap()),
        "the card names the second write:\n{card}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &second_approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("Both writes are done") || shown.contains("  reply "),
        "{shown}"
    );
    wait_until("the second allowed write to land", || {
        outside_again.exists()
    });
    assert_eq!(std::fs::read_to_string(&outside_again).unwrap(), "two");

    // A run that starts after the change uses full access: no card again.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write once more"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the next run starts with the new access:\n{sent}"
    );
    assert!(
        sent.contains("The next run ran with full access."),
        "{sent}"
    );
    wait_until("the next run's write to land", || outside_next.exists());
    assert_eq!(std::fs::read_to_string(&outside_next).unwrap(), "three");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_directory_is_shown_normalized_and_cannot_climb() {
    if !local_computer_ready() {
        return;
    }
    // A run directory is a Local Computer's write root; a Hosted Computer
    // works only in its Workspace and refuses one (covered by the Hosted run
    // tests), so this run names the Local Computer.
    let (base, provider_task) = fake_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-")
        .tempdir_in("/var/tmp")
        .expect("the run-directory test needs a writable /var/tmp outside /tmp");
    let computer = bare_local_computer(directory, &base);
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();

    // A directory that climbs with `..` or is not absolute is refused where
    // the run is made, not recorded and handed to the Computer.
    for refused in ["/var/tmp/../etc", "relative/dir"] {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--cwd", refused, "where"],
        );
        assert!(!output.status.success(), "accepted {refused}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("`..`") || stderr.contains("absolute"),
            "{refused}: stderr: {stderr}"
        );
    }

    // The accepted directory is shown in the one form the Space recorded.
    let sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            "/var//tmp/./run",
            "where",
        ],
    );
    assert!(
        sent.contains("  cwd /var/tmp/run"),
        "the send shows the granted directory:\n{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains("  cwd /var/tmp/run"),
        "run show names the granted directory:\n{shown}"
    );

    // The CLI validates this spelling but sends it raw. The Space folds the
    // trailing `/.` once and keeps the component's trailing space.
    let spaced_spelling = "/var/tmp/neha-cwd-logs /.";
    let spaced = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            spaced_spelling,
            "where",
        ],
    );
    assert!(
        spaced.contains("  cwd /var/tmp/neha-cwd-logs "),
        "the send keeps the trailing-space directory:\n{spaced}"
    );
    let spaced_run = first_word(&field(&spaced, "run "));
    let shown = run(&home, &credential, &["run", "show", &spaced_run]);
    assert!(
        shown.contains("  cwd /var/tmp/neha-cwd-logs "),
        "run show keeps the same directory:\n{shown}"
    );

    drop(computer);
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
    assert!(access.contains("full access: off"), "{access}");

    // Answering yes turns it on.
    let mut tty = TtyCli::spawn(&home, &credential, &["bot", "full-access", &bot, "on"]);
    tty.expect_containing("saved pairing");
    tty.answer("yes");
    let (ok, output) = tty.finish();
    assert!(ok, "the confirmed command must finish:\n{output}");
    assert!(output.contains("Type yes to confirm"), "{output}");
    assert!(output.contains("full access: on"), "{output}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: on"), "{access}");

    drop(computer);
}
