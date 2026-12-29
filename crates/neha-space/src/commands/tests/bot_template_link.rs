//! Public Bot template link command tests: publish, status, revoke, and the
//! Bot deletion cascade.

use super::test_support::*;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::role::Role;
use neha::surface::{BotTemplatePublish, BotTemplateRevoke, BotTemplateStatus, CommandCall};
use neha::template::{
    BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplate, scan_template_secrets,
};

use crate::commands::{Outcome, execute};
use crate::config::{AddressMode, DeploymentMode, PublicPagesConfig};
use crate::error::ApiError;
use crate::identity::{Account, Session};
use neha_space_api::responses::{
    BotTemplatePublishResult, BotTemplateRevokeResult, BotTemplateStatusResult,
};

const PUBLIC_ORIGIN: &str = "https://pages.example.com";
const HARD_SECRET: &str = "sk-proj-Abc123defGHI456jkl";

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

fn account(id: Id, role: Role) -> Account {
    Account {
        id,
        display_name: if role == Role::Owner {
            "Ada".to_owned()
        } else {
            "Eve".to_owned()
        },
        is_admin: role.administers(),
        role,
    }
}

fn secret_name(bot: Id) -> String {
    format!("bot-template-public-link:{bot}")
}

struct Fixture {
    space: TestSpace,
    owner: Account,
    member: Account,
    bot: Id,
    primary: Id,
}

async fn space_with_bots() -> Fixture {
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
            "bot-template-link-fixture",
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
                        "name": "Cart",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": chat, "owner": owner_id, "bot": bot}),
                ),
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
    let mut fixture = Fixture {
        space,
        owner: account(owner_id, Role::Owner),
        member: account(member_id, Role::Member),
        bot,
        primary,
    };
    fixture.space.update_config(|config| {
        config.public_pages = PublicPagesConfig {
            origin: Some(PUBLIC_ORIGIN.to_owned()),
            allow_public_page_links: true,
        };
    });
    fixture
}

fn template(name: &str, description: &str, instructions: &str) -> BotTemplate {
    BotTemplate {
        format: BOT_TEMPLATE_FORMAT.to_owned(),
        version: BOT_TEMPLATE_VERSION,
        name: name.to_owned(),
        description: description.to_owned(),
        picture: None,
        instructions: (!instructions.is_empty()).then(|| instructions.to_owned()),
        guidelines: Vec::new(),
        starter_prompts: Vec::new(),
        skills: Vec::new(),
        recommended_plugins: Vec::new(),
        setup_notes: Vec::new(),
    }
}

async fn store_template(space: &TestSpace, template: &BotTemplate) -> (String, Vec<u8>) {
    let bytes = template.to_canonical_bytes().unwrap();
    let file = store_bytes(space, &bytes).await;
    (file, bytes)
}

async fn store_bytes(space: &TestSpace, bytes: &[u8]) -> String {
    let digest = neha::blob::digest(bytes);
    space
        .plane
        .blobs
        .put_bot_template(&digest, bytes)
        .await
        .unwrap();
    digest
}

async fn run_with(
    space: &TestSpace,
    deployment: DeploymentMode,
    account: &Account,
    command_id: Id,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    let context = space.context_in_deployment(deployment);
    execute(&context, account, &session(), command_id, command).await
}

async fn run(
    space: &TestSpace,
    deployment: DeploymentMode,
    account: &Account,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    run_with(space, deployment, account, Id::new(), command).await
}

async fn publish_with(
    space: &TestSpace,
    deployment: DeploymentMode,
    account: &Account,
    command_id: Id,
    bot: Id,
    file: &str,
) -> Result<Outcome, ApiError> {
    run_with(
        space,
        deployment,
        account,
        command_id,
        CommandCall::BotTemplatePublish(BotTemplatePublish {
            bot,
            file: file.to_owned(),
        }),
    )
    .await
}

async fn publish(
    space: &TestSpace,
    account: &Account,
    bot: Id,
    file: &str,
) -> Result<Outcome, ApiError> {
    publish_with(
        space,
        DeploymentMode::Standalone,
        account,
        Id::new(),
        bot,
        file,
    )
    .await
}

async fn status(space: &TestSpace, account: &Account, bot: Id) -> Result<Outcome, ApiError> {
    run(
        space,
        DeploymentMode::Standalone,
        account,
        CommandCall::BotTemplateStatus(BotTemplateStatus { bot }),
    )
    .await
}

async fn status_result(space: &TestSpace, account: &Account, bot: Id) -> BotTemplateStatusResult {
    let outcome = status(space, account, bot).await.unwrap();
    serde_json::from_value(outcome.result).unwrap()
}

async fn revoke_with(
    space: &TestSpace,
    account: &Account,
    command_id: Id,
    bot: Id,
) -> Result<Outcome, ApiError> {
    run_with(
        space,
        DeploymentMode::Standalone,
        account,
        command_id,
        CommandCall::BotTemplateRevoke(BotTemplateRevoke { bot }),
    )
    .await
}

async fn revoke(space: &TestSpace, account: &Account, bot: Id) -> Result<Outcome, ApiError> {
    revoke_with(space, account, Id::new(), bot).await
}

fn token_digest(token: &str) -> String {
    let raw = URL_SAFE_NO_PAD.decode(token).unwrap();
    super::super::public_link_token_hash(&raw)
}

fn refused<T>(result: Result<T, ApiError>) -> ApiError {
    match result {
        Ok(_) => panic!("the command must be refused"),
        Err(error) => error,
    }
}

fn parsed<T: serde::de::DeserializeOwned>(result: &Value) -> T {
    serde_json::from_value(result.clone()).unwrap()
}

#[tokio::test]
async fn a_published_link_keeps_its_url_and_replaces_the_snapshot_on_update() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file_a, bytes_a) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;

    let command = Id::new();
    let published = publish_with(
        &fixture.space,
        DeploymentMode::Standalone,
        owner,
        command,
        bot,
        &file_a,
    )
    .await
    .unwrap();
    assert_eq!(published.result, json!({"bot": bot}));
    assert!(
        !serde_json::to_string(&published.result)
            .unwrap()
            .contains("token"),
        "the publish result carries no link or token"
    );
    let result: BotTemplatePublishResult = parsed(&published.result);
    assert_eq!(result.bot, bot);
    assert_eq!(published.events.len(), 1);
    let event = &published.events[0];
    assert_eq!(event.kind, EventKind::BotTemplateLinkPublished);
    assert_eq!(event.author, Author::User(owner.id));
    assert_eq!(event.data["bot"], json!(bot));

    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .expect("the published link has a row");
    let token_hash = row.token_hash.clone().expect("an active link has a hash");
    assert_eq!(row.revoked_at, None);
    assert_eq!(row.published_at, event.at);
    assert_eq!(row.updated_at, event.at);
    assert_eq!(row.seq, event.seq);
    assert_eq!(event.data["token_hash"], json!(token_hash));
    assert_eq!(token_hash.len(), 64);
    assert!(
        token_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "the record carries only the lowercase hex digest"
    );

    let token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .expect("the raw token is sealed in the auxiliary secret");
    assert_eq!(token.len(), 43);
    assert_eq!(token_digest(&token), token_hash);
    assert_eq!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&token_hash)
            .await
            .unwrap()
            .unwrap(),
        bytes_a
    );
    assert!(!serde_json::to_string(&event.data).unwrap().contains(&token));
    let recorded = fixture
        .space
        .plane
        .store
        .command(command)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        recorded.actor_id,
        Some(owner.id),
        "the receipt names its actor"
    );
    assert!(
        recorded.result.as_ref().unwrap().get("user").is_none(),
        "the recorded answer carries no owner marker"
    );
    assert!(
        !serde_json::to_string(&recorded.result)
            .unwrap()
            .contains(&token),
        "the recorded command result never holds the raw token"
    );

    let first_status = status_result(&fixture.space, owner, bot).await;
    let url = first_status.url.clone().expect("the owner sees the URL");
    assert_eq!(url, format!("{PUBLIC_ORIGIN}/t/{token}"));
    assert_eq!(first_status.published_at, Some(event.at));
    assert_eq!(first_status.updated_at, Some(event.at));
    assert_eq!(first_status.revoked_at, None);
    assert_eq!(first_status.snapshot.as_deref(), Some(file_a.as_str()));
    assert_eq!(first_status.snapshot, Some(neha::blob::digest(&bytes_a)));

    // Replaying the same command returns the same answer and writes nothing.
    let replay = publish_with(
        &fixture.space,
        DeploymentMode::Standalone,
        owner,
        command,
        bot,
        &file_a,
    )
    .await
    .unwrap();
    assert_eq!(replay.result, published.result);
    assert!(replay.events.is_empty());
    let replay_row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replay_row.seq, row.seq);

    // Updating keeps the sealed token and URL while replacing the snapshot.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let (file_b, bytes_b) = store_template(
        &fixture.space,
        &template("Cart", "Updated helper", "Use the new outline."),
    )
    .await;
    assert_ne!(file_a, file_b);
    let updated = publish(&fixture.space, owner, bot, &file_b).await.unwrap();
    assert_eq!(updated.result, json!({"bot": bot}));
    let update_event = &updated.events[0];
    assert_eq!(update_event.kind, EventKind::BotTemplateLinkPublished);
    let updated_row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_row.token_hash.as_deref(), Some(token_hash.as_str()));
    assert_eq!(updated_row.published_at, row.published_at);
    assert!(
        update_event.at > row.published_at,
        "the update lands after the first publication"
    );
    assert_eq!(updated_row.updated_at, update_event.at);
    assert_eq!(updated_row.seq, update_event.seq);
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap()
            .as_deref(),
        Some(token.as_str())
    );
    assert_eq!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&token_hash)
            .await
            .unwrap()
            .unwrap(),
        bytes_b
    );
    let updated_status = status_result(&fixture.space, owner, bot).await;
    assert_eq!(updated_status.url.as_deref(), Some(url.as_str()));
    assert_eq!(updated_status.published_at, Some(row.published_at));
    assert_eq!(updated_status.updated_at, Some(update_event.at));
    assert_eq!(updated_status.revoked_at, None);
    assert_eq!(updated_status.snapshot.as_deref(), Some(file_b.as_str()));
}

#[tokio::test]
async fn a_revoked_link_tombstones_and_a_new_publish_mints_a_fresh_token() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file_a, _bytes_a) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;
    let published = publish(&fixture.space, owner, bot, &file_a).await.unwrap();
    let first_event = &published.events[0];
    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    let first_hash = row.token_hash.clone().unwrap();
    let first_token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let revoke_command = Id::new();
    let revoked = revoke_with(&fixture.space, owner, revoke_command, bot)
        .await
        .unwrap();
    assert_eq!(revoked.result, json!({"bot": bot, "revoked": true}));
    let revoke_result: BotTemplateRevokeResult = parsed(&revoked.result);
    assert!(revoke_result.revoked);
    let revoke_event = &revoked.events[0];
    assert_eq!(revoke_event.kind, EventKind::BotTemplateLinkRevoked);
    assert_eq!(revoke_event.author, Author::User(owner.id));
    assert_eq!(revoke_event.data["bot"], json!(bot));
    assert!(revoke_event.at > first_event.at);

    let tombstone = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tombstone.token_hash, None);
    assert_eq!(tombstone.published_at, first_event.at);
    assert_eq!(tombstone.revoked_at, Some(revoke_event.at));
    assert_eq!(tombstone.updated_at, revoke_event.at);
    assert_eq!(tombstone.seq, revoke_event.seq);
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&first_hash)
            .await
            .unwrap()
            .is_none(),
        "the revoked snapshot is gone, so the public route answers not found"
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );

    let revoked_status = status_result(&fixture.space, owner, bot).await;
    assert_eq!(revoked_status.url, None);
    assert_eq!(revoked_status.snapshot, None);
    assert_eq!(revoked_status.published_at, Some(first_event.at));
    assert_eq!(revoked_status.updated_at, Some(revoke_event.at));
    assert_eq!(revoked_status.revoked_at, Some(revoke_event.at));

    // Replaying the revoke and revoking a tombstone both answer without a new
    // event or side effect.
    let replay = revoke_with(&fixture.space, owner, revoke_command, bot)
        .await
        .unwrap();
    assert_eq!(replay.result, revoked.result);
    assert!(replay.events.is_empty());
    let again = revoke(&fixture.space, owner, bot).await.unwrap();
    assert_eq!(again.result, json!({"bot": bot, "revoked": false}));
    assert!(again.events.is_empty());
    let still = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(still.seq, tombstone.seq);

    // Publishing after a tombstone mints a new token and resets publication time.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let (file_b, bytes_b) = store_template(
        &fixture.space,
        &template("Cart", "Fresh helper", "Start again."),
    )
    .await;
    let republished = publish(&fixture.space, owner, bot, &file_b).await.unwrap();
    let republish_event = &republished.events[0];
    assert_eq!(republish_event.kind, EventKind::BotTemplateLinkPublished);
    let active = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    let second_hash = active.token_hash.clone().unwrap();
    assert_ne!(second_hash, first_hash);
    assert_eq!(active.revoked_at, None);
    assert_eq!(active.published_at, republish_event.at);
    assert_eq!(active.updated_at, republish_event.at);
    assert!(active.published_at > tombstone.revoked_at.unwrap());
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&first_hash)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&second_hash)
            .await
            .unwrap()
            .unwrap(),
        bytes_b
    );
    let second_token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(second_token, first_token);
    assert_eq!(token_digest(&second_token), second_hash);
    let republished_status = status_result(&fixture.space, owner, bot).await;
    let second_url = republished_status.url.expect("the new link has a URL");
    assert!(second_url.ends_with(&format!("/t/{second_token}")));
    assert_ne!(second_url, format!("{PUBLIC_ORIGIN}/t/{first_token}"));
    assert_eq!(republished_status.revoked_at, None);
    assert_eq!(
        republished_status.snapshot.as_deref(),
        Some(file_b.as_str())
    );
}

#[tokio::test]
async fn only_the_owner_reads_or_changes_a_link_and_the_primary_bot_is_refused() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let member = &fixture.member;
    let bot = fixture.bot;
    let primary = fixture.primary;
    let (file, _bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;

    // The Primary Bot can be inspected but never published or revoked.
    let error = refused(publish(&fixture.space, owner, primary, &file).await);
    assert_eq!(error.code(), ErrorCode::Forbidden);
    assert_eq!(
        error.message(),
        "the Primary Bot cannot be shared as a template"
    );
    let primary_status = status_result(&fixture.space, owner, primary).await;
    assert_eq!(primary_status.bot, primary);
    assert_eq!(primary_status.url, None);
    assert_eq!(primary_status.published_at, None);
    assert_eq!(primary_status.updated_at, None);
    assert_eq!(primary_status.revoked_at, None);
    assert_eq!(primary_status.snapshot, None);
    let primary_revoke = revoke(&fixture.space, owner, primary).await.unwrap();
    assert_eq!(
        primary_revoke.result,
        json!({"bot": primary, "revoked": false})
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(primary)
            .await
            .unwrap()
            .is_none()
    );

    // A Bot that never published answers all empty fields.
    let never = status_result(&fixture.space, owner, bot).await;
    assert_eq!(never.bot, bot);
    assert_eq!(never.url, None);
    assert_eq!(never.published_at, None);
    assert_eq!(never.updated_at, None);
    assert_eq!(never.revoked_at, None);
    assert_eq!(never.snapshot, None);
    let published = publish(&fixture.space, owner, bot, &file).await.unwrap();
    let hash = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap()
        .token_hash
        .unwrap();
    let url = status_result(&fixture.space, owner, bot).await.url.unwrap();

    // A Member who may use the Bot still cannot read or change its link.
    for result in [
        status(&fixture.space, member, bot).await,
        publish(&fixture.space, member, bot, &file).await,
        revoke(&fixture.space, member, bot).await,
    ] {
        let error = refused(result);
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error.message(), "no such Bot");
    }
    // The refused attempts changed nothing.
    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.token_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(row.revoked_at, None);
    assert_eq!(
        status_result(&fixture.space, owner, bot)
            .await
            .url
            .as_deref(),
        Some(url.as_str())
    );
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&hash)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(published.events.len(), 1);
}

#[tokio::test]
async fn publish_refuses_bad_templates_without_writing_anything() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;

    // A file name that is not a digest, and a digest with no stored file.
    let invalid_name = refused(publish(&fixture.space, owner, bot, "not-a-digest").await);
    assert_eq!(invalid_name.code(), ErrorCode::NotFound);
    let missing = refused(publish(&fixture.space, owner, bot, &"f".repeat(64)).await);
    assert_eq!(missing.code(), ErrorCode::NotFound);

    // Stored bytes that do not parse as a template.
    let invalid_file = store_bytes(&fixture.space, b"not a template").await;
    let invalid = refused(publish(&fixture.space, owner, bot, &invalid_file).await);
    assert_eq!(invalid.code(), ErrorCode::InvalidArgument);
    assert!(
        invalid.message().starts_with("the template is not valid: "),
        "{}",
        invalid.message()
    );

    // A template with a credential in two fields is refused by deduplicated
    // field path and never stores a snapshot or sealed token.
    let mut hard = template("Cart", "Shopping helper", &format!("Use {HARD_SECRET}."));
    hard.guidelines.push(format!("Never share {HARD_SECRET}."));
    let hard_file = store_template(&fixture.space, &hard).await.0;
    let error = refused(publish(&fixture.space, owner, bot, &hard_file).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        error.message(),
        "the template carries credentials at instructions, guidelines[0]"
    );
    assert!(!error.message().contains(HARD_SECRET));

    // Stored bytes that parse but are not the canonical encoding are refused.
    let pretty = serde_json::to_vec_pretty(&template("Cart", "Pretty", "Spacing.")).unwrap();
    let pretty_file = store_bytes(&fixture.space, &pretty).await;
    let error = refused(publish(&fixture.space, owner, bot, &pretty_file).await);
    assert_eq!(error.code(), ErrorCode::Internal);

    // None of the refused publishes wrote a link, a secret, or an event.
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );
    let never = status_result(&fixture.space, owner, bot).await;
    assert_eq!(never.url, None);
    assert_eq!(never.snapshot, None);
    assert_eq!(never.published_at, None);

    // A soft warning is allowed; the owner can publish after reviewing it.
    let soft = template(
        "Cart",
        "Shopping helper",
        "Questions go to support@example.com.",
    );
    let scan = scan_template_secrets(&soft);
    assert!(!scan.hard_blocked());
    assert!(scan.soft_count() > 0);
    let (soft_file, _soft_bytes) = store_template(&fixture.space, &soft).await;
    let published = publish(&fixture.space, owner, bot, &soft_file)
        .await
        .unwrap();
    assert_eq!(published.result, json!({"bot": bot}));
    let result = status_result(&fixture.space, owner, bot).await;
    assert_eq!(result.snapshot.as_deref(), Some(soft_file.as_str()));
}

#[tokio::test]
async fn status_hides_the_url_when_links_are_off_and_fails_closed_on_a_bad_secret() {
    let mut fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file, bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;
    publish(&fixture.space, owner, bot, &file).await.unwrap();
    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    let hash = row.token_hash.clone().unwrap();
    let token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .unwrap();

    // Turning public links off hides the URL without failing the owner's read.
    fixture.space.update_config(|config| {
        config.public_pages.allow_public_page_links = false;
    });
    let disabled = status_result(&fixture.space, owner, bot).await;
    assert_eq!(disabled.url, None);
    assert_eq!(disabled.published_at, Some(row.published_at));
    assert_eq!(disabled.updated_at, Some(row.updated_at));
    assert_eq!(disabled.revoked_at, None);
    assert_eq!(disabled.snapshot.as_deref(), Some(file.as_str()));
    // A Local deployment never serves the link either.
    let local = run(
        &fixture.space,
        DeploymentMode::Local,
        owner,
        CommandCall::BotTemplateStatus(BotTemplateStatus { bot }),
    )
    .await
    .unwrap();
    let local: BotTemplateStatusResult = serde_json::from_value(local.result).unwrap();
    assert_eq!(local.url, None);
    assert_eq!(local.snapshot.as_deref(), Some(file.as_str()));
    fixture.space.update_config(|config| {
        config.public_pages.allow_public_page_links = true;
    });

    // A missing snapshot is reported as no snapshot while the link stays up.
    fixture
        .space
        .plane
        .blobs
        .delete_public_template(&hash)
        .await
        .unwrap();
    let missing_snapshot = status_result(&fixture.space, owner, bot).await;
    assert!(missing_snapshot.url.is_some());
    assert_eq!(missing_snapshot.snapshot, None);
    fixture
        .space
        .plane
        .blobs
        .put_public_template(&hash, &bytes)
        .await
        .unwrap();

    // A missing secret fails closed instead of silently rotating the URL.
    fixture
        .space
        .plane
        .secrets
        .delete_named_secret(&secret_name(bot))
        .await
        .unwrap();
    let error = refused(status(&fixture.space, owner, bot).await);
    assert_eq!(error.code(), ErrorCode::Internal);
    let update_file = store_template(
        &fixture.space,
        &template("Cart", "Updated", "Updated instructions."),
    )
    .await
    .0;
    let error = refused(publish(&fixture.space, owner, bot, &update_file).await);
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .unwrap()
            .token_hash
            .as_deref(),
        Some(hash.as_str())
    );
    assert_eq!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&hash)
            .await
            .unwrap()
            .unwrap(),
        bytes
    );

    // A token that hashes to another value also fails closed.
    let other = URL_SAFE_NO_PAD.encode([0x11_u8; 32]);
    fixture
        .space
        .plane
        .secrets
        .put_named_secret(&secret_name(bot), other.as_bytes())
        .await
        .unwrap();
    let error = refused(status(&fixture.space, owner, bot).await);
    assert_eq!(error.code(), ErrorCode::Internal);
    let error = refused(publish(&fixture.space, owner, bot, &update_file).await);
    assert_eq!(error.code(), ErrorCode::Internal);

    // Restoring the sealed token restores the same URL.
    fixture
        .space
        .plane
        .secrets
        .put_named_secret(&secret_name(bot), token.as_bytes())
        .await
        .unwrap();
    let restored = status_result(&fixture.space, owner, bot).await;
    assert_eq!(restored.url, Some(format!("{PUBLIC_ORIGIN}/t/{token}")));
}

#[tokio::test]
async fn revoke_retries_finish_after_a_partial_cleanup_and_clear_leftovers() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file, _bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;
    publish(&fixture.space, owner, bot, &file).await.unwrap();
    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    let hash = row.token_hash.clone().unwrap();
    let token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .unwrap();

    // Simulate an interrupted revoke: the row is still active while the
    // snapshot and sealed token are already gone. A retry must still finish.
    fixture
        .space
        .plane
        .blobs
        .delete_public_template(&hash)
        .await
        .unwrap();
    fixture
        .space
        .plane
        .secrets
        .delete_named_secret(&secret_name(bot))
        .await
        .unwrap();
    let finished = revoke(&fixture.space, owner, bot).await.unwrap();
    assert_eq!(finished.result, json!({"bot": bot, "revoked": true}));
    assert_eq!(finished.events[0].kind, EventKind::BotTemplateLinkRevoked);
    let tombstone = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tombstone.token_hash, None);
    assert_eq!(tombstone.revoked_at, Some(finished.events[0].at));
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&hash)
            .await
            .unwrap()
            .is_none()
    );

    // A tombstone keeps its state; revoking again clears any leftover sealed
    // token without appending another event.
    fixture
        .space
        .plane
        .secrets
        .put_named_secret(&secret_name(bot), token.as_bytes())
        .await
        .unwrap();
    let again = revoke(&fixture.space, owner, bot).await.unwrap();
    assert_eq!(again.result, json!({"bot": bot, "revoked": false}));
    assert!(again.events.is_empty());
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );
    let still = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(still, tombstone);
}

#[tokio::test]
async fn a_local_or_unconfigured_space_refuses_to_publish_a_link() {
    let mut fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file, _bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;

    // A Local deployment never serves a public link.
    let local = refused(
        publish_with(
            &fixture.space,
            DeploymentMode::Local,
            owner,
            Id::new(),
            bot,
            &file,
        )
        .await,
    );
    assert_eq!(local.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        local.message(),
        "public Bot template links are not enabled for this Space"
    );

    // The shared public-pages switch must be on.
    fixture.space.update_config(|config| {
        config.public_pages.allow_public_page_links = false;
    });
    let off = refused(publish(&fixture.space, owner, bot, &file).await);
    assert_eq!(off.code(), ErrorCode::InvalidArgument);
    fixture.space.update_config(|config| {
        config.public_pages.allow_public_page_links = true;
        config.public_pages.origin = None;
    });
    let no_origin = refused(publish(&fixture.space, owner, bot, &file).await);
    assert_eq!(no_origin.code(), ErrorCode::InvalidArgument);
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );

    // A Space-scoped deployment publishes with its Space id in the URL.
    fixture.space.update_config(|config| {
        config.public_pages.origin = Some(PUBLIC_ORIGIN.to_owned());
        config.policy.address_mode = AddressMode::Subdomain {
            domain: "neha.example.com".to_owned(),
        };
    });
    publish(&fixture.space, owner, bot, &file).await.unwrap();
    let scoped = status_result(&fixture.space, owner, bot).await;
    let url = scoped.url.expect("the scoped link has a URL");
    let space_id = &fixture.space.plane.space_id;
    assert!(
        url.starts_with(&format!("{PUBLIC_ORIGIN}/t/{space_id}/")),
        "{url}"
    );
    assert_eq!(url.rsplit('/').next().unwrap().len(), 43);
}

#[tokio::test]
async fn deleting_a_bot_clears_its_public_template_link_and_assets() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file, _bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;
    publish(&fixture.space, owner, bot, &file).await.unwrap();
    let hash = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap()
        .token_hash
        .unwrap();

    let delete_command = Id::new();
    let deleted = run_with(
        &fixture.space,
        DeploymentMode::Standalone,
        owner,
        delete_command,
        CommandCall::BotDelete { bot },
    )
    .await
    .unwrap();
    assert!(
        deleted
            .events
            .iter()
            .any(|event| event.kind == EventKind::BotDeleted)
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_none(),
        "the BotDeleted projection removes the link row"
    );
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&hash)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );
    let missing = refused(status(&fixture.space, owner, bot).await);
    assert_eq!(missing.code(), ErrorCode::NotFound);

    // Replaying the delete is safe and leaves nothing to clean.
    let replay = run_with(
        &fixture.space,
        DeploymentMode::Standalone,
        owner,
        delete_command,
        CommandCall::BotDelete { bot },
    )
    .await
    .unwrap();
    assert_eq!(replay.result, deleted.result);
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .space
            .plane
            .blobs
            .get_public_template(&hash)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn deleting_a_bot_with_a_revoked_link_removes_its_tombstone() {
    let fixture = space_with_bots().await;
    let owner = &fixture.owner;
    let bot = fixture.bot;
    let (file, _bytes) = store_template(
        &fixture.space,
        &template("Cart", "Shopping helper", "Help with shopping."),
    )
    .await;
    publish(&fixture.space, owner, bot, &file).await.unwrap();
    revoke(&fixture.space, owner, bot).await.unwrap();
    // Leave a stale sealed token behind to prove the cascade clears it too.
    fixture
        .space
        .plane
        .secrets
        .put_named_secret(&secret_name(bot), b"leftover")
        .await
        .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_some()
    );
    let deleted = run(
        &fixture.space,
        DeploymentMode::Standalone,
        owner,
        CommandCall::BotDelete { bot },
    )
    .await
    .unwrap();
    assert!(
        deleted
            .events
            .iter()
            .any(|event| event.kind == EventKind::BotDeleted)
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .reader()
            .bot_template_link(bot)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .space
            .plane
            .secrets
            .get_named_secret(&secret_name(bot))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn concurrent_publishes_serialize_on_one_active_link() {
    use std::sync::Arc;

    let fixture = Arc::new(space_with_bots().await);
    let bot = fixture.bot;
    let (file_a, bytes_a) = store_template(
        &fixture.space,
        &template("Cart", "First helper", "First instructions."),
    )
    .await;
    let (file_b, bytes_b) = store_template(
        &fixture.space,
        &template("Cart", "Second helper", "Second instructions."),
    )
    .await;

    let mut handles = Vec::new();
    for file in [file_a.clone(), file_b.clone()] {
        let space = fixture.clone();
        let owner = fixture.owner.clone();
        handles.push(tokio::spawn(async move {
            publish_with(
                &space.space,
                DeploymentMode::Standalone,
                &owner,
                Id::new(),
                bot,
                &file,
            )
            .await
        }));
    }
    let mut outcomes = Vec::new();
    for handle in handles {
        outcomes.push(handle.await.unwrap().unwrap());
    }
    let first_event = &outcomes[0].events[0];
    let second_event = &outcomes[1].events[0];
    assert_eq!(first_event.kind, EventKind::BotTemplateLinkPublished);
    assert_eq!(second_event.kind, EventKind::BotTemplateLinkPublished);
    assert_eq!(
        first_event.data["token_hash"],
        second_event.data["token_hash"]
    );

    let row = fixture
        .space
        .plane
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .unwrap()
        .unwrap();
    let hash = row.token_hash.clone().unwrap();
    assert_eq!(first_event.data["token_hash"], json!(hash));
    assert_eq!(row.revoked_at, None);
    let (earlier, later) = if first_event.seq < second_event.seq {
        (first_event, second_event)
    } else {
        (second_event, first_event)
    };
    assert_eq!(row.published_at, earlier.at);
    assert_eq!(row.updated_at, later.at);
    let token = fixture
        .space
        .plane
        .secrets
        .get_named_secret(&secret_name(bot))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(token_digest(&token), hash);
    let snapshot = fixture
        .space
        .plane
        .blobs
        .get_public_template(&hash)
        .await
        .unwrap()
        .unwrap();
    let expected = if outcomes[0].events[0].seq == later.seq {
        &bytes_a
    } else {
        &bytes_b
    };
    assert_eq!(&snapshot, expected);
    let status = status_result(&fixture.space, &fixture.owner, bot).await;
    assert_eq!(
        status.snapshot,
        Some(neha::blob::digest(&snapshot)),
        "the status digest names the stored snapshot"
    );
}
