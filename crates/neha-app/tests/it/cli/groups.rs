//! Group, Task board and Group approval flows through the built CLI.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn descriptions_round_trip_through_bot_board_and_group_commands() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    // A Bot's description shows in `bot show` and `bot list`, changes, and clears.
    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--description", "Keeps the queue"],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("description: Keeps the queue"), "{shown}");
    let listed = run(&home, &credential, &["bot", "list"]);
    assert!(listed.contains("Keeps the queue"), "{listed}");
    run(
        &home,
        &credential,
        &["bot", "set", &bot, "--description", "Runs the release"],
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("description: Runs the release"), "{shown}");
    run(
        &home,
        &credential,
        &["bot", "set", &bot, "--clear-description"],
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(!shown.contains("description:"), "{shown}");

    // A Board's description shows in `board show` and `board list`.
    let board = first_word(&field(
        &run(
            &home,
            &credential,
            &[
                "board",
                "create",
                "--name",
                "Launch",
                "--description",
                "Release coordination",
            ],
        ),
        "Created Board ",
    ))
    .trim_end_matches('.')
    .to_owned();
    let shown = run(&home, &credential, &["board", "show", &board]);
    assert!(
        shown.contains("description: Release coordination"),
        "{shown}"
    );
    let listed = run(&home, &credential, &["board", "list"]);
    assert!(listed.contains("Release coordination"), "{listed}");
    run(
        &home,
        &credential,
        &[
            "board",
            "update",
            &board,
            "--description",
            "Release and rollout",
        ],
    );
    let shown = run(&home, &credential, &["board", "show", &board]);
    assert!(
        shown.contains("description: Release and rollout"),
        "{shown}"
    );
    run(
        &home,
        &credential,
        &["board", "update", &board, "--clear-description"],
    );
    let shown = run(&home, &credential, &["board", "show", &board]);
    assert!(!shown.contains("description:"), "{shown}");

    // A Group's description shows in `group show` and `group list`; `group edit`
    // changes the name and description together.
    let group = first_word(&field(
        &run(
            &home,
            &credential,
            &["group", "create", "Project", "--description", "Planning"],
        ),
        "Created Group ",
    ));
    let shown = run(&home, &credential, &["group", "show", &group]);
    assert!(shown.contains("description: Planning"), "{shown}");
    let listed = run(&home, &credential, &["group", "list"]);
    assert!(listed.contains("Planning"), "{listed}");
    run(
        &home,
        &credential,
        &[
            "group",
            "edit",
            &group,
            "--name",
            "Launch room",
            "--description",
            "Planning and rollout",
        ],
    );
    let shown = run(&home, &credential, &["group", "show", &group]);
    assert!(
        shown.contains("Launch room") && shown.contains("description: Planning and rollout"),
        "{shown}"
    );
    run(
        &home,
        &credential,
        &["group", "edit", &group, "--clear-description"],
    );
    let shown = run(&home, &credential, &["group", "show", &group]);
    assert!(!shown.contains("description:"), "{shown}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn task_board_and_grant_cli_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let group = first_word(&field(
        &run(&home, &credential, &["group", "create", "Project"]),
        "Created Group ",
    ));
    let _scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));

    run(
        &home,
        &credential,
        &["group", "grant", "set", &group, "--bot", "Scout", "post"],
    );
    let board = first_word(&field(
        &run(
            &home,
            &credential,
            &[
                "board",
                "create",
                "--name",
                "Launch",
                "--bot",
                "Scout",
                "--claimant",
                "Scout",
                "--tag",
                "ops",
            ],
        ),
        "Created Board ",
    ))
    .trim_end_matches('.')
    .to_owned();
    let listed = run(&home, &credential, &["board", "list"]);
    assert!(listed.contains("Launch"), "{listed}");
    run(
        &home,
        &credential,
        &["board", "grant", "set", &board, "--everyone", "read"],
    );
    let shown = run(&home, &credential, &["board", "show", &board]);
    assert!(
        shown.contains(&board)
            && shown.contains("Launch")
            && shown.contains("archived: false")
            && shown.contains("everyone: Read"),
        "{shown}"
    );
    let compact = run(&home, &credential, &["board", "show", &board, "--json"]);
    let details: serde_json::Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(details["board"], board);
    assert!(details["tasks"].is_object());
    assert!(details.get("view").is_none());
    run(
        &home,
        &credential,
        &["board", "revoke", &board, "--everyone"],
    );
    run(
        &home,
        &credential,
        &["board", "update", &board, "--clear-bots"],
    );
    let empty = run(&home, &credential, &["board", "show", &board]);
    assert!(empty.contains("0 claimant(s)"), "{empty}");

    let created = run(
        &home,
        &credential,
        &[
            "task", "create", "--board", &board, "--tag", "ops", "ship it",
        ],
    );
    let task = first_word(&created);
    assert!(created.contains("ready"), "{created}");
    let tasks = run(&home, &credential, &["task", "list", "--board", &board]);
    assert!(tasks.contains(&task), "{tasks}");
    assert!(tasks.contains("ready"), "{tasks}");
    let by_board = run(&home, &credential, &["task", "list", "--board", &board]);
    assert!(by_board.contains(&task), "{by_board}");
    let updated = run(
        &home,
        &credential,
        &["task", "update", &task, "--clear-tags"],
    );
    assert!(updated.contains("ready"), "{updated}");
    let by_group = run(&home, &credential, &["task", "list", "--group", &group]);
    assert!(!by_group.contains(&task), "{by_group}");
    let threads = run(&home, &credential, &["thread", "list", "--board", &board]);
    assert!(threads.contains("ship it"), "{threads}");
    let canceled = run(&home, &credential, &["task", "cancel", &task]);
    assert!(canceled.contains("canceled"), "{canceled}");
    let opened = run(
        &home,
        &credential,
        &["thread", "open", "--board", &board, "root"],
    );
    let root = first_word(&field(&opened, "Thread "));
    run(
        &home,
        &credential,
        &["thread", "reply", &root, "--board", &board, "follow up"],
    );
    let history = run(
        &home,
        &credential,
        &["thread", "read", &root, "--board", &board],
    );
    assert!(history.contains("follow up"), "{history}");
    let opened = run(
        &home,
        &credential,
        &["thread", "open", "--group", &group, "source"],
    );
    let source = first_word(&field(&opened, "Thread "));
    let linked = run(
        &home,
        &credential,
        &["task", "promote", &source, "--board", &board],
    );
    assert!(linked.contains("ready"), "{linked}");
    let file = directory.path().join("notes.md");
    std::fs::write(&file, "Launch plan").unwrap();
    run(
        &home,
        &credential,
        &[
            "board",
            "canvas",
            "save",
            &board,
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert_eq!(
        run(&home, &credential, &["board", "canvas", "read", &board]).trim(),
        "Launch plan"
    );
    run(&home, &credential, &["board", "archive", &board]);
    assert!(run(&home, &credential, &["board", "list", "--archived"]).contains(&board));
    run(&home, &credential, &["board", "restore", &board]);
    let uploaded = run(
        &home,
        &credential,
        &[
            "board",
            "library",
            "upload",
            &board,
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(uploaded.contains("notes.md"), "{uploaded}");
    let listed_library = run(
        &home,
        &credential,
        &["board", "library", "list", &board, "--json"],
    );
    let library_json: serde_json::Value = serde_json::from_str(&listed_library).unwrap();
    let uploaded_id = library_json["files"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(library_json["files"][0]["name"], "notes.md");
    run(
        &home,
        &credential,
        &["board", "library", "remove", &board, &uploaded_id],
    );
    let empty_library = run(
        &home,
        &credential,
        &["board", "library", "list", &board, "--json"],
    );
    let empty_json: serde_json::Value = serde_json::from_str(&empty_library).unwrap();
    assert!(empty_json["files"].as_array().unwrap().is_empty());

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn group_commands_manage_members_and_a_send_follows_every_run() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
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
    let invitation = run(&home, &credential, &["invitation", "create"]);
    let link = field(&invitation, "Invitation: ");
    run(&home, &member_credential, &["join", &link, "--name", "Eve"]);

    let scout_created = run(&home, &credential, &["bot", "create", "Scout"]);
    let scout = first_word(&field(&scout_created, "Created Bot "));
    let scout_chat = field(&scout_created, "Chat:");
    let helper = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Helper"]),
        "Created Bot ",
    ));
    for bot in [&scout, &helper] {
        run(&home, &credential, &["bot", "share", bot, "--user", "Eve"]);
    }

    let created = run(
        &home,
        &credential,
        &[
            "group", "create", "Project", "--user", "Eve", "--bot", "Scout",
        ],
    );
    let group = first_word(&field(&created, "Created Group "));
    let listed = run(&home, &credential, &["group", "list"]);
    assert!(listed.contains(&format!("{group}  Project")), "{listed}");
    let shown = run(&home, &credential, &["group", "show", &group]);
    assert!(shown.contains("Eve"), "{shown}");
    assert!(shown.contains(&format!("bot {scout}  Scout")), "{shown}");

    run(
        &home,
        &credential,
        &["group", "member", "remove", &group, "--user", "Eve"],
    );
    assert!(
        !run(&home, &credential, &["group", "show", &group]).contains("Eve"),
        "the User was removed by name"
    );
    let users = run(&home, &credential, &["user", "list"]);
    let eve = users
        .lines()
        .find(|line| line.contains("Eve"))
        .and_then(|line| line.split_whitespace().last())
        .expect("Eve's local User identifier")
        .to_owned();
    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--user", &eve],
    );
    assert!(
        run(&home, &credential, &["group", "show", &group]).contains("Eve"),
        "the User was added by identifier"
    );

    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--bot", "Helper"],
    );
    assert!(
        run(&home, &credential, &["group", "show", &group]).contains("Helper"),
        "the Bot was added by name"
    );
    run(
        &home,
        &credential,
        &["group", "member", "remove", &group, "--bot", &helper],
    );
    assert!(
        !run(&home, &credential, &["group", "show", &group]).contains("Helper"),
        "the Bot was removed by identifier"
    );
    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--bot", &helper],
    );

    script.say("Scout reply.");
    let sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            "Scout",
            "--user",
            "Eve",
            "hello Scout",
        ],
    );
    assert!(sent.contains("Scout reply."), "{sent}");
    assert!(sent.contains("  run "), "{sent}");

    // The reply id comes from the same Group record the CLI sends into.
    let loaded = neha_app::client::test_support::load_credential_from(&credential).unwrap();
    let messages: Vec<neha_space::state::MessageView> = neha_app::client::command_typed(
        &loaded,
        neha::surface::CommandCall::ConversationRead {
            conversation: group.parse().unwrap(),
            from: None,
            thread: None,
        },
    )
    .await
    .unwrap();
    let reply = messages
        .iter()
        .find(|message| {
            matches!(message.author, neha::record::Author::Bot(_)) && message.text == "Scout reply."
        })
        .unwrap()
        .id
        .to_string();
    script.say("Reply to the Bot.");
    let replied = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--reply-to",
            &reply,
            "answer that",
        ],
    );
    assert!(replied.contains("Reply to the Bot."), "{replied}");

    script.say("Everyone reply.");
    script.say("Everyone reply.");
    let everyone = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--all-bots",
            "hello both",
        ],
    );
    assert_eq!(
        everyone.matches("Everyone reply.").count(),
        2,
        "every addressed Bot's reply is printed: {everyone}"
    );
    assert_eq!(everyone.matches("  run ").count(), 2, "{everyone}");
    assert_eq!(script.requests(), 4, "{everyone}");

    let refused = cli(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "--cwd", "/tmp", "hello"],
    );
    assert!(!refused.status.success(), "a Group refuses --cwd");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("Group send cannot name"),
        "{:?}",
        refused.stderr
    );
    let sheet = directory.path().join("groupledger.csv");
    std::fs::write(&sheet, "a,b\n1,2\n").unwrap();
    script.say("The Group file arrived.");
    let sent_file = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            "Scout",
            "--file",
            sheet.to_str().unwrap(),
            "read the Group ledger",
        ],
    );
    assert!(sent_file.contains("The Group file arrived."), "{sent_file}");
    assert!(sent_file.contains("groupledger.csv"), "{sent_file}");
    let group_files = run(&home, &credential, &["chat", "files", "--group", &group]);
    let group_file = first_word(&group_files);
    assert!(group_files.contains("groupledger.csv"), "{group_files}");

    // The same File name in a Chat is a search decoy: --group must narrow the
    // answer to the Group's own File.
    script.say("The Chat file arrived.");
    run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &scout_chat,
            "--file",
            sheet.to_str().unwrap(),
            "read the Chat ledger",
        ],
    );
    let chat_file = first_word(&run(
        &home,
        &credential,
        &["chat", "files", "--chat", &scout_chat],
    ));
    assert_ne!(group_file, chat_file);
    let found = run(
        &home,
        &credential,
        &["search", "groupledger", "--group", &group],
    );
    assert!(found.contains(&format!("(File {group_file})")), "{found}");
    assert!(!found.contains(&format!("(File {chat_file})")), "{found}");

    let listening = run(
        &home,
        &credential,
        &["group", "bot", "subscribe", &group, &scout, "new_threads"],
    );
    assert!(listening.contains("answers new_threads"), "{listening}");
    script.say("Listening reply.");
    let heard = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "hello listeners"],
    );
    assert!(heard.contains("Listening reply."), "{heard}");
    assert_eq!(heard.matches("  run ").count(), 1, "{heard}");
    script.say("");
    let silent = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "silent listener"],
    );
    assert!(silent.contains("(succeeded)"), "{silent}");
    assert!(!silent.contains("Bot:"), "{silent}");
    let mentions = run(
        &home,
        &credential,
        &["group", "bot", "subscribe", &group, &scout, "mentions"],
    );
    assert!(mentions.contains("answers mentions"), "{mentions}");
    let requests = script.requests();
    let ignored = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "nobody addressed"],
    );
    assert!(ignored.contains("Sent "), "{ignored}");
    assert!(!ignored.contains("  run "), "{ignored}");
    assert_eq!(
        script.requests(),
        requests,
        "an unaddressed Message starts no Run"
    );

    let refused = cli(&home, &credential, &["group", "leave", &group]);
    assert!(!refused.status.success(), "the Group Owner does not leave");
    let left = run(&home, &member_credential, &["group", "leave", &group]);
    assert_eq!(left.trim(), format!("Left Group {group}."));
    assert!(
        !run(&home, &member_credential, &["group", "list"]).contains(&group),
        "the member no longer lists the Group"
    );
    assert!(
        !cli(&home, &member_credential, &["group", "show", &group])
            .status
            .success(),
        "the member no longer reads the Group"
    );
    let deleted = run(&home, &credential, &["group", "delete", &group]);
    assert_eq!(deleted.trim(), format!("Deleted Group {group}."));
    assert!(
        !run(&home, &credential, &["group", "list"]).contains(&group),
        "the deleted Group is gone"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_keeps_its_group_history_and_tombstone() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-delete-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let computer = local_computer(directory, &base, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["group", "create", "Archive", "--bot", &computer.bot],
        ),
        "Created Group ",
    ));
    script.say("Before deletion.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            &computer.bot,
            "remember this",
        ],
    );
    assert!(sent.contains("Before deletion."), "{sent}");

    let member_credential = computer.path().join("member").join("credential.json");
    let invitation = run(
        &computer.home,
        &computer.credential,
        &["invitation", "create"],
    );
    run(
        &computer.home,
        &member_credential,
        &["join", &field(&invitation, "Invitation: "), "--name", "Eve"],
    );
    let refused = cli(
        &computer.home,
        &member_credential,
        &["bot", "delete", &computer.bot, "--yes"],
    );
    assert!(!refused.status.success(), "only the Owner deletes a Bot");
    let unconfirmed = cli(
        &computer.home,
        &computer.credential,
        &["bot", "delete", &computer.bot],
    );
    assert!(!unconfirmed.status.success(), "a script must pass --yes");
    let error = String::from_utf8_lossy(&unconfirmed.stderr);
    assert!(error.contains("--yes"), "{error}");
    assert!(
        run(
            &computer.home,
            &computer.credential,
            &["bot", "show", &computer.bot]
        )
        .contains("Scout"),
        "the unconfirmed delete left the Bot in place"
    );

    if tty_available() {
        let mut terminal = TtyCli::spawn(
            &computer.home,
            &computer.credential,
            &["bot", "delete", &computer.bot],
        );
        terminal.expect_containing("Delete Bot ");
        terminal.answer("no");
        let (succeeded, output) = terminal.finish();
        assert!(
            !succeeded,
            "a declined confirmation deletes nothing: {output}"
        );
        assert!(output.contains("not confirmed"), "{output}");
        assert!(
            run(
                &computer.home,
                &computer.credential,
                &["bot", "show", &computer.bot]
            )
            .contains("Scout"),
            "the declined delete left the Bot in place"
        );
    }

    let deleted = run(
        &computer.home,
        &computer.credential,
        &["bot", "delete", &computer.bot, "--yes"],
    );
    assert_eq!(deleted.trim(), format!("Deleted Bot {}.", computer.bot));
    assert!(
        !cli(
            &computer.home,
            &computer.credential,
            &["bot", "show", &computer.bot],
        )
        .status
        .success(),
        "the deleted Bot is no longer readable"
    );
    assert!(
        !run(&computer.home, &computer.credential, &["bot", "list"]).contains(&computer.bot),
        "the deleted Bot leaves the roster"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["group", "show", &group],
    );
    assert!(!shown.contains(&computer.bot), "{shown}");
    let history = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", "--group", &group],
    );
    assert!(history.contains("User: remember this"), "{history}");
    assert!(history.contains("Bot: Before deletion."), "{history}");

    let loaded =
        neha_app::client::test_support::load_credential_from(&computer.credential).unwrap();
    let group_view: neha_space::state::GroupView = neha_app::client::command_typed(
        &loaded,
        neha::surface::CommandCall::GroupShow {
            group: group.parse().unwrap(),
        },
    )
    .await
    .unwrap();
    assert!(
        group_view.deleted_bots.iter().any(|tombstone| {
            tombstone.bot.to_string() == computer.bot && tombstone.name == "Scout"
        }),
        "the Group keeps the deleted Bot's tombstone: {group_view:?}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_noninteractive_group_send_reports_every_waiting_approval() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    let helper = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["bot", "create", "Helper", "--computer", "local"],
        ),
        "Created Bot ",
    ));
    let helper_chat = run(&computer.home, &computer.credential, &["bot", "list"]);
    let helper_chat = helper_chat
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("Helper"))
        .and_then(|line| line.rsplit("chat ").next())
        .unwrap()
        .trim()
        .to_owned();
    approve_first_use(&computer.home, &computer.credential, &helper_chat, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &[
                "group",
                "create",
                "Review",
                "--bot",
                &computer.bot,
                "--bot",
                &helper,
            ],
        ),
        "Created Group ",
    ));
    for bot in [&computer.bot, &helper] {
        run(
            &computer.home,
            &computer.credential,
            &[
                "rule",
                "add",
                "--bot",
                bot,
                "--effect",
                "ask",
                "--tool",
                "shell",
                "--command-prefix",
                "printf",
            ],
        );
    }
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    assert_eq!(
        rules.lines().count(),
        2,
        "both Bots have an Ask rule: {rules}"
    );
    assert!(rules.contains(&computer.bot), "{rules}");
    assert!(rules.contains(&helper), "{rules}");
    // Both Bots ask the Model before either can finish its tool call. Queue
    // both calls first so one Bot cannot consume the other's final text.
    for bot in [&computer.bot, &helper] {
        script.call(
            "shell",
            serde_json::json!({"command": format!("printf {bot}")}),
        );
    }
    for _ in [&computer.bot, &helper] {
        script.say("The Group action ran.");
    }

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--group", &group, "--all-bots", "review"],
    );
    let mut approvals = Vec::new();
    for line in sent.lines().filter(|line| line.starts_with("run ")) {
        if line.contains("is waiting for approval ") {
            approvals.push(waiting_run(line));
        }
    }
    assert_eq!(
        approvals.len(),
        2,
        "both waiting approvals are reported: {sent}"
    );
    assert_eq!(
        sent.matches("is waiting for approval ").count(),
        2,
        "{sent}"
    );
    assert_eq!(script.requests(), 6, "{sent}");
    for (run_id, approval) in approvals {
        run(
            &computer.home,
            &computer.credential,
            &["approval", "allow", &approval],
        );
        wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    }

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_group_approval_offers_no_always_allow() {
    if !local_computer_ready() || !tty_available() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["group", "create", "Review", "--bot", &computer.bot],
        ),
        "Created Group ",
    ));
    run(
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
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf group"}));
    script.say("The Group action was allowed.");
    let mut terminal = TtyCli::spawn(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            &computer.bot,
            "review",
        ],
    );
    terminal.expect_containing("Approval ");
    terminal.answer("a");
    let (succeeded, output) = terminal.finish();
    assert!(succeeded, "{output}");
    assert!(output.contains("The Group action was allowed."), "{output}");
    assert!(!output.contains("Always allow"), "{output}");
    assert!(output.contains("[a]llow / [d]eny / [q]uit"), "{output}");

    drop(computer);
    provider_task.abort();
}
