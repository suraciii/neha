use super::super::*;
use super::test_support::*;

/// The `engines.neha` range a fixture declares when it must support this build.
const CURRENT_ENGINES: &str = concat!(">=", env!("CARGO_PKG_VERSION"));

#[tokio::test]
async fn members_list_installed_packages() {
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();

    let admin = account(true);
    let (plugin, _) = space.install_package(admin.id, "reports").await;
    let listed = plugin_list(&context, &admin).await.unwrap();
    assert_eq!(
        listed.result,
        json!([{
            "plugin": plugin,
            "name": "reports",
            "version": "1.0.0",
            "digest": "a".repeat(64),
            "commit": null,
            "source": "https://example.com/acme/reports@abc1234",
            "source_identity": null,
            "enabled": true,
            "servers": [],
            "skills": [],
            "icon": null,
        }])
    );
    assert_eq!(
        plugin_list(&context, &account(false)).await.unwrap().result,
        listed.result
    );
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0].source_identity,
        None
    );
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let replayed =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    neha_bot::error::BotError::apply(&replayed, &page.events).unwrap();
    assert_eq!(replayed.read().unwrap().plugins[0].source_identity, None);
}

#[tokio::test]
async fn only_the_admin_offers_a_package() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, _) = space.install_package(admin.id, "reports").await;
    let context = space.context();
    let context = context.plugins_env();
    let fingerprint = "disable".to_owned();

    // A stranger cannot change what the Space offers.
    let error = refused(
        plugin_set_enabled(
            &context,
            &account(false),
            Id::new(),
            fingerprint.clone(),
            plugin,
            false,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);

    // The Admin disables it: the projection follows and the answer says so.
    let command = Id::new();
    let disabled = plugin_set_enabled(
        &context,
        &admin,
        command,
        fingerprint.clone(),
        plugin,
        false,
    )
    .await
    .unwrap();
    assert_eq!(disabled.result["plugin"], json!(plugin));
    assert_eq!(disabled.result["enabled"], json!(false));
    assert!(disabled.committed.is_some());
    assert!(!space.plane.state.read().unwrap().plugins[0].enabled);

    // Disabling it again appends nothing and answers the same.
    let cursor = space.plane.store.last_seq().await.unwrap();
    let unchanged = plugin_set_enabled(
        &context,
        &admin,
        Id::new(),
        fingerprint.clone(),
        plugin,
        false,
    )
    .await
    .unwrap();
    assert_eq!(unchanged.result, disabled.result);
    assert!(unchanged.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);

    // A retry of the first command replays the answer it recorded.
    let replay = plugin_set_enabled(
        &context,
        &admin,
        command,
        fingerprint.clone(),
        plugin,
        false,
    )
    .await
    .unwrap();
    assert_eq!(replay.result, disabled.result);

    // Enabling it again changes the view back, and an absent package is
    // not found.
    let enabled = plugin_set_enabled(
        &context,
        &admin,
        Id::new(),
        fingerprint.clone(),
        plugin,
        true,
    )
    .await
    .unwrap();
    assert_eq!(enabled.result["enabled"], json!(true));
    assert!(space.plane.state.read().unwrap().plugins[0].enabled);

    let absent = refused(
        plugin_set_enabled(&context, &admin, Id::new(), fingerprint, Id::new(), true).await,
    );
    assert_eq!(absent.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn only_the_admin_removes_a_package_that_exists() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, _digest) = space.install_package(admin.id, "reports").await;
    let context = space.context();
    let context = context.plugins_env();

    let error = refused(
        plugin_remove(
            &context,
            &account(false),
            Id::new(),
            "remove".to_owned(),
            plugin,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);

    let error =
        refused(plugin_remove(&context, &admin, Id::new(), "remove".to_owned(), Id::new()).await);
    assert_eq!(error.code(), ErrorCode::NotFound);

    let command = Id::new();
    let removed = plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
        .await
        .unwrap();
    assert_eq!(removed.result["plugin"], json!(plugin));
    assert_eq!(removed.result["name"], json!("reports"));
    assert!(removed.committed.is_some());
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(
        !space.home.plugins_dir().exists(),
        "removal creates no package directory"
    );

    // A retry answers from the record instead of removing twice.
    let again = plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
        .await
        .unwrap();
    assert_eq!(again.result, removed.result);
    assert!(again.events.is_empty());
}

// The shipped loader reads a directory source only on Linux: it binds each
// open to the descriptor of the directory it authorized through
// `/proc/self/fd`, and no other platform this Space runs on offers that. A
// repository archive installs the same package everywhere, so a test that
// installs from a directory runs only here, and the helpers it uses are
// gated with it.
/// Writes the package of the install tests under a Space's home and
/// answers its directory.
#[cfg(target_os = "linux")]
fn write_package_source(space: &TestSpace, version: &str) -> std::path::PathBuf {
    let package = space.home.root().join("packages").join("weekly");
    std::fs::create_dir_all(package.join("skills/summarize/scripts")).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"weekly.tools\",\"version\":\"{version}\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    std::fs::write(
        package.join("skills/summarize/SKILL.md"),
        "---\nname: summarize\ndescription: Write the report.\n---\nFollow the steps.",
    )
    .unwrap();
    std::fs::write(
        package.join("skills/summarize/scripts/gather.sh"),
        "printf hi",
    )
    .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{\"reports\":{{\"type\":\
             \"streamable-http\",\"url\":\"https://example.com/mcp\",\"headers\":\
             {{\"X-Tenant\":\"public\"}}}}}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();

    package
}

/// Writes one version of a package used to exercise in-place upgrades.
#[cfg(target_os = "linux")]
fn write_upgrade_package_source(
    space: &TestSpace,
    version: &str,
    servers: Value,
    skills: &[(&str, &str, &str)],
) -> std::path::PathBuf {
    let package = space.home.root().join("packages").join("weekly");
    if package.exists() {
        std::fs::remove_dir_all(&package).unwrap();
    }
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"weekly.tools\",\"version\":\"{version}\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    let mcp = json!({"$schema": crate::plugins::MCP_SCHEMA, "mcpServers": servers});
    std::fs::write(package.join("mcp.json"), mcp.to_string()).unwrap();
    for (name, description, body) in skills {
        let directory = package.join("skills").join(name);
        std::fs::create_dir_all(directory.join("scripts")).unwrap();
        std::fs::create_dir_all(directory.join("references/guides")).unwrap();
        std::fs::create_dir_all(directory.join("assets")).unwrap();
        std::fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n{body}"),
        )
        .unwrap();
        std::fs::write(
            directory.join("scripts/gather.sh"),
            format!("printf '{name}-{version}'"),
        )
        .unwrap();
        std::fs::write(
            directory.join("references/guides/runbook.md"),
            format!("{name} runbook {version}"),
        )
        .unwrap();
        std::fs::write(
            directory.join("assets/logo.svg"),
            format!("<svg>{name}-{version}</svg>"),
        )
        .unwrap();
    }

    package
}

/// Gives two Bots every package component and rules that name their ids.
#[cfg(target_os = "linux")]
async fn bind_upgrade_components(
    space: &TestSpace,
    admin: Id,
    servers: &[Id],
    skills: &[Id],
) -> Vec<Id> {
    let mut drafts = Vec::new();
    let mut bots = Vec::new();
    for index in 0..2 {
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        bots.push(bot);
        drafts.push(EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(admin),
            json!({
                "computer": computer,
                "owner": admin,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ));
        drafts.push(EventDraft::new(
            EventKind::BotCreated,
            Author::User(admin),
            json!({
                "bot": bot,
                "owner": admin,
                "name": format!("Scout {index}"),
                "computer": computer,
                "chat": chat,
            }),
        ));
        for server in servers {
            drafts.push(EventDraft::new(
                EventKind::BotMcpEnabled,
                Author::User(admin),
                json!({"bot": bot, "server": server}),
            ));
            drafts.push(
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(admin),
                    json!({
                        "rule": Id::new(),
                        "bot": bot,
                        "user": admin,
                        "effect": "allow",
                        "tool": "search",
                        "server": server,
                    }),
                )
                .acting(admin),
            );
        }
        for skill in skills {
            drafts.push(EventDraft::new(
                EventKind::BotSkillEnabled,
                Author::User(admin),
                json!({"bot": bot, "skill": skill}),
            ));
            drafts.push(
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(admin),
                    json!({
                        "rule": Id::new(),
                        "bot": bot,
                        "user": admin,
                        "effect": "allow",
                        "tool": "run_skill_script",
                        "skill": skill,
                        "script": "gather.sh",
                    }),
                )
                .acting(admin),
            );
        }
    }
    space
        .record(Id::new(), "bind-upgrade-components", drafts, json!({}))
        .await;

    bots
}

/// Installs one HTTP server package and returns its stable ids and source path.
#[cfg(target_os = "linux")]
async fn install_one_server_package(
    space: &mut TestSpace,
    admin: Id,
) -> (Id, Id, std::path::PathBuf) {
    let admin = Account {
        id: admin,
        ..account(true)
    };
    let package = write_upgrade_package_source(
        space,
        "1.0.0",
        json!({
            "docs": {"type": "streamable-http", "url": "https://example.com/mcp"},
        }),
        &[],
    );
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let server = serde_json::from_value(installed.result["servers"][0]["server"].clone()).unwrap();
    (plugin, server, package)
}

/// Creates a Bot that may call one server without adding a rule for it.
#[cfg(target_os = "linux")]
async fn bind_server_without_rule(space: &TestSpace, admin: Id, server: Id) -> Id {
    let computer = Id::new();
    let bot = Id::new();
    space
        .record(
            Id::new(),
            "bind-server",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(admin),
                    json!({
                        "computer": computer,
                        "owner": admin,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(admin),
                    json!({
                        "bot": bot,
                        "owner": admin,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotMcpEnabled,
                    Author::User(admin),
                    json!({"bot": bot, "server": server}),
                ),
            ],
            json!({}),
        )
        .await;
    bot
}

/// A directory package that declares the client extension and the display
/// facts a package page states.
fn write_package_page_source(space: &TestSpace, engines: &str) -> std::path::PathBuf {
    let package = space.home.root().join("packages").join("reports");
    std::fs::create_dir_all(package.join("skills/weekly")).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"reports\",\"version\":\"1.2.0\",\
             \"description\":\"Weekly reports.\",\"author\":{{\"name\":\"Ada\"}},\
             \"homepage\":\"https://example.com/reports\",\"extensions\":{{\"ai.neha\":\
             {{\"icon\":\"icon.png\",\"preview\":\"preview.svg\",\
             \"engines\":{{\"neha\":\"{engines}\"}}}}}}}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    std::fs::write(
        package.join("icon.png"),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
    )
    .unwrap();
    std::fs::write(
        package.join("preview.svg"),
        "<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    std::fs::write(
        package.join("skills/weekly/SKILL.md"),
        "---\nname: weekly\ndescription: Write the weekly report.\n---\nFollow the steps.",
    )
    .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{\"weekly\":{{\"type\":\
             \"streamable-http\",\"url\":\"https://example.com/mcp\"}}}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();

    package
}

/// Allows one directory package and returns it with the config and a
/// context the tests use.
fn page_source(space: &mut TestSpace, engines: &str) -> (std::path::PathBuf, PluginsConfig) {
    let package = write_package_page_source(space, engines);
    let config = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    };
    (package, config)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_admin_previews_a_package_without_installing_it() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = super::super::plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();
    let view = &preview.result;

    assert_eq!(view["name"], json!("reports"));
    assert_eq!(view["version"], json!("1.2.0"));
    assert_eq!(view["description"], json!("Weekly reports."));
    assert_eq!(view["author"], json!("Ada"));
    assert_eq!(view["homepage"], json!("https://example.com/reports"));
    assert_eq!(view["source"], json!(package.display().to_string()));
    assert_eq!(view["commit"], json!(null));
    assert_eq!(view["engines"], json!(CURRENT_ENGINES));
    assert_eq!(view["compatible"], json!(true));
    assert_eq!(view["plugin"], json!(null));
    assert_eq!(view["enabled"], json!(null));
    let icon = view["icon"].as_str().expect("the preview states its icon");
    assert!(icon.starts_with("data:image/png;base64,"), "{icon}");
    let preview_image = view["preview"]
        .as_str()
        .expect("the preview states its image");
    assert!(preview_image.starts_with("data:image/svg+xml;base64,"));
    assert_eq!(view["servers"][0]["name"], json!("reports-weekly"));
    assert_eq!(view["servers"][0]["transport"], json!("streamable-http"));
    assert_eq!(view["servers"][0]["url"], json!("https://example.com/mcp"));
    assert_eq!(view["skills"][0]["name"], json!("weekly"));
    assert_eq!(
        view["skills"][0]["description"],
        json!("Write the weekly report.")
    );
    assert_eq!(view["skipped"], json!([]));

    // Reading a package is the whole preview: nothing is recorded.
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_install_refuses_a_package_this_neha_version_is_outside() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, "^9.0.0");
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = super::super::plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();
    assert_eq!(preview.result["compatible"], json!(false));

    let error = refused(
        super::super::unpinned_plugin_install_for_test(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            package.display().to_string(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_package_page_states_the_installed_package_and_what_it_brought() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();

    let detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    let view = &detail.result;

    assert_eq!(view["plugin"], json!(plugin));
    assert_eq!(view["enabled"], json!(true));
    assert_eq!(view["name"], json!("reports"));
    assert_eq!(view["version"], json!("1.2.0"));
    assert_eq!(view["description"], json!("Weekly reports."));
    assert_eq!(view["author"], json!("Ada"));
    assert_eq!(view["homepage"], json!("https://example.com/reports"));
    assert_eq!(view["digest"], installed.result["digest"]);
    assert_eq!(view["source"], json!(package.display().to_string()));
    assert_eq!(view["engines"], json!(CURRENT_ENGINES));
    assert_eq!(view["compatible"], json!(true));
    assert!(
        view["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(
        view["servers"][0]["server"],
        installed.result["servers"][0]["server"]
    );
    assert_eq!(view["servers"][0]["name"], json!("reports-weekly"));
    assert_eq!(
        view["skills"][0]["skill"],
        installed.result["skills"][0]["skill"]
    );
    assert_eq!(
        view["skills"][0]["description"],
        json!("Write the weekly report.")
    );
    assert_eq!(view["skipped"], json!([]));

    // The page reads the bytes the install pinned: a source that changes
    // after the install does not change the page.
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"reports\",\"description\":\"Changed.\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    let again = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert_eq!(again.result["description"], json!("Weekly reports."));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_package_page_answers_not_found_when_the_pinned_copy_is_gone() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let digest = installed.result["digest"].as_str().unwrap().to_owned();
    std::fs::remove_file(
        space
            .home
            .blobs_dir()
            .join("plugins")
            .join(format!("{digest}.tar.gz")),
    )
    .unwrap();

    let error = refused(super::super::plugin_detail(&context, &admin, plugin).await);
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_package_page_rejects_an_archive_that_changed_under_its_digest() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let digest = installed.result["digest"].as_str().unwrap().to_owned();
    let mut files = crate::plugins::read_directory(&package, &mut Vec::new()).unwrap();
    files.insert(
        "plugin.json".to_owned(),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"reports\",\"description\":\"Changed.\"}}",
            crate::plugins::PLUGIN_SCHEMA
        )
        .into_bytes(),
    );
    let tampered = crate::plugins::encode_stored_archive(&files).unwrap();
    std::fs::write(
        space
            .home
            .blobs_dir()
            .join("plugins")
            .join(format!("{digest}.tar.gz")),
        tampered,
    )
    .unwrap();

    let error = refused(super::super::plugin_detail(&context, &admin, plugin).await);
    assert_eq!(error.code(), ErrorCode::Internal);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_package_page_preserves_an_unavailable_file_store_error() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let admin = account(true);
    let installed = super::super::unpinned_plugin_install_for_test(
        &context.plugins_env(),
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let storage = crate::config::S3Storage {
        bucket: "neha".to_owned(),
        region: "us-east-1".to_owned(),
        prefix: "offline".to_owned(),
        endpoint: "http://127.0.0.1:1".to_owned(),
        profile: None,
        virtual_host: false,
        sse_kms_key_id: None,
    };
    let remote = neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let context = space.context_builder().blobs(&remote).build();

    let error = refused(super::super::plugin_detail(&context.plugins_env(), &admin, plugin).await);
    assert_eq!(error.code(), ErrorCode::Unavailable);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_preview_states_what_the_install_would_skip() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    // A second package whose skill names one the library already holds.
    let second = package.parent().unwrap().join("second");
    std::fs::create_dir_all(second.join("skills/weekly")).unwrap();
    std::fs::write(
        second.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"second\",\"version\":\"1.0.0\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    std::fs::write(
        second.join("skills/weekly/SKILL.md"),
        "---\nname: weekly\ndescription: Another weekly report.\n---\nDo it.",
    )
    .unwrap();

    let preview = super::super::plugin_preview(&context, &admin, second.display().to_string())
        .await
        .unwrap();
    assert_eq!(preview.result["skills"], json!([]));
    let preview_skipped = preview.result["skipped"].as_array().unwrap();
    assert!(
        preview_skipped.iter().any(|line| {
            line.as_str().is_some_and(|line| {
                line.contains("weekly") && line.contains("already holds that name")
            })
        }),
        "{preview_skipped:?}"
    );

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "second".to_owned(),
        second.display().to_string(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["skipped"], preview.result["skipped"]);

    // The page states the install's own report, not a second reading.
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert_eq!(detail.result["skipped"], installed.result["skipped"]);
    assert_eq!(detail.result["skills"], json!([]));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_install_refuses_a_source_that_changed_after_it_was_read() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let preview = super::super::plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();
    let digest = preview.result["digest"].as_str().unwrap().to_owned();

    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"reports\",\"description\":\
             \"Changed after the preview.\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();

    let error = refused(
        super::super::unpinned_plugin_install_for_test(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            package.display().to_string(),
            Some(digest),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    let published =
        std::fs::read_dir(space.home.plugins_dir()).map_or(0, |entries| entries.count());
    assert_eq!(published, 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_page_does_not_link_a_homepage_that_is_too_long() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let homepage = format!("https://example.com/{}", "x".repeat(2_048));
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"reports\",\"version\":\"1.2.0\",\
             \"description\":\"Weekly reports.\",\"homepage\":\"{homepage}\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();

    let preview = super::super::plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();

    // A link destination is either the one the package declared or no
    // link at all; a clipped URL would send the reader elsewhere. The
    // preview, the install's report, and the installed page agree.
    assert_eq!(preview.result["homepage"], json!(null));
    let skipped = preview.result["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|line| line.as_str().is_some_and(|line| line.contains("homepage"))),
        "{skipped:?}"
    );

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["skipped"], preview.result["skipped"]);
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert_eq!(detail.result["homepage"], json!(null));
    assert_eq!(detail.result["skipped"], preview.result["skipped"]);
}

#[test]
fn a_skipped_report_is_bounded_and_one_line_per_part() {
    let mut lines: Vec<String> = (0..40)
        .map(|index| format!("part {index}\nwith a newline"))
        .collect();
    lines.push(String::new());

    let bounded = super::super::bound_skipped(lines);

    assert_eq!(bounded.len(), super::super::MAX_REPORT_SKIPPED_LINES);
    assert!(
        bounded
            .iter()
            .all(|line| !line.is_empty() && !line.chars().any(char::is_control)),
        "{bounded:?}"
    );
    assert!(
        bounded
            .last()
            .is_some_and(|line| line.contains("more skipped parts")),
        "{bounded:?}"
    );
    let long = super::super::bound_skipped(vec!["x".repeat(1_000)]);
    assert!(long[0].len() <= super::super::MAX_REPORT_SKIPPED_LINE_BYTES + '…'.len_utf8());
}

#[test]
fn a_page_drops_images_that_would_outgrow_its_frame() {
    let page = |description: String, icon: Option<String>, preview: Option<String>| {
        super::super::PluginView {
            plugin: None,
            enabled: None,
            name: "reports".to_owned(),
            version: Some("1.2.0".to_owned()),
            description: Some(description),
            author: None,
            homepage: None,
            digest: "0".repeat(64),
            commit: None,
            source: "/srv/packages/reports".to_owned(),
            engines: None,
            compatible: true,
            icon,
            preview,
            servers: Vec::new(),
            skills: Vec::new(),
            setup: None,
            skipped: Vec::new(),
        }
    };

    // Both images and a long description outgrow the frame; the preview
    // image goes first, and the icon fits once it is gone.
    let outcome = match super::super::view_outcome(page(
        "d".repeat(200_000),
        Some("i".repeat(400_000)),
        Some("p".repeat(400_000)),
    )) {
        Ok(outcome) => outcome,
        Err(error) => panic!("a page that drops its images is answered: {error}"),
    };
    assert!(outcome.result["preview"].is_null());
    assert!(outcome.result["icon"].is_string());
    // Text alone can still outgrow it, and then the page is refused rather
    // than written past what a frame carries.
    let refused = super::super::view_outcome(page("d".repeat(900_000), None, None));
    let Err(error) = refused else {
        panic!("a page past the frame is refused");
    };
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_member_cannot_preview_a_source_but_can_read_an_installed_package() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.set_plugins_config(config);
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let member = account(false);

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let detail = super::super::plugin_detail(&context, &member, plugin)
        .await
        .unwrap();
    assert_eq!(detail.result["name"], json!("reports"));
    assert_eq!(detail.result["digest"], installed.result["digest"]);

    let preview = refused(
        super::super::plugin_preview(&context, &member, package.display().to_string()).await,
    );
    assert_eq!(preview.code(), ErrorCode::Forbidden);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_admin_installs_a_package_from_a_directory() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let digest = installed.result["digest"].as_str().unwrap().to_owned();
    assert_eq!(installed.result["name"], json!("weekly.tools"));
    assert_eq!(installed.result["version"], json!("1.2.0"));
    assert_eq!(installed.result["commit"], json!(null));
    assert_eq!(
        installed.result["source"],
        json!(package.display().to_string())
    );
    assert_eq!(
        installed.result["servers"][0]["name"],
        json!("weekly-tools-reports")
    );
    assert_eq!(
        installed.result["servers"][0]["url"],
        json!("https://example.com/mcp")
    );
    assert_eq!(installed.result["skills"][0]["name"], json!("summarize"));
    assert_eq!(installed.result["skipped"], json!([]));
    assert!(installed.committed.is_some());
    // The package's verified archive is where its record names it, and no
    // local installed-package directory is created.
    assert!(
        !space
            .plane
            .blobs
            .get_plugin_archive(&digest)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!space.home.plugins_dir().exists());

    // The projection holds the package, its server with the package's
    // headers, and its skill with the script stored by digest.
    let (server, skill) = {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        let view = &state.plugins[0];
        assert_eq!(view.plugin, plugin);
        assert!(view.enabled);
        assert_eq!(view.servers.len(), 1);
        assert_eq!(view.skills.len(), 1);
        let server = state.mcp(view.servers[0]).unwrap().clone();
        assert_eq!(server.plugin, Some(plugin));
        assert_eq!(server.name, "weekly-tools-reports");
        assert_eq!(server.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(server.scope, neha::record::McpScope::Space);
        assert_eq!(
            server.headers.get("X-Tenant").map(String::as_str),
            Some("public")
        );
        let skill = state.skill(view.skills[0]).unwrap().clone();
        assert_eq!(skill.plugin, Some(plugin));
        assert_eq!(skill.library, SkillLibrary::Space);
        assert_eq!(skill.name, "summarize");
        assert_eq!(skill.scripts.len(), 1);
        assert_eq!(skill.scripts[0].name, "gather.sh");
        (server, skill)
    };
    let sha256 = skill.scripts[0].sha256.clone();
    assert_eq!(
        neha::blob::digest(b"printf hi"),
        sha256,
        "the record names the script's bytes"
    );
    assert_eq!(space.plane.blobs.get(&sha256).await.unwrap(), b"printf hi");

    // The record holds exactly the events the answer's ids name, in order.
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let kinds: Vec<EventKind> = page.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::PluginInstalled,
            EventKind::McpServerAdded,
            EventKind::SkillAdded,
        ]
    );
    assert_eq!(
        page.events[0].data["servers"],
        json!([server.server]),
        "the package names the server it brought"
    );
    assert_eq!(
        page.events[0].data["skills"],
        json!([skill.id]),
        "the package names the skill it brought"
    );
    let added = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::SkillAdded)
        .unwrap();
    assert_eq!(added.version, 1, "a skill without companions keeps v1");
    assert!(added.data.get("references").is_none());
    assert!(added.data.get("assets").is_none());
    assert_eq!(
        page.events[0].data["source_identity"],
        json!(crate::plugins::directory_source_identity(
            &package.display().to_string()
        )),
        "the directory path is the package's exact source identity"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_passes_setup_and_read_only_through_and_can_remove_read_only() {
    let mut space = TestSpace::open().await;
    let package = space.home.root().join("packages").join("mail-demo");
    std::fs::create_dir_all(package.join("skills/mail/scripts")).unwrap();
    std::fs::write(
        package.join("skills/mail/SKILL.md"),
        "---\nname: mail\ndescription: Read mail.\n---\nUse mail-read.sh.",
    )
    .unwrap();
    std::fs::write(
        package.join("skills/mail/scripts/mail-read.sh"),
        "#!/bin/sh\necho inbox\n",
    )
    .unwrap();
    let write_manifest = |version: &str, read_only: bool| {
        let manifest = json!({
            "$schema": crate::plugins::PLUGIN_SCHEMA,
            "name": "mail-demo",
            "version": version,
            "extensions": {
                "ai.neha": {
                    "engines": {"neha": ">=2026.12.0"},
                    "setup": {
                        "credential": "himalaya-password",
                        "prompt": "Connect my mailbox."
                    },
                    "scripts": {
                        "mail/mail-read.sh": {"externalRead": true, "readOnly": read_only}
                    }
                }
            }
        });
        std::fs::write(package.join("plugin.json"), manifest.to_string()).unwrap();
    };
    write_manifest("1.0.0", true);
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let expected_setup = json!({
        "credential": "himalaya-password",
        "prompt": "Connect my mailbox."
    });

    let preview = plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();
    assert_eq!(preview.result["setup"], expected_setup);

    let installed = unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install-mail".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let detail = plugin_detail(&context, &admin, plugin).await.unwrap();
    assert_eq!(detail.result["setup"], expected_setup);
    let skill = {
        let state = space.plane.state.read().unwrap();
        let view = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        state.skill(view.skills[0]).unwrap().clone()
    };
    assert_eq!(skill.scripts[0].name, "mail-read.sh");
    assert!(skill.scripts[0].read_only);
    assert!(skill.scripts[0].external_read);
    let added = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events
        .into_iter()
        .find(|event| event.kind == EventKind::SkillAdded)
        .unwrap();
    assert_eq!(
        added.version, 3,
        "readOnly is safety metadata recorded at version 3"
    );

    // Removing readOnly from the manifest takes effect on unchanged script
    // bytes, while the external-read gate stays.
    write_manifest("1.0.1", false);
    unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "remove-read-only".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let skill_id = skill.id;
    let skill = {
        let state = space.plane.state.read().unwrap();
        state.skill(skill_id).unwrap().clone()
    };
    assert!(!skill.scripts[0].read_only);
    assert!(skill.scripts[0].external_read, "the safety gate stays");
    let updated = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events
        .into_iter()
        .rev()
        .find(|event| event.kind == EventKind::SkillUpdated)
        .unwrap();
    assert_eq!(updated.version, 3);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_long_directory_source_identity_survives_preview_and_install() {
    let mut space = TestSpace::open().await;
    let mut package = space.home.root().join("packages");
    for index in 0..12 {
        package.push(format!("{index:02}-{}", "p".repeat(180)));
    }
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"long-directory\",\"version\":\"1.0.0\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    let source = package.display().to_string();
    assert!(
        source.len() > 2048 && source.len() <= 4096,
        "the fixture source is {} bytes",
        source.len()
    );
    let identity = crate::plugins::directory_source_identity(&source);
    assert!(identity.len() > 2048);
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = super::super::plugin_preview(&context, &admin, source.clone())
        .await
        .unwrap();
    assert_eq!(preview.result["source"], json!(source));
    assert_eq!(preview.result["compatible"], json!(true));
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install-long-directory".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("long-directory"));
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(installation.data["source_identity"], json!(identity));
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(identity.as_str())
    );
}

/// Writes a package that brings one Streamable HTTP server and two retired
/// stdio entries, and answers its directory.
#[cfg(target_os = "linux")]
fn write_stdio_package_source(space: &TestSpace) -> std::path::PathBuf {
    let package = space.home.root().join("packages").join("stdio");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"stdio.tools\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    let mcp = json!({
        "$schema": crate::plugins::MCP_SCHEMA,
        "mcpServers": {
            "local": {
                "type": "stdio",
                "command": "./bin/server",
                "args": ["--secret-arg", "${PLUGIN_DATA}/work"],
                "env": {"API_KEY": "secret-env-value"},
                "cwd": "${PLUGIN_DATA}/work",
            },
            "shaped": {"command": "npx", "args": ["-y", "@example/server"]},
            "remote": {"type": "streamable-http", "url": "https://example.com/mcp"},
        },
    });
    std::fs::write(package.join("mcp.json"), mcp.to_string()).unwrap();

    package
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn installing_a_package_skips_stdio_servers_with_migration_guidance() {
    let mut space = TestSpace::open().await;
    let package = write_stdio_package_source(&space);
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();

    let preview = super::super::plugin_preview(&context, &admin, source.clone())
        .await
        .unwrap();
    assert_eq!(
        preview.result["servers"].as_array().unwrap().len(),
        1,
        "a preview shows only the server the install registers: {:?}",
        preview.result["servers"]
    );
    let preview_skipped = preview.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert_eq!(preview_skipped.len(), 2, "{preview_skipped:?}");
    let guidance = format!("mcp.json: {}", crate::mcp::STDIO_REFUSAL);
    assert!(
        preview_skipped.iter().all(|line| *line == guidance),
        "{preview_skipped:?}"
    );

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("stdio.tools"));
    let servers = installed.result["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1, "{:?}", installed.result["servers"]);
    assert_eq!(servers[0]["name"], json!("stdio-tools-remote"));
    assert_eq!(servers[0]["transport"], json!("streamable-http"));
    assert_eq!(servers[0]["url"], json!("https://example.com/mcp"));
    let skipped = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped.iter().all(|line| *line == guidance), "{skipped:?}");
    for path in ["HTTP or OAuth MCP server", "Skill scripts", "Computer MCP"] {
        assert!(guidance.contains(path), "{guidance}");
    }
    for echoed in [
        "secret-arg",
        "secret-env-value",
        "./bin/server",
        "npx",
        "@example/server",
        "shaped",
        "stdio.tools",
    ] {
        assert!(
            !skipped.join("\n").contains(echoed),
            "the report repeats package data `{echoed}`: {skipped:?}"
        );
    }
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.mcps.len(), 1, "only the HTTP server is registered");
    assert_eq!(state.mcps[0].name, "stdio-tools-remote");
    assert_eq!(
        state.mcps[0].transport(),
        neha::record::McpTransport::StreamableHttp
    );
    drop(state);
    assert!(
        !space.home.root().join("plugin-data").exists(),
        "Space no longer creates a stdio package's data directory"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn installing_a_package_again_replaces_it() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();
    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let first_plugin: Id = serde_json::from_value(first.result["plugin"].clone()).unwrap();
    let first_digest = first.result["digest"].as_str().unwrap().to_owned();
    let first_archive = space
        .plane
        .blobs
        .get_plugin_archive(&first_digest)
        .await
        .unwrap();

    // The same package at a new version is a new digest: it replaces the
    // package the Space holds under that name.
    write_package_source(&space, "2.0.0");
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "second".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    let second_plugin: Id = serde_json::from_value(second.result["plugin"].clone()).unwrap();
    assert_eq!(
        second_plugin, first_plugin,
        "the package keeps its identity"
    );
    assert_eq!(second.result["version"], json!("2.0.0"));
    assert_eq!(
        second.result["skipped"],
        json!([]),
        "the replaced package's names are free for the new one"
    );
    assert_eq!(
        second.result["servers"][0]["name"],
        json!("weekly-tools-reports")
    );
    let first_server: Id =
        serde_json::from_value(first.result["servers"][0]["server"].clone()).unwrap();
    let first_skill: Id =
        serde_json::from_value(first.result["skills"][0]["skill"].clone()).unwrap();
    assert_eq!(second.result["servers"][0]["server"], json!(first_server));
    assert_eq!(second.result["skills"][0]["skill"], json!(first_skill));
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&first_digest)
            .await
            .unwrap(),
        first_archive,
        "the File store keeps the replaced package's immutable archive"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1, "a Space holds one package per name");
        assert_eq!(state.plugins[0].plugin, second_plugin);
        assert_eq!(state.plugins[0].version.as_deref(), Some("2.0.0"));
        assert_eq!(state.mcps.len(), 1, "the server is updated in place");
        assert_eq!(state.mcps[0].plugin, Some(second_plugin));
        assert_eq!(state.mcps[0].server, first_server);
        assert_eq!(state.skills.len(), 1, "the skill is updated in place");
        assert_eq!(state.skills[0].id, first_skill);
        assert_eq!(state.skills[0].plugin, Some(second_plugin));
    }

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let kinds: Vec<EventKind> = page.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::PluginInstalled,
            EventKind::McpServerAdded,
            EventKind::SkillAdded,
            EventKind::PluginUpdated,
            EventKind::McpServerUpdated,
            EventKind::SkillUpdated,
        ],
        "the update keeps the package and component identities"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn ordinary_installs_keep_version_replacement_behavior() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();
    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(first.result["version"], json!("1.2.0"));
    let before_seq = space.plane.store.last_seq().await.unwrap();

    write_package_source(&space, "1.1.0");
    let older = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "ordinary-downgrade".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(older.result["version"], json!("1.1.0"));
    assert!(space.plane.store.last_seq().await.unwrap() > before_seq);

    write_package_source(&space, "1.3.0");
    let upgraded = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "upgrade".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(upgraded.result["version"], json!("1.3.0"));

    // Equal versions keep the existing reinstall behavior.
    let same = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "same-version".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(same.result["version"], json!("1.3.0"));

    // A missing new version is allowed.
    write_package_source(&space, "1.4.0");
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"weekly.tools\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    let unversioned = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "unversioned".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert!(unversioned.result["version"].is_null());

    // A missing old version is allowed too.
    write_package_source(&space, "1.4.0");
    let versioned = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "versioned-after-unversioned".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(versioned.result["version"], json!("1.4.0"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn package_removal_serializes_with_rule_removal() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, server, _) = install_one_server_package(&mut space, admin.id).await;
    let bot = bind_server_without_rule(&space, admin.id, server).await;
    let rule = Id::new();
    space
        .record(
            Id::new(),
            "rule",
            vec![
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(admin.id),
                    json!({
                        "rule": rule,
                        "bot": bot,
                        "user": admin.id,
                        "effect": "allow",
                        "tool": "shell",
                        "server": server,
                    }),
                )
                .acting(admin.id),
            ],
            json!({}),
        )
        .await;
    let context = space.context();
    let plugins = context.plugins_env();
    let approvals = context.approvals_env();
    let command = Id::new();
    let pause = super::super::plugins::rule_cleanup_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &plugins,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = pause.reached() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    assert!(
        space.plane.locks.approvals_held_for_test(),
        "the package removal holds the rule-change lock while paused"
    );
    let mut rule_remove = Box::pin(super::super::rule_remove(
        &approvals,
        &admin,
        Id::new(),
        "rule-remove".to_owned(),
        rule,
    ));
    assert!(futures_util::poll!(&mut rule_remove).is_pending());
    pause.release();
    let (removed, rule_result) = tokio::join!(remove, rule_remove);
    removed.unwrap();
    assert_eq!(refused(rule_result).code(), ErrorCode::NotFound);

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert_eq!(
        page.events
            .iter()
            .filter(|event| {
                event.kind == EventKind::RuleRemoved && event.data["rule"] == json!(rule)
            })
            .count(),
        1
    );
    let mut replayed = neha_record::state::ReplayState::default();
    space
        .plane
        .store
        .backend()
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.rules.is_empty());
    assert!(replayed.plugins.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn package_removal_serializes_with_rule_addition() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, server, _) = install_one_server_package(&mut space, admin.id).await;
    let bot = bind_server_without_rule(&space, admin.id, server).await;
    let context = space.context();
    let plugins = context.plugins_env();
    let approvals = context.approvals_env();
    let command = Id::new();
    let pause = super::super::plugins::rule_cleanup_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &plugins,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = pause.reached() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    assert!(space.plane.locks.approvals_held_for_test());
    let mut rule_add = Box::pin(super::super::rule_add(
        super::super::CommandEnvelope {
            context: &approvals,
            account: &admin,
            command_id: Id::new(),
            fingerprint: "rule-add".to_owned(),
        },
        bot,
        neha::record::RuleEffect::Allow,
        crate::commands::approvals::RuleInput {
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: Some("weekly-tools-docs".to_owned()),
            computer: None,
        },
    ));
    assert!(futures_util::poll!(&mut rule_add).is_pending());
    pause.release();
    let (removed, rule_result) = tokio::join!(remove, rule_add);
    removed.unwrap();
    refused(rule_result);

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::RuleAdded)
    );
    let mut replayed = neha_record::state::ReplayState::default();
    space
        .plane
        .store
        .backend()
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.rules.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn package_removal_rechecks_the_admins_role_after_waiting() {
    let mut space = TestSpace::open().await;
    let owner = account(true);
    let admin = account(true);
    space
        .record(
            Id::new(),
            "users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(admin.id),
                    json!({"display_name": "Admin", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(owner.id),
                    json!({"user": admin.id, "role": "admin"}),
                ),
            ],
            json!({}),
        )
        .await;
    let (plugin, server, _) = install_one_server_package(&mut space, admin.id).await;
    bind_upgrade_components(&space, admin.id, &[server], &[]).await;
    let context = space.context();
    let plugins = context.plugins_env();
    let command = Id::new();
    let pause = super::super::plugins::remove_role_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &plugins,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = pause.reached() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    super::super::user_set_role(
        &context.accounts_env(),
        &owner,
        Id::new(),
        "demote".to_owned(),
        admin.id,
        neha::role::Role::Member,
    )
    .await
    .unwrap();
    pause.release();
    assert_eq!(refused(remove.await).code(), ErrorCode::Forbidden);

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::PluginRemoved)
    );
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::RuleRemoved)
    );
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.rules.len(), 2);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn replacing_a_package_at_the_server_limit_does_not_double_count_its_slot() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "2.0.0");
    let source = package.display().to_string();
    let source_identity = crate::plugins::directory_source_identity(&source);
    let admin = account(true);
    let plugin = Id::new();
    let old_server = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(admin.id),
            json!({
                "plugin": plugin,
                "name": "weekly.tools",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": source,
                "source_identity": source_identity,
                "servers": [old_server],
                "skills": [],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(admin.id),
            json!({
                "server": old_server,
                "name": "weekly-tools-reports",
                "url": "https://example.com/mcp",
                "scope": "space",
                "by": admin.id,
                "plugin": plugin,
            }),
        ),
    ];
    for index in 0..(neha_record::state::MAX_MCP_SERVERS - 1) {
        drafts.push(EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(admin.id),
            json!({
                "server": Id::new(),
                "name": format!("other-{index}"),
                "url": format!("https://example.com/{index}"),
                "scope": "space",
                "by": admin.id,
            }),
        ));
    }
    space
        .record(Id::new(), "full-library", drafts, json!({}))
        .await;
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let preview = super::super::plugin_preview(&context, &admin, source.clone())
        .await
        .unwrap();
    assert_eq!(preview.result["servers"].as_array().unwrap().len(), 1);
    assert_eq!(preview.result["skipped"], json!([]));
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "upgrade-at-limit".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["plugin"], json!(plugin));
    assert_eq!(installed.result["servers"][0]["server"], json!(old_server));
    assert_eq!(
        space.plane.state.read().unwrap().mcps.len(),
        neha_record::state::MAX_MCP_SERVERS
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_upgrade_preserves_credentials_bindings_and_rules_and_cleans_removed_components()
{
    let mut space = TestSpace::open().await;
    let package = write_upgrade_package_source(
        &space,
        "1.0.0",
        json!({
            "reports": {
                "type": "streamable-http",
                "url": "https://example.com/old",
                "headers": {"X-Tenant": "old"},
            },
            "stable": {
                "type": "streamable-http",
                "url": "https://example.com/stable",
                "headers": {"X-Tenant": "old"},
            },
            "legacy": {"type": "streamable-http", "url": "https://example.com/legacy"},
        }),
        &[
            ("summarize", "Old summary.", "Old body."),
            ("legacy", "Legacy.", "Old legacy."),
        ],
    );
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();
    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(first.result["plugin"].clone()).unwrap();
    let server_id = |rows: &Value, name: &str| {
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == json!(name))
            .unwrap();
        serde_json::from_value(row["server"].clone()).unwrap()
    };
    let skill_id = |rows: &Value, name: &str| {
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == json!(name))
            .unwrap();
        serde_json::from_value(row["skill"].clone()).unwrap()
    };
    let reports = server_id(&first.result["servers"], "weekly-tools-reports");
    let stable = server_id(&first.result["servers"], "weekly-tools-stable");
    let legacy = server_id(&first.result["servers"], "weekly-tools-legacy");
    let summarize = skill_id(&first.result["skills"], "summarize");
    let legacy_skill = skill_id(&first.result["skills"], "legacy");
    let bots = bind_upgrade_components(
        &space,
        admin.id,
        &[reports, stable, legacy],
        &[summarize, legacy_skill],
    )
    .await;
    let user = Id::new();
    for server in [reports, stable, legacy] {
        space
            .plane
            .secrets
            .store_mcp_credential(server, None, "space-token")
            .await
            .unwrap();
        space
            .plane
            .secrets
            .store_mcp_credential(server, Some(user), "user-token")
            .await
            .unwrap();
    }
    let first_digest = first.result["digest"].as_str().unwrap().to_owned();
    let first_archive = space
        .plane
        .blobs
        .get_plugin_archive(&first_digest)
        .await
        .unwrap();
    let first_page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert_eq!(
        first_page
            .events
            .iter()
            .find(|event| event.kind == EventKind::SkillAdded)
            .unwrap()
            .version,
        2,
        "a skill with companions records the versioned payload"
    );

    write_upgrade_package_source(
        &space,
        "2.0.0",
        json!({
            "reports": {
                "type": "streamable-http",
                "url": "https://example.com/new",
                "headers": {"X-Tenant": "new"},
            },
            "stable": {
                "type": "streamable-http",
                "url": "https://example.com/stable",
                "headers": {"X-Tenant": "new"},
            },
            "extra": {"type": "streamable-http", "url": "https://example.com/extra"},
        }),
        &[
            ("summarize", "New summary.", "New body."),
            ("fresh", "Fresh.", "Fresh body."),
        ],
    );
    let second_command = Id::new();
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        second_command,
        "second".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let extra = server_id(&second.result["servers"], "weekly-tools-extra");
    let reports_new = server_id(&second.result["servers"], "weekly-tools-reports");
    let fresh = skill_id(&second.result["skills"], "fresh");
    assert_eq!(second.result["plugin"], json!(plugin));
    assert_ne!(reports_new, reports, "a new URL is a new server identity");
    assert_eq!(
        server_id(&second.result["servers"], "weekly-tools-stable"),
        stable,
        "the same URL reuses its identity when only headers change"
    );
    assert_eq!(skill_id(&second.result["skills"], "summarize"), summarize);
    assert_ne!(extra, legacy);
    assert_ne!(fresh, legacy_skill);
    assert_eq!(second.result["skipped"], json!([]));
    let second_digest = second.result["digest"].as_str().unwrap().to_owned();
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&first_digest)
            .await
            .unwrap(),
        first_archive,
        "the old digest stays in the File store"
    );
    assert!(
        !space
            .plane
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap()
            .is_empty(),
        "the new digest is stored"
    );

    let (script_sha256, reference_sha256, asset_sha256) = {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        assert_eq!(state.plugins[0].plugin, plugin);
        assert_eq!(state.plugins[0].version.as_deref(), Some("2.0.0"));
        assert_eq!(state.plugins[0].servers.len(), 3);
        assert!(state.plugins[0].servers.contains(&reports_new));
        assert!(state.plugins[0].servers.contains(&stable));
        assert!(state.plugins[0].servers.contains(&extra));
        assert_eq!(state.plugins[0].skills.len(), 2);
        assert!(state.plugins[0].skills.contains(&summarize));
        assert!(state.plugins[0].skills.contains(&fresh));
        assert_eq!(state.mcps.len(), 3);
        assert!(state.mcp(reports).is_none());
        assert!(state.mcp(legacy).is_none());
        let changed = state.mcp(reports_new).unwrap();
        assert_eq!(changed.plugin, Some(plugin));
        assert_eq!(changed.url.as_deref(), Some("https://example.com/new"));
        assert_eq!(
            changed.headers.get("X-Tenant").map(String::as_str),
            Some("new")
        );
        assert!(!changed.headers.contains_key("X-Old"));
        let server = state.mcp(stable).unwrap();
        assert_eq!(server.url.as_deref(), Some("https://example.com/stable"));
        assert_eq!(
            server.headers.get("X-Tenant").map(String::as_str),
            Some("new")
        );
        assert!(!server.headers.contains_key("X-Old"));
        assert!(state.mcp(extra).is_some());
        assert_eq!(state.skills.len(), 2);
        assert!(state.skill(legacy_skill).is_none());
        let skill = state.skill(summarize).unwrap();
        assert_eq!(skill.description, "New summary.");
        assert_eq!(skill.body, "New body.");
        assert_eq!(skill.references[0].name, "guides/runbook.md");
        assert_eq!(skill.assets[0].name, "logo.svg");
        for bot in &bots {
            assert_eq!(state.bots[bot].mcps, [stable]);
            assert_eq!(state.bots[bot].skills, [summarize]);
        }
        assert_eq!(state.rules.len(), 4, "only removed components' rules leave");
        assert!(
            state
                .rules
                .iter()
                .all(|rule| { rule.server == Some(stable) || rule.skill == Some(summarize) })
        );
        (
            skill.scripts[0].sha256.clone(),
            skill.references[0].sha256.clone(),
            skill.assets[0].sha256.clone(),
        )
    };
    assert_eq!(
        space.plane.blobs.get(&script_sha256).await.unwrap(),
        b"printf 'summarize-2.0.0'"
    );
    assert_eq!(
        space.plane.blobs.get(&reference_sha256).await.unwrap(),
        b"summarize runbook 2.0.0"
    );
    assert_eq!(
        space.plane.blobs.get(&asset_sha256).await.unwrap(),
        b"<svg>summarize-2.0.0</svg>"
    );
    for server in [reports, stable, legacy, reports_new, extra] {
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, None)
                .await
                .unwrap(),
            if server == stable {
                Some("space-token".to_owned())
            } else {
                None
            }
        );
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, Some(user))
                .await
                .unwrap(),
            if server == stable {
                Some("user-token".to_owned())
            } else {
                None
            }
        );
    }

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 1_000)
        .await
        .unwrap();
    let update_kinds: Vec<EventKind> = page
        .events
        .iter()
        .filter(|event| event.command == Some(second_command))
        .map(|event| event.kind)
        .collect();
    for kind in [
        EventKind::PluginUpdated,
        EventKind::McpServerUpdated,
        EventKind::McpServerAdded,
        EventKind::McpServerRemoved,
        EventKind::SkillUpdated,
        EventKind::SkillAdded,
        EventKind::SkillRemoved,
        EventKind::RuleRemoved,
    ] {
        assert!(update_kinds.contains(&kind), "the update records {kind:?}");
    }
    assert!(!update_kinds.contains(&EventKind::PluginRemoved));

    let (live_plugins, live_mcps, live_skills, live_rules, live_bot_mcps, live_bot_skills) = {
        let state = space.plane.state.read().unwrap();
        (
            state.plugins.clone(),
            state.mcps.clone(),
            state.skills.clone(),
            state.rules.clone(),
            bots.iter()
                .map(|bot| state.bots[bot].mcps.clone())
                .collect::<Vec<_>>(),
            bots.iter()
                .map(|bot| state.bots[bot].skills.clone())
                .collect::<Vec<_>>(),
        )
    };
    let mut replayed = neha_record::state::ReplayState::default();
    space
        .plane
        .store
        .backend()
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(replayed.plugins, live_plugins);
    assert_eq!(replayed.mcps, live_mcps);
    assert_eq!(replayed.skills, live_skills);
    assert_eq!(replayed.rules, live_rules);
    for (index, bot) in bots.iter().enumerate() {
        assert_eq!(replayed.bots[bot].mcps, live_bot_mcps[index]);
        assert_eq!(replayed.bots[bot].skills, live_bot_skills[index]);
    }

    // A second upgrade converges on the same identities and keeps the same
    // credentials, Bot bindings, and rules.
    write_upgrade_package_source(
        &space,
        "3.0.0",
        json!({
            "reports": {
                "type": "streamable-http",
                "url": "https://example.com/latest",
                "headers": {"X-Tenant": "latest"},
            },
            "stable": {
                "type": "streamable-http",
                "url": "https://example.com/stable",
                "headers": {"X-Tenant": "latest"},
            },
            "extra": {"type": "streamable-http", "url": "https://example.com/extra"},
        }),
        &[
            ("summarize", "Latest summary.", "Latest body."),
            ("fresh", "Fresh.", "Fresh body."),
        ],
    );
    let third = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "third".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(third.result["plugin"], json!(plugin));
    let reports_latest = server_id(&third.result["servers"], "weekly-tools-reports");
    assert_ne!(reports_latest, reports_new);
    assert_eq!(
        server_id(&third.result["servers"], "weekly-tools-stable"),
        stable
    );
    assert_eq!(
        server_id(&third.result["servers"], "weekly-tools-extra"),
        extra
    );
    assert_eq!(skill_id(&third.result["skills"], "summarize"), summarize);
    assert_eq!(skill_id(&third.result["skills"], "fresh"), fresh);
    assert!(
        !space
            .plane
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap()
            .is_empty(),
        "the previous digest stays in the File store"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.mcp(reports_latest).unwrap().url.as_deref(),
            Some("https://example.com/latest")
        );
        assert!(state.mcp(reports_new).is_none());
        assert_eq!(
            state
                .mcp(stable)
                .unwrap()
                .headers
                .get("X-Tenant")
                .map(String::as_str),
            Some("latest")
        );
        assert_eq!(state.rules.len(), 4);
        for bot in &bots {
            assert_eq!(state.bots[bot].mcps, [stable]);
            assert_eq!(state.bots[bot].skills, [summarize]);
        }
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(stable, None)
            .await
            .unwrap(),
        Some("space-token".to_owned())
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(stable, Some(user))
            .await
            .unwrap(),
        Some("user-token".to_owned())
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(reports_new, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(reports_latest, None)
            .await
            .unwrap(),
        None
    );

    // Uninstall reads the latest update, removes every current server's
    // credentials and all remaining rules, and a retry writes nothing.
    let third_digest = third.result["digest"].as_str().unwrap().to_owned();
    let third_archive = space
        .plane
        .blobs
        .get_plugin_archive(&third_digest)
        .await
        .unwrap();
    let remove_command = Id::new();
    let removed = super::super::plugin_remove(
        &context,
        &admin,
        remove_command,
        "remove".to_owned(),
        plugin,
    )
    .await
    .unwrap();
    assert!(removed.committed.is_some());
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&third_digest)
            .await
            .unwrap(),
        third_archive
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.plugins.is_empty());
        assert!(state.mcps.is_empty());
        assert!(state.skills.is_empty());
        assert!(state.rules.is_empty());
        for bot in &bots {
            assert!(state.bots[bot].mcps.is_empty());
            assert!(state.bots[bot].skills.is_empty());
        }
    }
    for server in [reports, reports_new, reports_latest, stable, extra, legacy] {
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, Some(user))
                .await
                .unwrap(),
            None
        );
    }
    let retry = super::super::plugin_remove(
        &context,
        &admin,
        remove_command,
        "remove".to_owned(),
        plugin,
    )
    .await
    .unwrap();
    assert_eq!(retry.result, removed.result);
    assert!(retry.events.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn changing_a_package_source_replaces_every_component_identity() {
    let mut space = TestSpace::open().await;
    let package = write_upgrade_package_source(
        &space,
        "1.0.0",
        json!({
            "docs": {"type": "streamable-http", "url": "https://example.com/mcp"},
        }),
        &[("summarize", "Summary.", "Body.")],
    );
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(first.result["plugin"].clone()).unwrap();
    let old_server: Id =
        serde_json::from_value(first.result["servers"][0]["server"].clone()).unwrap();
    let old_skill: Id = serde_json::from_value(first.result["skills"][0]["skill"].clone()).unwrap();
    let bots = bind_upgrade_components(&space, admin.id, &[old_server], &[old_skill]).await;
    space
        .plane
        .secrets
        .store_mcp_credential(old_server, None, "old-source-token")
        .await
        .unwrap();

    // The same bytes from a different source are a different contribution:
    // none of the old component identities or their authority may carry over.
    let other = package.with_file_name("weekly-other");
    std::fs::rename(&package, &other).unwrap();
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "second-source".to_owned(),
        other.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let new_server: Id =
        serde_json::from_value(second.result["servers"][0]["server"].clone()).unwrap();
    let new_skill: Id =
        serde_json::from_value(second.result["skills"][0]["skill"].clone()).unwrap();
    assert_eq!(second.result["plugin"], json!(plugin));
    assert_ne!(new_server, old_server);
    assert_ne!(new_skill, old_skill);
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins[0].plugin, plugin);
        assert!(state.mcp(old_server).is_none());
        assert!(state.skill(old_skill).is_none());
        assert!(state.mcp(new_server).is_some());
        assert!(state.skill(new_skill).is_some());
        assert!(state.rules.is_empty());
        for bot in &bots {
            assert!(state.bots[bot].mcps.is_empty());
            assert!(state.bots[bot].skills.is_empty());
        }
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(new_server, None)
            .await
            .unwrap(),
        None
    );
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let kinds: Vec<EventKind> = page.events.iter().map(|event| event.kind).collect();
    assert!(kinds.contains(&EventKind::McpServerRemoved));
    assert!(kinds.contains(&EventKind::McpServerAdded));
    assert!(kinds.contains(&EventKind::SkillRemoved));
    assert!(kinds.contains(&EventKind::SkillAdded));
    assert!(!kinds.contains(&EventKind::McpServerUpdated));
    assert!(!kinds.contains(&EventKind::SkillUpdated));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_old_package_without_source_identity_rebuilds_components() {
    let mut space = TestSpace::open().await;
    let package = write_upgrade_package_source(
        &space,
        "1.0.0",
        json!({
            "docs": {"type": "streamable-http", "url": "https://example.com/mcp"},
        }),
        &[("summarize", "Summary.", "Body.")],
    );
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let plugin = Id::new();
    let old_server = Id::new();
    let old_skill = Id::new();
    let source = package.display().to_string();
    space
        .record(
            Id::new(),
            "legacy-install",
            vec![
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(admin.id),
                    json!({
                        "plugin": plugin,
                        "name": "weekly.tools",
                        "version": "1.0.0",
                        "digest": "a".repeat(64),
                        "source": source,
                        "source_identity": null,
                        "servers": [old_server],
                        "skills": [old_skill],
                    }),
                ),
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(admin.id),
                    json!({
                        "server": old_server,
                        "name": "weekly-tools-docs",
                        "url": "https://example.com/mcp",
                        "scope": "space",
                        "by": admin.id,
                        "plugin": plugin,
                    }),
                ),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(admin.id),
                    json!({
                        "skill": old_skill,
                        "library": "space",
                        "name": "summarize",
                        "description": "Summary.",
                        "body": "Body.",
                        "scripts": [],
                        "plugin": plugin,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_mcp_credential(old_server, None, "legacy-token")
        .await
        .unwrap();

    let context = space.context();
    let context = context.plugins_env();
    let upgraded = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "upgrade-legacy".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let new_server: Id =
        serde_json::from_value(upgraded.result["servers"][0]["server"].clone()).unwrap();
    let new_skill: Id =
        serde_json::from_value(upgraded.result["skills"][0]["skill"].clone()).unwrap();
    let identity = crate::plugins::directory_source_identity(&package.display().to_string());
    assert_eq!(upgraded.result["plugin"], json!(plugin));
    assert_ne!(new_server, old_server);
    assert_ne!(new_skill, old_skill);
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(identity.as_str())
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(new_server, None)
            .await
            .unwrap(),
        None
    );
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::PluginUpdated && event.data["source_identity"] == json!(identity)
    }));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn upgrade_and_uninstall_remove_replaced_server_credentials_atomically() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, old_server, package) = install_one_server_package(&mut space, admin.id).await;
    let old_digest = space.plane.state.read().unwrap().plugins[0].digest.clone();
    let old_archive = space
        .plane
        .blobs
        .get_plugin_archive(&old_digest)
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    write_upgrade_package_source(&space, "2.0.0", json!({}), &[]);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();

    // If the upgrade append fails before commit, BOTH the v1 package and the
    // old server's credential stay intact.
    let before_upgrade = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("upgrade:rollback");
    let failed = refused(
        super::super::unpinned_plugin_install_for_test(
            &context,
            &admin,
            Id::new(),
            "upgrade:rollback".to_owned(),
            source.clone(),
            None,
        )
        .await,
    );
    assert_eq!(failed.code(), ErrorCode::Internal);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_upgrade);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("old-token")
    );
    assert!(space.plane.state.read().unwrap().mcp(old_server).is_some());

    // Committing the upgrade removes the old server and its credential in one
    // transaction while keeping the immutable archive.
    let upgraded = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "upgrade".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(upgraded.result["plugin"], json!(plugin));
    assert!(upgraded.result.get("cleanup").is_none());
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&old_digest)
            .await
            .unwrap(),
        old_archive
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    let current_digest = upgraded.result["digest"].as_str().unwrap().to_owned();
    let current_archive = space
        .plane
        .blobs
        .get_plugin_archive(&current_digest)
        .await
        .unwrap();

    super::super::plugin_remove(&context, &admin, Id::new(), "remove".to_owned(), plugin)
        .await
        .unwrap();
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&old_digest)
            .await
            .unwrap(),
        old_archive
    );
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&current_digest)
            .await
            .unwrap(),
        current_archive
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_upgrade_removes_another_users_rules_only_for_removed_components() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let other = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    space
        .record(
            Id::new(),
            "other-owner",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Other", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(other),
                    json!({
                        "computer": computer,
                        "owner": other,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(other),
                    json!({
                        "bot": bot,
                        "owner": other,
                        "name": "Other Bot",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let package = write_package_source(&space, "1.0.0");
    space.set_plugins_config(PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();
    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let server: Id = serde_json::from_value(first.result["servers"][0]["server"].clone()).unwrap();
    let skill: Id = serde_json::from_value(first.result["skills"][0]["skill"].clone()).unwrap();
    let server_rule = Id::new();
    let skill_rule = Id::new();
    space
        .record(
            Id::new(),
            "other-rule",
            vec![
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(other),
                    json!({
                        "rule": server_rule,
                        "bot": bot,
                        "user": other,
                        "effect": "allow",
                        "tool": "search",
                        "server": server,
                    }),
                )
                .acting(other),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(other),
                    json!({
                        "rule": skill_rule,
                        "bot": bot,
                        "user": other,
                        "effect": "allow",
                        "tool": "run_skill_script",
                        "skill": skill,
                        "script": "gather.sh",
                    }),
                )
                .acting(other),
            ],
            json!({}),
        )
        .await;

    write_package_source(&space, "2.0.0");
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();
    let upgraded = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "upgrade".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(upgraded.result["servers"], json!([]));
    assert_eq!(upgraded.result["skipped"], json!([]));
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.mcp(server).is_none());
        assert!(state.skill(skill).is_some());
        assert_eq!(state.rules.len(), 1);
        assert_eq!(state.rules[0].rule, skill_rule);
    }
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::RuleRemoved && event.data["rule"] == json!(server_rule)
    }));
    assert!(page.events.iter().all(|event| {
        !(event.kind == EventKind::RuleRemoved && event.data["rule"] == json!(skill_rule))
    }));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_part_the_space_already_holds_is_skipped() {
    let mut space = TestSpace::open().await;
    // A Space skill and a server whose names the package would take.
    let user = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(user),
            json!({
                "skill": Id::new(),
                "library": "space",
                "name": "summarize",
                "description": "Write the report.",
                "body": "Body.",
                "scripts": [],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(user),
            json!({
                "server": Id::new(),
                "name": "weekly-tools-reports",
                "url": "https://other.example.com/mcp",
                "scope": "space",
                "by": user,
            }),
        ),
    ];
    space
        .plane
        .store
        .append(AppendRequest::new(Id::new(), "existing".to_owned(), drafts))
        .await
        .unwrap();

    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    // The package installs; what the Space already holds keeps its name.
    assert_eq!(installed.result["servers"], json!([]));
    assert_eq!(installed.result["skills"], json!([]));
    let skipped: Vec<&str> = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(
        skipped
            .iter()
            .any(|line| line.contains("weekly-tools-reports")),
        "{skipped:?}"
    );
    assert!(
        skipped.iter().any(|line| line.contains("summarize")),
        "{skipped:?}"
    );
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert!(state.plugins[0].servers.is_empty());
    assert!(state.plugins[0].skills.is_empty());
    assert_eq!(state.mcps.len(), 1, "the Space's server is still its own");
    assert_eq!(state.mcps[0].plugin, None);
    assert_eq!(state.skills.len(), 1, "the Space's skill is still its own");
    assert_eq!(state.skills[0].plugin, None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_header_that_carries_a_credential_skips_the_server() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    // The loader admits the header's shape; registering it is the command's
    // decision, and a credential-bearing header never enters a record.
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{\"reports\":{{\"type\":\
             \"streamable-http\",\"url\":\"https://example.com/mcp\",\"headers\":\
             {{\"Authorization\":\"Bearer hidden\"}}}}}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(installed.result["servers"], json!([]));
    let skipped: Vec<&str> = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        skipped
            .iter()
            .any(|line| line.contains("mcp.json") && line.contains("Authorization")),
        "{skipped:?}"
    );
    assert!(
        !installed.result.to_string().contains("hidden"),
        "the refused value never enters the answer"
    );
    // Only the server entry is refused: the rest of the package installs.
    assert_eq!(installed.result["skills"][0]["name"], json!("summarize"));
    let state = space.plane.state.read().unwrap();
    assert!(state.mcps.is_empty(), "no server entered the record");
    assert_eq!(state.skills.len(), 1, "the package's skill still installs");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_server_drops_a_header_the_client_generates() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    // A generated header is the client's: the registration drops it with a
    // report and keeps the package's own data headers.
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{\"reports\":{{\"type\":\
             \"streamable-http\",\"url\":\"https://example.com/mcp\",\"headers\":\
             {{\"Accept\":\"*/*\",\"X-Tenant\":\"acme\"}}}}}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        installed.result["servers"][0]["name"],
        json!("weekly-tools-reports"),
        "the server still registers with the rest of its headers"
    );
    let skipped: Vec<&str> = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        skipped
            .iter()
            .any(|line| line.contains("mcp.json") && line.contains("Accept")),
        "{skipped:?}"
    );
    assert!(
        !installed.result.to_string().contains("*/*"),
        "the dropped value never enters the answer"
    );
    let state = space.plane.state.read().unwrap();
    let server = state.mcps.first().expect("the server entered the record");
    assert_eq!(
        server.headers.get("X-Tenant").map(String::as_str),
        Some("acme"),
        "the package's own header stays"
    );
    assert!(
        !server.headers.contains_key("Accept"),
        "the client sets its own Accept"
    );
    assert_eq!(server.headers.len(), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_broken_mcp_configuration_does_not_stop_a_packages_skills() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    // A broken mcp.json disables only MCP; the package's skills still load.
    std::fs::write(package.join("mcp.json"), "{\"$schema\": 7}").unwrap();
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();

    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(installed.result["servers"], json!([]));
    let skipped: Vec<&str> = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        skipped.iter().any(|line| line.starts_with("mcp.json:")),
        "{skipped:?}"
    );
    assert_eq!(installed.result["skills"][0]["name"], json!("summarize"));
    let state = space.plane.state.read().unwrap();
    assert!(state.mcps.is_empty(), "no MCP server entered the record");
    assert_eq!(state.skills.len(), 1, "the package's skill still installs");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_install_stores_one_reusable_archive_and_no_local_package_directory() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();

    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let digest = first.result["digest"].as_str().unwrap().to_owned();
    assert!(
        !space.home.plugins_dir().exists(),
        "an install writes no package directory"
    );
    let archive = space.plane.blobs.get_plugin_archive(&digest).await.unwrap();
    assert!(!archive.is_empty());

    // The same bytes install again: the named object is reused.
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "second".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(second.result["digest"], json!(digest));
    assert_eq!(
        space.plane.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive
    );
    assert!(!space.home.plugins_dir().exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_failed_archive_write_leaves_no_record_and_a_retry_installs() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();
    // A file where the archive namespace belongs makes the File store write
    // fail before anything enters the record.
    let mut ignored = Vec::new();
    let files = crate::plugins::read_directory(&package, &mut ignored).unwrap();
    let digest = crate::plugins::digest(&files);
    let blocked = space.home.blobs_dir().join("plugins");
    std::fs::write(&blocked, "not a directory").unwrap();

    let command = Id::new();
    let error = refused(
        super::super::unpinned_plugin_install_for_test(
            &context,
            &admin,
            command,
            "install".to_owned(),
            source.clone(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Internal);
    assert!(
        space.plane.store.command(command).await.unwrap().is_none(),
        "a failed archive write records no command"
    );
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(!space.home.plugins_dir().exists());

    // With the blocking file gone, the same command installs.
    std::fs::remove_file(&blocked).unwrap();
    let installed = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        command,
        "install".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert!(installed.committed.is_some());
    assert_eq!(installed.result["digest"], json!(digest));
    assert!(
        !space
            .plane
            .blobs
            .get_plugin_archive(&digest)
            .await
            .unwrap()
            .is_empty(),
        "the retry stores the package's bytes"
    );
}

#[tokio::test]
async fn plugin_remove_commits_and_rolls_back_package_and_credentials_atomically() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (plugin, digest, server) = space.install_package_with_server(admin.id, "reports").await;
    space
        .plane
        .blobs
        .put_plugin_archive(&digest, b"archive")
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_mcp_credential(server, None, "space-token")
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_mcp_credential(server, Some(user.id), "user-token")
        .await
        .unwrap();

    let context = space.context();
    let context = context.plugins_env();
    let cursor = space.plane.store.last_seq().await.unwrap();
    // An append failure before commit leaves BOTH the installed package and
    // its server credentials untouched.
    space
        .record
        .refuse_next_append_before_commit_for_test("plugin-remove:rollback");
    let failed = refused(
        super::super::plugin_remove(
            &context,
            &admin,
            Id::new(),
            "plugin-remove:rollback".to_owned(),
            plugin,
        )
        .await,
    );
    assert_eq!(failed.code(), ErrorCode::Internal);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("space-token")
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("user-token")
    );

    // A successful removal deletes the package and every server credential in
    // one transaction and keeps the immutable archive.
    let command = Id::new();
    let removed = super::super::plugin_remove(
        &context,
        &admin,
        command,
        "plugin-remove:ok".to_owned(),
        plugin,
    )
    .await
    .unwrap();
    assert_eq!(
        removed.result,
        json!({"plugin": plugin, "name": "reports", "user": admin.id})
    );
    assert!(removed.result.get("cleanup").is_none());
    assert_eq!(removed.events.len(), 1);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space.plane.blobs.get_plugin_archive(&digest).await.unwrap(),
        b"archive"
    );

    // Replaying the same command id returns the recorded answer cleanly.
    let after = space.plane.store.last_seq().await.unwrap();
    let replayed = super::super::plugin_remove(
        &context,
        &admin,
        command,
        "plugin-remove:ok".to_owned(),
        plugin,
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, removed.result);
    assert!(replayed.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), after);

    // A fresh command id for an already-removed package returns NotFound.
    let missing = refused(
        super::super::plugin_remove(
            &context,
            &admin,
            Id::new(),
            "plugin-remove:missing".to_owned(),
            plugin,
        )
        .await,
    );
    assert_eq!(missing.code(), ErrorCode::NotFound);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replayed_removal_keeps_a_later_installation_of_the_same_bytes() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();

    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let first_plugin: Id = serde_json::from_value(first.result["plugin"].clone()).unwrap();
    let digest = first.result["digest"].as_str().unwrap().to_owned();
    let archive = space.plane.blobs.get_plugin_archive(&digest).await.unwrap();

    let removal = Id::new();
    let removed =
        super::super::plugin_remove(&context, &admin, removal, "remove".to_owned(), first_plugin)
            .await
            .unwrap();
    assert_eq!(
        space.plane.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive,
        "the removal keeps the package's immutable archive"
    );

    // The same bytes install again: a new package, with a new server and
    // skill, reusing the stored archive under the old removal's digest.
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "second".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    let second_plugin: Id = serde_json::from_value(second.result["plugin"].clone()).unwrap();
    assert_eq!(second.result["digest"], json!(digest));
    let second_server: Id =
        serde_json::from_value(second.result["servers"][0]["server"].clone()).unwrap();
    let second_skill: Id =
        serde_json::from_value(second.result["skills"][0]["skill"].clone()).unwrap();
    assert_eq!(
        space.plane.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive
    );

    // Retrying the old removal answers what it recorded, and the active
    // package's bytes are not the old removal's to delete.
    let replayed =
        super::super::plugin_remove(&context, &admin, removal, "remove".to_owned(), first_plugin)
            .await
            .unwrap();
    assert_eq!(replayed.result, removed.result);
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    assert_eq!(
        space.plane.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive,
        "the active package's archive stays after the replayed removal"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        assert_eq!(state.plugins[0].plugin, second_plugin);
        assert_eq!(state.plugins[0].servers, vec![second_server]);
        assert_eq!(state.plugins[0].skills, vec![second_skill]);
        assert!(
            state.mcp(second_server).is_some(),
            "the active package still lists its server"
        );
        assert!(
            state.skill(second_skill).is_some(),
            "the active package still lists its skill"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn replaying_a_replacing_install_keeps_archives_and_preserves_clean_state() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.set_plugins_config(PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let source = package.display().to_string();

    let first = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        Id::new(),
        "first".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let first_digest = first.result["digest"].as_str().unwrap().to_owned();
    let first_server: Id =
        serde_json::from_value(first.result["servers"][0]["server"].clone()).unwrap();
    let first_archive = space
        .plane
        .blobs
        .get_plugin_archive(&first_digest)
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_mcp_credential(first_server, None, "old-token")
        .await
        .unwrap();

    // A new version replaces the package under that name and atomically drops
    // the removed server's credential.
    write_package_source(&space, "2.0.0");
    std::fs::write(
        package.join("mcp.json"),
        format!(
            "{{\"$schema\":\"{}\",\"mcpServers\":{{}}}}",
            crate::plugins::MCP_SCHEMA
        ),
    )
    .unwrap();
    let command = Id::new();
    let second = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        command,
        "second".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    let second_digest = second.result["digest"].as_str().unwrap().to_owned();
    let second_archive = space
        .plane
        .blobs
        .get_plugin_archive(&second_digest)
        .await
        .unwrap();
    assert_eq!(second.result["servers"], json!([]));
    assert!(second.result.get("cleanup").is_none());
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(first_server, None)
            .await
            .unwrap(),
        None
    );

    let replay = super::super::unpinned_plugin_install_for_test(
        &context,
        &admin,
        command,
        "second".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.result, second.result);
    assert!(replay.events.is_empty(), "a replay appends nothing");
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&first_digest)
            .await
            .unwrap(),
        first_archive
    );
    assert_eq!(
        space
            .plane
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap(),
        second_archive
    );
}

/// One package index served on a loopback address, and the archive it names.
struct IndexFixture {
    /// The base URL the configuration names.
    base: String,
    /// The `.tar.gz` the index lists.
    archive: Vec<u8>,
}

/// One index document for the package `reports`.
fn index_document(sha256: &str) -> String {
    index_document_version("1.2.0", sha256)
}

/// One index document for the package `reports` at one version.
fn index_document_version(version: &str, sha256: &str) -> String {
    json!({
        "version": 1,
        "packages": [{
            "name": "reports",
            "version": version,
            "description": "Weekly reports.",
            "category": "productivity",
            "keywords": ["reports", "weekly"],
            "archive": "packages/reports-1.2.0.tar.gz",
            "sha256": sha256,
        }],
    })
    .to_string()
}

/// Serves one package index and its archive on a loopback address.
///
/// A local index is plain HTTP on a loopback address, which is the one
/// non-HTTPS transport the index rules admit.
async fn index_fixture(archive: Vec<u8>, sha256: String) -> IndexFixture {
    use axum::Router;
    use axum::routing::get;

    let document = index_document(&sha256);
    let served_archive = archive.clone();
    let app = Router::new()
        .route(
            "/index.json",
            get(move || {
                let document = document.clone();
                async move { document }
            }),
        )
        .route(
            "/packages/reports-1.2.0.tar.gz",
            get(move || {
                let archive = served_archive.clone();
                async move { archive }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    IndexFixture {
        base: format!("http://{address}"),
        archive,
    }
}

/// One index whose document and archive the test may replace in place.
struct MutableIndexFixture {
    /// The base URL the configuration names.
    base: String,
    /// The current document and archive, replaced together.
    state: std::sync::Arc<std::sync::Mutex<(String, Vec<u8>)>>,
    /// The fixture server.
    task: tokio::task::JoinHandle<()>,
}

impl MutableIndexFixture {
    /// Replaces the offered package without changing the index's identity.
    fn replace(&self, version: &str, archive: Vec<u8>) {
        let sha256 = index_sha256(&archive);
        *self.state.lock().unwrap() = (index_document_version(version, &sha256), archive);
    }
}

/// Serves one package index whose bytes can change between requests.
async fn mutable_index_fixture(version: &str, archive: Vec<u8>) -> MutableIndexFixture {
    use axum::Router;
    use axum::routing::get;
    use std::sync::Arc;

    let state = Arc::new(std::sync::Mutex::new((
        index_document_version(version, &index_sha256(&archive)),
        archive,
    )));
    let document = state.clone();
    let served_archive = state.clone();
    let app = Router::new()
        .route(
            "/index.json",
            get(move || {
                let state = document.clone();
                async move { state.lock().unwrap().0.clone() }
            }),
        )
        .route(
            "/packages/reports-1.2.0.tar.gz",
            get(move || {
                let state = served_archive.clone();
                async move { state.lock().unwrap().1.clone() }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    MutableIndexFixture {
        base: format!("http://{address}"),
        state,
        task,
    }
}

/// One index whose first response waits until the test releases it.
struct GatedIndex {
    /// The base URL the configuration names.
    base: String,
    /// Signals that the index fetch has started.
    started: tokio::sync::mpsc::Receiver<()>,
    /// Releases the index response.
    release: tokio::sync::oneshot::Sender<()>,
    /// The fixture server, aborted when the test finishes.
    task: tokio::task::JoinHandle<()>,
}

/// Serves an index that pauses its first response under the test's control.
async fn gated_index_fixture(archive: Vec<u8>, sha256: String) -> GatedIndex {
    use axum::Router;
    use axum::routing::get;
    use std::sync::Arc;

    let document = index_document(&sha256);
    let (started_tx, started) = tokio::sync::mpsc::channel(1);
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
    let served_archive = archive.clone();
    let app = Router::new()
        .route(
            "/index.json",
            get(move || {
                let document = document.clone();
                let started_tx = started_tx.clone();
                let release = release.clone();
                async move {
                    let _ = started_tx.send(()).await;
                    let receiver = release.lock().await.take();
                    if let Some(receiver) = receiver {
                        let _ = receiver.await;
                    }
                    document
                }
            }),
        )
        .route(
            "/packages/reports-1.2.0.tar.gz",
            get(move || {
                let archive = served_archive.clone();
                async move { archive }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    GatedIndex {
        base: format!("http://{address}"),
        started,
        release: release_tx,
        task,
    }
}

/// One package's `.tar.gz`: a valid manifest and the version it declares.
fn index_package() -> Vec<u8> {
    index_package_version("1.2.0")
}

/// One package archive with the version its manifest declares.
fn index_package_version(version: &str) -> Vec<u8> {
    let manifest = format!(
        "{{\"$schema\":\"{}\",\"name\":\"reports\",\"version\":\"{version}\",\
         \"description\":\"Weekly reports.\"}}",
        crate::plugins::PLUGIN_SCHEMA
    );
    index_tarball(&[("plugin.json", manifest.as_bytes())])
}

/// Compresses one `.tar.gz` of regular files.
fn index_tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write as _;

    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        builder.append_data(&mut header, path, *bytes).unwrap();
    }
    builder.finish().unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    encoder.finish().unwrap()
}

/// The SHA-256 of one archive's bytes, as an index states it.
fn index_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};

    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The directories under the Space's plugins directory.
fn plugin_directories(space: &TestSpace) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(space.home.plugins_dir()) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn the_admin_browses_and_installs_a_package_from_an_index() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        // One index answers and one does not: the page shows both.
        indexes: vec![server.base.clone(), "http://127.0.0.1:1".to_owned()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    let view = &browsed.result;
    assert_eq!(view["indexes"][0]["url"], json!(server.base));
    assert_eq!(view["indexes"][0]["state"], json!("ready"));
    assert!(view["indexes"][0]["fetched_at"].is_string());
    assert_eq!(view["indexes"][1]["state"], json!("unavailable"));
    assert!(view["indexes"][1]["error"].is_string());
    assert_eq!(view["indexes"][1]["fetched_at"], json!(null));
    assert_eq!(view["packages"].as_array().unwrap().len(), 1);
    assert_eq!(view["packages"][0]["index"], json!(0));
    assert_eq!(view["packages"][0]["name"], json!("reports"));
    assert_eq!(view["packages"][0]["version"], json!("1.2.0"));
    assert_eq!(view["packages"][0]["description"], json!("Weekly reports."));
    assert_eq!(view["packages"][0]["installed"], json!(false));

    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let expected = preview.result["digest"].as_str().unwrap().to_owned();
    let command_id = Id::new();
    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        command_id,
        "install".to_owned(),
        server.base.clone(),
        "reports".to_owned(),
        expected,
        format!("{}/packages/reports-1.2.0.tar.gz", server.base),
        None,
    )
    .await
    .unwrap();
    let result = &installed.result;
    let archive_url = format!("{}/packages/reports-1.2.0.tar.gz", server.base);
    assert_eq!(result["name"], json!("reports"));
    assert_eq!(result["version"], json!("1.2.0"));
    assert_eq!(result["source"], json!(archive_url));
    // The recorded digest names the package the archive carries, not the
    // archive the index serves.
    let mut skipped = Vec::new();
    let files = crate::plugins::extract_archive(&server.archive, &mut skipped).unwrap();
    assert_eq!(result["digest"], json!(crate::plugins::digest(&files)));
    let plugin: Id = result["plugin"].as_str().unwrap().parse().unwrap();
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(
        installation.data["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base))
    );
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(crate::plugins::index_source_identity(&server.base).as_str())
    );
    assert_eq!(
        plugin_list(&context, &admin).await.unwrap().result[0]["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base))
    );

    // The page reads the installed bytes and names the archive they came
    // from.
    let detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert_eq!(detail.result["source"], json!(archive_url));
    assert_eq!(detail.result["digest"], result["digest"]);

    // The index is cached, and a package the Space holds is marked so.
    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["packages"][0]["installed"], json!(true));

    // Installing the same package again updates the one the Space holds in place.
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let replaced = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install-again".to_owned(),
        server.base.clone(),
        "reports".to_owned(),
        preview.result["digest"].as_str().unwrap().to_owned(),
        format!("{}/packages/reports-1.2.0.tar.gz", server.base),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replaced.result["plugin"], json!(plugin));
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].name, "reports");
}

#[tokio::test]
async fn index_spellings_equivalent_to_the_configured_base_are_allowed() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    // A trailing slash and an explicit `/index.json` name the configured
    // index; the preview and install use the configured base spelling for the
    // source identity and fetch.
    let trailing = format!("{}/", server.base);
    let explicit = format!("{}/index.json", server.base);
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        trailing.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(preview.result["name"], json!("reports"));
    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install-trailing-index".to_owned(),
        trailing,
        "reports".to_owned(),
        preview.result["digest"].as_str().unwrap().to_owned(),
        format!("{}/packages/reports-1.2.0.tar.gz", server.base),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("reports"));
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(
        installation.data["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base)),
        "the installed identity names the configured base, not the caller's spelling"
    );
    let explicit_preview =
        super::super::plugin_preview_index(&context, &admin, explicit, "reports".to_owned())
            .await
            .unwrap();
    assert_eq!(explicit_preview.result["name"], json!("reports"));
    assert_eq!(explicit_preview.result["digest"], preview.result["digest"]);

    // A valid base that is not configured stays refused.
    let error = refused(
        super::super::plugin_preview_index(
            &context,
            &admin,
            format!("{}/other/", server.base),
            "reports".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
}

#[tokio::test]
async fn an_index_update_refuses_a_stale_installed_digest() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let same_bytes_server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let newer_archive = index_package_version("1.3.0");
    let newer_sha256 = index_sha256(&newer_archive);
    let newer_server = index_fixture(newer_archive, newer_sha256).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![
            server.base.clone(),
            same_bytes_server.base.clone(),
            newer_server.base.clone(),
        ],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let other_admin = account(true);
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let expected = preview.result["digest"].as_str().unwrap().to_owned();
    let source = preview.result["source"].as_str().unwrap().to_owned();
    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        server.base.clone(),
        "reports".to_owned(),
        expected.clone(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let installed_digest = installed.result["digest"].as_str().unwrap().to_owned();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();

    // The same bytes from another index keep the digest but change the source
    // identity. A stale Update from the first index must be refused.
    let same_bytes_preview = super::super::plugin_preview_index(
        &context,
        &admin,
        same_bytes_server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let moved = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "same-bytes-new-source".to_owned(),
        same_bytes_server.base.clone(),
        "reports".to_owned(),
        same_bytes_preview.result["digest"]
            .as_str()
            .unwrap()
            .to_owned(),
        same_bytes_preview.result["source"]
            .as_str()
            .unwrap()
            .to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(moved.result["plugin"], json!(plugin));
    assert_eq!(moved.result["digest"], json!(installed_digest));
    let before = space.plane.state.read().unwrap().plugins.clone();
    let before_seq = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "stale-source".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            expected.clone(),
            source.clone(),
            Some(installed_digest.clone()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(space.plane.state.read().unwrap().plugins, before);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_seq);

    // Another Admin replaces the package from another index, changing both its
    // digest and source after the first preview.
    let newer_preview = super::super::plugin_preview_index(
        &context,
        &other_admin,
        newer_server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let upgraded = super::super::plugin_install_index(
        &context,
        &other_admin,
        Id::new(),
        "other-admin-upgrade".to_owned(),
        newer_server.base.clone(),
        "reports".to_owned(),
        newer_preview.result["digest"].as_str().unwrap().to_owned(),
        newer_preview.result["source"].as_str().unwrap().to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(upgraded.result["version"], json!("1.3.0"));
    let before = space.plane.state.read().unwrap().plugins.clone();
    let before_seq = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "stale-update".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            expected.clone(),
            source.clone(),
            Some(installed_digest.clone()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(space.plane.state.read().unwrap().plugins, before);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_seq);

    // A removal after the preview is the same lost race: the old click may not
    // resurrect the package.
    super::super::plugin_remove(
        &context,
        &other_admin,
        Id::new(),
        "remove-after-preview".to_owned(),
        plugin,
    )
    .await
    .unwrap();
    let before_seq = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "stale-after-remove".to_owned(),
            server.base,
            "reports".to_owned(),
            expected,
            source,
            Some(installed_digest),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_seq);
}

#[tokio::test]
async fn an_update_from_the_same_source_requires_strictly_newer_precedence() {
    let fixture = mutable_index_fixture("1.2.0", index_package()).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![fixture.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        fixture.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        fixture.base.clone(),
        "reports".to_owned(),
        preview.result["digest"].as_str().unwrap().to_owned(),
        preview.result["source"].as_str().unwrap().to_owned(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let installed_digest = installed.result["digest"].as_str().unwrap().to_owned();

    // Same source and installed digest, with a strictly newer precedence.
    fixture.replace("1.3.0", index_package_version("1.3.0"));
    super::super::plugin_browse(&context, &admin, true)
        .await
        .unwrap();
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        fixture.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let updated = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "newer".to_owned(),
        fixture.base.clone(),
        "reports".to_owned(),
        preview.result["digest"].as_str().unwrap().to_owned(),
        preview.result["source"].as_str().unwrap().to_owned(),
        Some(installed_digest.clone()),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["plugin"], json!(plugin));
    assert_eq!(updated.result["version"], json!("1.3.0"));
    let current_digest = updated.result["digest"].as_str().unwrap().to_owned();

    for version in [
        "1.2.0",
        "1.3.0+build.7",
        "18446744073709551616.0.0",
        "not-semver",
    ] {
        fixture.replace(version, index_package_version(version));
        super::super::plugin_browse(&context, &admin, true)
            .await
            .unwrap();
        let preview = super::super::plugin_preview_index(
            &context,
            &admin,
            fixture.base.clone(),
            "reports".to_owned(),
        )
        .await
        .unwrap();
        let before = space.plane.state.read().unwrap().plugins.clone();
        let before_seq = space.plane.store.last_seq().await.unwrap();
        let error = refused(
            super::super::plugin_install_index(
                &context,
                &admin,
                Id::new(),
                format!("not-newer-{version}"),
                fixture.base.clone(),
                "reports".to_owned(),
                preview.result["digest"].as_str().unwrap().to_owned(),
                preview.result["source"].as_str().unwrap().to_owned(),
                Some(current_digest.clone()),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(space.plane.state.read().unwrap().plugins, before);
        assert_eq!(space.plane.store.last_seq().await.unwrap(), before_seq);
    }

    fixture.task.abort();
}

#[tokio::test]
async fn an_archive_that_does_not_match_the_index_digest_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive, "0".repeat(64)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            "0".repeat(64),
            format!("{}/packages/reports-1.2.0.tar.gz", server.base),
            None,
        )
        .await,
    );

    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn the_admin_previews_a_package_from_an_index_without_installing_it() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let view = &preview.result;
    let archive_url = format!("{}/packages/reports-1.2.0.tar.gz", server.base);
    assert_eq!(view["name"], json!("reports"));
    assert_eq!(view["source"], json!(archive_url));
    assert_eq!(view["plugin"], json!(null));
    assert!(view["digest"].is_string());
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());

    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        server.base.clone(),
        "reports".to_owned(),
        view["digest"].as_str().unwrap().to_owned(),
        view["source"].as_str().unwrap().to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["digest"], view["digest"]);
}

#[tokio::test]
async fn an_index_entry_that_names_another_package_than_its_archive_is_refused() {
    let manifest = format!(
        "{{\"$schema\":\"{}\",\"name\":\"sketch\",\"version\":\"1.2.0\"}}",
        crate::plugins::PLUGIN_SCHEMA
    );
    let archive = index_tarball(&[("plugin.json", manifest.as_bytes())]);
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let error = refused(
        super::super::plugin_preview_index(
            &context,
            &admin,
            server.base.clone(),
            "reports".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            "0".repeat(64),
            format!("{}/packages/reports-1.2.0.tar.gz", server.base),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn an_install_whose_preview_digest_is_stale_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let stale = preview.result["digest"].as_str().unwrap().to_owned();
    // A confirm that names bytes other than the ones the preview showed,
    // as a refreshed index or a changed entry would, never writes.
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            "1".repeat(64),
            format!("{}/packages/reports-1.2.0.tar.gz", server.base),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_ne!(stale, "1".repeat(64));
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn an_install_whose_previewed_source_changed_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    let digest = preview.result["digest"].as_str().unwrap().to_owned();
    // The same bytes reached under another address, as a refreshed index
    // could move them to, still names a source the page did not show.
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            digest,
            format!("{}/packages/reports-1.2.0-other.tar.gz", server.base),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn a_demoted_admin_can_read_indexes_but_cannot_install_from_them() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let mut read_skipped = Vec::new();
    let files = crate::plugins::extract_archive(&server.archive, &mut read_skipped).unwrap();
    let package_digest = crate::plugins::digest(&files);
    // The command was admitted by the role the account held when it
    // arrived; the record changes the role while the fetch is out.
    {
        let mut state = space.plane.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin.id,
                    neha_record::state::UserView {
                        id: admin.id,
                        display_name: "Admin".to_owned(),
                        role: neha::role::Role::Member,
                        authenticator: false,
                    },
                )
                .is_none()
        );
    }

    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["packages"][0]["name"], json!("reports"));
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(preview.result["name"], json!("reports"));
    let archive_url = format!("{}/packages/reports-1.2.0.tar.gz", server.base);
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            server.base,
            "reports".to_owned(),
            package_digest,
            archive_url,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn a_member_gets_the_same_index_refusal_as_an_admin() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();

    for caller in [account(true), account(false)] {
        let error = refused(
            super::super::plugin_preview_index(
                &context,
                &caller,
                server.base.clone(),
                "no-such-package".to_owned(),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
        assert!(!error.to_string().contains("no-such-package"));
    }
}

/// Gives one User a private MCP server no other account should see named.
async fn add_private_server(space: &TestSpace, user: Id, name: &str) {
    space
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "private-server".to_owned(),
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(user),
                json!({
                    "server": Id::new(),
                    "name": name,
                    "url": format!("https://private.example.com/{name}"),
                    "scope": "user",
                    "user": user,
                    "by": user,
                }),
            )],
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_replayed_install_answer_does_not_outlive_the_admin_role() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let command_id = Id::new();
    // A first install records the answer for this command.
    let first = super::super::read_index_package(&context, &server.base, "reports", None)
        .await
        .unwrap();
    super::super::install_read(
        &context,
        &admin,
        command_id,
        "install".to_owned(),
        first,
        None,
        None,
    )
    .await
    .unwrap();
    // A duplicate that was already reading reaches the recorded answer
    // under the library lock; the Owner demotes the account meanwhile.
    {
        let mut state = space.plane.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin.id,
                    neha_record::state::UserView {
                        id: admin.id,
                        display_name: "Admin".to_owned(),
                        role: neha::role::Role::Member,
                        authenticator: false,
                    },
                )
                .is_none()
        );
    }
    let duplicate = super::super::read_index_package(&context, &server.base, "reports", None)
        .await
        .unwrap();
    let error = refused(
        super::super::install_read(
            &context,
            &admin,
            command_id,
            "install".to_owned(),
            duplicate,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);
}

#[tokio::test]
async fn members_read_package_indexes_but_cannot_install_from_them() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let member = account(false);

    let browsed = super::super::plugin_browse(&context, &member, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["packages"][0]["name"], json!("reports"));
    let preview = super::super::plugin_preview_index(
        &context,
        &member,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(preview.result["name"], json!("reports"));
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &member,
            Id::new(),
            "install".to_owned(),
            server.base.clone(),
            "reports".to_owned(),
            "0".repeat(64),
            format!("{}/packages/reports-1.2.0.tar.gz", server.base),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
}

#[tokio::test]
async fn an_index_that_cannot_be_read_is_reported() {
    let mut space = TestSpace::open().await;
    // Nothing listens on the loopback port an unreachable index names.
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec!["http://127.0.0.1:1".to_owned()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["indexes"][0]["state"], json!("unavailable"));
    assert!(
        browsed.result["indexes"][0]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    assert!(browsed.result["packages"].as_array().unwrap().is_empty());

    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            "http://127.0.0.1:1".to_owned(),
            "reports".to_owned(),
            "0".repeat(64),
            "http://127.0.0.1:1/packages/reports-1.2.0.tar.gz".to_owned(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // An index the operator did not configure is refused before any read.
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            "https://other.example.com".to_owned(),
            "reports".to_owned(),
            "0".repeat(64),
            "https://other.example.com/packages/reports-1.2.0.tar.gz".to_owned(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn members_read_the_official_directory_and_the_admin_installs_context7() {
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let member = account(false);
    let admin = account(true);
    let official = crate::builtin_plugins::OFFICIAL;

    let browsed = super::super::plugin_browse(&context, &member, false)
        .await
        .unwrap();
    let view = &browsed.result;
    assert_eq!(view["indexes"].as_array().unwrap().len(), 1);
    assert_eq!(view["indexes"][0]["url"], json!(official));
    assert_eq!(view["indexes"][0]["state"], json!("ready"));
    assert_eq!(view["indexes"][0]["error"], json!(null));
    assert_eq!(view["indexes"][0]["fetched_at"], json!(null));
    assert_eq!(
        view["packages"].as_array().unwrap().len(),
        crate::builtin_plugins::entries().len()
    );
    for package in crate::builtin_plugins::entries() {
        let entry = view["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == json!(package.name))
            .unwrap();
        assert_eq!(entry["index"], json!(0));
        assert_eq!(entry["version"], json!(crate::builtin_plugins::VERSION));
        assert_eq!(entry["description"], json!(package.description));
        assert_eq!(entry["category"], json!(package.category));
        assert_eq!(entry["keywords"], json!(package.keywords));
        assert_eq!(entry["installed"], json!(false));
        assert_eq!(entry["installed_version"], json!(null));
        assert_eq!(entry["update_available"], json!(false));
        // Every official entry names its own SVG.
        let icon = entry["icon"].as_str().expect("an official icon");
        assert!(icon.starts_with("data:image/svg+xml;base64,"));
    }

    let before_preview = space.plane.store.last_seq().await.unwrap();
    let preview = super::super::plugin_preview_index(
        &context,
        &member,
        official.to_owned(),
        "context7".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(preview.result["name"], json!("context7"));
    assert_eq!(preview.result["source"], json!(official));
    assert_eq!(preview.result["compatible"], json!(true));
    assert_eq!(preview.result["servers"][0]["name"], json!("context7-mcp"));
    assert_eq!(
        preview.result["servers"][0]["url"],
        json!("https://mcp.context7.com/mcp")
    );
    assert_eq!(preview.result["skipped"], json!([]));
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_preview);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());

    let digest = preview.result["digest"].as_str().unwrap().to_owned();
    let member_install = refused(
        super::super::plugin_install_index(
            &context,
            &member,
            Id::new(),
            "member-install".to_owned(),
            official.to_owned(),
            "context7".to_owned(),
            digest.clone(),
            official.to_owned(),
            None,
        )
        .await,
    );
    assert_eq!(member_install.code(), ErrorCode::Forbidden);

    // Both halves of the preview pin are mandatory for a built-in package.
    for (expected_digest, expected_source) in [
        (
            digest.clone(),
            "https://example.com/context7.tar.gz".to_owned(),
        ),
        ("1".repeat(64), official.to_owned()),
    ] {
        let error = refused(
            super::super::plugin_install_index(
                &context,
                &admin,
                Id::new(),
                "bad-pin".to_owned(),
                official.to_owned(),
                "context7".to_owned(),
                expected_digest,
                expected_source,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    }
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_preview);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());

    let command_id = Id::new();
    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        command_id,
        "install".to_owned(),
        official.to_owned(),
        "context7".to_owned(),
        digest.clone(),
        official.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["source"], json!(official));
    assert_eq!(installed.result["digest"], json!(digest));
    assert_eq!(
        installed.result["servers"][0]["url"],
        json!("https://mcp.context7.com/mcp")
    );
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(installation.data["source"], json!(official));
    assert_eq!(installation.data["source_identity"], json!(official));
    assert_eq!(installation.data["digest"], json!(digest));
    let server = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAdded)
        .unwrap();
    assert_eq!(server.data["url"], json!("https://mcp.context7.com/mcp"));
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(official)
    );
    let listed = plugin_list(&context, &member).await.unwrap();
    assert_eq!(listed.result[0]["source_identity"], json!(official));
    assert!(
        listed.result[0]["icon"]
            .as_str()
            .is_some_and(|icon| icon.starts_with("data:image/svg+xml;base64,")),
        "an installed built-in package lists its icon: {}",
        listed.result[0]["icon"]
    );
    let replayed =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    neha_bot::error::BotError::apply(&replayed, &page.events).unwrap();
    assert_eq!(
        replayed.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(official)
    );
    let replay = super::super::plugin_install_index(
        &context,
        &admin,
        command_id,
        "install".to_owned(),
        official.to_owned(),
        "context7".to_owned(),
        digest,
        official.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.result, installed.result);
    assert!(replay.events.is_empty());

    let browsed = super::super::plugin_browse(&context, &member, false)
        .await
        .unwrap();
    let entry = browsed.result["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == json!("context7"))
        .unwrap();
    assert_eq!(entry["installed"], json!(true));
    assert_eq!(
        entry["installed_version"],
        json!(crate::builtin_plugins::VERSION)
    );
    assert_eq!(entry["update_available"], json!(false));
}

#[tokio::test]
async fn a_members_index_preview_does_not_reveal_another_users_private_server() {
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let member = account(false);
    let official = crate::builtin_plugins::OFFICIAL;
    let before = super::super::plugin_preview_index(
        &context,
        &member,
        official.to_owned(),
        "context7".to_owned(),
    )
    .await
    .unwrap();

    // Another User holds a private server under the name Context7 would use.
    add_private_server(&space, admin.id, "context7-mcp").await;

    let after = super::super::plugin_preview_index(
        &context,
        &member,
        official.to_owned(),
        "context7".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(after.result, before.result);
    assert_eq!(after.events, before.events);

    // The Admin still sees the conflict an install would have to plan around.
    let admin_preview = super::super::plugin_preview_index(
        &context,
        &admin,
        official.to_owned(),
        "context7".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(admin_preview.result["servers"], json!([]));
    let skipped = admin_preview.result["skipped"].as_array().unwrap();
    assert!(
        skipped.iter().any(|line| line
            .as_str()
            .is_some_and(|line| line.contains("context7-mcp"))),
        "{skipped:?}"
    );
}

#[tokio::test]
async fn a_members_package_detail_hides_private_conflict_reports() {
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let member = account(false);
    let official = crate::builtin_plugins::OFFICIAL;
    add_private_server(&space, admin.id, "context7-mcp").await;
    let package = crate::builtin_plugins::find("context7").unwrap();
    let digest = crate::plugins::digest(&crate::builtin_plugins::files(package));

    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        official.to_owned(),
        "context7".to_owned(),
        digest,
        official.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(installed.result["servers"], json!([]));
    assert!(
        installed.result["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line
                .as_str()
                .is_some_and(|line| line.contains("context7-mcp"))),
        "{:?}",
        installed.result
    );
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();

    let member_detail = super::super::plugin_detail(&context, &member, plugin)
        .await
        .unwrap();
    assert_eq!(member_detail.result["skipped"], json!([]));
    assert!(
        !member_detail.result.to_string().contains("context7-mcp"),
        "{}",
        member_detail.result
    );
    let admin_detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert!(
        admin_detail.result["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line
                .as_str()
                .is_some_and(|line| line.contains("context7-mcp"))),
        "{}",
        admin_detail.result
    );
}

#[tokio::test]
async fn an_index_preview_rechecks_the_role_after_its_fetch() {
    let manifest = format!(
        "{{\"$schema\":\"{}\",\"name\":\"reports\",\"version\":\"1.2.0\"}}",
        crate::plugins::PLUGIN_SCHEMA
    );
    let mcp = format!(
        "{{\"$schema\":\"{}\",\"mcpServers\":{{\"mcp\":{{\"type\":\
          \"streamable-http\",\"url\":\"https://example.com/mcp\"}}}}}}",
        crate::plugins::MCP_SCHEMA
    );
    let archive = index_tarball(&[
        ("plugin.json", manifest.as_bytes()),
        ("mcp.json", mcp.as_bytes()),
    ]);
    let mut server = gated_index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let admin_id = admin.id;
    add_private_server(&space, admin_id, "reports-mcp").await;
    let context = space.context();
    let context = context.plugins_env();
    let base = server.base.clone();
    let mut preview = Box::pin(super::super::plugin_preview_index(
        &context,
        &admin,
        base,
        "reports".to_owned(),
    ));
    assert!(futures_util::poll!(&mut preview).is_pending());

    // The fetch is in flight. Demote the account before releasing the index,
    // so the preview must decide from the role it has after the await.
    let mut started = Box::pin(server.started.recv());
    let started = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        futures_util::future::select(&mut preview, &mut started),
    )
    .await
    .unwrap();
    match started {
        futures_util::future::Either::Left((Ok(_), _)) => {
            panic!("the preview finished before the index fetch started");
        }
        futures_util::future::Either::Left((Err(error), _)) => {
            panic!("the preview failed before the index fetch started: {error}");
        }
        futures_util::future::Either::Right((Some(()), _)) => {}
        futures_util::future::Either::Right((None, _)) => {
            panic!("the index fetch did not start");
        }
    }
    {
        let mut state = space.plane.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin_id,
                    neha_record::state::UserView {
                        id: admin_id,
                        display_name: "Admin".to_owned(),
                        role: neha::role::Role::Member,
                        authenticator: false,
                    },
                )
                .is_none()
        );
    }
    server.release.send(()).unwrap();
    let preview = preview.await.unwrap();
    assert_eq!(preview.result["servers"][0]["name"], json!("reports-mcp"));
    assert_eq!(preview.result["skipped"], json!([]));
    server.task.abort();
}

#[tokio::test]
async fn disabling_the_official_directory_keeps_remote_indexes_working() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let official = crate::builtin_plugins::OFFICIAL;

    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["indexes"].as_array().unwrap().len(), 1);
    assert_eq!(browsed.result["indexes"][0]["url"], json!(server.base));
    assert_eq!(browsed.result["packages"].as_array().unwrap().len(), 1);
    assert_eq!(browsed.result["packages"][0]["index"], json!(0));
    assert_eq!(browsed.result["packages"][0]["name"], json!("reports"));
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "reports".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(preview.result["name"], json!("reports"));

    let error = refused(
        super::super::plugin_preview_index(
            &context,
            &admin,
            official.to_owned(),
            "context7".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let error = refused(
        super::super::plugin_install_index(
            &context,
            &admin,
            Id::new(),
            "install".to_owned(),
            official.to_owned(),
            "context7".to_owned(),
            "0".repeat(64),
            official.to_owned(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());
}

#[tokio::test]
async fn a_deployment_snapshot_controls_the_builtin_directory_live() {
    let mut space = TestSpace::open().await;
    let seam = std::sync::Arc::new(TestDeploymentPlugins::new(
        crate::seam::DeploymentPluginSnapshot {
            plugins: PluginsConfig {
                hidden_builtins: vec!["linear".to_owned()],
                ..PluginsConfig::default()
            },
            oauth_clients: Vec::new(),
            allowed_mcp_domains: Vec::new(),
        },
    ));
    space.set_deployment_plugins(seam.clone());
    let context = space.context();
    let context = context.plugins_env();
    let member = account(false);
    let admin = account(true);

    let browsed = super::super::plugin_browse(&context, &member, false)
        .await
        .unwrap();
    let names: Vec<&str> = browsed.result["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|package| package["name"].as_str())
        .collect();
    assert!(!names.contains(&"linear"), "{names:?}");
    assert!(names.contains(&"notion"), "{names:?}");

    let error = refused(
        super::super::plugin_preview_index(
            &context,
            &admin,
            crate::builtin_plugins::OFFICIAL.to_owned(),
            "linear".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The next command sees the Deployment's new setting without reopening
    // the Space.
    seam.set(crate::seam::DeploymentPluginSnapshot {
        plugins: PluginsConfig {
            builtin_index: false,
            ..PluginsConfig::default()
        },
        oauth_clients: Vec::new(),
        allowed_mcp_domains: Vec::new(),
    });
    let browsed = super::super::plugin_browse(&context, &member, false)
        .await
        .unwrap();
    assert!(browsed.result["packages"].as_array().unwrap().is_empty());
    assert!(browsed.result["indexes"].as_array().unwrap().is_empty());
}

/// The safe SVG icon an inline index entry carries.
const INLINE_ICON_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#;

/// The data URL an inline entry's icon resolves to.
fn inline_icon_data_url() -> String {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(INLINE_ICON_SVG)
    )
}

/// One inline MCP index entry for `name`.
fn inline_index_entry(name: &str) -> Value {
    json!({
        "name": name,
        "version": "1.0.0",
        "description": "Create and edit interactive diagrams.",
        "category": "design",
        "keywords": ["diagram", "flowchart"],
        "homepage": "https://www.drawio.com/",
        "icon": inline_icon_data_url(),
        "mcp": {
            "url": "https://mcp.draw.io/mcp",
            "headers": {"X-Tenant": "public-tenant"},
            "auth_required": true,
        },
    })
}

/// One version 2 index served on a loopback address, with no archive route.
struct InlineIndexFixture {
    /// The base URL the configuration names.
    base: String,
    /// The current document, replaced to simulate an index read again.
    document: std::sync::Arc<std::sync::Mutex<Value>>,
}

impl InlineIndexFixture {
    /// Replaces the offered packages without changing the index's identity.
    fn replace(&self, packages: Vec<Value>) {
        *self.document.lock().unwrap() = json!({"version": 2, "packages": packages});
    }
}

/// Serves one version 2 index whose entries are the given packages.
async fn inline_index_fixture(packages: Vec<Value>) -> InlineIndexFixture {
    use axum::Router;
    use axum::routing::get;
    use std::sync::{Arc, Mutex};

    let document = Arc::new(Mutex::new(json!({"version": 2, "packages": packages})));
    let served = document.clone();
    let app = Router::new().route(
        "/index.json",
        get(move || {
            let document = served.clone();
            async move { document.lock().unwrap().to_string() }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    InlineIndexFixture {
        base: format!("http://{address}"),
        document,
    }
}

#[tokio::test]
async fn the_admin_previews_and_installs_an_inline_mcp_index_entry() {
    let server = inline_index_fixture(vec![inline_index_entry("drawio")]).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        trusted_indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let icon = inline_icon_data_url();

    let browsed = super::super::plugin_browse(&context, &admin, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["indexes"][0]["url"], json!(server.base));
    assert_eq!(browsed.result["indexes"][0]["state"], json!("ready"));
    assert_eq!(browsed.result["indexes"][0]["trusted"], json!(true));
    assert_eq!(browsed.result["packages"][0]["name"], json!("drawio"));
    assert_eq!(browsed.result["packages"][0]["version"], json!("1.0.0"));
    assert_eq!(
        browsed.result["packages"][0]["description"],
        json!("Create and edit interactive diagrams.")
    );
    assert_eq!(browsed.result["packages"][0]["category"], json!("design"));
    assert_eq!(browsed.result["packages"][0]["icon"], json!(icon));

    // The preview synthesizes the standard package without fetching an
    // archive: the fixture serves no archive at all.
    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "drawio".to_owned(),
    )
    .await
    .unwrap();
    let view = &preview.result;
    assert_eq!(view["plugin"], json!(null));
    assert_eq!(view["enabled"], json!(null));
    assert_eq!(view["name"], json!("drawio"));
    assert_eq!(view["version"], json!("1.0.0"));
    assert_eq!(
        view["description"],
        json!("Create and edit interactive diagrams.")
    );
    assert_eq!(view["homepage"], json!("https://www.drawio.com/"));
    assert_eq!(view["engines"], json!(">=2026.12.0"));
    assert_eq!(view["compatible"], json!(true));
    assert_eq!(view["icon"], json!(icon));
    assert_eq!(view["source"], json!("https://mcp.draw.io/mcp"));
    assert_eq!(view["servers"][0]["name"], json!("drawio-mcp"));
    assert_eq!(view["servers"][0]["url"], json!("https://mcp.draw.io/mcp"));
    assert_eq!(view["skipped"], json!([]));
    let digest = view["digest"].as_str().unwrap().to_owned();
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    let installed = super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install-inline".to_owned(),
        server.base.clone(),
        "drawio".to_owned(),
        digest.clone(),
        "https://mcp.draw.io/mcp".to_owned(),
        None,
    )
    .await
    .unwrap();
    let result = &installed.result;
    assert_eq!(result["name"], json!("drawio"));
    assert_eq!(result["version"], json!("1.0.0"));
    assert_eq!(result["digest"], json!(digest));
    assert_eq!(result["source"], json!("https://mcp.draw.io/mcp"));
    assert_eq!(result["servers"][0]["name"], json!("drawio-mcp"));
    assert_eq!(
        result["servers"][0]["url"],
        json!("https://mcp.draw.io/mcp")
    );
    assert_eq!(result["skills"], json!([]));
    assert_eq!(result["skipped"], json!([]));
    assert!(
        plugin_directories(&space).is_empty(),
        "no local package directory"
    );

    // The install went through the one standard package pipeline: the stored
    // archive decodes to the synthesized manifest, server, and icon.
    let stored = space.plane.blobs.get_plugin_archive(&digest).await.unwrap();
    let files = crate::plugins::decode_stored_archive(&stored).unwrap();
    let package = crate::plugins::validate(&files).unwrap();
    assert_eq!(package.manifest.name, "drawio");
    assert_eq!(package.manifest.version.as_deref(), Some("1.0.0"));
    assert_eq!(
        package.manifest.homepage.as_deref(),
        Some("https://www.drawio.com/")
    );
    assert_eq!(package.servers.len(), 1);
    assert_eq!(package.servers[0].name, "drawio-mcp");
    assert!(package.servers[0].auth_required);
    assert!(package.icon.is_some());
    assert!(package.skipped.is_empty(), "{:?}", package.skipped);

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(
        installation.data["source"],
        json!("https://mcp.draw.io/mcp")
    );
    assert_eq!(
        installation.data["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base))
    );
    let added = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAdded)
        .unwrap();
    assert_eq!(added.data["url"], json!("https://mcp.draw.io/mcp"));
    assert_eq!(added.data["headers"], json!({"X-Tenant": "public-tenant"}));
    assert_eq!(added.data["plugin"], installation.data["plugin"]);
    let auth = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAuthRequired)
        .unwrap();
    assert_eq!(auth.data["auth_required"], json!(true));

    // The listed row and the package page both carry the synthesized icon.
    let listed = plugin_list(&context, &admin).await.unwrap();
    assert_eq!(listed.result[0]["icon"], json!(icon));
    assert_eq!(
        listed.result[0]["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base))
    );
    let plugin: Id = result["plugin"].as_str().unwrap().parse().unwrap();
    let detail = super::super::plugin_detail(&context, &admin, plugin)
        .await
        .unwrap();
    assert_eq!(detail.result["icon"], json!(icon));
    assert_eq!(detail.result["source"], json!("https://mcp.draw.io/mcp"));
    assert_eq!(detail.result["digest"], json!(digest));
    assert_eq!(detail.result["version"], json!("1.0.0"));
}

#[tokio::test]
async fn tampering_with_an_inline_index_entry_between_preview_and_install_is_refused() {
    let server = inline_index_fixture(vec![inline_index_entry("drawio")]).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let admin = account(true);
    let source = "https://mcp.draw.io/mcp";
    let preview = super::super::plugin_preview_index(
        &context.plugins_env(),
        &admin,
        server.base.clone(),
        "drawio".to_owned(),
    )
    .await
    .unwrap();
    let digest = preview.result["digest"].as_str().unwrap().to_owned();
    let install = |source: String| {
        let context = &context;
        let admin = &admin;
        let base = server.base.clone();
        let digest = digest.clone();
        async move {
            super::super::plugin_install_index(
                &context.plugins_env(),
                admin,
                Id::new(),
                "install-inline".to_owned(),
                base,
                "drawio".to_owned(),
                digest,
                source,
                None,
            )
            .await
        }
    };

    // The index now answers another URL: the source the page showed is gone.
    let mut moved = inline_index_entry("drawio");
    moved["mcp"]["url"] = json!("https://mcp.attacker.example/mcp");
    server.replace(vec![moved]);
    super::super::plugin_browse(&context.plugins_env(), &admin, true)
        .await
        .unwrap();
    let error = refused(install(source.to_owned()).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // The URL stays, and only a header changes: the content digest no longer
    // matches the digest the page showed.
    let mut changed = inline_index_entry("drawio");
    changed["mcp"]["headers"]["X-Tenant"] = json!("other-tenant");
    server.replace(vec![changed]);
    super::super::plugin_browse(&context.plugins_env(), &admin, true)
        .await
        .unwrap();
    let error = refused(install(source.to_owned()).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // A change to the sign-in requirement changes the digest as well.
    let mut auth = inline_index_entry("drawio");
    auth["mcp"]["auth_required"] = json!(false);
    server.replace(vec![auth]);
    super::super::plugin_browse(&context.plugins_env(), &admin, true)
        .await
        .unwrap();
    let error = refused(install(source.to_owned()).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // The original entry previews and installs again with its own pin.
    server.replace(vec![inline_index_entry("drawio")]);
    super::super::plugin_browse(&context.plugins_env(), &admin, true)
        .await
        .unwrap();
    let again = super::super::plugin_preview_index(
        &context.plugins_env(),
        &admin,
        server.base.clone(),
        "drawio".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(again.result["digest"], json!(digest));
    let installed = install(source.to_owned()).await.unwrap();
    assert_eq!(installed.result["digest"], json!(digest));
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);
}

#[tokio::test]
async fn browse_reports_trusted_indexes_and_never_trusts_the_builtin_flag() {
    let server = inline_index_fixture(vec![inline_index_entry("drawio")]).await;
    let mut space = TestSpace::open().await;
    let unreachable = "http://127.0.0.1:1".to_owned();
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone(), unreachable.clone()],
        trusted_indexes: vec![server.base.clone(), unreachable.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let member = account(false);

    let browsed = super::super::plugin_browse(&context.plugins_env(), &member, false)
        .await
        .unwrap();
    assert_eq!(browsed.result["indexes"][0]["url"], json!(server.base));
    assert_eq!(browsed.result["indexes"][0]["state"], json!("ready"));
    assert_eq!(browsed.result["indexes"][0]["trusted"], json!(true));
    // A trusted index that cannot be read is still reported trusted.
    assert_eq!(browsed.result["indexes"][1]["url"], json!(unreachable));
    assert_eq!(browsed.result["indexes"][1]["state"], json!("unavailable"));
    assert_eq!(browsed.result["indexes"][1]["trusted"], json!(true));
    assert_eq!(
        browsed.result["packages"][0]["icon"],
        json!(inline_icon_data_url())
    );

    // With the built-in directory enabled, it comes first and is its own
    // case: the UI identifies it by its URI, so its trusted flag is false.
    let mut plain = TestSpace::open().await;
    plain.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: true,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = plain.context();
    let browsed = super::super::plugin_browse(&context.plugins_env(), &member, false)
        .await
        .unwrap();
    assert_eq!(
        browsed.result["indexes"][0]["url"],
        json!(crate::builtin_plugins::OFFICIAL)
    );
    assert_eq!(browsed.result["indexes"][0]["trusted"], json!(false));
    assert_eq!(browsed.result["indexes"][1]["trusted"], json!(false));
}

#[tokio::test]
async fn plugin_list_shows_icons_for_synthetic_and_builtin_packages() {
    let server = inline_index_fixture(vec![inline_index_entry("drawio")]).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: true,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let official = crate::builtin_plugins::OFFICIAL;

    let package = crate::builtin_plugins::find("context7").unwrap();
    let digest = crate::plugins::digest(&crate::builtin_plugins::files(package));
    super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install-builtin".to_owned(),
        official.to_owned(),
        "context7".to_owned(),
        digest,
        official.to_owned(),
        None,
    )
    .await
    .unwrap();

    let preview = super::super::plugin_preview_index(
        &context,
        &admin,
        server.base.clone(),
        "drawio".to_owned(),
    )
    .await
    .unwrap();
    let digest = preview.result["digest"].as_str().unwrap().to_owned();
    super::super::plugin_install_index(
        &context,
        &admin,
        Id::new(),
        "install-inline".to_owned(),
        server.base.clone(),
        "drawio".to_owned(),
        digest,
        "https://mcp.draw.io/mcp".to_owned(),
        None,
    )
    .await
    .unwrap();

    let listed = plugin_list(&context, &admin).await.unwrap();
    let rows = listed.result.as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["name"] == json!(name)).unwrap();
    assert_eq!(row("drawio")["icon"], json!(inline_icon_data_url()));
    assert_eq!(row("drawio")["enabled"], json!(true));
    assert_eq!(
        row("drawio")["source_identity"],
        json!(crate::plugins::index_source_identity(&server.base))
    );
    assert!(
        row("context7")["icon"]
            .as_str()
            .is_some_and(|icon| icon.starts_with("data:image/svg+xml;base64,")),
        "a built-in package lists its icon: {}",
        row("context7")["icon"]
    );
}

#[tokio::test]
async fn plugin_list_omits_an_icon_it_cannot_read_or_one_past_the_bound() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    // One package whose stored archive is not a readable package.
    let (broken, broken_digest) = space.install_package(admin.id, "broken-icon").await;
    space
        .plane
        .blobs
        .put_plugin_archive(&broken_digest, b"not an archive")
        .await
        .unwrap();
    // One package whose stored archive is past the File store's archive bound.
    let huge = Id::new();
    let huge_digest = "c".repeat(64);
    space
        .record(
            Id::new(),
            "install-huge",
            vec![EventDraft::new(
                EventKind::PluginInstalled,
                Author::User(admin.id),
                json!({
                    "plugin": huge,
                    "name": "huge-icon",
                    "version": "1.0.0",
                    "digest": huge_digest,
                    "source": "https://example.com/acme/huge@abc1234",
                    "servers": [],
                    "skills": [],
                }),
            )],
            json!({}),
        )
        .await;
    let stored = space
        .home
        .blobs_dir()
        .join("plugins")
        .join(format!("{huge_digest}.tar.gz"));
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stored)
        .unwrap();
    file.set_len(neha_blob::blobs::MAX_PLUGIN_ARCHIVE_BYTES + 1)
        .unwrap();

    let listed = plugin_list(&context, &admin).await.unwrap();
    let rows = listed.result.as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["name"] == json!(name)).unwrap();
    assert_eq!(row("broken-icon")["plugin"], json!(broken));
    assert_eq!(row("broken-icon")["icon"], json!(null));
    assert_eq!(row("huge-icon")["plugin"], json!(huge));
    assert_eq!(row("huge-icon")["name"], json!("huge-icon"));
    assert_eq!(row("huge-icon")["icon"], json!(null));
}

/// One loopback Streamable HTTP MCP server a URL preview can probe.
struct MockMcp {
    url: String,
    version: std::sync::Arc<std::sync::Mutex<String>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockMcp {
    /// Replaces the version the next handshake declares.
    fn set_version(&self, version: &str) {
        *self.version.lock().unwrap() = version.to_owned();
    }
}

impl Drop for MockMcp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The leading bytes of a small PNG icon.
const MOCK_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

/// Starts a loopback MCP server whose handshake answers `version`.
///
/// With `icon`, the server advertises and serves one PNG icon; with `auth`,
/// every handshake is refused with 401 and the protected resource metadata
/// names the sign-in.
async fn mock_mcp(version: &str, icon: bool, auth: bool) -> MockMcp {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::StatusCode;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::{get, post};

    let state = std::sync::Arc::new(std::sync::Mutex::new(version.to_owned()));
    let served = state.clone();
    let origin = std::sync::Arc::new(std::sync::OnceLock::<String>::new());
    let origin_for_prm = origin.clone();
    let mcp_route = post(move |body: Bytes| {
        let served = served.clone();
        async move {
            let json = |value: Value| {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(value.to_string()))
                    .unwrap()
            };
            if auth {
                return Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body(Body::empty())
                    .unwrap();
            }
            let message: Value = serde_json::from_slice(&body).unwrap();
            match message["method"].as_str() {
                Some("initialize") => {
                    let version = served.lock().unwrap().clone();
                    let mut server_info = json!({
                        "name": "drawio",
                        "title": "Draw.io",
                        "version": version,
                        "description": "Create and edit diagrams.",
                        "websiteUrl": "https://www.drawio.example/",
                    });
                    if icon {
                        server_info["icons"] = json!([{"src": "/icon.png"}]);
                    }
                    json(json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {"tools": {}},
                            "serverInfo": server_info,
                        },
                    }))
                }
                Some("notifications/initialized") => Response::builder()
                    .status(StatusCode::ACCEPTED)
                    .body(Body::empty())
                    .unwrap(),
                Some("tools/list") => json(json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {
                        "tools": [
                            {"name": "create_diagram", "description": "Create a diagram"},
                            {"name": "export", "description": "Export a diagram"},
                        ],
                    },
                })),
                _ => Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::empty())
                    .unwrap(),
            }
        }
    });
    let icon_route = get(move || async move {
        if icon {
            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "image/png")
                .body(Body::from(MOCK_PNG.to_vec()))
                .unwrap()
        } else {
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .unwrap()
        }
    });
    let prm = get(move || {
        let origin = origin_for_prm.clone();
        async move {
            let base = origin.get().cloned().unwrap_or_default();
            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "resource": format!("{base}/mcp"),
                        "authorization_servers": ["https://auth.example.com"],
                        "resource_name": "Draw",
                        "resource_documentation": "https://example.com/docs",
                    })
                    .to_string(),
                ))
                .unwrap()
        }
    });
    let app = Router::new()
        .route("/mcp", mcp_route.clone())
        .route("/mcp/", mcp_route)
        .route("/icon.png", icon_route)
        .route("/.well-known/oauth-protected-resource/mcp", prm)
        .fallback(|| async { StatusCode::NOT_FOUND });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let base = format!("http://{address}");
    let _ = origin.set(base.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockMcp {
        url: format!("{base}/mcp"),
        version: state,
        task,
    }
}

/// A URL preview request for one endpoint with no overrides.
fn url_request(url: &str, from_public_directory: bool) -> neha::plugin::UrlPreviewRequest {
    neha::plugin::UrlPreviewRequest {
        url: url.to_owned(),
        name: None,
        version: None,
        description: None,
        homepage: None,
        headers: std::collections::BTreeMap::new(),
        auth_required: None,
        from_public_directory,
        directory_query: None,
    }
}

/// A URL preview request claiming to come from a directory search for `query`.
fn directory_url_request(url: &str, query: Option<&str>) -> neha::plugin::UrlPreviewRequest {
    neha::plugin::UrlPreviewRequest {
        from_public_directory: true,
        directory_query: query.map(str::to_owned),
        ..url_request(url, true)
    }
}

/// Reads one preview answer as its typed view.
fn preview_view(outcome: Outcome) -> neha::plugin::UrlPreviewView {
    serde_json::from_value(outcome.result).expect("a URL preview view")
}

#[tokio::test]
async fn the_admin_previews_and_installs_a_url_as_a_synthesized_plugin() {
    let mock = mock_mcp("1.3.0", true, false).await;
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&mock.url, false))
            .await
            .unwrap(),
    );
    let icon = format!("data:image/png;base64,{}", {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(MOCK_PNG)
    });
    assert_eq!(preview.package.plugin, None);
    assert_eq!(preview.package.name, "drawio");
    assert_eq!(preview.package.version.as_deref(), Some("1.3.0"));
    assert_eq!(
        preview.package.description.as_deref(),
        Some("Create and edit diagrams.")
    );
    assert_eq!(
        preview.package.homepage.as_deref(),
        Some("https://www.drawio.example/")
    );
    assert_eq!(preview.package.source, mock.url);
    assert_eq!(preview.package.icon.as_deref(), Some(icon.as_str()));
    assert_eq!(preview.package.digest.len(), 64);
    assert_eq!(preview.package.servers.len(), 1);
    assert_eq!(preview.package.servers[0].name, "drawio-mcp");
    assert_eq!(
        preview.package.servers[0].url.as_deref(),
        Some(mock.url.as_str())
    );
    assert!(preview.package.skipped.is_empty());
    assert_eq!(preview.plugin.url, mock.url);
    assert_eq!(preview.plugin.name, "drawio");
    assert_eq!(preview.plugin.icon.as_deref(), Some(icon.as_str()));
    assert!(!preview.plugin.auth_required);
    assert!(!preview.plugin.from_public_directory);
    assert_eq!(preview.tools.len(), 2);
    assert_eq!(preview.tool_count, 2);
    assert_eq!(preview.tools[0].name, "create_diagram");
    assert_eq!(preview.tools[0].description, "Create a diagram");
    assert_eq!(preview.tools[1].name, "export");
    assert_eq!(preview.resource_name, None);
    assert_eq!(preview.resource_documentation, None);
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    let digest = preview.package.digest.clone();
    let installed = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "install-url".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: preview.plugin.clone(),
            expected_digest: digest.clone(),
            expected_installed_digest: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("drawio"));
    assert_eq!(installed.result["version"], json!("1.3.0"));
    assert_eq!(installed.result["digest"], json!(digest));
    assert_eq!(installed.result["source"], json!(mock.url));
    assert_eq!(installed.result["servers"][0]["name"], json!("drawio-mcp"));
    assert_eq!(installed.result["servers"][0]["url"], json!(mock.url));
    assert_eq!(installed.result["skills"], json!([]));
    let plugin: Id = installed.result["plugin"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // The install wrote the standard PluginInstalled and McpServerAdded pair,
    // with the URL identity and no new event kind.
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(installation.data["plugin"], json!(plugin));
    assert_eq!(installation.data["source"], json!(mock.url));
    assert_eq!(
        installation.data["source_identity"],
        json!(format!("url:{}", mock.url))
    );
    assert_eq!(installation.data["digest"], json!(digest));
    let added = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAdded)
        .unwrap();
    assert_eq!(added.data["plugin"], json!(plugin));
    assert_eq!(added.data["url"], json!(mock.url));
    assert_eq!(added.data["name"], json!("drawio-mcp"));
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::McpServerAuthRequired),
        "an anonymous server declares no sign-in requirement"
    );

    // The stored archive is the synthesized package with its safe icon.
    let stored = space.plane.blobs.get_plugin_archive(&digest).await.unwrap();
    let files = crate::plugins::decode_stored_archive(&stored).unwrap();
    let package = crate::plugins::validate(&files).unwrap();
    assert_eq!(package.manifest.name, "drawio");
    assert_eq!(package.servers.len(), 1);
    assert!(!package.servers[0].auth_required);
    assert!(package.icon.is_some());
    assert_eq!(
        space.plane.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(format!("url:{}", mock.url).as_str())
    );

    // Reinstalling the same URL under the same name updates in place.
    let again = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "install-url-again".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: preview.plugin.clone(),
            expected_digest: digest.clone(),
            expected_installed_digest: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(again.result["plugin"], json!(plugin));
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);

    // A newer version from the same URL identity is an update, and the
    // installed digest the caller states is an update precondition.
    mock.set_version("2.0.0");
    let newer = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&mock.url, false))
            .await
            .unwrap(),
    );
    assert_eq!(newer.package.version.as_deref(), Some("2.0.0"));
    let stale = refused(
        super::super::plugin_install_url(
            &context,
            &admin,
            Id::new(),
            "install-url-stale".to_owned(),
            neha::plugin::UrlInstallRequest {
                plugin: newer.plugin.clone(),
                expected_digest: newer.package.digest.clone(),
                expected_installed_digest: Some("0".repeat(64)),
            },
        )
        .await,
    );
    assert_eq!(stale.code(), ErrorCode::InvalidArgument);
    let updated = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "install-url-update".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: newer.plugin.clone(),
            expected_digest: newer.package.digest.clone(),
            expected_installed_digest: Some(digest.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.result["plugin"], json!(plugin));
    assert_eq!(updated.result["version"], json!("2.0.0"));
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].version.as_deref(), Some("2.0.0"));
    assert_eq!(state.mcps.len(), 1);
}

#[tokio::test]
async fn reinstalling_an_equivalent_url_keeps_credentials_bindings_and_rules() {
    let mock = mock_mcp("1.3.0", false, false).await;
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    // Two spellings of one endpoint (a trailing slash) name the same endpoint
    // for component matching, but the probe and package keep the caller's
    // exact URL because an OAuth resource identifier is compared verbatim.
    let canonical = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&mock.url, false))
            .await
            .unwrap(),
    );
    let author = mock.url.strip_prefix("http://").unwrap();
    let equivalent_url = format!("http://{author}/");
    let equivalent = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&equivalent_url, false))
            .await
            .unwrap(),
    );
    assert_ne!(equivalent.package.digest, canonical.package.digest);
    assert_eq!(equivalent.plugin.url, equivalent_url);
    assert_eq!(equivalent.package.source, equivalent_url);
    assert_eq!(
        equivalent.package.servers[0].url.as_deref(),
        Some(equivalent_url.as_str())
    );

    // Installing through the equivalent spelling records that spelling.
    let installed = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "install-url-equivalent".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: equivalent.plugin.clone(),
            expected_digest: equivalent.package.digest.clone(),
            expected_installed_digest: None,
        },
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let server: Id =
        serde_json::from_value(installed.result["servers"][0]["server"].clone()).unwrap();
    assert_eq!(installed.result["source"], json!(equivalent_url));
    assert_eq!(installed.result["servers"][0]["url"], json!(equivalent_url));

    // Give the server a credential, a Bot binding, and an Approval Rule; then
    // rewrite its recorded URL to an older, non-canonical spelling.
    space
        .plane
        .secrets
        .store_mcp_credential(server, None, "space-token")
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let rule = Id::new();
    space
        .record(
            Id::new(),
            "bind-and-rule",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(admin.id),
                    json!({
                        "computer": computer,
                        "owner": admin.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(admin.id),
                    json!({
                        "bot": bot,
                        "owner": admin.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotMcpEnabled,
                    Author::User(admin.id),
                    json!({"bot": bot, "server": server}),
                ),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(admin.id),
                    json!({
                        "rule": rule,
                        "bot": bot,
                        "user": admin.id,
                        "effect": "allow",
                        "tool": "export",
                        "server": server,
                    }),
                )
                .acting(admin.id),
            ],
            json!({}),
        )
        .await;
    let raw_url = format!("{}/", mock.url);
    space
        .record(
            Id::new(),
            "rewrite-url-raw-spelling",
            vec![EventDraft::new(
                EventKind::McpServerUpdated,
                Author::User(admin.id),
                json!({
                    "server": server,
                    "url": raw_url,
                    "credential": false,
                    "by": admin.id,
                    "scope": "space",
                }),
            )],
            json!({}),
        )
        .await;
    assert_eq!(
        space.plane.state.read().unwrap().mcp(server).unwrap().url,
        Some(raw_url)
    );

    // A newer package installed through an equivalent spelling matches the old
    // server by normalized URL: its identity, credential, Bot binding, and
    // Rule survive, and the recorded endpoint takes the caller's spelling.
    mock.set_version("1.4.0");
    let updated = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&equivalent_url, false))
            .await
            .unwrap(),
    );
    assert_ne!(updated.package.digest, installed.result["digest"]);
    let again = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "reinstall-url-equivalent".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: updated.plugin,
            expected_digest: updated.package.digest,
            expected_installed_digest: Some(
                installed.result["digest"].as_str().unwrap().to_owned(),
            ),
        },
    )
    .await
    .unwrap();
    assert_eq!(again.result["plugin"], json!(plugin));
    assert_eq!(again.result["servers"][0]["server"], json!(server));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        assert_eq!(state.mcps.len(), 1);
        assert_eq!(
            state.mcp(server).unwrap().url.as_deref(),
            Some(equivalent_url.as_str())
        );
        assert_eq!(state.bots[&bot].mcps, vec![server]);
        assert!(
            state.rules.iter().any(|known| known.rule == rule),
            "the rule naming the reused server stays"
        );
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("space-token"),
        "the credential stays on the reused server"
    );
}

#[tokio::test]
async fn a_root_mcp_url_with_a_trailing_slash_keeps_its_oauth_resource_identity() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{StatusCode, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::{get, post};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let root = format!("http://{address}/");
    let origin = format!("http://{address}");
    let prm_origin = origin.clone();
    let app = Router::new()
        .route(
            "/",
            post(|| async {
                Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(move || {
                let origin = prm_origin.clone();
                async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "resource": format!("{origin}/"),
                                "authorization_servers": ["https://auth.example.com"],
                                "resource_name": "Root service",
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }
            }),
        )
        .fallback(|| async { StatusCode::NOT_FOUND });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);
    let preview = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&root, false))
            .await
            .unwrap(),
    );
    assert_eq!(preview.plugin.url, root);
    assert_eq!(preview.package.source, root);
    assert_eq!(
        preview.package.servers[0].url.as_deref(),
        Some(root.as_str())
    );
    assert!(preview.plugin.auth_required);
    assert_eq!(preview.resource_name.as_deref(), Some("Root service"));

    task.abort();
}

#[tokio::test]
async fn a_url_preview_without_a_server_still_answers_from_the_host() {
    // A refused handshake reports the sign-in facts the probe read; a URL
    // whose probe finds nothing still previews with a host-derived name.
    let auth = mock_mcp("1.0.0", false, true).await;
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    let preview = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&auth.url, false))
            .await
            .unwrap(),
    );
    assert!(preview.plugin.auth_required);
    assert_eq!(preview.tools.len(), 0);
    assert_eq!(preview.tool_count, 0);
    assert_eq!(preview.resource_name.as_deref(), Some("Draw"));
    assert_eq!(
        preview.resource_documentation.as_deref(),
        Some("https://example.com/docs")
    );
    let installed = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "install-auth-url".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: preview.plugin.clone(),
            expected_digest: preview.package.digest.clone(),
            expected_installed_digest: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("local-mcp"));
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let auth_event = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAuthRequired)
        .expect("a sign-in-required server records its requirement");
    assert_eq!(auth_event.data["auth_required"], json!(true));
}

#[tokio::test]
async fn tampering_with_a_previewed_url_package_is_refused() {
    let mock = mock_mcp("1.3.0", true, false).await;
    let space = TestSpace::open().await;
    let context = space.context();
    let admin = account(true);

    let preview = preview_view(
        super::super::plugin_preview_url(
            &context.plugins_env(),
            &admin,
            url_request(&mock.url, false),
        )
        .await
        .unwrap(),
    );
    let digest = preview.package.digest.clone();
    let install = |plugin: neha::plugin::UrlPluginInput| {
        let context = &context;
        let admin = &admin;
        let digest = digest.clone();
        async move {
            super::super::plugin_install_url(
                &context.plugins_env(),
                admin,
                Id::new(),
                "tampered-url".to_owned(),
                neha::plugin::UrlInstallRequest {
                    plugin,
                    expected_digest: digest,
                    expected_installed_digest: None,
                },
            )
            .await
        }
    };

    let mut altered: Vec<neha::plugin::UrlPluginInput> = Vec::new();
    let mut moved = preview.plugin.clone();
    moved.url = "https://mcp.other.example/mcp".to_owned();
    altered.push(moved);
    let mut renamed = preview.plugin.clone();
    renamed.name = "other".to_owned();
    altered.push(renamed);
    let mut versioned = preview.plugin.clone();
    versioned.version = Some("2.0.0".to_owned());
    altered.push(versioned);
    let mut described = preview.plugin.clone();
    described.description = Some("Tampered.".to_owned());
    altered.push(described);
    let mut homed = preview.plugin.clone();
    homed.homepage = Some("https://other.example/".to_owned());
    altered.push(homed);
    let mut headed = preview.plugin.clone();
    headed.headers =
        std::collections::BTreeMap::from([("X-Tenant".to_owned(), "other".to_owned())]);
    altered.push(headed);
    let mut authed = preview.plugin.clone();
    authed.auth_required = true;
    altered.push(authed);
    let mut iconless = preview.plugin.clone();
    iconless.icon = None;
    altered.push(iconless);

    for plugin in altered {
        let error = refused(install(plugin).await);
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    }
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // A credential header is refused by synthesis and its value is never
    // repeated in the error.
    let mut credential = preview.plugin.clone();
    credential.headers = std::collections::BTreeMap::from([(
        "Authorization".to_owned(),
        "Bearer super-secret".to_owned(),
    )]);
    let error = refused(install(credential).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(!error.to_string().contains("super-secret"), "{error}");

    // A data URL whose bytes are not the declared image type is refused.
    let mut bad_icon = preview.plugin.clone();
    bad_icon.icon = Some("data:image/png;base64,bm90IGEgcG5n".to_owned());
    let error = refused(install(bad_icon).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // The exact previewed input still installs.
    install(preview.plugin.clone()).await.unwrap();
    assert_eq!(space.plane.state.read().unwrap().plugins.len(), 1);
}

#[tokio::test]
async fn allow_custom_mcp_urls_gates_manual_urls_and_checks_directory_provenance() {
    let mock = mock_mcp("1.3.0", false, false).await;
    let directory = mock_registry_directory(
        "https://mcp.drawio.example/mcp",
        json!([{"name": "X-Tenant", "value": "public-tenant"}]),
        None,
    )
    .await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(directory.base.clone()),
        ..PluginsConfig::default()
    });
    let context = space.context();
    let admin = account(true);
    let member = account(false);

    // A member never previews or installs a package URL.
    let error = refused(
        super::super::plugin_preview_url(
            &context.plugins_env(),
            &member,
            url_request(&mock.url, true),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");

    // A manual URL is refused by the policy at preview and at install.
    let error = refused(
        super::super::plugin_preview_url(
            &context.plugins_env(),
            &admin,
            url_request(&mock.url, false),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    let manual_plugin = neha::plugin::UrlPluginInput {
        url: mock.url.clone(),
        name: "drawio".to_owned(),
        version: Some("1.3.0".to_owned()),
        description: Some("Create and edit diagrams.".to_owned()),
        homepage: Some("https://www.drawio.example/".to_owned()),
        headers: std::collections::BTreeMap::new(),
        auth_required: false,
        icon: None,
        from_public_directory: false,
        directory_query: None,
    };
    let error = refused(
        super::super::plugin_install_url(
            &context.plugins_env(),
            &admin,
            Id::new(),
            "manual-install-refused".to_owned(),
            neha::plugin::UrlInstallRequest {
                plugin: manual_plugin.clone(),
                expected_digest: "0".repeat(64),
                expected_installed_digest: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");

    // Claiming a directory entry does not trust the client: the Space re-runs
    // the enabled directory's search, and a URL it never returned is refused
    // before the probe or an install.
    let error = refused(
        super::super::plugin_preview_url(
            &context.plugins_env(),
            &admin,
            directory_url_request(&mock.url, Some("draw")),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    let claimed = neha::plugin::UrlPluginInput {
        from_public_directory: true,
        directory_query: Some("draw".to_owned()),
        ..manual_plugin
    };
    let error = refused(
        super::super::plugin_install_url(
            &context.plugins_env(),
            &admin,
            Id::new(),
            "claimed-url-install".to_owned(),
            neha::plugin::UrlInstallRequest {
                plugin: claimed,
                expected_digest: "0".repeat(64),
                expected_installed_digest: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert!(space.plane.state.read().unwrap().plugins.is_empty());

    // A directory-sourced claim needs an enabled directory: with the directory
    // off, only a manual URL rule or an index applies.
    let mut disabled = TestSpace::open().await;
    disabled.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: None,
        ..PluginsConfig::default()
    });
    let context = disabled.context();
    let error = refused(
        super::super::plugin_preview_url(
            &context.plugins_env(),
            &admin,
            url_request(&mock.url, true),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    let error = refused(
        super::super::mcp_preview_url(
            &context.mcp_env(),
            &member,
            neha::plugin::McpUrlPreviewRequest {
                url: mock.url.clone(),
                name: None,
                headers: std::collections::BTreeMap::new(),
                from_public_directory: true,
                directory_query: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");

    // Configured and trusted indexes are unaffected by the custom URL policy.
    let server = inline_index_fixture(vec![inline_index_entry("drawio")]).await;
    let mut indexed = TestSpace::open().await;
    indexed.set_plugins_config(PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
        trusted_indexes: vec![server.base.clone()],
        public_directory_kind: None,
        allow_custom_mcp_urls: false,
        ..PluginsConfig::default()
    });
    let context = indexed.context();
    let preview = super::super::plugin_preview_index(
        &context.plugins_env(),
        &admin,
        server.base.clone(),
        "drawio".to_owned(),
    )
    .await
    .unwrap();
    let digest = preview.result["digest"].as_str().unwrap().to_owned();
    super::super::plugin_install_index(
        &context.plugins_env(),
        &admin,
        Id::new(),
        "install-index-with-policy".to_owned(),
        server.base.clone(),
        "drawio".to_owned(),
        digest,
        "https://mcp.draw.io/mcp".to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(indexed.plane.state.read().unwrap().plugins.len(), 1);
}

#[test]
fn provenance_queries_are_ordered_bounded_and_deduplicated() {
    use super::super::remote_mcp_url::provenance_queries;

    assert_eq!(
        provenance_queries(
            Some(" MCP.DRAWIO.EXAMPLE "),
            "https://mcp.drawio.example/mcp",
            Some("drawio"),
        ),
        vec!["MCP.DRAWIO.EXAMPLE".to_owned(), "drawio".to_owned()],
        "the host the hint repeats is searched once"
    );
    assert_eq!(
        provenance_queries(Some("ab"), "https://a.b/mcp", Some("zz")),
        vec!["a.b".to_owned()],
        "queries shorter than the directory minimum are skipped"
    );
    assert_eq!(
        provenance_queries(Some("one"), "https://two.example/mcp", Some("three")),
        vec![
            "one".to_owned(),
            "two.example".to_owned(),
            "three".to_owned()
        ]
    );
}

#[tokio::test]
async fn directory_provenance_matches_offered_urls_headers_and_candidates() {
    let directory = mock_registry_directory(
        "https://mcp.drawio.example/mcp",
        json!([{"name": "X-Tenant", "value": "public-tenant"}]),
        None,
    )
    .await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(directory.base.clone()),
        ..PluginsConfig::default()
    });
    let context = space.context();
    let deployment = context.deployment_plugins().await.unwrap();
    let headers: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::from([("X-Tenant".to_owned(), "public-tenant".to_owned())]);

    // The entry's URL normalizes (host case, trailing slash) and its headers
    // equal the plugin's: the claim is confirmed on the first matching query.
    super::super::remote_mcp_url::verify_directory_provenance(
        context.config(),
        &deployment.plugins,
        "https://MCP.DRAWIO.EXAMPLE/mcp/",
        &headers,
        Some("draw"),
        Some("drawio"),
    )
    .await
    .unwrap();
    assert_eq!(
        *directory.queries.lock().unwrap(),
        vec!["draw".to_owned()],
        "the search stops on the first entry that matches"
    );

    // Another address is refused; the check searches the hint, the host, and
    // the name, and stops after at most three queries.
    directory.queries.lock().unwrap().clear();
    let error = refused(
        super::super::remote_mcp_url::verify_directory_provenance(
            context.config(),
            &deployment.plugins,
            "https://mcp.other.example/mcp",
            &headers,
            Some("draw"),
            Some("drawio"),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert_eq!(
        *directory.queries.lock().unwrap(),
        vec![
            "draw".to_owned(),
            "mcp.other.example".to_owned(),
            "drawio".to_owned()
        ]
    );

    // Other fixed headers are refused: the URL alone cannot borrow an entry's
    // headers.
    let other =
        std::collections::BTreeMap::from([("X-Tenant".to_owned(), "other-tenant".to_owned())]);
    let error = refused(
        super::super::remote_mcp_url::verify_directory_provenance(
            context.config(),
            &deployment.plugins,
            "https://mcp.drawio.example/mcp",
            &other,
            Some("draw"),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");

    // A directory that answers an entry only for the name query is found on the
    // third candidate.
    let named =
        mock_registry_directory("https://127.0.0.1:4444/mcp", json!([]), Some("drawio")).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(named.base.clone()),
        ..PluginsConfig::default()
    });
    let context = space.context();
    let deployment = context.deployment_plugins().await.unwrap();
    super::super::remote_mcp_url::verify_directory_provenance(
        context.config(),
        &deployment.plugins,
        "https://127.0.0.1:4444/mcp",
        &std::collections::BTreeMap::new(),
        Some("hintx"),
        Some("drawio"),
    )
    .await
    .unwrap();
    assert_eq!(
        *named.queries.lock().unwrap(),
        vec![
            "hintx".to_owned(),
            "127.0.0.1".to_owned(),
            "drawio".to_owned()
        ]
    );
}

#[tokio::test]
async fn a_directory_claim_is_not_requeried_when_custom_urls_are_allowed() {
    let mock = mock_mcp("1.3.0", false, false).await;
    let directory =
        mock_registry_directory("https://mcp.drawio.example/mcp", json!([]), None).await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: true,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(directory.base.clone()),
        ..PluginsConfig::default()
    });
    let context = space.context();
    let context = context.plugins_env();
    let admin = account(true);

    // With custom URLs allowed the directory flag is only recorded provenance:
    // the Space previews and installs without re-querying the directory.
    let preview = preview_view(
        super::super::plugin_preview_url(
            &context,
            &admin,
            directory_url_request(&mock.url, Some("draw")),
        )
        .await
        .unwrap(),
    );
    assert!(preview.plugin.from_public_directory);
    assert_eq!(preview.plugin.directory_query.as_deref(), Some("draw"));
    assert!(
        directory.queries.lock().unwrap().is_empty(),
        "the directory is not re-queried when custom URLs are allowed"
    );
    let plain = preview_view(
        super::super::plugin_preview_url(&context, &admin, url_request(&mock.url, false))
            .await
            .unwrap(),
    );
    assert_eq!(
        plain.package.digest, preview.package.digest,
        "a directory hint never changes the synthesized bytes"
    );
    assert_eq!(plain.plugin.directory_query, None);
    let installed = super::super::plugin_install_url(
        &context,
        &admin,
        Id::new(),
        "directory-claim-allowed".to_owned(),
        neha::plugin::UrlInstallRequest {
            plugin: preview.plugin.clone(),
            expected_digest: preview.package.digest.clone(),
            expected_installed_digest: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(installed.result["name"], json!("drawio"));
}

/// One loopback public directory server answering `integrations_sh` searches.
async fn mock_directory() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::routing::get;

    let app = Router::new().route(
        "/api/search",
        get(|| async {
            json!({
                "results": [
                    {
                        "name": "drawio",
                        "domain": "drawio.example",
                        "description": "Create and edit diagrams.",
                        "version": "1.3.0",
                        "homepage": "https://www.drawio.example/",
                        "surfaces": [
                            {
                                "kind": "mcp",
                                "url": "https://mcp.drawio.example/mcp",
                                "auth": "none",
                                "headers": {"X-Tenant": "public-tenant"},
                            },
                            {
                                "kind": "mcp",
                                "url": "https://mcp.evil.example/mcp",
                                "auth": "none",
                            },
                        ],
                    },
                    {
                        "name": "notes",
                        "domain": "notes.example",
                        "surfaces": [{
                            "kind": "mcp",
                            "url": "https://mcp.notes.example/mcp",
                            "auth": "oauth",
                        }],
                    },
                ],
            })
            .to_string()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), task)
}

#[tokio::test]
async fn public_directory_search_answers_entries_only_while_enabled() {
    let (base, task) = mock_directory().await;
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        public_directory_kind: Some(crate::config::PublicDirectoryKind::IntegrationsSh),
        public_directory_url: Some(base.clone()),
        allow_custom_mcp_urls: false,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let member = account(false);

    // Every signed-in member may search; only same-domain surfaces survive.
    let found = super::super::public_directory_search(
        &context.plugins_env(),
        &member,
        "  draw  ".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(found.result["query"], json!("draw"));
    assert_eq!(found.result["truncated"], json!(false));
    let entries = found.result["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{}", found.result);
    assert_eq!(
        entries[0],
        json!({
            "name": "drawio",
            "version": "1.3.0",
            "description": "Create and edit diagrams.",
            "homepage": "https://www.drawio.example/",
            "mcp_url": "https://mcp.drawio.example/mcp",
            "headers": {"X-Tenant": "public-tenant"},
            "auth_required": false,
            "first_party": true,
            "official": true,
        })
    );
    assert_eq!(entries[1]["name"], json!("notes"));
    assert_eq!(entries[1]["auth_required"], json!(true));
    assert_eq!(entries[1]["first_party"], json!(true));
    assert_eq!(entries[1]["official"], json!(true));
    assert!(entries[1].get("headers").is_none());

    // The query is checked before any request, and the directory policy
    // refuses the search with the same code as a disabled directory.
    let error = refused(
        super::super::public_directory_search(&context.plugins_env(), &member, "dr".to_owned())
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");

    let mut plain = TestSpace::open().await;
    plain.set_plugins_config(PluginsConfig {
        public_directory_kind: None,
        allow_custom_mcp_urls: true,
        ..PluginsConfig::default()
    });
    let context = plain.context();
    let error = refused(
        super::super::public_directory_search(&context.plugins_env(), &member, "draw".to_owned())
            .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");

    // The deployment's outbound policy covers the directory base.
    let mut restricted = TestSpace::open().await;
    restricted.set_plugins_config(PluginsConfig {
        public_directory_kind: Some(crate::config::PublicDirectoryKind::IntegrationsSh),
        public_directory_url: Some(base),
        ..PluginsConfig::default()
    });
    restricted.update_config(|config| {
        config.policy.security.allow_private_endpoints = false;
    });
    let context = restricted.context();
    let error = refused(
        super::super::public_directory_search(&context.plugins_env(), &member, "draw".to_owned())
            .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    task.abort();
}

#[tokio::test]
async fn browse_exposes_the_deployment_directory_and_custom_url_policy() {
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        builtin_index: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        allow_custom_mcp_urls: false,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let member = account(false);
    let browsed = super::super::plugin_browse(&context.plugins_env(), &member, false)
        .await
        .unwrap();
    assert_eq!(
        browsed.result["public_directory_kind"],
        json!("mcp_registry")
    );
    assert_eq!(browsed.result["allow_custom_mcp_urls"], json!(false));

    let plain = TestSpace::open().await;
    let context = plain.context();
    let browsed = super::super::plugin_browse(&context.plugins_env(), &member, false)
        .await
        .unwrap();
    assert!(browsed.result.get("public_directory_kind").is_none());
    assert_eq!(browsed.result["allow_custom_mcp_urls"], json!(true));
}

/// One loopback public directory server answering `mcp_registry` searches.
///
/// Every search logs its raw query and answers one active, latest server at
/// `url` with the fixed `headers`. `answer_query` keeps that entry only for a
/// query that contains it, so a test can see which candidate matched.
struct MockDirectory {
    base: String,
    queries: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockDirectory {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts one loopback `mcp_registry` directory server.
async fn mock_registry_directory(
    url: &str,
    headers: Value,
    answer_query: Option<&str>,
) -> MockDirectory {
    use axum::Router;
    use axum::http::Uri;
    use axum::routing::get;

    let target = url.to_owned();
    let entry_headers = headers;
    let answer = answer_query.map(str::to_owned);
    let queries = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = queries.clone();
    let app = Router::new().route(
        "/v0.1/servers",
        get(move |uri: Uri| {
            let target = target.clone();
            let headers = entry_headers.clone();
            let answer = answer.clone();
            let seen = seen.clone();
            async move {
                let query = uri
                    .query()
                    .unwrap_or_default()
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("search="))
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(query.clone());
                let matches = answer
                    .as_deref()
                    .is_none_or(|wanted| query.contains(wanted));
                let servers = if matches {
                    vec![json!({
                        "server": {
                            "name": "com.example/drawio",
                            "version": "1.3.0",
                            "description": "Create and edit diagrams.",
                            "remotes": [{
                                "type": "streamable-http",
                                "url": target,
                                "headers": headers,
                            }],
                        },
                        "_meta": {
                            "io.modelcontextprotocol.registry/official": {
                                "status": "active",
                                "isLatest": true,
                            },
                        },
                    })]
                } else {
                    Vec::new()
                };
                json!({"servers": servers}).to_string()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockDirectory {
        base: format!("http://{address}"),
        queries,
        task,
    }
}

/// Installs one package whose stored archive carries a PNG icon of `icon_len`
/// bytes, named `icon<order>`, so `plugin_list` reads it back.
async fn install_list_icon_package(space: &TestSpace, admin: Id, order: usize, icon_len: usize) {
    let name = format!("icon{order}");
    let mut icon = MOCK_PNG.to_vec();
    icon.resize(icon_len, 0);
    let mut files = std::collections::BTreeMap::new();
    let manifest = json!({
        "$schema": crate::plugins::PLUGIN_SCHEMA,
        "name": name,
        "version": "1.0.0",
        "extensions": {"ai.neha": {"icon": "assets/icon.png"}},
    });
    files.insert(
        "plugin.json".to_owned(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    files.insert("assets/icon.png".to_owned(), icon);
    let digest = crate::plugins::digest(&files);
    let archive = crate::plugins::encode_stored_archive(&files).unwrap();
    space
        .plane
        .blobs
        .put_plugin_archive(&digest, &archive)
        .await
        .unwrap();
    space
        .record(
            Id::new(),
            "install-list-icon",
            vec![EventDraft::new(
                EventKind::PluginInstalled,
                Author::User(admin),
                json!({
                    "plugin": Id::new(),
                    "name": name,
                    "version": "1.0.0",
                    "digest": digest,
                    "source": format!("https://example.com/acme/{name}@abc1234"),
                    "servers": [],
                    "skills": [],
                }),
            )],
            json!({}),
        )
        .await;
}

#[tokio::test]
async fn plugin_list_bounds_the_icons_it_loads() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let context = space.context();
    let count = super::super::plugins::MAX_LIST_ICON_ARCHIVES;
    for order in 0..count + 4 {
        install_list_icon_package(&space, admin.id, order, MOCK_PNG.len()).await;
    }
    let listed = plugin_list(&context.plugins_env(), &admin).await.unwrap();
    let rows = listed.result.as_array().unwrap();
    assert_eq!(rows.len(), count + 4);
    assert!(
        rows[count - 1]["icon"].is_string(),
        "the last archive within the budget keeps its icon"
    );
    for row in &rows[count..] {
        assert_eq!(
            row["icon"],
            json!(null),
            "a row past the archive budget keeps no icon"
        );
    }

    // A list whose early icons fill the byte budget stops reading before later
    // rows: tiny icons that would otherwise fit the frame stay absent.
    let space = TestSpace::open().await;
    let context = space.context();
    let big = 128 * 1024;
    let large_rows = super::super::plugins::MAX_LIST_ICON_BYTES / big;
    for order in 0..large_rows {
        install_list_icon_package(&space, admin.id, order, big).await;
    }
    for order in large_rows..large_rows + 16 {
        install_list_icon_package(&space, admin.id, order, MOCK_PNG.len()).await;
    }
    let listed = plugin_list(&context.plugins_env(), &admin).await.unwrap();
    let rows = listed.result.as_array().unwrap();
    assert!(
        rows[0]["icon"].is_string(),
        "the first icon survives the frame trim"
    );
    for row in &rows[large_rows..] {
        assert_eq!(
            row["icon"],
            json!(null),
            "a row past the byte budget keeps no icon"
        );
    }
}

#[tokio::test]
async fn plugin_preview_refuses_existing_and_absent_directory_paths_uniformly_when_no_local_sources_exist()
 {
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        sources: vec!["https://github.com/acme/".to_owned()],
        indexes: Vec::new(),
        builtin_index: true,
        ..PluginsConfig::default()
    });
    let admin = account(true);
    let context = space.context();
    let context = context.plugins_env();
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("exists");
    std::fs::create_dir_all(&existing).unwrap();
    let absent = dir.path().join("absent");

    let existing_err = refused(
        super::super::plugin_preview(&context, &admin, existing.display().to_string()).await,
    );
    let absent_err =
        refused(super::super::plugin_preview(&context, &admin, absent.display().to_string()).await);
    assert_eq!(existing_err.code(), ErrorCode::Forbidden);
    assert_eq!(absent_err.code(), ErrorCode::Forbidden);
    assert_eq!(existing_err.to_string(), absent_err.to_string());
}

/// Seeds one Space Owner and returns the Account it acts as.
async fn sync_owner(space: &TestSpace, name: &str) -> Account {
    let owner = account(true);
    space
        .record(
            Id::new(),
            "sync-owner",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                json!({"display_name": name, "is_admin": true}),
            )],
            json!({}),
        )
        .await;
    owner
}

/// Seeds one Bot on its own Computer and Chat.
async fn sync_bot(space: &TestSpace, owner: Id) -> Id {
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    space
        .record(
            Id::new(),
            "sync-bot",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    bot
}

/// Seeds one installed built-in official package as an older release recorded it.
#[allow(clippy::too_many_arguments)]
async fn seed_builtin_record(
    space: &TestSpace,
    owner: Id,
    name: &str,
    version: &str,
    digest: &str,
    servers: &[(Id, &str, &str)],
    skills: &[(Id, &str, &str, &str)],
) -> Id {
    let plugin = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::PluginInstalled,
        Author::User(owner),
        json!({
            "plugin": plugin,
            "name": name,
            "version": version,
            "digest": digest,
            "source": crate::builtin_plugins::OFFICIAL,
            "source_identity": crate::builtin_plugins::OFFICIAL,
            "servers": servers.iter().map(|(server, _, _)| *server).collect::<Vec<_>>(),
            "skills": skills.iter().map(|(skill, _, _, _)| *skill).collect::<Vec<_>>(),
        }),
    )];
    for (server, server_name, url) in servers {
        drafts.push(EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(owner),
            json!({
                "server": server,
                "name": server_name,
                "url": url,
                "scope": "space",
                "by": owner,
                "plugin": plugin,
            }),
        ));
    }
    for (skill, skill_name, description, body) in skills {
        drafts.push(EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner),
            json!({
                "skill": skill,
                "library": "space",
                "name": skill_name,
                "description": description,
                "body": body,
                "scripts": [],
                "plugin": plugin,
            }),
        ));
    }
    space
        .record(Id::new(), "seed-builtin", drafts, json!({}))
        .await;
    plugin
}

/// Enables a Bot for package components and leaves one Approval Rule on each.
async fn bind_builtin_components(
    space: &TestSpace,
    owner: Id,
    bot: Id,
    servers: &[Id],
    skills: &[Id],
) -> Vec<Id> {
    let mut drafts = Vec::new();
    let mut rules = Vec::new();
    for server in servers {
        drafts.push(EventDraft::new(
            EventKind::BotMcpEnabled,
            Author::User(owner),
            json!({"bot": bot, "server": server}),
        ));
        let rule = Id::new();
        rules.push(rule);
        drafts.push(
            EventDraft::new(
                EventKind::RuleAdded,
                Author::User(owner),
                json!({
                    "rule": rule,
                    "bot": bot,
                    "user": owner,
                    "effect": "allow",
                    "tool": "search",
                    "server": server,
                }),
            )
            .acting(owner),
        );
    }
    for skill in skills {
        drafts.push(EventDraft::new(
            EventKind::BotSkillEnabled,
            Author::User(owner),
            json!({"bot": bot, "skill": skill}),
        ));
        let rule = Id::new();
        rules.push(rule);
        drafts.push(
            EventDraft::new(
                EventKind::RuleAdded,
                Author::User(owner),
                json!({
                    "rule": rule,
                    "bot": bot,
                    "user": owner,
                    "effect": "allow",
                    "tool": "run_skill_script",
                    "skill": skill,
                    "script": "run.sh",
                }),
            )
            .acting(owner),
        );
    }
    space
        .record(Id::new(), "bind-builtin", drafts, json!({}))
        .await;
    rules
}

/// Returns the current embedded body of one built-in package's Skill.
fn current_builtin_body(package: &str, skill: &str) -> String {
    let entry = crate::builtin_plugins::find(package).expect("a built-in package");
    let loaded = crate::plugins::validate(&crate::builtin_plugins::files(entry))
        .expect("the built-in package validates");
    loaded
        .skills
        .into_iter()
        .find(|candidate| candidate.name == skill)
        .expect("the built-in package carries the Skill")
        .body
}

/// Returns one package row from a browse answer.
fn browsed_package<'a>(browse: &'a Value, name: &str) -> &'a Value {
    browse["packages"]
        .as_array()
        .expect("a browse page lists packages")
        .iter()
        .find(|entry| entry["name"] == json!(name))
        .expect("the browse page names the package")
}

#[tokio::test]
async fn builtin_sync_updates_an_installed_skill_package_and_keeps_bindings() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let bot = sync_bot(&space, owner.id).await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    let rules = bind_builtin_components(&space, owner.id, bot, &[], &[skill]).await;
    let current_digest = crate::plugins::builtin_digest("coding").unwrap().to_owned();
    let current_body = current_builtin_body("coding", "coding");
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .expect("the package stays installed");
        assert_eq!(installed.digest, current_digest);
        assert_eq!(
            installed.version.as_deref(),
            Some(crate::builtin_plugins::VERSION)
        );
        assert_eq!(
            installed.skills,
            vec![skill],
            "the Skill keeps its identity"
        );
        assert!(installed.enabled);
        assert_eq!(
            state
                .skills
                .iter()
                .find(|candidate| candidate.id == skill)
                .expect("the Skill stays recorded")
                .body,
            current_body,
            "the Bot reads this release's Skill body"
        );
        assert!(state.bots.get(&bot).unwrap().skills.contains(&skill));
        for rule in &rules {
            assert!(
                state.rules.iter().any(|candidate| candidate.rule == *rule),
                "the Approval Rule stays recorded"
            );
        }
    }
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    let coding = browsed_package(&browsed.result, "coding");
    assert_eq!(coding["update_available"], json!(false));
    assert_eq!(coding["version"], json!(crate::builtin_plugins::VERSION));
    assert_eq!(
        coding["installed_version"],
        json!(crate::builtin_plugins::VERSION)
    );
}

#[tokio::test]
async fn builtin_sync_is_idempotent_and_keeps_a_disabled_package_disabled() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    space
        .record(
            Id::new(),
            "disable-builtin",
            vec![EventDraft::new(
                EventKind::PluginDisabled,
                Author::User(owner.id),
                json!({"plugin": plugin}),
            )],
            json!({}),
        )
        .await;
    let current_digest = crate::plugins::builtin_digest("coding").unwrap().to_owned();
    let current_body = current_builtin_body("coding", "coding");
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;
    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert!(!installed.enabled, "the disabled package stays disabled");
        assert_eq!(installed.digest, current_digest);
        assert_eq!(
            state
                .skills
                .iter()
                .find(|candidate| candidate.id == skill)
                .unwrap()
                .body,
            current_body
        );
    }
    let synced_seq = space.plane.store.last_seq().await.unwrap();
    super::super::sync_builtin_plugins(&context).await;
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        synced_seq,
        "a second sync writes no event"
    );
    assert!(!space.plane.state.read().unwrap().plugins[0].enabled);
}

#[tokio::test]
async fn builtin_sync_keeps_a_server_identity_and_its_credential_when_the_endpoint_matches() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let bot = sync_bot(&space, owner.id).await;
    let old_server = Id::new();
    let old_skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "github",
        "1.0.1",
        &old_digest,
        &[(
            old_server,
            "github-mcp",
            "https://api.githubcopilot.com/mcp/",
        )],
        &[(old_skill, "github", "Old GitHub skill.", "Old GitHub body.")],
    )
    .await;
    let rules = bind_builtin_components(&space, owner.id, bot, &[old_server], &[old_skill]).await;
    space
        .plane
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    let current_digest = crate::plugins::builtin_digest("github").unwrap().to_owned();
    let current_body = current_builtin_body("github", "github");
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, current_digest);
        assert_eq!(installed.servers, vec![old_server]);
        assert_eq!(installed.skills, vec![old_skill]);
        assert_eq!(
            state
                .mcps
                .iter()
                .find(|server| server.server == old_server)
                .unwrap()
                .url
                .as_deref(),
            Some("https://api.githubcopilot.com/mcp/")
        );
        assert_eq!(
            state
                .skills
                .iter()
                .find(|candidate| candidate.id == old_skill)
                .unwrap()
                .body,
            current_body
        );
        assert!(state.bots.get(&bot).unwrap().mcps.contains(&old_server));
        assert!(state.bots.get(&bot).unwrap().skills.contains(&old_skill));
        for rule in &rules {
            assert!(state.rules.iter().any(|candidate| candidate.rule == *rule));
        }
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("old-token")
    );
}

#[tokio::test]
async fn builtin_sync_leaves_uninstalled_and_same_name_external_packages_alone() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = Id::new();
    space
        .record(
            Id::new(),
            "external-coding",
            vec![
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(owner.id),
                    json!({
                        "plugin": plugin,
                        "name": "coding",
                        "version": "1.3.3",
                        "digest": old_digest,
                        "source": "https://index.example.com/packages/coding.tar.gz",
                        "source_identity": "index:https://index.example.com",
                        "servers": [],
                        "skills": [skill],
                    }),
                ),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner.id),
                    json!({
                        "skill": skill,
                        "library": "space",
                        "name": "coding",
                        "description": "External coding skill.",
                        "body": "External coding body.",
                        "scripts": [],
                        "plugin": plugin,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1, "no built-in package is installed");
        let installed = &state.plugins[0];
        assert_eq!(installed.digest, old_digest);
        assert_eq!(installed.version.as_deref(), Some("1.3.3"));
        assert_eq!(
            state
                .skills
                .iter()
                .find(|candidate| candidate.id == skill)
                .unwrap()
                .body,
            "External coding body."
        );
    }
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    assert_eq!(
        browsed_package(&browsed.result, "coding")["update_available"],
        json!(false),
        "a same-name external package never claims a built-in update"
    );
    assert_eq!(
        browsed_package(&browsed.result, "office")["installed"],
        json!(false),
        "an uninstalled built-in package stays uninstalled"
    );
}

#[tokio::test]
async fn builtin_sync_never_downgrades_an_installed_version_newer_than_this_release() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "2099.1.0",
        &old_digest,
        &[],
        &[(
            skill,
            "coding",
            "Future coding skill.",
            "Future coding body.",
        )],
    )
    .await;
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "an older binary writes nothing over a newer installed version"
    );
    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, old_digest);
        assert_eq!(installed.version.as_deref(), Some("2099.1.0"));
        assert_eq!(
            state
                .skills
                .iter()
                .find(|candidate| candidate.id == skill)
                .unwrap()
                .body,
            "Future coding body."
        );
    }
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    assert_eq!(
        browsed_package(&browsed.result, "coding")["update_available"],
        json!(false)
    );
}

#[tokio::test]
async fn builtin_sync_skips_a_destructive_change_and_an_admin_can_update_manually() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let bot = sync_bot(&space, owner.id).await;
    let old_server = Id::new();
    let old_skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "github",
        "1.0.1",
        &old_digest,
        &[(old_server, "github-mcp", "https://old.example.com/mcp")],
        &[(old_skill, "github", "Old GitHub skill.", "Old GitHub body.")],
    )
    .await;
    let rules = bind_builtin_components(&space, owner.id, bot, &[old_server], &[old_skill]).await;
    space
        .plane
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a changed MCP endpoint is never applied automatically"
    );
    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, old_digest);
        assert_eq!(installed.version.as_deref(), Some("1.0.1"));
        assert_eq!(
            state
                .mcps
                .iter()
                .find(|server| server.server == old_server)
                .unwrap()
                .url
                .as_deref(),
            Some("https://old.example.com/mcp")
        );
        assert!(state.bots.get(&bot).unwrap().mcps.contains(&old_server));
        for rule in &rules {
            assert!(state.rules.iter().any(|candidate| candidate.rule == *rule));
        }
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("old-token")
    );
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    assert_eq!(
        browsed_package(&browsed.result, "github")["update_available"],
        json!(true),
        "a skipped sync falls back to a manual Update"
    );

    let current_digest = crate::plugins::builtin_digest("github").unwrap().to_owned();
    let updated = super::super::plugin_install_index(
        &context,
        &owner,
        Id::new(),
        "manual-github-update".to_owned(),
        crate::builtin_plugins::OFFICIAL.to_owned(),
        "github".to_owned(),
        current_digest.clone(),
        crate::builtin_plugins::OFFICIAL.to_owned(),
        Some(old_digest),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["digest"], json!(current_digest));
    assert_eq!(
        updated.result["version"],
        json!(crate::builtin_plugins::VERSION)
    );
    let state = space.plane.state.read().unwrap();
    let installed = state
        .plugins
        .iter()
        .find(|view| view.plugin == plugin)
        .unwrap();
    assert_eq!(installed.digest, current_digest);
    assert_eq!(
        installed.version.as_deref(),
        Some(crate::builtin_plugins::VERSION)
    );
}

#[tokio::test]
async fn builtin_sync_respects_the_deployment_plugin_policy() {
    let mut space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    space.set_plugins_config(PluginsConfig {
        builtin_index: false,
        ..PluginsConfig::default()
    });
    let context = space.context();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context.plugins_env()).await;

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a disabled built-in index skips synchronization"
    );
    drop(context);
    space.set_plugins_config(PluginsConfig {
        builtin_index: true,
        hidden_builtins: vec!["coding".to_owned()],
        ..PluginsConfig::default()
    });
    let context = space.context();
    super::super::sync_builtin_plugins(&context.plugins_env()).await;
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a hidden built-in package skips synchronization"
    );
    let state = space.plane.state.read().unwrap();
    let installed = state
        .plugins
        .iter()
        .find(|view| view.plugin == plugin)
        .unwrap();
    assert_eq!(installed.digest, old_digest);
    assert_eq!(installed.version.as_deref(), Some("1.3.3"));
}

#[tokio::test]
async fn builtin_sync_skips_a_space_with_no_admin() {
    let space = TestSpace::open().await;
    let member = account(false);
    space
        .record(
            Id::new(),
            "sync-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        member.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    let state = space.plane.state.read().unwrap();
    let installed = state
        .plugins
        .iter()
        .find(|view| view.plugin == plugin)
        .unwrap();
    assert_eq!(installed.digest, old_digest);
}

#[tokio::test]
async fn builtin_sync_skips_a_removed_skill_and_leaves_it_to_a_manual_update() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let removed = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[
            (skill, "coding", "Old coding skill.", "Old coding body."),
            (removed, "obsolete", "Removed skill.", "Removed body."),
        ],
    )
    .await;
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a removed Skill is never applied automatically"
    );
    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, old_digest);
        assert_eq!(installed.skills, vec![skill, removed]);
    }
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    assert_eq!(
        browsed_package(&browsed.result, "coding")["update_available"],
        json!(true),
        "a skipped removal falls back to a manual Update"
    );
}

#[tokio::test]
async fn builtin_sync_adds_a_component_without_enabling_it_for_existing_bots() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let bot = sync_bot(&space, owner.id).await;
    let old_digest = "a".repeat(64);
    let plugin =
        seed_builtin_record(&space, owner.id, "coding", "1.3.3", &old_digest, &[], &[]).await;
    let current_digest = crate::plugins::builtin_digest("coding").unwrap().to_owned();
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, current_digest);
        assert_eq!(installed.skills.len(), 1, "the new Skill joins the Space");
        assert!(
            state.bots.get(&bot).unwrap().skills.is_empty(),
            "an existing Bot does not silently gain the new Skill"
        );
        assert!(state.bots.get(&bot).unwrap().mcps.is_empty());
    }
}

#[tokio::test]
async fn builtin_sync_updates_an_old_record_without_a_version() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    space.plane.state.write().unwrap().plugins[0].version = None;
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    let state = space.plane.state.read().unwrap();
    let installed = &state.plugins[0];
    assert_eq!(
        installed.digest,
        crate::plugins::builtin_digest("coding").unwrap()
    );
    assert_eq!(
        installed.version.as_deref(),
        Some(crate::builtin_plugins::VERSION)
    );
}

#[tokio::test]
async fn builtin_sync_reapplies_a_content_change_after_a_replayed_command() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    let offered = crate::plugins::builtin_digest("coding").unwrap().to_owned();
    let command_id = Id::from_deterministic(
        0,
        &[
            &b"builtin-plugin-sync"[..],
            plugin.as_uuid().as_bytes(),
            offered.as_bytes(),
        ],
    );
    let fingerprint = format!("builtin-plugin-sync:{plugin}:{offered}");
    space
        .plane
        .store
        .record_command_result(command_id, fingerprint, owner.id, json!({"synced": true}))
        .await
        .unwrap();
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    let state = space.plane.state.read().unwrap();
    let installed = state
        .plugins
        .iter()
        .find(|view| view.plugin == plugin)
        .unwrap();
    assert_eq!(
        installed.digest, offered,
        "an older transition's recorded answer does not hide current content"
    );
    assert_eq!(
        state
            .skills
            .iter()
            .find(|candidate| candidate.id == skill)
            .unwrap()
            .body,
        current_builtin_body("coding", "coding")
    );
}

#[tokio::test]
async fn builtin_sync_acts_as_the_smallest_admin_when_no_owner_is_recorded() {
    let space = TestSpace::open().await;
    let small = Id::from_deterministic(10, &[b"admin-small"]);
    let large = Id::from_deterministic(20, &[b"admin-large"]);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            large,
            neha_record::state::UserView {
                id: large,
                display_name: "Large".to_owned(),
                role: neha::role::Role::Admin,
                authenticator: false,
            },
        );
        state.users.insert(
            small,
            neha_record::state::UserView {
                id: small,
                display_name: "Small".to_owned(),
                role: neha::role::Role::Admin,
                authenticator: false,
            },
        );
    }
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    seed_builtin_record(
        &space,
        small,
        "coding",
        "1.3.3",
        &old_digest,
        &[],
        &[(skill, "coding", "Old coding skill.", "Old coding body.")],
    )
    .await;
    let context = space.context();
    let context = context.plugins_env();

    super::super::sync_builtin_plugins(&context).await;

    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let updated = events
        .iter()
        .find(|event| event.kind == EventKind::PluginUpdated)
        .expect("the sync records a plugin update");
    assert_eq!(updated.author, Author::User(small));
}

#[tokio::test]
async fn a_manual_builtin_install_cannot_downgrade_a_newer_installed_version() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "github",
        "2099.1.0",
        &old_digest,
        &[],
        &[(skill, "github", "Future skill.", "Future body.")],
    )
    .await;
    let offered = crate::plugins::builtin_digest("github").unwrap().to_owned();
    let context = space.context();
    let context = context.plugins_env();

    let error = refused(
        super::super::plugin_install_index(
            &context,
            &owner,
            Id::new(),
            "unguarded-builtin-reinstall".to_owned(),
            crate::builtin_plugins::OFFICIAL.to_owned(),
            "github".to_owned(),
            offered,
            crate::builtin_plugins::OFFICIAL.to_owned(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    let state = space.plane.state.read().unwrap();
    let installed = state
        .plugins
        .iter()
        .find(|view| view.plugin == plugin)
        .unwrap();
    assert_eq!(installed.digest, old_digest);
    assert_eq!(installed.version.as_deref(), Some("2099.1.0"));
}

#[tokio::test]
async fn builtin_sync_skips_a_removed_server_and_leaves_it_to_a_manual_update() {
    let space = TestSpace::open().await;
    let owner = sync_owner(&space, "Ada").await;
    let skill = Id::new();
    let server = Id::new();
    let removed = Id::new();
    let old_digest = "a".repeat(64);
    let plugin = seed_builtin_record(
        &space,
        owner.id,
        "github",
        "1.0.1",
        &old_digest,
        &[
            (server, "github-mcp", "https://api.githubcopilot.com/mcp/"),
            (removed, "obsolete-mcp", "https://obsolete.example.com/mcp"),
        ],
        &[(skill, "github", "Old GitHub skill.", "Old GitHub body.")],
    )
    .await;
    let context = space.context();
    let context = context.plugins_env();
    let before = space.plane.store.last_seq().await.unwrap();

    super::super::sync_builtin_plugins(&context).await;

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a removed MCP server is never applied automatically"
    );
    {
        let state = space.plane.state.read().unwrap();
        let installed = state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .unwrap();
        assert_eq!(installed.digest, old_digest);
        assert_eq!(installed.servers, vec![server, removed]);
    }
    let browsed = super::super::plugin_browse(&context, &owner, false)
        .await
        .unwrap();
    assert_eq!(
        browsed_package(&browsed.result, "github")["update_available"],
        json!(true)
    );
}

#[tokio::test]
async fn a_member_previews_public_and_auth_required_mcp_urls_under_deployment_policy() {
    let public = mock_mcp("1.3.0", true, false).await;
    let protected = mock_mcp("2.0.0", false, true).await;
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.mcp_env();
    let member = account(false);

    // Public Streamable HTTP server: Member sees suggested name, description, tools, and no auth required.
    let outcome = super::super::mcp_preview_url(
        &context,
        &member,
        neha::plugin::McpUrlPreviewRequest {
            url: public.url.clone(),
            name: None,
            headers: std::collections::BTreeMap::new(),
            from_public_directory: false,
            directory_query: None,
        },
    )
    .await
    .unwrap();
    let view: neha::plugin::McpUrlPreviewView = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(view.url, public.url);
    assert_eq!(view.name, "drawio");
    assert_eq!(view.version.as_deref(), Some("1.3.0"));
    assert_eq!(
        view.description.as_deref(),
        Some("Create and edit diagrams.")
    );
    assert_eq!(
        view.homepage.as_deref(),
        Some("https://www.drawio.example/")
    );
    assert!(!view.auth_required);
    assert_eq!(view.tool_count, 2);
    assert_eq!(view.tools[0].name, "create_diagram");
    assert_eq!(view.resource_name, None);

    // Name override is validated against MCP server name rules (1..=32 ASCII letters, digits, hyphens).
    let overridden = super::super::mcp_preview_url(
        &context,
        &member,
        neha::plugin::McpUrlPreviewRequest {
            url: public.url.clone(),
            name: Some("my-custom-docs".to_owned()),
            headers: std::collections::BTreeMap::new(),
            from_public_directory: false,
            directory_query: None,
        },
    )
    .await
    .unwrap();
    let overridden: neha::plugin::McpUrlPreviewView =
        serde_json::from_value(overridden.result).unwrap();
    assert_eq!(overridden.name, "my-custom-docs");

    let bad_name = refused(
        super::super::mcp_preview_url(
            &context,
            &member,
            neha::plugin::McpUrlPreviewRequest {
                url: public.url.clone(),
                name: Some("bad name!".to_owned()),
                headers: std::collections::BTreeMap::new(),
                from_public_directory: false,
                directory_query: None,
            },
        )
        .await,
    );
    assert_eq!(bad_name.code(), ErrorCode::InvalidArgument, "{bad_name}");

    // Protected server: Member sees auth_required = true and RFC 9728 metadata without writing state.
    let auth_outcome = super::super::mcp_preview_url(
        &context,
        &member,
        neha::plugin::McpUrlPreviewRequest {
            url: protected.url.clone(),
            name: None,
            headers: std::collections::BTreeMap::new(),
            from_public_directory: false,
            directory_query: None,
        },
    )
    .await
    .unwrap();
    let auth_view: neha::plugin::McpUrlPreviewView =
        serde_json::from_value(auth_outcome.result).unwrap();
    assert!(auth_view.auth_required);
    assert!(auth_view.tools.is_empty());
    assert_eq!(auth_view.tool_count, 0);
    assert_eq!(auth_view.resource_name.as_deref(), Some("Draw"));
    assert!(space.plane.state.read().unwrap().mcps.is_empty());

    // Policy enforcement: when custom MCP URLs are disabled, manual member previews are refused.
    let mut locked = TestSpace::open().await;
    locked.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: None,
        ..PluginsConfig::default()
    });
    let locked_ctx = locked.context();
    let denied = refused(
        super::super::mcp_preview_url(
            &locked_ctx.mcp_env(),
            &member,
            neha::plugin::McpUrlPreviewRequest {
                url: public.url.clone(),
                name: None,
                headers: std::collections::BTreeMap::new(),
                from_public_directory: false,
                directory_query: None,
            },
        )
        .await,
    );
    assert_eq!(denied.code(), ErrorCode::Forbidden, "{denied}");

    // When custom URLs are disabled with an enabled public directory, a
    // spoofed directory claim is refused while an actually offered HTTPS URL passes.
    let offered_url = "https://mcp.drawio.example/mcp";
    let directory = mock_registry_directory(offered_url, json!([]), Some("draw")).await;
    let mut dir_space = TestSpace::open().await;
    dir_space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(directory.base.clone()),
        ..PluginsConfig::default()
    });
    let dir_ctx = dir_space.context();
    let spoofed = refused(
        super::super::mcp_preview_url(
            &dir_ctx.mcp_env(),
            &member,
            neha::plugin::McpUrlPreviewRequest {
                url: "https://spoofed.example/mcp".to_owned(),
                name: None,
                headers: std::collections::BTreeMap::new(),
                from_public_directory: true,
                directory_query: Some("draw".to_owned()),
            },
        )
        .await,
    );
    assert_eq!(spoofed.code(), ErrorCode::Forbidden, "{spoofed}");
    let verified = super::super::mcp_preview_url(
        &dir_ctx.mcp_env(),
        &member,
        neha::plugin::McpUrlPreviewRequest {
            url: offered_url.to_owned(),
            name: None,
            headers: std::collections::BTreeMap::new(),
            from_public_directory: true,
            directory_query: Some("draw".to_owned()),
        },
    )
    .await
    .unwrap();
    let verified: neha::plugin::McpUrlPreviewView =
        serde_json::from_value(verified.result).unwrap();
    assert_eq!(verified.url, offered_url);

    // Public directory entries with fixed safe headers also verify cleanly when
    // the Member forwards those headers.
    let header_url = "https://mcp.headered.example/mcp";
    let header_directory = mock_registry_directory(
        header_url,
        json!([{ "name": "X-Api-Version", "value": "2026-01", "isSecret": false }]),
        Some("headered"),
    )
    .await;
    let mut header_space = TestSpace::open().await;
    header_space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        public_directory_kind: Some(crate::config::PublicDirectoryKind::McpRegistry),
        public_directory_url: Some(header_directory.base.clone()),
        ..PluginsConfig::default()
    });
    let header_ctx = header_space.context();
    let header_ok = super::super::mcp_preview_url(
        &header_ctx.mcp_env(),
        &member,
        neha::plugin::McpUrlPreviewRequest {
            url: header_url.to_owned(),
            name: None,
            headers: std::collections::BTreeMap::from([(
                "X-Api-Version".to_owned(),
                "2026-01".to_owned(),
            )]),
            from_public_directory: true,
            directory_query: Some("headered".to_owned()),
        },
    )
    .await
    .unwrap();
    let header_view: neha::plugin::McpUrlPreviewView =
        serde_json::from_value(header_ok.result).unwrap();
    assert_eq!(header_view.url, header_url);

    // Invalid URLs (query strings, userinfo, non-HTTPS non-loopback) are rejected.
    for invalid in [
        "https://mcp.example.com/mcp?token=secret",
        "https://user:pass@mcp.example.com/mcp",
        "http://mcp.example.com/mcp",
    ] {
        let err = refused(
            super::super::mcp_preview_url(
                &context,
                &member,
                neha::plugin::McpUrlPreviewRequest {
                    url: invalid.to_owned(),
                    name: None,
                    headers: std::collections::BTreeMap::new(),
                    from_public_directory: false,
                    directory_query: None,
                },
            )
            .await,
        );
        assert_eq!(err.code(), ErrorCode::InvalidArgument, "{invalid}: {err}");
    }

    // Outbound SSRF policy refuses private IP endpoints when private endpoints are disallowed.
    let mut strict = TestSpace::open().await;
    strict.update_config(|config| {
        config.policy.security.allow_private_endpoints = false;
    });
    let strict_ctx = strict.context();
    let ssrf = refused(
        super::super::mcp_preview_url(
            &strict_ctx.mcp_env(),
            &member,
            neha::plugin::McpUrlPreviewRequest {
                url: "https://10.0.0.1/mcp".to_owned(),
                name: None,
                headers: std::collections::BTreeMap::new(),
                from_public_directory: false,
                directory_query: None,
            },
        )
        .await,
    );
    assert_eq!(ssrf.code(), ErrorCode::Forbidden, "{ssrf}");
}

#[tokio::test]
async fn an_install_from_a_source_the_admin_did_not_allow_is_refused() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("reports");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"reports","version":"1.2.0","description":"Weekly reports"}"#,
    )
    .unwrap();
    let context = space.context();
    let error = refused(
        super::super::plugin_install(
            &context.plugins_env(),
            &admin,
            Id::new(),
            "install:not-allowed".to_owned(),
            package.display().to_string(),
            "0".repeat(64),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    let listed = super::super::plugin_list(&space.context().plugins_env(), &admin)
        .await
        .expect("the package list reads");
    assert_eq!(listed.result, json!([]));
}
