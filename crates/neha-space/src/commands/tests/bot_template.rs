//! Bot template export and preview command tests.

use super::test_support::*;

use neha::record::{
    Author, BOT_TEMPLATE_CARD_KIND, BotTemplateCardMode, BotTemplateCardReference, EventDraft,
    EventKind,
};
use neha::role::Role;
use neha::surface::{
    BotPicture, BotTemplateExport, BotTemplatePreview, CommandCall, GummyMaterial,
};
use neha::template::{
    BOT_TEMPLATE_FILE_SUFFIX, BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplate,
    BotTemplateSummary, MAX_BOT_TEMPLATE_BYTES, TemplateSecretRule, TemplateSecretSeverity,
    parse_bot_template, scan_template_secrets,
};

use crate::commands::{Outcome, execute};
use crate::error::ApiError;
use crate::identity::{Account, Session};
use neha_space_api::responses::{
    BotTemplateExportResult, BotTemplatePluginState, BotTemplatePreviewResult,
};

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Account,
    member: Account,
    bot: Id,
    chat: Id,
}

async fn space_with_bot_seeded(name: &str, description: &str, instructions: &str) -> Fixture {
    let space = TestSpace::open().await;
    let owner_id = Id::new();
    let member_id = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let primary = Id::new();
    let primary_chat = Id::new();
    let primary_computer = Id::new();
    space
        .record(
            Id::new(),
            "bot-template-fixture",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner_id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member_id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": computer,
                        "owner": owner_id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": bot,
                        "owner": owner_id,
                        "name": name,
                        "description": description,
                        "instructions": instructions,
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": chat, "owner": owner_id, "bot": bot}),
                ),
                // Every User has a built-in Primary Bot; the tested Bot is a
                // specialist one and may be curated and exported.
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": primary_computer,
                        "owner": owner_id,
                        "kind": "hosted",
                        "workspace": "/tmp/primary-workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": primary,
                        "owner": owner_id,
                        "name": "Neha",
                        "computer": primary_computer,
                        "chat": primary_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": primary_chat, "owner": owner_id, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::UserPrimaryBotSet,
                    Author::User(owner_id),
                    json!({"user": owner_id, "bot": primary}),
                ),
            ],
            json!({}),
        )
        .await;
    Fixture {
        space,
        owner: Account {
            id: owner_id,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: Role::Owner,
        },
        member: Account {
            id: member_id,
            display_name: "Eve".to_owned(),
            is_admin: false,
            role: Role::Member,
        },
        bot,
        chat,
    }
}

async fn space_with_bot() -> Fixture {
    space_with_bot_seeded("Cart", "Shopping helper", "Help with shopping.").await
}

async fn preview(space: &TestSpace, account: &Account, file: &str) -> Result<Outcome, ApiError> {
    preview_payload(space, account, Some(file.to_owned()), None).await
}

async fn preview_url(space: &TestSpace, account: &Account, url: &str) -> Result<Outcome, ApiError> {
    preview_payload(space, account, None, Some(url.to_owned())).await
}

async fn preview_payload(
    space: &TestSpace,
    account: &Account,
    file: Option<String>,
    url: Option<String>,
) -> Result<Outcome, ApiError> {
    execute(
        &space.context(),
        account,
        &session(),
        Id::new(),
        CommandCall::BotTemplatePreview(BotTemplatePreview { file, url }),
    )
    .await
}

async fn export(
    space: &TestSpace,
    account: &Account,
    arguments: BotTemplateExport,
) -> Result<Outcome, ApiError> {
    execute(
        &space.context(),
        account,
        &session(),
        Id::new(),
        CommandCall::BotTemplateExport(arguments),
    )
    .await
}

async fn store_template(space: &TestSpace, bytes: &[u8]) -> String {
    let digest = neha::blob::digest(bytes);
    space
        .plane
        .blobs
        .put_bot_template(&digest, bytes)
        .await
        .unwrap();
    digest
}

fn template_json(name: &str, description: &str, instructions: &str) -> Value {
    json!({
        "format": BOT_TEMPLATE_FORMAT,
        "version": BOT_TEMPLATE_VERSION,
        "name": name,
        "description": description,
        "instructions": instructions,
    })
}

fn card_input(mode: BotTemplateCardMode, template: &BotTemplate, file: String, size: u64) -> Value {
    let scan = scan_template_secrets(template);
    let reference = BotTemplateCardReference {
        mode,
        summary: BotTemplateSummary::of(template, &scan),
        file,
        size,
        excluded_notes: 0,
        excluded_plugins: 0,
    };
    serde_json::to_value(&reference).unwrap()
}

async fn record_card_message(
    fixture: &Fixture,
    mode: BotTemplateCardMode,
    template: &BotTemplate,
    file: String,
    size: u64,
) {
    let input = card_input(mode, template, file, size);
    fixture
        .space
        .record(
            Id::new(),
            "template-card",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": Id::new(),
                        "chat": fixture.chat,
                        "text": "",
                        "card": {"kind": BOT_TEMPLATE_CARD_KIND, "input": input},
                        "mentions": [],
                        "all_bots": false,
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
}

#[tokio::test]
async fn preview_reports_summary_plugin_states_and_skill_mode() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let member = account(false);
    space
        .record(
            Id::new(),
            "preview-users",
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
    let (office_plugin, _) = space.install_package(owner.id, "office").await;
    let (linear_plugin, _) = space.install_package(owner.id, "linear").await;
    space
        .record(
            Id::new(),
            "disable-linear",
            vec![EventDraft::new(
                EventKind::PluginDisabled,
                Author::User(owner.id),
                json!({"plugin": linear_plugin}),
            )],
            json!({}),
        )
        .await;
    let template = json!({
        "format": BOT_TEMPLATE_FORMAT,
        "version": BOT_TEMPLATE_VERSION,
        "name": "Cart",
        "description": "Shopping helper for the household.",
        "picture": {"engine": "gummy", "material": "raspberry"},
        "instructions": "Find the best price. Contact support@example.com for help.",
        "guidelines": ["Compare prices before buying."],
        "starter_prompts": ["Find me headphones"],
        "skills": [{
            "name": "price-check",
            "description": "Compare product prices.",
            "body": "# Price Check\nCompare product prices.",
            "references": [{"name": "guide.md", "content": "Read coupons."}],
            "scripts": [{"name": "parse.py", "content": "print('ok')"}],
        }],
        "recommended_plugins": [
            {"plugin_id": "office", "name": "Office", "reason": "Build spreadsheets."},
            {"plugin_id": "linear", "name": "Linear", "reason": "Track orders."},
            {"plugin_id": "sentry", "name": "Sentry", "reason": "Watch errors."},
            {"plugin_id": "ghost", "name": "Ghost", "reason": ""},
        ],
        "setup_notes": ["Review permissions before running scripts."],
    });
    let bytes = serde_json::to_vec(&template).unwrap();
    let digest = store_template(&space, &bytes).await;

    let outcome = preview(&space, &owner, &digest).await.unwrap();
    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let result: BotTemplatePreviewResult = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(result.file, digest);
    assert_eq!(result.size, bytes.len() as u64);
    assert_eq!(result.template.name, "Cart");
    assert_eq!(
        result.template.description,
        "Shopping helper for the household."
    );
    assert_eq!(
        result.template.picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::Raspberry,
        })
    );
    assert_eq!(result.template.guidelines, 1);
    assert_eq!(result.template.starter_prompts, 1);
    assert_eq!(result.template.skills, 1);
    assert_eq!(result.template.skill_scripts, 1);
    assert_eq!(result.template.plugins, 4);
    assert_eq!(result.template.setup_notes, 1);
    assert_eq!(result.template.soft_warnings, 1);
    assert!(result.can_install_plugins);
    assert!(!result.skills_instructions_only);
    assert!(!result.hard_blocked);
    assert_eq!(result.warnings.len(), 1);
    let warning = &result.warnings[0];
    assert_eq!(warning.path, "instructions");
    assert!(matches!(
        &warning.severity,
        TemplateSecretSeverity::SoftWarning
    ));
    assert!(matches!(&warning.rule, TemplateSecretRule::Email));

    let plugin = |id: &str| {
        result
            .plugins
            .iter()
            .find(|plugin| plugin.plugin_id == id)
            .unwrap_or_else(|| panic!("plugin {id} is reported"))
    };
    let office = plugin("office");
    assert_eq!(office.name, "Office");
    assert_eq!(office.reason, "Build spreadsheets.");
    assert!(matches!(&office.state, BotTemplatePluginState::Installed));
    assert_eq!(office.installed_plugin, Some(office_plugin));
    assert!(!office.can_install);
    let linear = plugin("linear");
    assert!(matches!(&linear.state, BotTemplatePluginState::Available));
    assert_eq!(linear.installed_plugin, Some(linear_plugin));
    assert!(
        !linear.can_install,
        "a disabled package is not auto-enabled"
    );
    let sentry = plugin("sentry");
    assert!(matches!(&sentry.state, BotTemplatePluginState::Available));
    assert_eq!(sentry.installed_plugin, None);
    assert!(sentry.can_install);
    let ghost = plugin("ghost");
    assert!(matches!(&ghost.state, BotTemplatePluginState::Unknown));
    assert_eq!(ghost.installed_plugin, None);
    assert!(!ghost.can_install);

    let as_member = preview(&space, &member, &digest).await.unwrap();
    let as_member: BotTemplatePreviewResult = serde_json::from_value(as_member.result).unwrap();
    assert!(!as_member.can_install_plugins);
    let sentry = as_member
        .plugins
        .iter()
        .find(|plugin| plugin.plugin_id == "sentry")
        .unwrap();
    assert!(matches!(&sentry.state, BotTemplatePluginState::Available));
    assert!(!sentry.can_install, "a Member cannot install a package");

    let mut space = space;
    space.update_config(|config| config.skills.instructions_only = true);
    let restricted = preview(&space, &owner, &digest).await.unwrap();
    let restricted: BotTemplatePreviewResult = serde_json::from_value(restricted.result).unwrap();
    assert!(restricted.skills_instructions_only);
}

#[tokio::test]
async fn preview_reports_hard_blocked_credentials_for_review() {
    let space = TestSpace::open().await;
    let member = account(false);
    space
        .record(
            Id::new(),
            "preview-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let secret = "sk-proj-Abc123defGHI456jkl";
    let template = template_json(
        "Cart",
        "Ask support@example.com for help.",
        &format!("Use {secret} for the API."),
    );
    let bytes = serde_json::to_vec(&template).unwrap();
    let digest = store_template(&space, &bytes).await;

    let outcome = preview(&space, &member, &digest).await.unwrap();
    let raw = outcome.result.clone();
    assert!(
        !raw.to_string().contains(secret),
        "the preview never echoes a hard-blocked credential"
    );
    let result: BotTemplatePreviewResult = serde_json::from_value(raw).unwrap();
    assert!(result.hard_blocked);
    assert_eq!(result.template.soft_warnings, 1);
    let hard = result
        .warnings
        .iter()
        .find(|hit| matches!(&hit.severity, TemplateSecretSeverity::HardBlock))
        .expect("the credential is reported");
    assert_eq!(hard.path, "instructions");
    assert!(!hard.snippet.contains(secret));
    assert!(hard.snippet.contains("[redacted]"));
    let soft = result
        .warnings
        .iter()
        .find(|hit| matches!(&hit.severity, TemplateSecretSeverity::SoftWarning))
        .expect("the email is reported as a soft warning");
    assert_eq!(soft.path, "description");
    assert!(matches!(&soft.rule, TemplateSecretRule::Email));
}

#[tokio::test]
async fn preview_refuses_missing_malformed_invalid_and_oversize_files() {
    let space = TestSpace::open().await;
    let member = account(false);
    space
        .record(
            Id::new(),
            "preview-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let missing = "00".repeat(32);
    for digest in [missing, "../template".to_owned(), "AB".repeat(32)] {
        let error = refused(preview(&space, &member, &digest).await);
        assert_eq!(error.code(), ErrorCode::NotFound, "{digest}");
        assert_eq!(error.message(), "no such template file");
    }

    let secret = "sk-proj-Abc123defGHI456jkl";
    let invalid = format!("not a template {secret}").into_bytes();
    let invalid_digest = store_template(&space, &invalid).await;
    // The blob store names the bytes by digest; the command must reject them
    // without echoing their text.
    let error = refused(preview(&space, &member, &invalid_digest).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().starts_with("the template is not valid:"));
    assert!(!error.message().contains(secret));

    let wrong_format = template_json("Cart", "Contact support@example.com.", "Help.");
    let wrong_bytes = serde_json::to_vec(&json!({
        "format": "other",
        "version": BOT_TEMPLATE_VERSION,
        "name": wrong_format["name"],
        "description": wrong_format["description"],
        "instructions": wrong_format["instructions"],
    }))
    .unwrap();
    let wrong_digest = store_template(&space, &wrong_bytes).await;
    let error = refused(preview(&space, &member, &wrong_digest).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().starts_with("the template is not valid:"));
    assert!(!error.message().contains("support@example.com"));

    let oversize = vec![b' '; MAX_BOT_TEMPLATE_BYTES + 1];
    let oversize_digest = neha::blob::digest(&oversize);
    let directory = space.home.blobs_dir().join("bot-templates");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(format!("{oversize_digest}.json")), &oversize).unwrap();
    let error = refused(preview(&space, &member, &oversize_digest).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().starts_with("the template is not valid:"));
}

#[tokio::test]
async fn preview_masks_hard_blocked_text_in_its_summary_and_plugin_fields() {
    let space = TestSpace::open().await;
    let member = account(false);
    space
        .record(
            Id::new(),
            "preview-masking-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let secret = "sk-live-ABCDEFGH12345678";
    let template = json!({
        "format": BOT_TEMPLATE_FORMAT,
        "version": BOT_TEMPLATE_VERSION,
        "name": format!("Cart {secret}"),
        "description": format!("A helper for {secret}."),
        "recommended_plugins": [{
            "plugin_id": format!("office-{secret}"),
            "name": format!("Office {secret}"),
            "reason": format!("Recommended by {secret}."),
        }],
    });
    let bytes = serde_json::to_vec(&template).unwrap();
    let digest = store_template(&space, &bytes).await;

    let outcome = preview(&space, &member, &digest).await.unwrap();
    let raw = outcome.result.to_string();
    assert!(
        !raw.contains(secret),
        "preview echoed the credential: {raw}"
    );
    assert!(raw.contains("[redacted]"), "{raw}");
    let result: BotTemplatePreviewResult = serde_json::from_value(outcome.result).unwrap();
    assert!(result.hard_blocked);
    assert!(!result.template.name.contains(secret));
    assert!(!result.template.description.contains(secret));
    assert!(result.template.validate().is_ok());
    for plugin in &result.plugins {
        assert!(!plugin.plugin_id.contains(secret), "{}", plugin.plugin_id);
        assert!(!plugin.name.contains(secret), "{}", plugin.name);
        assert!(!plugin.reason.contains(secret), "{}", plugin.reason);
    }
}

#[tokio::test]
async fn raw_export_includes_only_the_whitelisted_state() {
    let fixture = space_with_bot_seeded(
        "Cart",
        "Shopping helper. Contact support@example.com for help.",
        "Help with shopping.",
    )
    .await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    let bot = fixture.bot;

    let old_rule = Id::new();
    let first_guideline = Id::new();
    let second_guideline = Id::new();
    let user_rule = Id::new();
    let note = Id::new();
    let member_chat = Id::new();
    let reference_digest = space
        .plane
        .blobs
        .put_slice(b"Read coupons first.")
        .await
        .unwrap();
    let script_digest = space
        .plane
        .blobs
        .put_slice(b"print('prices')")
        .await
        .unwrap();
    let price_check = Id::new();
    let gift_wrap = Id::new();
    let office_skill = Id::new();
    let office_plugin = Id::new();
    let linear_plugin = Id::new();
    let linear_server = Id::new();
    let notion_plugin = Id::new();
    let notion_server = Id::new();
    let sentry_plugin = Id::new();
    let sentry_server = Id::new();

    let drafts = vec![
        EventDraft::new(
            EventKind::BotAccessChanged,
            Author::User(owner.id),
            json!({"bot": bot, "access": {"kind": "everyone"}}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(fixture.member.id),
            json!({"chat": member_chat, "owner": fixture.member.id, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory": old_rule,
                "bot": bot,
                "kind": "rule",
                "scope": "owner",
                "author": owner.id,
                "author_bot": false,
                "acting": owner.id,
                "source": Id::new(),
                "source_kind": "run",
                "text": "Old guideline",
            }),
        )
        .acting(owner.id),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory": first_guideline,
                "bot": bot,
                "kind": "rule",
                "scope": "owner",
                "author": owner.id,
                "author_bot": false,
                "acting": owner.id,
                "source": Id::new(),
                "source_kind": "run",
                "text": "Compare prices before buying.",
                "replaces": [old_rule],
            }),
        )
        .acting(owner.id),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory": second_guideline,
                "bot": bot,
                "kind": "rule",
                "scope": "owner",
                "author": owner.id,
                "author_bot": false,
                "acting": owner.id,
                "source": Id::new(),
                "source_kind": "run",
                "text": "Answer in Chinese.",
            }),
        )
        .acting(owner.id),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory": user_rule,
                "bot": bot,
                "kind": "rule",
                "scope": "user",
                "scope_id": member_chat,
                "author": fixture.member.id,
                "author_bot": false,
                "acting": fixture.member.id,
                "source": Id::new(),
                "source_kind": "run",
                "text": "A rule for one other User",
            }),
        )
        .acting(fixture.member.id),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory": note,
                "bot": bot,
                "kind": "note",
                "scope": "owner",
                "author": bot,
                "author_bot": true,
                "acting": owner.id,
                "source": Id::new(),
                "source_kind": "run",
                "text": "A private note",
            }),
        )
        .acting(owner.id),
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(owner.id),
            json!({
                "plugin": office_plugin,
                "name": "office",
                "version": "1.0.0",
                "digest": "b".repeat(64),
                "source": "builtin://official",
                "servers": [],
                "skills": [office_skill],
            }),
        ),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner.id),
            json!({
                "skill": office_skill,
                "library": "space",
                "name": "office-docs",
                "description": "Create documents.",
                "body": "Make documents.",
                "plugin": office_plugin,
            }),
        ),
        EventDraft::new(
            EventKind::BotSkillEnabled,
            Author::User(owner.id),
            json!({"bot": bot, "skill": office_skill}),
        ),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner.id),
            json!({
                "skill": price_check,
                "library": "space",
                "name": "price-check",
                "description": "Compare product prices.",
                "body": "# Price Check\nCompare product prices.",
                "scripts": [{"name": "parse.py", "sha256": script_digest}],
                "references": [{"name": "guide.md", "sha256": reference_digest}],
            }),
        )
        .at_version(2),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner.id),
            json!({
                "skill": gift_wrap,
                "library": "bot",
                "bot": bot,
                "name": "gift-wrap",
                "description": "Suggest gift wrapping.",
                "body": "Wrap gifts.",
            }),
        ),
        EventDraft::new(
            EventKind::BotSkillEnabled,
            Author::User(owner.id),
            json!({"bot": bot, "skill": price_check}),
        ),
        EventDraft::new(
            EventKind::BotSkillEnabled,
            Author::User(owner.id),
            json!({"bot": bot, "skill": gift_wrap}),
        ),
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(owner.id),
            json!({
                "plugin": linear_plugin,
                "name": "linear",
                "version": "1.0.0",
                "digest": "c".repeat(64),
                "source": "builtin://official",
                "servers": [linear_server],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(owner.id),
            json!({
                "server": linear_server,
                "name": "linear-server",
                "url": "https://example.com/linear",
                "scope": "space",
                "by": owner.id,
                "plugin": linear_plugin,
            }),
        ),
        EventDraft::new(
            EventKind::BotMcpEnabled,
            Author::User(owner.id),
            json!({"bot": bot, "server": linear_server}),
        ),
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(owner.id),
            json!({
                "plugin": notion_plugin,
                "name": "notion",
                "version": "1.0.0",
                "digest": "d".repeat(64),
                "source": "builtin://official",
                "servers": [notion_server],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(owner.id),
            json!({
                "server": notion_server,
                "name": "notion-server",
                "url": "https://example.com/notion",
                "scope": "space",
                "by": owner.id,
                "plugin": notion_plugin,
            }),
        ),
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(owner.id),
            json!({
                "plugin": sentry_plugin,
                "name": "sentry",
                "version": "1.0.0",
                "digest": "e".repeat(64),
                "source": "builtin://official",
                "servers": [sentry_server],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(owner.id),
            json!({
                "server": sentry_server,
                "name": "sentry-server",
                "url": "https://example.com/sentry",
                "scope": "space",
                "by": owner.id,
                "plugin": sentry_plugin,
            }),
        ),
        EventDraft::new(
            EventKind::BotMcpEnabled,
            Author::User(owner.id),
            json!({"bot": bot, "server": sentry_server}),
        ),
        EventDraft::new(
            EventKind::PluginDisabled,
            Author::User(owner.id),
            json!({"plugin": sentry_plugin}),
        ),
    ];
    space
        .record(Id::new(), "raw-fixture", drafts, json!({}))
        .await;

    let outcome = export(
        space,
        owner,
        BotTemplateExport {
            bot,
            raw: true,
            file: None,
        },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let result: BotTemplateExportResult = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(result.name, "Cart");
    assert_eq!(result.file_name, format!("Cart{BOT_TEMPLATE_FILE_SUFFIX}"));
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.warnings[0].path, "description");
    assert!(matches!(
        &result.warnings[0].severity,
        TemplateSecretSeverity::SoftWarning
    ));
    assert!(matches!(
        &result.warnings[0].rule,
        TemplateSecretRule::Email
    ));
    let bytes = space
        .plane
        .blobs
        .get_bot_template(&result.file)
        .await
        .unwrap()
        .expect("the raw export is stored");
    assert_eq!(result.size, bytes.len() as u64);
    assert_eq!(result.file, neha::blob::digest(&bytes));
    let template = parse_bot_template(&bytes).unwrap();
    assert_eq!(template.to_canonical_bytes().unwrap(), bytes);
    assert_eq!(template.name, "Cart");
    assert_eq!(
        template.description,
        "Shopping helper. Contact support@example.com for help."
    );
    assert_eq!(
        template.instructions.as_deref(),
        Some("Help with shopping.")
    );
    assert_eq!(
        template.guidelines,
        vec![
            "Compare prices before buying.".to_owned(),
            "Answer in Chinese.".to_owned(),
        ]
    );
    assert!(template.starter_prompts.is_empty());
    assert!(template.setup_notes.is_empty());
    let skills: Vec<&str> = template
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    assert_eq!(skills, vec!["price-check", "gift-wrap"]);
    let price = &template.skills[0];
    assert_eq!(price.description, "Compare product prices.");
    assert_eq!(price.body, "# Price Check\nCompare product prices.");
    assert_eq!(price.references[0].name, "guide.md");
    assert_eq!(price.references[0].content, "Read coupons first.");
    assert_eq!(price.scripts[0].name, "parse.py");
    assert_eq!(price.scripts[0].content, "print('prices')");
    let plugins: Vec<&str> = template
        .recommended_plugins
        .iter()
        .map(|plugin| plugin.plugin_id.as_str())
        .collect();
    assert_eq!(plugins, vec!["linear", "office"]);
    let office = template
        .recommended_plugins
        .iter()
        .find(|plugin| plugin.plugin_id == "office")
        .unwrap();
    assert_eq!(office.name, "office");
    assert_eq!(
        office.reason,
        neha::builtin_plugins::find("office").unwrap().description
    );
}

#[tokio::test]
async fn raw_export_refuses_hard_blocked_credentials_by_path() {
    let api_key = "sk-proj-Abc123defGHI456jkl";
    let github_token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let fixture = space_with_bot_seeded(
        "Cart",
        "Shopping helper",
        &format!("Use {api_key} to call the API."),
    )
    .await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    space
        .record(
            Id::new(),
            "raw-guideline",
            vec![
                EventDraft::new(
                    EventKind::MemoryAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "memory": Id::new(),
                        "bot": fixture.bot,
                        "kind": "rule",
                        "scope": "owner",
                        "author": owner.id,
                        "author_bot": false,
                        "acting": owner.id,
                        "source": Id::new(),
                        "source_kind": "run",
                        "text": format!("Use {github_token} for GitHub."),
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    let error = refused(
        export(
            space,
            owner,
            BotTemplateExport {
                bot: fixture.bot,
                raw: true,
                file: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let message = error.message();
    assert!(message.contains("instructions"), "{message}");
    assert!(message.contains("guidelines[0]"), "{message}");
    assert!(!message.contains(api_key));
    assert!(!message.contains(github_token));
}

#[tokio::test]
async fn export_file_revalidates_and_canonicalizes_a_template() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    let value = template_json(
        "Cart",
        "Shopping helper. Contact support@example.com for help.",
        "Find deals.",
    );
    let pretty = serde_json::to_vec_pretty(&value).unwrap();
    let input_digest = store_template(space, &pretty).await;
    let outcome = export(
        space,
        owner,
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: Some(input_digest.clone()),
        },
    )
    .await
    .unwrap();
    let result: BotTemplateExportResult = serde_json::from_value(outcome.result).unwrap();
    let template = parse_bot_template(&pretty).unwrap();
    let canonical = template.to_canonical_bytes().unwrap();
    let expected_digest = neha::blob::digest(&canonical);
    assert_ne!(expected_digest, input_digest, "the input was not canonical");
    assert_eq!(result.file, expected_digest);
    assert_eq!(result.name, "Cart");
    assert_eq!(result.file_name, format!("Cart{BOT_TEMPLATE_FILE_SUFFIX}"));
    assert_eq!(result.size, canonical.len() as u64);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(
        space
            .plane
            .blobs
            .get_bot_template(&result.file)
            .await
            .unwrap()
            .unwrap(),
        canonical
    );

    let secret = "sk-proj-Abc123defGHI456jkl";
    let hard = template_json(
        "Risky",
        "Risky helper.",
        &format!("Use {secret} to call the API."),
    );
    let hard_digest = store_template(space, &serde_json::to_vec(&hard).unwrap()).await;
    let error = refused(
        export(
            space,
            owner,
            BotTemplateExport {
                bot: fixture.bot,
                raw: false,
                file: Some(hard_digest),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("instructions"));
    assert!(!error.message().contains(secret));

    let conflict = refused(
        export(
            space,
            owner,
            BotTemplateExport {
                bot: fixture.bot,
                raw: true,
                file: Some(input_digest),
            },
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::InvalidArgument);

    for digest in ["00".repeat(32), "../template".to_owned()] {
        let missing = refused(
            export(
                space,
                owner,
                BotTemplateExport {
                    bot: fixture.bot,
                    raw: false,
                    file: Some(digest.clone()),
                },
            )
            .await,
        );
        assert_eq!(missing.code(), ErrorCode::NotFound, "{digest}");
        assert_eq!(missing.message(), "no such template file");
    }
}

#[tokio::test]
async fn export_draft_uses_the_newest_draft_card_and_rechecks_it() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let owner = &fixture.owner;

    let old_bytes = parse_bot_template(
        &serde_json::to_vec(&template_json(
            "Old Cart",
            "Old helper.",
            "Old instructions.",
        ))
        .unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let old_digest = store_template(space, &old_bytes).await;
    let old_template = parse_bot_template(&old_bytes).unwrap();

    let new_value = template_json(
        "Cart",
        "Shopping helper. Contact support@example.com for help.",
        "Find deals.",
    );
    let new_bytes = parse_bot_template(&serde_json::to_vec(&new_value).unwrap())
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let new_digest = store_template(space, &new_bytes).await;
    let new_template = parse_bot_template(&new_bytes).unwrap();

    let imported_bytes = parse_bot_template(
        &serde_json::to_vec(&template_json(
            "Imported",
            "Imported helper.",
            "Do imported things.",
        ))
        .unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let imported_digest = store_template(space, &imported_bytes).await;
    let imported_template = parse_bot_template(&imported_bytes).unwrap();

    record_card_message(
        &fixture,
        BotTemplateCardMode::Draft,
        &old_template,
        old_digest,
        old_bytes.len() as u64,
    )
    .await;
    record_card_message(
        &fixture,
        BotTemplateCardMode::Draft,
        &new_template,
        new_digest.clone(),
        new_bytes.len() as u64,
    )
    .await;
    record_card_message(
        &fixture,
        BotTemplateCardMode::Import,
        &imported_template,
        imported_digest,
        imported_bytes.len() as u64,
    )
    .await;

    let outcome = export(
        space,
        owner,
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: None,
        },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let result: BotTemplateExportResult = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(result.file, new_digest);
    assert_eq!(result.name, "Cart");
    assert_eq!(result.file_name, format!("Cart{BOT_TEMPLATE_FILE_SUFFIX}"));
    assert_eq!(result.size, new_bytes.len() as u64);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.warnings[0].path, "description");

    // A newer draft whose file carries a hard-blocked credential is refused
    // when exported, even though staging would never have stored it.
    let secret = "sk-proj-Abc123defGHI456jkl";
    let risky = template_json(
        "Risky",
        "Risky helper.",
        &format!("Use {secret} to call the API."),
    );
    let risky_bytes = parse_bot_template(&serde_json::to_vec(&risky).unwrap())
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let risky_digest = store_template(space, &risky_bytes).await;
    let risky_template = parse_bot_template(&risky_bytes).unwrap();
    record_card_message(
        &fixture,
        BotTemplateCardMode::Draft,
        &risky_template,
        risky_digest,
        risky_bytes.len() as u64,
    )
    .await;
    let error = refused(
        export(
            space,
            owner,
            BotTemplateExport {
                bot: fixture.bot,
                raw: false,
                file: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("instructions"));
    assert!(!error.message().contains(secret));
}

#[tokio::test]
async fn export_without_a_draft_reports_no_template_draft() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    let request = || BotTemplateExport {
        bot: fixture.bot,
        raw: false,
        file: None,
    };

    let error = refused(export(space, owner, request()).await);
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert!(error.message().contains("no template draft"));

    let bytes = parse_bot_template(
        &serde_json::to_vec(&template_json(
            "Imported",
            "Imported helper.",
            "Do imported things.",
        ))
        .unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let digest = store_template(space, &bytes).await;
    let template = parse_bot_template(&bytes).unwrap();
    record_card_message(
        &fixture,
        BotTemplateCardMode::Import,
        &template,
        digest,
        bytes.len() as u64,
    )
    .await;
    let error = refused(export(space, owner, request()).await);
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert!(error.message().contains("no template draft"));
}

#[tokio::test]
async fn export_is_owner_only() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let member = &fixture.member;
    let bytes = parse_bot_template(
        &serde_json::to_vec(&template_json("Cart", "Helper.", "Help.")).unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let digest = store_template(space, &bytes).await;

    for arguments in [
        BotTemplateExport {
            bot: fixture.bot,
            raw: true,
            file: None,
        },
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: Some(digest),
        },
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: None,
        },
    ] {
        let error = refused(export(space, member, arguments).await);
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error.message(), "no such Bot");
    }
    let missing = refused(
        export(
            space,
            &fixture.owner,
            BotTemplateExport {
                bot: Id::new(),
                raw: true,
                file: None,
            },
        )
        .await,
    );
    assert_eq!(missing.code(), ErrorCode::NotFound);
    assert_eq!(missing.message(), "no such Bot");
}

#[tokio::test]
async fn the_primary_bot_cannot_be_exported_as_a_template() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    space
        .record(
            Id::new(),
            "bot-template-primary-fixture",
            vec![EventDraft::new(
                EventKind::UserPrimaryBotSet,
                Author::User(owner.id),
                json!({"user": owner.id, "bot": fixture.bot}),
            )],
            json!({}),
        )
        .await;
    let bytes = parse_bot_template(
        &serde_json::to_vec(&template_json("Cart", "Helper.", "Help.")).unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let digest = store_template(space, &bytes).await;

    for arguments in [
        BotTemplateExport {
            bot: fixture.bot,
            raw: true,
            file: None,
        },
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: Some(digest),
        },
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: None,
        },
    ] {
        let error = refused(export(space, owner, arguments).await);
        assert_eq!(error.code(), ErrorCode::Forbidden);
        assert_eq!(
            error.message(),
            "the Primary Bot cannot be shared as a template"
        );
    }
}

#[tokio::test]
async fn export_file_names_are_safe_and_bounded() {
    let fixture = space_with_bot().await;
    let space = &fixture.space;
    let owner = &fixture.owner;
    for (name, expected) in [
        ("Cart / Orders!", "Cart-Orders.neha-bot"),
        ("购物助手", "bot-template.neha-bot"),
    ] {
        let bytes = parse_bot_template(
            &serde_json::to_vec(&template_json(name, "Helper.", "Help.")).unwrap(),
        )
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
        let digest = store_template(space, &bytes).await;
        let outcome = export(
            space,
            owner,
            BotTemplateExport {
                bot: fixture.bot,
                raw: false,
                file: Some(digest),
            },
        )
        .await
        .unwrap();
        let result: BotTemplateExportResult = serde_json::from_value(outcome.result).unwrap();
        assert_eq!(result.file_name, expected);
    }

    let long_name = "a".repeat(120);
    let bytes = parse_bot_template(
        &serde_json::to_vec(&template_json(&long_name, "Helper.", "Help.")).unwrap(),
    )
    .unwrap()
    .to_canonical_bytes()
    .unwrap();
    let digest = store_template(space, &bytes).await;
    let outcome = export(
        space,
        owner,
        BotTemplateExport {
            bot: fixture.bot,
            raw: false,
            file: Some(digest),
        },
    )
    .await
    .unwrap();
    let result: BotTemplateExportResult = serde_json::from_value(outcome.result).unwrap();
    assert!(result.file_name.ends_with(BOT_TEMPLATE_FILE_SUFFIX));
    assert!(
        result.file_name.chars().count() <= 120,
        "{} characters: {}",
        result.file_name.chars().count(),
        result.file_name
    );
}

/// Opens a Space with one Owner for the public-link preview tests.
async fn preview_url_space() -> (TestSpace, Account) {
    let mut space = TestSpace::open().await;
    let owner = account(true);
    space
        .record(
            Id::new(),
            "preview-url-user",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({}),
        )
        .await;
    allow_loopback_template_fetch(&mut space);
    (space, owner)
}

#[tokio::test]
async fn preview_from_a_public_template_link_stores_and_returns_the_canonical_digest() {
    let (space, owner) = preview_url_space().await;
    let template = template_json("Cart", "Shopping helper.", "Find the best price.");
    let bytes = serde_json::to_vec(&template).unwrap();
    let canonical = parse_bot_template(&bytes)
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let digest = neha::blob::digest(&canonical);
    let server = FakeTemplateOrigin::serving(bytes).await;
    let url = format!("{}/t/token-value", server.origin);

    let outcome = preview_url(&space, &owner, &url).await.unwrap();

    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let raw = outcome.result.clone();
    let result: BotTemplatePreviewResult = serde_json::from_value(raw).unwrap();
    assert_eq!(result.file, digest);
    assert_eq!(result.size, canonical.len() as u64);
    assert_eq!(result.template.name, "Cart");
    assert_eq!(result.template.description, "Shopping helper.");
    assert!(result.can_install_plugins);
    assert!(!result.hard_blocked);
    assert!(result.warnings.is_empty());
    assert_eq!(
        space
            .plane
            .blobs
            .get_bot_template(&digest)
            .await
            .unwrap()
            .expect("a clean preview stores the canonical bytes"),
        canonical
    );
    assert_eq!(
        stored_bot_templates(&space),
        [format!("{digest}.json")],
        "one canonical template object is stored"
    );
    assert_eq!(server.requests(), ["/t/token-value"]);
}

#[tokio::test]
async fn preview_from_a_public_template_link_never_stores_a_hard_blocked_template() {
    let (space, owner) = preview_url_space().await;
    let secret = "sk-live-ABCDEFGH12345678";
    let template = json!({
        "format": BOT_TEMPLATE_FORMAT,
        "version": BOT_TEMPLATE_VERSION,
        "name": format!("Cart {secret}"),
        "description": format!("A helper for {secret}."),
        "instructions": format!("Use {secret} for the API."),
        "recommended_plugins": [{
            "plugin_id": format!("office-{secret}"),
            "name": format!("Office {secret}"),
            "reason": format!("Recommended by {secret}."),
        }],
    });
    let bytes = serde_json::to_vec(&template).unwrap();
    let canonical = parse_bot_template(&bytes)
        .unwrap()
        .to_canonical_bytes()
        .unwrap();
    let digest = neha::blob::digest(&canonical);
    let server = FakeTemplateOrigin::serving(bytes).await;
    let url = format!("{}/t/token-value", server.origin);

    let outcome = preview_url(&space, &owner, &url).await.unwrap();

    let raw = outcome.result.to_string();
    assert!(
        !raw.contains(secret),
        "preview echoed the credential: {raw}"
    );
    assert!(raw.contains("[redacted]"), "{raw}");
    let result: BotTemplatePreviewResult = serde_json::from_value(outcome.result).unwrap();
    assert!(result.hard_blocked);
    assert_eq!(result.file, digest, "the answer names the canonical digest");
    assert_eq!(
        result.size,
        canonical.len() as u64,
        "the answer names the canonical size"
    );
    assert!(!result.template.name.contains(secret));
    assert!(!result.template.description.contains(secret));
    assert!(result.template.validate().is_ok());
    for plugin in &result.plugins {
        assert!(!plugin.plugin_id.contains(secret), "{}", plugin.plugin_id);
        assert!(!plugin.name.contains(secret), "{}", plugin.name);
        assert!(!plugin.reason.contains(secret), "{}", plugin.reason);
    }
    assert!(
        result.warnings.iter().any(
            |hit| matches!(hit.severity, TemplateSecretSeverity::HardBlock)
                && hit.path == "instructions"
        ),
        "{:?}",
        result.warnings
    );
    assert_eq!(
        space.plane.blobs.get_bot_template(&digest).await.unwrap(),
        None,
        "a hard-blocked preview leaves no downloadable bytes"
    );
    assert!(
        stored_bot_templates(&space).is_empty(),
        "no bot-templates object is stored for a hard-blocked preview"
    );
    assert_eq!(server.requests(), ["/t/token-value"]);
}

#[tokio::test]
async fn preview_from_a_public_template_link_maps_fetch_and_template_failures() {
    let (space, owner) = preview_url_space().await;
    let unreachable = "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.";
    for status in [404, 410] {
        let server = FakeTemplateOrigin::status(status).await;
        let url = format!("{}/t/token-value", server.origin);
        let error = refused(preview_url(&space, &owner, &url).await);
        assert_eq!(error.code(), ErrorCode::NotFound, "status {status}");
        assert_eq!(
            error.message(),
            "This template link is no longer available."
        );
        assert_eq!(server.requests(), ["/t/token-value"]);
    }
    for server in [
        FakeTemplateOrigin::status(500).await,
        FakeTemplateOrigin::closing().await,
    ] {
        let url = format!("{}/t/token-value", server.origin);
        let error = refused(preview_url(&space, &owner, &url).await);
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), unreachable);
        assert_eq!(server.requests(), ["/t/token-value"]);
    }

    let secret = "sk-proj-Abc123defGHI456jkl";
    let invalid = format!("not a template {secret}").into_bytes();
    let server = FakeTemplateOrigin::serving(invalid).await;
    let url = format!("{}/t/token-value", server.origin);
    let error = refused(preview_url(&space, &owner, &url).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().starts_with("the template is not valid:"));
    assert!(!error.message().contains(secret));
    assert_eq!(server.requests(), ["/t/token-value"]);
    assert!(stored_bot_templates(&space).is_empty());

    let untouched = FakeTemplateOrigin::serving(
        serde_json::to_vec(&template_json("Cart", "Helper.", "Help.")).unwrap(),
    )
    .await;
    for url in ["not a url", "ftp://pages.example.com/t/token"] {
        let error = refused(preview_url(&space, &owner, url).await);
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{url}");
        assert_eq!(error.message(), unreachable, "{url}");
    }
    assert!(
        untouched.requests().is_empty(),
        "a malformed or unsupported link never reaches an origin: {:?}",
        untouched.requests()
    );
}

#[tokio::test]
async fn preview_refuses_requests_without_exactly_one_template_source() {
    let (space, owner) = preview_url_space().await;
    let needs_one = "a template request needs either a file or a URL";
    let both = "a template request takes either a file or a URL, not both";
    for (file, url) in [
        (None, None),
        (Some(String::new()), None),
        (None, Some("   ".to_owned())),
    ] {
        let error = refused(preview_payload(&space, &owner, file, url).await);
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), needs_one);
    }
    let error = refused(
        preview_payload(
            &space,
            &owner,
            Some("a".repeat(64)),
            Some("https://pages.example.com/t/token".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(error.message(), both);
    assert!(stored_bot_templates(&space).is_empty());
}
