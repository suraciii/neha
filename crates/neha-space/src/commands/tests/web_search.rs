//! Web search configuration commands: authority, persistence, and key secrecy.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    CommandCall, StoredWebSearchConfig, VaultSecret, WebSearchMode, WebSearchProviderKind,
    WebSearchSettingsView,
};
use serde_json::json;

use super::super::{Outcome, execute};
use super::test_support::*;
use crate::identity::{Account, Session};

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    }
}

async fn seed_accounts(space: &TestSpace) -> (Account, Account) {
    let admin = account(true);
    let member = account(false);
    space
        .record(
            Id::new(),
            "web-search-users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(admin.id),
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
    (admin, member)
}

async fn run(
    space: &TestSpace,
    account: &Account,
    command: CommandCall,
) -> Result<Outcome, crate::server::ApiError> {
    execute(&space.context(), account, &session(), Id::new(), command).await
}

fn settings(outcome: &Outcome) -> WebSearchSettingsView {
    serde_json::from_value(outcome.result.clone()).expect("web search settings")
}

fn config(mode: WebSearchMode, provider: WebSearchProviderKind) -> StoredWebSearchConfig {
    StoredWebSearchConfig {
        mode,
        provider,
        base_url: None,
        price_per_1k_micro_usd: None,
    }
}

#[tokio::test]
async fn web_search_settings_enforce_authority_and_never_expose_a_key() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let key = "sk-web-search-secret-sentinel";

    run(
        &space,
        &admin,
        CommandCall::SpaceUpdate {
            welcome_bot: None,
            standing_work_paused: None,
            allow_personal_providers: Some(false),
        },
    )
    .await
    .unwrap();

    let initial = settings(
        &run(&space, &member, CommandCall::WebSearchGet)
            .await
            .unwrap(),
    );
    assert_eq!(initial.space.mode, WebSearchMode::Auto);
    assert!(initial.personal.is_none());
    assert!(initial.deployment.is_none());
    assert!(!initial.space.has_api_key);
    assert!(!initial.can_edit_space);
    assert!(!initial.can_edit_personal);

    let space_refusal = refused(
        run(
            &space,
            &member,
            CommandCall::SpaceWebSearchSet {
                config: config(WebSearchMode::Off, WebSearchProviderKind::Auto),
                api_key: None,
                clear_api_key: false,
            },
        )
        .await,
    );
    assert_eq!(space_refusal.code(), ErrorCode::Forbidden);

    let personal_refusal = refused(
        run(
            &space,
            &member,
            CommandCall::PersonalWebSearchSet {
                config: config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
                api_key: None,
                clear_api_key: false,
            },
        )
        .await,
    );
    assert_eq!(personal_refusal.code(), ErrorCode::InvalidArgument);

    run(
        &space,
        &admin,
        CommandCall::SpaceUpdate {
            welcome_bot: None,
            standing_work_paused: None,
            allow_personal_providers: Some(true),
        },
    )
    .await
    .unwrap();

    let saved_space = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: config(WebSearchMode::PreferNative, WebSearchProviderKind::DeepSeek),
            api_key: Some(VaultSecret::from(key.to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let space_view = settings(&saved_space);
    assert_eq!(space_view.space.mode, WebSearchMode::PreferNative);
    assert_eq!(space_view.space.provider, WebSearchProviderKind::DeepSeek);
    assert!(space_view.space.has_api_key);
    assert!(space_view.can_edit_space);
    assert!(!saved_space.result.to_string().contains(key));
    for event in &saved_space.events {
        assert!(!event.data.to_string().contains(key), "{:?}", event.data);
    }
    assert!(space.plane.secrets.has_web_search_key(None).await.unwrap());

    let saved_personal = run(
        &space,
        &member,
        CommandCall::PersonalWebSearchSet {
            config: config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            api_key: Some(VaultSecret::from(key.to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let personal_view = settings(&saved_personal);
    let personal = personal_view
        .personal
        .expect("personal settings are visible");
    assert!(personal.has_api_key);
    assert_eq!(personal_view.effective, personal);
    assert!(!saved_personal.result.to_string().contains(key));
    for event in &saved_personal.events {
        assert!(!event.data.to_string().contains(key), "{:?}", event.data);
    }

    let reread = settings(
        &run(&space, &member, CommandCall::WebSearchGet)
            .await
            .unwrap(),
    );
    assert!(reread.space.has_api_key);
    assert!(reread.personal.expect("personal settings").has_api_key);

    let cleared = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: config(WebSearchMode::Off, WebSearchProviderKind::Auto),
            api_key: None,
            clear_api_key: true,
        },
    )
    .await
    .unwrap();
    assert!(!settings(&cleared).space.has_api_key);
    assert!(!space.plane.secrets.has_web_search_key(None).await.unwrap());

    // A configuration-only write keeps the actual key-presence fact, not the
    // mere existence of a configuration row.
    let kept = run(
        &space,
        &member,
        CommandCall::PersonalWebSearchSet {
            config: config(WebSearchMode::Off, WebSearchProviderKind::Auto),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert!(
        settings(&kept)
            .personal
            .expect("personal settings")
            .has_api_key
    );
}
