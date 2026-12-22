//! Web search configuration commands: authority, persistence, and key secrecy.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    CommandCall, StoredWebSearchConfig, VaultSecret, WebSearchMode, WebSearchProviderKind,
    WebSearchSettingsView, WebSearchTestResult,
};
use neha_model_client::web::{SearchBackend, WebError};
use serde_json::json;

use super::super::{Outcome, execute};
use super::test_support::*;
use crate::identity::{Account, Session};
use crate::model::web_search::{
    ClientSearchScope, WebSearchScope, resolve_client_search, resolve_client_search_for_test,
};
use crate::seam::{BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime};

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

fn search_config(provider: WebSearchProviderKind) -> StoredWebSearchConfig {
    config(WebSearchMode::Auto, provider)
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

#[tokio::test]
async fn dedicated_backends_save_and_searxng_is_keyless() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let saved = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Tavily),
            api_key: Some(VaultSecret::from("sk-tavily-key".to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let view = settings(&saved);
    assert_eq!(view.space.provider, WebSearchProviderKind::Tavily);
    assert!(view.space.has_api_key);
    assert!(!saved.result.to_string().contains("sk-tavily-key"));
    assert_eq!(
        space.plane.secrets.web_search_key(None).await.unwrap(),
        Some("sk-tavily-key".to_owned())
    );

    // An explicit key replaces the bound key on a provider switch.
    let saved = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Brave),
            api_key: Some(VaultSecret::from("sk-brave-key".to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let view = settings(&saved);
    assert_eq!(view.space.provider, WebSearchProviderKind::Brave);
    assert!(view.space.has_api_key);
    assert_eq!(
        space.plane.secrets.web_search_key(None).await.unwrap(),
        Some("sk-brave-key".to_owned())
    );

    let mut searxng = search_config(WebSearchProviderKind::Searxng);
    searxng.base_url = Some("https://searxng.example".to_owned());
    let saved = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: searxng.clone(),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let view = settings(&saved);
    assert_eq!(view.space.provider, WebSearchProviderKind::Searxng);
    assert_eq!(
        view.space.base_url.as_deref(),
        Some("https://searxng.example")
    );
    assert!(
        !view.space.has_api_key,
        "switching to SearXNG clears the stored key"
    );
    assert!(
        space
            .plane
            .secrets
            .web_search_key(None)
            .await
            .unwrap()
            .is_none()
    );

    // SearXNG never takes a key, and no other backend takes a base URL.
    let refusal = refused(
        run(
            &space,
            &admin,
            CommandCall::SpaceWebSearchSet {
                config: searxng,
                api_key: Some(VaultSecret::from("sk-unused".to_owned())),
                clear_api_key: false,
            },
        )
        .await,
    );
    assert_eq!(refusal.code(), ErrorCode::InvalidArgument);
    let mut misplaced = search_config(WebSearchProviderKind::Tavily);
    misplaced.base_url = Some("https://searxng.example".to_owned());
    let refusal = refused(
        run(
            &space,
            &admin,
            CommandCall::SpaceWebSearchSet {
                config: misplaced,
                api_key: None,
                clear_api_key: false,
            },
        )
        .await,
    );
    assert_eq!(refusal.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn switching_provider_without_a_new_key_clears_the_bound_key() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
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
    let key = "sk-bound-key-sentinel";

    run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Tavily),
            api_key: Some(VaultSecret::from(key.to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let switched = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Brave),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        settings(&switched).space.provider,
        WebSearchProviderKind::Brave
    );
    assert!(
        !settings(&switched).space.has_api_key,
        "a provider switch without a new key clears the old key"
    );
    assert!(
        space
            .plane
            .secrets
            .web_search_key(None)
            .await
            .unwrap()
            .is_none()
    );
    for event in &switched.events {
        assert!(!event.data.to_string().contains(key));
    }

    // Keeping the same provider and base URL (a mode-only write) keeps the key.
    run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Tavily),
            api_key: Some(VaultSecret::from("sk-kept-key".to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let kept = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: config(WebSearchMode::PreferNative, WebSearchProviderKind::Tavily),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert!(settings(&kept).space.has_api_key);
    assert_eq!(
        space.plane.secrets.web_search_key(None).await.unwrap(),
        Some("sk-kept-key".to_owned())
    );

    // Automatic and DeepSeek share the DeepSeek key slot: changing between
    // them without a new key keeps the saved key.
    run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::DeepSeek),
            api_key: Some(VaultSecret::from("sk-deepseek-kept".to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    let automatic = run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: search_config(WebSearchProviderKind::Auto),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert!(
        settings(&automatic).space.has_api_key,
        "switching from DeepSeek to Automatic keeps the shared DeepSeek key"
    );
    assert_eq!(
        space.plane.secrets.web_search_key(None).await.unwrap(),
        Some("sk-deepseek-kept".to_owned())
    );

    // The same binding rule applies to a Personal key slot independently.
    run(
        &space,
        &member,
        CommandCall::PersonalWebSearchSet {
            config: search_config(WebSearchProviderKind::Tavily),
            api_key: Some(VaultSecret::from(key.to_owned())),
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .secrets
            .web_search_key(Some(member.id))
            .await
            .unwrap(),
        Some(key.to_owned())
    );
    let switched = run(
        &space,
        &member,
        CommandCall::PersonalWebSearchSet {
            config: search_config(WebSearchProviderKind::Brave),
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert!(
        !settings(&switched)
            .personal
            .expect("personal settings")
            .has_api_key
    );
    assert!(
        space
            .plane
            .secrets
            .web_search_key(Some(member.id))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space.plane.secrets.has_web_search_key(None).await.unwrap(),
        "a Personal switch never touches the Space key"
    );
}

struct HostedSearch {
    runtime: neha_record::billing::DeploymentWebSearchRuntime,
}

impl DelegatedModels for HostedSearch {
    fn catalog(&self, _space_id: Id) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        Box::pin(async { Ok(DeploymentModelCatalog::default()) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        _model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn resolve_web_search_runtime(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::billing::DeploymentWebSearchRuntime>, String>>
    {
        let runtime = self.runtime.clone();
        Box::pin(async move { Ok(Some(runtime)) })
    }

    fn space_credit(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<Option<neha::surface::SpaceCreditSummary>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(
        &self,
        _debit: crate::seam::DeploymentUsageDebit,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn automatic_skips_a_cooling_hosted_supply_while_explicit_searxng_stays_selected() {
    let space = TestSpace::open().await;
    let (_admin, _member) = seed_accounts(&space).await;
    let actor = Id::new();
    let hosted_url = "https://hosted-search.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: neha_record::billing::DeploymentWebSearchRuntime {
            provider_id: Id::from_deterministic(0, &[b"test-hosted-web-search"]),
            provider: WebSearchProviderKind::DeepSeek,
            provider_name: "DeepSeek Search".to_owned(),
            base_url: hosted_url.to_owned(),
            api_key: "sk-hosted".to_owned(),
            price_per_1k_micro_usd: Some(750_000),
        },
    });
    let auto = StoredWebSearchConfig::default();

    // With no key or reusable Provider, Automatic uses the hosted supply.
    let scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::from_state(&state, actor, false)
    };
    let resolved = resolve_client_search(
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        actor,
        false,
        WebSearchScope::Default,
        &auto,
    )
    .await
    .expect("the hosted supply resolves");
    assert_eq!(resolved.provider, WebSearchProviderKind::DeepSeek);
    assert_eq!(resolved.provider_name, "DeepSeek Search");
    assert_eq!(resolved.scope, neha::usage::ProviderScope::Deployment);

    // Automatic skips a candidate in its cooldown window.
    neha_model_client::web::cooldown::record_failure(
        SearchBackend::DeepSeek,
        hosted_url,
        &WebError::Timeout,
    );
    let cooling = resolve_client_search(
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        actor,
        false,
        WebSearchScope::Default,
        &auto,
    )
    .await;
    assert!(cooling.is_none(), "Automatic skips a cooling candidate");
    let tested = resolve_client_search_for_test(
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        actor,
        false,
        WebSearchScope::Default,
        &auto,
    )
    .await
    .expect("a diagnostic Test still resolves a cooling Automatic candidate");
    assert_eq!(tested.provider, WebSearchProviderKind::DeepSeek);
    neha_model_client::web::cooldown::clear(SearchBackend::DeepSeek, hosted_url);

    // An explicit SearXNG supply is keyless, uses the stored base URL, and is
    // returned even while cooling so the runtime can report it clearly.
    let mut searxng = search_config(WebSearchProviderKind::Searxng);
    searxng.base_url = Some("https://searxng.example".to_owned());
    let scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::from_state(&state, actor, false)
    };
    let resolved = resolve_client_search(
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        actor,
        false,
        WebSearchScope::Space,
        &searxng,
    )
    .await
    .expect("SearXNG resolves from its base URL");
    assert_eq!(resolved.provider, WebSearchProviderKind::Searxng);
    assert_eq!(resolved.provider_name, "SearXNG");
    assert!(resolved.api_key.is_empty(), "SearXNG is keyless");
    assert_eq!(resolved.base_url, "https://searxng.example");
    assert_eq!(resolved.price_per_1k_micro_usd, 0);
    assert_eq!(resolved.scope, neha::usage::ProviderScope::Space);

    neha_model_client::web::cooldown::record_failure(
        SearchBackend::Searxng,
        "https://searxng.example",
        &WebError::Timeout,
    );
    let still = resolve_client_search(
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        actor,
        false,
        WebSearchScope::Space,
        &searxng,
    )
    .await
    .expect("an explicit provider stays selected while cooling");
    assert_eq!(still.provider, WebSearchProviderKind::Searxng);
    neha_model_client::web::cooldown::clear(SearchBackend::Searxng, "https://searxng.example");
}

#[tokio::test]
async fn web_search_test_reports_missing_sources_without_recording_usage() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;

    // A Member cannot spend the Space's saved backend.
    let refusal = refused(
        run(
            &space,
            &member,
            CommandCall::WebSearchTest { personal: false },
        )
        .await,
    );
    assert_eq!(refusal.code(), ErrorCode::Forbidden);

    // Personal tests need the Space to allow Personal Providers.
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
    let refusal = refused(
        run(
            &space,
            &member,
            CommandCall::WebSearchTest { personal: true },
        )
        .await,
    );
    assert_eq!(refusal.code(), ErrorCode::InvalidArgument);

    // Nothing configured: the diagnostic reports a safe failure and never
    // reaches a provider or writes Usage.
    let outcome = run(
        &space,
        &admin,
        CommandCall::WebSearchTest { personal: false },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let result: WebSearchTestResult =
        serde_json::from_value(outcome.result).expect("a test result");
    assert!(!result.ok);
    assert_eq!(result.provider, WebSearchProviderKind::Auto);
    assert_eq!(result.provider_name, "Automatic");
    assert_eq!(result.result_count, 0);
    assert!(
        result
            .error
            .expect("a failure reason")
            .contains("no web search source")
    );
    assert!(
        space
            .plane
            .store
            .record()
            .usage_records(Some(admin.id), None, false)
            .await
            .unwrap()
            .is_empty()
    );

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
    let outcome = run(
        &space,
        &member,
        CommandCall::WebSearchTest { personal: true },
    )
    .await
    .unwrap();
    let result: WebSearchTestResult =
        serde_json::from_value(outcome.result).expect("a test result");
    assert!(!result.ok);
    assert!(
        result
            .error
            .expect("a failure reason")
            .contains("no web search source")
    );
    assert!(
        space
            .plane
            .store
            .record()
            .usage_records(Some(member.id), None, false)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn web_search_test_runs_a_keyless_searxng_search_and_bypasses_cooldown() {
    use std::collections::HashMap;

    use axum::Router;
    use axum::extract::Query;
    use axum::routing::get;

    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let app = Router::new().route(
        "/search",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            assert_eq!(
                params.get("q").map(String::as_str),
                Some("Neha web search connectivity test")
            );
            assert_eq!(params.get("format").map(String::as_str), Some("json"));
            axum::Json(json!({"results": [
                {"title": "First", "url": "https://first.example/a", "content": "first snippet"},
                {"title": "Second", "url": "https://second.example/b", "content": "second snippet"}
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut searxng = search_config(WebSearchProviderKind::Searxng);
    searxng.base_url = Some(base_url.clone());
    run(
        &space,
        &admin,
        CommandCall::SpaceWebSearchSet {
            config: searxng,
            api_key: None,
            clear_api_key: false,
        },
    )
    .await
    .unwrap();
    assert!(!space.plane.secrets.has_web_search_key(None).await.unwrap());

    // Test is diagnostic: a provider in its cooldown window is still
    // attempted, and the successful call clears that cooldown.
    neha_model_client::web::cooldown::record_failure(
        SearchBackend::Searxng,
        &base_url,
        &WebError::Timeout,
    );
    let outcome = run(
        &space,
        &admin,
        CommandCall::WebSearchTest { personal: false },
    )
    .await
    .unwrap();
    let result: WebSearchTestResult =
        serde_json::from_value(outcome.result).expect("a test result");
    assert!(result.ok, "{:?}", result.error);
    assert_eq!(result.provider, WebSearchProviderKind::Searxng);
    assert_eq!(result.provider_name, "SearXNG");
    assert_eq!(result.result_count, 2);
    assert!(result.error.is_none());
    assert!(
        !neha_model_client::web::is_cooling_down(SearchBackend::Searxng, &base_url),
        "a successful Test clears the cooldown it bypassed"
    );
    assert!(
        space
            .plane
            .store
            .record()
            .usage_records(Some(admin.id), None, false)
            .await
            .unwrap()
            .is_empty(),
        "a diagnostic Test records no Usage row"
    );
    server.abort();
}
