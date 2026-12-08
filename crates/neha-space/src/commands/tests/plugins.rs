use super::super::*;
use super::test_support::*;

/// The `engines.neha` range a fixture declares when it must support this build.
const CURRENT_ENGINES: &str = concat!(">=", env!("CARGO_PKG_VERSION"));

#[tokio::test]
async fn members_list_installed_packages() {
    let space = TestSpace::open().await;
    let context = space.context();

    let admin = account(true);
    let (plugin, _) = space.install_package(admin.id, "reports").await;
    let listed = plugin_list(&context, &admin).unwrap();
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
        }])
    );
    assert_eq!(
        plugin_list(&context, &account(false)).unwrap().result,
        listed.result
    );
    assert_eq!(space.state.read().unwrap().plugins[0].source_identity, None);
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    let replayed = std::sync::RwLock::new(crate::state::HotControlState::default());
    super::super::apply(&replayed, &page.events).unwrap();
    assert_eq!(replayed.read().unwrap().plugins[0].source_identity, None);
}

#[tokio::test]
async fn only_the_admin_offers_a_package() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, _) = space.install_package(admin.id, "reports").await;
    let context = space.context();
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
    assert!(!space.state.read().unwrap().plugins[0].enabled);

    // Disabling it again appends nothing and answers the same.
    let cursor = space.store.last_seq().await.unwrap();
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
    assert_eq!(space.store.last_seq().await.unwrap(), cursor);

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
    assert!(space.state.read().unwrap().plugins[0].enabled);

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
    assert_eq!(space.state.read().unwrap().plugins.len(), 1);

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
    assert!(space.state.read().unwrap().plugins.is_empty());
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let context = space.context();
    let installed = super::super::plugin_install(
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
    };
    (package, config)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_admin_previews_a_package_without_installing_it() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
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
    assert!(space.state.read().unwrap().plugins.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_install_refuses_a_package_this_neha_version_is_outside() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, "^9.0.0");
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);

    let preview = super::super::plugin_preview(&context, &admin, package.display().to_string())
        .await
        .unwrap();
    assert_eq!(preview.result["compatible"], json!(false));

    let error = refused(
        super::super::plugin_install(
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
    assert!(
        error.to_string().contains("supports Neha ^9.0.0"),
        "{error}"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_package_page_states_the_installed_package_and_what_it_brought() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);

    let installed = super::super::plugin_install(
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
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);

    let installed = super::super::plugin_install(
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
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    let installed = super::super::plugin_install(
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
    let tampered =
        crate::plugins::encode_stored_archive(&files, &std::collections::BTreeSet::new()).unwrap();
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
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    let installed = super::super::plugin_install(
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
    let storage = crate::config::S3Storage {
        bucket: "neha".to_owned(),
        region: "us-east-1".to_owned(),
        prefix: "offline".to_owned(),
        endpoint: "http://127.0.0.1:1".to_owned(),
        profile: None,
        virtual_host: false,
        sse_kms_key_id: None,
    };
    let remote = crate::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
    let mut context = space.context();
    context.blobs = &remote;

    let error = refused(super::super::plugin_detail(&context, &admin, plugin).await);
    assert_eq!(error.code(), ErrorCode::Unavailable);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_start_imports_a_legacy_package_but_a_later_missing_object_stays_missing() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    let installed = super::super::plugin_install(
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
    let object = space
        .home
        .blobs_dir()
        .join("plugins")
        .join(format!("{digest}.tar.gz"));
    let archive = std::fs::read(&object).unwrap();
    std::fs::remove_file(&object).unwrap();
    let legacy = space.home.plugins_dir().join(format!("reports@{digest}"));
    let files = crate::plugins::read_directory(&package, &mut Vec::new()).unwrap();
    for (path, bytes) in files {
        let target = legacy.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, bytes).unwrap();
    }

    super::super::migrate_installed_packages(&space.home, &space.state, &space.blobs).await;
    assert_eq!(std::fs::read(&object).unwrap(), archive);
    std::fs::remove_file(&object).unwrap();

    let error = refused(super::super::plugin_detail(&context, &admin, plugin).await);
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert!(
        !object.exists(),
        "a normal read never recreates a missing object"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_start_without_legacy_packages_reads_no_archive_bodies() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let reads = space.blobs.plugin_archive_reads();
    let stats = space.blobs.plugin_archive_stats();

    super::super::migrate_installed_packages(&space.home, &space.state, &space.blobs).await;

    assert_eq!(space.blobs.plugin_archive_reads(), reads);
    assert_eq!(space.blobs.plugin_archive_stats(), stats);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_start_checks_an_existing_legacy_candidate_by_metadata_only() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let digest = installed.result["digest"].as_str().unwrap();
    std::fs::create_dir_all(space.home.plugins_dir().join(format!("reports@{digest}"))).unwrap();
    let reads = space.blobs.plugin_archive_reads();
    let stats = space.blobs.plugin_archive_stats();

    super::super::migrate_installed_packages(&space.home, &space.state, &space.blobs).await;

    assert_eq!(space.blobs.plugin_archive_reads(), reads);
    assert_eq!(space.blobs.plugin_archive_stats(), stats + 1);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_preview_states_what_the_install_would_skip() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    super::super::plugin_install(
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
        preview_skipped
            .iter()
            .any(|line| line.as_str().unwrap().contains("already holds that name")),
        "{preview_skipped:?}"
    );

    let installed = super::super::plugin_install(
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
    space.config.plugins = config;
    let context = space.context();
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
        super::super::plugin_install(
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
    assert!(
        error.to_string().contains("changed since it was read"),
        "{error}"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    let published =
        std::fs::read_dir(space.home.plugins_dir()).map_or(0, |entries| entries.count());
    assert_eq!(published, 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_page_does_not_link_a_homepage_that_is_too_long() {
    let mut space = TestSpace::open().await;
    let (package, config) = page_source(&mut space, CURRENT_ENGINES);
    space.config.plugins = config;
    let context = space.context();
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
            .any(|line| line.as_str().unwrap().contains("does not link it")),
        "{skipped:?}"
    );

    let installed = super::super::plugin_install(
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
        bounded.last().unwrap().contains("more skipped parts"),
        "{bounded:?}"
    );
    let long = super::super::bound_skipped(vec!["x".repeat(1_000)]);
    assert!(long[0].len() <= super::super::MAX_REPORT_SKIPPED_LINE_BYTES + '…'.len_utf8());
}

#[test]
fn a_page_drops_images_that_would_outgrow_its_frame() {
    let page = |description: String, icon: Option<String>, preview: Option<String>| {
        super::super::PackageView {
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
    space.config.plugins = config;
    let context = space.context();
    let admin = account(true);
    let member = account(false);

    let installed = super::super::plugin_install(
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
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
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
        let state = space.state.read().unwrap();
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
        crate::blobs::digest(b"printf hi"),
        sha256,
        "the record names the script's bytes"
    );
    assert_eq!(space.blobs.get(&sha256).await.unwrap(), b"printf hi");

    // The record holds exactly the events the answer's ids name, in order.
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let context = space.context();
    let admin = account(true);

    let preview = super::super::plugin_preview(&context, &admin, source.clone())
        .await
        .unwrap();
    assert_eq!(preview.result["source"], json!(source));
    assert_eq!(preview.result["compatible"], json!(true));
    let installed = super::super::plugin_install(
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
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    let installation = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::PluginInstalled)
        .unwrap();
    assert_eq!(installation.data["source_identity"], json!(identity));
    assert_eq!(
        space.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(identity.as_str())
    );
}

/// Writes a package that brings an HTTP server, a stdio server, and an
/// invalid stdio entry, and answers its directory.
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
                "args": ["--data", "${PLUGIN_DATA}/work"],
                "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
                "cwd": "${PLUGIN_DATA}/work",
            },
            "remote": {"type": "streamable-http", "url": "https://example.com/mcp"},
            "broken": {"type": "stdio", "command": "../bin/broken"},
        },
    });
    std::fs::write(package.join("mcp.json"), mcp.to_string()).unwrap();

    package
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_admin_installs_a_package_with_a_stdio_server() {
    let mut space = TestSpace::open().await;
    let package = write_stdio_package_source(&space);
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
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
    assert_eq!(installed.result["name"], json!("stdio.tools"));
    // The contract skips a stdio server a machine cannot sandbox. A Linux
    // machine whose sandbox cannot start a process reports the skip instead
    // of registering a server that can never run; the HTTP server still
    // installs.
    if !crate::stdio::sandbox_smoke() {
        let servers = installed.result["servers"].as_array().unwrap();
        assert_eq!(servers.len(), 1, "{:?}", installed.result["servers"]);
        assert_eq!(servers[0]["name"], json!("stdio-tools-remote"));
        assert_eq!(servers[0]["transport"], json!("streamable-http"));
        let skipped = installed.result["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(
            skipped.iter().all(|report| report
                .as_str()
                .is_some_and(|report| report.contains("cannot sandbox a stdio server"))),
            "{skipped:?}"
        );
        assert!(
            !space.home.plugin_data_dir("stdio.tools").is_dir(),
            "a package with no registered stdio server leaves no data directory"
        );
        let state = space.state.read().unwrap();
        assert_eq!(state.mcps.len(), 1, "only the HTTP server is registered");
        assert_eq!(state.mcps[0].name, "stdio-tools-remote");
        return;
    }
    // A package that brings both transports registers both servers, and
    // the invalid stdio entry is skipped with a report.
    let servers = installed.result["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2, "{:?}", installed.result["servers"]);
    assert_eq!(servers[0]["name"], json!("stdio-tools-local"));
    assert_eq!(servers[0]["transport"], json!("stdio"));
    assert_eq!(servers[0]["command"], json!("./bin/server"));
    assert!(servers[0].get("url").is_none(), "a stdio row names no url");
    assert_eq!(servers[1]["name"], json!("stdio-tools-remote"));
    assert_eq!(servers[1]["transport"], json!("streamable-http"));
    assert_eq!(servers[1]["url"], json!("https://example.com/mcp"));
    let skipped = installed.result["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].as_str().unwrap().contains("`broken`"));

    // The data directory a stdio server writes its state under exists
    // before the record names the server.
    assert!(space.home.plugin_data_dir("stdio.tools").is_dir());

    // The projection keeps the transport's fields: an HTTP address, or a
    // launch configuration relative to the roots the launch resolves.
    let (local, remote) = {
        let state = space.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        let view = &state.plugins[0];
        assert_eq!(view.servers.len(), 2);
        let local = state.mcp(view.servers[0]).unwrap().clone();
        let remote = state.mcp(view.servers[1]).unwrap().clone();
        (local, remote)
    };
    assert_eq!(local.name, "stdio-tools-local");
    assert_eq!(local.transport(), neha::record::McpTransport::Stdio);
    assert_eq!(local.url, None);
    assert_eq!(local.scope, neha::record::McpScope::Space);
    assert_eq!(local.plugin, Some(plugin));
    assert_eq!(local.command.as_deref(), Some("./bin/server"));
    assert_eq!(local.args, ["--data", "${PLUGIN_DATA}/work"]);
    assert_eq!(
        local.env.get("CONFIG").map(String::as_str),
        Some("${PLUGIN_ROOT}/config.json")
    );
    assert_eq!(local.cwd.as_deref(), Some("work"));
    assert!(local.data_cwd);
    assert_eq!(local.by, admin.id);
    assert_eq!(remote.url.as_deref(), Some("https://example.com/mcp"));
    assert_eq!(
        remote.transport(),
        neha::record::McpTransport::StreamableHttp
    );

    // The record holds one `neha.mcp.server.added` per server, and the
    // stdio event carries no address and leaves the placeholders for the
    // launch to expand.
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    let added: Vec<_> = page
        .events
        .iter()
        .filter(|event| event.kind == EventKind::McpServerAdded)
        .collect();
    assert_eq!(added.len(), 2);
    assert_eq!(added[0].data["server"], json!(local.server));
    assert_eq!(added[0].data["command"], json!("./bin/server"));
    assert_eq!(added[0].data["cwd"], json!("work"));
    assert_eq!(added[0].data["data_cwd"], json!(true));
    assert!(added[0].data.get("url").is_none(), "{:?}", added[0].data);
    assert_eq!(
        added[0].data["env"],
        json!({"CONFIG": "${PLUGIN_ROOT}/config.json"})
    );
    assert_eq!(added[1].data["url"], json!("https://example.com/mcp"));

    // A different stdio command is a different server: its id, credential,
    // Bot bindings, and Approval Rules do not follow the new executable.
    space
        .secrets
        .store_mcp_credential(local.server, None, "old-stdio-token")
        .await
        .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        json!({
            "$schema": crate::plugins::MCP_SCHEMA,
            "mcpServers": {
                "local": {
                    "type": "stdio",
                    "command": "node",
                    "args": ["--new"],
                    "env": {"NEW": "yes"},
                },
                "remote": {"type": "streamable-http", "url": "https://example.com/mcp"},
                "broken": {"type": "stdio", "command": "../bin/broken"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let upgraded = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "upgrade-stdio".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let local_v2: Id =
        serde_json::from_value(upgraded.result["servers"][0]["server"].clone()).unwrap();
    assert_eq!(upgraded.result["plugin"], json!(plugin));
    assert_ne!(local_v2, local.server);
    assert_eq!(upgraded.result["servers"][0]["command"], json!("node"));
    {
        let state = space.state.read().unwrap();
        assert!(state.mcp(local.server).is_none());
        let updated = state.mcp(local_v2).unwrap();
        assert_eq!(updated.command.as_deref(), Some("node"));
        assert_eq!(updated.args, ["--new"]);
        assert_eq!(updated.env.get("NEW").map(String::as_str), Some("yes"));
        assert!(!updated.env.contains_key("CONFIG"));
        assert_eq!(updated.cwd, None);
        assert!(!updated.data_cwd);
    }
    assert_eq!(
        space
            .secrets
            .mcp_credential(local.server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space.secrets.mcp_credential(local_v2, None).await.unwrap(),
        None
    );
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::McpServerRemoved && event.data["server"] == json!(local.server)
    }));
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::McpServerAdded
            && event.data["server"] == json!(local_v2)
            && event.data["command"] == json!("node")
    }));

    // Environment and working-directory changes also name a different stdio
    // server even when the command and arguments stay the same.
    space
        .secrets
        .store_mcp_credential(local_v2, None, "second-stdio-token")
        .await
        .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        json!({
            "$schema": crate::plugins::MCP_SCHEMA,
            "mcpServers": {
                "local": {
                    "type": "stdio",
                    "command": "node",
                    "args": ["--new"],
                    "env": {"NEW": "changed"},
                    "cwd": "${PLUGIN_DATA}/work",
                },
                "remote": {"type": "streamable-http", "url": "https://example.com/mcp"},
                "broken": {"type": "stdio", "command": "../bin/broken"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let upgraded_again = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "upgrade-stdio-env".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let local_v3: Id =
        serde_json::from_value(upgraded_again.result["servers"][0]["server"].clone()).unwrap();
    assert_ne!(local_v3, local_v2);
    {
        let state = space.state.read().unwrap();
        assert!(state.mcp(local_v2).is_none());
        let updated = state.mcp(local_v3).unwrap();
        assert_eq!(updated.command.as_deref(), Some("node"));
        assert_eq!(updated.args, ["--new"]);
        assert_eq!(updated.env.get("NEW").map(String::as_str), Some("changed"));
        assert_eq!(updated.cwd.as_deref(), Some("work"));
        assert!(updated.data_cwd);
    }
    assert_eq!(
        space.secrets.mcp_credential(local_v2, None).await.unwrap(),
        None
    );
    assert_eq!(
        space.secrets.mcp_credential(local_v3, None).await.unwrap(),
        None
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_containerized_space_refuses_stdio_install_and_keeps_http_packages_working() {
    let mut space = TestSpace::open().await;
    let stdio = write_stdio_package_source(&space);
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", stdio.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    space.config.policy.security.allow_stdio_mcp = false;
    let admin = account(true);
    let context = space.context();

    let preview =
        refused(super::super::plugin_preview(&context, &admin, stdio.display().to_string()).await);
    assert_eq!(preview.code(), ErrorCode::InvalidArgument);
    assert!(
        preview
            .to_string()
            .contains("Local or non-containerized Standalone")
    );
    let install = refused(
        super::super::plugin_install(
            &context,
            &admin,
            Id::new(),
            "install-stdio".to_owned(),
            stdio.display().to_string(),
            None,
        )
        .await,
    );
    assert_eq!(install.code(), ErrorCode::InvalidArgument);
    assert!(
        install
            .to_string()
            .contains("Local or non-containerized Standalone")
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(space.store.last_seq().await.unwrap() == Seq::ZERO);

    let http = write_package_source(&space, "1.0.0");
    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install-http".to_owned(),
        http.display().to_string(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        installed.result["servers"][0]["transport"],
        json!("streamable-http")
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_package_stdio_working_directory_is_checked_against_the_published_roots() {
    if !crate::stdio::sandbox_smoke() {
        eprintln!(
            "skipping the package working directory test: this machine cannot start a \
             sandboxed process"
        );
        return;
    }
    let mut space = TestSpace::open().await;
    let package = space.home.root().join("packages").join("cwd");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"cwd.tools\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    // The real roots are `plugins/cwd.tools@{digest}` and
    // `plugin-data/cwd.tools`, both several components below the Space's
    // home. The contained expression is inside the data root only because
    // the second placeholder contributes those components; the escaping
    // one adds one `..` beyond that count.
    let home_components = space
        .home
        .root()
        .components()
        .filter(|component| matches!(component, std::path::Component::Normal(_)))
        .count();
    let escaping = format!(
        "${{PLUGIN_DATA}}/${{PLUGIN_ROOT}}/{}x",
        "../".repeat(home_components + 3)
    );
    let mcp = json!({
        "$schema": crate::plugins::MCP_SCHEMA,
        "mcpServers": {
            "contained": {
                "type": "stdio",
                "command": "node",
                "cwd": "${PLUGIN_DATA}/${PLUGIN_ROOT}/../../work",
            },
            "escaping": {
                "type": "stdio",
                "command": "node",
                "cwd": escaping,
            },
        },
    });
    std::fs::write(package.join("mcp.json"), mcp.to_string()).unwrap();
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();

    // The contained directory registers; only the escaping server is
    // skipped, with a fixed report that repeats no path.
    let servers = installed.result["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1, "{:?}", installed.result["servers"]);
    assert_eq!(servers[0]["name"], json!("cwd-tools-contained"));
    assert_eq!(servers[0]["transport"], json!("stdio"));
    let skipped: Vec<&str> = installed.result["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(
        skipped[0].contains("`escaping`") && skipped[0].contains("`cwd`"),
        "{skipped:?}"
    );
    assert!(
        !skipped[0].contains("${") && !skipped[0].contains(".."),
        "the fixed report names no path: {skipped:?}"
    );

    // The record keeps the symbolic expression, and resolving it with the
    // roots the install published starts the server inside the data
    // directory.
    let plugin_root = crate::plugins::planned_package_root();
    let plugin_data = space.home.plugin_data_dir("cwd.tools");
    let recorded = {
        let state = space.state.read().unwrap();
        assert_eq!(state.mcps.len(), 1, "only the contained server registers");
        state.mcps[0]
            .stdio()
            .expect("the registered server is a stdio server")
    };
    assert_eq!(recorded.cwd.as_deref(), Some("${PLUGIN_ROOT}/../../work"));
    assert!(recorded.data_cwd);
    assert_eq!(recorded.command, "node");
    let cwd = super::super::recorded_working_directory(&recorded, &plugin_root, &plugin_data)
        .expect("the recorded directory resolves against the published roots");
    assert!(cwd.starts_with(&plugin_data), "{cwd:?}");
    assert!(cwd.ends_with("work"), "{cwd:?}");
}

/// The permissions of one file, as the install left them.
#[cfg(target_os = "linux")]
fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Extracts one installed archive exactly as a stdio launch does.
#[cfg(target_os = "linux")]
async fn materialized_package(
    space: &TestSpace,
    digest: &str,
) -> (
    std::path::PathBuf,
    std::sync::Arc<crate::plugins::PackageExtraction>,
) {
    let bytes = space.blobs.get_plugin_archive(digest).await.unwrap();
    let files = crate::plugins::decode_stored_archive(&bytes).unwrap();
    let package = crate::plugins::validate(&files).unwrap();
    crate::plugins::materialize_package(
        &files,
        &crate::plugins::package_executable_paths(&package.servers),
    )
    .unwrap()
}

/// Writes a package that carries an executable `bin/server.sh`, another
/// executable-looking file, and a plain file, and answers its directory.
///
/// A package source has no file modes of its own: `bin/server.sh` and
/// `bin/helper.sh` are written executable in the source directory, as a
/// tar would carry them, and only the stdio command decides which one the
/// install publishes as a program.
#[cfg(target_os = "linux")]
fn write_bundled_executable_package_source(
    space: &TestSpace,
    name: &str,
    command: &str,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let package = space
        .home
        .root()
        .join("packages")
        .join(name.replace('.', "-"));
    std::fs::create_dir_all(package.join("bin")).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        format!(
            "{{\"$schema\":\"{}\",\"name\":\"{name}\"}}",
            crate::plugins::PLUGIN_SCHEMA
        ),
    )
    .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        json!({
            "$schema": crate::plugins::MCP_SCHEMA,
            "mcpServers": {"local": {"type": "stdio", "command": command}},
        })
        .to_string(),
    )
    .unwrap();
    for (path, mode) in [
        ("bin/server.sh", 0o755),
        ("bin/helper.sh", 0o755),
        ("config.json", 0o644),
    ] {
        let target = package.join(path);
        std::fs::write(&target, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    package
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_install_stores_a_package_stdio_command_as_an_executable() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let package = write_bundled_executable_package_source(&space, "exec.tools", "./bin/server.sh");
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let context = space.context();

    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let digest = installed.result["digest"].as_str().unwrap().to_owned();
    let (published, _extraction) = materialized_package(&space, &digest).await;
    assert_eq!(
        mode_of(&published.join("bin").join("server.sh")),
        0o700,
        "the package's stdio command is published executable"
    );
    assert_eq!(
        mode_of(&published.join("bin").join("helper.sh")),
        0o600,
        "another executable-looking file the package carries stays private"
    );
    assert_eq!(
        mode_of(&published.join("config.json")),
        0o600,
        "an ordinary package file stays private"
    );
    // The command the install publishes resolves to the executable file.
    assert_eq!(
        crate::stdio::resolve_command("./bin/server.sh", &published).unwrap(),
        published.join("bin").join("server.sh")
    );
    // When this machine can launch one, the projected server names that
    // same command.
    if let Some(server) = installed.result["servers"]
        .as_array()
        .and_then(|servers| servers.first())
    {
        assert_eq!(server["command"], json!("./bin/server.sh"));
        assert_eq!(
            crate::stdio::resolve_command(server["command"].as_str().unwrap(), &published).unwrap(),
            published.join("bin").join("server.sh")
        );
    }

    // A bare-name command names a program this machine provides: the
    // install marks no package file executable for it.
    let bare = write_bundled_executable_package_source(&space, "bare.tools", "node");
    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        bare.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let digest = installed.result["digest"].as_str().unwrap().to_owned();
    let (published, _extraction) = materialized_package(&space, &digest).await;
    for path in ["bin/server.sh", "bin/helper.sh"] {
        assert_eq!(
            mode_of(&published.join(path)),
            0o600,
            "a bare command marks no package file executable: {path}"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn installing_a_package_again_replaces_it() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();
    let first = super::super::plugin_install(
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
    let first_archive = space.blobs.get_plugin_archive(&first_digest).await.unwrap();

    // The same package at a new version is a new digest: it replaces the
    // package the Space holds under that name.
    write_package_source(&space, "2.0.0");
    let second = super::super::plugin_install(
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
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive,
        "the File store keeps the replaced package's immutable archive"
    );
    {
        let state = space.state.read().unwrap();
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

    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();
    let first = super::super::plugin_install(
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
    let before_seq = space.store.last_seq().await.unwrap();

    write_package_source(&space, "1.1.0");
    let older = super::super::plugin_install(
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
    assert!(space.store.last_seq().await.unwrap() > before_seq);

    write_package_source(&space, "1.3.0");
    let upgraded = super::super::plugin_install(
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
    let same = super::super::plugin_install(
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
    let unversioned = super::super::plugin_install(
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
    let versioned = super::super::plugin_install(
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
    let command = Id::new();
    let (reached, release) = super::super::plugins::rule_cleanup_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &context,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = reached.notified() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    assert!(
        space.approvals.try_lock().is_err(),
        "the package removal holds the rule-change lock while paused"
    );
    let mut rule_remove = Box::pin(super::super::rule_remove(
        &context,
        &admin,
        Id::new(),
        "rule-remove".to_owned(),
        rule,
    ));
    assert!(futures_util::poll!(&mut rule_remove).is_pending());
    release.notify_one();
    let (removed, rule_result) = tokio::join!(remove, rule_remove);
    removed.unwrap();
    assert_eq!(refused(rule_result).code(), ErrorCode::NotFound);

    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    assert_eq!(
        page.events
            .iter()
            .filter(|event| {
                event.kind == EventKind::RuleRemoved && event.data["rule"] == json!(rule)
            })
            .count(),
        1
    );
    let mut replayed = State::default();
    space.store.replay(&mut replayed).await.unwrap();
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
    let command = Id::new();
    let (reached, release) = super::super::plugins::rule_cleanup_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &context,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = reached.notified() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    assert!(space.approvals.try_lock().is_err());
    let mut rule_add = Box::pin(super::super::rule_add(
        super::super::CommandEnvelope {
            context: &context,
            account: &admin,
            command_id: Id::new(),
            fingerprint: "rule-add".to_owned(),
        },
        bot,
        neha::record::RuleEffect::Allow,
        super::super::approvals::RuleInput {
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: Some("weekly-tools-docs".to_owned()),
        },
    ));
    assert!(futures_util::poll!(&mut rule_add).is_pending());
    release.notify_one();
    let (removed, rule_result) = tokio::join!(remove, rule_add);
    removed.unwrap();
    refused(rule_result);

    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    assert!(
        page.events
            .iter()
            .all(|event| event.kind != EventKind::RuleAdded)
    );
    let mut replayed = State::default();
    space.store.replay(&mut replayed).await.unwrap();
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
    let command = Id::new();
    let (reached, release) = super::super::plugins::remove_role_pause::pause_for_test(command);
    let mut remove = Box::pin(super::super::plugin_remove(
        &context,
        &admin,
        command,
        "remove".to_owned(),
        plugin,
    ));
    tokio::select! {
        _ = reached.notified() => {}
        _ = &mut remove => panic!("the package removal did not pause"),
    }
    super::super::user_set_role(
        &context,
        &owner,
        Id::new(),
        "demote".to_owned(),
        admin.id,
        neha::role::Role::Member,
    )
    .await
    .unwrap();
    release.notify_one();
    assert_eq!(refused(remove.await).code(), ErrorCode::Forbidden);

    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
    let state = space.state.read().unwrap();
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
    for index in 0..(crate::state::MAX_MCP_SERVERS - 1) {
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let context = space.context();
    let preview = super::super::plugin_preview(&context, &admin, source.clone())
        .await
        .unwrap();
    assert_eq!(preview.result["servers"].as_array().unwrap().len(), 1);
    assert_eq!(preview.result["skipped"], json!([]));
    let installed = super::super::plugin_install(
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
        space.state.read().unwrap().mcps.len(),
        crate::state::MAX_MCP_SERVERS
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();
    let first = super::super::plugin_install(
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
            .secrets
            .store_mcp_credential(server, None, "space-token")
            .await
            .unwrap();
        space
            .secrets
            .store_mcp_credential(server, Some(user), "user-token")
            .await
            .unwrap();
    }
    let first_digest = first.result["digest"].as_str().unwrap().to_owned();
    let first_archive = space.blobs.get_plugin_archive(&first_digest).await.unwrap();
    let first_page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
    let second = super::super::plugin_install(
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
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive,
        "the old digest stays in the File store"
    );
    assert!(
        !space
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap()
            .is_empty(),
        "the new digest is stored"
    );

    let (script_sha256, reference_sha256, asset_sha256) = {
        let state = space.state.read().unwrap();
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
        space.blobs.get(&script_sha256).await.unwrap(),
        b"printf 'summarize-2.0.0'"
    );
    assert_eq!(
        space.blobs.get(&reference_sha256).await.unwrap(),
        b"summarize runbook 2.0.0"
    );
    assert_eq!(
        space.blobs.get(&asset_sha256).await.unwrap(),
        b"<svg>summarize-2.0.0</svg>"
    );
    for server in [reports, stable, legacy, reports_new, extra] {
        assert_eq!(
            space.secrets.mcp_credential(server, None).await.unwrap(),
            if server == stable {
                Some("space-token".to_owned())
            } else {
                None
            }
        );
        assert_eq!(
            space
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

    let page = space.store.events_from(Seq::ZERO, 1_000).await.unwrap();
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
        let state = space.state.read().unwrap();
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
    let mut replayed = State::default();
    space.store.replay(&mut replayed).await.unwrap();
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
    let third = super::super::plugin_install(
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
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap()
            .is_empty(),
        "the previous digest stays in the File store"
    );
    {
        let state = space.state.read().unwrap();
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
        space.secrets.mcp_credential(stable, None).await.unwrap(),
        Some("space-token".to_owned())
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(stable, Some(user))
            .await
            .unwrap(),
        Some("user-token".to_owned())
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(reports_new, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(reports_latest, None)
            .await
            .unwrap(),
        None
    );

    // Uninstall reads the latest update, removes every current server's
    // credentials and all remaining rules, and a retry writes nothing.
    let third_digest = third.result["digest"].as_str().unwrap().to_owned();
    let third_archive = space.blobs.get_plugin_archive(&third_digest).await.unwrap();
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
        space.blobs.get_plugin_archive(&third_digest).await.unwrap(),
        third_archive
    );
    {
        let state = space.state.read().unwrap();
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
            space.secrets.mcp_credential(server, None).await.unwrap(),
            None
        );
        assert_eq!(
            space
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let first = super::super::plugin_install(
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
        .secrets
        .store_mcp_credential(old_server, None, "old-source-token")
        .await
        .unwrap();

    // The same bytes from a different source are a different contribution:
    // none of the old component identities or their authority may carry over.
    let other = package.with_file_name("weekly-other");
    std::fs::rename(&package, &other).unwrap();
    let second = super::super::plugin_install(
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
        let state = space.state.read().unwrap();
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
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(new_server, None)
            .await
            .unwrap(),
        None
    );
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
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
        .secrets
        .store_mcp_credential(old_server, None, "legacy-token")
        .await
        .unwrap();

    let context = space.context();
    let upgraded = super::super::plugin_install(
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
        space.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(identity.as_str())
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(new_server, None)
            .await
            .unwrap(),
        None
    );
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::PluginUpdated && event.data["source_identity"] == json!(identity)
    }));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_new_command_retry_and_uninstall_clean_the_packages_full_credential_history() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, old_server, package) = install_one_server_package(&mut space, admin.id).await;
    let old_digest = space.state.read().unwrap().plugins[0].digest.clone();
    let old_archive = space.blobs.get_plugin_archive(&old_digest).await.unwrap();
    space
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    write_upgrade_package_source(&space, "2.0.0", json!({}), &[]);
    let context = space.context();
    let source = package.display().to_string();
    let upgraded = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "upgrade".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(upgraded.result["plugin"], json!(plugin));
    assert_eq!(
        space.blobs.get_plugin_archive(&old_digest).await.unwrap(),
        old_archive
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    let current_digest = upgraded.result["digest"].as_str().unwrap().to_owned();
    let current_archive = space
        .blobs
        .get_plugin_archive(&current_digest)
        .await
        .unwrap();

    // Simulate a cleanup that stopped after the upgrade commit. A fresh
    // command id installing the same bytes must still find the old server in
    // the stable plugin id's history.
    space
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    let retry = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "retry-new-command".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    assert_eq!(retry.result["plugin"], json!(plugin));
    assert_eq!(
        space.blobs.get_plugin_archive(&old_digest).await.unwrap(),
        old_archive
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        space
            .blobs
            .get_plugin_archive(&current_digest)
            .await
            .unwrap(),
        current_archive
    );

    // Uninstall reads the same complete history, not only the latest update.
    space
        .secrets
        .store_mcp_credential(old_server, None, "old-token")
        .await
        .unwrap();
    super::super::plugin_remove(&context, &admin, Id::new(), "remove".to_owned(), plugin)
        .await
        .unwrap();
    assert_eq!(
        space.blobs.get_plugin_archive(&old_digest).await.unwrap(),
        old_archive
    );
    assert_eq!(
        space
            .blobs
            .get_plugin_archive(&current_digest)
            .await
            .unwrap(),
        current_archive
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(old_server, None)
            .await
            .unwrap(),
        None
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn upgrading_after_a_standalone_skill_removal_cleans_its_old_rule() {
    let mut space = TestSpace::open().await;
    let package = write_upgrade_package_source(
        &space,
        "1.0.0",
        json!({}),
        &[("summarize", "Old summary.", "Old body.")],
    );
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();
    let installed = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "install".to_owned(),
        source.clone(),
        None,
    )
    .await
    .unwrap();
    let plugin: Id = serde_json::from_value(installed.result["plugin"].clone()).unwrap();
    let old_skill: Id =
        serde_json::from_value(installed.result["skills"][0]["skill"].clone()).unwrap();
    let bots = bind_upgrade_components(&space, admin.id, &[], &[old_skill]).await;
    super::super::skill_remove(
        &context,
        &admin,
        Id::new(),
        "remove-skill".to_owned(),
        old_skill,
    )
    .await
    .unwrap();
    assert_eq!(space.state.read().unwrap().rules.len(), 2);

    write_upgrade_package_source(
        &space,
        "2.0.0",
        json!({}),
        &[("summarize", "New summary.", "New body.")],
    );
    let upgraded = super::super::plugin_install(
        &context,
        &admin,
        Id::new(),
        "upgrade".to_owned(),
        source,
        None,
    )
    .await
    .unwrap();
    let new_skill: Id =
        serde_json::from_value(upgraded.result["skills"][0]["skill"].clone()).unwrap();
    assert_ne!(new_skill, old_skill);
    {
        let state = space.state.read().unwrap();
        assert!(state.skill(old_skill).is_none());
        assert!(state.skill(new_skill).is_some());
        assert!(
            state.rules.is_empty(),
            "the missing skill's rules are removed"
        );
        for bot in &bots {
            assert!(state.bots[bot].skills.is_empty());
        }
    }
    super::super::plugin_remove(&context, &admin, Id::new(), "remove".to_owned(), plugin)
        .await
        .unwrap();
    assert!(space.state.read().unwrap().skills.is_empty());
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
    space.config.plugins = PluginsConfig {
        sources: vec![format!("{}/", package.parent().unwrap().display())],
        indexes: Vec::new(),
        builtin_index: true,
    };
    let context = space.context();
    let source = package.display().to_string();
    let first = super::super::plugin_install(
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
    let upgraded = super::super::plugin_install(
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
        let state = space.state.read().unwrap();
        assert!(state.mcp(server).is_none());
        assert!(state.skill(skill).is_some());
        assert_eq!(state.rules.len(), 1);
        assert_eq!(state.rules[0].rule, skill_rule);
    }
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
        .store
        .append(AppendRequest::new(Id::new(), "existing".to_owned(), drafts))
        .await
        .unwrap();

    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let installed = super::super::plugin_install(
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
    let state = space.state.read().unwrap();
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
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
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
    let state = space.state.read().unwrap();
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
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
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
    let state = space.state.read().unwrap();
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
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();

    let installed = super::super::plugin_install(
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
    let state = space.state.read().unwrap();
    assert!(state.mcps.is_empty(), "no MCP server entered the record");
    assert_eq!(state.skills.len(), 1, "the package's skill still installs");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_install_stores_one_reusable_archive_and_no_local_package_directory() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();

    let first = super::super::plugin_install(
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
    let archive = space.blobs.get_plugin_archive(&digest).await.unwrap();
    assert!(!archive.is_empty());

    // The same bytes install again: the named object is reused.
    let second = super::super::plugin_install(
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
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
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
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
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
        super::super::plugin_install(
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
        space.store.command(command).await.unwrap().is_none(),
        "a failed archive write records no command"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(!space.home.plugins_dir().exists());

    // With the blocking file gone, the same command installs.
    std::fs::remove_file(&blocked).unwrap();
    let installed = super::super::plugin_install(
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
            .blobs
            .get_plugin_archive(&digest)
            .await
            .unwrap()
            .is_empty(),
        "the retry stores the package's bytes"
    );
}

#[tokio::test]
async fn a_replayed_removal_finishes_the_cleanup_it_recorded() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, digest, server) = space.install_package_with_server(admin.id, "reports").await;
    space
        .blobs
        .put_plugin_archive(&digest, b"archive")
        .await
        .unwrap();
    space
        .secrets
        .store_mcp_credential(server, None, "space-token")
        .await
        .unwrap();
    // A removal that wrote its event and answer but stopped before it
    // cleaned the Vault: begin from what the record holds.
    let command = Id::new();
    let result = json!({"plugin": plugin, "name": "reports", "user": admin.id});
    space
        .record(
            command,
            "remove",
            vec![EventDraft::new(
                EventKind::PluginRemoved,
                Author::User(admin.id),
                json!({"plugin": plugin}),
            )],
            result.clone(),
        )
        .await;

    let context = space.context();
    let replayed =
        super::super::plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
            .await
            .unwrap();

    assert_eq!(replayed.result, result, "the recorded answer is the answer");
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    assert_eq!(
        space.secrets.mcp_credential(server, None).await.unwrap(),
        None,
        "the Vault credential of a removed server leaves"
    );
    assert_eq!(
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
        b"archive",
        "the immutable package archive stays in the File store"
    );
}

#[tokio::test]
async fn a_replay_warns_again_while_the_cleanup_still_fails() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, _digest, _server) = space.install_package_with_server(admin.id, "reports").await;
    // The Vault cannot discard the credential while its table is unavailable.
    space.block_secrets().await;

    // A removal whose recorded answer already warned about its cleanup.
    let command = Id::new();
    let recorded = json!({
        "plugin": plugin,
        "name": "reports",
        "user": admin.id,
        "cleanup": "incomplete: an earlier attempt",
    });
    space
        .record(
            command,
            "remove",
            vec![EventDraft::new(
                EventKind::PluginRemoved,
                Author::User(admin.id),
                json!({"plugin": plugin}),
            )],
            recorded.clone(),
        )
        .await;
    let context = space.context();

    // The replay answers what the record holds, and warns again while the
    // cleanup still does not finish.
    let replayed =
        super::super::plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
            .await
            .unwrap();
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    assert_eq!(
        replayed.result["cleanup"],
        json!("incomplete: an MCP server's Vault credential could not be discarded")
    );

    // Once the cleanup finishes, the recorded answer is the answer.
    space.unblock_secrets().await;
    let replayed =
        super::super::plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
            .await
            .unwrap();
    assert_eq!(replayed.result, recorded);
    assert!(replayed.events.is_empty(), "a replay appends nothing");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replayed_removal_keeps_a_later_installation_of_the_same_bytes() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();

    let first = super::super::plugin_install(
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
    let archive = space.blobs.get_plugin_archive(&digest).await.unwrap();

    let removal = Id::new();
    let removed =
        super::super::plugin_remove(&context, &admin, removal, "remove".to_owned(), first_plugin)
            .await
            .unwrap();
    assert_eq!(
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive,
        "the removal keeps the package's immutable archive"
    );

    // The same bytes install again: a new package, with a new server and
    // skill, reusing the stored archive under the old removal's digest.
    let second = super::super::plugin_install(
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
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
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
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
        archive,
        "the active package's archive stays after the replayed removal"
    );
    {
        let state = space.state.read().unwrap();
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

#[tokio::test]
async fn a_removal_reports_a_credential_it_could_not_discard() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (plugin, digest, server) = space.install_package_with_server(admin.id, "reports").await;
    space
        .blobs
        .put_plugin_archive(&digest, b"archive")
        .await
        .unwrap();
    // The Vault cannot discard the credential while its table is unavailable.
    // The stored value is one no answer may repeat.
    let credential = "space-token";
    space
        .secrets
        .store_mcp_credential(server, None, credential)
        .await
        .unwrap();
    space.block_secrets().await;

    let context = space.context();
    let command = Id::new();
    // The record changes, so the removal answers; the cleanup it could not
    // finish is named in the answer instead of turning it into an error.
    let removed =
        super::super::plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
            .await
            .expect("a cleanup that does not finish does not suppress the committed removal");

    assert_eq!(removed.result["plugin"], json!(plugin));
    assert_eq!(removed.result["name"], json!("reports"));
    assert_eq!(removed.result["user"], json!(admin.id));
    assert_eq!(
        removed.result["cleanup"],
        json!("incomplete: an MCP server's Vault credential could not be discarded"),
        "the answer names the cleanup it still owes"
    );
    assert!(
        !removed.result.to_string().contains(credential),
        "the warning never repeats a credential"
    );
    assert!(removed.committed.is_some());
    assert_eq!(
        removed.events.len(),
        1,
        "the committed removal is not suppressed by the cleanup"
    );
    assert_eq!(
        space.blobs.get_plugin_archive(&digest).await.unwrap(),
        b"archive"
    );

    // Once the obstacle is gone, a replay finishes the cleanup and answers
    // what the record holds.
    space.unblock_secrets().await;
    let cursor = space.store.last_seq().await.unwrap();
    let replayed =
        super::super::plugin_remove(&context, &admin, command, "remove".to_owned(), plugin)
            .await
            .unwrap();
    assert_eq!(
        replayed.result,
        json!({"plugin": plugin, "name": "reports", "user": admin.id}),
        "the recorded answer is the answer"
    );
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    assert_eq!(space.store.last_seq().await.unwrap(), cursor);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replayed_install_finishes_the_replaced_packages_cleanup() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();

    let first = super::super::plugin_install(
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
    let first_archive = space.blobs.get_plugin_archive(&first_digest).await.unwrap();

    // A new version replaces the package under that name.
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
    let second =
        super::super::plugin_install(&context, &admin, command, "second".to_owned(), source, None)
            .await
            .unwrap();
    let second_digest = second.result["digest"].as_str().unwrap().to_owned();
    let second_archive = space
        .blobs
        .get_plugin_archive(&second_digest)
        .await
        .unwrap();
    assert_eq!(second.result["servers"], json!([]));
    assert_eq!(
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive
    );

    // The Space stopped before it cleaned the replaced package's credential.
    // A replay of the install command finishes that and keeps both archives.
    space
        .secrets
        .store_mcp_credential(first_server, None, "old-token")
        .await
        .unwrap();
    let replay = super::super::plugin_install(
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
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive
    );
    assert_eq!(
        space
            .blobs
            .get_plugin_archive(&second_digest)
            .await
            .unwrap(),
        second_archive
    );
    assert_eq!(
        space
            .secrets
            .mcp_credential(first_server, None)
            .await
            .unwrap(),
        None,
        "the replaced package's server credential leaves on the replay"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replacing_install_reports_a_credential_cleanup_it_could_not_finish() {
    let mut space = TestSpace::open().await;
    let package = write_package_source(&space, "1.2.0");
    let sources = vec![format!("{}/", package.parent().unwrap().display())];
    space.config.plugins = PluginsConfig {
        sources,
        indexes: Vec::new(),
        builtin_index: true,
    };
    let admin = account(true);
    let context = space.context();
    let source = package.display().to_string();

    let first = super::super::plugin_install(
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
    let first_archive = space.blobs.get_plugin_archive(&first_digest).await.unwrap();
    space
        .secrets
        .store_mcp_credential(first_server, None, "old-token")
        .await
        .unwrap();
    space.block_secrets().await;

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
    // The replacement changes the record, so it answers; the credential
    // cleanup it could not finish is named instead of turning it into an error.
    let second =
        super::super::plugin_install(&context, &admin, command, "second".to_owned(), source, None)
            .await
            .expect("a cleanup that does not finish does not suppress the committed replacement");
    assert_eq!(second.result["version"], json!("2.0.0"));
    assert_eq!(
        second.result["cleanup"],
        json!("incomplete: an MCP server's Vault credential could not be discarded")
    );
    assert!(
        !second.events.is_empty(),
        "the committed replacement is not suppressed by the cleanup"
    );
    let second_digest = second.result["digest"].as_str().unwrap().to_owned();
    let second_archive = space
        .blobs
        .get_plugin_archive(&second_digest)
        .await
        .unwrap();
    assert_eq!(
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive
    );

    // With the Vault available, a replay finishes the cleanup and answers what
    // the record holds; the recorded answer is what was recorded.
    space.unblock_secrets().await;
    let replay = super::super::plugin_install(
        &context,
        &admin,
        command,
        "second".to_owned(),
        package.display().to_string(),
        None,
    )
    .await
    .unwrap();
    assert!(replay.events.is_empty(), "a replay appends nothing");
    assert_eq!(replay.result["plugin"], second.result["plugin"]);
    assert!(
        replay.result.get("cleanup").is_none(),
        "a replay answers what the record holds"
    );
    assert_eq!(
        space.blobs.get_plugin_archive(&first_digest).await.unwrap(),
        first_archive
    );
    assert_eq!(
        space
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
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        // One index answers and one does not: the page shows both.
        indexes: vec![server.base.clone(), "http://127.0.0.1:1".to_owned()],
    };
    let context = space.context();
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
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
        space.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(crate::plugins::index_source_identity(&server.base).as_str())
    );
    assert_eq!(
        plugin_list(&context, &admin).unwrap().result[0]["source_identity"],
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
    let state = space.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].name, "reports");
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
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![
            server.base.clone(),
            same_bytes_server.base.clone(),
            newer_server.base.clone(),
        ],
    };
    let context = space.context();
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
    let before = space.state.read().unwrap().plugins.clone();
    let before_seq = space.store.last_seq().await.unwrap();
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
    assert_eq!(
        error.to_string(),
        "the installed package changed; review the update again"
    );
    assert_eq!(space.state.read().unwrap().plugins, before);
    assert_eq!(space.store.last_seq().await.unwrap(), before_seq);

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
    let before = space.state.read().unwrap().plugins.clone();
    let before_seq = space.store.last_seq().await.unwrap();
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
    assert_eq!(
        error.to_string(),
        "the installed package changed; review the update again"
    );
    assert_eq!(space.state.read().unwrap().plugins, before);
    assert_eq!(space.store.last_seq().await.unwrap(), before_seq);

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
    let before_seq = space.store.last_seq().await.unwrap();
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
    assert_eq!(
        error.to_string(),
        "the installed package changed; review the update again"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert_eq!(space.store.last_seq().await.unwrap(), before_seq);
}

#[tokio::test]
async fn an_update_from_the_same_source_requires_strictly_newer_precedence() {
    let fixture = mutable_index_fixture("1.2.0", index_package()).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![fixture.base.clone()],
    };
    let context = space.context();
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
        let before = space.state.read().unwrap().plugins.clone();
        let before_seq = space.store.last_seq().await.unwrap();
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
        assert_eq!(
            error.to_string(),
            "the package offers an older version; remove it first or install a newer one"
        );
        assert_eq!(space.state.read().unwrap().plugins, before);
        assert_eq!(space.store.last_seq().await.unwrap(), before_seq);
    }

    fixture.task.abort();
}

#[tokio::test]
async fn an_archive_that_does_not_match_the_index_digest_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive, "0".repeat(64)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    let message = error.to_string();
    assert!(
        message.contains("digest") || message.contains("match"),
        "{message}"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn the_admin_previews_a_package_from_an_index_without_installing_it() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    assert!(space.state.read().unwrap().plugins.is_empty());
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
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    assert!(error.to_string().contains("archive names"), "{error}");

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
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn an_install_whose_preview_digest_is_stale_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    assert!(
        error.to_string().contains("changed since it was previewed"),
        "{error}"
    );
    assert_ne!(stale, "1".repeat(64));
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn an_install_whose_previewed_source_changed_is_refused() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    assert!(
        error
            .to_string()
            .contains("source changed since it was previewed"),
        "{error}"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn a_demoted_admin_can_read_indexes_but_cannot_install_from_them() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
    let admin = account(true);
    let mut read_skipped = Vec::new();
    let files = crate::plugins::extract_archive(&server.archive, &mut read_skipped).unwrap();
    let package_digest = crate::plugins::digest(&files);
    // The command was admitted by the role the account held when it
    // arrived; the record changes the role while the fetch is out.
    {
        let mut state = space.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin.id,
                    crate::state::UserView {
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
    assert!(space.state.read().unwrap().plugins.is_empty());
    assert!(plugin_directories(&space).is_empty());
}

#[tokio::test]
async fn a_member_gets_the_same_index_refusal_as_an_admin() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();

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
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
        let mut state = space.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin.id,
                    crate::state::UserView {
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
    assert_eq!(space.state.read().unwrap().plugins.len(), 1);
}

#[tokio::test]
async fn members_read_package_indexes_but_cannot_install_from_them() {
    let archive = index_package();
    let server = index_fixture(archive.clone(), index_sha256(&archive)).await;
    let mut space = TestSpace::open().await;
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let context = space.context();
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
    assert!(space.state.read().unwrap().plugins.is_empty());
}

#[tokio::test]
async fn an_index_that_cannot_be_read_is_reported() {
    let mut space = TestSpace::open().await;
    // Nothing listens on the loopback port an unreachable index names.
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec!["http://127.0.0.1:1".to_owned()],
    };
    let context = space.context();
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
    assert!(
        error.to_string().contains("could not be fetched"),
        "{error}"
    );
    assert!(space.state.read().unwrap().plugins.is_empty());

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
    assert!(
        error.to_string().contains("not one an Admin allows"),
        "{error}"
    );
}

#[tokio::test]
async fn members_read_the_official_directory_and_the_admin_installs_context7() {
    let space = TestSpace::open().await;
    let context = space.context();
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
        assert_eq!(entry["version"], json!(package.version));
        assert_eq!(entry["description"], json!(package.description));
        assert_eq!(entry["category"], json!(package.category));
        assert_eq!(entry["keywords"], json!(package.keywords));
        assert_eq!(entry["installed"], json!(false));
        assert_eq!(entry["installed_version"], json!(null));
        assert_eq!(entry["update_available"], json!(false));
        assert!(
            entry["icon"]
                .as_str()
                .unwrap()
                .starts_with("data:image/svg+xml;base64,")
        );
    }

    let before_preview = space.store.last_seq().await.unwrap();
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
    assert_eq!(space.store.last_seq().await.unwrap(), before_preview);
    assert!(space.state.read().unwrap().plugins.is_empty());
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
    assert_eq!(space.store.last_seq().await.unwrap(), before_preview);
    assert!(space.state.read().unwrap().plugins.is_empty());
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
    let page = space.store.events_from(Seq::ZERO, 100).await.unwrap();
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
        space.state.read().unwrap().plugins[0]
            .source_identity
            .as_deref(),
        Some(official)
    );
    assert_eq!(
        plugin_list(&context, &member).unwrap().result[0]["source_identity"],
        json!(official)
    );
    let replayed = std::sync::RwLock::new(crate::state::HotControlState::default());
    super::super::apply(&replayed, &page.events).unwrap();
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
    assert_eq!(entry["installed_version"], json!("1.0.0"));
    assert_eq!(entry["update_available"], json!(false));
}

#[tokio::test]
async fn a_members_index_preview_does_not_reveal_another_users_private_server() {
    let space = TestSpace::open().await;
    let context = space.context();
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
            .is_some_and(|line| line.contains("context7-mcp") && line.contains("already holds"))),
        "{skipped:?}"
    );
}

#[tokio::test]
async fn a_members_package_detail_hides_private_conflict_reports() {
    let space = TestSpace::open().await;
    let context = space.context();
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
    space.config.plugins = PluginsConfig {
        sources: Vec::new(),
        builtin_index: false,
        indexes: vec![server.base.clone()],
    };
    let admin = account(true);
    let admin_id = admin.id;
    add_private_server(&space, admin_id, "reports-mcp").await;
    let context = space.context();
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
        let mut state = space.state.write().unwrap();
        assert!(
            state
                .users
                .insert(
                    admin_id,
                    crate::state::UserView {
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
    space.config.plugins = PluginsConfig {
        builtin_index: false,
        indexes: vec![server.base.clone()],
        ..PluginsConfig::default()
    };
    let context = space.context();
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
    assert!(space.state.read().unwrap().plugins.is_empty());
}
