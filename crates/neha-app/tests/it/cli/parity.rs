//! Notifications, approval exceptions, Computers, Skills, catalog search, and
//! MCP commands through a fake Space.

use super::*;

use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{NotificationScope, RuleEffect};
use neha::surface::{CommandCall, ProviderProtocol};
use serde_json::{Value, json};

fn computer_view(computer: Id, owner: Id, name: &str) -> Value {
    json!({
        "id": computer,
        "owner": owner,
        "kind": "local",
        "online": true,
        "working_dir": "/tmp/workspace",
        "name": name,
        "sharing": "shared",
        "space": true,
    })
}

fn approval_exception(id: &str, effect: &str, text: &str, enabled: bool) -> Value {
    json!({
        "id": id,
        "effect": effect,
        "text": text,
        "enabled": enabled,
        "created_at": 0,
    })
}

fn skill_detail(skill: Id, owner: Id, description: &str, scripts: &[(String, String)]) -> Value {
    json!({
        "skill": skill,
        "library": "space",
        "bot": null,
        "name": "weekly-report",
        "description": description,
        "body": "Run the script.",
        "scripts": scripts
            .iter()
            .map(|(name, content)| json!({
                "name": name,
                "sha256": "00",
                "content": content,
            }))
            .collect::<Vec<_>>(),
        "references": [],
        "assets": [],
        "by": owner,
        "plugin": null,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn notification_and_approval_exception_commands_render_fake_space_answers() {
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::NotificationList => Ok(json!({
            "mutes": [{"scope": {"kind": "space"}, "muted": true}],
        })),
        CommandCall::NotificationMute { scope, muted } => {
            assert_eq!(scope, NotificationScope::Space);
            Ok(json!({"scope": {"kind": "space"}, "muted": muted}))
        }
        CommandCall::PreferenceList => Ok(json!({
            "in_flight_mode": "steer",
            "approval_mode": "standard",
            "auto_review_available": false,
            "approval_exceptions": [
                approval_exception("builtin:payments", "ask", "", true),
            ],
        })),
        CommandCall::ApprovalExceptionAdd { effect, text } => {
            assert_eq!(effect, RuleEffect::Allow);
            assert_eq!(text, "Allow routine status reads");
            Ok(json!({
                "approval_exceptions": [
                    approval_exception("builtin:payments", "ask", "", true),
                    approval_exception("custom-1", "allow", "Allow routine status reads", true),
                ],
            }))
        }
        CommandCall::ApprovalExceptionToggle { id, enabled } => match id.as_str() {
            "custom-1" => {
                assert!(!enabled);
                Ok(json!({
                    "approval_exceptions": [
                        approval_exception("builtin:payments", "ask", "", true),
                        approval_exception("custom-1", "allow", "Allow routine status reads", false),
                    ],
                }))
            }
            "builtin:payments" => {
                assert!(enabled);
                Ok(json!({
                    "approval_exceptions": [
                        approval_exception("builtin:payments", "ask", "", true),
                    ],
                }))
            }
            other => Err((
                neha::error::ErrorCode::NotFound,
                format!("no approval exception {other}"),
            )),
        },
        CommandCall::ApprovalExceptionRemove { id } => {
            assert_eq!(id, "custom-1");
            Ok(json!({
                "approval_exceptions": [
                    approval_exception("builtin:payments", "ask", "", true),
                ],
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

    let listed = run(&home, &credential, &["notification", "list", "--json"]);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["mutes"][0]["muted"], json!(true));
    let listed = run(&home, &credential, &["notification", "list"]);
    assert!(listed.contains("space  muted"), "{listed}");
    let muted = run(
        &home,
        &credential,
        &["notification", "mute", "--space", "--json"],
    );
    let muted: Value = serde_json::from_str(&muted).unwrap();
    assert_eq!(muted["muted"], json!(true));
    let unmuted = run(&home, &credential, &["notification", "unmute", "--space"]);
    assert!(
        unmuted.contains("Unmuted notifications for space."),
        "{unmuted}"
    );

    let initial: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["approval", "exception", "list", "--json"],
    ))
    .unwrap();
    assert!(
        initial
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "builtin:payments"),
        "{initial}"
    );
    let added: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "approval",
            "exception",
            "add",
            "--effect",
            "allow",
            "Allow routine status reads",
            "--json",
        ],
    ))
    .unwrap();
    let custom_id = added["approval_exceptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["text"] == "Allow routine status reads")
        .and_then(|row| row["id"].as_str())
        .unwrap()
        .to_owned();
    assert_eq!(custom_id, "custom-1");
    let disabled = run(
        &home,
        &credential,
        &["approval", "exception", "disable", &custom_id],
    );
    assert!(
        disabled.contains("Disabled approval exception"),
        "{disabled}"
    );
    let enabled = run(
        &home,
        &credential,
        &["approval", "exception", "enable", "builtin:payments"],
    );
    assert!(enabled.contains("builtin:payments"), "{enabled}");
    let removed = run(
        &home,
        &credential,
        &["approval", "exception", "remove", &custom_id],
    );
    assert!(removed.contains("Removed approval exception"), "{removed}");

    let commands = commands.lock().unwrap();
    let toggles = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ApprovalExceptionToggle { id, enabled } => Some((id.as_str(), *enabled)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        toggles,
        vec![("custom-1", false), ("builtin:payments", true)],
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_rename_and_admin_commands_render_fake_space_answers() {
    let owner = Id::new();
    let computer = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ComputerRename {
            computer: asked,
            name,
        } if asked == computer => {
            assert_eq!(name, "Studio");
            Ok(computer_view(computer, owner, "Studio"))
        }
        CommandCall::ComputerAdminInventory => Ok(json!({"computers": []})),
        CommandCall::ComputerAdminStop { computer: asked } if asked == computer => {
            Ok(json!({"computer": computer_view(computer, owner, "Studio")}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let renamed: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "computer",
            "rename",
            &computer.to_string(),
            "Studio",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(renamed["id"], json!(computer));
    assert_eq!(renamed["name"], json!("Studio"));
    let inventory: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["computer", "admin", "list", "--json"],
    ))
    .unwrap();
    assert_eq!(inventory["computers"], json!([]), "{inventory}");
    let stopped = run(
        &home,
        &credential,
        &["computer", "admin", "stop", &computer.to_string()],
    );
    assert!(
        stopped.contains(&format!("Stopped Computer {computer} (Studio): online.")),
        "{stopped}"
    );

    let commands = commands.lock().unwrap();
    assert!(matches!(
        commands.as_slice(),
        [
            CommandCall::ComputerRename { .. },
            CommandCall::ComputerAdminInventory,
            CommandCall::ComputerAdminStop { .. },
        ]
    ));
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn skill_show_update_and_catalog_search_render_fake_space_answers() {
    let owner = Id::new();
    let skill = Id::new();
    let description = Arc::new(Mutex::new("Write the weekly status report.".to_owned()));
    let scripts = Arc::new(Mutex::new(vec![(
        "collect.sh".to_owned(),
        "printf 'v1'".to_owned(),
    )]));
    let description_state = Arc::clone(&description);
    let scripts_state = Arc::clone(&scripts);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::SkillDetail {
            skill: asked,
            script,
        } if asked == skill => {
            let description = description.lock().unwrap().clone();
            let scripts = scripts.lock().unwrap().clone();
            if let Some(script) = script {
                assert!(
                    scripts.iter().any(|(name, _)| name == &script),
                    "unknown script {script}"
                );
            }
            Ok(skill_detail(skill, owner, &description, &scripts))
        }
        CommandCall::SkillUpdate(update) if update.skill == skill => {
            assert_eq!(update.body, "Run the script.");
            *description_state.lock().unwrap() = update.description.clone();
            if let Some(new_scripts) = &update.scripts {
                *scripts_state.lock().unwrap() = new_scripts
                    .iter()
                    .map(|script| (script.name.clone(), script.content.clone()))
                    .collect();
            }
            let description = description_state.lock().unwrap().clone();
            let scripts = scripts_state.lock().unwrap().clone();
            Ok(json!({
                "skill": skill,
                "name": "weekly-report",
                "description": description,
                "scripts": scripts
                    .iter()
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>(),
                "user": owner,
            }))
        }
        CommandCall::CatalogSearch(search) => {
            assert_eq!(search.query, "gpt");
            assert_eq!(search.protocol, ProviderProtocol::ChatCompletions);
            assert_eq!(search.limit, Some(5));
            Ok(json!([{
                "id": "gpt-5",
                "display_name": "GPT-5",
                "vendor": "openai",
                "context_limit": 128000,
                "max_output": 8192,
                "reads_images": true,
                "tools": true,
                "thinking": {"levels": [{"level": "high", "api": "high"}]},
            }]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let skill_text = skill.to_string();

    let shown: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["skill", "show", &skill_text, "--json"],
    ))
    .unwrap();
    assert_eq!(shown["name"], json!("weekly-report"));
    let script_out = run(
        &home,
        &credential,
        &["skill", "show", &skill_text, "--script", "collect.sh"],
    );
    assert!(script_out.contains("printf 'v1'"), "{script_out}");

    let updated: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "skill",
            "update",
            &skill_text,
            "--description",
            "Updated weekly report.",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(updated["description"], json!("Updated weekly report."));
    assert_eq!(updated["scripts"], json!(["collect.sh"]));

    let replacement_scripts = directory.path().join("replacement-scripts");
    std::fs::create_dir_all(&replacement_scripts).unwrap();
    std::fs::write(replacement_scripts.join("report.sh"), "printf 'v2'").unwrap();
    let replaced: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "skill",
            "update",
            &skill_text,
            "--scripts-dir",
            replacement_scripts.to_str().unwrap(),
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(replaced["description"], json!("Updated weekly report."));
    assert_eq!(replaced["scripts"], json!(["report.sh"]));
    let replaced_script_out = run(
        &home,
        &credential,
        &["skill", "show", &skill_text, "--script", "report.sh"],
    );
    assert!(
        replaced_script_out.contains("printf 'v2'"),
        "{replaced_script_out}"
    );
    let cleared: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["skill", "update", &skill_text, "--clear-scripts", "--json"],
    ))
    .unwrap();
    assert_eq!(cleared["scripts"], json!([]));

    let hits: Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["catalog", "search", "gpt", "--limit", "5", "--json"],
    ))
    .unwrap();
    assert!(hits.is_array(), "{hits}");
    assert_eq!(hits[0]["id"], json!("gpt-5"));
    let text = run(
        &home,
        &credential,
        &["catalog", "search", "gpt", "--limit", "5"],
    );
    assert!(
        text.contains("gpt-5")
            && text.contains("ctx 128000")
            && text.contains("tools,vision,thinking"),
        "{text}"
    );

    let commands = commands.lock().unwrap();
    let updates = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::SkillUpdate(update) => Some(update),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updates.len(), 3, "{commands:?}");
    assert_eq!(updates[0].description, "Updated weekly report.");
    assert!(updates[0].scripts.is_none());
    assert_eq!(updates[1].scripts.as_ref().unwrap()[0].name, "report.sh");
    assert_eq!(
        updates[1].scripts.as_ref().unwrap()[0].content,
        "printf 'v2'"
    );
    assert!(updates[2].scripts.as_ref().unwrap().is_empty());
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_and_connect_send_requests_and_report_refusals() {
    let missing = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::McpTools { server } => {
            assert_eq!(server, missing);
            Err((
                neha::error::ErrorCode::NotFound,
                "no such MCP server".to_owned(),
            ))
        }
        CommandCall::McpConnect { server, credential } => {
            assert_eq!(server, missing);
            assert_eq!(credential.as_deref(), Some("bearer-test-token"));
            Err((
                neha::error::ErrorCode::NotFound,
                "no such MCP server".to_owned(),
            ))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let missing_text = missing.to_string();

    let tools_refusal = cli(&home, &credential, &["mcp", "tools", &missing_text]);
    assert_eq!(
        tools_refusal.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&tools_refusal.stderr)
    );
    let connect_refusal = cli_with_env(
        &home,
        &credential,
        &["mcp", "connect", &missing_text],
        &[("NEHA_MCP_TOKEN", "bearer-test-token")],
    );
    assert_eq!(
        connect_refusal.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&connect_refusal.stderr)
    );
    let commands = commands.lock().unwrap();
    assert!(matches!(
        commands.as_slice(),
        [CommandCall::McpTools { .. }, CommandCall::McpConnect { .. },]
    ));
    drop(commands);
    space.abort();
}
