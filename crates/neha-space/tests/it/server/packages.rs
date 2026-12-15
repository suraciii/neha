//! Plugin package installation, pages, and Space libraries.

use super::*;

/// The `engines.neha` range a package fixture declares to support this build.
const CURRENT_ENGINES: &str = concat!(">=", env!("CARGO_PKG_VERSION"));

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_installs_a_package_and_its_bot_uses_it() {
    let (mcp_url, mcp_headers, mcp_task) = fake_mcp_server_with_headers().await;
    // A repository archive rather than a directory, so the package path is
    // the same on every platform a Space runs on.
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let mcp_json = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
        "mcpServers": {
            "docs": {
                "type": "streamable-http",
                "url": mcp_url,
                "headers": {"X-Tenant": "acme"},
            },
        },
    })
    .to_string();
    let tarball = plugin_tarball(&[
        (
            "reports-plugin/plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"reports\",\"version\":\"1.2.0\",\"description\":\"Weekly reports\"}",
        ),
        (
            "reports-plugin/skills/weekly-report/SKILL.md",
            "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect and summarize.",
        ),
        (
            "reports-plugin/skills/weekly-report/scripts/collect.sh",
            "printf collected",
        ),
        ("reports-plugin/mcp.json", &mcp_json),
    ]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;

    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@{commit}"),
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(installed["name"], json!("reports"));
    assert_eq!(installed["version"], json!("1.2.0"));
    assert_eq!(installed["commit"], json!(commit));
    assert_eq!(installed["servers"].as_array().unwrap().len(), 1);
    assert_eq!(installed["servers"][0]["name"], json!("reports-docs"));
    assert_eq!(installed["skills"][0]["name"], json!("weekly-report"));
    let server: Id = serde_json::from_value(installed["servers"][0]["server"].clone()).unwrap();
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();
    assert!(
        installed["digest"].as_str().unwrap().len() == 64,
        "{installed}"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = events
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(
        installation.data["source_identity"],
        json!(neha_space::plugins::repository_source_identity(&format!(
            "{archive}/repo"
        ))),
        "the repository URL is stable across commits"
    );

    // The package's entries are in the Space's libraries.
    let skills = command(&mut socket, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert!(
        skills
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(skill)),
        "{skills}"
    );
    let servers = command(&mut socket, Id::new(), CommandCall::McpList).await;
    assert!(
        servers
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["server"] == json!(server)),
        "{servers}"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::PluginList).await;
    assert_eq!(listed[0]["plugin"], json!(plugin));
    assert_eq!(listed[0]["enabled"], json!(true));

    // The Admin attaches a Space credential, so the package's header reaches
    // the server with the call.
    let attached = command(
        &mut socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "reports-docs".to_owned(),
            url: installed["servers"][0]["url"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            scope: neha::record::McpScope::Space,
            credential: Some("token-1".to_owned()),
            probe_only: false,
        }),
    )
    .await;
    assert_eq!(attached["connected"], json!(true));

    // A Bot uses both: the skill loads, and the server's tool asks first.
    let (base, provider_task) = scripted_provider(vec![
        tool("skill", json!({"name": "weekly-report"})),
        tool("mcp__reports-docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "use it", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "first_mcp_call");
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    // The package's configured header reached the server together with the
    // Vault credential the Admin attached.
    let saw_header = {
        let headers = mcp_headers.lock().unwrap();
        headers.iter().any(|headers| {
            headers
                .get("x-tenant")
                .and_then(|value| value.to_str().ok())
                == Some("acme")
        })
    };
    assert!(saw_header, "the package's header reached the server");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");

    // A disabled package offers neither its skill nor its server.
    command(
        &mut socket,
        Id::new(),
        CommandCall::PluginDisable { plugin },
    )
    .await;
    let listed = command(&mut socket, Id::new(), CommandCall::PluginList).await;
    assert_eq!(listed[0]["enabled"], json!(false));

    // Removing it removes its entries and keeps the record replayable.
    command(&mut socket, Id::new(), CommandCall::PluginRemove { plugin }).await;
    assert!(
        command(&mut socket, Id::new(), CommandCall::PluginList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        command(&mut socket, Id::new(), CommandCall::SkillList { bot: None })
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != json!(skill))
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    mcp_task.abort();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_upgrade_keeps_approved_server_and_skill_rules_effective() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;

    let (old_url, old_log, old_task) = fake_mcp_server_tool(
        "search",
        |_| json!({"content": [{"type": "text", "text": "old server"}]}),
    )
    .await;
    let old_commit = "1111111111111111111111111111111111111111";
    let new_commit = "2222222222222222222222222222222222222222";
    let archive_for = |url: &str, version: &str, body: &str| {
        let mcp = json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": {
                "docs": {"type": "streamable-http", "url": url, "headers": {"X-Version": version}},
            },
        })
        .to_string();
        plugin_tarball(&[
            (
                "reports-plugin/plugin.json",
                &format!(
                    "{{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\
                     \"name\":\"reports\",\"version\":\"{version}\"}}"
                ),
            ),
            (
                "reports-plugin/skills/weekly-report/SKILL.md",
                &format!("---\nname: weekly-report\ndescription: Weekly report.\n---\n{body}"),
            ),
            (
                "reports-plugin/skills/weekly-report/scripts/collect.sh",
                &format!("printf '{version}'"),
            ),
            ("reports-plugin/mcp.json", &mcp),
        ])
    };
    let old_archive = archive_for(&old_url, "1.0.0", "Old instructions.");
    // The URL stays fixed, so the server identity and its approved tool rule
    // survive; only the package's visible headers and Skill contents change.
    let new_archive = archive_for(&old_url, "2.0.0", "New instructions.");
    let app = Router::new().route(
        "/repo/archive/{file}",
        get(
            move |axum::extract::Path(file): axum::extract::Path<String>| {
                let old_archive = old_archive.clone();
                let new_archive = new_archive.clone();
                async move {
                    let archive = if file.starts_with(old_commit) {
                        old_archive
                    } else {
                        new_archive
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "application/gzip")
                        .body(Body::from(archive))
                        .unwrap()
                        .into_response()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let archive_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let archive = format!("http://{address}");
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@{old_commit}"),
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let server: Id = serde_json::from_value(installed["servers"][0]["server"].clone()).unwrap();
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();

    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__reports-docs__search", json!({"query": "old"})),
        text("old done"),
        tool(
            "run_skill_script",
            json!({"skill": "weekly-report", "script": "collect.sh", "arguments": []}),
        ),
        text("script done"),
        tool("mcp__reports-docs__search", json!({"query": "new"})),
        tool(
            "run_skill_script",
            json!({"skill": "weekly-report", "script": "collect.sh", "arguments": []}),
        ),
        text("upgrade done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;

    let first = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, first, "waiting").await;
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, first).await["approval"].clone())
            .unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");

    command(
        &mut socket,
        Id::new(),
        add_script_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "weekly-report",
            "collect.sh",
        ),
    )
    .await;
    let second = run_of(&submit(&mut socket, chat, "script", None).await);
    wait_status(&mut socket, second, "waiting").await;
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, second).await["approval"].clone())
            .unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    let rules_before = approvals_of(&mut socket, bot).await;
    assert_eq!(rules_before.len(), 2, "{rules_before:?}");
    assert!(
        rules_before
            .iter()
            .any(|rule| rule["server"] == json!(server))
    );
    assert!(
        rules_before
            .iter()
            .any(|rule| rule["skill"] == json!(skill))
    );

    let upgraded = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@{new_commit}"),
        },
    )
    .await;
    assert_eq!(upgraded["plugin"], json!(plugin));
    assert_eq!(upgraded["servers"][0]["server"], json!(server));
    assert_eq!(upgraded["skills"][0]["skill"], json!(skill));
    assert_eq!(upgraded["version"], json!("2.0.0"));
    let rules_after = approvals_of(&mut socket, bot).await;
    assert_eq!(
        rules_after, rules_before,
        "the approved rules keep their ids"
    );

    // Both calls run under the rules written before the upgrade. The server id
    // keeps its tool rule and the skill id keeps its script rule valid.
    let third = run_of(&submit(&mut socket, chat, "both", None).await);
    assert_eq!(wait_run(&mut socket, third).await["status"], "succeeded");
    assert!(approvals_in(&mut socket, Some(chat)).await.is_empty());
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "upgrade done"
    );
    assert!(
        old_log
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message["method"] == "tools/call")
            .count()
            == 2,
        "the unchanged URL receives the call after the upgrade"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    old_task.abort();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_approval_cannot_outlive_its_removed_server() {
    let (mcp_url, _log, mcp_task) = fake_mcp_server_tool(
        "search",
        |_| json!({"content": [{"type": "text", "text": "ok"}]}),
    )
    .await;
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let mcp_json = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
        "mcpServers": {
            "docs": {"type": "streamable-http", "url": mcp_url},
        },
    })
    .to_string();
    let tarball = plugin_tarball(&[
        (
            "reports-plugin/plugin.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"reports","version":"1.0.0"}"#,
        ),
        ("reports-plugin/mcp.json", &mcp_json),
    ]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@{commit}"),
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let server: Id = serde_json::from_value(installed["servers"][0]["server"].clone()).unwrap();
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__reports-docs__search", json!({"query": "old"})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, run).await["approval"].clone())
            .unwrap();

    command(&mut socket, Id::new(), CommandCall::PluginRemove { plugin }).await;
    let (code, _message) = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: true,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);

    let page = running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100)
        .await
        .unwrap();
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::RuleAdded)
    );
    let mut replayed = neha_space::state::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.rules.is_empty());

    socket.close(None).await.unwrap();
    provider_task.abort();
    mcp_task.abort();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_previews_and_reads_one_package_page() {
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let mcp_json = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
        "mcpServers": {
            "docs": {"type": "streamable-http", "url": "https://mcp.example.com/docs"},
        },
    })
    .to_string();
    let plugin_json = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
        "name": "reports",
        "version": "1.2.0",
        "description": "Weekly reports",
        "author": {"name": "Ada"},
        "homepage": "https://example.com/reports",
        "extensions": {"ai.neha": {"icon": "icon.png", "engines": {"neha": CURRENT_ENGINES}}},
    })
    .to_string();
    let icon = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    let tarball = plugin_tarball_bytes(&[
        ("reports-plugin/plugin.json", plugin_json.as_bytes()),
        ("reports-plugin/icon.png", icon),
        ("reports-plugin/mcp.json", mcp_json.as_bytes()),
        (
            "reports-plugin/skills/weekly-report/SKILL.md",
            b"---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect.",
        ),
    ]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let source = format!("{archive}/repo@{commit}");

    // The preview reads the package and records nothing.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreview {
            source: source.clone(),
        },
    )
    .await;
    assert_eq!(preview["plugin"], json!(null));
    assert_eq!(preview["enabled"], json!(null));
    assert_eq!(preview["name"], json!("reports"));
    assert_eq!(preview["version"], json!("1.2.0"));
    assert_eq!(preview["description"], json!("Weekly reports"));
    assert_eq!(preview["author"], json!("Ada"));
    assert_eq!(preview["homepage"], json!("https://example.com/reports"));
    assert_eq!(preview["commit"], json!(commit));
    assert_eq!(preview["engines"], json!(CURRENT_ENGINES));
    assert_eq!(preview["compatible"], json!(true));
    assert!(
        preview["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(preview["servers"][0]["name"], json!("reports-docs"));
    assert_eq!(preview["skills"][0]["name"], json!("weekly-report"));
    assert_eq!(preview["skipped"], json!([]));
    let previewed_digest = preview["digest"].as_str().unwrap().to_owned();
    assert_eq!(
        command(&mut socket, Id::new(), CommandCall::PluginList).await,
        json!([])
    );

    // A Member reads no package page.
    let member_token = add_joined_account(&running, "Bo").await;
    let mut member = open_socket(&running, &member_token).await;
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::PluginPreview {
            source: source.clone(),
        },
    )
    .await
    .expect_err("a Member cannot preview a package");
    assert_eq!(refused.0, ErrorCode::Forbidden, "{}", refused.1);
    member.close(None).await.unwrap();

    // The install records the package, and the page reads the bytes it pinned.
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall { source },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(installed["digest"], json!(previewed_digest));

    let detail = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    assert_eq!(detail["plugin"], json!(plugin));
    assert_eq!(detail["enabled"], json!(true));
    assert_eq!(detail["name"], json!("reports"));
    assert_eq!(detail["description"], json!("Weekly reports"));
    assert_eq!(detail["digest"], json!(previewed_digest));
    assert_eq!(detail["icon"], preview["icon"]);
    assert_eq!(
        detail["servers"][0]["server"],
        installed["servers"][0]["server"]
    );
    assert_eq!(detail["servers"][0]["name"], json!("reports-docs"));
    assert_eq!(
        detail["skills"][0]["skill"],
        installed["skills"][0]["skill"]
    );
    assert_eq!(detail["skipped"], json!([]));

    socket.close(None).await.unwrap();
    archive_task.abort();
    running.shutdown().await;
}

/// Installs a display-rich Package, removes its source, and reads the page
/// again after a real Space restart.
async fn package_restart_case(config: &str, storage: Option<S3Storage>) {
    let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
    let manifest = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
        "name": "reports",
        "version": "1.2.0",
        "description": "Weekly reports",
        "extensions": {"ai.neha": {"icon": "icon.png", "preview": "preview.svg"}},
    })
    .to_string();
    let mcp = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
        "mcpServers": {
            "docs": {"type": "streamable-http", "url": "https://mcp.example.com/docs"},
        },
    })
    .to_string();
    let tarball = plugin_tarball_bytes(&[
        ("reports-plugin/plugin.json", manifest.as_bytes()),
        ("reports-plugin/icon.png", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
        (
            "reports-plugin/preview.svg",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        ),
        ("reports-plugin/mcp.json", mcp.as_bytes()),
        (
            "reports-plugin/skills/weekly-report/SKILL.md",
            b"---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect and summarize.",
        ),
    ]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("{config}[plugins]\nsources = [\"{archive}/\"]\n");
    let (dir, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let source = format!("{archive}/repo@{commit}");
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: source.clone(),
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let digest = installed["digest"].as_str().unwrap().to_owned();
    let reinstalled = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall { source },
    )
    .await;
    assert_eq!(reinstalled["digest"], json!(digest));
    let before = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    assert_eq!(before["digest"], json!(digest));
    assert!(
        before["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(
        before["preview"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,")
    );
    assert_eq!(before["skills"][0]["name"], json!("weekly-report"));
    assert!(!dir.path().join("plugins").exists());
    let object_len = running
        .test_fields()
        .blobs
        .get_plugin_archive(&digest)
        .await
        .unwrap()
        .len() as u64;

    socket.close(None).await.unwrap();
    archive_task.abort();
    running.shutdown().await;
    if let Some(storage) = &storage {
        assert_eq!(
            test_s3::objects(storage).await,
            [(format!("plugins/{digest}.tar.gz"), object_len)]
        );
    }

    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let after = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    assert_eq!(after["digest"], json!(digest));
    assert_eq!(after["icon"], before["icon"]);
    assert_eq!(after["preview"], before["preview"]);
    assert_eq!(after["skills"], before["skills"]);
    assert_eq!(after["description"], json!("Weekly reports"));
    assert!(!dir.path().join("plugins").exists());
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installed_package_survives_a_local_restart_without_a_package_directory() {
    package_restart_case("", None).await;
}

#[test]
fn an_installed_package_survives_an_s3_restart_without_a_package_directory() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        package_restart_case(&s3_config(&storage), Some(storage)).await;
    });
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_calls_a_package_stdio_server_and_records_its_card() {
    let Some((_bwrap, _python)) = stdio_commands() else {
        eprintln!("skipping the stdio end-to-end test: bubblewrap or python3 is not installed");
        return;
    };
    let commit = "4d1e2a9b8c7f6e5d4c3b2a190817263544556677";
    let (dir, running, mut socket, archive_task, data, _plugin, local, broken) =
        install_stdio_package(commit, stdio_plugin_tarball()).await;
    assert!(!dir.path().join("plugins").exists());

    // The list names the transport and the launch configuration, reports
    // the launchable server as connected, and says why the unresolvable one
    // is not; checking a launch starts nothing.
    let list = command(&mut socket, Id::new(), CommandCall::McpList).await;
    let rows = list.as_array().unwrap();
    let row = |server: Id| {
        rows.iter()
            .find(|row| row["server"] == json!(server))
            .cloned()
            .unwrap()
    };
    assert_eq!(row(local)["transport"], json!("stdio"));
    assert_eq!(row(local)["command"], json!("python3"));
    assert_eq!(row(local)["args"], json!(["${PLUGIN_ROOT}/server.py"]));
    assert_eq!(row(local)["cwd"], json!(null));
    assert_eq!(row(local)["connected"], json!(true));
    assert!(
        row(local).get("reason").is_none(),
        "a launchable server carries no reason"
    );
    assert_eq!(row(broken)["transport"], json!("stdio"));
    assert_eq!(row(broken)["connected"], json!(false));
    assert!(
        row(broken)["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("PATH")),
        "{:?}",
        row(broken)["reason"]
    );
    assert!(
        !data.join("started").exists(),
        "listing a stdio server starts no process"
    );

    // The Bot uses the package's server: discovery offers its tool, the
    // first call asks, and the call reaches the fixture without a Vault
    // credential. A stdio process decides whether it wants a token, so the
    // call is never answered "not connected".
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__stdio-tools-local__echo", json!({"text": "hello"})),
        text("done"),
        tool("mcp__stdio-tools-local__echo", json!({"text": "again"})),
        text("second done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    // The broken server is enabled too: discovery leaves it out without
    // failing the run.
    for server in [local, broken] {
        command(
            &mut socket,
            Id::new(),
            CommandCall::BotMcpEnable { bot, server },
        )
        .await;
    }
    let run = run_of(&submit(&mut socket, chat, "echo", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "first_mcp_call");
    assert_eq!(approvals[0]["server"], json!(local));
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    let marker = std::fs::read_to_string(data.join("started")).expect("the fixture ran");
    assert_eq!(marker, "", "a stdio call runs without a Vault credential");

    // A browser sign-in names an address the server answers at; a stdio
    // server has none, and the refusal is one fixed sentence.
    let sign_in = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: Some(local),
            name: None,
            url: None,
            scope: None,
            redirect_uri: None,
        }),
    )
    .await
    .expect_err("a stdio server has no address to sign in to");
    assert_eq!(sign_in.0, ErrorCode::InvalidArgument, "{}", sign_in.1);
    assert!(sign_in.1.contains("no address to sign in"), "{}", sign_in.1);

    // A credential attaches to a stdio server without an address: the
    // answer says the server is connected, and the next launch passes the
    // Vault's credential as the sandbox's token.
    let attached = command(
        &mut socket,
        Id::new(),
        CommandCall::McpConnect {
            server: local,
            credential: Some("token-1".to_owned()),
        },
    )
    .await;
    assert_eq!(attached["credential"], json!("user"));
    assert_eq!(attached["connected"], json!(true));
    let second = run_of(&submit(&mut socket, chat, "echo again", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, second).await["approval"].clone())
            .unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, second).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "second done");
    let marker = std::fs::read_to_string(data.join("started")).expect("the fixture ran again");
    assert_eq!(marker, "token-1");

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    // Each call ran the fixture's tool and answered with its text.
    for (run, text) in [(run, "hello"), (second, "again")] {
        let action = finished_action(&events, run);
        assert_eq!(action["status"], json!("succeeded"));
        assert_eq!(action["output"], json!(text));
    }

    // The tool names an app, so each accepted answer recorded its Card and
    // HTML.
    let carded: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::MessageAdded && event.data.get("card").is_some())
        .collect();
    assert_eq!(carded.len(), 2, "one Card per call");
    let mut htmls = Vec::new();
    for event in &carded {
        let card = &event.data["card"];
        assert_eq!(card["kind"], "app");
        let file: Id = serde_json::from_value(card["file"].clone()).unwrap();
        let files: Vec<&neha::record::Event> = events
            .iter()
            .filter(|event| event.kind == EventKind::FileAdded && event.data["file"] == json!(file))
            .collect();
        assert_eq!(files.len(), 1, "the app's HTML is one File");
        let sha256: String = serde_json::from_value(files[0].data["sha256"].clone()).unwrap();
        htmls.push(
            String::from_utf8(running.test_fields().blobs.get(&sha256).await.unwrap()).unwrap(),
        );
    }
    assert!(
        htmls.iter().all(|html| html.contains("stdio app")),
        "{htmls:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_from_a_source_the_admin_did_not_allow_is_refused() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let dir = tempfile::tempdir().unwrap();
    let package = write_plugin_package(dir.path(), "https://example.com/mcp");
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: package.display().to_string(),
        },
    )
    .await
    .expect_err("a Space allows no source by default");
    assert_eq!(error.0, ErrorCode::Forbidden, "{}", error.1);
    assert!(
        command(&mut socket, Id::new(), CommandCall::PluginList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_manifest_rejects_the_package() {
    // A repository archive keeps this the same on every platform.
    let tarball = plugin_tarball(&[("broken/plugin.json", "{not json")]);
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b"),
        },
    )
    .await
    .expect_err("an invalid manifest rejects the package");
    assert_eq!(error.0, ErrorCode::InvalidArgument, "{}", error.1);
    assert!(
        command(&mut socket, Id::new(), CommandCall::PluginList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    socket.close(None).await.unwrap();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_package_is_fetched_at_its_commit() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use std::sync::{Arc, Mutex};

    let tarball = plugin_tarball(&[(
        "repo/plugin.json",
        "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"pinned\",\"version\":\"0.1.0\"}",
    )]);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let app = Router::new().route(
        "/repo/archive/{file}",
        get(
            move |axum::extract::Path(file): axum::extract::Path<String>| {
                let seen = seen.clone();
                let tarball = tarball.clone();
                async move {
                    let commit = file.strip_suffix(".tar.gz").unwrap_or(&file).to_owned();
                    seen.lock().unwrap().push(commit);
                    Response::builder()
                        .header(CONTENT_TYPE, "application/gzip")
                        .body(Body::from(tarball))
                        .unwrap()
                        .into_response()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let archive_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let config = format!("[plugins]\nsources = [\"http://{address}/\"]\n");
    let (_home, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("http://{address}/repo@3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b"),
        },
    )
    .await;
    assert_eq!(
        installed["commit"],
        json!("3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b")
    );
    assert_eq!(installed["name"], json!("pinned"));
    assert_eq!(
        asked.lock().unwrap().as_slice(),
        ["3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b"]
    );
    socket.close(None).await.unwrap();
    archive_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_servers_configured_headers_reach_discovery() {
    let (mcp_url, _authorization_server, seen, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let server = Id::new();
    let by = Id::new();
    let store = Store::open(&home).await.unwrap();
    store
        .append(AppendRequest::new(
            Id::new(),
            "seed",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(by),
                json!({
                    "server": server,
                    "name": "packaged",
                    "url": mcp_url,
                    "scope": "space",
                    "user": null,
                    "by": by,
                    "plugin": null,
                    "headers": {"x-package": "yes"},
                }),
            )],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let mut socket = admin_socket(&running, &invite).await;

    // A package's fixed headers are how the server admits the discovery
    // request: the sign-in must carry them.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: Some(server),
            name: None,
            url: None,
            scope: Some(neha::record::McpScope::Space),
            redirect_uri: None,
        }),
    )
    .await;
    serde_json::from_value::<Id>(started["sign_in"].clone()).unwrap();
    assert!(
        seen.lock().unwrap().contains(&"x-package:yes".to_owned()),
        "the configured header reaches discovery: {:?}",
        seen.lock().unwrap()
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_sees_space_library_changes_and_not_personal_ones() {
    let (_dir, running, invite) = running().await;
    let mut admin_socket = admin_socket(&running, &invite).await;
    let admin = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Admin");
    let (member, member_token) = add_joined_member(&running, "Grace").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    // Both sockets read the stream live from here on.
    snapshot_events(&mut admin_socket).await;
    snapshot_events(&mut member_socket).await;

    // The member's own events stay theirs and arrive. The frames are kept: a
    // broadcast reaches the socket through a task of its own, so an event may
    // arrive on either side of the command's answer, and the ones that arrive
    // first are consumed here rather than left for the batch below.
    let (created, own_events) =
        command_with_events(&mut member_socket, Id::new(), add_bot("Reader", None)).await;
    let _member_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let (url, _log, mcp_task) = fake_mcp_server(|_| json!({"content": []})).await;
    // The Admin adds a server for the whole Space and one of their own.
    let space_server = add_mcp_server(&mut admin_socket, "space-docs", &url, Some("token-1")).await;
    let personal = command(
        &mut admin_socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "personal-docs".to_owned(),
            url: url.clone(),
            scope: neha::record::McpScope::User,
            credential: Some("token-2".to_owned()),
            probe_only: false,
        }),
    )
    .await;
    let personal: Id = serde_json::from_value(personal["server"].clone()).unwrap();
    // Attaching a credential updates the server. A Space credential's
    // change is the Space's and every member sees it; a personal
    // credential's change records the User scope even on the Space's
    // server, so the member never learns who attached it.
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "space-docs".to_owned(),
            url: url.clone(),
            scope: neha::record::McpScope::Space,
            credential: Some("attached-token".to_owned()),
            probe_only: false,
        }),
    )
    .await;
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::McpConnect {
            server: personal,
            credential: Some("attached-token".to_owned()),
        },
    )
    .await;
    // A Space skill enters and leaves the Space's library.
    let added = command(
        &mut admin_socket,
        Id::new(),
        add_skill(None, "---\nname: shared\ndescription: d\n---\nBody.", &[]),
    )
    .await;
    let space_skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::SkillRemove { skill: space_skill },
    )
    .await;
    // A Bot's skill enters and leaves that Bot's own library.
    let created = command(&mut admin_socket, Id::new(), add_bot("Writer", None)).await;
    let writer: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let added = command(
        &mut admin_socket,
        Id::new(),
        add_skill(
            Some(writer),
            "---\nname: private\ndescription: d\n---\nBody.",
            &[],
        ),
    )
    .await;
    let bot_skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::SkillRemove { skill: bot_skill },
    )
    .await;
    // Both servers leave: a Space server's removal is every member's, a
    // personal one's stays its owner's.
    for server in [space_server, personal] {
        command(
            &mut admin_socket,
            Id::new(),
            CommandCall::McpRemove { server },
        )
        .await;
    }
    // A package's installation and enablement name what the Admin
    // installed: the command surface offers them to no member, so the
    // stream keeps them the Admin's. A removal carries only the package
    // id and is every member's (its visibility has its own test). Dispatch
    // it the way the socket's command path does.
    let plugin = Id::new();
    let skill = Id::new();
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "plugin-enabled".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::PluginEnabled,
                    Author::User(admin.id),
                    json!({"plugin": plugin}),
                ),
                EventDraft::new(
                    EventKind::PluginUpdated,
                    Author::User(admin.id),
                    json!({
                        "plugin": plugin,
                        "name": "reports",
                        "version": "2.0.0",
                        "digest": "b".repeat(64),
                        "source": "https://example.com/reports@new",
                        "servers": [],
                        "skills": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::SkillUpdated,
                    Author::User(admin.id),
                    json!({
                        "skill": skill,
                        "library": "space",
                        "name": "shared",
                        "description": "Updated.",
                        "body": "New body.",
                        "scripts": [],
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &appended.events);

    let events = live_events(&mut member_socket).await;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::McpServerUpdated
                && event.data["server"] == json!(space_server)
                && event.data["scope"] == json!("space")
        }),
        "a member sees a Space server's update"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::McpServerRemoved
                && event.data["server"] == json!(space_server)
                && event.data["scope"] == json!("space")
        }),
        "a member sees a Space server's removal"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::SkillRemoved
                && event.data["skill"] == json!(space_skill)
                && event.data["library"] == json!("space")
        }),
        "a member sees a Space skill leave"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::SkillAdded
                && event.data["skill"] == json!(space_skill)
                && event.data["library"] == json!("space")
        }),
        "a member sees the Space's skill enter"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::SkillUpdated && event.data["skill"] == json!(skill)
        }),
        "a member sees a Space skill update"
    );
    assert!(
        events
            .iter()
            .all(|event| event.data.get("server") != Some(&json!(personal))),
        "the Admin's personal server's changes stay the Admin's"
    );
    assert!(
        events.iter().all(|event| {
            !(event.kind == EventKind::SkillRemoved && event.data["skill"] == json!(bot_skill))
        }),
        "a Bot's skill stays its owner's"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event.kind,
            EventKind::PluginInstalled
                | EventKind::PluginUpdated
                | EventKind::PluginEnabled
                | EventKind::PluginDisabled
                | EventKind::PluginReported
        )),
        "a member receives no installation or enablement event"
    );
    assert!(
        own_events.iter().chain(events.iter()).any(
            |event| event.kind == EventKind::BotCreated && event.author == Author::User(member)
        ),
        "the member's own events still arrive"
    );

    // The Admin is the author of every filtered event, so the record the
    // Admin reads proves those events exist and only the member's stream
    // was narrowed. They are read from the catch-up path: the commands
    // above already consumed the live frames queued for the Admin.
    let (_cursor, admin_events) = snapshot_events(&mut admin_socket).await;
    for expected in [
        (EventKind::McpServerUpdated, json!(personal)),
        (EventKind::McpServerRemoved, json!(personal)),
        (EventKind::SkillRemoved, json!(bot_skill)),
        (EventKind::PluginEnabled, json!(plugin)),
        (EventKind::PluginUpdated, json!(plugin)),
    ] {
        let (kind, named) = expected;
        assert!(
            admin_events.iter().any(|event| {
                event.kind == kind
                    && (event.data.get("server") == Some(&named)
                        || event.data.get("skill") == Some(&named)
                        || event.data.get("plugin") == Some(&named))
            }),
            "the Admin sees their own {kind:?}"
        );
    }

    member_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    mcp_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_handshake_skips_the_install_report_and_reads_on() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, token) = admin(&running, &invite).await;
    let fields = running.test_fields();
    let owner = {
        let state = fields.state.read().unwrap();
        state
            .users
            .iter()
            .find(|(_, user)| user.role == neha::role::Role::Owner)
            .map(|(id, _)| *id)
            .expect("the joining account owns the Space")
    };

    // A client that knows the protocol version but not the report kind: the
    // handshake names no capability, as a handshake written before the kind
    // does.
    let mut old_socket = open_socket_with(&running, &token, &[]).await;
    snapshot_events(&mut old_socket).await;

    // The report is followed by a kind every caller of the version reads.
    let plugin = Id::new();
    let appended = fields
        .store
        .append(AppendRequest::new(
            Id::new(),
            "report-and-removal".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::PluginReported,
                    Author::User(owner),
                    json!({"plugin": plugin, "skipped": ["skills/x: the skill `x` is skipped"]}),
                ),
                EventDraft::new(
                    EventKind::PluginRemoved,
                    Author::User(owner),
                    json!({"plugin": plugin}),
                ),
            ],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &appended.events);

    let events = live_events(&mut old_socket).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::PluginReported),
        "a handshake that names no capability skips the report"
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::PluginRemoved),
        "the next known event arrives after the skipped one"
    );
    // Catch-up follows the same rule.
    let (_cursor, history) = snapshot_events(&mut old_socket).await;
    assert!(
        history
            .iter()
            .all(|event| event.kind != EventKind::PluginReported),
        "a catch-up read skips the report too"
    );
    // The skipped event advanced the cursor: a later known kind still arrives.
    let later = fields
        .store
        .append(AppendRequest::new(
            Id::new(),
            "later-enablement".to_owned(),
            vec![EventDraft::new(
                EventKind::PluginEnabled,
                Author::User(owner),
                json!({"plugin": plugin}),
            )],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &later.events);
    let events = live_events(&mut old_socket).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::PluginEnabled),
        "the cursor moved past the report"
    );

    old_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_admin_sees_a_package_and_a_demoted_admin_stops_seeing_it() {
    let (_dir, running, invite) = running().await;
    let mut owner_socket = admin_socket(&running, &invite).await;
    let fields = running.test_fields();
    let owner = {
        let state = fields.state.read().unwrap();
        state
            .users
            .iter()
            .find(|(_, user)| user.role == neha::role::Role::Owner)
            .map(|(id, _)| *id)
            .expect("the joining account owns the Space")
    };

    // A second Admin joins and the Owner promotes it.
    let (grace, grace_token) = add_joined_member(&running, "Grace").await;
    let promoted = running
        .append_for_test(AppendRequest::new(
            Id::new(),
            format!("promote:{grace}"),
            vec![EventDraft::new(
                EventKind::UserUpdated,
                Author::User(owner),
                json!({"user": grace, "role": "admin"}),
            )],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &promoted.events);
    let mut grace_socket = open_socket_with(
        &running,
        &grace_token,
        &[neha::surface::PACKAGE_REPORT_CAPABILITY],
    )
    .await;
    snapshot_events(&mut grace_socket).await;
    snapshot_events(&mut owner_socket).await;

    // The Owner writes the events a package command writes.
    let plugin = Id::new();
    let appended = running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "package-events".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(owner),
                    json!({
                        "plugin": plugin,
                        "name": "reports",
                        "digest": "a".repeat(64),
                        "source": "https://example.com/acme/reports@abc1234",
                        "servers": [],
                        "skills": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::PluginEnabled,
                    Author::User(owner),
                    json!({"plugin": plugin}),
                ),
                EventDraft::new(
                    EventKind::PluginReported,
                    Author::User(owner),
                    json!({"plugin": plugin, "skipped": ["skills/x: the skill `x` is skipped"]}),
                ),
            ],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &appended.events);

    // Every Admin reads a package's events, including one another Admin wrote.
    let grace_events = live_events(&mut grace_socket).await;
    for kind in [
        EventKind::PluginInstalled,
        EventKind::PluginEnabled,
        EventKind::PluginReported,
    ] {
        assert!(
            grace_events.iter().any(|event| event.kind == kind),
            "another Admin sees {kind:?}"
        );
    }

    // Demoting the second Admin takes those events out of its catch-up: the
    // role it holds now decides, not the role it held when they were written.
    let demoted = running
        .append_for_test(AppendRequest::new(
            Id::new(),
            format!("demote:{grace}"),
            vec![EventDraft::new(
                EventKind::UserUpdated,
                Author::User(owner),
                json!({"user": grace, "role": "member"}),
            )],
        ))
        .await
        .unwrap();
    test_support::broadcast(&running, &demoted.events);
    let _ = live_events(&mut grace_socket).await;
    let mut grace_after = open_socket(&running, &grace_token).await;
    let (_cursor, history) = snapshot_events(&mut grace_after).await;
    assert!(
        history.iter().all(|event| !matches!(
            event.kind,
            EventKind::PluginInstalled
                | EventKind::PluginEnabled
                | EventKind::PluginDisabled
                | EventKind::PluginReported
        )),
        "a demoted Admin has no package events"
    );

    grace_after.close(None).await.unwrap();
    grace_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_personal_credential_attachment_stays_the_members_own() {
    let (_dir, running, invite) = running().await;
    let mut admin_socket = admin_socket(&running, &invite).await;
    let (grace, grace_token) = add_joined_member(&running, "Grace").await;
    let (_lin, lin_token) = add_joined_member(&running, "Lin").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;
    let mut lin_socket = open_socket(&running, &lin_token).await;

    let (url, _log, mcp_task) = fake_mcp_server(|_| json!({"content": []})).await;
    let server = add_mcp_server(&mut admin_socket, "space-docs", &url, Some("token-1")).await;
    // Both members read from here on. The positive check below waits for the
    // frame it asserts (bounded, but with no quiet-window assumption); the
    // snapshot taken after it gives Lin a record position for the absence
    // check, so the record already holds the event the attaching member saw.
    snapshot_events(&mut grace_socket).await;
    let (lin_cursor, _) = snapshot_events(&mut lin_socket).await;

    // Grace attaches her own credential to the Space's server. The event
    // names her credential change, not the server's scope, so only she
    // receives it: the other member cannot learn who attached what.
    let (_, mut grace_events) = command_with_events(
        &mut grace_socket,
        Id::new(),
        CommandCall::McpConnect {
            server,
            credential: Some("grace-token".to_owned()),
        },
    )
    .await;
    let mut wanted = |event: &neha::record::Event| {
        event.kind == EventKind::McpServerUpdated
            && event.data["server"] == json!(server)
            && event.data["scope"] == json!("user")
    };
    if !grace_events.iter().any(&mut wanted) {
        let event = wait_for_event(&mut grace_socket, &mut wanted).await;
        grace_events.push(event);
    }
    let grace_event = grace_events
        .iter()
        .find(|event| wanted(event))
        .expect("the attaching member's event");
    assert_eq!(
        grace_event.data["by"],
        json!(grace),
        "the attaching member sees their own credential's change"
    );
    let (_, events) = snapshot_events(&mut lin_socket).await;
    let lin_events: Vec<_> = events
        .into_iter()
        .filter(|event| event.seq > lin_cursor)
        .collect();
    assert!(
        lin_events
            .iter()
            .all(|event| event.data.get("server") != Some(&json!(server))),
        "the other member receives no event for the personal attach"
    );

    // The Admin attaching the Space's credential records a Space change,
    // which every member receives.
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "space-docs".to_owned(),
            url: url.clone(),
            scope: neha::record::McpScope::Space,
            credential: Some("space-token".to_owned()),
            probe_only: false,
        }),
    )
    .await;
    let lin_event = wait_for_event(&mut lin_socket, |event| {
        event.kind == EventKind::McpServerUpdated
            && event.data["server"] == json!(server)
            && event.data["scope"] == json!("space")
    })
    .await;
    assert_eq!(
        lin_event.data["scope"],
        json!("space"),
        "the Admin's Space credential change broadcasts to the member"
    );

    // Neither change touched the server the Space connected: the event's
    // scope describes the credential change, and the projection ignores
    // it for the server's own scope and user.
    {
        let state = running.test_fields().state.read().unwrap();
        let view = state.mcp(server).expect("the server stays connected");
        assert_eq!(
            view.scope,
            neha::record::McpScope::Space,
            "an attachment never changes the server's scope"
        );
        assert_eq!(view.user, None, "a Space server has no User");
    }

    grace_socket.close(None).await.unwrap();
    lin_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    mcp_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_refreshes_when_a_package_is_removed() {
    let (_dir, running, invite) = running().await;
    let mut admin_socket = admin_socket(&running, &invite).await;
    let admin = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Admin");
    let member_token = add_joined_account(&running, "Grace").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    snapshot_events(&mut admin_socket).await;
    snapshot_events(&mut member_socket).await;

    // The Admin installs a package and then removes it. The installation
    // names the package, its source, and its digest and stays the Admin's;
    // the removal carries only the id, so every account learns the package
    // left and can refresh what it offered.
    let plugin = Id::new();
    for (name, draft) in [
        (
            "plugin-installed",
            EventDraft::new(
                EventKind::PluginInstalled,
                Author::User(admin.id),
                json!({
                    "plugin": plugin,
                    "name": "reports",
                    "digest": "a".repeat(64),
                    "source": "https://example.com/reports",
                }),
            ),
        ),
        (
            "plugin-removed",
            EventDraft::new(
                EventKind::PluginRemoved,
                Author::User(admin.id),
                json!({"plugin": plugin}),
            ),
        ),
    ] {
        let appended = running
            .test_fields()
            .store
            .append(AppendRequest::new(Id::new(), name.to_owned(), vec![draft]))
            .await
            .unwrap();
        test_support::broadcast(&running, &appended.events);
    }

    let events = live_events(&mut member_socket).await;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::PluginRemoved && event.data["plugin"] == json!(plugin)
        }),
        "a member receives the package removal and refreshes"
    );
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::PluginInstalled),
        "the installation's source, commit, and digest stay the Admin's"
    );

    // The catch-up path applies the same rule: a member that subscribes
    // after the removal reads it from the record, and still not the
    // installation.
    let mut late_socket = open_socket(&running, &member_token).await;
    let (_cursor, caught_up) = snapshot_events(&mut late_socket).await;
    assert!(
        caught_up.iter().any(|event| {
            event.kind == EventKind::PluginRemoved && event.data["plugin"] == json!(plugin)
        }),
        "the catch-up path delivers the package removal"
    );
    assert!(
        caught_up
            .iter()
            .all(|event| event.kind != EventKind::PluginInstalled),
        "the catch-up path withholds the installation"
    );

    late_socket.close(None).await.unwrap();
    member_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_fastmail_package_installs_its_inbox_manager_skill() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "fastmail".to_owned(),
        },
    )
    .await;
    assert_eq!(preview["servers"][0]["name"], json!("fastmail-mcp"));
    assert_eq!(
        preview["servers"][0]["url"],
        json!("https://api.fastmail.com/mcp")
    );
    assert_eq!(preview["skipped"], json!([]));
    assert_eq!(preview["skills"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["skills"][0]["name"],
        json!("fastmail-inbox-manager")
    );
    assert!(
        preview["skills"][0]["description"]
            .as_str()
            .unwrap()
            .contains("Triage a mailbox")
    );

    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "fastmail".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let detail = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    assert_eq!(detail["source"], json!(official));
    assert_eq!(detail["skipped"], json!([]));
    assert_eq!(detail["skills"].as_array().unwrap().len(), 1);
    assert_eq!(detail["skills"][0]["name"], json!("fastmail-inbox-manager"));

    let skill: Id = serde_json::from_value(detail["skills"][0]["skill"].clone()).unwrap();
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: None,
        },
    )
    .await;
    assert_eq!(shown["name"], json!("fastmail-inbox-manager"));
    assert_eq!(shown["plugin"], json!(plugin));
    assert!(shown["scripts"].as_array().unwrap().is_empty());
    let body = shown["body"].as_str().unwrap();
    for section in [
        "Triage by priority",
        "Draft replies first",
        "Accept corrections as Guidelines",
        "Daily briefing Schedule",
    ] {
        assert!(
            body.contains(section),
            "the installed Skill covers {section}"
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The last tool result text in one recorded Model request.
fn last_tool_result(request: &serde_json::Value) -> &str {
    request["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|message| message["role"] == "tool")
                .and_then(|message| message["content"].as_str())
        })
        .expect("the recorded request carries a tool result")
}

/// The built-in Coding plugin is pure Skill data: it installs no MCP server,
/// binds no Bot until its owner enables the Skill, adds one index line to the
/// system prompt, and serves its body and references through the `skill` tool.
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_coding_package_is_a_pure_skill_enabled_for_one_bot() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    let package = neha_space::builtin_plugins::find("coding")
        .expect("the built-in official directory offers Coding");
    let files = neha_space::builtin_plugins::files(package);
    let skill_document = neha_space::skills::parse(
        std::str::from_utf8(&files["skills/coding/SKILL.md"]).expect("the Skill is text"),
    )
    .expect("the package's Skill parses");
    let reference_names = ["dsh.md", "other-agents.md", "pi.md"];
    let reference = |name: &str| -> String {
        let path = format!("skills/coding/references/{name}");
        std::str::from_utf8(&files[&path])
            .expect("a reference is text")
            .to_owned()
    };

    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("skill", json!({"name": "coding"})),
        tool("skill", json!({"name": "coding", "reference": "dsh.md"})),
        tool("skill", json!({"name": "coding", "reference": "pi.md"})),
        tool(
            "skill",
            json!({"name": "coding", "reference": "other-agents.md"}),
        ),
        text("done"),
    ])
    .await;
    // A Bot exists before the install: installing the package binds nothing to it.
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let browsed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginBrowse { refresh: false },
    )
    .await;
    let entry = browsed["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == json!("coding"))
        .expect("Discover lists Coding");
    assert_eq!(entry["category"], json!("development"));
    for keyword in ["coding", "dsh", "pi", "codex", "claude"] {
        assert!(
            entry["keywords"]
                .as_array()
                .unwrap()
                .iter()
                .any(|word| word == keyword),
            "Browse searches {keyword}: {entry}"
        );
    }

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "coding".to_owned(),
        },
    )
    .await;
    assert_eq!(preview["name"], json!("coding"));
    assert_eq!(preview["source"], json!(official));
    assert_eq!(preview["compatible"], json!(true));
    assert_eq!(preview["servers"], json!([]));
    assert_eq!(preview["skipped"], json!([]));
    assert_eq!(preview["skills"].as_array().unwrap().len(), 1);
    assert_eq!(preview["skills"][0]["name"], json!("coding"));
    assert_eq!(
        preview["skills"][0]["description"],
        json!(skill_document.description)
    );

    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "coding".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    assert_eq!(installed["name"], json!("coding"));
    assert_eq!(installed["servers"], json!([]));
    assert_eq!(installed["skipped"], json!([]));
    assert_eq!(installed["skills"].as_array().unwrap().len(), 1);
    assert_eq!(installed["skills"][0]["name"], json!("coding"));
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let skill: Id = serde_json::from_value(installed["skills"][0]["skill"].clone()).unwrap();

    // The install adds no MCP server and binds nothing to the Bot.
    assert_eq!(
        command(&mut socket, Id::new(), CommandCall::McpList).await,
        json!([])
    );
    let space_skills = command(&mut socket, Id::new(), CommandCall::SkillList { bot: None }).await;
    assert_eq!(space_skills.as_array().unwrap().len(), 1, "{space_skills}");
    assert_eq!(space_skills[0]["id"], json!(skill));
    assert_eq!(space_skills[0]["name"], json!("coding"));
    assert_eq!(
        command(
            &mut socket,
            Id::new(),
            CommandCall::SkillList { bot: Some(bot) },
        )
        .await,
        json!([]),
        "the install binds nothing to a Bot"
    );
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(state.mcps.is_empty());
        assert_eq!(state.plugins.len(), 1);
        assert_eq!(state.plugins[0].servers, Vec::<Id>::new());
        assert_eq!(state.plugins[0].skills, vec![skill]);
        assert!(state.bots[&bot].mcps.is_empty());
        assert!(state.bots[&bot].skills.is_empty());
    }

    let detail = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    assert_eq!(detail["source"], json!(official));
    assert_eq!(detail["servers"], json!([]));
    assert_eq!(detail["skipped"], json!([]));
    assert_eq!(detail["skills"].as_array().unwrap().len(), 1);
    assert_eq!(detail["skills"][0]["name"], json!("coding"));

    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: None,
        },
    )
    .await;
    assert_eq!(shown["name"], json!("coding"));
    assert_eq!(shown["plugin"], json!(plugin));
    assert_eq!(shown["description"], json!(skill_document.description));
    assert_eq!(shown["body"], json!(skill_document.body));
    assert!(shown["scripts"].as_array().unwrap().is_empty());
    let shown_references: Vec<&str> = shown["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reference| reference["name"].as_str().unwrap())
        .collect();
    let mut sorted_references = shown_references.clone();
    sorted_references.sort_unstable();
    assert_eq!(sorted_references, reference_names);
    let reference_order = shown_references;

    // Its owner enables the Skill for the Bot.
    let enabled = command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    assert_eq!(enabled["enabled"], json!(true));

    let queued = submit(&mut socket, chat, "build the feature", None).await;
    finish(&mut socket, chat, queued).await;

    {
        let requests = recorded.lock().unwrap();
        assert_eq!(
            requests.len(),
            5,
            "one request per tool call and the final answer"
        );
        let names = tool_names(&requests[0]);
        assert!(names.iter().any(|name| name == "skill"), "{names:?}");
        assert!(
            !names.iter().any(|name| name == "run_skill_script"),
            "a Skill without scripts offers no script runner: {names:?}"
        );

        // The system prompt carries one compact index line for Coding and
        // neither its body nor its references.
        let system = system_text(&requests[0]);
        let index_lines: Vec<&str> = system
            .lines()
            .filter(|line| line.starts_with("- coding:"))
            .collect();
        assert_eq!(
            index_lines.len(),
            1,
            "the system prompt carries one index line for Coding: {system}"
        );
        assert_eq!(
            index_lines[0],
            format!("- coding: {}", skill_document.description)
        );
        assert!(!system.contains(skill_document.body.trim()));
        for name in reference_names {
            assert!(
                !system.contains(reference(name).trim()),
                "the system prompt keeps the {name} reference out of context"
            );
        }

        // The skill tool returns the body with the reference index and then
        // each reference's own text.
        let body = last_tool_result(&requests[1]);
        let mut expected = format!(
            "# coding\n\n{}\n\n{}",
            skill_document.description, skill_document.body
        );
        expected.push_str("\n\nReferences:");
        for name in &reference_order {
            expected.push_str("\n- ");
            expected.push_str(name);
        }
        assert_eq!(body, expected.as_str());
        assert!(
            reference_names
                .iter()
                .all(|name| !body.contains(reference(name).trim())),
            "loading the Skill body does not load its references"
        );

        for (request, name) in [(2, "dsh.md"), (3, "pi.md"), (4, "other-agents.md")] {
            assert_eq!(
                last_tool_result(&requests[request]),
                reference(name).as_str(),
                "the skill tool returns the {name} reference"
            );
        }
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn members_read_the_official_directory_but_only_the_admin_installs_it() {
    let (_dir, running, invite) = running().await;
    let (mut admin_socket, _token) = admin(&running, &invite).await;
    let member_token = add_joined_account(&running, "Grace").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    let browsed = command(
        &mut member_socket,
        Id::new(),
        CommandCall::PluginBrowse { refresh: false },
    )
    .await;
    assert_eq!(browsed["indexes"][0]["url"], json!(official));
    assert_eq!(browsed["indexes"][0]["state"], json!("ready"));
    assert_eq!(
        browsed["packages"].as_array().unwrap().len(),
        neha_space::builtin_plugins::entries().len()
    );
    assert_eq!(
        command(&mut member_socket, Id::new(), CommandCall::PluginList).await,
        json!([])
    );

    // The index preview is a read: a Member can inspect the package without
    // recording an installation or writing its files.
    let preview = command(
        &mut member_socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "context7".to_owned(),
        },
    )
    .await;
    assert_eq!(preview["source"], json!(official));
    assert_eq!(preview["plugin"], json!(null));
    assert_eq!(preview["servers"][0]["name"], json!("context7-mcp"));
    assert_eq!(
        preview["servers"][0]["url"],
        json!("https://mcp.context7.com/mcp")
    );
    assert_eq!(
        command(&mut member_socket, Id::new(), CommandCall::PluginList).await,
        json!([])
    );

    let installed = command(
        &mut admin_socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "context7".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(installed["source"], json!(official));
    assert_eq!(installed["digest"], preview["digest"]);

    let listed = command(&mut member_socket, Id::new(), CommandCall::PluginList).await;
    assert_eq!(listed[0]["plugin"], json!(plugin));
    assert_eq!(listed[0]["name"], json!("context7"));
    assert_eq!(listed[0]["source"], json!(official));
    let detail = command(
        &mut member_socket,
        Id::new(),
        CommandCall::PluginDetail { plugin },
    )
    .await;
    assert_eq!(detail["plugin"], json!(plugin));
    assert_eq!(detail["source"], json!(official));
    assert_eq!(detail["digest"], preview["digest"]);

    for call in [
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "context7".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: official.to_owned(),
            expected_installed_digest: None,
        },
        CommandCall::PluginRemove { plugin },
        CommandCall::PluginDisable { plugin },
        CommandCall::PluginEnable { plugin },
    ] {
        let error = try_command(&mut member_socket, Id::new(), call)
            .await
            .expect_err("a Member cannot change the package registry");
        assert_eq!(error.0, ErrorCode::Forbidden, "{}", error.1);
    }

    member_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_mail_plugins_own_their_inbox_manager_skills() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    let mut plugins = Vec::new();
    for name in ["fastmail", "gmail"] {
        let preview = command(
            &mut socket,
            Id::new(),
            CommandCall::PluginPreviewIndex {
                index: official.to_owned(),
                name: name.to_owned(),
            },
        )
        .await;
        let installed = command(
            &mut socket,
            Id::new(),
            CommandCall::PluginInstallIndex {
                index: official.to_owned(),
                name: name.to_owned(),
                expected_digest: preview["digest"].as_str().unwrap().to_owned(),
                expected_source: preview["source"].as_str().unwrap().to_owned(),
                expected_installed_digest: None,
            },
        )
        .await;
        assert_eq!(
            installed["skipped"],
            json!([]),
            "{name} installs its own Skill"
        );
        let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
        plugins.push(plugin);
    }

    // Removing the first mail Plugin must not remove the second one's Skill.
    command(
        &mut socket,
        Id::new(),
        CommandCall::PluginRemove { plugin: plugins[0] },
    )
    .await;
    let detail = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginDetail { plugin: plugins[1] },
    )
    .await;
    assert_eq!(detail["skills"].as_array().unwrap().len(), 1);
    assert_eq!(detail["skills"][0]["name"], json!("gmail-inbox-manager"));
    let skill: Id = serde_json::from_value(detail["skills"][0]["skill"].clone()).unwrap();
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::SkillDetail {
            skill,
            script: None,
        },
    )
    .await;
    assert_eq!(shown["name"], json!("gmail-inbox-manager"));
    assert!(
        shown["body"]
            .as_str()
            .unwrap()
            .contains("Draft replies first")
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_gmail_package_records_its_lazy_auth_declaration() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "gmail".to_owned(),
        },
    )
    .await;
    assert_eq!(preview["skipped"], json!([]));
    assert_eq!(
        preview["servers"][0]["url"],
        json!("https://gmailmcp.googleapis.com/mcp/v1self")
    );
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "gmail".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();

    let server = {
        let state = running.test_fields().state.read().unwrap();
        let plugin = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .expect("the package is installed");
        assert_eq!(plugin.servers.len(), 1);
        state.mcp(plugin.servers[0]).cloned().unwrap()
    };
    assert!(
        server.auth_required,
        "Gmail is installed as a lazy-auth server"
    );
    assert!(server.url.as_deref().unwrap().ends_with("/mcp/v1self"));

    let events = running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::McpServerAuthRequired
                && event.data["server"] == json!(server.server)
                && event.data["auth_required"] == json!(true)
        }),
        "the install records the lazy-auth declaration"
    );

    // An installation from before this declaration has version 1.0.0 and no
    // auth_required flag. The corrected 1.0.1 must update it in place, keeping
    // the server id and Vault credential.
    running
        .test_fields()
        .secrets
        .store_mcp_credential(server.server, None, "kept-token")
        .await
        .unwrap();
    {
        let mut state = running.test_fields().state.write().unwrap();
        let old = state
            .plugins
            .iter_mut()
            .find(|view| view.plugin == plugin)
            .expect("the package is installed");
        old.version = Some("1.0.0".to_owned());
        let old_server = state
            .mcps
            .iter_mut()
            .find(|view| view.server == server.server)
            .expect("the server is installed");
        old_server.auth_required = false;
    }
    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "gmail".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: Some(preview["digest"].as_str().unwrap().to_owned()),
        },
    )
    .await;
    assert_eq!(
        updated["plugin"],
        json!(plugin),
        "an update keeps the package id"
    );
    {
        let state = running.test_fields().state.read().unwrap();
        let plugin = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .expect("the package is still installed");
        assert_eq!(plugin.version.as_deref(), Some("1.0.1"));
        assert_eq!(plugin.servers, vec![server.server]);
        let updated_server = state.mcp(server.server).unwrap();
        assert!(
            updated_server.auth_required,
            "the update adds the declaration"
        );
    }
    assert!(
        running
            .test_fields()
            .secrets
            .has_mcp_credential(server.server, None)
            .await
            .unwrap(),
        "the update keeps the Vault credential"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
