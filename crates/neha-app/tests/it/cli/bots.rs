//! Bot, memory, and send-target CLI flows through the built CLI.

use super::*;

use neha::id::Id;

/// Writes a credential that signs in the given Account, so an owner-only
/// scope can be asserted without reading the random credential back.
fn credential_for(directory: &Path, url: &str, account: Id) -> PathBuf {
    let path = directory.join("credential.json");
    let credential = serde_json::json!({
        "version": 1,
        "kind": "host",
        "url": url,
        "token": "token",
        "account": {
            "id": account,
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

/// The required Bot fields one list entry carries.
fn bot_entry(
    bot: Id,
    owner: Id,
    computer: Id,
    chat: Id,
    name: &str,
    primary: bool,
) -> serde_json::Value {
    serde_json::json!({
        "id": bot,
        "owner": owner,
        "name": name,
        "computer": computer,
        "chat": chat,
        "viewer_chat": chat,
        "primary": primary,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_list_rename_primary_and_retired_flags_through_the_cli() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let computer = Id::new();
    let neha = Id::new();
    let neha_chat = Id::new();
    let scout = Id::new();
    let scout_chat = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([
            bot_entry(neha, owner, computer, neha_chat, "Neha", true),
            bot_entry(scout, owner, computer, scout_chat, "Scout", false),
        ])),
        CommandCall::BotUpdate(update) if update.bot == scout => {
            let name = update.name.clone().unwrap_or_default();
            if name.trim().is_empty() {
                return Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "a Bot needs a name".to_owned(),
                ));
            }
            Ok(json!({
                "id": scout,
                "owner": owner,
                "name": name.trim(),
                "computer": computer,
                "chat": scout_chat,
                "user": owner,
            }))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    // The list marks only the Primary Bot, and no Bot shows a management flag.
    let listed = run(&home, &credential, &["bot", "list"]);
    let neha_row = listed
        .lines()
        .find(|line| line.contains(neha.to_string().as_str()))
        .expect("Neha is listed");
    assert!(neha_row.ends_with("  primary"), "{neha_row}");
    assert!(!neha_row.contains("manage"), "{neha_row}");
    let scout_row = listed
        .lines()
        .find(|line| line.contains(scout.to_string().as_str()))
        .expect("Scout is listed");
    assert!(!scout_row.contains("primary"), "{scout_row}");

    assert_eq!(
        run(&home, &credential, &["bot", "primary"]).trim(),
        format!("Primary Bot: {neha} (Neha)")
    );
    // The retired `bot primary set` subcommand is refused by the parser
    // before the Space is asked.
    let refused = cli(
        &home,
        &credential,
        &["bot", "primary", "set", &scout.to_string()],
    );
    assert!(!refused.status.success(), "a Primary Bot change is refused");

    // A rename sends the raw name and prints the recorded one.
    let renamed = run(
        &home,
        &credential,
        &["bot", "rename", &scout.to_string(), "  Pathfinder  "],
    );
    assert_eq!(
        renamed.trim(),
        format!("Renamed Bot {scout} to Pathfinder.")
    );
    let blank = cli(
        &home,
        &credential,
        &["bot", "rename", &scout.to_string(), "   "],
    );
    assert!(!blank.status.success());
    assert!(
        String::from_utf8_lossy(&blank.stderr).contains("a Bot needs a name"),
        "{}",
        String::from_utf8_lossy(&blank.stderr)
    );

    // The retired `primary clear` subcommand and `--manage-bots` flag are
    // refused by the parser, never sent to the Space.
    let removed = cli(&home, &credential, &["bot", "primary", "clear"]);
    assert!(!removed.status.success(), "primary clear is removed");
    for value in ["on", "off"] {
        let refused = cli(
            &home,
            &credential,
            &["bot", "set", &neha.to_string(), "--manage-bots", value],
        );
        assert!(!refused.status.success(), "the retired flag is refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("--manage-bots"), "{stderr}");
        assert!(
            stderr.to_lowercase().contains("unexpected argument"),
            "{stderr}"
        );
    }
    let empty = cli(&home, &credential, &["bot", "set", &neha.to_string()]);
    assert!(!empty.status.success(), "an empty update is refused");
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(stderr.contains("--model"), "{stderr}");
    assert!(!stderr.contains("--manage-bots"), "{stderr}");

    let commands = commands.lock().unwrap();
    let renamed = commands.iter().filter_map(|command| match command {
        CommandCall::BotUpdate(update) if update.bot == scout => Some(update.name.as_deref()),
        _ => None,
    });
    assert_eq!(
        renamed.collect::<Vec<_>>(),
        vec![Some("  Pathfinder  "), Some("   ")],
        "only the two rename commands reached the Space: {commands:?}"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, CommandCall::BotUpdate(_)))
            .count(),
        2,
        "no refused flag reached the Space: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// The Space names a Primary Bot refusal; the CLI sends the command as
/// asked and prints that sentence unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn bot_delete_and_share_pass_the_space_refusal_through() {
    use neha::surface::CommandCall;

    let neha = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotDelete { .. } => Err((
            neha::error::ErrorCode::InvalidArgument,
            "Primary Bot cannot be deleted".to_owned(),
        )),
        CommandCall::BotSharing(sharing) if sharing.bot == neha => Err((
            neha::error::ErrorCode::InvalidArgument,
            "Primary Bot cannot be shared".to_owned(),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let bot = neha.to_string();

    for (arguments, sentence) in [
        (
            vec!["bot", "delete", bot.as_str(), "--yes"],
            "Primary Bot cannot be deleted",
        ),
        (
            vec!["bot", "share", bot.as_str(), "--everyone"],
            "Primary Bot cannot be shared",
        ),
    ] {
        let output = cli(&home, &credential, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("the Space refused (invalid_argument): {sentence}")),
            "{arguments:?}: {stderr}"
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("Deleted Bot"),
            "{arguments:?} reports no deletion"
        );
    }

    let commands = commands.lock().unwrap();
    assert!(
        matches!(
            commands.as_slice(),
            [CommandCall::BotDelete { .. }, CommandCall::BotSharing(_)]
        ),
        "each command reached the Space once: {commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_memory_commands_send_scope_and_remove_entries() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let entry = Id::new();
    let note = Id::new();
    let source = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotShow { bot: asked } if asked == bot => Ok(json!({
            "bot": bot_entry(bot, owner, computer, chat, "Scout", false),
            "computer": {
                "id": computer,
                "owner": owner,
                "kind": "local",
                "online": true,
                "workspace": "/tmp/workspace",
                "name": "Local",
                "sharing": "shared",
                "space": true,
            },
            "chat": {"id": chat, "owner": owner, "bot": bot},
        })),
        CommandCall::MemoryList { bot: asked } if asked == bot => Ok(json!({
            "entries": [{
                "memory": entry,
                "kind": "rule",
                "scope": "owner",
                "scope_id": null,
                "author": owner,
                "author_bot": false,
                "source": source,
                "source_kind": "message",
                "size": 30,
                "readable": true,
                "removable": true,
                "text": "Keep the deploy notes current.",
            }],
            "used": {"rule": 30, "note": 0},
            "limits": {"rule": 4000, "note": 16000},
        })),
        CommandCall::MemorySave {
            kind,
            scope,
            scope_id,
            text,
            replaces,
            ..
        } => {
            let memory = if replaces == Some(entry) { entry } else { note };
            match (kind, scope, scope_id, replaces) {
                (
                    neha::memory::MemoryKind::Rule,
                    neha::memory::MemoryScope::Owner,
                    None,
                    Some(entry),
                ) if text == "The deploy log changed weekly." => Ok(json!({
                    "memory": memory,
                    "kind": kind,
                    "scope": scope,
                    "scope_id": scope_id,
                    "replaced": [entry],
                    "remaining": {"rule": 4000, "note": 16000},
                    "user": owner,
                })),
                (neha::memory::MemoryKind::Note, neha::memory::MemoryScope::Owner, None, None)
                    if text == "The deploy log is in eng/deploy.md." =>
                {
                    Ok(json!({
                        "memory": memory,
                        "kind": kind,
                        "scope": scope,
                        "scope_id": scope_id,
                        "replaced": [],
                        "remaining": {"rule": 4000, "note": 16200},
                        "user": owner,
                    }))
                }
                other => Err((
                    neha::error::ErrorCode::InvalidArgument,
                    format!("the fake Space did not expect memory save {other:?}"),
                )),
            }
        }
        CommandCall::MemoryRemove {
            bot: asked,
            memory: removed,
        } if asked == bot && removed == entry => Ok(json!({"memory": removed, "user": owner})),
        CommandCall::MemoryRemove {
            memory: removed, ..
        } => Err((
            neha::error::ErrorCode::NotFound,
            format!("no such memory entry {removed}"),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = credential_for(directory.path(), &url, owner);
    let bot_text = bot.to_string();
    let entry_text = entry.to_string();

    // A missing Bot is refused before any command is sent.
    let missing = cli(&home, &credential, &["bot", "memory"]);
    assert!(!missing.status.success(), "`bot memory` needs a Bot");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("needs a Bot"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let listed = run(&home, &credential, &["bot", "memory", &bot_text]);
    let row = listed.lines().next().expect("the memory entry line");
    assert!(row.contains(&entry_text), "{row}");
    assert!(row.contains("  rule  owner  "), "{row}");
    assert!(row.contains(&format!("author {owner}")), "{row}");
    assert!(row.contains(&format!("source message {source}")), "{row}");
    assert!(
        row.contains("30 chars  Keep the deploy notes current."),
        "{row}"
    );
    assert!(
        listed.contains("rule: 30 chars used / 4000 chars limit"),
        "{listed}"
    );
    assert!(
        listed.contains("note: 0 chars used / 16000 chars limit"),
        "{listed}"
    );

    // The add derives the owner scope from `bot show`.
    let added = run(
        &home,
        &credential,
        &[
            "bot",
            "memory",
            "add",
            &bot_text,
            "--kind",
            "note",
            "The deploy log is in eng/deploy.md.",
        ],
    );
    assert_eq!(added.trim(), format!("Saved memory {note}."));

    // The edit keeps the entry's kind, scope, and scope id.
    let edited = run(
        &home,
        &credential,
        &[
            "bot",
            "memory",
            "edit",
            &bot_text,
            &entry_text,
            "The deploy log changed weekly.",
        ],
    );
    assert_eq!(edited.trim(), format!("Saved memory {entry}."));

    let removed = run(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot_text, &entry_text],
    );
    assert_eq!(removed.trim(), format!("Removed memory {entry}."));

    // A refusal from the Space keeps its reason.
    let unknown_entry = Id::new().to_string();
    let missing = cli(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot_text, &unknown_entry],
    );
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no such memory entry"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let commands = commands.lock().unwrap();
    let saves = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::MemorySave {
                kind,
                scope,
                scope_id,
                replaces,
                ..
            } => Some((*kind, *scope, *scope_id, *replaces)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        saves,
        vec![
            (
                neha::memory::MemoryKind::Note,
                neha::memory::MemoryScope::Owner,
                None,
                None,
            ),
            (
                neha::memory::MemoryKind::Rule,
                neha::memory::MemoryScope::Owner,
                None,
                Some(entry),
            ),
        ],
        "each save carries its derived scope and replacement: {commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_uses_the_primary_bot_and_refuses_an_ambiguous_target() {
    use neha::surface::{CommandCall, MessageSend};

    let owner = Id::new();
    let computer = Id::new();
    let scout = Id::new();
    let scout_chat = Id::new();
    let writer = Id::new();
    let writer_chat = Id::new();
    let run_id = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([
            bot_entry(scout, owner, computer, scout_chat, "Scout", false),
            bot_entry(writer, owner, computer, writer_chat, "Writer", true),
        ])),
        CommandCall::MessageSend(_) => Ok(json!({
            "message": Id::new(),
            "sender": owner,
            "targets": [{"kind": "queued", "bot": writer, "run": run_id, "position": 2}],
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    // No --bot and no --chat: the Primary Bot's Chat is the target.
    let output = run(&home, &credential, &["chat", "send", "--no-wait", "hello"]);
    assert!(
        output.contains(&format!("queued (position 2) run {run_id} bot {writer}")),
        "{output}"
    );
    let commands = commands.lock().unwrap();
    let sent = commands
        .iter()
        .find_map(|command| match command {
            CommandCall::MessageSend(MessageSend { chat, text, .. }) => Some((*chat, text.clone())),
            _ => None,
        })
        .expect("the send reached the Space");
    assert_eq!(sent, (writer_chat, "hello".to_owned()));
    drop(commands);
    space.abort();

    // A User with no Primary Bot and several Chats must name one.
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([
            bot_entry(scout, owner, computer, scout_chat, "Scout", false),
            bot_entry(writer, owner, computer, writer_chat, "Writer", false),
        ])),
        CommandCall::ChatList => Ok(json!([
            {
                "id": scout_chat,
                "owner": owner,
                "bot": scout,
                "status": "idle",
                "active_run": null,
                "plan": null,
                "bot_name": "Scout",
                "bot_picture": null,
                "bot_usable": true,
            },
            {
                "id": writer_chat,
                "owner": owner,
                "bot": writer,
                "status": "idle",
                "active_run": null,
                "plan": null,
                "bot_name": "Writer",
                "bot_picture": null,
                "bot_usable": true,
            },
        ])),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let credential = fake_credential(directory.path(), &url);
    let ambiguous = cli(&home, &credential, &["chat", "send", "again"]);
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(
        stderr.contains("pass --chat or --bot"),
        "several Chats need an identifier: {stderr}"
    );
    space.abort();
}

/// A URL import maps only the preview fetch failures; an import that fails
/// after a successful preview keeps the Space's own error.
#[tokio::test(flavor = "multi_thread")]
async fn bot_import_from_a_url_maps_only_the_preview_fetch_errors() {
    use neha::surface::CommandCall;

    let digest = "a".repeat(64);
    let preview = {
        let digest = digest.clone();
        move |hard_blocked: bool, warnings: serde_json::Value| {
            json!({
                "file": digest.clone(),
                "size": 128,
                "template": {
                    "name": "Cart",
                    "description": "Shopping helper.",
                    "picture": null,
                    "guidelines": 1,
                    "starter_prompts": 0,
                    "skills": 0,
                    "skill_scripts": 0,
                    "plugins": 0,
                    "setup_notes": 0,
                    "soft_warnings": 0,
                },
                "plugins": [],
                "can_install_plugins": false,
                "skills_instructions_only": false,
                "warnings": warnings,
                "hard_blocked": hard_blocked,
            })
        }
    };
    let import_digest = digest.clone();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotTemplatePreview(request) => {
            assert_eq!(request.file, None, "a URL preview sends no stored file");
            let url = request.url.expect("the CLI names the URL");
            if url.ends_with("/missing") {
                Err((
                    neha::error::ErrorCode::NotFound,
                    "This template link is no longer available.".to_owned(),
                ))
            } else if url.ends_with("/unreachable") {
                Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "the Space could not reach the remote host".to_owned(),
                ))
            } else if url.ends_with("/invalid-template") {
                Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "the template is not valid: bad format".to_owned(),
                ))
            } else if url.ends_with("/hard-blocked") {
                Ok(preview(
                    true,
                    json!([{
                        "path": "guidelines[0]",
                        "severity": "hard_block",
                        "rule": "api_key",
                        "snippet": "sk-[redacted]",
                    }]),
                ))
            } else {
                Ok(preview(false, json!([])))
            }
        }
        CommandCall::BotTemplateImport(request) => {
            assert_eq!(request.file.as_deref(), Some(import_digest.as_str()));
            assert_eq!(
                request.url, None,
                "the import after a preview uses the previewed file"
            );
            if request.name.as_deref() == Some("   ") {
                Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "a Bot needs a name".to_owned(),
                ))
            } else {
                Err((
                    neha::error::ErrorCode::InvalidArgument,
                    format!("the fake Space did not expect {request:?}"),
                ))
            }
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    // Preview success, then the import command fails on its own argument:
    // the Space's error is shown unchanged, not as a fetch failure.
    let output = cli(
        &home,
        &credential,
        &[
            "bot",
            "import",
            "https://pages.example.com/t/valid",
            "--name",
            "   ",
            "--yes",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the Space refused (invalid_argument): a Bot needs a name"),
        "{stderr}"
    );
    assert!(!stderr.contains("This link cannot be fetched"), "{stderr}");
    {
        let recorded = commands.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        assert!(matches!(recorded[0], CommandCall::BotTemplatePreview(_)));
        assert!(matches!(recorded[1], CommandCall::BotTemplateImport(_)));
    }
    commands.lock().unwrap().clear();

    // A gone link keeps its unavailable sentence.
    let output = cli(
        &home,
        &credential,
        &[
            "bot",
            "import",
            "https://pages.example.com/t/missing",
            "--yes",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("This template link is no longer available."),
        "{stderr}"
    );
    assert!(!stderr.contains("This link cannot be fetched"), "{stderr}");
    {
        let recorded = commands.lock().unwrap().clone();
        assert!(
            matches!(recorded.as_slice(), [CommandCall::BotTemplatePreview(_)]),
            "{recorded:?}"
        );
    }
    commands.lock().unwrap().clear();

    // A preview fetch refusal maps to the generic unreachable sentence.
    let output = cli(
        &home,
        &credential,
        &[
            "bot",
            "import",
            "https://pages.example.com/t/unreachable",
            "--yes",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("This link cannot be fetched from this Space."),
        "{stderr}"
    );
    assert!(
        !stderr.contains("the Space could not reach the remote host"),
        "{stderr}"
    );
    {
        let recorded = commands.lock().unwrap().clone();
        assert!(
            matches!(recorded.as_slice(), [CommandCall::BotTemplatePreview(_)]),
            "{recorded:?}"
        );
    }
    commands.lock().unwrap().clear();

    // A template validation refusal keeps the Space's masked message.
    let output = cli(
        &home,
        &credential,
        &[
            "bot",
            "import",
            "https://pages.example.com/t/invalid-template",
            "--yes",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the template is not valid: bad format"),
        "{stderr}"
    );
    assert!(!stderr.contains("This link cannot be fetched"), "{stderr}");
    {
        let recorded = commands.lock().unwrap().clone();
        assert!(
            matches!(recorded.as_slice(), [CommandCall::BotTemplatePreview(_)]),
            "{recorded:?}"
        );
    }
    commands.lock().unwrap().clear();

    // A hard-blocked preview prints only masked findings and never imports.
    let output = cli(
        &home,
        &credential,
        &[
            "bot",
            "import",
            "https://pages.example.com/t/hard-blocked",
            "--yes",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the template contains credentials at guidelines[0]"),
        "{stderr}"
    );
    assert!(!stderr.contains("This link cannot be fetched"), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("blocked API key at guidelines[0]"),
        "{stdout}"
    );
    assert!(!stdout.contains("sk-live"), "{stdout}");
    {
        let recorded = commands.lock().unwrap().clone();
        assert!(
            matches!(recorded.as_slice(), [CommandCall::BotTemplatePreview(_)]),
            "{recorded:?}"
        );
    }
    space.abort();
}
