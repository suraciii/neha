//! Skill libraries, scripts, and Bot skill selection.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_enters_the_bot_context_only_when_enabled() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) =
        scripted_provider_recording(vec![text("done"), text("done")]).await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: weekly-report\ndescription: Write the weekly status report.\n---\nCollect the docs.",
            &[],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    // The Space's library holds it; the Bot has not enabled it.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillList { bot: Some(bot) },
    )
    .await;
    assert_eq!(listed, json!([]), "an added skill is not enabled");
    let queued = submit(&mut socket, chat, "hello", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let names = tool_names(&requests[0]);
        assert!(
            names.iter().any(|name| name == "skill"),
            "the built-in guide keeps the skill tool offered: {names:?}"
        );
        assert!(system_text(&requests[0]).contains("neha:doc"));
        assert!(!system_text(&requests[0]).contains("weekly-report"));
    }

    let enabled = command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    assert_eq!(enabled["enabled"], json!(true));
    let queued = submit(&mut socket, chat, "again", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let names = tool_names(&requests[1]);
        assert!(
            names.iter().any(|name| name == "skill"),
            "an enabled skill offers the skill tool: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name == "run_skill_script"),
            "a skill without scripts offers no script tool: {names:?}"
        );
        let system = system_text(&requests[1]);
        assert!(
            system.contains("weekly-report: Write the weekly status report."),
            "{system}"
        );
    }

    // Disabling takes the skill's name and tool away again.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillDisable { bot, skill },
    )
    .await;
    let queued = submit(&mut socket, chat, "third", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(
            tool_names(&requests[2]).iter().any(|name| name == "skill"),
            "the built-in guide remains after the user skill is disabled"
        );
        assert!(!system_text(&requests[2]).contains("weekly-report"));
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_skill_detail_keeps_metadata_and_reads_scripts_on_demand() {
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let script = "x".repeat(64 * 1024);
    let mut files = vec![
        (
            "reports-plugin/plugin.json".to_owned(),
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"reports\",\"version\":\"1.0.0\"}".to_owned(),
        ),
        (
            "reports-plugin/skills/weekly-report/SKILL.md".to_owned(),
            "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect the docs.".to_owned(),
        ),
    ];
    for index in 0..20 {
        files.push((
            format!("reports-plugin/skills/weekly-report/scripts/run-{index}.sh"),
            script.clone(),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let tarball = plugin_tarball(&files);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_dir, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let source = format!("{archive}/repo@{commit}");
    let digest = plugin_preview_digest(&mut socket, &source).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallPinned { source, digest },
    )
    .await;
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();

    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: None,
        },
    )
    .await;
    assert_eq!(shown["body"], json!("Collect the docs."));
    assert_eq!(shown["truncated"], json!(true));
    let scripts = shown["scripts"].as_array().unwrap();
    assert_eq!(scripts.len(), 20);
    let names: std::collections::HashSet<String> = scripts
        .iter()
        .map(|script| script["name"].as_str().unwrap().to_owned())
        .collect();
    for script in scripts {
        assert!(script["sha256"].is_string());
    }
    for index in 0..20 {
        assert!(names.contains(&format!("run-{index}.sh")), "{names:?}");
    }
    assert!(scripts.iter().any(|script| script.get("content").is_none()));
    assert!(scripts.iter().any(|script| script.get("content").is_some()));
    assert!(
        serde_json::to_vec(&shown).unwrap().len() <= neha::surface::MAX_FRAME_BYTES,
        "the summary fits one frame"
    );

    let last = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: Some("run-19.sh".to_owned()),
        },
    )
    .await;
    assert_eq!(last["body"], json!("Collect the docs."));
    assert_eq!(last["truncated"], json!(false));
    assert_eq!(last["scripts"].as_array().unwrap().len(), 1);
    assert_eq!(last["scripts"][0]["name"], json!("run-19.sh"));
    assert_eq!(last["scripts"][0]["content"], json!(script));
    assert_eq!(
        try_command(
            &mut socket,
            Id::new(),
            CommandCall::SkillDetail {
                skill,
                script: Some("../run-19.sh".to_owned()),
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    // The same socket remains usable after summaries and single-script reads.
    let listed = command(&mut socket, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(skill)),
        "{listed}"
    );
    socket.close(None).await.unwrap();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_update_never_runs_a_replacement_under_an_old_approval() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("old card refused"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("replacement ran"),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'old' > marker.txt")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    let marker = std::path::Path::new(&workspace).join("marker.txt");

    let first = run_of(&submit(&mut socket, chat, "run it", None).await);
    wait_status(&mut socket, first, "waiting").await;
    let approval: Id =
        serde_json::from_value(approvals_in(&mut socket, Some(chat)).await[0]["approval"].clone())
            .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::SkillUpdate(neha::surface::SkillUpdate {
            skill,
            description: "Say hello.".to_owned(),
            body: "Run it.".to_owned(),
            scripts: Some(vec![neha::surface::SkillAddScript {
                name: "hello.sh".to_owned(),
                content: "printf 'new' > marker.txt".to_owned(),
            }]),
        }),
    )
    .await;

    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert!(!marker.exists(), "the old card never runs the replacement");

    // The update keeps the recorded script-run marker. The replacement may run
    // under that existing name-based consent, but it never ran under the old
    // card above.
    let second = run_of(&submit(&mut socket, chat, "run the replacement", None).await);
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "the update keeps the recorded script-run marker"
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "new");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_tool_lists_and_reads_exact_references_without_approval() {
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let reference = "r".repeat(100 * 1024);
    let tarball = plugin_tarball(&[
        (
            "reports-plugin/plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"reports\",\"version\":\"1.0.0\"}",
        ),
        (
            "reports-plugin/skills/weekly-report/SKILL.md",
            "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect the docs.",
        ),
        (
            "reports-plugin/skills/weekly-report/references/guides/runbook.md",
            &reference,
        ),
        (
            "reports-plugin/skills/weekly-report/assets/logo.svg",
            "<svg/>",
        ),
    ]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_dir, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let source = format!("{archive}/repo@{commit}");
    let digest = plugin_preview_digest(&mut socket, &source).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallPinned { source, digest },
    )
    .await;
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();
    let detail = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: None,
        },
    )
    .await;
    assert_eq!(detail["references"][0]["name"], json!("guides/runbook.md"));
    assert_eq!(detail["assets"][0]["name"], json!("logo.svg"));
    assert_eq!(
        refused_command(
            &mut socket,
            CommandCall::SkillUpdate(neha::surface::SkillUpdate {
                skill,
                description: "Changed.".to_owned(),
                body: "Changed.".to_owned(),
                scripts: None,
            }),
        )
        .await,
        ErrorCode::Forbidden
    );

    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "weekly-report", "reference": ""})),
        tool(
            "skill",
            json!({"name": "weekly-report", "reference": "guides/runbook.md"}),
        ),
        tool(
            "skill",
            json!({"name": "weekly-report", "reference": "references/guides/runbook.md"}),
        ),
        tool(
            "skill",
            json!({"name": "weekly-report", "reference": "../secret.md"}),
        ),
        tool(
            "skill",
            json!({"name": "weekly-report", "reference": "logo.svg"}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let queued = submit(&mut socket, chat, "read the skill", None).await;
    assert_eq!(
        finish(&mut socket, chat, queued).await["status"],
        "succeeded"
    );
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "reading a skill or reference asks no approval"
    );
    {
        let requests = recorded.lock().unwrap();
        let results: Vec<&str> = requests
            .iter()
            .skip(1)
            .flat_map(|request| request["messages"].as_array().unwrap())
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert!(
            results
                .iter()
                .any(|text| text.ends_with("References:\n- guides/runbook.md")),
            "{results:?}"
        );
        assert!(results.contains(&reference.as_str()), "{results:?}");
        assert!(
            results
                .iter()
                .filter(|text| text.contains("has no reference")
                    && text.contains("available references: guides/runbook.md")
                    && text.contains("omit \"reference\""))
                .count()
                >= 2,
            "unknown paths and assets are refused with available names: {results:?}"
        );
        assert!(
            results.iter().all(|text| !text.contains("<svg/>")),
            "the asset's bytes never reach the skill tool: {results:?}"
        );
    }
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    socket.close(None).await.unwrap();
    provider_task.abort();
    archive_task.abort();
    running.shutdown().await;
}

async fn refused_command(socket: &mut Socket, command: CommandCall) -> ErrorCode {
    try_command(socket, Id::new(), command).await.unwrap_err().0
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_loads_a_skill_body_without_an_approval() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let body = "1. Collect the docs.\n2. Summarize under a page.";
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "weekly-report"})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            &format!(
                "---\nname: weekly-report\ndescription: Write the weekly status report.\n---\n{body}"
            ),
            &[],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;

    let queued = submit(&mut socket, chat, "run it", None).await;
    let finished = finish(&mut socket, chat, queued).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        approvals_in(&mut socket, None).await.is_empty(),
        "loading a skill touches no Computer and asks nobody"
    );
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let tool_messages: Vec<&Value> = requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .collect();
        let text = tool_messages
            .last()
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default();
        assert!(
            text.contains(body),
            "the skill's body reaches the Model: {text}"
        );
        assert!(
            !text.contains("description:"),
            "the frontmatter stays out of the body: {text}"
        );
    }
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_asks_before_its_first_run_and_always_allow_covers_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["world"]}),
        ),
        text("done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["again"]}),
        ),
        text("second done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf 'hello %s' \"$1\"")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    // A Hosted script runs by default; an explicit Ask rule is the User's own
    // tightening and names the card.
    command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;

    let queued = submit(&mut socket, chat, "run it", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0]["reason"], "rule");
    assert_eq!(approvals[0]["tool"], "run_skill_script");
    assert_eq!(approvals[0]["arguments"]["skill"], "hello");
    assert_eq!(approvals[0]["arguments"]["script"], "hello.sh");
    let summary = approvals[0]["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("hello") && summary.contains("hello.sh"),
        "the card names the skill and the script it will run: {summary}"
    );
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    let decided = decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(decided["status"], "allowed");
    assert!(
        decided["rule"].is_string(),
        "Always allow writes a rule: {decided}"
    );
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    {
        // The script's own output is the action's result.
        let requests = recorded.lock().unwrap();
        let results: Vec<&str> = requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert!(
            results.iter().any(|text| text.contains("hello world")),
            "the script ran with its argument: {results:?}"
        );
    }

    // The rule names the skill and its script.
    let rules = approvals_of(&mut socket, bot).await;
    let rule = rules
        .iter()
        .find(|rule| rule["rule"] == decided["rule"])
        .unwrap_or_else(|| panic!("the derived rule is listed: {rules:?}"));
    assert_eq!(rule["tool"], "run_skill_script");
    assert_eq!(rule["skill_name"], "hello");
    assert_eq!(rule["script"], "hello.sh");
    assert_eq!(rule["effect"], "allow");

    // The second run needs no answer.
    let second = submit(&mut socket, chat, "again", None).await;
    let second_run = run_of(&second);
    let finished = wait_run(&mut socket, second_run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "a lasting rule answers the second run"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "second done");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_script_call_marks_no_run_and_breaks_no_replay() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        // The Model names the pair but adds a field the tool refuses.
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "surprise": true}),
        ),
        text("first done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["one"]}),
        ),
        text("second done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;

    // The refused call is recorded as an action and stops nothing: the
    // record still projects, so the run finishes.
    let queued = submit(&mut socket, chat, "run it", None).await;
    let finished = finish(&mut socket, chat, queued).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "first done");

    // The pair's first real run runs in the Hosted sandbox without a card: the
    // refused call never consumed a consent because no consent is asked.
    let queued = submit(&mut socket, chat, "run it properly", None).await;
    let run = run_of(&queued);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "a Hosted script asks nothing by default"
    );
    assert_eq!(started_actions(&running, run).await.len(), 1);
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_ask_rule_for_a_script_asks_every_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["one"]}),
        ),
        text("first done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["two"]}),
        ),
        text("second done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": ["three"]}),
        ),
        text("third done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let ask = command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;
    let ask: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    // A Space-served call has its own approvals on every Computer kind.
    let queued = submit(&mut socket, chat, "run it", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "rule", "{approvals:?}");
    assert_eq!(approvals[0]["rule"], json!(ask));
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    // Allow once leaves the Ask rule: the next run asks again.
    let queued = submit(&mut socket, chat, "again", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "rule", "{approvals:?}");
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    let decided = decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(decided["overridden"], json!(ask));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    // The covered Ask rule is gone, so the next run starts without a card.
    let queued = submit(&mut socket, chat, "one more", None).await;
    let run = run_of(&queued);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "no rule asks after Always allow covers the Ask rule"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_every_asks_once_for_a_local_script_run_and_its_rule_answers_later_runs() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": ["one"]}),
            ),
            text("script done"),
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": ["two"]}),
            ),
            text("second script done"),
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": ["three"]}),
            ),
            text("third script done"),
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": ["four"]}),
            ),
            text("fourth script done"),
        ],
    )
    .await;
    let added = command(
        &mut local.socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf 'hello %s' \"$1\"")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot: local.bot,
            skill,
        },
    )
    .await;
    // The cautious per-machine policy keeps the script's own first-run card.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: local.computer,
            policy: neha::record::LocalExecutionPolicy::AskEvery,
        },
    )
    .await;

    // The first script run asks by itself, and Always allow makes its rule.
    let first = run_of(&submit(&mut local.socket, local.chat, "run the script", None).await);
    wait_status(&mut local.socket, first, "waiting").await;
    let approvals = approvals_in(&mut local.socket, Some(local.chat)).await;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0]["reason"], "first_script_run");
    assert_eq!(approvals[0]["arguments"]["skill"], "hello");
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval, true, true).await;
    assert!(decided["rule"].is_string(), "{decided}");
    // The script the Space delivered is the one the skill carries.
    let action = answer_next_action(&mut local.device, "hello one").await;
    match action {
        WireAction::RunScript {
            name,
            content,
            arguments,
        } => {
            assert_eq!(name, "hello.sh");
            assert_eq!(content, "printf 'hello %s' \"$1\"");
            assert_eq!(arguments, vec!["one".to_owned()]);
        }
        other => panic!("expected a script action, got {other:?}"),
    }
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // The lasting rule answers the next run: it starts without a card.
    let second = run_of(&submit(&mut local.socket, local.chat, "run it again", None).await);
    let action = answer_next_action(&mut local.device, "hello two").await;
    assert!(matches!(action, WireAction::RunScript { .. }));
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert!(
        approvals_in(&mut local.socket, Some(local.chat))
            .await
            .is_empty(),
        "the rule the first script run made answers later runs"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "second script done"
    );

    // An Ask rule for the same pair asks, and the answer names it: the
    // Allow rule it makes covers that Ask rule, so Neha removes it.
    let ask = command(
        &mut local.socket,
        Id::new(),
        add_script_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "hello",
            "hello.sh",
        ),
    )
    .await;
    let ask: Id = serde_json::from_value(ask["rule"].clone()).unwrap();
    let third = run_of(&submit(&mut local.socket, local.chat, "again", None).await);
    wait_status(&mut local.socket, third, "waiting").await;
    let approvals = approvals_in(&mut local.socket, Some(local.chat)).await;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0]["reason"], "rule", "{approvals:?}");
    assert_eq!(approvals[0]["rule"], json!(ask));
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval, true, true).await;
    assert_eq!(decided["overridden"], json!(ask), "{decided}");
    let action = answer_next_action(&mut local.device, "hello three").await;
    assert!(matches!(action, WireAction::RunScript { .. }));
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );
    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert!(
        rules.iter().all(|rule| rule["rule"] != json!(ask)),
        "the covered Ask rule is removed: {rules:?}"
    );

    // The next run starts without a card: the Ask rule is gone and the
    // Allow rule answers for the pair.
    let fourth = run_of(&submit(&mut local.socket, local.chat, "one more", None).await);
    let action = answer_next_action(&mut local.device, "hello four").await;
    assert!(matches!(action, WireAction::RunScript { .. }));
    assert_eq!(
        wait_run(&mut local.socket, fourth).await["status"],
        "succeeded"
    );
    assert!(
        approvals_in(&mut local.socket, Some(local.chat))
            .await
            .is_empty(),
        "no rule asks any more"
    );
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The tool result texts in one recorded Model request.
fn tool_results(request: &Value) -> Vec<&str> {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message["role"] == "tool")
                .filter_map(|message| message["content"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_built_in_guide_loads_through_the_skill_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "neha:doc"})),
        tool(
            "skill",
            json!({"name": "neha:doc", "reference": "computers"}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let queued = submit(&mut socket, chat, "read the guide", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        let system = system_text(&requests[0]);
        let guide_lines: Vec<&str> = system
            .lines()
            .filter(|line| line.trim_start().starts_with("- neha:"))
            .collect();
        assert_eq!(
            guide_lines.len(),
            1,
            "the Chat Bot's index advertises exactly one guide: {system}"
        );
        assert!(guide_lines[0].starts_with("- neha:doc:"), "{system}");

        let index = tool_results(&requests[1]).join("\n");
        assert!(
            index.contains("# neha:doc"),
            "the skill result carries the guide heading: {index}"
        );
        assert!(
            index.contains("References available to this Run:")
                && index.contains("- computers:")
                && index.contains("- collaboration:"),
            "the index lists the references this Run may read: {index}"
        );
        assert!(
            !index.contains("- primary-bot:"),
            "a non-manager Chat is not told about the management reference: {index}"
        );

        let reference = *tool_results(&requests[2])
            .last()
            .expect("the reference tool result");
        assert!(
            reference.contains("SSH Computer") && reference.contains("no background terminal"),
            "the reference result carries the embedded Computers body: {reference}"
        );
        assert!(
            !reference.contains("# neha:doc") && !reference.contains("References available"),
            "a reference returns its own body only: {reference}"
        );
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// The read-only built-in Office Skill answers through the `skill` tool
/// before anyone installs the package. Installing the package leaves the
/// fallback available until the Bot enables its own Skill; disabling the
/// package hides the fallback.
#[tokio::test(flavor = "multi_thread")]
async fn the_implicit_office_skill_yields_to_an_enabled_package_skill_or_a_disabled_package() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;
    let package = neha_space::builtin_plugins::find("office")
        .expect("the built-in official directory offers Office");
    let files = neha_space::builtin_plugins::files(package);
    let skill_document = neha_space::skills::parse(
        std::str::from_utf8(&files["skills/office/SKILL.md"]).expect("the Skill is text"),
    )
    .expect("the package's Skill parses");
    let reference = std::str::from_utf8(&files["skills/office/references/pptx.md"])
        .expect("the reference is text")
        .to_owned();
    let reference_names = ["docx.md", "pdf.md", "pptx.md", "xlsx.md"];

    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "office", "reference": ""})),
        tool(
            "skill",
            json!({"name": "office", "reference": "./references/pptx.md"}),
        ),
        tool(
            "skill",
            json!({"name": "office", "reference": "unknown.md"}),
        ),
        text("done"),
        tool("skill", json!({"name": "office"})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    assert!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .offers_implicit_office_skill(bot),
        "a fresh Space offers the read-only Office Skill"
    );

    let queued = submit(&mut socket, chat, "make a deck", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 4);
        let names = tool_names(&requests[0]);
        assert!(names.iter().any(|name| name == "skill"), "{names:?}");
        assert!(
            !names.iter().any(|name| name == "run_skill_script"),
            "a Skill without scripts offers no script runner: {names:?}"
        );
        let body = *tool_results(&requests[1])
            .last()
            .expect("the Office Skill body tool result");
        let mut expected = format!(
            "# office\n\n{}\n\n{}",
            skill_document.description, skill_document.body
        );
        expected.push_str("\n\nReferences:");
        for name in reference_names {
            expected.push_str("\n- ");
            expected.push_str(name);
        }
        assert_eq!(body, expected.as_str());
        assert_eq!(
            tool_results(&requests[2]).last().copied(),
            Some(reference.as_str()),
            "the skill tool returns the pptx reference"
        );
        let unknown = tool_results(&requests[3]).join("\n");
        assert!(
            unknown.contains("the skill \"office\" has no reference named \"unknown.md\"")
                && unknown.contains("available references: docx.md, pdf.md, pptx.md, xlsx.md")
                && unknown.contains("omit \"reference\""),
            "{unknown}"
        );
    }

    // Installing the office package does not hide the fallback until its own
    // Skill is enabled for this Bot. Disabling the package then leaves the
    // built-in hidden instead of bringing it back.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "office".to_owned(),
        },
    )
    .await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "office".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let installed_skill: Id =
        serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();
    assert!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .offers_implicit_office_skill(bot),
        "installing the Office package without enabling its Skill leaves the fallback"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot,
            skill: installed_skill,
        },
    )
    .await;
    assert!(
        !running
            .test_fields()
            .state
            .read()
            .unwrap()
            .offers_implicit_office_skill(bot),
        "enabling the package's office Skill takes over the built-in Skill"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::PluginDisable { plugin },
    )
    .await;
    assert!(
        !running
            .test_fields()
            .state
            .read()
            .unwrap()
            .offers_implicit_office_skill(bot),
        "disabling the installed package leaves the built-in hidden"
    );

    let queued = submit(&mut socket, chat, "again", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 6);
        let refused = tool_results(&requests[5])
            .last()
            .copied()
            .expect("the refused Office Skill tool result");
        assert!(
            refused.contains("the Bot has no skill named \"office\""),
            "the installed package stops the implicit Office Skill: {refused}"
        );
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_primary_bot_reference_needs_the_primary_bot_scene() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "skill",
            json!({"name": "neha:doc", "reference": "primary-bot"}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let queued = submit(&mut socket, chat, "read the guide", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        let system = system_text(&requests[0]);
        assert!(system.contains("- neha:doc:"), "{system}");
        assert!(
            !system.contains("primary-bot"),
            "a non-manager Chat gets no management anchor: {system}"
        );
        let result = tool_results(&requests[1]).join("\n");
        assert!(
            result.contains("has no such reference available to this Run")
                && result.contains("computers, collaboration"),
            "a hidden reference names only the references this Run may read: {result}"
        );
        assert!(
            !result.contains("primary-bot"),
            "the error does not leak the hidden reference name: {result}"
        );
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_reads_the_collaboration_guide() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "skill",
            json!({"name": "neha:doc", "reference": "collaboration"}),
        ),
        text("done"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Project".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let queued = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "read the guide".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: true,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    // A Group has no `ChatRead`; wait for the Run itself.
    let run = run_of(&queued);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    {
        let requests = recorded.lock().unwrap();
        let system = system_text(&requests[0]);
        assert!(system.contains("- neha:doc:"), "{system}");
        assert!(!system.contains("primary-bot"), "{system}");
        let names = tool_names(&requests[0]);
        for tool in ["canvas_read", "group_read", "group_search", "task_list"] {
            assert!(
                names.iter().any(|name| name == tool),
                "the guide's {tool} is actually offered: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|name| name.starts_with("space_")),
            "a non-manager Group Run has no space tools: {names:?}"
        );
        let result = tool_results(&requests[1]).join("\n");
        assert!(result.contains("# Collaboration"), "{result}");
        assert!(result.contains("Do not ping-pong"), "{result}");
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_bot_reads_the_primary_bot_reference() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "neha:doc"})),
        tool(
            "skill",
            json!({"name": "neha:doc", "reference": "primary-bot"}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    // A historical record pointed the Primary slot at the test Bot.
    let owner = running.test_fields().state.read().unwrap().bots[&bot].owner;
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            format!("legacy-primary:{bot}"),
            vec![EventDraft::new(
                EventKind::UserPrimaryBotSet,
                Author::User(owner),
                json!({"user": owner, "bot": bot}),
            )],
        ))
        .await
        .unwrap();
    let queued = submit(&mut socket, chat, "read the guide", None).await;
    finish(&mut socket, chat, queued).await;
    {
        let requests = recorded.lock().unwrap();
        let system = system_text(&requests[0]);
        assert!(system.contains("- neha:doc:"), "{system}");
        assert!(system.contains("Space management:"), "{system}");
        assert!(system.contains("primary-bot"), "{system}");
        let index = tool_results(&requests[1]).join("\n");
        assert!(
            index.contains("- primary-bot:"),
            "the Primary Bot's index lists the management reference: {index}"
        );
        let result = *tool_results(&requests[2])
            .last()
            .expect("the primary-bot tool result");
        assert!(result.contains("# Primary Bot"), "{result}");
        assert!(result.contains("always asks once"), "{result}");
        assert!(result.contains("never becomes a lasting rule"), "{result}");
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_cannot_be_added_twice_or_from_another_user() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let call = add_skill(
        None,
        "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nBody.",
        &[],
    );
    command(&mut socket, Id::new(), call.clone()).await;
    let (code, message) = try_command(&mut socket, Id::new(), call).await.unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(message.contains("already holds"), "{message}");

    // A document that is not a skill is refused before anything is
    // recorded, and the Space says which rule it broke.
    let (code, message) = try_command(
        &mut socket,
        Id::new(),
        add_skill(None, "---\nname: Bad Name\ndescription: d\n---\n", &[]),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(message.contains("skill name"), "{message}");

    // A script name that is not one path component is refused too.
    let (code, _message) = try_command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: escaped\ndescription: d\n---\n",
            &[("../escape.sh", "true")],
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_add_asks_for_a_scripts_pair() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    // The tool alone names nothing to match.
    let (code, message) = try_command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "run_skill_script",
            None,
            None,
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(message.contains("names its skill"), "{message}");
    // A pair names an installed skill and one of its scripts.
    let (code, _message) = try_command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::NotFound);
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let (code, message) = try_command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "other.sh"),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(message.contains("carries no such script"), "{message}");
    let added_rule = command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Allow, "hello", "hello.sh"),
    )
    .await;
    let rule: Id = serde_json::from_value(added_rule["rule"].clone()).unwrap();
    let rules = approvals_of(&mut socket, bot).await;
    assert!(
        rules.iter().any(|view| view["rule"] == json!(rule)
            && view["skill"] == json!(skill)
            && view["skill_name"] == "hello"
            && view["script"] == "hello.sh"),
        "the rule names the installed skill and its script: {rules:?}"
    );
    // A pair on a tool that is not run_skill_script is refused.
    let (code, message) = try_command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: Some("hello".to_owned()),
            script: Some("hello.sh".to_owned()),
            server: None,
            computer: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(message.contains("no other tool"), "{message}");
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lasting_rule_never_names_a_record_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, "http://127.0.0.1:9/v1".to_owned()).await;

    // The plan and memory tools are record operations the rules never see, so
    // a rule that names one is refused instead of kept and ignored.
    for tool in ["plan", "remember", "forget", "list_memories"] {
        let (code, message) = try_command(
            &mut socket,
            Id::new(),
            add_rule(bot, neha::record::RuleEffect::Ask, tool, None, None),
        )
        .await
        .unwrap_err();
        assert_eq!(code, ErrorCode::InvalidArgument, "{tool}: {message}");
        assert!(message.contains("record tool"), "{tool}: {message}");
    }
    let rules = approvals_of(&mut socket, bot).await;
    assert!(
        rules.is_empty(),
        "a refused rule is not recorded: {rules:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_skill_takes_it_away_from_every_bot() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, "http://127.0.0.1:9/v1".to_owned()).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(None, "---\nname: shared\ndescription: d\n---\nBody.", &[]),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["skills"], json!([skill]));

    command(&mut socket, Id::new(), CommandCall::SkillRemove { skill }).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(
        shown["bot"]["skills"],
        json!([]),
        "the Bot forgets a removed skill"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert_eq!(listed, json!([]));
    // Removing it again names no skill rather than throwing.
    let (code, _message) = try_command(&mut socket, Id::new(), CommandCall::SkillRemove { skill })
        .await
        .unwrap_err();
    assert_eq!(code, ErrorCode::NotFound);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_the_skill_lacks_never_asks() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "missing.sh", "arguments": []}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;

    let queued = submit(&mut socket, chat, "run it", None).await;
    let finished = finish(&mut socket, chat, queued).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "a script the skill does not carry asks nobody"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_script_call_survives_a_restart() {
    let (directory, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "surprise": true}),
        ),
        text("first done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("second done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let queued = submit(&mut socket, chat, "run it", None).await;
    let finished = finish(&mut socket, chat, queued).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    socket.close(None).await.unwrap();
    provider_task.abort();

    // The record replays: the refused call it holds projects as before.
    let root = test_support::server_home(&running);
    running.shutdown().await;
    let (second_base, second_provider) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("replayed done"),
    ])
    .await;
    let second = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    let added = command(&mut socket, Id::new(), provider_add(second_base)).await;
    let second_model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault {
            model: second_model,
        },
    )
    .await;
    let _ = directory;
    let skills = command(&mut socket, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert_eq!(skills.as_array().map(Vec::len), Some(1), "{skills}");
    let queued = submit(&mut socket, chat, "run it again", None).await;
    let run = run_of(&queued);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "the replay runs the Hosted script without a consent card"
    );
    assert_eq!(started_actions(&second, run).await.len(), 1);
    socket.close(None).await.unwrap();
    second_provider.abort();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_cannot_add_the_same_skill_name() {
    let (_dir, running, invite) = running().await;
    let (mut first, token) = admin(&running, &invite).await;
    let mut second = open_socket(&running, &token).await;
    let call = add_skill(
        None,
        "---\nname: shared\ndescription: One skill.\n---\nBody.",
        &[],
    );
    let (first_id, second_id) = (Id::new(), Id::new());
    send_command(&mut first, first_id, call.clone()).await;
    send_command(&mut second, second_id, call).await;
    let answered = tokio::join!(async { settled(&mut first, first_id).await }, async {
        settled(&mut second, second_id).await
    },);
    let ok = [&answered.0, &answered.1]
        .iter()
        .filter(|answer| answer.is_ok())
        .count();
    assert_eq!(ok, 1, "only one add wins: {answered:?}");
    let skills = command(&mut first, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert_eq!(
        skills.as_array().map(Vec::len),
        Some(1),
        "the library holds one skill: {skills}"
    );
    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instructions_only_space_offers_no_scripts() {
    let (_dir, running, invite) = running_with_config("[skills]\ninstructions_only = true\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let queued = submit(&mut socket, chat, "run it", None).await;
    let finished = finish(&mut socket, chat, queued).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    {
        let requests = recorded.lock().unwrap();
        let names = tool_names(&requests[0]);
        assert!(
            names.iter().any(|name| name == "skill")
                && !names.iter().any(|name| name == "run_skill_script"),
            "an instructions-only Space offers the body but no script: {names:?}"
        );
    }
    assert!(
        approvals_in(&mut socket, Some(chat)).await.is_empty(),
        "no card is made for a script the Space will never run"
    );

    // The refused call is in the record, but it never ran. Turning the
    // setting off and restarting must still ask for the first real run.
    let root = test_support::server_home(&running);
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    std::fs::write(
        root.join("config.toml"),
        "[skills]\ninstructions_only = false\n",
    )
    .unwrap();
    let (second_base, second_provider, second_recorded) = scripted_provider_recording(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("ran"),
    ])
    .await;
    let second = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut second_socket = open_socket(&second, &token).await;
    let added = command(&mut second_socket, Id::new(), provider_add(second_base)).await;
    let second_model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut second_socket,
        Id::new(),
        CommandCall::ModelDefault {
            model: second_model,
        },
    )
    .await;
    let queued = submit(&mut second_socket, chat, "run it for real", None).await;
    let run = run_of(&queued);
    assert_eq!(
        wait_run(&mut second_socket, run).await["status"],
        "succeeded"
    );
    {
        let requests = second_recorded.lock().unwrap();
        // The first request of the run names the tools the Space offers.
        let names = tool_names(&requests[0]);
        assert!(
            names.iter().any(|name| name == "run_skill_script"),
            "a Space that runs scripts offers the tool: {names:?}"
        );
    }
    assert!(
        approvals_in(&mut second_socket, Some(chat))
            .await
            .is_empty(),
        "a call that never ran needs no consent card in the Hosted sandbox"
    );
    second_socket.close(None).await.unwrap();
    second_provider.abort();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_script_does_not_consume_consent_after_a_switch_to_instructions_only() {
    let (directory, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("first done"),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("second done"),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base.clone()).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'ran' > marker.txt")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;
    // A Hosted run starts in the Bot's own directory inside the Space
    // Computer's Workspace, which is where the script would write.
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;

    let queued = submit(&mut socket, chat, "run it", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();

    // The Admin turns scripts off while the card waits.
    let root = test_support::server_home(&running);
    socket.close(None).await.unwrap();
    running.shutdown().await;
    std::fs::write(
        root.join("config.toml"),
        "[skills]\ninstructions_only = true\n",
    )
    .unwrap();
    let second = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut second_socket = open_socket(&second, &token).await;
    decide_approval(&mut second_socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut second_socket, run).await["status"],
        "succeeded",
        "the run ends rather than waiting forever"
    );
    assert!(
        !std::path::Path::new(&workspace).join("marker.txt").exists(),
        "an answer given before the switch never reaches a script"
    );
    // The withheld call recorded no identity, so the answer consumed no
    // first run, and the card, the action's start, and its result name one
    // action: a policy refusal does not replace the approved identifier.
    let events = second
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let of_run = |kind: EventKind| -> Vec<Value> {
        events
            .iter()
            .filter(|event| event.kind == kind && event.data["run"] == json!(run))
            .map(|event| event.data.clone())
            .collect()
    };
    let actions = started_actions(&second, run).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["skill"], json!(null));
    assert_eq!(actions[0].data["tool"], "run_skill_script");
    let requested = of_run(EventKind::ApprovalRequested);
    let finished = of_run(EventKind::ActionFinished);
    assert_eq!(requested.len(), 1);
    assert_eq!(finished.len(), 1);
    assert_eq!(
        requested[0]["action"], actions[0].data["action"],
        "the card names the action that started"
    );
    assert_eq!(
        finished[0]["action"], actions[0].data["action"],
        "the result names the action that started"
    );

    // Turning scripts back on asks again for the still-unrun script.
    second_socket.close(None).await.unwrap();
    second.shutdown().await;
    std::fs::write(
        root.join("config.toml"),
        "[skills]\ninstructions_only = false\n",
    )
    .unwrap();
    let third = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&third, "Ada").await;
    let mut third_socket = open_socket(&third, &token).await;
    let queued = submit(&mut third_socket, chat, "run it again", None).await;
    let run = run_of(&queued);
    wait_status(&mut third_socket, run, "waiting").await;
    let approvals = approvals_in(&mut third_socket, Some(chat)).await;
    assert_eq!(
        approvals.last().unwrap()["reason"],
        "rule",
        "the withheld script still waits under its Ask rule: {approvals:?}"
    );
    let approval: Id =
        serde_json::from_value(approvals.last().unwrap()["approval"].clone()).unwrap();
    decide_approval(&mut third_socket, approval, true, true).await;
    assert_eq!(
        wait_run(&mut third_socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&workspace).join("marker.txt")).unwrap(),
        "ran"
    );
    let _ = directory;
    third_socket.close(None).await.unwrap();
    provider_task.abort();
    third.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_enables_one_skill_under_each_name() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let document = "---\nname: hello\ndescription: Say hello.\n---\nRun it.";
    let shared = command(
        &mut socket,
        Id::new(),
        add_skill(None, document, &[("hello.sh", "printf 'a'")]),
    )
    .await;
    let shared: Id = serde_json::from_value(shared["skill"].clone()).unwrap();
    let own = command(
        &mut socket,
        Id::new(),
        add_skill(Some(bot), document, &[("hello.sh", "printf 'b'")]),
    )
    .await;
    let own: Id = serde_json::from_value(own["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill: shared },
    )
    .await;
    // A script call resolves one enabled skill, so a second enabled skill
    // under the same name is refused where it is enabled.
    let (code, message) = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill: own },
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(
        message.contains("already has a skill under this name"),
        "{message}"
    );

    let queued = submit(&mut socket, chat, "run it", None).await;
    let run = run_of(&queued);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let actions = started_actions(&running, run).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions[0].data["skill"],
        json!(shared),
        "the call ran the one enabled skill"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_account_cannot_add_a_skill_to_another_library() {
    let (_dir, running, invite) = running().await;
    let (mut admin_socket, _token) = admin(&running, &invite).await;
    let created = command(&mut admin_socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace = open_socket(&running, &grace_token).await;

    let before = staged_blob_count(&running);
    let (code, message) = try_command(
        &mut grace,
        Id::new(),
        add_skill(
            None,
            "---\nname: shared\ndescription: One skill.\n---\nBody.",
            &[("run.sh", "printf 'x'")],
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden, "{message}");
    let (code, message) = try_command(
        &mut grace,
        Id::new(),
        add_skill(
            Some(bot),
            "---\nname: shared\ndescription: One skill.\n---\nBody.",
            &[("run.sh", "printf 'x'")],
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden, "{message}");
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused add stores no bytes"
    );
    let skills = command(&mut grace, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert_eq!(skills, json!([]), "the refused adds recorded nothing");
    admin_socket.close(None).await.unwrap();
    grace.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn minimal_prompts_runs_a_local_shell_and_a_skill_script_without_a_card() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("first done"),
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": ["one"]}),
            ),
            text("script done"),
        ],
    )
    .await;
    let added = command(
        &mut local.socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf 'hello %s' \"$1\"")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot: local.bot,
            skill,
        },
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::NeverAsk,
        },
    )
    .await;

    // The paired Local Computer is the owner's own machine, and the owner is
    // watching this private Chat: Minimal prompts skips the machine's
    // first-use card, and the shell reaches the Computer at once.
    let first = run_of(&submit(&mut local.socket, local.chat, "pwd", None).await);
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace").await;
    assert!(matches!(action, WireAction::Shell { .. }));
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );
    assert!(
        requested_approvals(&running, first).await.is_empty(),
        "Minimal prompts raises no first-use card for the owner's paired Local Computer"
    );

    // The same choice covers a skill script: on a native Local Computer the
    // script is a command like any other, so no card asks before it either.
    let second = run_of(&submit(&mut local.socket, local.chat, "run the script", None).await);
    let action = answer_next_action(&mut local.device, "hello one").await;
    assert!(matches!(action, WireAction::RunScript { .. }), "{action:?}");
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "Minimal prompts raises neither a first-use nor a first-script card"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_email_script_reaches_the_recorded_approval_card_without_the_not_undoable_caution()
 {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "run_skill_script",
            json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
        ),
        text("read answered"),
        tool(
            "run_skill_script",
            json!({
                "skill": "email",
                "script": "mail-send.sh",
                "arguments": ["--to", "ada@example.com", "--subject", "Hi", "--body", "Hello"],
            }),
        ),
        text("send answered"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let official = neha_space::builtin_plugins::OFFICIAL;
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "email".to_owned(),
        },
    )
    .await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "email".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "email", "mail-read.sh"),
    )
    .await;

    let queued = submit(&mut socket, chat, "read my folders", None).await;
    let read_run = run_of(&queued);
    wait_status(&mut socket, read_run, "waiting").await;
    let approval = approval_for_run(&mut socket, read_run).await;
    assert_eq!(approval["tool"], "run_skill_script");
    assert_eq!(approval["arguments"]["skill"], "email");
    assert_eq!(approval["arguments"]["script"], "mail-read.sh");
    assert_eq!(
        approval["cautions"],
        json!([]),
        "the production approval card omits NotUndoable for readOnly mail-read"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    let finished = wait_run(&mut socket, read_run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    let queued = submit(&mut socket, chat, "send a draft", None).await;
    let send_run = run_of(&queued);
    wait_status(&mut socket, send_run, "waiting").await;
    let approval = approval_for_run(&mut socket, send_run).await;
    assert_eq!(approval["tool"], "run_skill_script");
    assert_eq!(approval["arguments"]["script"], "mail-send.sh");
    assert_eq!(
        approval["cautions"],
        json!(["not_undoable"]),
        "mail-send keeps its NotUndoable caution"
    );
    assert!(
        approval["outgoing_draft"].is_object(),
        "mail-send still reaches the card with an editable draft: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    let finished = wait_run(&mut socket, send_run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
