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
    assert_eq!(script.requests(), 3, "{everyone}");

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
