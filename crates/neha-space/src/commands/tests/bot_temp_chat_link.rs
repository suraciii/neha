//! 24-hour temporary Bot chat link command tests: create, status, revoke,
//! feature flag gating, secret scanning, Personal Model / Primary Bot refusals,
//! Bot delete and Personal Model switch auto-revocation, TempChatGuard limits,
//! and Space maintenance reclamation of expired links.

use super::test_support::*;

use std::time::{Duration, Instant};

use neha::flags::FeatureFlag;
use neha::memory::{MemoryKind, MemoryScope};
use neha::role::Role;
use neha::surface::{
    BotTempChatCreate, BotTempChatRevoke, BotTempChatStatus, BotUpdate, CommandCall, LabsSet,
};

use super::super::bot_temp_chat_link::{
    MAX_GUARD_ENTRIES, TEMP_CHAT_MAX_MESSAGES, TempChatConsumeError, TempChatGuard,
    TempChatLimitError, consume_temp_chat_message, read_sealed_link,
};
use crate::commands::retention_loop::run_once;
use crate::commands::{Outcome, execute};
use crate::config::{AddressMode, DeploymentMode, EventRetentionPolicy, PublicPagesConfig};
use crate::error::ApiError;
use crate::identity::{Account, Session};
use neha_space_api::responses::{BotTempChatRevokeResult, BotTempChatStatusResult};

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

struct Fixture {
    space: TestSpace,
    owner: Account,
    member: Account,
    bot: Id,
    primary: Id,
    space_model: Id,
    personal_model: Id,
}

async fn space_with_bots(enable_flag: bool) -> Fixture {
    let mut space = TestSpace::open().await;
    space.update_config(|config| {
        config.public_pages = PublicPagesConfig {
            origin: Some(PUBLIC_ORIGIN.to_owned()),
            allow_public_page_links: true,
        };
        config.policy.address_mode = AddressMode::SingleOrigin {
            default_address: "default".to_owned(),
        };
    });
    let owner_id = Id::new();
    let member_id = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let primary = Id::new();
    let primary_chat = Id::new();
    let primary_computer = Id::new();
    let space_provider = Id::new();
    let space_model = Id::new();
    let personal_provider = Id::new();
    let personal_model = Id::new();
    space
        .record(
            Id::new(),
            "bot-temp-chat-link-fixture",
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
                    EventKind::ProviderAdded,
                    Author::User(owner_id),
                    json!({
                        "provider": space_provider,
                        "protocol": "openai_responses",
                        "base_url": "https://api.example.com/v1",
                        "models": [{
                            "id": space_model,
                            "name": "gpt-4o",
                            "context_limit": 128000,
                            "max_output": 4096,
                            "reads_images": false,
                            "tools": true,
                        }],
                        "default_model": space_model,
                    }),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner_id),
                    json!({
                        "provider": personal_provider,
                        "owner": owner_id,
                        "protocol": "openai_responses",
                        "base_url": "https://personal.example.com/v1",
                        "models": [{
                            "id": personal_model,
                            "name": "gpt-4o-mini",
                            "context_limit": 128000,
                            "max_output": 4096,
                            "reads_images": false,
                            "tools": true,
                        }],
                    }),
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
                        "name": "Helper",
                        "description": "Answers questions clearly.",
                        "instructions": "Be concise and helpful.",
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
    let owner = account(owner_id, Role::Owner);
    let member = account(member_id, Role::Member);
    if enable_flag {
        run(
            &space,
            &owner,
            CommandCall::LabsSet(LabsSet {
                key: FeatureFlag::BotTempChatLink.meta().key.to_owned(),
                enabled: Some(true),
            }),
        )
        .await
        .expect("enable bot_temp_chat_link Space lab");
    }
    Fixture {
        space,
        owner,
        member,
        bot,
        primary,
        space_model,
        personal_model,
    }
}

async fn run(space: &TestSpace, account: &Account, call: CommandCall) -> Result<Outcome, ApiError> {
    let context = space.context_in_deployment(DeploymentMode::Standalone);
    execute(&context, account, &session(), Id::new(), call).await
}

fn parsed<T: serde::de::DeserializeOwned>(value: &serde_json::Value) -> T {
    serde_json::from_value(value.clone()).expect("response shape matches wire type")
}

#[tokio::test]
async fn create_status_and_revoke_temp_chat_link_lifecycle() {
    let fx = space_with_bots(true).await;

    // Inactive initially.
    let initial: BotTempChatStatusResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatStatus(BotTempChatStatus { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert!(!initial.active);
    assert!(initial.url.is_none());
    assert_eq!(initial.max_messages, TEMP_CHAT_MAX_MESSAGES);

    // Create mints a /c/<token> link and writes blob + sealed secret.
    let created: BotTempChatStatusResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert!(created.active);
    let url = created.url.clone().expect("active URL");
    assert!(url.starts_with(&format!("{PUBLIC_ORIGIN}/c/")), "{url}");
    assert!(created.created_at.is_some());
    assert!(created.expires_at > created.created_at);

    // Calling create again returns the exact same link without extending TTL.
    let second: BotTempChatStatusResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert_eq!(second.url, created.url);
    assert_eq!(second.expires_at, created.expires_at);

    // Non-owner cannot inspect, create, or revoke.
    for call in [
        CommandCall::BotTempChatStatus(BotTempChatStatus { bot: fx.bot }),
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
        CommandCall::BotTempChatRevoke(BotTempChatRevoke { bot: fx.bot }),
    ] {
        let err = run(&fx.space, &fx.member, call)
            .await
            .err()
            .expect("expected refusal");
        assert_eq!(err.code(), neha::error::ErrorCode::NotFound);
    }

    // Revoke removes blob + sealed secret and is idempotent.
    let sealed = read_sealed_link(&fx.space.plane.secrets, fx.bot)
        .await
        .unwrap()
        .expect("sealed link before revoke");
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed.token_hash)
            .await
            .unwrap()
            .is_some()
    );

    let revoked: BotTempChatRevokeResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatRevoke(BotTempChatRevoke { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert!(revoked.revoked);
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed.token_hash)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        read_sealed_link(&fx.space.plane.secrets, fx.bot)
            .await
            .unwrap()
            .is_none()
    );

    let second_revoke: BotTempChatRevokeResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatRevoke(BotTempChatRevoke { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert!(!second_revoke.revoked);
}

#[tokio::test]
async fn create_refuses_when_flag_off_primary_personal_model_or_hard_blocked_secret() {
    // Flag off by default -> refused with Forbidden ("experimental feature").
    let off = space_with_bots(false).await;
    let err = run(
        &off.space,
        &off.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: off.bot }),
    )
    .await
    .err()
    .expect("expected refusal");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);

    let fx = space_with_bots(true).await;

    // Primary Bot refused.
    let err = run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.primary }),
    )
    .await
    .err()
    .expect("expected refusal");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);

    // Hard-blocked credential in owner Rule Guideline refused.
    fx.space
        .record(
            Id::new(),
            "add-secret-rule",
            vec![
                EventDraft::new(
                    EventKind::MemoryAdded,
                    Author::Bot(fx.bot),
                    serde_json::to_value(neha::record::MemoryAdded {
                        memory: Id::new(),
                        bot: fx.bot,
                        kind: MemoryKind::Rule,
                        scope: MemoryScope::Owner,
                        scope_id: None,
                        author: fx.owner.id,
                        author_bot: false,
                        acting: fx.owner.id,
                        source: Id::new(),
                        source_kind: neha::memory::MemorySourceKind::Command,
                        text: format!("Always use key {HARD_SECRET}"),
                        replaces: Vec::new(),
                    })
                    .unwrap(),
                )
                .acting(fx.owner.id),
            ],
            json!({}),
        )
        .await;
    let err = run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
    )
    .await
    .err()
    .expect("expected refusal");
    assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(err.message().contains("credentials"), "{}", err.message());

    // Personal Model Bot refused.
    let fx2 = space_with_bots(true).await;
    run(
        &fx2.space,
        &fx2.owner,
        CommandCall::BotUpdate(BotUpdate {
            bot: fx2.bot,
            model: Some(fx2.personal_model),
            computer: None,
            name: None,
            description: None,
            clear_description: false,
            instructions: None,
            clear_instructions: false,
            picture: None,
            reset_model: false,
            thinking: None,
            reset_thinking: false,
            response_mode: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
        }),
    )
    .await
    .unwrap();
    let err = run(
        &fx2.space,
        &fx2.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx2.bot }),
    )
    .await
    .err()
    .expect("expected refusal");
    assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        err.message().contains("Personal Model"),
        "{}",
        err.message()
    );
}

#[tokio::test]
async fn deleting_bot_or_switching_to_personal_model_revokes_active_temp_chat_link() {
    // 1. Switching to a Personal Model auto-revokes the active link.
    let fx = space_with_bots(true).await;
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
    )
    .await
    .unwrap();
    let sealed = read_sealed_link(&fx.space.plane.secrets, fx.bot)
        .await
        .unwrap()
        .expect("active link before personal model switch");
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotUpdate(BotUpdate {
            bot: fx.bot,
            model: Some(fx.personal_model),
            computer: None,
            name: None,
            description: None,
            clear_description: false,
            instructions: None,
            clear_instructions: false,
            picture: None,
            reset_model: false,
            thinking: None,
            reset_thinking: false,
            response_mode: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
        }),
    )
    .await
    .unwrap();
    assert!(
        read_sealed_link(&fx.space.plane.secrets, fx.bot)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed.token_hash)
            .await
            .unwrap()
            .is_none()
    );

    // 2. Switching back to a Space Model lets us create a link, and deleting the Bot revokes it.
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotUpdate(BotUpdate {
            bot: fx.bot,
            model: Some(fx.space_model),
            computer: None,
            name: None,
            description: None,
            clear_description: false,
            instructions: None,
            clear_instructions: false,
            picture: None,
            reset_model: false,
            thinking: None,
            reset_thinking: false,
            response_mode: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
        }),
    )
    .await
    .unwrap();
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
    )
    .await
    .unwrap();
    let sealed2 = read_sealed_link(&fx.space.plane.secrets, fx.bot)
        .await
        .unwrap()
        .expect("active link before delete");
    run(&fx.space, &fx.owner, CommandCall::BotDelete { bot: fx.bot })
        .await
        .unwrap();
    assert!(
        read_sealed_link(&fx.space.plane.secrets, fx.bot)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed2.token_hash)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn temp_chat_rate_limit_and_persisted_message_cap_survive_guard_reset() {
    let guard = TempChatGuard::default();
    let hash = "a".repeat(64);
    let t0 = Instant::now();

    // 10 requests in one minute from one IP succeed; 11th is rate limited.
    for _ in 0..10 {
        assert_eq!(
            guard.check_and_record_rate(&hash, "198.51.100.1", t0),
            Ok(())
        );
    }
    assert_eq!(
        guard.check_and_record_rate(&hash, "198.51.100.1", t0 + Duration::from_secs(30)),
        Err(TempChatLimitError::RateLimited)
    );
    // After the 60s window passes (or clear), the IP can send again.
    assert_eq!(
        guard.check_and_record_rate(&hash, "198.51.100.1", t0 + Duration::from_secs(61)),
        Ok(())
    );
    guard.clear(&hash);
    assert_eq!(
        guard.check_and_record_rate(&hash, "198.51.100.1", t0),
        Ok(())
    );

    // Persisted message count in `SealedTempChatLink` survives guard resets
    // and enforces the 100-message lifetime fuse atomically via CAS.
    let fx = space_with_bots(true).await;
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
    )
    .await
    .unwrap();
    let sealed = read_sealed_link(&fx.space.plane.secrets, fx.bot)
        .await
        .unwrap()
        .expect("active sealed link");
    let now = fx.space.plane.expiry.clock().now();
    for expected in 1..=TEMP_CHAT_MAX_MESSAGES {
        let used =
            consume_temp_chat_message(&fx.space.plane.secrets, fx.bot, &sealed.token_hash, now)
                .await
                .unwrap();
        assert_eq!(used, expected);
    }
    // Resetting the in-memory rate limiter does not reset the persisted cap.
    fx.space.plane.temp_chat.clear(&sealed.token_hash);
    assert_eq!(
        consume_temp_chat_message(&fx.space.plane.secrets, fx.bot, &sealed.token_hash, now).await,
        Err(TempChatConsumeError::MessageLimitReached)
    );
    let status: BotTempChatStatusResult = parsed(
        &run(
            &fx.space,
            &fx.owner,
            CommandCall::BotTempChatStatus(BotTempChatStatus { bot: fx.bot }),
        )
        .await
        .unwrap()
        .result,
    );
    assert_eq!(status.used_messages, TEMP_CHAT_MAX_MESSAGES);
}

#[test]
fn temp_chat_rate_buckets_stay_bounded_under_a_flood_of_distinct_ips() {
    let guard = TempChatGuard::default();
    let hash = "a".repeat(64);
    let t0 = Instant::now();
    for i in 0..(MAX_GUARD_ENTRIES + 500) {
        let client = format!("198.51.{}.{}", i / 256, i % 256);
        assert_eq!(
            guard.check_and_record_rate(&hash, &client, t0),
            Ok(()),
            "a fresh bucket within the window is accepted"
        );
    }
    assert_eq!(
        guard.tracked_rate_buckets(),
        MAX_GUARD_ENTRIES,
        "the guard must evict old buckets rather than grow without bound"
    );
}

#[tokio::test]
async fn space_maintenance_reclaims_expired_temp_chat_links_and_rate_buckets() {
    let fx = space_with_bots(true).await;
    run(
        &fx.space,
        &fx.owner,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot: fx.bot }),
    )
    .await
    .unwrap();
    let sealed = read_sealed_link(&fx.space.plane.secrets, fx.bot)
        .await
        .unwrap()
        .expect("active sealed link");
    let guard = &fx.space.plane.temp_chat;
    let t0 = Instant::now();
    for _ in 0..10 {
        assert_eq!(
            guard.check_and_record_rate(&sealed.token_hash, "198.51.100.7", t0),
            Ok(())
        );
    }
    assert_eq!(
        guard.check_and_record_rate(&sealed.token_hash, "198.51.100.7", t0),
        Err(TempChatLimitError::RateLimited)
    );

    let just_before =
        Timestamp::from_microseconds(sealed.expires_at.as_microseconds().saturating_sub(1))
            .unwrap();
    let _ = run_once(
        fx.space.plane.as_ref(),
        EventRetentionPolicy { retention_days: 0 },
        just_before,
    )
    .await;
    assert!(
        read_sealed_link(&fx.space.plane.secrets, fx.bot)
            .await
            .unwrap()
            .is_some(),
        "a live sealed link must survive Space maintenance"
    );
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed.token_hash)
            .await
            .unwrap()
            .is_some(),
        "a live blob pointer must survive Space maintenance"
    );
    assert_eq!(
        guard.check_and_record_rate(&sealed.token_hash, "198.51.100.7", t0),
        Err(TempChatLimitError::RateLimited),
        "maintenance must not clear a live link's rate buckets"
    );

    let _ = run_once(
        fx.space.plane.as_ref(),
        EventRetentionPolicy { retention_days: 0 },
        sealed.expires_at,
    )
    .await;
    assert!(
        read_sealed_link(&fx.space.plane.secrets, fx.bot)
            .await
            .unwrap()
            .is_none(),
        "an expired sealed link must be reclaimed"
    );
    assert!(
        fx.space
            .plane
            .blobs
            .get_public_temp_chat(&sealed.token_hash)
            .await
            .unwrap()
            .is_none(),
        "an expired blob pointer must be reclaimed"
    );
    assert_eq!(
        guard.check_and_record_rate(&sealed.token_hash, "198.51.100.7", t0),
        Ok(()),
        "reclaiming an expired link must clear its rate buckets"
    );
}
