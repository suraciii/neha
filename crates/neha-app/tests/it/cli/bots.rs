//! Bot, memory and compacted-chat CLI flows.

use super::*;

#[test]
fn a_bot_owner_renames_it_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    assert!(run(&home, &credential, &["bot", "list"]).contains("Scout"));

    // The Space trims the name the owner sends, so the name it shows is the
    // name it recorded.
    let renamed = run(
        &home,
        &credential,
        &["bot", "rename", &bot, "  Pathfinder  "],
    );
    assert!(renamed.contains("Renamed Bot"), "{renamed}");
    assert!(renamed.contains("Pathfinder"), "{renamed}");
    let listed = run(&home, &credential, &["bot", "list"]);
    assert!(listed.contains("Pathfinder"), "{listed}");
    assert!(!listed.contains("Scout"), "{listed}");

    // A blank name is refused and the old name stays.
    let blank = cli(&home, &credential, &["bot", "rename", &bot, "   "]);
    assert!(!blank.status.success());
    let stderr = String::from_utf8_lossy(&blank.stderr);
    assert!(stderr.contains("needs a name"), "{stderr}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("Pathfinder"), "{shown}");

    // The rename replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(
        super::space_port(&restarted_url),
        super::space_port(&url),
        "the Space restarts on its own port"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("Pathfinder"), "{shown}");
}

#[test]
fn a_bot_owner_chooses_the_primary_bot_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");

    // A User starts with the initial Neha as Primary Bot; deleting it leaves
    // the User owning no Bot and therefore no Primary Bot.
    let initial = run(&home, &credential, &["bot", "primary"]);
    assert!(initial.contains("Neha"), "{initial}");
    let neha = first_word(&field(&initial, "Primary Bot: "));
    run(&home, &credential, &["bot", "delete", &neha, "--yes"]);
    assert_eq!(
        run(&home, &credential, &["bot", "primary"]).trim(),
        "No Primary Bot."
    );

    let scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));
    let writer = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Writer"]),
        "Created Bot ",
    ));

    let set = run(&home, &credential, &["bot", "primary", "set", &scout]);
    assert!(set.contains(&scout), "{set}");
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(
        viewed.contains(&scout) && viewed.contains("Scout"),
        "{viewed}"
    );
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains("Scout"))
        .expect("Scout is listed");
    assert!(line.ends_with("primary"), "{line}");
    let writer_line = listed
        .lines()
        .find(|line| line.contains("Writer"))
        .expect("Writer is listed");
    assert!(!writer_line.ends_with("primary"), "{writer_line}");

    // The choice replaces the earlier one, and no command clears it.
    run(&home, &credential, &["bot", "primary", "set", &writer]);
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(viewed.contains(&writer), "{viewed}");
    let removed = cli(&home, &credential, &["bot", "primary", "clear"]);
    assert!(!removed.status.success(), "primary clear is removed");

    // Deleting the Primary Bot makes the first remaining owned Bot Primary.
    run(&home, &credential, &["bot", "delete", &writer, "--yes"]);
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(viewed.contains(&scout), "{viewed}");
    assert!(viewed.contains("Scout"), "{viewed}");

    // The fallback replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, _url, _invite) = serve_on(&home, port);
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(viewed.contains(&scout), "{viewed}");
    assert!(viewed.contains("Scout"), "{viewed}");
}

#[test]
fn a_shared_only_user_has_no_primary_and_needs_a_chat_target() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member = directory.path().join("member").join("credential.json");

    // Eve deletes her initial Neha so she owns no Bot and only sees Bots
    // shared with her.
    let invitation = run(&home, &credential, &["invitation", "create"]);
    let link = field(&invitation, "Invitation: ");
    run(&home, &member, &["join", &link, "--name", "Eve"]);
    let eve_initial = run(&home, &member, &["bot", "primary"]);
    if eve_initial.contains("Primary Bot: ") {
        let eve_neha = first_word(&field(&eve_initial, "Primary Bot: "));
        run(&home, &member, &["bot", "delete", &eve_neha, "--yes"]);
    }
    let scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));
    let writer = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Writer"]),
        "Created Bot ",
    ));
    for bot in [&scout, &writer] {
        run(&home, &credential, &["bot", "share", bot, "--user", "Eve"]);
    }

    let listed = run(&home, &member, &["bot", "list"]);
    assert!(
        listed.contains("Scout") && listed.contains("Writer"),
        "{listed}"
    );
    assert_eq!(
        run(&home, &member, &["bot", "primary"]).trim(),
        "No Primary Bot."
    );

    // Shared Bots give the Member Chats, but never a Primary Bot.
    run(
        &home,
        &member,
        &["chat", "send", "--bot", &scout, "--no-wait", "one"],
    );
    run(
        &home,
        &member,
        &["chat", "send", "--bot", &writer, "--no-wait", "two"],
    );
    let ambiguous = cli(&home, &member, &["chat", "send", "again"]);
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(
        stderr.contains("pass --chat or --bot"),
        "several shared Chats need an identifier: {stderr}"
    );

    drop(server);
}

#[test]
fn a_bot_owner_cannot_toggle_space_management_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");

    // The User's initial Neha is the Primary Bot as soon as the User joins, so
    // it manages the Space without any enablement.
    let initial = run(&home, &credential, &["bot", "primary"]);
    assert!(initial.contains("Neha"), "{initial}");
    let neha = first_word(&field(&initial, "Primary Bot: "));
    let shown = run(&home, &credential, &["bot", "show", &neha]);
    assert!(!shown.contains("manage Bots and Groups"), "{shown}");
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains(neha.as_str()))
        .expect("Neha is listed");
    assert!(line.ends_with("primary"), "{line}");
    assert!(!line.contains("manage"), "{line}");

    // The per-Bot capability is retired: `--manage-bots` is no longer a `bot
    // set` argument, so clap refuses it before any command runs.
    for value in ["on", "off"] {
        let refused = cli(
            &home,
            &credential,
            &["bot", "set", &neha, "--manage-bots", value],
        );
        assert!(!refused.status.success(), "the retired flag is refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("--manage-bots"), "{stderr}");
        assert!(
            stderr.to_lowercase().contains("unexpected argument"),
            "{stderr}"
        );
    }
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains(neha.as_str()))
        .expect("Neha is listed");
    assert!(!line.contains("manage"), "{line}");

    // `bot set` still names its remaining choices and no longer offers the
    // retired flag.
    let empty = cli(&home, &credential, &["bot", "set", &neha]);
    assert!(!empty.status.success(), "an empty update is refused");
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(stderr.contains("--model"), "{stderr}");
    assert!(!stderr.contains("--manage-bots"), "{stderr}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_uses_the_primary_bot_when_a_space_has_several_chats() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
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
    // The Provider write offered Neha; the test names its own two Bots.
    let scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));
    let writer = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Writer"]),
        "Created Bot ",
    ));
    run(&home, &credential, &["bot", "primary", "set", &writer]);
    let chats = run(&home, &credential, &["chat", "list"]);
    let chat_of = |bot: &str| {
        chats
            .lines()
            .find(|line| line.split_whitespace().nth(2) == Some(bot))
            .and_then(|line| line.split_whitespace().next())
            .map(str::to_owned)
            .expect("the Bot has a Chat")
    };
    let writer_chat = chat_of(&writer);
    let scout_chat = chat_of(&scout);

    // No --bot and no --chat: the Primary Bot is the target.
    script.say("Hello from the primary.");
    let sent = run(&home, &credential, &["chat", "send", "hello"]);
    assert!(sent.contains("Hello from the primary."), "{sent}");
    assert!(run(&home, &credential, &["chat", "read", &writer_chat]).contains("User: hello"));
    assert!(
        !run(&home, &credential, &["chat", "read", &scout_chat]).contains("hello"),
        "the other Chat stays untouched"
    );

    // Deleting the Primary Bot selects the first remaining owned Bot, so the
    // same identifier-free send still has one target.
    run(&home, &credential, &["bot", "delete", &writer, "--yes"]);
    let primary = run(&home, &credential, &["bot", "primary"]);
    assert!(primary.contains("Neha"), "{primary}");
    let neha = first_word(&field(&primary, "Primary Bot: "));
    let neha_chat = chat_of(&neha);
    script.say("Hello from the fallback.");
    let sent = run(&home, &credential, &["chat", "send", "again"]);
    assert!(sent.contains("Hello from the fallback."), "{sent}");
    assert!(
        run(&home, &credential, &["chat", "read", &neha_chat]).contains("User: again"),
        "the fallback Primary Bot receives the send"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_reads_and_removes_memory_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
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
    let chat = field(&created, "Chat:");
    let users = run(&home, &credential, &["user", "list"]);
    let user = users
        .lines()
        .find(|line| line.contains("Ada"))
        .and_then(|line| line.split_whitespace().last())
        .expect("Ada's local User identifier")
        .to_owned();

    // A Bot with no memory says how a User writes one, and how much room each
    // kind has.
    let empty = run(&home, &credential, &["bot", "memory", &bot]);
    assert!(
        empty.contains("No memory entries. Ask the Bot in a Chat to remember something."),
        "{empty}"
    );
    assert!(empty.contains("rule: 0 B used / 4.0 KiB limit"), "{empty}");
    assert!(empty.contains("note: 0 B used / 16 KiB limit"), "{empty}");

    // The list shape names no Bot, so the CLI refuses it instead of reading
    // some other Bot's memory.
    let missing = cli(&home, &credential, &["bot", "memory"]);
    assert!(!missing.status.success(), "`bot memory` needs a Bot");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("needs a Bot"), "{stderr}");

    // A run the owner starts writes a rule; the CLI shows its id, kind, scope,
    // author, source, size, and content, with the text escaped onto one line.
    let rule = "Keep the deploy notes current.\n\tCheck them every week.";
    script.call(
        "remember",
        serde_json::json!({"kind": "rule", "scope": "owner", "text": rule}),
    );
    script.say("I will remember.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "remember the deploy notes"],
    );
    assert!(sent.contains("I will remember."), "{sent}");

    let listed = run(&home, &credential, &["bot", "memory", &bot]);
    let row = listed.lines().next().expect("the memory entry line");
    let memory = first_word(row);
    assert!(row.contains("  rule  owner  "), "{listed}");
    assert!(row.contains(&format!("author {user}")), "{listed}");
    assert!(row.contains("source run "), "{listed}");
    assert!(
        listed.contains(r"Keep the deploy notes current.\n\tCheck them every week."),
        "the entry's line breaks are escaped:\n{listed}"
    );
    assert!(
        listed.contains(&format!("rule: {} B used / 4.0 KiB limit", rule.len())),
        "{listed}"
    );
    assert!(listed.contains("note: 0 B used / 16 KiB limit"), "{listed}");

    // The owner removes the entry by the id the listing printed.
    let removed = run(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot, &memory],
    );
    assert!(
        removed.contains(&format!("Removed memory {memory}.")),
        "{removed}"
    );
    let empty_again = run(&home, &credential, &["bot", "memory", &bot]);
    assert!(
        empty_again.contains("Ask the Bot in a Chat to remember something."),
        "{empty_again}"
    );
    assert!(
        empty_again.contains("rule: 0 B used / 4.0 KiB limit"),
        "{empty_again}"
    );

    // A removal the Space refuses exits non-zero with its reason.
    let refused = cli(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot, &memory],
    );
    assert!(!refused.status.success(), "a removed entry is gone");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such memory entry"), "{stderr}");

    // The owner adds a note and edits it from the CLI. The add derives the
    // owner scope from bot show, and the edit keeps the note's kind.
    let added = run(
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
    let note = first_word(&field(&added, "Saved memory "))
        .trim_end_matches('.')
        .to_owned();
    let edited = run(
        &home,
        &credential,
        &[
            "bot",
            "memory",
            "edit",
            &bot,
            &note,
            "The deploy log is in eng/deploy.md and changes weekly.",
        ],
    );
    let edited_note = first_word(&field(&edited, "Saved memory "))
        .trim_end_matches('.')
        .to_owned();
    assert!(
        edited.contains(&format!("Saved memory {edited_note}.")),
        "{edited}"
    );
    let listed = run(&home, &credential, &["bot", "memory", &bot]);
    assert!(
        listed.contains("The deploy log is in eng/deploy.md and changes weekly."),
        "{listed}"
    );
    assert!(listed.contains("  note  owner  "), "{listed}");
    assert!(listed.contains("source command "), "{listed}");
    run(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot, &edited_note],
    );

    provider_task.abort();
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_read_marks_a_compacted_chat_without_its_summary() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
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
    let chat = field(&created, "Chat:");

    // Two Messages build the Chat's history; the third request is refused as
    // larger than the context, so the run compacts the span, writes its
    // summary, and retries.
    let summary = "an earlier summary standing in for the first notes";
    // Long Messages make a short summary strictly shorter than the span it
    // replaces, so the refused request is retried. The summary header carries
    // its cursor and guidance, so the span must exceed it.
    let long = |prefix: &str| format!("{prefix}{}", "x".repeat(500));
    for (text, reply) in [
        (long("first "), "first done".to_owned()),
        (long("second "), "second done".to_owned()),
    ] {
        script.say(&reply);
        let sent = run(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, &text],
        );
        assert!(sent.contains(&reply), "{sent}");
    }
    script.too_large();
    script.say(r#"[{"text": "the owner sent two notes"}]"#);
    script.say(summary);
    script.say("done after the retry");
    let third = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "third"],
    );
    // `chat send` still echoes the run's reply after a compaction.
    assert!(third.contains("done after the retry"), "{third}");

    let read = run(&home, &credential, &["chat", "read", &chat]);
    let lines: Vec<&str> = read.lines().collect();
    let position = |line: &str| -> usize {
        lines
            .iter()
            .position(|shown| shown.contains(line))
            .unwrap_or_else(|| panic!("no `{line}` Message in:\n{read}"))
    };
    let first = position("User: first");
    let (second, third) = (position("User: second"), position("User: third"));
    let marker = lines
        .iter()
        .position(|line| line == &"  (earlier Messages were compacted)")
        .unwrap_or_else(|| panic!("no compaction marker in:\n{read}"));
    // The boundary is inside the first dialogue, so the marker follows one of
    // its Messages and the third Message stays after the summary's span.
    assert!(
        first < marker && marker < second && second < third,
        "the marker follows a compacted Message:\n{read}"
    );
    assert_eq!(
        read.matches("(earlier Messages were compacted)").count(),
        1,
        "one Message ends the compacted span:\n{read}"
    );
    assert!(
        !read.contains(summary),
        "the summary text is never printed:\n{read}"
    );
    // Every original Message stays in the listing, the compacted span included.
    for expected in [
        "User: first",
        "Bot: first done",
        "User: second",
        "Bot: second done",
        "User: third",
        "Bot: done after the retry",
    ] {
        assert!(read.contains(expected), "`{expected}` is missing:\n{read}");
    }

    provider_task.abort();
    drop(server);
}
