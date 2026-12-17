//! `neha subagent list` and `show` through the built CLI against a fake Space.

use super::*;

use neha::id::Id;

#[tokio::test(flavor = "multi_thread")]
async fn subagent_list_resolves_one_conversation_and_show_reads_its_detail() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let subagent = Id::new();
    let run_id = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([{
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
            "viewer_chat": chat,
            "primary": true,
        }])),
        CommandCall::ChatList => Ok(json!([{
            "id": chat,
            "owner": owner,
            "bot": bot,
            "status": "idle",
            "active_run": null,
            "plan": null,
            "bot_name": "Scout",
            "bot_picture": null,
            "bot_usable": true,
        }])),
        CommandCall::GroupList => Ok(json!([{
            "id": group,
            "owner": owner,
            "name": "Research Team",
            "members": [],
        }])),
        CommandCall::SubagentList {
            chat: asked,
            limit: None,
        } if asked == chat => Ok(json!({
            "subagents": [{
                "subagent": subagent,
                "title": "Research",
                "status": "failed",
                "runs": 1,
            }],
        })),
        CommandCall::SubagentList {
            chat: asked,
            limit: None,
        } if asked == group => Ok(json!({"subagents": []})),
        CommandCall::SubagentShow { subagent: asked } if asked == subagent => Ok(json!({
            "subagent": subagent,
            "title": "Research",
            "status": "failed",
            "acting": owner,
            "chat": chat,
            "run": run_id,
            "started_at": "2026-12-06T01:02:03Z",
            "error": "the fake Provider refused the child",
            "steps": 0,
            "plan": 0,
            "can_stop": false,
            "output": null,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    // The default is the Primary Bot's Chat, and one row per Subagent.
    let listed = run(&home, &credential, &["subagent", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains(subagent.to_string().as_str()))
        .unwrap_or_else(|| panic!("the Subagent is not listed:\n{listed}"));
    assert!(line.contains("  failed  "), "{line}");
    assert!(line.contains("  1 run  Research"), "{line}");

    // `--bot` reads the name or identifier and opens the same Chat; `--chat`
    // names it directly.
    let by_bot = run(&home, &credential, &["subagent", "list", "--bot", "Scout"]);
    assert_eq!(by_bot, listed);
    let by_bot_id = run(
        &home,
        &credential,
        &["subagent", "list", "--bot", &bot.to_string()],
    );
    assert_eq!(by_bot_id, listed);
    let by_chat = run(
        &home,
        &credential,
        &["subagent", "list", "--chat", &chat.to_string()],
    );
    assert_eq!(by_chat, listed);

    // A Group by name or identifier resolves to its own Conversation, which
    // has none.
    assert_eq!(
        run(
            &home,
            &credential,
            &["subagent", "list", "--group", "Research Team"],
        )
        .trim(),
        "No Subagents."
    );
    assert_eq!(
        run(
            &home,
            &credential,
            &["subagent", "list", "--group", &group.to_string()],
        )
        .trim(),
        "No Subagents.",
        "a Group identifier reads the same Group"
    );

    // `--json` keeps the Space's list answer for a script.
    let answer: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["subagent", "list", "--json"])).unwrap();
    assert_eq!(answer["subagents"][0]["subagent"], json!(subagent));
    assert_eq!(answer["subagents"][0]["title"], "Research");
    assert_eq!(answer["subagents"][0]["status"], "failed");
    assert_eq!(answer["subagents"][0]["runs"], 1);

    // `show` names the failing Run and its cause; `--json` keeps the fields.
    let shown = run(
        &home,
        &credential,
        &["subagent", "show", &subagent.to_string()],
    );
    assert!(
        shown.starts_with(&format!("Subagent {subagent}: failed\n")),
        "{shown}"
    );
    assert!(shown.contains(&format!("  run {run_id}")), "{shown}");
    assert!(
        shown.contains("  started_at 2026-12-06T01:02:03Z"),
        "{shown}"
    );
    assert!(shown.contains("  plan 0 entries"), "{shown}");
    assert!(shown.contains("  steps 0"), "{shown}");
    assert!(
        shown
            .lines()
            .any(|line| line.trim_start().starts_with("error ") && line.contains("refused")),
        "{shown}"
    );
    let detail: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["subagent", "show", &subagent.to_string(), "--json"],
    ))
    .unwrap();
    assert_eq!(detail["subagent"], json!(subagent));
    assert_eq!(detail["run"], json!(run_id));
    assert_eq!(detail["status"], "failed");
    assert!(detail["started_at"].is_string(), "{detail}");
    assert!(
        detail["error"]
            .as_str()
            .is_some_and(|error| error.contains("refused")),
        "{detail}"
    );
    assert_eq!(detail["plan"], 0);
    assert_eq!(detail["steps"], 0);

    // The default list resolves the Primary Bot's Chat; `--chat` reads one.
    let commands = commands.lock().unwrap();
    let lists = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::SubagentList { chat, limit: None } => Some(*chat),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        lists,
        vec![chat, chat, chat, chat, group, group, chat],
        "each list reads its resolved Conversation: {commands:?}"
    );
    drop(commands);

    // A Conversation target is one of the three, never several.
    let refused = cli(
        &home,
        &credential,
        &[
            "subagent",
            "list",
            "--chat",
            &chat.to_string(),
            "--bot",
            "Scout",
        ],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
    space.abort();
}
