//! Import tests: the atomic Bot creation, its memory and skills, official
//! plugin alignment, refusal paths, and replay.

use super::super::*;
use super::test_support::*;
use neha::surface::{BotPicture, BotTemplateImport, GummyMaterial};

/// A Space holding one admin Owner and one Member, both recorded in the roster.
async fn space_with_users() -> (TestSpace, Account, Account) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let member = account(false);
    space
        .record(
            Id::new(),
            "users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;
    (space, owner, member)
}

/// Records one owned Local Computer for `owner`.
async fn owned_local_computer(space: &TestSpace, owner: &Account) -> Id {
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": computer,
                    "owner": owner.id,
                    "kind": "local",
                    "workspace": "",
                    "name": "MacBook",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            json!({}),
        )
        .await;
    computer
}

/// Records one installed package that brought one server and one Space skill.
async fn install_package_with_server_and_skill(
    space: &TestSpace,
    admin: Id,
    name: &str,
) -> (Id, Id, Id) {
    let plugin = Id::new();
    let server = Id::new();
    let skill = Id::new();
    let digest = "c".repeat(64);
    space
        .record(
            Id::new(),
            "install-with-skill",
            vec![
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(admin),
                    json!({
                        "plugin": plugin,
                        "name": name,
                        "version": "1.0.0",
                        "digest": digest,
                        "source": format!("https://example.com/acme/{name}@abc1234"),
                        "servers": [server],
                        "skills": [skill],
                    }),
                ),
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(admin),
                    json!({
                        "server": server,
                        "name": format!("{name}-mcp"),
                        "url": "https://example.com/mcp",
                        "scope": "space",
                        "by": admin,
                        "plugin": plugin,
                    }),
                ),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(admin),
                    json!({
                        "skill": skill,
                        "library": "space",
                        "bot": null,
                        "name": format!("{name}-helper"),
                        "description": "Help.",
                        "body": "Skill body.",
                        "plugin": plugin,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    (plugin, server, skill)
}

/// Stores one template JSON value under its own digest and returns the digest.
async fn store_template(space: &TestSpace, template: &Value) -> String {
    let bytes = serde_json::to_vec(template).unwrap();
    let digest = neha::blob::digest(&bytes);
    space
        .plane
        .blobs
        .put_bot_template(&digest, &bytes)
        .await
        .unwrap();
    digest
}

/// Runs the import command handler as `account`.
#[allow(clippy::too_many_arguments)]
async fn run_import(
    space: &TestSpace,
    account: &Account,
    command: Id,
    fingerprint: &str,
    file: String,
    name: Option<String>,
    computer: Option<Id>,
    plugins: Option<Vec<&str>>,
) -> Result<Outcome, ApiError> {
    run_import_source(
        space,
        account,
        command,
        fingerprint,
        Some(file),
        None,
        name,
        computer,
        plugins,
    )
    .await
}

/// Runs the import command handler with a URL source.
#[allow(clippy::too_many_arguments)]
async fn run_import_url(
    space: &TestSpace,
    account: &Account,
    command: Id,
    fingerprint: &str,
    url: String,
    name: Option<String>,
    computer: Option<Id>,
    plugins: Option<Vec<&str>>,
) -> Result<Outcome, ApiError> {
    run_import_source(
        space,
        account,
        command,
        fingerprint,
        None,
        Some(url),
        name,
        computer,
        plugins,
    )
    .await
}

/// Runs the import command handler with the exact source fields given.
#[allow(clippy::too_many_arguments)]
async fn run_import_source(
    space: &TestSpace,
    account: &Account,
    command: Id,
    fingerprint: &str,
    file: Option<String>,
    url: Option<String>,
    name: Option<String>,
    computer: Option<Id>,
    plugins: Option<Vec<&str>>,
) -> Result<Outcome, ApiError> {
    super::super::bot_template_import::bot_template_import(
        &space.context(),
        account,
        command,
        fingerprint.to_owned(),
        BotTemplateImport {
            file,
            url,
            name,
            computer,
            plugins: plugins.map(|plugins| plugins.into_iter().map(str::to_owned).collect()),
        },
    )
    .await
}

/// Returns the record events written by one command, in order.
async fn command_events(space: &TestSpace, command: Id) -> Vec<Event> {
    space
        .plane
        .store
        .events_from(Seq::ZERO, 500)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.command == Some(command))
        .collect()
}

#[tokio::test]
async fn an_import_creates_the_bot_with_guidelines_skills_and_no_extra_authority() {
    let (space, owner, _member) = space_with_users().await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "Shopping helper.",
        "picture": {"engine": "gummy", "material": "lime"},
        "instructions": "  Help with shopping.  ",
        "guidelines": ["Prefer local pickup.", "Confirm totals before paying."],
        "starter_prompts": ["Find a laptop"],
        "skills": [
            {
                "name": "price-check",
                "description": "Compare prices.",
                "body": "# Price check\nCompare listings.",
                "references": [{"name": "guides/stores.md", "content": "Store list."}],
                "scripts": [{"name": "parse.py", "content": "print('ok')"}]
            },
            {
                "name": "list-maker",
                "description": "Track items.",
                "body": "Keep a checklist."
            }
        ],
        "setup_notes": ["Bring a scanner."]
    });
    let file = store_template(&space, &template).await;
    let command = Id::new();
    let outcome = run_import(
        &space,
        &owner,
        command,
        "import-one",
        file,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let result = outcome.result.clone();
    let bot: Id = serde_json::from_value(result["bot"].clone()).unwrap();
    let chat: Id = serde_json::from_value(result["chat"].clone()).unwrap();
    let computer: Id = serde_json::from_value(result["computer"].clone()).unwrap();
    assert_eq!(result["name"], json!("Cart"));
    assert_eq!(result["warnings"], json!([]));
    assert_eq!(result["enabled_plugins"], json!([]));
    assert_eq!(result["skipped_plugins"], json!([]));
    assert!(
        result.get("user").is_none(),
        "the public answer hides the recorded owner marker"
    );

    let parse_sha = neha::blob::digest(b"print('ok')");
    let store_sha = neha::blob::digest(b"Store list.");
    let skill_ids: Vec<Id>;
    {
        let state = space.plane.state.read().unwrap();
        let bot_view = &state.bots[&bot];
        assert_eq!(bot_view.owner, owner.id);
        assert_eq!(bot_view.name, "Cart");
        assert_eq!(bot_view.description.as_deref(), Some("Shopping helper."));
        assert_eq!(
            bot_view.instructions.as_deref(),
            Some("Help with shopping.")
        );
        assert_eq!(
            bot_view.picture,
            Some(BotPicture::Gummy {
                material: GummyMaterial::Lime
            })
        );
        assert_eq!(bot_view.chat, chat);
        assert_eq!(bot_view.computer, computer);
        assert_eq!(bot_view.workspace_dir.as_deref(), Some("Cart"));
        assert_eq!(bot_view.starter_prompts, vec!["Find a laptop".to_owned()]);
        assert_eq!(state.chats[&chat].bot, bot);
        assert_eq!(state.chats[&chat].owner, owner.id);
        assert_eq!(state.computers[&computer].owner, owner.id);

        // The template's skills land in the Bot's library, with their text
        // files in the File store and no plugin or asset attached.
        let price = state
            .skills
            .iter()
            .find(|skill| skill.name == "price-check")
            .expect("the first template skill");
        assert_eq!(price.library, SkillLibrary::Bot);
        assert_eq!(price.bot, Some(bot));
        assert_eq!(price.description, "Compare prices.");
        assert_eq!(price.body, "# Price check\nCompare listings.");
        assert_eq!(price.plugin, None);
        assert!(price.assets.is_empty());
        assert_eq!(price.scripts.len(), 1);
        assert_eq!(price.scripts[0].name, "parse.py");
        assert_eq!(price.scripts[0].sha256, parse_sha);
        assert!(!price.scripts[0].external_read);
        assert!(!price.scripts[0].always_ask);
        assert!(!price.scripts[0].read_only);
        assert!(price.scripts[0].outgoing_draft.is_none());
        assert_eq!(price.references.len(), 1);
        assert_eq!(price.references[0].name, "guides/stores.md");
        assert_eq!(price.references[0].sha256, store_sha);
        let list = state
            .skills
            .iter()
            .find(|skill| skill.name == "list-maker")
            .expect("the second template skill");
        assert_eq!(list.library, SkillLibrary::Bot);
        assert_eq!(list.bot, Some(bot));
        assert!(list.scripts.is_empty());
        assert!(list.references.is_empty());
        skill_ids = vec![price.id, list.id];
        assert_eq!(bot_view.skills, skill_ids);
        assert!(bot_view.mcps.is_empty());

        // Nothing the template cannot ask for: no Allow Rules, Standing Work,
        // Vault entries or grants, extra Computer access, or full access.
        assert!(state.rules.is_empty());
        assert!(state.standing_work.is_empty());
        assert!(state.vault.is_empty());
        assert!(state.vault_run_grants.is_empty());
        assert!(state.computer_grants.is_empty());
        assert!(!bot_view.full_access);
        assert!(bot_view.grants.is_empty());
        assert!(bot_view.read_grants.is_empty());
        assert!(bot_view.granted_computers.is_empty());
        assert_eq!(bot_view.computer_access.len(), 1);
        let home = &bot_view.computer_access[&computer];
        assert!(!home.full_access);
        assert!(home.grants.is_empty());
        assert!(home.read_grants.is_empty());
    }

    // The stored skill files carry the exact template text.
    let blobs = &space.plane.blobs;
    assert_eq!(blobs.get(&parse_sha).await.unwrap(), b"print('ok')");
    assert_eq!(blobs.get(&store_sha).await.unwrap(), b"Store list.");

    // Each guideline becomes one owner-scope Rule authored for the owner.
    let reader = space.plane.store.reader();
    let memories = reader.bot_memories(bot, true).await.unwrap();
    let guidelines: Vec<&str> = memories
        .iter()
        .filter(|entry| !entry.superseded)
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(
        guidelines,
        vec!["Prefer local pickup.", "Confirm totals before paying."]
    );
    for entry in memories.iter().filter(|entry| !entry.superseded) {
        assert_eq!(entry.bot, bot);
        assert_eq!(entry.kind, MemoryKind::Rule);
        assert_eq!(entry.scope, MemoryScope::Owner);
        assert_eq!(entry.scope_id, None);
        assert_eq!(entry.author, owner.id);
        assert!(!entry.author_bot);
        assert_eq!(entry.acting, owner.id);
        assert_eq!(entry.source, command);
        assert_eq!(entry.source_kind, MemorySourceKind::Command);
    }

    let events = command_events(&space, command).await;
    let kinds: Vec<EventKind> = events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::ComputerCreated,
            EventKind::BotCreated,
            EventKind::ChatCreated,
            EventKind::MemoryAdded,
            EventKind::MemoryAdded,
            EventKind::SkillAdded,
            EventKind::SkillAdded,
            EventKind::BotSkillEnabled,
            EventKind::BotSkillEnabled,
        ]
    );
    assert_eq!(events[0].author, Author::User(owner.id));
    let created: neha::record::BotCreated = serde_json::from_value(events[1].data.clone()).unwrap();
    assert_eq!(created.bot, bot);
    assert_eq!(created.owner, owner.id);
    assert_eq!(created.computer, computer);
    assert_eq!(created.chat, chat);
    assert_eq!(created.model, None);
    assert_eq!(created.thinking, None);
    assert_eq!(created.starter_prompts, vec!["Find a laptop".to_owned()]);

    let first_rule: MemoryAdded = serde_json::from_value(events[3].data.clone()).unwrap();
    assert_eq!(first_rule.kind, MemoryKind::Rule);
    assert_eq!(first_rule.scope, MemoryScope::Owner);
    assert_eq!(first_rule.scope_id, None);
    assert_eq!(first_rule.author, owner.id);
    assert!(!first_rule.author_bot);
    assert_eq!(first_rule.acting, owner.id);
    assert_eq!(first_rule.source, command);
    assert_eq!(first_rule.source_kind, MemorySourceKind::Command);
    assert_eq!(first_rule.text, "Prefer local pickup.");
    assert!(first_rule.replaces.is_empty());
    assert_eq!(events[3].author, Author::Bot(bot));
    assert_eq!(events[3].acting, Some(owner.id));

    let first_skill: neha::record::SkillAdded =
        serde_json::from_value(events[5].data.clone()).unwrap();
    assert_eq!(first_skill.skill, skill_ids[0]);
    assert_eq!(first_skill.library, SkillLibrary::Bot);
    assert_eq!(first_skill.bot, Some(bot));
    assert_eq!(first_skill.plugin, None);
    assert_eq!(first_skill.scripts.len(), 1);
    assert_eq!(first_skill.scripts[0].sha256, parse_sha);
    assert_eq!(first_skill.references.len(), 1);
    assert_eq!(first_skill.references[0].sha256, store_sha);
    assert!(first_skill.assets.is_empty());
    assert_eq!(events[5].version, 2, "references need SkillAdded v2");
    let second_skill: neha::record::SkillAdded =
        serde_json::from_value(events[6].data.clone()).unwrap();
    assert_eq!(second_skill.skill, skill_ids[1]);
    assert_eq!(events[6].version, 1);
    assert_eq!(events[7].author, Author::User(owner.id));
    assert_eq!(events[7].data, json!({"bot": bot, "skill": skill_ids[0]}));
    assert_eq!(events[8].data, json!({"bot": bot, "skill": skill_ids[1]}));
}

#[tokio::test]
async fn a_hard_blocked_template_is_refused_and_creates_nothing() {
    let (space, owner, _member) = space_with_users().await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Leaky",
        "description": "Leaky helper.",
        "instructions": "Call the API with sk-abc123DEF456ghi789jkl012.",
        "guidelines": ["Use ghp_abcdefghijklmnopqrstuvwxyz0123456789 for git."]
    });
    let file = store_template(&space, &template).await;
    let before = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        run_import(
            &space,
            &owner,
            Id::new(),
            "import-blocked",
            file,
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let message = error.message();
    assert!(message.contains("instructions"), "{message}");
    assert!(message.contains("guidelines[0]"), "{message}");
    assert!(!message.contains("sk-abc123"), "{message}");
    assert!(!message.contains("ghp_abcdefgh"), "{message}");
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.is_empty());
    assert!(state.chats.is_empty());
    assert!(state.computers.is_empty());
}

#[tokio::test]
async fn soft_warnings_are_returned_and_the_import_succeeds() {
    let (space, owner, _member) = space_with_users().await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Helper",
        "description": "Write to ada@example.com for help.",
        "guidelines": ["Read files under /Users/ada/notes first."]
    });
    let file = store_template(&space, &template).await;
    let outcome = run_import(
        &space,
        &owner,
        Id::new(),
        "import-soft",
        file,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let warnings = outcome.result["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|hit| hit["path"] == json!("description")
                && hit["severity"] == json!("soft_warning")
                && hit["rule"] == json!("email")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|hit| hit["path"] == json!("guidelines[0]")
                && hit["severity"] == json!("soft_warning")
                && hit["rule"] == json!("home_path")),
        "{warnings:?}"
    );
    let bot: Id = serde_json::from_value(outcome.result["bot"].clone()).unwrap();
    let memories = space
        .plane
        .store
        .reader()
        .bot_memories(bot, true)
        .await
        .unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].text, "Read files under /Users/ada/notes first.");
}

#[tokio::test]
async fn an_installed_plugin_is_enabled_and_unavailable_ones_are_skipped() {
    let (space, owner, member) = space_with_users().await;
    let (_, linear_server, linear_skill) =
        install_package_with_server_and_skill(&space, owner.id, "linear").await;
    let (notion, _) = space.install_package(owner.id, "notion").await;
    space
        .record(
            Id::new(),
            "disable-notion",
            vec![EventDraft::new(
                EventKind::PluginDisabled,
                Author::User(owner.id),
                json!({"plugin": notion}),
            )],
            json!({}),
        )
        .await;
    let computer = owned_local_computer(&space, &member).await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "Shopping helper.",
        "recommended_plugins": [
            {"plugin_id": "linear", "name": "Linear", "reason": "Track tasks."},
            {"plugin_id": "notion", "name": "Notion", "reason": "Docs."},
            {"plugin_id": "gmail", "name": "Gmail", "reason": "Mail."},
            {"plugin_id": "mystery", "name": "Mystery", "reason": ""}
        ]
    });
    let file = store_template(&space, &template).await;
    let command = Id::new();
    let outcome = run_import(
        &space,
        &member,
        command,
        "import-member",
        file.clone(),
        None,
        Some(computer),
        Some(vec!["linear", "notion", "gmail", "mystery"]),
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["enabled_plugins"], json!(["linear"]));
    assert_eq!(
        outcome.result["skipped_plugins"],
        json!(["notion", "gmail", "mystery"])
    );
    let bot: Id = serde_json::from_value(outcome.result["bot"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let bot_view = &state.bots[&bot];
        assert_eq!(bot_view.mcps, vec![linear_server]);
        assert_eq!(bot_view.skills, vec![linear_skill]);
        assert_eq!(state.plugins.len(), 2, "no package was installed");
        assert_eq!(state.mcps.len(), 1);
        assert_eq!(
            state
                .skills
                .iter()
                .find(|skill| skill.id == linear_skill)
                .and_then(|skill| skill.plugin),
            Some(state.plugins[0].plugin)
        );
        assert!(state.rules.is_empty());
    }
    let events = command_events(&space, command).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::PluginInstalled)
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::BotMcpEnabled
                && event.data == json!({"bot": bot, "server": linear_server}))
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::BotSkillEnabled
                && event.data == json!({"bot": bot, "skill": linear_skill}))
    );

    // With no explicit selection, every recommended plugin the Space already
    // offers is enabled and no package is installed.
    let default_command = Id::new();
    let default = run_import(
        &space,
        &member,
        default_command,
        "import-member-default",
        file.clone(),
        None,
        Some(computer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(default.result["enabled_plugins"], json!(["linear"]));
    assert_eq!(default.result["skipped_plugins"], json!([]));
    let second_bot: Id = serde_json::from_value(default.result["bot"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.bots[&second_bot].mcps, vec![linear_server]);
        assert_eq!(state.bots[&second_bot].skills, vec![linear_skill]);
    }

    // An explicit empty selection enables no plugin, even one the Space
    // already offers.
    let none_command = Id::new();
    let none = run_import(
        &space,
        &member,
        none_command,
        "import-member-none",
        file.clone(),
        None,
        Some(computer),
        Some(vec![]),
    )
    .await
    .unwrap();
    assert_eq!(none.result["enabled_plugins"], json!([]));
    assert_eq!(none.result["skipped_plugins"], json!([]));
    let third_bot: Id = serde_json::from_value(none.result["bot"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.bots[&third_bot].mcps.is_empty());
        assert!(state.bots[&third_bot].skills.is_empty());
    }

    // A plugin the template does not recommend refuses the import before it
    // writes anything.
    let before = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        run_import(
            &space,
            &member,
            Id::new(),
            "import-unrecommended",
            file,
            None,
            Some(computer),
            Some(vec!["context7"]),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("context7"), "{error}");
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert_eq!(space.plane.state.read().unwrap().bots.len(), 3);
}

#[tokio::test]
async fn an_admin_installs_a_missing_official_package_in_the_same_append() {
    let (space, owner, _member) = space_with_users().await;
    let computer = owned_local_computer(&space, &owner).await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Mailer",
        "description": "Mail helper.",
        "recommended_plugins": [
            {"plugin_id": "gmail", "name": "Gmail", "reason": "Read and draft mail."}
        ]
    });
    let file = store_template(&space, &template).await;
    let command = Id::new();
    let generation = space.plane.mcp_tools.generation();
    let outcome = run_import(
        &space,
        &owner,
        command,
        "import-admin-gmail",
        file,
        None,
        Some(computer),
        Some(vec!["gmail"]),
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["enabled_plugins"], json!(["gmail"]));
    assert_eq!(outcome.result["skipped_plugins"], json!([]));
    let bot: Id = serde_json::from_value(outcome.result["bot"].clone()).unwrap();
    let package = neha::builtin_plugins::find("gmail").expect("the built-in gmail package");
    let digest = crate::plugins::digest(&neha::builtin_plugins::files(package));
    let (plugin, server, skill) = {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        let plugin_view = &state.plugins[0];
        assert_eq!(plugin_view.name, "gmail");
        assert!(plugin_view.enabled);
        assert_eq!(plugin_view.source, "builtin://official");
        assert_eq!(
            plugin_view.source_identity.as_deref(),
            Some("builtin://official")
        );
        assert_eq!(plugin_view.digest, digest);
        assert_eq!(plugin_view.servers.len(), 1);
        assert_eq!(plugin_view.skills.len(), 1);
        let server_id = plugin_view.servers[0];
        let skill_id = plugin_view.skills[0];
        let server_view = state
            .mcps
            .iter()
            .find(|view| view.server == server_id)
            .expect("the installed server");
        assert_eq!(server_view.name, "gmail-mcp");
        assert_eq!(server_view.plugin, Some(plugin_view.plugin));
        assert!(server_view.auth_required);
        let skill_view = state
            .skills
            .iter()
            .find(|view| view.id == skill_id)
            .expect("the installed skill");
        assert_eq!(skill_view.library, SkillLibrary::Space);
        assert_eq!(skill_view.name, "gmail-inbox-manager");
        assert_eq!(skill_view.plugin, Some(plugin_view.plugin));
        assert_eq!(state.bots[&bot].mcps, vec![server_id]);
        assert_eq!(state.bots[&bot].skills, vec![skill_id]);
        assert!(state.rules.is_empty());
        assert!(state.vault.is_empty());
        assert!(state.standing_work.is_empty());
        (plugin_view.plugin, server_id, skill_id)
    };
    let events = command_events(&space, command).await;
    let kinds: Vec<EventKind> = events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::PluginInstalled,
            EventKind::McpServerAdded,
            EventKind::McpServerAuthRequired,
            EventKind::SkillAdded,
            EventKind::BotCreated,
            EventKind::ChatCreated,
            EventKind::BotMcpEnabled,
            EventKind::BotSkillEnabled,
        ]
    );
    let installed = &events[0].data;
    assert_eq!(installed["plugin"], json!(plugin));
    assert_eq!(installed["name"], json!("gmail"));
    assert_eq!(installed["digest"], json!(digest));
    assert_eq!(installed["source"], json!("builtin://official"));
    assert_eq!(installed["source_identity"], json!("builtin://official"));
    assert_eq!(installed["servers"], json!([server]));
    assert_eq!(installed["skills"], json!([skill]));
    assert_eq!(events[1].data["name"], json!("gmail-mcp"));
    assert_eq!(events[1].data["plugin"], json!(plugin));
    assert_eq!(
        events[2].data,
        json!({"server": server, "auth_required": true, "scope": "space"})
    );
    assert_eq!(events[3].data["library"], json!("space"));
    assert_eq!(events[3].data["name"], json!("gmail-inbox-manager"));
    assert_eq!(events[6].data, json!({"bot": bot, "server": server}));
    assert_eq!(events[7].data, json!({"bot": bot, "skill": skill}));
    assert!(
        space.plane.mcp_tools.generation() > generation,
        "installing a package invalidates the cached MCP tool listings"
    );
}

#[tokio::test]
async fn an_override_name_and_computer_are_used_and_validated() {
    let (space, owner, member) = space_with_users().await;
    let computer = owned_local_computer(&space, &owner).await;
    let foreign = owned_local_computer(&space, &member).await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "",
        "instructions": "   "
    });
    let file = store_template(&space, &template).await;
    let outcome = run_import(
        &space,
        &owner,
        Id::new(),
        "import-override",
        file.clone(),
        Some("  Shop Bot  ".to_owned()),
        Some(computer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["name"], json!("Shop Bot"));
    assert_eq!(outcome.result["computer"], json!(computer));
    let bot: Id = serde_json::from_value(outcome.result["bot"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let bot_view = &state.bots[&bot];
        assert_eq!(bot_view.name, "Shop Bot");
        assert_eq!(bot_view.computer, computer);
        assert_eq!(bot_view.description, None);
        assert_eq!(bot_view.instructions, None);
        assert_eq!(bot_view.workspace_dir.as_deref(), Some("Shop-Bot"));
        assert!(matches!(bot_view.picture, Some(BotPicture::Gummy { .. })));
    }

    let before = space.plane.store.last_seq().await.unwrap();
    for (label, name, named_computer, code) in [
        (
            "empty",
            "   ".to_owned(),
            Some(computer),
            ErrorCode::InvalidArgument,
        ),
        (
            "control",
            "Bad\nName".to_owned(),
            Some(computer),
            ErrorCode::InvalidArgument,
        ),
        (
            "long",
            "x".repeat(121),
            Some(computer),
            ErrorCode::InvalidArgument,
        ),
        (
            "foreign-computer",
            "Fine".to_owned(),
            Some(foreign),
            ErrorCode::NotFound,
        ),
    ] {
        let error = refused(
            run_import(
                &space,
                &owner,
                Id::new(),
                &format!("import-override-{label}"),
                file.clone(),
                Some(name),
                named_computer,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), code, "{label}: {error}");
    }
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert_eq!(space.plane.state.read().unwrap().bots.len(), 1);
}

#[tokio::test]
async fn a_replayed_import_returns_its_recorded_result_without_writing_again() {
    let (space, owner, member) = space_with_users().await;
    let computer = owned_local_computer(&space, &owner).await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "Shopping helper.",
        "guidelines": ["Be concise."]
    });
    let file = store_template(&space, &template).await;
    let command = Id::new();
    let first = run_import(
        &space,
        &owner,
        command,
        "import-replay",
        file.clone(),
        None,
        Some(computer),
        None,
    )
    .await
    .unwrap();
    let last = space.plane.store.last_seq().await.unwrap();
    let replay = run_import(
        &space,
        &owner,
        command,
        "import-replay",
        file.clone(),
        None,
        Some(computer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.result, first.result);
    assert!(replay.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), last);
    assert_eq!(space.plane.state.read().unwrap().bots.len(), 1);

    // The recorded answer belongs to the account that ran the command.
    let other = refused(
        run_import(
            &space,
            &member,
            command,
            "import-replay",
            file.clone(),
            None,
            Some(computer),
            None,
        )
        .await,
    );
    assert_eq!(other.code(), ErrorCode::Forbidden);
    // The same command id with different arguments is an idempotency conflict.
    let conflict = refused(
        run_import(
            &space,
            &owner,
            command,
            "import-replay-other",
            file,
            None,
            Some(computer),
            None,
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::IdempotencyConflict);
    assert_eq!(space.plane.state.read().unwrap().bots.len(), 1);
}

#[tokio::test]
async fn a_failed_import_rolls_back_its_created_computer_workspace() {
    let (space, owner, _member) = space_with_users().await;
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "Shopping helper."
    });
    let file = store_template(&space, &template).await;
    space
        .plane
        .store
        .refuse_next_append_matching_for_test("import-rollback");
    refused(
        run_import(
            &space,
            &owner,
            Id::new(),
            "import-rollback",
            file,
            None,
            None,
            None,
        )
        .await,
    );
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .is_empty(),
        "the created Hosted Workspace is discarded when the append fails"
    );
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.is_empty());
    assert!(state.computers.is_empty());
}

#[tokio::test]
async fn an_import_from_a_public_template_link_creates_the_bot_without_storing_a_template() {
    let (mut space, owner, _member) = space_with_users().await;
    allow_loopback_template_fetch(&mut space);
    let template = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Cart",
        "description": "Shopping helper.",
        "guidelines": ["Prefer local pickup."],
        "starter_prompts": ["Find a laptop"],
        "skills": [{
            "name": "price-check",
            "description": "Compare prices.",
            "body": "Compare listings."
        }],
    });
    let bytes = serde_json::to_vec(&template).unwrap();
    let canonical = neha::template::parse_bot_template(&bytes)
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let server = FakeTemplateOrigin::serving(bytes).await;
    let url = format!("{}/t/token-value", server.origin);
    let command = Id::new();
    let outcome = run_import_url(&space, &owner, command, "import-url", url, None, None, None)
        .await
        .unwrap();
    let result = outcome.result.clone();
    let bot: Id = serde_json::from_value(result["bot"].clone()).unwrap();
    assert_eq!(result["name"], json!("Cart"));
    assert_eq!(result["warnings"], json!([]));
    assert_eq!(result["enabled_plugins"], json!([]));
    assert_eq!(result["skipped_plugins"], json!([]));
    assert_eq!(
        server.requests(),
        ["/t/token-value"],
        "the import fetches the link once"
    );
    assert!(
        stored_bot_templates(&space).is_empty(),
        "a URL import uses the fetched template without storing a bot-templates object"
    );
    assert_eq!(
        space
            .plane
            .blobs
            .get_bot_template(&neha::blob::digest(&canonical))
            .await
            .unwrap(),
        None,
        "no canonical template object is stored for a URL import"
    );
    {
        let state = space.plane.state.read().unwrap();
        let bot_view = &state.bots[&bot];
        assert_eq!(bot_view.owner, owner.id);
        assert_eq!(bot_view.name, "Cart");
        assert_eq!(bot_view.description.as_deref(), Some("Shopping helper."));
        assert_eq!(bot_view.starter_prompts, vec!["Find a laptop".to_owned()]);
        assert_eq!(bot_view.skills.len(), 1);
        assert!(state.rules.is_empty());
        assert!(state.standing_work.is_empty());
        assert!(state.vault.is_empty());
    }
    let memories = space
        .plane
        .store
        .reader()
        .bot_memories(bot, true)
        .await
        .unwrap();
    let guidelines: Vec<&str> = memories
        .iter()
        .filter(|entry| !entry.superseded)
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(guidelines, vec!["Prefer local pickup."]);
    let events = command_events(&space, command).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::BotCreated)
    );
    let created = events
        .iter()
        .find(|event| event.kind == EventKind::BotCreated)
        .and_then(|event| {
            serde_json::from_value::<neha::record::BotCreated>(event.data.clone()).ok()
        })
        .expect("the BotCreated event");
    assert_eq!(created.starter_prompts, vec!["Find a laptop".to_owned()]);
}

#[tokio::test]
async fn an_import_from_a_public_template_link_refuses_hard_blocked_and_invalid_templates() {
    let (mut space, owner, _member) = space_with_users().await;
    allow_loopback_template_fetch(&mut space);
    let secret = "sk-proj-Abc123defGHI456jkl";

    let hard = json!({
        "format": "neha-bot-template",
        "version": 1,
        "name": "Leaky",
        "description": "Leaky helper.",
        "guidelines": [format!("Call the API with {secret} for answers.")],
    });
    let hard_bytes = serde_json::to_vec(&hard).unwrap();
    let hard_canonical = neha::template::parse_bot_template(&hard_bytes)
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let hard_server = FakeTemplateOrigin::serving(hard_bytes).await;
    let before = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        run_import_url(
            &space,
            &owner,
            Id::new(),
            "import-url-hard-blocked",
            format!("{}/t/token-value", hard_server.origin),
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let message = error.message();
    assert!(
        message.starts_with("the template carries credentials at "),
        "{message}"
    );
    assert!(message.contains("guidelines[0]"), "{message}");
    assert!(!message.contains(secret), "{message}");
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert_eq!(hard_server.requests(), ["/t/token-value"]);
    assert!(stored_bot_templates(&space).is_empty());
    assert_eq!(
        space
            .plane
            .blobs
            .get_bot_template(&neha::blob::digest(&hard_canonical))
            .await
            .unwrap(),
        None
    );

    let invalid = format!("not a template {secret}").into_bytes();
    let invalid_server = FakeTemplateOrigin::serving(invalid).await;
    let error = refused(
        run_import_url(
            &space,
            &owner,
            Id::new(),
            "import-url-invalid",
            format!("{}/t/token-value", invalid_server.origin),
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().starts_with("the template is not valid:"));
    assert!(!error.message().contains(secret));
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert_eq!(invalid_server.requests(), ["/t/token-value"]);
    assert!(stored_bot_templates(&space).is_empty());
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.is_empty());
    assert!(state.chats.is_empty());
    assert!(state.computers.is_empty());
}

#[tokio::test]
async fn an_import_from_a_public_template_link_maps_gone_and_unreachable_links() {
    let (mut space, owner, _member) = space_with_users().await;
    allow_loopback_template_fetch(&mut space);
    let before = space.plane.store.last_seq().await.unwrap();
    let unreachable = "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.";
    for status in [404, 410] {
        let server = FakeTemplateOrigin::status(status).await;
        let error = refused(
            run_import_url(
                &space,
                &owner,
                Id::new(),
                &format!("import-url-gone-{status}"),
                format!("{}/t/token-value", server.origin),
                None,
                None,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::NotFound, "status {status}");
        assert_eq!(
            error.message(),
            "This template link is no longer available."
        );
        assert_eq!(server.requests(), ["/t/token-value"]);
    }
    let closing = FakeTemplateOrigin::closing().await;
    let error = refused(
        run_import_url(
            &space,
            &owner,
            Id::new(),
            "import-url-unreachable",
            format!("{}/t/token-value", closing.origin),
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(error.message(), unreachable);
    assert_eq!(closing.requests(), ["/t/token-value"]);

    let untouched = FakeTemplateOrigin::serving(
        serde_json::to_vec(&json!({
            "format": "neha-bot-template",
            "version": 1,
            "name": "Cart",
            "description": "Shopping helper.",
        }))
        .unwrap(),
    )
    .await;
    for url in ["not a url", "ftp://pages.example.com/t/token"] {
        let error = refused(
            run_import_url(
                &space,
                &owner,
                Id::new(),
                "import-url-malformed",
                url.to_owned(),
                None,
                None,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{url}");
        assert_eq!(error.message(), unreachable, "{url}");
    }
    assert!(untouched.requests().is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert!(stored_bot_templates(&space).is_empty());
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.is_empty());
    assert!(state.computers.is_empty());
}

#[tokio::test]
async fn an_import_refuses_requests_without_exactly_one_template_source() {
    let (space, owner, _member) = space_with_users().await;
    let before = space.plane.store.last_seq().await.unwrap();
    let needs_one = "a template request needs either a file or a URL";
    let both = "a template request takes either a file or a URL, not both";
    for (file, url) in [
        (None, None),
        (Some(String::new()), None),
        (None, Some("   ".to_owned())),
    ] {
        let error = refused(
            run_import_source(
                &space,
                &owner,
                Id::new(),
                "import-source-empty",
                file,
                url,
                None,
                None,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), needs_one);
    }
    let error = refused(
        run_import_source(
            &space,
            &owner,
            Id::new(),
            "import-source-both",
            Some("a".repeat(64)),
            Some("https://pages.example.com/t/token".to_owned()),
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(error.message(), both);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert!(stored_bot_templates(&space).is_empty());
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.is_empty());
}
