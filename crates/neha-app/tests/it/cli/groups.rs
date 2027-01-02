//! Group, Task board and Group approval flows through the built CLI.

use super::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{GroupPrincipal, GroupRole};
use neha::surface::CommandCall;
use serde_json::{Value, json};

fn bot_entry(
    bot: Id,
    owner: Id,
    computer: Id,
    chat: Id,
    name: &str,
    description: Option<&str>,
) -> Value {
    json!({
        "id": bot,
        "owner": owner,
        "name": name,
        "computer": computer,
        "chat": chat,
        "viewer_chat": chat,
        "primary": false,
        "description": description,
    })
}

fn computer_view(computer: Id, owner: Id) -> Value {
    json!({
        "id": computer,
        "owner": owner,
        "kind": "local",
        "online": true,
        "working_dir": "/tmp/workspace",
        "name": "Local",
        "sharing": "shared",
        "space": true,
    })
}

fn bot_show(
    bot: Id,
    owner: Id,
    computer: Id,
    chat: Id,
    name: &str,
    description: Option<&str>,
) -> Value {
    json!({
        "bot": bot_entry(bot, owner, computer, chat, name, description),
        "computer": computer_view(computer, owner),
        "chat": {"id": chat, "owner": owner, "bot": bot},
    })
}

#[allow(clippy::too_many_arguments)]
fn board_view(
    board: Id,
    owner: Id,
    name: &str,
    description: Option<&str>,
    claimants: &[Id],
    everyone: Option<&str>,
    archived: bool,
    canvas: Option<&Value>,
) -> Value {
    let mut view = json!({
        "board": board,
        "owner": owner,
        "name": name,
        "description": description,
        "claimants": claimants,
        "tags": ["ops"],
        "created": "2026-01-01T00:00:00Z",
        "standalone": true,
        "members": [],
        "everyone": everyone,
        "archived": archived,
    });
    if let Some(canvas) = canvas {
        view["canvas"] = canvas.clone();
    }
    view
}

fn group_view(group: Id, owner: Id, name: &str, description: Option<&str>) -> Value {
    json!({
        "id": group,
        "owner": owner,
        "name": name,
        "description": description,
        "members": [],
        "everyone": null,
        "status": "idle",
        "active_runs": [],
        "deleted_bots": [],
        "archived": false,
    })
}

fn task_view(task: Id, board: Id, owner: Id, root: Id, state: &str) -> Value {
    json!({
        "task": task,
        "group": board,
        "root_message": root,
        "thread": root,
        "owner": owner,
        "assignee": null,
        "tags": [],
        "needs": [],
        "state": state,
        "active_run": null,
        "claimed_by": null,
        "created": "2026-01-01T00:00:00Z",
        "changed_seq": "1",
    })
}

fn thread_summary(thread: Id, board: Id, owner: Id, preview: &str) -> Value {
    json!({
        "thread": {
            "id": thread,
            "chat": board,
            "author": {"kind": "user", "id": owner},
            "preview": preview,
            "created": "2026-01-01T00:00:00Z",
            "created_seq": "1",
            "reply_count": 0,
            "participants": [{"kind": "user", "id": owner}],
            "last_activity": "2026-01-01T00:00:00Z",
            "last_activity_seq": "1",
        },
        "status": "idle",
    })
}

fn file_summary(file: Id, board: Id, owner: Id) -> Value {
    json!({
        "id": file,
        "chat": board,
        "name": "notes.md",
        "media_type": "text/markdown",
        "size": 11,
        "sha256": "00",
        "author": {"kind": "user", "id": owner},
        "at": "2026-01-01T00:00:00Z",
        "seq": "1",
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn descriptions_render_and_update_through_fake_space_commands() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let board = Id::new();
    let group = Id::new();
    let bot_description = Arc::new(Mutex::new(Some("Keeps the queue".to_owned())));
    let board_description = Arc::new(Mutex::new(None::<String>));
    let group_description = Arc::new(Mutex::new(None::<String>));
    let group_name = Arc::new(Mutex::new("Project".to_owned()));
    let bot_description_state = Arc::clone(&bot_description);
    let board_description_state = Arc::clone(&board_description);
    let group_description_state = Arc::clone(&group_description);
    let group_name_state = Arc::clone(&group_name);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotShow { bot: asked } if asked == bot => {
            let description = bot_description.lock().unwrap().clone();
            Ok(bot_show(
                bot,
                owner,
                computer,
                chat,
                "Scout",
                description.as_deref(),
            ))
        }
        CommandCall::BotList => {
            let description = bot_description.lock().unwrap().clone();
            Ok(json!([bot_entry(
                bot,
                owner,
                computer,
                chat,
                "Scout",
                description.as_deref()
            )]))
        }
        CommandCall::BotUpdate(update) if update.bot == bot => {
            assert!(update.name.is_none() && update.instructions.is_none());
            if update.clear_description {
                assert!(update.description.is_none());
                *bot_description_state.lock().unwrap() = None;
            } else {
                assert!(!update.clear_description);
                *bot_description_state.lock().unwrap() = update.description.clone();
            }
            let description = bot_description_state.lock().unwrap().clone();
            Ok(json!({
                "id": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
                "description": description,
                "user": owner,
            }))
        }
        CommandCall::BoardCreate {
            name, description, ..
        } => {
            assert_eq!(name, "Launch");
            assert_eq!(description.as_deref(), Some("Release coordination"));
            *board_description_state.lock().unwrap() = description;
            Ok(json!({"board": board}))
        }
        CommandCall::BoardShow { board: asked } if asked == board => {
            let description = board_description.lock().unwrap().clone();
            Ok(board_view(
                board,
                owner,
                "Launch",
                description.as_deref(),
                &[],
                None,
                false,
                None,
            ))
        }
        CommandCall::BoardList { .. } => {
            let description = board_description.lock().unwrap().clone();
            Ok(json!([board_view(
                board,
                owner,
                "Launch",
                description.as_deref(),
                &[],
                None,
                false,
                None
            )]))
        }
        CommandCall::TaskList { .. } => Ok(json!([])),
        CommandCall::BoardUpdate {
            board: asked,
            name,
            description,
            clear_description,
            claimants,
            tags,
        } if asked == board => {
            assert!(name.is_none() && claimants.is_none() && tags.is_none());
            if clear_description {
                assert!(description.is_none());
                *board_description_state.lock().unwrap() = None;
            } else {
                assert!(!clear_description);
                *board_description_state.lock().unwrap() = description.clone();
            }
            Ok(json!({"board": board}))
        }
        CommandCall::GroupCreate(create) if create.name == "Project" => {
            assert_eq!(create.description.as_deref(), Some("Planning"));
            assert!(create.users.is_empty() && create.bots.is_empty() && !create.public);
            *group_description_state.lock().unwrap() = create.description;
            Ok(json!({
                "group": group,
                "created": true,
                "user": owner,
                "public": false,
            }))
        }
        CommandCall::GroupShow { group: asked } if asked == group => {
            let description = group_description.lock().unwrap().clone();
            let name = group_name.lock().unwrap().clone();
            Ok(group_view(group, owner, &name, description.as_deref()))
        }
        CommandCall::GroupList => {
            let description = group_description.lock().unwrap().clone();
            let name = group_name.lock().unwrap().clone();
            Ok(json!([group_view(
                group,
                owner,
                &name,
                description.as_deref()
            )]))
        }
        CommandCall::GroupUpdate(update) if update.group == group => {
            if let Some(name) = update.name {
                *group_name_state.lock().unwrap() = name;
            }
            if update.clear_description {
                assert!(update.description.is_none());
                *group_description_state.lock().unwrap() = None;
            } else if let Some(description) = update.description {
                *group_description_state.lock().unwrap() = Some(description);
            }
            Ok(json!({"group": group, "user": owner}))
        }
        CommandCall::UserList => Ok(json!([{
            "id": owner,
            "display_name": "Ada",
            "role": "owner",
        }])),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let shown = run(&home, &credential, &["bot", "show", &bot.to_string()]);
    assert!(shown.contains("description: Keeps the queue"), "{shown}");
    let listed = run(&home, &credential, &["bot", "list"]);
    assert!(listed.contains("Keeps the queue"), "{listed}");
    let changed = run(
        &home,
        &credential,
        &[
            "bot",
            "set",
            &bot.to_string(),
            "--description",
            "Runs the release",
        ],
    );
    assert!(
        changed.contains("description: Runs the release"),
        "{changed}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot.to_string()]);
    assert!(shown.contains("description: Runs the release"), "{shown}");
    let cleared = run(
        &home,
        &credential,
        &["bot", "set", &bot.to_string(), "--clear-description"],
    );
    assert!(cleared.contains("description: cleared"), "{cleared}");
    let shown = run(&home, &credential, &["bot", "show", &bot.to_string()]);
    assert!(!shown.contains("description:"), "{shown}");

    let board_text = board.to_string();
    let created = run(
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
    );
    assert!(
        created.contains(&format!("Created Board {board}.")),
        "{created}"
    );
    let shown = run(&home, &credential, &["board", "show", &board_text]);
    assert!(
        shown.contains("description: Release coordination"),
        "{shown}"
    );
    let listed = run(&home, &credential, &["board", "list"]);
    assert!(listed.contains("Release coordination"), "{listed}");
    let changed = run(
        &home,
        &credential,
        &[
            "board",
            "update",
            &board_text,
            "--description",
            "Release and rollout",
        ],
    );
    assert!(
        changed.contains(&format!("Updated Board {board}.")),
        "{changed}"
    );
    let shown = run(&home, &credential, &["board", "show", &board_text]);
    assert!(
        shown.contains("description: Release and rollout"),
        "{shown}"
    );
    let cleared = run(
        &home,
        &credential,
        &["board", "update", &board_text, "--clear-description"],
    );
    assert!(
        cleared.contains(&format!("Updated Board {board}.")),
        "{cleared}"
    );
    let shown = run(&home, &credential, &["board", "show", &board_text]);
    assert!(!shown.contains("description:"), "{shown}");

    let group_text = group.to_string();
    let created = run(
        &home,
        &credential,
        &["group", "create", "Project", "--description", "Planning"],
    );
    assert!(
        created.contains(&format!("Created Group {group} (Project).")),
        "{created}"
    );
    let shown = run(&home, &credential, &["group", "show", &group_text]);
    assert!(shown.contains("description: Planning"), "{shown}");
    let listed = run(&home, &credential, &["group", "list"]);
    assert!(listed.contains("Planning"), "{listed}");
    let changed = run(
        &home,
        &credential,
        &[
            "group",
            "edit",
            &group_text,
            "--name",
            "Launch room",
            "--description",
            "Planning and rollout",
        ],
    );
    assert!(
        changed.contains(&format!("Updated Group {group}.")),
        "{changed}"
    );
    let shown = run(&home, &credential, &["group", "show", &group_text]);
    assert!(
        shown.contains("Launch room") && shown.contains("description: Planning and rollout"),
        "{shown}"
    );
    let cleared = run(
        &home,
        &credential,
        &["group", "edit", &group_text, "--clear-description"],
    );
    assert!(
        cleared.contains(&format!("Updated Group {group}.")),
        "{cleared}"
    );
    let shown = run(&home, &credential, &["group", "show", &group_text]);
    assert!(!shown.contains("description:"), "{shown}");

    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::BoardUpdate {
                clear_description: true,
                ..
            }
        )),
        "{commands:?}"
    );
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::GroupUpdate(update) if update.clear_description
        )),
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_thread_and_grant_commands_round_trip_through_a_fake_space() {
    let owner = Id::new();
    let computer = Id::new();
    let scout = Id::new();
    let scout_chat = Id::new();
    let group = Id::new();
    let board = Id::new();
    let task = Id::new();
    let root = Id::new();
    let follow = Id::new();
    let source = Id::new();
    let linked_task = Id::new();
    let file_id = Id::new();
    let canvas = Arc::new(Mutex::new(None::<Value>));
    let library_removed = Arc::new(AtomicBool::new(false));
    let claimants_cleared = Arc::new(AtomicBool::new(false));
    let canceled = Arc::new(AtomicBool::new(false));
    let archive_states = Arc::new(Mutex::new(Vec::new()));
    let canvas_state = Arc::clone(&canvas);
    let library_removed_state = Arc::clone(&library_removed);
    let claimants_cleared_state = Arc::clone(&claimants_cleared);
    let canceled_state = Arc::clone(&canceled);
    let archive_states_state = Arc::clone(&archive_states);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([bot_entry(
            scout, owner, computer, scout_chat, "Scout", None
        )])),
        CommandCall::GroupCreate(_) => Ok(json!({
            "group": group,
            "created": true,
            "user": owner,
            "public": false,
        })),
        CommandCall::GroupGrantSet {
            group: asked,
            principal,
            role,
        } => {
            assert_eq!(asked, group);
            assert_eq!(principal, GroupPrincipal::Bot { id: scout });
            assert_eq!(role, GroupRole::Post);
            Ok(json!({
                "group": group,
                "user": owner,
                "principal": principal,
                "role": role,
            }))
        }
        CommandCall::BoardCreate {
            name,
            description,
            users,
            bots,
            claimants,
            tags,
            public,
        } => {
            assert_eq!(name, "Launch");
            assert!(description.is_none());
            assert!(users.is_empty());
            assert_eq!(bots, vec![scout]);
            assert_eq!(claimants, vec![scout]);
            assert_eq!(tags, vec!["ops"]);
            assert!(!public);
            Ok(json!({"board": board}))
        }
        CommandCall::BoardShow { board: asked } if asked == board => {
            let claimants = if claimants_cleared.load(Ordering::SeqCst) {
                Vec::new()
            } else {
                vec![scout]
            };
            let canvas = canvas_state.lock().unwrap().clone();
            Ok(board_view(
                board,
                owner,
                "Launch",
                Some("Release coordination"),
                &claimants,
                Some("read"),
                false,
                canvas.as_ref(),
            ))
        }
        CommandCall::BoardList { archived } => Ok(json!([board_view(
            board,
            owner,
            "Launch",
            Some("Release coordination"),
            &[scout],
            Some("read"),
            archived,
            None
        )])),
        CommandCall::BoardGrantSet {
            board: asked,
            principal,
            role,
        } => {
            assert_eq!(asked, board);
            assert_eq!(principal, GroupPrincipal::Everyone);
            assert_eq!(role, GroupRole::Read);
            Ok(json!({"board": board}))
        }
        CommandCall::BoardGrantRevoke {
            board: asked,
            principal,
        } => {
            assert_eq!(asked, board);
            assert_eq!(principal, GroupPrincipal::Everyone);
            Ok(json!({"board": board}))
        }
        CommandCall::BoardUpdate {
            board: asked,
            claimants,
            ..
        } => {
            assert_eq!(asked, board);
            assert_eq!(claimants, Some(Vec::new()));
            claimants_cleared_state.store(true, Ordering::SeqCst);
            Ok(json!({"board": board}))
        }
        CommandCall::BoardArchive {
            board: asked,
            archived,
        } => {
            assert_eq!(asked, board);
            archive_states_state.lock().unwrap().push(archived);
            Ok(json!({"board": board}))
        }
        CommandCall::BoardCanvasSave {
            board: asked,
            expected_revision,
            content,
        } => {
            assert_eq!(asked, board);
            assert_eq!(expected_revision, 0);
            assert_eq!(content, "Launch plan");
            let saved = json!({
                "revision": 1,
                "content": "Launch plan",
                "updated_at": "2026-01-01T00:00:00Z",
                "updated_by": {"kind": "user", "id": owner},
            });
            *canvas_state.lock().unwrap() = Some(saved.clone());
            let mut result = saved;
            result["user"] = json!(owner);
            Ok(result)
        }
        CommandCall::BoardLibrary { board: asked, .. } => {
            assert_eq!(asked, board);
            let files = if library_removed.load(Ordering::SeqCst) {
                Vec::new()
            } else {
                vec![file_summary(file_id, board, owner)]
            };
            Ok(json!({"pages": [], "files": files}))
        }
        CommandCall::BoardFileDelete { board: asked, file } => {
            assert_eq!(asked, board);
            assert_eq!(file, file_id);
            library_removed_state.store(true, Ordering::SeqCst);
            Ok(json!({"board": board, "file": file}))
        }
        CommandCall::TaskCreate {
            group: container,
            text,
            tags,
            ..
        } => {
            assert_eq!(container, board);
            assert_eq!(text, "ship it");
            assert_eq!(tags, vec!["ops"]);
            Ok(json!({"task": task, "message": root, "state": "ready"}))
        }
        CommandCall::TaskShow { task: asked } if asked == task => {
            let state = if canceled.load(Ordering::SeqCst) {
                "canceled"
            } else {
                "ready"
            };
            Ok(task_view(task, board, owner, root, state))
        }
        CommandCall::TaskShow { task: asked } if asked == linked_task => {
            Ok(task_view(linked_task, board, owner, source, "ready"))
        }
        CommandCall::TaskList {
            board: Some(asked), ..
        } if asked == board => {
            let state = if canceled.load(Ordering::SeqCst) {
                "canceled"
            } else {
                "ready"
            };
            Ok(json!([task_view(task, board, owner, root, state)]))
        }
        CommandCall::TaskList {
            group: Some(asked), ..
        } if asked == group => Ok(json!([])),
        CommandCall::TaskUpdate {
            task: asked, tags, ..
        } => {
            assert_eq!(asked, task);
            assert_eq!(tags, Some(Vec::new()));
            Ok(json!({"task": task}))
        }
        CommandCall::TaskCancel { task: asked } => {
            assert_eq!(asked, task);
            canceled_state.store(true, Ordering::SeqCst);
            Ok(json!({"task": task, "state": "canceled"}))
        }
        CommandCall::TaskPromote {
            message,
            board: target,
            ..
        } => {
            assert_eq!(message, source);
            assert_eq!(target, Some(board));
            Ok(json!({"task": linked_task, "message": source, "state": "ready"}))
        }
        CommandCall::GroupThreadsList {
            group: container, ..
        } => {
            assert_eq!(container, board);
            Ok(json!([thread_summary(root, board, owner, "ship it")]))
        }
        CommandCall::MessageSend(send) => {
            let (message, expected_chat, expected_reply) = match send.text.as_str() {
                "root" => (root, board, None),
                "follow up" => (follow, board, Some(root)),
                "source" => (source, group, None),
                other => {
                    return Err((
                        neha::error::ErrorCode::InvalidArgument,
                        format!("unexpected Message text {other:?}"),
                    ));
                }
            };
            assert_eq!(send.chat, expected_chat);
            assert_eq!(send.reply_to, expected_reply);
            Ok(json!({"message": message, "sender": owner, "targets": []}))
        }
        CommandCall::ConversationRead {
            conversation,
            thread: Some(thread),
            ..
        } => {
            assert_eq!(conversation, board);
            assert_eq!(thread, root);
            Ok(json!({
                "messages": [
                    message_view(root, "root"),
                    message_view(follow, "follow up"),
                ],
                "has_more": false,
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
    let group_text = group.to_string();
    let board_text = board.to_string();

    let created = run(&home, &credential, &["group", "create", "Project"]);
    assert!(
        created.contains(&format!("Created Group {group}")),
        "{created}"
    );
    let granted = run(
        &home,
        &credential,
        &[
            "group",
            "grant",
            "set",
            &group_text,
            "--bot",
            "Scout",
            "post",
        ],
    );
    assert!(
        granted.contains(&format!("Set Bot {scout} on Group {group}.")),
        "{granted}"
    );
    let created = run(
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
    );
    assert!(
        created.contains(&format!("Created Board {board}.")),
        "{created}"
    );
    let listed = run(&home, &credential, &["board", "list"]);
    assert!(listed.contains("Launch"), "{listed}");
    run(
        &home,
        &credential,
        &["board", "grant", "set", &board_text, "--everyone", "read"],
    );
    let shown = run(&home, &credential, &["board", "show", &board_text]);
    assert!(
        shown.contains(&board_text)
            && shown.contains("Launch")
            && shown.contains("archived: false")
            && shown.contains("everyone: Read"),
        "{shown}"
    );
    let compact = run(
        &home,
        &credential,
        &["board", "show", &board_text, "--json"],
    );
    let details: Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(details["board"], json!(board));
    assert!(details["tasks"].is_object(), "{details}");
    assert!(details.get("view").is_none(), "{details}");
    run(
        &home,
        &credential,
        &["board", "revoke", &board_text, "--everyone"],
    );
    run(
        &home,
        &credential,
        &["board", "update", &board_text, "--clear-bots"],
    );
    let empty = run(&home, &credential, &["board", "show", &board_text]);
    assert!(empty.contains("0 claimant(s)"), "{empty}");

    let created = run(
        &home,
        &credential,
        &[
            "task",
            "create",
            "--board",
            &board_text,
            "--tag",
            "ops",
            "ship it",
        ],
    );
    let task_text = first_word(&created);
    assert_eq!(task_text, task.to_string());
    assert!(created.contains("ready"), "{created}");
    let tasks = run(
        &home,
        &credential,
        &["task", "list", "--board", &board_text],
    );
    assert!(
        tasks.contains(&task_text) && tasks.contains("ready"),
        "{tasks}"
    );
    let updated = run(
        &home,
        &credential,
        &["task", "update", &task_text, "--clear-tags"],
    );
    assert!(updated.contains("ready"), "{updated}");
    let by_group = run(
        &home,
        &credential,
        &["task", "list", "--group", &group_text],
    );
    assert!(!by_group.contains(&task_text), "{by_group}");
    let threads = run(
        &home,
        &credential,
        &["thread", "list", "--board", &board_text],
    );
    assert!(threads.contains("ship it"), "{threads}");
    let canceled = run(&home, &credential, &["task", "cancel", &task_text]);
    assert!(canceled.contains("canceled"), "{canceled}");
    let opened = run(
        &home,
        &credential,
        &["thread", "open", "--board", &board_text, "root"],
    );
    let root_text = first_word(&field(&opened, "Thread "));
    assert_eq!(root_text, root.to_string());
    run(
        &home,
        &credential,
        &[
            "thread",
            "reply",
            &root_text,
            "--board",
            &board_text,
            "follow up",
        ],
    );
    let history = run(
        &home,
        &credential,
        &["thread", "read", &root_text, "--board", &board_text],
    );
    assert!(history.contains("follow up"), "{history}");
    let opened = run(
        &home,
        &credential,
        &["thread", "open", "--group", &group_text, "source"],
    );
    let source_text = first_word(&field(&opened, "Thread "));
    let linked = run(
        &home,
        &credential,
        &["task", "promote", &source_text, "--board", &board_text],
    );
    assert!(linked.contains("ready"), "{linked}");
    let file = directory.path().join("notes.md");
    std::fs::write(&file, "Launch plan").unwrap();
    let saved = run(
        &home,
        &credential,
        &[
            "board",
            "canvas",
            "save",
            &board_text,
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(saved.contains("Saved Canvas at revision 1."), "{saved}");
    assert_eq!(
        run(
            &home,
            &credential,
            &["board", "canvas", "read", &board_text]
        )
        .trim(),
        "Launch plan"
    );
    run(&home, &credential, &["board", "archive", &board_text]);
    assert!(run(&home, &credential, &["board", "list", "--archived"]).contains(&board_text));
    run(&home, &credential, &["board", "restore", &board_text]);
    let listed_library = run(
        &home,
        &credential,
        &["board", "library", "list", &board_text, "--json"],
    );
    let library_json: Value = serde_json::from_str(&listed_library).unwrap();
    assert_eq!(library_json["files"][0]["id"], json!(file_id));
    assert_eq!(library_json["files"][0]["name"], json!("notes.md"));
    let removed = run(
        &home,
        &credential,
        &[
            "board",
            "library",
            "remove",
            &board_text,
            &file_id.to_string(),
        ],
    );
    assert!(
        removed.contains(&format!("Removed File {file_id} from Board {board}.")),
        "{removed}"
    );
    let empty_library = run(
        &home,
        &credential,
        &["board", "library", "list", &board_text, "--json"],
    );
    let empty_json: Value = serde_json::from_str(&empty_library).unwrap();
    assert!(empty_json["files"].as_array().unwrap().is_empty());

    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::BoardCanvasSave {
                expected_revision: 0,
                ..
            }
        )),
        "{commands:?}"
    );
    drop(commands);
    assert_eq!(*archive_states.lock().unwrap(), vec![true, false]);
    space.abort();
}

#[derive(Clone, Debug)]
struct BoardUploadRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

const UPLOAD_FILE_ID: &str = "0190a5d0-0000-7000-8000-000000000301";

async fn board_upload_stub(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<BoardUploadRequest>>>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::Json<Value> {
    let path = match uri.query() {
        Some(query) => format!("{}?{query}", uri.path()),
        None => uri.path().to_owned(),
    };
    requests.lock().unwrap().push(BoardUploadRequest {
        method: method.to_string(),
        path,
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        content_type: headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: body.to_vec(),
    });
    axum::Json(json!({
        "id": UPLOAD_FILE_ID,
        "chat": Id::new(),
        "name": "notes.md",
        "media_type": "text/markdown",
        "size": body.len(),
        "sha256": "00",
        "author": {"kind": "user", "id": Id::new()},
        "at": "2026-01-01T00:00:00Z",
        "seq": "1",
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn board_library_upload_posts_the_file_and_prints_the_summary() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(board_upload_stub)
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
    let credential = fake_credential(directory.path(), &url);
    let board = Id::new();
    let file = directory.path().join("notes.md");
    std::fs::write(&file, "Launch plan").unwrap();
    let output = run(
        &home,
        &credential,
        &[
            "board",
            "library",
            "upload",
            &board.to_string(),
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(
        output.contains(&format!(
            "Uploaded {UPLOAD_FILE_ID} (notes.md, 11 bytes) to Board {board}."
        )),
        "{output}"
    );
    let requests = requests.lock().unwrap();
    let [upload] = requests.as_slice() else {
        panic!("one upload request, not {requests:?}");
    };
    assert_eq!(upload.method, "POST");
    assert!(
        upload
            .path
            .starts_with(&format!("/api/chats/{board}/files?")),
        "{}",
        upload.path
    );
    assert!(upload.path.contains("name=notes.md"), "{}", upload.path);
    assert!(
        upload.path.contains("media_type=text%2Fplain"),
        "{}",
        upload.path
    );
    assert_eq!(upload.body, b"Launch plan");
    assert_eq!(upload.authorization.as_deref(), Some("Bearer token"));
    assert_eq!(
        upload.content_type.as_deref(),
        Some("application/octet-stream")
    );
    drop(requests);
    server.abort();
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
