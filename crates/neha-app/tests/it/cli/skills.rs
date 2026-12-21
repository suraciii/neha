//! Skill script execution through the CLI.

use super::*;

/// Writes a skill directory with one script and returns its path.
fn write_skill(directory: &Path, script: &str) -> PathBuf {
    let skill = directory.join("weekly-report");
    std::fs::create_dir_all(skill.join("scripts")).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: weekly-report\ndescription: Write the weekly status report.\n---\nRun the script.",
    )
    .unwrap();
    std::fs::write(skill.join("scripts").join("collect.sh"), script).unwrap();

    skill
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_runs_its_script_after_one_answer() {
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

    // The skill is added from a directory and listed in the Space's library.
    let skill_directory = write_skill(directory.path(), "printf 'collected %s' \"$1\"");
    let added = run(
        &home,
        &credential,
        &["skill", "add", skill_directory.to_str().unwrap()],
    );
    assert!(added.starts_with("Added skill "), "{added}");
    let skill = first_word(&field(&added, "Added skill "));
    let listed = run(&home, &credential, &["skill", "list"]);
    assert!(
        listed.contains("space  weekly-report  1 script(s)"),
        "the Space's library lists the skill:\n{listed}"
    );

    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", "hosted"],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    let enabled = run(
        &home,
        &credential,
        &["bot", "skill", "enable", &bot, &skill],
    );
    assert!(enabled.contains("may use skill"), "{enabled}");
    let for_bot = run(&home, &credential, &["skill", "list", "--bot", &bot]);
    assert!(for_bot.contains("weekly-report"), "{for_bot}");

    // A Hosted script runs by default; the User's explicit Ask rule is what
    // asks before its first run here.
    let asked = run(
        &home,
        &credential,
        &[
            "rule",
            "add",
            "--bot",
            &bot,
            "--effect",
            "ask",
            "--tool",
            "run_skill_script",
            "--skill",
            "weekly-report",
            "--script",
            "collect.sh",
        ],
    );
    assert!(
        asked.contains("(skill \"weekly-report\", script \"collect.sh\")"),
        "{asked}"
    );
    script.call(
        "run_skill_script",
        serde_json::json!({
            "skill": "weekly-report",
            "script": "collect.sh",
            "arguments": ["q4"],
        }),
    );
    script.say("The report is ready.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "write the report"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let listed = run(&home, &credential, &["approval", "list"]);
    let row = format!("{approval}  {run_id}  {bot}  run_skill_script  rule  ");
    assert!(
        listed.lines().any(|line| line.starts_with(&row)),
        "the approval names the skill's script run:\n{listed}"
    );
    let shown = run(&home, &credential, &["approval", "show", &approval]);
    assert!(shown.contains("  arguments "), "{shown}");

    // Always allow covers that script alone, and the run finishes.
    let decided = run(
        &home,
        &credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert!(decided.contains("Allowed"), "{decided}");
    let finished = wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        finished.contains("run_skill_script (succeeded)"),
        "{finished}"
    );
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(
        read.lines()
            .last()
            .unwrap_or_default()
            .ends_with("The report is ready."),
        "{read}"
    );

    // The lasting rule answers the second run.
    script.call(
        "run_skill_script",
        serde_json::json!({
            "skill": "weekly-report",
            "script": "collect.sh",
            "arguments": ["q5"],
        }),
    );
    script.say("The second report is ready.");
    let second = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "write it again"],
    );
    assert!(
        second.contains("The second report is ready."),
        "a lasting rule answers the second run:\n{second}"
    );

    // The rule names the skill and the script, and only that pair.
    let rules = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(rules.contains("run_skill_script"), "{rules}");

    // The derived rule names the skill and the script it covers.
    let rules = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(
        rules.contains("run_skill_script  skill weekly-report  script collect.sh"),
        "{rules}"
    );

    // An Ask rule for one skill's script names the pair it matches.
    let asked = run(
        &home,
        &credential,
        &[
            "rule",
            "add",
            "--bot",
            &bot,
            "--effect",
            "ask",
            "--tool",
            "run_skill_script",
            "--skill",
            "weekly-report",
            "--script",
            "collect.sh",
        ],
    );
    assert!(
        asked.contains("(skill \"weekly-report\", script \"collect.sh\")"),
        "{asked}"
    );
    let removed_rule = first_word(&field(&asked, "Added rule "));
    let listed = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(
        listed.contains(&format!("{removed_rule}  {bot}  ask")),
        "{listed}"
    );
    run(&home, &credential, &["rule", "remove", &removed_rule]);

    // `rule add` asks for the pair: the tool alone names nothing to match.
    let refused = cli(
        &home,
        &credential,
        &[
            "rule",
            "add",
            "--bot",
            &bot,
            "--effect",
            "ask",
            "--tool",
            "run_skill_script",
        ],
    );
    assert!(!refused.status.success(), "`rule add` asks for the pair");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("needs --skill"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // Removing the skill takes it away from the Bot and from the listing.
    let removed = run(&home, &credential, &["skill", "remove", &skill]);
    assert!(
        removed.contains("Removed skill weekly-report."),
        "{removed}"
    );
    let for_bot = run(&home, &credential, &["skill", "list", "--bot", &bot]);
    assert!(
        for_bot.trim().is_empty(),
        "the Bot has no skills left:\n{for_bot}"
    );

    drop(server);
    provider_task.abort();
}

#[test]
fn parity_cli_commands_round_trip_against_a_live_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    // 1. Notifications: list -> mute -> list -> unmute.
    let initial_mutes: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["notification", "list", "--json"],
    ))
    .expect("notification list JSON");
    assert_eq!(initial_mutes["mutes"], json!([]));

    let muted: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["notification", "mute", "--space", "--json"],
    ))
    .expect("notification mute JSON");
    assert_eq!(muted["muted"], json!(true));
    let listed = run(&home, &credential, &["notification", "list"]);
    assert!(listed.contains("space  muted"), "{listed}");
    let unmuted = run(&home, &credential, &["notification", "unmute", "--space"]);
    assert!(
        unmuted.contains("Unmuted notifications for space."),
        "{unmuted}"
    );

    // 2. Approval exceptions: list -> add -> disable/enable -> remove + built-in toggle.
    let initial_exceptions: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["approval", "exception", "list", "--json"],
    ))
    .expect("approval exception list JSON");
    assert!(
        initial_exceptions
            .as_array()
            .expect("exceptions array")
            .iter()
            .any(|row| row["id"] == "builtin:payments"),
        "{initial_exceptions}"
    );
    let added_exc: serde_json::Value = serde_json::from_str(&run(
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
    .expect("approval exception add JSON");
    let custom_id = added_exc["approval_exceptions"]
        .as_array()
        .expect("exceptions array")
        .iter()
        .find(|row| row["text"] == "Allow routine status reads")
        .and_then(|row| row["id"].as_str())
        .expect("added exception id")
        .to_owned();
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

    // 3. Computer rename & computer admin inventory/stop.
    let created = run(
        &home,
        &credential,
        &["computer", "create", "--name", "Build Box"],
    );
    let computer = first_word(&field(&created, "Created Computer "));
    let renamed: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["computer", "rename", &computer, "Studio", "--json"],
    ))
    .expect("computer rename JSON");
    assert_eq!(renamed["name"], json!("Studio"));
    let inventory: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["computer", "admin", "list", "--json"],
    ))
    .expect("computer admin list JSON");
    // Without a worker backend, the Space has no worker-backed Computers to stop.
    assert_eq!(inventory["computers"], json!([]), "{inventory}");
    let admin_stop = cli(
        &home,
        &credential,
        &["computer", "admin", "stop", &computer],
    );
    // Without a worker backend the Space refuses admin stop cleanly (exit 2),
    // proving the command decoded and reached the Space handler.
    assert!(
        admin_stop.status.success() || admin_stop.status.code() == Some(2),
        "unexpected admin stop outcome: {:?}",
        admin_stop
    );

    // 4. Skill show & skill update (description + scripts-dir + clear-scripts).
    let skill_directory = write_skill(directory.path(), "printf 'v1'");
    let added_skill = run(
        &home,
        &credential,
        &["skill", "add", skill_directory.to_str().unwrap()],
    );
    let skill = first_word(&field(&added_skill, "Added skill "));
    let shown: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["skill", "show", &skill, "--json"],
    ))
    .expect("skill show JSON");
    assert_eq!(shown["name"], json!("weekly-report"));
    let script_out = run(
        &home,
        &credential,
        &["skill", "show", &skill, "--script", "collect.sh"],
    );
    assert!(script_out.contains("printf 'v1'"), "{script_out}");

    let updated: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "skill",
            "update",
            &skill,
            "--description",
            "Updated weekly report.",
            "--json",
        ],
    ))
    .expect("skill update JSON");
    assert_eq!(updated["description"], json!("Updated weekly report."));
    assert_eq!(updated["scripts"], json!(["collect.sh"]));

    let replacement_scripts = directory.path().join("replacement-scripts");
    std::fs::create_dir_all(&replacement_scripts).unwrap();
    std::fs::write(replacement_scripts.join("report.sh"), "printf 'v2'").unwrap();
    let replaced: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &[
            "skill",
            "update",
            &skill,
            "--scripts-dir",
            replacement_scripts.to_str().unwrap(),
            "--json",
        ],
    ))
    .expect("skill scripts-dir update JSON");
    assert_eq!(replaced["description"], json!("Updated weekly report."));
    assert_eq!(replaced["scripts"], json!(["report.sh"]));
    let replaced_script_out = run(
        &home,
        &credential,
        &["skill", "show", &skill, "--script", "report.sh"],
    );
    assert!(
        replaced_script_out.contains("printf 'v2'"),
        "{replaced_script_out}"
    );

    let cleared: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["skill", "update", &skill, "--clear-scripts", "--json"],
    ))
    .expect("skill clear-scripts JSON");
    assert_eq!(cleared["scripts"], json!([]));

    // 5. Catalog search round-trips cleanly.
    let catalog_hits: serde_json::Value = serde_json::from_str(&run(
        &home,
        &credential,
        &["catalog", "search", "gpt", "--limit", "5", "--json"],
    ))
    .expect("catalog search JSON");
    assert!(catalog_hits.is_array(), "{catalog_hits}");

    // 6. MCP tools & connect reach the Space and read NEHA_MCP_TOKEN without raw flags.
    let missing_server = neha::id::Id::new().to_string();
    let tools_refusal = cli(&home, &credential, &["mcp", "tools", &missing_server]);
    assert_eq!(
        tools_refusal.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&tools_refusal.stderr)
    );
    let connect_refusal = cli_with_env(
        &home,
        &credential,
        &["mcp", "connect", &missing_server],
        &[("NEHA_MCP_TOKEN", "bearer-test-token")],
    );
    assert_eq!(
        connect_refusal.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&connect_refusal.stderr)
    );

    drop(server);
}
