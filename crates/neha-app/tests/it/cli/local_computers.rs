//! Local Computer runs, pairing, workspace rules, offline queues and moves through the built CLI.

use super::*;

/// Rewrites every saved Space URL in a pairing file to `new_url` so a test can
/// restart a Space or substitute a local WebSocket fixture on an ephemeral port
/// without racing to rebind an old port.
fn repoint_computer_space_url(config_path: &Path, new_url: &str) {
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(config_path).expect("the saved pairing"))
            .expect("the pairing JSON");
    if let Some(spaces) = saved
        .get_mut("spaces")
        .and_then(serde_json::Value::as_array_mut)
    {
        for space in spaces {
            space["space_url"] = serde_json::json!(new_url);
        }
    }
    std::fs::write(
        config_path,
        serde_json::to_vec_pretty(&saved).expect("the pairing JSON"),
    )
    .expect("write repointed pairing");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn local_capture_reads_the_virtual_display_and_stops_when_it_goes_dark() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    if ["Xvnc", "xsetroot"]
        .iter()
        .any(|program| Command::new(program).arg("-help").output().is_err())
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut display = tokio::process::Command::new("Xvnc")
        .args([
            "-displayfd",
            "1",
            "-nolisten",
            "tcp",
            "-rfbport",
            "-1",
            "-rfbunixpath",
        ])
        .arg(dir.path().join("rfb.sock"))
        .args(["-geometry", "64x48", "-depth", "24", "-noreset"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut n = String::new();
        tokio::io::BufReader::new(display.stdout.take().unwrap())
            .read_line(&mut n)
            .await
            .unwrap();
        let name = format!(":{}", n.trim().parse::<u16>().unwrap());
        let paint = |color| {
            assert!(
                Command::new("xsetroot")
                    .args(["-display", &name, "-solid", color])
                    .status()
                    .unwrap()
                    .success()
            )
        };
        paint("red");
        let mut capture = tokio::process::Command::new(BIN)
            .args(["computer", "capture-screen"])
            .env("DISPLAY", &name)
            .env("TOKIO_WORKER_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = capture.stdin.take().unwrap();
        let mut output = capture.stdout.take().unwrap();
        input.write_u8(1).await.unwrap();
        assert_eq!(
            (
                output.read_u32().await.unwrap(),
                output.read_u32().await.unwrap()
            ),
            (64, 48)
        );
        let size = output.read_u32().await.unwrap() as usize;
        assert!(size <= neha_computer::picture::MAX_PICTURE_BYTES);
        let mut jpeg = vec![0; size];
        output.read_exact(&mut jpeg).await.unwrap();
        let picture = neha_computer::picture::from_jpeg(jpeg).unwrap();
        assert!(!neha_computer::picture::is_black(&picture));
        paint("black");
        input.write_u8(1).await.unwrap();
        assert!(!capture.wait().await.unwrap().success());
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
    })
    .await
    .expect("the virtual display answers bounded frame requests");
    display.kill().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_display_allows_the_computer_to_connect_without_a_screen() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session/credential.json");
    let (_server, url) = space_with_admin(directory.path(), None);
    let machine = MachineEnv::under(&home, &directory.path().join("machine"));
    let paired = computer_command(
        &machine,
        &credential,
        &["computer", "pair", "--space", &url, "--yes"],
    );
    assert!(paired.status.success());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // X11 uses TCP port 6000 plus the display number.
    let display = listener.local_addr().unwrap().port() - 6000;
    let mut command = Command::new(BIN);
    machine.apply(&mut command);
    command
        .args(["computer", "run"])
        .env("DISPLAY", format!("127.0.0.1:{display}"));
    let mut daemon = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        let (mut silent, _) = listener.accept().await.unwrap();
        // Hold the setup reply forever. The daemon reaps its probe, so this
        // peer observes EOF and the Space can acknowledge the greeting.
        let mut setup = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut silent, &mut setup)
            .await
            .unwrap();
        assert!(!setup.is_empty());
        let signed_in = neha_app::client::test_support::load_credential_from(&credential).unwrap();
        loop {
            let views: Vec<neha_record::state::ComputerView> = neha_app::client::command_typed(
                &signed_in,
                neha::surface::CommandCall::ComputerList,
            )
            .await
            .unwrap();
            let local = views.iter().find(|c| c.kind == "local").unwrap();
            if local.online {
                assert!(!local.screen);
                assert_eq!(local.permissions[0].state, "unknown");
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("an unresponsive X11 display must not hold the Computer offline");
    daemon.kill().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_runs_on_a_local_computer() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // The scratch space sits outside `/tmp`, so the sandbox's fresh `/tmp`
    // cannot mask a configuration directory its hidden-root mounts failed to
    // hide: the shell assertion below is about the hidden root itself.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-local-")
        .tempdir_in("/var/tmp")
        .expect("the credential test needs a writable /var/tmp outside /tmp");
    let computer = local_computer(directory, &base, &script);
    // A shell in the Bot's folder writes a file there; another command reads a
    // path outside the folder, as the machine's user can.
    script.call(
        "shell",
        serde_json::json!({"command": "pwd; echo hi > a.txt"}),
    );
    script.say("The work ran in my own folder.");
    script.call("shell", serde_json::json!({"command": "cat /etc/hostname"}));
    script.say("I read the whole machine.");
    let folder = computer.workspace.join("Scout");

    // Pairing without a code admitted this machine as a Local Computer.
    assert!(
        computer.paired.contains(&format!(
            "Paired Computer {} with {}.",
            computer.computer, computer.url
        )),
        "{}",
        computer.paired
    );
    // The Bot was created on the paired Local Computer by default, and its
    // folder sits under the machine user's default Workspace root.
    assert_eq!(field(&computer.created, "Computer:"), computer.computer);
    assert_eq!(
        computer.workspace,
        std::fs::canonicalize(computer.machine.saved_workspace(&computer.url)).unwrap(),
        "the Local Workspace root defaults to this Space's own root"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains(&format!(
            "Computer: {} (Local, online: true)",
            computer.computer
        )),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("Working directory: {}", folder.display())),
        "bot show names the Bot's folder in the Local Computer's Workspace:\n{shown}"
    );

    // A relative path names the Bot's own folder: that is its working
    // directory and the file lands in its folder on the machine.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "where do you work?",
        ],
    );
    assert!(sent.contains("The work ran in my own folder."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains(folder.to_str().unwrap()),
        "the shell must run in the Bot's folder:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("a.txt")).unwrap(),
        "hi\n",
        "a relative write must land in the Bot's folder on the machine"
    );

    // Reading the whole machine is allowed: `cat /etc/hostname` prints the
    // machine's own hostname, not one the sandbox made up.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "cat /etc/hostname",
        ],
    );
    assert!(sent.contains("I read the whole machine."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    let hostname = std::fs::read_to_string("/etc/hostname").expect("this machine has a hostname");
    assert!(
        shown.contains(hostname.trim()),
        "a Bot must read outside its folder:\n{shown}"
    );

    // The channel credential in the Computer's configuration directory is out
    // of the built-in file tools' reach. The shell runs with the machine
    // user's own rights, so reading the file from a shell is the same reach
    // the owner has when they run a program themselves.
    let config_path = computer.machine.config_path();
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    assert_eq!(config["version"], 2, "the pairing file is version 2");
    let spaces = config["spaces"].as_array().expect("spaces is an array");
    assert_eq!(spaces.len(), 1, "this machine serves one Space");
    let token = spaces[0]["token"]
        .as_str()
        .expect("the config holds a token");
    assert!(!token.is_empty(), "the daemon stores its channel token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&config_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the config is private to the machine user"
        );
    }
    script.call(
        "read_file",
        serde_json::json!({"path": config_path.to_str().unwrap()}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("cat {}", config_path.display())}),
    );
    script.say("The configuration is out of reach.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "read the config"],
    );
    assert!(
        sent.contains("The configuration is out of reach."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("the path is hidden from this Computer"),
        "the file tool must refuse the configuration directory:\n{shown}"
    );
    assert!(
        shown.contains("read_file (failed)"),
        "the file tool read must fail:\n{shown}"
    );
    assert!(
        shown.contains("shell (succeeded)"),
        "a native shell reads the machine user's own files:\n{shown}"
    );
    assert!(
        shown.contains(token),
        "the shell prints the file it read:\n{shown}"
    );
    // The host file is still there, private to the machine user.
    assert!(config_path.is_file(), "the config stays on the host");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_computer_pairs_without_a_code_and_takes_a_bot_on_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // Pairing is zero-code: it printed the Computer it admitted, saved the
    // configuration privately, and spent the Space's one-use ticket.
    assert!(
        computer.paired.contains(&format!(
            "Paired Computer {} with {}.",
            computer.computer, computer.url
        )),
        "{}",
        computer.paired
    );
    assert!(
        !computer.paired.contains("Pairing code:"),
        "zero-code pairing prints no code: {}",
        computer.paired
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(computer.machine.config_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the saved pairing is private to the machine user"
        );
    }
    assert!(
        space_tickets(&computer.home).is_empty(),
        "pairing spends the Space's one-use ticket"
    );

    // An explicit Local Computer lands the Bot on the paired Computer, whose
    // listing and `bot show` name it as Local and say where it works.
    assert_eq!(field(&computer.created, "Computer:"), computer.computer);

    // Pairing the machine does not change the default: a Bot created without
    // a Computer still gets its own Hosted one.
    let default = run(
        &computer.home,
        &computer.credential,
        &["bot", "create", "Default"],
    );
    let default_bot = first_word(&field(&default, "Created Bot "));
    assert_ne!(
        field(&default, "Computer:"),
        computer.computer,
        "a paired Local Computer is not the default"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &default_bot],
    );
    assert!(shown.contains("(Hosted, online: true)"), "{shown}");
    assert!(
        computer.listed.lines().any(|line| {
            line.starts_with(&format!("{}  ", computer.computer))
                && line.contains("  local  ")
                && line.contains("  online  ")
        }),
        "`computer list` shows the Local Computer online: {}",
        computer.listed
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains(&format!(
            "Computer: {} (Local, online: true)",
            computer.computer
        )),
        "{shown}"
    );
    // A Local Computer names its Workspace and the Bot's locked folder.
    let folder = computer.workspace.join("Scout");
    assert!(
        shown.contains(&format!("Working directory: {}", folder.display())),
        "bot show names the Bot's folder in the Computer's Workspace:\n{shown}"
    );

    // A relative write lands in the Bot's folder under the default Workspace
    // root of a Local Space: `$HOME/.neha/local/Scout`.
    script.call(
        "shell",
        serde_json::json!({"command": "pwd; echo hi > a.txt"}),
    );
    script.say("I work under the default Workspace root.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "where do you work?",
        ],
    );
    assert!(
        sent.contains("I work under the default Workspace root."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains(folder.to_str().unwrap()),
        "the shell runs in the default Bot folder:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("a.txt")).unwrap(),
        "hi\n",
        "the write lands in {}",
        folder.display()
    );
    assert_eq!(
        computer.workspace,
        std::fs::canonicalize(computer.machine.user_home.join(".neha/local")).unwrap(),
        "a Local Space's default Workspace root is $HOME/.neha/local"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_update_moves_a_local_workspace_and_a_restart_keeps_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    let moved = computer.path().join("moved-workspace");
    let updated = run(
        &computer.home,
        &computer.credential,
        &[
            "computer",
            "update",
            &computer.computer,
            "--working-dir",
            moved.to_str().unwrap(),
        ],
    );
    let canonical =
        std::fs::canonicalize(&moved).expect("computer update creates the working directory");
    assert!(
        updated.contains(&format!("Working directory: {}", canonical.display())),
        "{updated}"
    );
    assert_eq!(
        std::fs::canonicalize(computer.machine.saved_workspace(&computer.url)).unwrap(),
        canonical,
        "computer.json records the new working directory"
    );

    // The next Run works in the new directory, inside the Bot's locked folder.
    script.call("shell", serde_json::json!({"command": "pwd"}));
    script.say("I moved.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "where now?"],
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    let folder = canonical.join("Scout");
    assert!(
        shown.contains(folder.to_str().unwrap()),
        "the next Run works in the new working directory:\n{shown}"
    );

    // Restarting the daemon keeps the new directory instead of the one saved
    // when the machine paired.
    let computer_id = computer.computer.clone();
    let LocalComputer {
        daemon,
        _server,
        home,
        credential,
        machine,
        directory,
        ..
    } = computer;
    drop(daemon);
    let mut restarted = ComputerDaemon::spawn(&machine, &credential, &["computer", "run"]);
    restarted.expect_line(&format!("Working directory: {}", canonical.display()));
    let listed = wait_for_computer_online(&home, &credential, &computer_id);
    assert!(
        listed.contains(canonical.to_str().unwrap()),
        "the restarted daemon reports the new working directory:\n{listed}"
    );
    drop(restarted);
    drop(_server);
    drop(directory);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_update_changes_the_background_limit_live_and_a_restart_keeps_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    let listed_limit = |home: &Path, credential: &Path| -> serde_json::Value {
        let listed = run(home, credential, &["computer", "list", "--json"]);
        let views: Vec<serde_json::Value> =
            serde_json::from_str(&listed).expect("computer list --json is JSON");
        views
            .into_iter()
            .find(|view| view["id"] == computer.computer.as_str())
            .expect("the Local Computer is listed")
    };
    let initial = listed_limit(&computer.home, &computer.credential);
    assert_eq!(initial["max_background_processes"], 20);
    assert_eq!(initial["max_background_processes_pinned"], false);

    // A running background process must survive every live limit change.
    script.call(
        "process_start",
        serde_json::json!({
            "command": "sleep 300",
            "background": true,
            "label": "hot-limit",
        }),
    );
    script.say("Sleeper started.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "start a sleeper"],
    );
    assert!(sent.contains("Sleeper started."), "{sent}");
    let listed_process = |home: &Path, credential: &Path| -> serde_json::Value {
        let listed = run(
            home,
            credential,
            &[
                "computer",
                "process",
                "list",
                "--computer",
                &computer.computer,
                "--json",
            ],
        );
        serde_json::from_str(&listed).expect("process list --json is JSON")
    };
    let initial_processes = listed_process(&computer.home, &computer.credential);
    let sleeper = initial_processes["sessions"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["label"] == "hot-limit"))
        .expect("the sleeper is listed");
    let sleeper_id = sleeper["session_id"]
        .as_str()
        .expect("the sleeper has a session id")
        .to_owned();
    assert_eq!(sleeper["status"], "running");
    assert_eq!(initial_processes["computer_background_limit"], 20);

    let updated = run(
        &computer.home,
        &computer.credential,
        &[
            "computer",
            "update",
            &computer.computer,
            "--max-background-processes",
            "25",
        ],
    );
    assert!(
        updated.contains("Background process limit: 25"),
        "{updated}"
    );
    assert_eq!(
        listed_limit(&computer.home, &computer.credential)["max_background_processes"],
        25
    );
    let after_raise = listed_process(&computer.home, &computer.credential);
    assert_eq!(after_raise["computer_background_limit"], 25);
    assert_eq!(
        after_raise["sessions"]
            .as_array()
            .and_then(|rows| rows
                .iter()
                .find(|row| row["session_id"] == sleeper_id.as_str()))
            .map(|row| row["status"].clone()),
        Some(serde_json::json!("running")),
        "raising the limit leaves the running process untouched"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(computer.machine.config_path()).unwrap()).unwrap();
    assert_eq!(
        saved["spaces"][0]["max_background_processes"], 25,
        "computer.json stores the new limit"
    );

    // Resetting to default returns the saved record to its omitted shape.
    let reset = run(
        &computer.home,
        &computer.credential,
        &[
            "computer",
            "update",
            &computer.computer,
            "--max-background-processes",
            "default",
        ],
    );
    assert!(reset.contains("Background process limit: 20"), "{reset}");
    let after_reset = listed_process(&computer.home, &computer.credential);
    assert_eq!(after_reset["computer_background_limit"], 20);
    assert_eq!(
        after_reset["sessions"]
            .as_array()
            .and_then(|rows| rows
                .iter()
                .find(|row| row["session_id"] == sleeper_id.as_str()))
            .map(|row| row["status"].clone()),
        Some(serde_json::json!("running")),
        "lowering the limit leaves the running process untouched"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(computer.machine.config_path()).unwrap()).unwrap();
    assert!(
        saved["spaces"][0].get("max_background_processes").is_none(),
        "the default omits the field: {saved}"
    );
    run(
        &computer.home,
        &computer.credential,
        &[
            "computer",
            "update",
            &computer.computer,
            "--max-background-processes",
            "25",
        ],
    );

    // A restarted daemon keeps the saved limit.
    let LocalComputer {
        daemon,
        _server,
        home,
        credential,
        machine,
        workspace,
        computer: computer_id,
        directory,
        ..
    } = computer;
    drop(daemon);
    let mut restarted = ComputerDaemon::spawn(&machine, &credential, &["computer", "run"]);
    restarted.expect_line(&format!("Working directory: {}", workspace.display()));
    wait_for_computer_online(&home, &credential, &computer_id);
    let listed = run(&home, &credential, &["computer", "list", "--json"]);
    let views: Vec<serde_json::Value> = serde_json::from_str(&listed).unwrap();
    let view = views
        .into_iter()
        .find(|view| view["id"] == computer_id.as_str())
        .expect("the restarted Local Computer is listed");
    assert_eq!(view["max_background_processes"], 25);
    assert_eq!(view["max_background_processes_pinned"], false);
    drop(restarted);

    // A launch option pins the limit for that run and refuses live changes.
    let mut pinned = ComputerDaemon::spawn(
        &machine,
        &credential,
        &["computer", "run", "--max-background-processes", "7"],
    );
    pinned.expect_line(&format!("Working directory: {}", workspace.display()));
    wait_for_computer_online(&home, &credential, &computer_id);
    let listed = run(&home, &credential, &["computer", "list", "--json"]);
    let views: Vec<serde_json::Value> = serde_json::from_str(&listed).unwrap();
    let view = views
        .into_iter()
        .find(|view| view["id"] == computer_id.as_str())
        .expect("the pinned Local Computer is listed");
    assert_eq!(view["max_background_processes"], 7);
    assert_eq!(view["max_background_processes_pinned"], true);
    let refused = computer_command(
        &machine,
        &credential,
        &[
            "computer",
            "update",
            &computer_id,
            "--max-background-processes",
            "25",
        ],
    );
    let refusal = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(!refused.status.success(), "{refusal}");
    assert!(refusal.contains("pinned by its launch option"), "{refusal}");
    drop(pinned);
    drop(_server);
    drop(directory);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_on_a_local_computer_writes_outside_its_folder_natively() {
    if !local_computer_ready() {
        return;
    }
    // The workspace sits outside `/tmp`: a relative write reaches this host
    // folder, which is what a native Local Computer runs against.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-native-")
        .tempdir_in("/var/tmp")
        .expect("the native write test needs a writable /var/tmp outside /tmp");
    let (base, script, provider_task) = scripted_provider().await;
    let computer = local_computer(directory, &base, &script);
    script.call(
        "shell",
        serde_json::json!({"command": "echo bad > ../escaped.txt"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": "../escaped.txt", "content": "bad"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": "inside.txt", "content": "inside"}),
    );
    script.say("Done trying.");
    let folder = computer.workspace.join("Scout");
    let escaped = computer.workspace.join("escaped.txt");

    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "try to write outside",
        ],
    );
    assert!(sent.contains("Done trying."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("shell (succeeded)"),
        "a native shell writes outside the Bot's folder:\n{shown}"
    );
    assert!(
        shown.contains("write_file (succeeded)"),
        "a native file tool writes outside the Bot's folder:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&escaped).unwrap(),
        "bad",
        "the write outside the Bot's folder reaches the machine: {}",
        escaped.display()
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("inside.txt")).unwrap(),
        "inside",
        "the write inside the Bot's folder reaches the machine"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_waits_while_a_local_computer_is_offline() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);

    // The daemon stops, and the Space shows the Computer offline.
    computer.daemon.kill();
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);

    // A Message to a Bot on the offline Computer stays queued, and the command
    // keeps waiting instead of failing.
    script.say("Yes, I am back.");
    let (mut send, lines, _) = spawn_cli(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "are you there?"],
    );
    let mut output = String::new();
    read_until(&lines, &mut output, "queued (position 1)");
    assert!(
        send.try_wait().unwrap().is_none(),
        "the send must keep waiting on the queued run:\n{output}"
    );

    // Starting the daemon again reconnects the Computer, and the run goes.
    let mut restarted = ComputerDaemon::spawn(
        &computer.machine,
        &computer.credential,
        &[
            "computer",
            "run",
            "--working-dir",
            computer.workspace.to_str().unwrap(),
        ],
    );
    restarted.expect_line(&format!(
        "Computer {} is running for {}.",
        computer.computer, computer.url
    ));
    restarted.expect_line(&format!(
        "Working directory: {}",
        computer.workspace.display()
    ));
    let (ok, output) = finish(send, lines, output);
    assert!(
        ok,
        "the queued send must finish once the Computer is back:\n{output}"
    );
    assert!(output.contains("Yes, I am back."), "{output}");
    wait_for_computer_online(&computer.home, &computer.credential, &computer.computer);

    drop(restarted);
    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_fails_when_its_computer_leaves() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    // The first reply asks for a slow shell; the second reply is only wanted
    // if the run wrongly went on after the Computer left.
    script.call("shell", serde_json::json!({"command": "sleep 2"}));
    script.say("The slow command finished.");

    let (send, stdout, stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--follow",
            "--chat",
            &computer.chat,
            "run the slow command",
        ],
    );
    let output = String::new();
    let mut error = String::new();
    // `--follow` prints an action as running while its result is still owed:
    // that is the moment the shell is in flight on the daemon.
    read_until_matching(&stderr, &mut error, "the shell action to start", |line| {
        line.contains("action shell (step 1): running")
    });

    // The machine leaves while its shell is still running.
    computer.daemon.kill();
    read_until_matching(
        &stderr,
        &mut error,
        "the run to report the lost Computer",
        |line| line.contains("I lost my Computer before the action returned."),
    );
    let (ok, output) = finish(send, stdout, output);
    assert!(
        !ok,
        "the run must fail when its Computer leaves:\nstdout: {output}\nstderr: {error}"
    );
    let run_id = first_word(&field(&output, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown
            .lines()
            .next()
            .unwrap_or_default()
            .ends_with(": failed"),
        "a run whose action result never returned must fail:\n{shown}"
    );
    assert!(
        shown.contains("shell (unknown)"),
        "the action whose result never returned must be unknown:\n{shown}"
    );
    assert!(
        !shown.contains("step 2"),
        "the Model must not be asked again after the Computer left:\n{shown}"
    );

    // The Chat says what happened, and the Model's unused second reply never
    // reaches the User.
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    let last = read.lines().last().expect("the Chat has a last Message");
    let (_, text) = last
        .split_once("Bot: ")
        .expect("the last Message is the Bot's");
    assert_eq!(
        text, "I lost my Computer before the action returned.",
        "{read}"
    );
    assert!(
        !read.contains("The slow command finished."),
        "the Model's next reply must never be used:\n{read}"
    );
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_moves_to_another_local_computer() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), Some(&base));

    // Two machines pair into the same Space. Each has its own user home,
    // configuration directory, and default Workspace root.
    let a = pair_computer(&home, &credential, &url, &directory.path().join("a"));
    let b_workspace = directory.path().join("b").join("workspace");
    let b = pair_computer_to(
        &home,
        &credential,
        &url,
        &directory.path().join("b"),
        Some(&b_workspace),
    );
    assert_ne!(
        a.workspace, b.workspace,
        "the two machines keep separate folders"
    );
    assert_eq!(
        b.workspace,
        std::fs::canonicalize(&b_workspace).unwrap(),
        "`--working-dir` overrides the default Workspace root"
    );

    // The Bot starts on Computer A and writes a working file in its folder.
    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", &a.computer],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    approve_first_use(&home, &credential, &chat, &script);
    let a_folder = a.workspace.join("Scout");
    script.call(
        "shell",
        serde_json::json!({"command": "echo old > old.txt; pwd"}),
    );
    script.say("I wrote old.txt on A.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "work on A"],
    );
    assert!(sent.contains("I wrote old.txt on A."), "{sent}");
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "the working file is written in A's Bot folder"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(a_folder.to_str().unwrap()),
        "the first run works in A's folder:\n{shown}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", a.computer)),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("Working directory: {}", a_folder.display())),
        "bot show names the Bot's folder on A:\n{shown}"
    );

    // The User moves the Bot from A to B.
    let moved = run(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &b.computer],
    );
    assert!(
        moved.contains(&format!(
            "now works on Computer {} (local, online: true)",
            b.computer
        )),
        "{moved}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", b.computer)),
        "`bot show` reports the new Computer:\n{shown}"
    );
    let b_folder = b.workspace.join("Scout");
    assert!(
        shown.contains(&format!("Working directory: {}", b_folder.display())),
        "`bot show` names the Bot's folder on B:\n{shown}"
    );

    // The first use counts per (Bot, acting User, Computer): Computer B asks
    // on its first action, even though Computer A was already approved.
    approve_first_use(&home, &credential, &chat, &script);

    // The next Message runs in B's fresh folder: the working file stayed on A.
    script.call("shell", serde_json::json!({"command": "pwd; cat old.txt"}));
    script.say("I am on B.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "work on B"],
    );
    assert!(sent.contains("I am on B."), "{sent}");
    assert!(
        b_folder.is_dir(),
        "the Bot's folder on B is created by its first action"
    );
    assert!(
        !b_folder.join("old.txt").exists(),
        "a working file does not travel with the Bot"
    );
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "A keeps the working file the Bot left there"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(b_folder.to_str().unwrap()),
        "the second run works in B's folder:\n{shown}"
    );
    assert!(
        shown.contains("shell (failed)"),
        "`cat old.txt` in B's folder must fail:\n{shown}"
    );

    // The Chat keeps the whole conversation across the move.
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("Bot: I wrote old.txt on A."), "{read}");
    assert!(read.contains("Bot: I am on B."), "{read}");

    // Restarting the Space replays the move: the Bot is still on B, and the
    // next Message still runs there. Use a fresh ephemeral port and repoint the
    // saved pairing URLs so parallel tests never race to rebind the old port.
    let mut a = a;
    let mut b = b;
    a.daemon.kill();
    b.daemon.kill();
    drop(server);
    let (server, new_url, _) = serve(&home);
    std::fs::remove_file(&credential).unwrap();
    // The loopback listener redirects the sign-in to the canonical Local
    // origin; sign in there so the POST never meets that redirect.
    let restart_url = super::canonical_local_origin(&home, &new_url);
    repoint_computer_space_url(&a.machine.config_path(), &restart_url);
    repoint_computer_space_url(&b.machine.config_path(), &restart_url);
    a.daemon = ComputerDaemon::spawn(&a.machine, &credential, &["computer", "run"]);
    b.daemon = ComputerDaemon::spawn(&b.machine, &credential, &["computer", "run"]);
    run(
        &home,
        &credential,
        &["login", "--name", "Ada", "--server", &restart_url],
    );
    wait_for_computer_online(&home, &credential, &a.computer);
    wait_for_computer_online(&home, &credential, &b.computer);
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", b.computer)),
        "a restart replays the move:\n{shown}"
    );

    script.call("shell", serde_json::json!({"command": "pwd"}));
    script.say("B still holds my Computer.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "after the restart"],
    );
    assert!(sent.contains("B still holds my Computer."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(b_folder.to_str().unwrap()),
        "after a restart the Bot still runs on B:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "A's working file survives the move and the restart"
    );

    // Moving back to A is a record event like any other.
    let moved = run(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &a.computer],
    );
    assert!(
        moved.contains(&format!(
            "now works on Computer {} (local, online: true)",
            a.computer
        )),
        "{moved}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", a.computer)),
        "{shown}"
    );

    // Stop the machines before the Space, so teardown prints no channel errors.
    drop(b.daemon);
    drop(a.daemon);
    drop(server);
    provider_task.abort();
}

#[cfg(target_os = "linux")]
mod slow_driver_disconnect {
    use std::os::unix::fs::PermissionsExt as _;

    use futures_util::{SinkExt as _, StreamExt as _};
    use neha_computer::channel::AccessFrame;
    use neha_computer::{DeviceFrame, HostFrame, WireAction};
    use neha_computer_daemon::screen_driver::ScreenCommand;
    use sha2::{Digest, Sha256};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;

    const BOT: &str = "01890a5d-ac96-774b-bcce-b302099a8057";
    const DRIVER: &str = r##"#!/bin/sh
set -eu
here=${0%/*}
command=$1
printf '%s %s\n' "$command" "$$" >> "$here/calls"
case $command in
    status)
        if [ -f "$here/slow" ]; then exec sleep 8; fi
        ( trap '' HUP; exec sleep 8 ) </dev/null >/dev/null 2>&1 &
        printf '%s %s\n' group-child "$!" >> "$here/calls"
        data='{"version":"1.4.1","platform":"linux","permissions":{"accessibility":{"state":"granted"}},"supported_surfaces":["window"]}' ;;
    permissions)
        if [ -f "$here/slow" ]; then exec sleep 8; fi
        data='{"accessibility":{"state":"granted"}}' ;;
    list-windows)
        if [ -f "$here/slow" ]; then exec sleep 8; fi
        data='[]' ;;
    *) exit 2 ;;
esac
printf '{"version":"2.7","ok":true,"command":"%s","data":%s}\n' "$command" "$data"
"##;

    struct SlowDriver {
        install: PathBuf,
    }

    impl SlowDriver {
        /// Installs the pinned driver shape without a desktop or a real binary.
        fn install(config: &Path) -> Self {
            let install = config.join("agent-desktop/1.4.1");
            std::fs::create_dir_all(&install).unwrap();
            let mut receipt = String::new();
            for (name, bytes) in [
                ("agent-desktop", DRIVER),
                ("agent-desktop-linux-clipboard-owner", "unused helper"),
            ] {
                let path = install.join(name);
                std::fs::write(&path, bytes).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
                let hash: String = Sha256::digest(bytes)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                receipt.push_str(&format!("{hash}  {name}\n"));
            }
            std::fs::write(install.join("SHA256SUMS"), receipt).unwrap();
            Self { install }
        }

        /// Makes every later driver invocation block in one replaceable PID.
        fn slow(&self) {
            std::fs::write(self.install.join("slow"), b"").unwrap();
        }

        fn calls(&self) -> Vec<(String, u32)> {
            std::fs::read_to_string(self.install.join("calls"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    Some((fields.next()?.to_owned(), fields.next()?.parse().ok()?))
                })
                .collect()
        }

        fn status_calls(&self) -> usize {
            self.calls()
                .iter()
                .filter(|(command, _)| command == "status")
                .count()
        }

        async fn wait_for_reaping(&self) {
            let calls = self.calls();
            assert!(!calls.is_empty(), "the fake driver must have run");
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if calls
                        .iter()
                        .all(|(_, pid)| !Path::new(&format!("/proc/{pid}")).exists())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "the channel left desktop driver processes behind: {}",
                    calls
                        .iter()
                        .filter(|(_, pid)| Path::new(&format!("/proc/{pid}")).exists())
                        .map(|(command, pid)| format!("{command} {pid}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
        }
    }

    impl ComputerDaemon {
        /// Stops the daemon through its signal path so a reconnect probe cannot
        /// outlive the fixture. The assertions already proved that the ended
        /// channel cancelled its own drivers before this teardown.
        fn stop_cleanly(&mut self) {
            let Some(child) = self.child.as_mut() else {
                return;
            };
            let pid = child.id();
            let status = Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .status()
                .unwrap();
            assert!(status.success(), "the daemon accepts SIGTERM");
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if child.try_wait().unwrap().is_some() {
                    self.child = None;
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "the daemon stops after its channel ends"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    struct Fixture {
        daemon: ComputerDaemon,
        socket: WebSocketStream<TcpStream>,
        _listener: TcpListener,
        driver: SlowDriver,
        _directory: tempfile::TempDir,
    }

    impl Fixture {
        /// Writes a saved pairing pointing at a local WebSocket fixture, then
        /// lets the real daemon connect so tests can issue observations at
        /// precise moments.
        async fn start() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let home = directory.path().join("home");
            let credential = directory.path().join("session/credential.json");
            let machine = MachineEnv::under(&home, &directory.path().join("machine"));
            let computer = "01890a5d-ac96-774b-bcce-b302099a8058";
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let space_url = format!("http://{}", listener.local_addr().unwrap());
            let workspace = machine.user_home.join("workspace");
            std::fs::create_dir_all(&workspace).unwrap();
            write_pairings(&machine, &[(&space_url, &space_url, computer, &workspace)]);
            let driver = SlowDriver::install(&machine.computer_home);
            let daemon = ComputerDaemon::spawn(&machine, &credential, &["computer", "run"]);
            let mut socket = tokio::time::timeout(Duration::from_secs(10), async {
                let (stream, _) = listener.accept().await.unwrap();
                tokio_tungstenite::accept_async(stream).await.unwrap()
            })
            .await
            .expect("the daemon connects to the fixture");
            let hello = next_frame(&mut socket).await;
            let DeviceFrame::Hello {
                computer: connected,
                supports_app_control,
                permissions,
                ..
            } = hello
            else {
                panic!("the daemon must greet the fixture");
            };
            assert_eq!(connected, computer);
            assert!(
                supports_app_control,
                "the fake driver must enable app control: {permissions:?}"
            );
            assert_eq!(permissions.len(), 2, "{permissions:?}");
            assert_eq!(permissions[0].kind, "atspi");
            assert_eq!(permissions[0].state, "granted");
            assert_eq!(permissions[1].kind, "portal_screencast");
            assert_eq!(permissions[1].state, "unknown");
            assert_eq!(driver.status_calls(), 1, "Hello reads status once");
            // A successful driver may leave a helper in its process group. The
            // normal return path must clean that group up as well.
            driver.wait_for_reaping().await;
            socket
                .send(Message::Text(
                    serde_json::to_string(&HostFrame::Welcome {
                        mode: None,
                        space_version: None,
                        space_build_id: None,
                        space_channel_version: None,
                        min_channel_version: None,
                        negotiated_channel_version: None,
                        capabilities: Vec::new(),
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();

            Self {
                daemon,
                socket,
                _listener: listener,
                driver,
                _directory: directory,
            }
        }

        async fn send(&mut self, frame: HostFrame) {
            self.socket
                .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
                .await
                .unwrap();
        }

        async fn pong(&mut self) {
            self.send(HostFrame::Ping).await;
            let answer = next_frame(&mut self.socket).await;
            assert_eq!(answer, DeviceFrame::Pong, "{answer:?}");
        }
    }

    async fn next_frame(socket: &mut WebSocketStream<TcpStream>) -> DeviceFrame {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let message = socket
                    .next()
                    .await
                    .expect("the channel stays open")
                    .expect("the channel frame is valid");
                match message {
                    Message::Text(text) => {
                        let frame: DeviceFrame = serde_json::from_str(text.as_str()).unwrap();
                        // The daemon announces its background sessions before
                        // answering, and a fired watch is unsolicited metadata.
                        if matches!(
                            frame,
                            DeviceFrame::ProcessSync { .. } | DeviceFrame::ProcessWatchFired { .. }
                        ) {
                            continue;
                        }
                        return frame;
                    }
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                    other => panic!("expected a channel frame, got {other:?}"),
                }
            }
        })
        .await
        .expect("the reader answers while a driver is slow")
    }

    async fn wait_for_status_calls(driver: &SlowDriver, count: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if driver.status_calls() >= count {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the slow status commands start");
    }

    async fn close_cleanly(socket: &mut WebSocketStream<TcpStream>) {
        socket.send(Message::Close(None)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(other) => panic!("the daemon did not close cleanly: {other:?}"),
                }
            }
        })
        .await
        .expect("the daemon closes the channel while its driver is slow");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_permission_probe_does_not_delay_disconnect_or_leave_an_app_action() {
        if !local_computer_ready() {
            return;
        }
        let mut fixture = Fixture::start().await;
        fixture.driver.slow();
        fixture.send(HostFrame::QueryPermissions).await;
        fixture
            .send(HostFrame::Action {
                working_dir_fallback: false,
                id: 7,
                bot: BOT.to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::Screen {
                    command: ScreenCommand::AppWindows { query: None },
                },
                working_dir: None,
                access: AccessFrame::default(),
                env: Vec::new(),
                traceparent: None,
                screen_generation: None,
                secret_files: Vec::new(),

                workspace: None,
            })
            .await;
        // Hello's status plus one probe and one App action are all in flight.
        wait_for_status_calls(&fixture.driver, 3).await;

        // The reader must still service the channel instead of awaiting the
        // permission probe inline.
        fixture.pong().await;
        close_cleanly(&mut fixture.socket).await;
        fixture.driver.wait_for_reaping().await;
        assert!(
            fixture
                .driver
                .calls()
                .iter()
                .all(|(command, _)| command != "list-windows"),
            "the cancelled App action must not touch the desktop: {:?}",
            fixture.driver.calls()
        );
        fixture.daemon.stop_cleanly();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_status_probe_is_cancelled_when_the_channel_disappears() {
        if !local_computer_ready() {
            return;
        }
        let mut fixture = Fixture::start().await;
        fixture.driver.slow();
        fixture.send(HostFrame::QueryPermissions).await;
        wait_for_status_calls(&fixture.driver, 2).await;
        fixture.pong().await;

        // No close handshake: channel teardown still cancels the pending
        // permission future and reaps its driver.
        drop(fixture.socket);
        fixture.driver.wait_for_reaping().await;
        fixture.daemon.stop_cleanly();
    }
}

/// Writes a version 2 pairing file with one record per Space.
fn write_pairings(machine: &MachineEnv, spaces: &[(&str, &str, &str, &Path)]) {
    let spaces: Vec<serde_json::Value> = spaces
        .iter()
        .map(|(space_key, space_url, computer, workspace)| {
            serde_json::json!({
                "space_key": space_key,
                "space_url": space_url,
                "computer": computer,
                "token": "machine-token",
                "workspace": workspace,
            })
        })
        .collect();
    std::fs::create_dir_all(&machine.computer_home).unwrap();
    std::fs::write(
        machine.config_path(),
        serde_json::json!({"version": 2, "spaces": spaces}).to_string(),
    )
    .unwrap();
}

#[test]
fn computer_pair_refuses_a_workspace_in_the_space_data_directory() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let machine = MachineEnv::under(&home, &directory.path().join("machine"));

    // NEHA_HOME is the Space's home on this machine. A Workspace inside it is
    // refused before the ticket is spent or anything is created.
    let inside = home.join("workspace");
    let output = computer_command(
        &machine,
        &credential,
        &[
            "computer",
            "pair",
            "--yes",
            "--space",
            &url,
            "--working-dir",
            inside.to_str().unwrap(),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "a Workspace inside NEHA_HOME must be refused"
    );
    assert!(
        stderr.contains("the Space's data directory"),
        "stderr: {stderr}"
    );
    assert!(!inside.exists(), "a refused Workspace is not created");
    assert!(
        !machine.config_path().exists(),
        "a refused pairing writes no table"
    );

    // The default Workspace under ~/.neha stays outside the Space's data
    // directory and pairs normally.
    let output = computer_command(
        &machine,
        &credential,
        &["computer", "pair", "--yes", "--space", &url],
    );
    assert!(
        output.status.success(),
        "the default pairing failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        machine.saved_workspace(&url),
        std::fs::canonicalize(machine.user_home.join(".neha/local")).unwrap(),
        "a Local Space still defaults to ~/.neha/local"
    );

    drop(server);
}

#[test]
fn one_daemon_serves_two_paired_spaces() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let space_a = directory.path().join("a");
    let space_b = directory.path().join("b");
    std::fs::create_dir_all(&space_a).unwrap();
    std::fs::create_dir_all(&space_b).unwrap();
    let (_server_a, url_a) = space_with_admin(&space_a, None);
    let (_server_b, url_b) = space_with_admin(&space_b, None);
    let home_a = space_a.join("home");
    let home_b = space_b.join("home");
    let credential_a = space_a.join("session").join("credential.json");
    let credential_b = space_b.join("session").join("credential.json");
    let machine = MachineEnv::under(&home_a, &directory.path().join("machine"));

    // The one machine pairs with both Spaces through their startup tickets.
    let mut computers = Vec::new();
    for (url, ticket) in [
        (&url_a, ticket_path(&home_a)),
        (&url_b, ticket_path(&home_b)),
    ] {
        let output = computer_command(
            &machine,
            &credential_a,
            &[
                "computer",
                "pair",
                "--yes",
                "--space",
                url,
                "--ticket-file",
                ticket.to_str().unwrap(),
            ],
        );
        assert!(
            output.status.success(),
            "pairing with {url} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        computers.push(first_word(&field(
            &String::from_utf8_lossy(&output.stdout),
            "Paired Computer ",
        )));
    }
    let (computer_a, computer_b) = (&computers[0], &computers[1]);
    assert_ne!(
        computer_a, computer_b,
        "each Space records its own Computer"
    );

    // Both entries live in one pairing file and keep separate Workspace roots.
    let listing = computer_command(&machine, &credential_a, &["computer", "pairings"]);
    let stdout = String::from_utf8_lossy(&listing.stdout);
    assert!(listing.status.success(), "{stdout}");
    assert!(
        stdout.contains(&url_a) && stdout.contains(&url_b),
        "{stdout}"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(machine.config_path()).unwrap()).unwrap();
    let spaces = saved["spaces"].as_array().unwrap();
    assert_eq!(spaces.len(), 2);
    assert_ne!(
        spaces[0]["workspace"], spaces[1]["workspace"],
        "each Space gets its own Workspace root"
    );

    // One daemon serves both Spaces at once.
    let mut daemon = ComputerDaemon::spawn(&machine, &credential_a, &["computer", "run"]);
    daemon.expect_line(&format!("Computer {computer_a} is running for {url_a}."));
    daemon.expect_line(&format!("Computer {computer_b} is running for {url_b}."));
    wait_for_computer_online(&home_a, &credential_a, computer_a);
    wait_for_computer_online(&home_b, &credential_b, computer_b);

    // A production revoke of one Space's Computer ends only that channel.
    let revoked = run(&home_a, &credential_a, &["computer", "revoke", computer_a]);
    assert!(
        revoked.contains(&format!("Revoked Computer {computer_a}")),
        "{revoked}"
    );
    // The daemon's structured refusal event proves it handled the 401 rather
    // than exiting before the state below could be checked.
    let refused = daemon.expect_error_event("computer.connect.failed", "credential");
    // A Local Space's stable key drops its changing port so a restart keeps
    // the pairing; the event still names the full URL the daemon connected to.
    let stable_key = url_a.rsplit_once(':').map(|(origin, _)| origin).unwrap();
    assert_eq!(refused["space_key"], stable_key);
    assert_eq!(refused["space_url"], url_a);
    assert_eq!(refused["computer_id"].as_str(), Some(computer_a.as_str()));
    assert!(
        daemon.is_running(),
        "one revoked Space must not stop the daemon"
    );
    let listed = run(&home_a, &credential_a, &["computer", "list"]);
    assert!(
        listed.lines().any(|line| {
            line.starts_with(&format!("{computer_a}  ")) && line.contains("  offline  ")
        }),
        "the revoked Space records its Computer offline: {listed}"
    );
    wait_until("the other Space's Computer to keep serving", || {
        daemon.is_running()
            && run(&home_b, &credential_b, &["computer", "list"])
                .lines()
                .any(|line| {
                    line.starts_with(&format!("{computer_b}  ")) && line.contains("  online  ")
                })
    });
}

#[test]
fn computer_apps_commands_reach_the_real_space_entry_point() {
    let directory = tempfile::tempdir().unwrap();
    let (_server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let machine = MachineEnv::under(&home, &directory.path().join("machine"));
    let paired = computer_command(
        &machine,
        &credential,
        &["computer", "pair", "--space", &url, "--yes"],
    );
    assert!(
        paired.status.success(),
        "{}",
        String::from_utf8_lossy(&paired.stderr)
    );
    let computer = first_word(&field(
        &String::from_utf8_lossy(&paired.stdout),
        "Paired Computer ",
    ));

    let listed = run(
        &home,
        &credential,
        &["computer", "apps", "list", &computer, "--json"],
    );
    let listed: serde_json::Value = serde_json::from_str(&listed).expect("the JSON app list");
    assert_eq!(listed["computer"], computer.as_str());
    assert_eq!(listed["apps"], json!([]));

    let allowed = run(
        &home,
        &credential,
        &["computer", "apps", "foreground", &computer, "--allow"],
    );
    assert!(allowed.contains("will not ask"), "{allowed}");
    let repeated = run(
        &home,
        &credential,
        &["computer", "apps", "foreground", &computer, "--allow"],
    );
    assert!(repeated.contains("will not ask"), "{repeated}");

    let revoked = run(
        &home,
        &credential,
        &[
            "computer",
            "apps",
            "revoke",
            &computer,
            "com.example.missing",
        ],
    );
    assert!(
        revoked.contains("Revoked application com.example.missing"),
        "{revoked}"
    );

    let ask = run(
        &home,
        &credential,
        &["computer", "apps", "foreground", &computer, "--ask"],
    );
    assert!(ask.contains("will ask"), "{ask}");
}

#[cfg(not(windows))]
#[test]
fn computer_run_keeps_a_saved_workspace_spelling_with_a_trailing_space() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let credential = directory.path().join("session/credential.json");
    let computer = "01890a5d-ac96-774b-bcce-b302099a8057";
    let spaced = machine.user_home.join("Neha ");
    write_pairings(
        &machine,
        &[(
            "https://a.example.com",
            "https://a.example.com",
            computer,
            &spaced,
        )],
    );

    let mut daemon = ComputerDaemon::spawn(
        &machine,
        &credential,
        &["computer", "run", "--space", "https://a.example.com"],
    );
    daemon.expect_line(&format!(
        "Computer {computer} is running for https://a.example.com."
    ));
    daemon.expect_line(&format!("Working directory: {}", spaced.display()));
    drop(daemon);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loopback_pairing_code_pairs_without_the_system_proxy() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use axum::extract::{Json, Path as AxumPath};
    use axum::routing::post;

    // A fake Space that starts one pairing and approves it on the first poll.
    let started = Arc::new(std::sync::Mutex::new(None::<serde_json::Value>));
    let recorded = Arc::clone(&started);
    let app = axum::Router::new()
        .route(
            "/api/computers/pair",
            post(move |Json(body): Json<serde_json::Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    *recorded.lock().unwrap() = Some(body);
                    Json(serde_json::json!({
                        "device": "AAAAAAAAAAAAAAAAAAAAAA",
                        "code": "ABCDEFGH",
                        "expires_in": 60,
                        "interval": 1,
                    }))
                }
            }),
        )
        .route(
            "/api/computers/pair/{device}",
            post(|AxumPath(device): AxumPath<String>| async move {
                assert_eq!(device, "AAAAAAAAAAAAAAAAAAAAAA");
                Json(serde_json::json!({
                    "state": "approved",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // A trap proxy: anything sent through it is counted and never answered.
    // The listener is a cancellable task so a failing assertion cannot leave
    // a blocking accept behind and hang the test process.
    let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = proxy_listener.local_addr().unwrap();
    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&proxy_hits);
    let proxy_task = tokio::spawn(async move {
        while proxy_listener.accept().await.is_ok() {
            hits.fetch_add(1, Ordering::SeqCst);
        }
    });

    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let credential = directory.path().join("session").join("credential.json");
    let url = format!("http://{space}");
    let mut command = Command::new(BIN);
    machine.apply(&mut command);
    let output = command
        .args([
            "computer",
            "pair",
            "--space",
            &url,
            "--pairing-code",
            "--yes",
        ])
        .env("NEHA_CREDENTIAL", &credential)
        .env("HTTP_PROXY", format!("http://{proxy}"))
        .env("http_proxy", format!("http://{proxy}"))
        .env("ALL_PROXY", format!("http://{proxy}"))
        .env("all_proxy", format!("http://{proxy}"))
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .output()
        .unwrap();
    server.abort();
    proxy_task.abort();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "loopback pairing-code pairing failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("enter code ABCD-EFGH"), "{stdout}");
    assert!(
        stdout.contains(
            "Paired Computer 01890a5d-ac96-774b-bcce-b302099a8057 with \
             http://127.0.0.1:"
        ),
        "{stdout}"
    );
    assert_eq!(
        proxy_hits.load(Ordering::SeqCst),
        0,
        "a loopback pairing must not send its secrets through the system proxy"
    );

    // The start carried the machine's secrets, and the saved table names the
    // Space under its full origin (a plain loopback port is part of the key).
    let body = started.lock().unwrap().clone().expect("the start was sent");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        body["poll_secret"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(machine.config_path()).unwrap()).unwrap();
    assert_eq!(saved["version"], 2);
    assert_eq!(saved["spaces"][0]["space_key"], url);
    assert_eq!(saved["spaces"][0]["space_url"], url);
    assert_eq!(
        saved["spaces"][0]["computer"],
        "01890a5d-ac96-774b-bcce-b302099a8057"
    );
}

#[test]
fn a_desktop_origin_matching_the_only_pairing_starts_the_daemon() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let url = "https://neha.example.com";
    let computer = "01890a5d-ac96-774b-bcce-b302099a8057";
    write_pairings(
        &machine,
        &[(
            url,
            url,
            computer,
            &machine.user_home.join(".neha/computer-workspaces/neha"),
        )],
    );
    let credential = directory.path().join("session").join("credential.json");

    let mut daemon = ComputerDaemon::spawn_with_env(
        &machine,
        &credential,
        &["computer", "run"],
        &[("NEHA_DESKTOP_SPACE_URL", url)],
    );
    daemon.expect_line(&format!("Computer {computer} is running for {url}."));
}

#[test]
fn a_desktop_origin_with_space_selects_one_pairing_and_takes_a_workspace() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let computer = "01890a5d-ac96-774b-bcce-b302099a8057";
    write_pairings(
        &machine,
        &[
            (
                "https://a.example.com",
                "https://a.example.com",
                computer,
                &machine.user_home.join(".neha/computer-workspaces/a"),
            ),
            (
                "https://b.example.com",
                "https://b.example.com",
                "01890a5d-ac96-774b-bcce-b302099a8058",
                &machine.user_home.join(".neha/computer-workspaces/b"),
            ),
        ],
    );
    let credential = directory.path().join("session/credential.json");
    let workspace = directory.path().join("chosen-workspace");

    let mut daemon = ComputerDaemon::spawn_with_env(
        &machine,
        &credential,
        &[
            "computer",
            "run",
            "--space",
            "https://a.example.com",
            "--working-dir",
            workspace.to_str().unwrap(),
        ],
        &[("NEHA_DESKTOP_SPACE_URL", "https://a.example.com")],
    );
    daemon.expect_line(&format!(
        "Computer {computer} is running for https://a.example.com."
    ));
    daemon.expect_line(&format!(
        "Working directory: {}",
        std::fs::canonicalize(&workspace).unwrap().display()
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_refusal_does_not_reflect_the_pairing_secret() {
    use std::sync::Mutex as StdMutex;

    use axum::extract::Json;
    use axum::http::StatusCode;
    use axum::routing::post;

    let captured = Arc::new(StdMutex::new(String::new()));
    let recorder = Arc::clone(&captured);
    let app = axum::Router::new().route(
        "/api/computers/pair",
        post(move |Json(body): Json<serde_json::Value>| {
            let recorder = Arc::clone(&recorder);
            async move {
                let token = body["token"].as_str().unwrap_or_default().to_owned();
                *recorder.lock().unwrap() = token.clone();
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "code": "reflected",
                        "message": format!("rejected token {token} at https://secret.example"),
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let credential = directory.path().join("session/credential.json");
    let mut command = Command::new(BIN);
    machine.apply(&mut command);
    let output = command
        .args([
            "computer",
            "pair",
            "--space",
            &url,
            "--pairing-code",
            "--yes",
        ])
        .env("NEHA_CREDENTIAL", &credential)
        .output()
        .unwrap();
    server.abort();

    let token = captured.lock().unwrap().clone();
    assert!(!token.is_empty(), "the pairing start carried a token");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the pairing must fail");
    assert!(
        stderr.contains("the Space refused the pairing (HTTP 400)"),
        "stderr: {stderr}"
    );
    for reflected in [token.as_str(), "secret.example", "reflected"] {
        assert!(
            !stdout.contains(reflected) && !stderr.contains(reflected),
            "the error reflected {reflected:?}:\nstdout: {stdout}\nstderr: {stderr}"
        );
    }
}

/// Runs one machine-side `neha computer` command with standard input.
fn computer_command_with_stdin(
    machine: &MachineEnv,
    credential: Option<&Path>,
    arguments: &[&str],
    input: &str,
) -> Output {
    use std::io::Write as _;

    let mut command = Command::new(BIN);
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(credential) = credential {
        command.env("NEHA_CREDENTIAL", credential);
    }
    machine.apply(&mut command);
    let mut child = command.spawn().expect("neha computer runs");
    child
        .stdin
        .take()
        .expect("the child has standard input")
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().expect("neha computer finishes")
}

/// One one-time pairing token in the shape the Space issues.
fn fake_pairing_token(seed: u8) -> String {
    use base64::Engine as _;

    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([seed; 32])
}

/// A fake Space that records each pairing-token exchange and answers it with
/// the next scripted status, reflecting the token in every body.
async fn fake_pair_token_space(
    answers: Vec<u16>,
) -> (
    String,
    Arc<Mutex<Vec<serde_json::Value>>>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Json;
    use axum::extract::Json as AxumJson;
    use axum::http::StatusCode;
    use axum::routing::post;

    let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let recorder = Arc::clone(&bodies);
    let attempts = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().route(
        "/api/computer/pair-token",
        post(move |AxumJson(body): AxumJson<serde_json::Value>| {
            let recorder = Arc::clone(&recorder);
            let attempts = Arc::clone(&attempts);
            let answers = answers.clone();
            async move {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                let code = answers.get(attempt).copied().unwrap_or(200);
                // A careless Space could reflect the token in its error body;
                // the CLI must never show it.
                let reflected = format!("rejected {}", body["token"]);
                recorder.lock().unwrap().push(body);
                let status = StatusCode::from_u16(code).expect("a scripted status");

                (
                    status,
                    Json(serde_json::json!({
                        "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                        "message": reflected,
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (url, bodies, server)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_from_stdin_pairs_and_saves_the_computer() {
    let (url, bodies, server) = fake_pair_token_space(vec![200]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let workspace = directory.path().join("workspace");
    let token = fake_pairing_token(1);
    // No saved session is needed: the one-time token is the authorization.
    let output = computer_command_with_stdin(
        &machine,
        None,
        &[
            "computer",
            "pair",
            "--space",
            &url,
            "--connect-stdin",
            "--working-dir",
            workspace.to_str().unwrap(),
            "--yes",
        ],
        &format!("  {token}\r\n"),
    );
    server.abort();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "pairing failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Paired Computer 01890a5d-ac96-774b-bcce-b302099a8057 with "),
        "{stdout}"
    );
    assert!(stdout.contains(&url), "{stdout}");
    assert!(
        !stdout.contains(&token) && !stderr.contains(&token),
        "the pairing token was echoed:\nstdout: {stdout}\nstderr: {stderr}"
    );

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    let body = &bodies[0];
    assert_eq!(body["token"], token.as_str(), "a pasted token is trimmed");
    let request_id = body["request_id"].as_str().expect("a request id");
    assert!(!request_id.is_empty() && request_id.len() <= 128);
    assert!(!request_id.chars().any(char::is_control));
    let credential_sent = body["credential"].as_str().expect("a credential");
    assert_eq!(credential_sent.len(), 43);
    let name = body["name"].as_str().expect("a machine name");
    assert!(!name.is_empty() && !name.chars().any(char::is_control));
    let sent_workspace = body["workspace"].as_str().expect("a workspace");
    assert!(
        Path::new(sent_workspace).ends_with("workspace"),
        "{sent_workspace}"
    );

    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(machine.config_path()).unwrap()).unwrap();
    assert_eq!(saved["version"], 2);
    assert_eq!(saved["spaces"][0]["space_key"], url);
    assert_eq!(saved["spaces"][0]["space_url"], url);
    assert_eq!(
        saved["spaces"][0]["computer"],
        "01890a5d-ac96-774b-bcce-b302099a8057"
    );
    assert_eq!(saved["spaces"][0]["token"], credential_sent);
    assert_eq!(saved["spaces"][0]["workspace"], sent_workspace);
    assert!(
        !machine.computer_home.join("pending_pair.json").exists(),
        "the pending pairing is cleaned after success"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_retry_reuses_the_pending_request_and_credential() {
    let (url, bodies, server) = fake_pair_token_space(vec![500, 200]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let token = fake_pairing_token(2);
    let arguments = [
        "computer",
        "pair",
        "--space",
        &url,
        "--connect-stdin",
        "--yes",
    ];

    // A server failure is transient: the pending exchange is kept and the
    // User is told the same command can retry it.
    let first = computer_command_with_stdin(&machine, None, &arguments, &format!("{token}\n"));
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    let first_stderr = String::from_utf8_lossy(&first.stderr);
    assert!(
        !first.status.success(),
        "a server error must not report a pairing:\nstdout: {first_stdout}"
    );
    assert!(
        first_stderr.contains("pending pairing is kept") && first_stderr.contains("retry"),
        "the failure tells the User the exchange can be retried:\nstderr: {first_stderr}"
    );
    assert!(
        !first_stdout.contains(&token) && !first_stderr.contains(&token),
        "the failure echoed the token:\nstdout: {first_stdout}\nstderr: {first_stderr}"
    );
    assert!(
        !machine.config_path().exists(),
        "a failed pairing saves no Computer"
    );
    let pending_path = machine.computer_home.join("pending_pair.json");
    let pending: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&pending_path).expect("the pending pairing was kept"),
    )
    .unwrap();
    assert_eq!(pending["version"], 1);
    assert_eq!(pending["space_url"], url);
    assert_eq!(pending["token"], token);
    let request_id = pending["request_id"].as_str().expect("a request id");
    assert!(!request_id.is_empty() && request_id.len() <= 128);
    let credential = pending["credential"]
        .as_str()
        .expect("a credential")
        .to_owned();
    assert_eq!(credential.len(), 43);
    let machine_name = pending["machine"].as_str().expect("a machine name");
    assert!(!machine_name.is_empty());
    let workspace = pending["workspace"].as_str().expect("a workspace");
    assert!(Path::new(workspace).ends_with("local"), "{workspace}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&pending_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the pending pairing is private to the machine user"
        );
    }
    let first_body = bodies.lock().unwrap()[0].clone();
    let request_id_owned = request_id.to_owned();
    assert_eq!(
        first_body,
        serde_json::json!({
            "token": token,
            "request_id": request_id_owned,
            "credential": credential,
            "name": machine_name,
            "workspace": workspace,
        })
    );

    // The retry with the same token resumes the pending exchange and sends the
    // same request id and credential, so the Space returns the same Computer.
    let second = computer_command_with_stdin(&machine, None, &arguments, &format!("{token}\n"));
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    let second_stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        second.status.success(),
        "the retry failed:\nstdout: {second_stdout}\nstderr: {second_stderr}"
    );
    assert!(
        second_stdout.contains("Paired Computer 01890a5d-ac96-774b-bcce-b302099a8057 with "),
        "{second_stdout}"
    );
    assert!(
        !second_stdout.contains(&token) && !second_stderr.contains(&token),
        "the retry echoed the token:\nstdout: {second_stdout}\nstderr: {second_stderr}"
    );
    let all = bodies.lock().unwrap().clone();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[1], all[0],
        "the retry sends the same request id, credential, and name"
    );
    assert_eq!(all[1]["request_id"], request_id_owned);
    assert_eq!(all[1]["credential"], credential);
    assert!(
        !pending_path.exists(),
        "the pending pairing is cleaned after success"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(machine.config_path()).unwrap()).unwrap();
    assert_eq!(saved["spaces"][0]["token"], credential);
    assert_eq!(
        saved["spaces"][0]["computer"],
        "01890a5d-ac96-774b-bcce-b302099a8057"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_pairing_token_drops_the_pending_pairing() {
    let (url, bodies, server) = fake_pair_token_space(vec![401, 400]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let token = fake_pairing_token(3);

    for code in [401, 400] {
        let output = computer_command_with_stdin(
            &machine,
            None,
            &[
                "computer",
                "pair",
                "--space",
                &url,
                "--connect-stdin",
                "--yes",
            ],
            &format!("{token}\n"),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "HTTP {code} must fail the pairing"
        );
        assert!(
            stderr.contains(&format!("HTTP {code}")),
            "the refusal names the status:\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("generate a new token") && stderr.contains("pair-token"),
            "the refusal points at generating a new token:\n{stderr}"
        );
        for reflected in [token.as_str(), "rejected"] {
            assert!(
                !stdout.contains(reflected) && !stderr.contains(reflected),
                "the refusal reflected {reflected:?}:\nstdout: {stdout}\nstderr: {stderr}"
            );
        }
        assert!(
            !machine.computer_home.join("pending_pair.json").exists(),
            "HTTP {code} drops the pending pairing"
        );
        assert!(
            !machine.config_path().exists(),
            "a refused pairing saves no Computer"
        );
    }
    server.abort();
    assert_eq!(bodies.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_pairing_token_is_refused_before_any_request() {
    let (url, bodies, server) = fake_pair_token_space(vec![200]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let pasted = "not-a-real-pairing-token";
    let output = computer_command_with_stdin(
        &machine,
        None,
        &[
            "computer",
            "pair",
            "--space",
            &url,
            "--connect-stdin",
            "--yes",
        ],
        &format!("{pasted}\n"),
    );
    server.abort();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("not usable") && stderr.contains("pair-token"),
        "the refusal names the token shape:\n{stderr}"
    );
    assert!(
        !stdout.contains(pasted) && !stderr.contains(pasted),
        "the error echoed the pasted token:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        bodies.lock().unwrap().is_empty(),
        "no request carried a malformed token"
    );
    assert!(!machine.computer_home.join("pending_pair.json").exists());
    assert!(!machine.config_path().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_pair_connect_stdin_refuses_empty_or_missing_input() {
    let (url, bodies, server) = fake_pair_token_space(vec![200]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let arguments = [
        "computer",
        "pair",
        "--space",
        &url,
        "--connect-stdin",
        "--yes",
    ];

    // EOF before a line arrives.
    let missing = computer_command_with_stdin(&machine, None, &arguments, "");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(!missing.status.success());
    assert!(
        stderr.contains("no pairing token was provided"),
        "the missing input is named:\n{stderr}"
    );

    // A blank line carries no token.
    let empty = computer_command_with_stdin(&machine, None, &arguments, "   \r\n");
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(!empty.status.success());
    assert!(
        stderr.contains("the pairing token is empty"),
        "the empty token is named:\n{stderr}"
    );

    server.abort();
    assert!(bodies.lock().unwrap().is_empty());
    assert!(!machine.computer_home.join("pending_pair.json").exists());
    assert!(!machine.config_path().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_pair_connect_requires_a_terminal_and_names_connect_stdin() {
    let (url, bodies, server) = fake_pair_token_space(vec![200]).await;
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    // Standard input is a pipe, not a terminal, so the hidden prompt cannot be
    // shown; the error names the piped alternative.
    let output = computer_command_with_stdin(
        &machine,
        None,
        &["computer", "pair", "--space", &url, "--connect", "--yes"],
        "",
    );
    server.abort();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("--connect-stdin"),
        "the refusal names --connect-stdin:\n{stderr}"
    );
    assert!(bodies.lock().unwrap().is_empty());
    assert!(!machine.computer_home.join("pending_pair.json").exists());
    assert!(!machine.config_path().exists());
}

#[test]
fn computer_pair_token_needs_a_signed_in_space() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(
        &directory.path().join("space"),
        &directory.path().join("machine"),
    );
    let mut command = Command::new(BIN);
    command
        .args(["computer", "pair-token"])
        .env_remove("NEHA_CREDENTIAL")
        .env_remove("NEHA_TARGET");
    machine.apply(&mut command);
    let output = command.output().expect("neha computer runs");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "pair-token needs a signed-in Space:\nstdout: {stdout}"
    );
    assert!(
        stderr.contains("not signed in") && stderr.contains("neha login"),
        "the error says how to sign in:\n{stderr}"
    );
    assert!(stdout.is_empty(), "no token was printed: {stdout}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_from_a_real_space_pairs_and_comes_online() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), None);

    // A signed-in Admin mints a one-time token; the JSON and the text form
    // both carry it with its ten-minute single-use warning.
    let issued = run(
        &home,
        &credential,
        &["computer", "pair-token", "--name", "Lab", "--json"],
    );
    let issued: serde_json::Value = serde_json::from_str(&issued).unwrap();
    let token = issued["token"].as_str().expect("a token").to_owned();
    assert_eq!(token.len(), 43);
    assert_eq!(issued["expires_in"], 600);
    let shown = run(
        &home,
        &credential,
        &["computer", "pair-token", "--name", "Lab"],
    );
    assert!(shown.contains("10 minutes"), "{shown}");
    assert!(shown.contains("works once"), "{shown}");
    assert!(
        shown.contains("neha computer pair --connect --space "),
        "{shown}"
    );
    assert!(shown.contains(&url), "{shown}");

    // Another machine has no saved session; it pairs with only the token on
    // its standard input.
    let machine = MachineEnv::under(&home, &directory.path().join("machine"));
    let output = computer_command_with_stdin(
        &machine,
        None,
        &[
            "computer",
            "pair",
            "--space",
            &url,
            "--connect-stdin",
            "--yes",
        ],
        &format!("{token}\n"),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "pairing failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stdout.contains(&token) && !stderr.contains(&token),
        "the pairing token was echoed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    let computer = first_word(&field(&stdout, "Paired Computer "));
    assert!(
        !machine.computer_home.join("pending_pair.json").exists(),
        "the pending pairing is cleaned after success"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(machine.config_path()).unwrap()).unwrap();
    assert_eq!(saved["spaces"][0]["computer"], computer.as_str());
    assert_eq!(saved["spaces"][0]["space_url"], url);
    assert_eq!(saved["spaces"][0]["token"].as_str().map(str::len), Some(43));

    // The Space records the new Local Computer under the preset name.
    let listing = run(&home, &credential, &["computer", "list"]);
    assert!(
        listing.lines().any(|line| {
            line.starts_with(&format!("{computer}  "))
                && line.contains("  Lab  ")
                && line.contains("  local  ")
        }),
        "computer list shows the new Local Computer: {listing}"
    );

    // The daemon the User starts serves the new pairing and brings it online.
    let mut daemon = ComputerDaemon::spawn(&machine, &credential, &["computer", "run"]);
    daemon.expect_line(&format!("Computer {computer} is running for {url}."));
    let listed = wait_for_computer_online(&home, &credential, &computer);
    assert!(
        listed.lines().any(|line| {
            line.starts_with(&format!("{computer}  ")) && line.contains("  online  ")
        }),
        "{listed}"
    );

    // A spent token cannot pair a second machine; that machine saves nothing
    // and keeps no pending exchange.
    let other = MachineEnv::under(&home, &directory.path().join("other"));
    let refused = computer_command_with_stdin(
        &other,
        None,
        &[
            "computer",
            "pair",
            "--space",
            &url,
            "--connect-stdin",
            "--yes",
        ],
        &format!("{token}\n"),
    );
    let refused_stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "a spent token must not pair");
    assert!(
        refused_stderr.contains("HTTP 401") && refused_stderr.contains("generate a new token"),
        "a spent token tells the User to mint a new one:\n{refused_stderr}"
    );
    assert!(!other.config_path().exists());
    assert!(!other.computer_home.join("pending_pair.json").exists());

    drop(daemon);
    drop(server);
}
