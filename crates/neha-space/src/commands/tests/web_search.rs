//! Web search configuration commands: authority, persistence, and key secrecy.

use std::sync::Arc;

use neha::id::Id;
use neha::model::{Message as LoopMessage, ModelReply, ModelRequest, ToolCall};
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    CommandCall, StoredWebSearchConfig, VaultSecret, WebSearchConfigView, WebSearchMode,
    WebSearchProviderKind, WebSearchSettingsView, WebSearchTestResult,
};
use neha::usage::ProviderScope;
use neha_bot::ports::{BotModelPort, RunWebSearchRefresh};
use neha_loop::{Model, RunRequest, SpaceCall, ToolSpec};
use neha_model_client::web::{SearchBackend, WebError};
use serde_json::json;

use super::super::{Outcome, execute};
use super::test_support::*;
use crate::identity::{Account, Session};
use crate::model::web_search::{
    ClientSearchPurpose, ClientSearchResolution, ClientSearchScope, ClientSearchSource,
    WebSearchScope, effective_web_search, resolve_client_search,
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
        channel_kind: None,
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
            automations_paused: None,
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
    assert!(!initial.space.has_dedicated_key);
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
            automations_paused: None,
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
    assert!(space_view.space.has_dedicated_key);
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
    assert!(personal.has_dedicated_key);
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
    assert!(reread.space.has_dedicated_key);
    let reread_personal = reread.personal.expect("personal settings");
    assert!(reread_personal.has_api_key);
    assert!(reread_personal.has_dedicated_key);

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
    assert!(!settings(&cleared).space.has_dedicated_key);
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
    assert!(
        settings(&kept)
            .personal
            .expect("personal settings")
            .has_dedicated_key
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
    assert!(view.space.has_dedicated_key);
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
    assert!(view.space.has_dedicated_key);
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
        !view.space.has_dedicated_key,
        "SearXNG never stores a dedicated key"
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
            automations_paused: None,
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
    runtime: Option<neha_record::billing::DeploymentWebSearchRuntime>,
    view: WebSearchConfigView,
}

impl DelegatedModels for HostedSearch {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let view = self.view.clone();
        Box::pin(async move {
            Ok(DeploymentModelCatalog {
                web_search: view,
                ..DeploymentModelCatalog::default()
            })
        })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        _model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn web_search_config(&self) -> BoxFuture<'_, Result<WebSearchConfigView, String>> {
        let view = self.view.clone();
        Box::pin(async move { Ok(view) })
    }

    fn resolve_web_search_runtime(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<neha_record::billing::DeploymentWebSearchRuntime>, String>>
    {
        let runtime = self.runtime.clone();
        Box::pin(async move { Ok(runtime) })
    }

    fn web_search_supply(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<neha_record::billing::DeploymentWebSearchSupply>, String>>
    {
        let supply =
            self.runtime
                .as_ref()
                .map(|runtime| neha_record::billing::DeploymentWebSearchSupply {
                    provider: runtime.provider,
                    base_url: runtime.base_url.clone(),
                });
        Box::pin(async move { Ok(supply) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>> {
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
        runtime: Some(neha_record::billing::DeploymentWebSearchRuntime {
            provider_id: Id::from_deterministic(0, &[b"test-hosted-web-search"]),
            provider: WebSearchProviderKind::DeepSeek,
            provider_name: "DeepSeek Search".to_owned(),
            base_url: hosted_url.to_owned(),
            api_key: "sk-hosted".to_owned(),
            price_per_1k_micro_usd: Some(750_000),
        }),
        view: WebSearchConfigView::from_stored(
            &search_config(WebSearchProviderKind::DeepSeek),
            false,
        ),
    });
    let auto = StoredWebSearchConfig::default();

    // With no key or reusable Provider, Automatic uses the hosted supply.
    let scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, false, WebSearchScope::Default, &auto)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        WebSearchScope::Default,
        &auto,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("the hosted supply resolves");
    assert_eq!(resolved.provider, WebSearchProviderKind::DeepSeek);
    assert_eq!(resolved.provider_name, "DeepSeek Search");
    assert_eq!(resolved.scope, neha::usage::ProviderScope::Deployment);

    // Automatic skips a candidate in its cooldown window.
    space.plane.model.record_search_failure(
        SearchBackend::DeepSeek,
        hosted_url,
        &WebError::Timeout,
    );
    let cooling = resolve_client_search(
        &space.plane.model,
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        WebSearchScope::Default,
        &auto,
        ClientSearchPurpose::Execute,
    )
    .await;
    assert!(cooling.is_none(), "Automatic skips a cooling candidate");
    let tested = resolve_client_search(
        &space.plane.model,
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        WebSearchScope::Default,
        &auto,
        ClientSearchPurpose::Test,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("a diagnostic Test still resolves a cooling Automatic candidate");
    assert_eq!(tested.provider, WebSearchProviderKind::DeepSeek);
    space
        .plane
        .model
        .clear_search_cooldown(SearchBackend::DeepSeek, hosted_url);

    // An explicit SearXNG supply is keyless, uses the stored base URL, and is
    // returned even while cooling so the runtime can report it clearly.
    let mut searxng = search_config(WebSearchProviderKind::Searxng);
    searxng.base_url = Some("https://searxng.example".to_owned());
    let scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, false, WebSearchScope::Space, &searxng)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        WebSearchScope::Space,
        &searxng,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("SearXNG resolves from its base URL");
    assert_eq!(resolved.provider, WebSearchProviderKind::Searxng);
    assert_eq!(resolved.provider_name, "SearXNG");
    assert!(resolved.api_key.is_empty(), "SearXNG is keyless");
    assert_eq!(resolved.base_url, "https://searxng.example");
    assert_eq!(resolved.price_per_1k_micro_usd, 0);
    assert_eq!(resolved.scope, neha::usage::ProviderScope::Space);

    space.plane.model.record_search_failure(
        SearchBackend::Searxng,
        "https://searxng.example",
        &WebError::Timeout,
    );
    let still = resolve_client_search(
        &space.plane.model,
        &scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        WebSearchScope::Space,
        &searxng,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("an explicit provider stays selected while cooling");
    assert_eq!(still.provider, WebSearchProviderKind::Searxng);
    space
        .plane
        .model
        .clear_search_cooldown(SearchBackend::Searxng, "https://searxng.example");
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
            automations_paused: None,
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
            automations_paused: None,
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
    space
        .plane
        .model
        .record_search_failure(SearchBackend::Searxng, &base_url, &WebError::Timeout);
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
        !space
            .plane
            .model
            .is_search_cooling_down(SearchBackend::Searxng, &base_url),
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

fn deepseek_provider(scope: ProviderScope, owner: Option<Id>) -> ProviderView {
    ProviderView {
        id: Id::new(),
        protocol: "chat_completions".to_owned(),
        base_url: "https://api.deepseek.com".to_owned(),
        vendor: Some("deepseek".to_owned()),
        metadata_vendor: None,
        discovery_mode: None,
        owner,
        scope,
        name: None,
        enabled: None,
    }
}

fn hosted_runtime(
    provider: WebSearchProviderKind,
    provider_name: &str,
    base_url: &str,
    price_per_1k_micro_usd: Option<u64>,
) -> neha_record::billing::DeploymentWebSearchRuntime {
    neha_record::billing::DeploymentWebSearchRuntime {
        provider_id: Id::from_deterministic(0, &[base_url.as_bytes()]),
        provider,
        provider_name: provider_name.to_owned(),
        base_url: base_url.to_owned(),
        api_key: "sk-hosted".to_owned(),
        price_per_1k_micro_usd,
    }
}

fn hosted_view(config: &StoredWebSearchConfig, has_api_key: bool) -> WebSearchConfigView {
    WebSearchConfigView::from_stored(config, has_api_key).with_dedicated_key(has_api_key)
}

#[tokio::test]
async fn inherited_deployment_backend_keeps_local_deepseek_reuse() {
    let space = TestSpace::open().await;
    let (_admin, _member) = seed_accounts(&space).await;
    let actor = Id::new();
    let hosted_url = "https://hosted-tavily.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::Tavily,
            "Tavily",
            hosted_url,
            Some(0),
        )),
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), false),
    });
    let deployment_view = hosted_view(&search_config(WebSearchProviderKind::Tavily), true);
    let delegated = Some((Id::new(), &hosted));

    let (stored, scope) = {
        let state = space.plane.state.read().unwrap();
        effective_web_search(&state, actor, false, Some(&deployment_view))
    };
    assert_eq!(scope, WebSearchScope::Deployment);

    // Without a local DeepSeek Provider, the inherited hosted backend serves
    // the client search.
    let clean_scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, false, scope, &stored)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &clean_scope,
        &space.plane.secrets,
        delegated,
        None,
        actor,
        false,
        scope,
        &stored,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("the hosted backend resolves");
    assert_eq!(resolved.provider, WebSearchProviderKind::Tavily);
    assert_eq!(resolved.scope, ProviderScope::Deployment);

    // A local Space DeepSeek Provider is reused before the inherited hosted
    // backend; the Deployment must not override the local DeepSeek key.
    let space_deepseek = deepseek_provider(ProviderScope::Space, None);
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .providers
            .insert(space_deepseek.id, space_deepseek.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(space_deepseek.id, "sk-space-deepseek")
        .await
        .unwrap();
    let local_scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, false, scope, &stored)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &local_scope,
        &space.plane.secrets,
        delegated,
        None,
        actor,
        false,
        scope,
        &stored,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("the local DeepSeek Provider resolves first");
    assert_eq!(resolved.provider, WebSearchProviderKind::DeepSeek);
    assert_eq!(resolved.scope, ProviderScope::Space);
    assert_eq!(resolved.api_key, "sk-space-deepseek");
}

#[tokio::test]
async fn inherited_automatic_deployment_reuses_a_hosted_deepseek_backend() {
    let space = TestSpace::open().await;
    let (_admin, _member) = seed_accounts(&space).await;
    let actor = Id::new();
    let hosted_url = "https://hosted-auto.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::DeepSeek,
            "DeepSeek Search",
            hosted_url,
            Some(0),
        )),
        view: hosted_view(&StoredWebSearchConfig::default(), true),
    });
    let deployment_view = hosted_view(&StoredWebSearchConfig::default(), true);
    let (stored, scope) = {
        let state = space.plane.state.read().unwrap();
        effective_web_search(&state, actor, false, Some(&deployment_view))
    };
    assert_eq!(scope, WebSearchScope::Deployment);
    assert_eq!(stored.provider, WebSearchProviderKind::Auto);
    let search_scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, false, scope, &stored)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &search_scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        false,
        scope,
        &stored,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("the hosted Automatic backend resolves");
    assert_eq!(resolved.provider, WebSearchProviderKind::DeepSeek);
    assert_eq!(resolved.scope, ProviderScope::Deployment);
    assert_eq!(resolved.base_url, hosted_url);
}

#[tokio::test]
async fn space_default_automatic_config_still_reuses_a_solo_personal_deepseek_provider() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let actor = admin.id;
    {
        let mut state = space.plane.state.write().unwrap();
        state.allow_personal_providers_setting = Some(true);
        state.space_web_search = Some(StoredWebSearchConfig::default());
    }
    let personal = deepseek_provider(ProviderScope::Personal, Some(actor));
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.insert(personal.id, personal.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(personal.id, "sk-personal-deepseek")
        .await
        .unwrap();
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: None,
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), false),
    });
    let deployment_view = hosted_view(&search_config(WebSearchProviderKind::Tavily), true);
    let (stored, scope) = {
        let state = space.plane.state.read().unwrap();
        effective_web_search(&state, actor, true, Some(&deployment_view))
    };
    assert_eq!(scope, WebSearchScope::Space);
    assert_eq!(stored.provider, WebSearchProviderKind::Auto);
    let search_scope = {
        let state = space.plane.state.read().unwrap();
        ClientSearchScope::for_effective(&state, actor, true, scope, &stored)
    };
    let resolved = resolve_client_search(
        &space.plane.model,
        &search_scope,
        &space.plane.secrets,
        Some((Id::new(), &hosted)),
        None,
        actor,
        true,
        scope,
        &stored,
        ClientSearchPurpose::Execute,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved)
    .expect("the Personal DeepSeek Provider is reused");
    assert_eq!(resolved.provider, WebSearchProviderKind::DeepSeek);
    assert_eq!(resolved.scope, ProviderScope::Personal);
    assert_eq!(resolved.api_key, "sk-personal-deepseek");
}

#[tokio::test]
async fn web_search_test_reports_an_unavailable_deployment_without_recording_usage() {
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: None,
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), false),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let outcome = run(
        &space,
        &admin,
        CommandCall::WebSearchTest { personal: false },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_none() && outcome.events.is_empty());
    let result: WebSearchTestResult = serde_json::from_value(outcome.result).unwrap();
    assert!(!result.ok);
    assert_eq!(result.provider, WebSearchProviderKind::Auto);
    assert_eq!(result.result_count, 0);
    let error = result.error.expect("a failure reason");
    assert!(error.contains("Deployment"), "{error}");
    assert!(error.contains("unavailable for this Space"), "{error}");
    assert!(!error.contains("no usable API key"), "{error}");
    assert!(!error.contains("Tavily"), "{error}");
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
}

#[tokio::test]
async fn web_search_test_tests_a_free_hosted_backend_without_recording_usage() {
    use std::collections::HashMap;

    use axum::Router;
    use axum::extract::Query;
    use axum::routing::get;

    let app = Router::new().route(
        "/search",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            assert_eq!(
                params.get("q").map(String::as_str),
                Some("Neha web search connectivity test")
            );
            axum::Json(json!({"results": [
                {"title": "First", "url": "https://first.example/a", "content": "first"},
                {"title": "Second", "url": "https://second.example/b", "content": "second"}
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut hosted_config = search_config(WebSearchProviderKind::Searxng);
    hosted_config.base_url = Some(base_url.clone());
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::Searxng,
            "SearXNG",
            &base_url,
            Some(0),
        )),
        view: hosted_view(&hosted_config, false),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let outcome = run(
        &space,
        &admin,
        CommandCall::WebSearchTest { personal: false },
    )
    .await
    .unwrap();
    let result: WebSearchTestResult = serde_json::from_value(outcome.result).unwrap();
    assert!(result.ok, "{:?}", result.error);
    assert_eq!(result.provider, WebSearchProviderKind::Searxng);
    assert_eq!(result.provider_name, "SearXNG");
    assert_eq!(result.result_count, 2);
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

#[tokio::test]
async fn an_unavailable_hosted_search_leaves_paid_native_search_available() {
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: None,
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), true),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (provider, model) = openai_provider();
    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), Id::new())
        .await
        .expect("the Space plans a step");
    let native = plan
        .native_web_search
        .expect("paid native search stays available");
    assert!(native.enable_search && !native.enable_fetch);
    assert!(!plan.offer_web_search);
    assert!(plan.offer_web_fetch);
}

#[tokio::test]
async fn an_inherited_hosted_backend_does_not_suppress_free_deepseek_auxiliary_search() {
    let hosted_url = "https://hosted-inherited.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::Tavily,
            "Tavily",
            hosted_url,
            Some(0),
        )),
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), true),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let provider = deepseek_provider(ProviderScope::Space, None);
    let model = deepseek_model(&provider);
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.insert(provider.id, provider.clone());
        state.models.insert(model.id, model.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(provider.id, "sk-deepseek-space")
        .await
        .unwrap();
    let tools = space
        .plane
        .resolve_run_web_tools(
            &space.plane.state,
            &provider,
            &model,
            Id::new(),
            Id::new(),
            ClientSearchPurpose::Execute,
        )
        .await
        .expect("the Space plans a step");
    assert_eq!(
        tools.plan.client_search,
        Some(ClientSearchSource::ModelNativeAux {
            scope: ProviderScope::Space,
        }),
        "the inherited Deployment Tavily backend does not replace free DeepSeek auxiliary search"
    );
    assert!(tools.plan.native_web_search.is_none());
    assert!(tools.plan.offer_web_search && tools.plan.offer_web_fetch);
    assert!(
        tools.dedicated.is_none(),
        "an auxiliary call never opens a standalone search supply"
    );
}

#[tokio::test]
async fn a_paid_model_uses_local_deepseek_before_an_inherited_hosted_backend() {
    let hosted_url = "https://hosted-inherited.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::Tavily,
            "Tavily",
            hosted_url,
            Some(0),
        )),
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), true),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (provider, model) = openai_provider();
    let space_deepseek = deepseek_provider(ProviderScope::Space, None);
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .providers
            .insert(space_deepseek.id, space_deepseek.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(space_deepseek.id, "sk-space-deepseek")
        .await
        .unwrap();
    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), Id::new())
        .await
        .expect("the Space plans a step");
    assert!(plan.native_web_search.is_none());
    assert!(plan.offer_web_search && plan.offer_web_fetch);
}

fn openai_provider() -> (ProviderView, ModelView) {
    let provider = ProviderView {
        id: Id::new(),
        protocol: "openai_responses".to_owned(),
        base_url: "https://api.openai.com".to_owned(),
        vendor: Some("openai".to_owned()),
        metadata_vendor: None,
        discovery_mode: None,
        owner: None,
        scope: ProviderScope::Space,
        name: None,
        enabled: None,
    };
    let model: ModelView = serde_json::from_value(json!({
        "id": Id::new(),
        "provider": provider.id,
        "name": "gpt-5",
        "context_limit": 128_000,
        "max_output": 8_192,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "is_default": true,
    }))
    .unwrap();
    (provider, model)
}

fn deepseek_model(provider: &ProviderView) -> ModelView {
    serde_json::from_value(json!({
        "id": Id::new(),
        "provider": provider.id,
        "name": "deepseek-chat",
        "context_limit": 128_000,
        "max_output": 8_192,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "is_default": true,
    }))
    .unwrap()
}

/// A loop Model that scripts two steps and seeds the failure the step's
/// Provider attempt would have recorded.
struct StepSeedModel {
    model: Arc<neha_model_client::ModelClient>,
    requests: Mutex<Vec<ModelRequest>>,
    seed_block: Option<(String, String, String)>,
    seed_cooldown: Option<(neha_model_client::web::SearchBackend, String)>,
}

impl Model for StepSeedModel {
    #[allow(clippy::manual_async_fn)]
    fn complete(
        &self,
        request: ModelRequest,
    ) -> impl std::future::Future<Output = Result<ModelReply, neha_loop::ModelFailure>> + Send {
        let step = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            requests.len()
        };
        let model_client = Arc::clone(&self.model);
        let seed_block = self.seed_block.clone();
        let seed_cooldown = self.seed_cooldown.clone();
        async move {
            if step == 1 {
                if let Some((provider, base_url, model)) = seed_block {
                    model_client.block_native_search(
                        &provider,
                        &base_url,
                        &model,
                        std::time::Duration::from_secs(60),
                    );
                }
                if let Some((backend, base_url)) = seed_cooldown {
                    model_client.record_search_failure(
                        backend,
                        &base_url,
                        &neha_model_client::web::WebError::Timeout,
                    );
                }
                Ok(ModelReply {
                    content: None,
                    reasoning: None,
                    tool_calls: vec![ToolCall {
                        id: "call-1".to_owned(),
                        name: neha_loop::tools::SKILL.to_owned(),
                        arguments: json!({"name": "demo"}).to_string(),
                    }],
                    usage: neha::usage::Usage::default(),
                    continuation: None,
                    web_activities: Vec::new(),
                })
            } else {
                Ok(ModelReply {
                    content: Some("done".to_owned()),
                    reasoning: None,
                    tool_calls: Vec::new(),
                    usage: neha::usage::Usage::default(),
                    continuation: None,
                    web_activities: Vec::new(),
                })
            }
        }
    }
}

#[derive(Default)]
struct LoopRuntime;

impl neha::computer::ComputerRuntime for LoopRuntime {
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        _action: neha::computer::Action,
    ) -> impl std::future::Future<Output = neha::computer::ActionResult> + Send {
        async { neha::computer::ActionResult::failed("no Computer action in this test") }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        _path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, neha::computer::ByteError>> + Send {
        async {
            Err(neha::computer::ByteError::Failed(
                "no files in this test".to_owned(),
            ))
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        _path: &str,
        _bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), neha::computer::ByteError>> + Send {
        async {
            Err(neha::computer::ByteError::Failed(
                "no files in this test".to_owned(),
            ))
        }
    }
}

impl neha_loop::run::Runtime for LoopRuntime {
    #[allow(clippy::manual_async_fn)]
    fn serve(
        &self,
        _action: Id,
        _call: SpaceCall,
    ) -> impl std::future::Future<
        Output = Result<neha::computer::ActionResult, neha_loop::LoopError>,
    > + Send {
        async {
            Ok(neha::computer::ActionResult::succeeded(
                neha::computer::ToolOutput::full("skill body"),
            ))
        }
    }

    fn begin_decision(&self) {}
}

fn web_loop_recorder<'a>(
    space: &'a TestSpace,
    (owner, bot, chat, run): (Id, Id, Id, Id),
    resolved: &neha_bot::ports::ResolvedRunModel,
) -> neha_bot::run::RunRecorder<'a, 'a> {
    let mut template = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    template.run = run;
    template.model = resolved.model.clone();
    template.provider = resolved.provider.clone();
    template.api_key = resolved.api_key.clone();
    let protocol = neha_bot::run::provider_protocol(&resolved.provider).unwrap();
    let model_port: &dyn BotModelPort = space.deps().model.as_ref();
    let log = neha_bot::run::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: neha_record::state::AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: neha_bot::run::PromptParts {
            bot_name: template.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    neha_bot::run::RunRecorder {
        log,
        model_name: resolved.model.name.clone(),
        thinking_level: resolved.thinking,
        reasoning_redactor: None,
        call_index: Default::default(),
        mcp: Default::default(),
        identities: HashMap::new(),
        created_bots: Default::default(),
        pending_control_request: None,
        recorded_control_request_wait: false,
        compactor: neha_bot::run::Compactor::new(model_port, &template, protocol),
        trusted_mcp: Default::default(),
        meter: None,
        tainted: false,
        external_taint: false,
        instruction: Default::default(),
        web_search: Some(RunWebSearchRefresh {
            provider: resolved.provider.clone(),
            model: resolved.model.clone(),
            chat,
            acting: owner,
        }),
        visible_text_seen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
        task_reminder: Default::default(),
    }
}

fn request_from_plan(plan: &neha_bot::ports::RunWebSearchPlan) -> neha_loop::RunRequest {
    let mut tools = neha_loop::tools::specs();
    tools.retain(|tool| match tool.name.as_str() {
        neha::tool::WEB_SEARCH => plan.offer_web_search,
        neha::tool::WEB_FETCH => plan.offer_web_fetch,
        _ => true,
    });
    RunRequest::new(
        "You help the User.",
        vec![LoopMessage::user("What happened today?")],
        256,
    )
    .with_tools(tools)
    .with_native_web_search(plan.native_web_search)
}

fn model_and_provider_names(tools: &[ToolSpec]) -> Vec<String> {
    tools
        .iter()
        .filter(|tool| tool.name != neha::tool::WEB_SEARCH && tool.name != neha::tool::WEB_FETCH)
        .map(|tool| tool.name.clone())
        .collect()
}

#[tokio::test]
async fn a_refused_auxiliary_search_switches_the_next_step_to_fetch_only() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let provider = ProviderView {
        id: Id::new(),
        protocol: "chat_completions".to_owned(),
        // A custom HTTPS proxy is not eligible for standalone DeepSeek key
        // reuse, so only the auxiliary call can supply web search.
        base_url: "https://deepseek-proxy.example/v1".to_owned(),
        vendor: Some("deepseek".to_owned()),
        metadata_vendor: None,
        discovery_mode: None,
        owner: None,
        scope: ProviderScope::Space,
        name: None,
        enabled: None,
    };
    let model = deepseek_model(&provider);
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.insert(provider.id, provider.clone());
        state.models.insert(model.id, model.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(provider.id, "sk-deepseek-space")
        .await
        .unwrap();
    let bot_view = {
        let state = space.plane.state.read().unwrap();
        state.bots.get(&bot).cloned().expect("the fixture Bot")
    };
    let resolved = space
        .deps()
        .model
        .resolve_run_model(None, &space.plane.state, &bot_view, chat, owner, None)
        .await
        .expect("the Run Model resolves");
    assert!(
        resolved.web_search.offer_web_search && resolved.web_search.offer_web_fetch,
        "the Run starts on free DeepSeek auxiliary search through the built-in tool"
    );
    assert!(resolved.web_search.native_web_search.is_none());
    let seed = (
        provider.id.to_string(),
        provider.base_url.clone(),
        model.name.clone(),
    );
    let mut recorder = web_loop_recorder(&space, (owner, bot, chat, run), &resolved);
    let mut request = request_from_plan(&resolved.web_search);
    request.thinking = resolved.thinking;
    let loop_model = StepSeedModel {
        model: Arc::clone(&space.plane.model),
        requests: Mutex::new(Vec::new()),
        seed_block: Some(seed.clone()),
        seed_cooldown: None,
    };
    let outcome = neha_loop::run(&LoopRuntime, &loop_model, &mut recorder, request)
        .await
        .expect("the loop runs");
    assert!(matches!(
        outcome,
        neha_loop::RunOutcome::Reply {
            succeeded: true,
            ..
        }
    ));
    {
        let requests = loop_model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].native_web_search.is_none());
        let names: Vec<&str> = requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(names.contains(&neha::tool::WEB_SEARCH), "{names:?}");
        assert!(names.contains(&neha::tool::WEB_FETCH), "{names:?}");
        assert!(requests[1].native_web_search.is_none());
        let names: Vec<&str> = requests[1]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(!names.contains(&neha::tool::WEB_SEARCH), "{names:?}");
        assert!(names.contains(&neha::tool::WEB_FETCH), "{names:?}");
        assert_eq!(
            model_and_provider_names(&requests[0].tools),
            model_and_provider_names(&requests[1].tools),
            "only the web tools change; every other tool keeps its order"
        );
    }
    space
        .plane
        .model
        .clear_native_search_block(&seed.0, &seed.1, &seed.2);
}

#[tokio::test]
async fn a_client_search_cooldown_restores_native_search_on_the_next_step() {
    let hosted_url = "https://hosted-cooldown.example";
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: Some(hosted_runtime(
            WebSearchProviderKind::DeepSeek,
            "DeepSeek Search",
            hosted_url,
            Some(750_000),
        )),
        view: hosted_view(&search_config(WebSearchProviderKind::DeepSeek), true),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (owner, bot, computer, chat, run) = {
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let run = Id::new();
        space
            .record(
                Id::new(),
                "web-search-cooldown-loop",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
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
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        (owner, bot, computer, chat, run)
    };
    let _ = computer;
    let (provider, model) = openai_provider();
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.insert(provider.id, provider.clone());
        state.models.insert(model.id, model.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(provider.id, "sk-openai-space")
        .await
        .unwrap();
    let bot_view = {
        let state = space.plane.state.read().unwrap();
        state.bots.get(&bot).cloned().expect("the fixture Bot")
    };
    let resolved = space
        .deps()
        .model
        .resolve_run_model(None, &space.plane.state, &bot_view, chat, owner, None)
        .await
        .expect("the Run Model resolves");
    assert!(
        resolved.web_search.offer_web_search,
        "paid native search yields to the hosted client supply at the start"
    );
    assert!(resolved.web_search.native_web_search.is_none());
    let mut recorder = web_loop_recorder(&space, (owner, bot, chat, run), &resolved);
    let mut request = request_from_plan(&resolved.web_search);
    request.thinking = resolved.thinking;
    let loop_model = StepSeedModel {
        model: Arc::clone(&space.plane.model),
        requests: Mutex::new(Vec::new()),
        seed_block: None,
        seed_cooldown: Some((
            neha_model_client::web::SearchBackend::DeepSeek,
            hosted_url.to_owned(),
        )),
    };
    let outcome = neha_loop::run(&LoopRuntime, &loop_model, &mut recorder, request)
        .await
        .expect("the loop runs");
    assert!(matches!(
        outcome,
        neha_loop::RunOutcome::Reply {
            succeeded: true,
            ..
        }
    ));
    {
        let requests = loop_model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].native_web_search.is_none());
        let names: Vec<&str> = requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(names.contains(&neha::tool::WEB_SEARCH), "{names:?}");
        let native = requests[1]
            .native_web_search
            .expect("native search returns when the client supply cools");
        assert!(native.enable_search);
        let names: Vec<&str> = requests[1]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(!names.contains(&neha::tool::WEB_SEARCH), "{names:?}");
        assert!(names.contains(&neha::tool::WEB_FETCH), "{names:?}");
    }
    space
        .plane
        .model
        .clear_search_cooldown(neha_model_client::web::SearchBackend::DeepSeek, hosted_url);
}

#[tokio::test]
async fn plan_run_web_search_reuses_personal_deepseek_under_deployment_and_space_auto() {
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: None,
        view: hosted_view(&search_config(WebSearchProviderKind::Tavily), false),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let (owner, member) = seed_accounts(&space).await;
    let bot = Id::new();
    let computer = Id::new();
    let solo_chat = Id::new();
    let shared_group = Id::new();
    space
        .record(
            Id::new(),
            "plan-run-personal-deepseek",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": solo_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": solo_chat, "owner": owner.id, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner.id),
                    json!({
                        "group": shared_group,
                        "name": "Team",
                        "owner": owner.id,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner.id),
                    json!({
                        "group": shared_group,
                        "member": {"kind": "user", "id": member.id},
                        "added_by": owner.id,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let (openai, openai_model) = openai_provider();
    let personal_deepseek = deepseek_provider(ProviderScope::Personal, Some(owner.id));
    {
        let mut state = space.plane.state.write().unwrap();
        state.allow_personal_providers_setting = Some(true);
        state.providers.insert(openai.id, openai.clone());
        state.models.insert(openai_model.id, openai_model.clone());
        state
            .providers
            .insert(personal_deepseek.id, personal_deepseek.clone());
    }
    space
        .plane
        .secrets
        .store_provider_key(openai.id, "sk-openai-space")
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_provider_key(personal_deepseek.id, "sk-personal-deepseek")
        .await
        .unwrap();
    let bot_view = {
        let state = space.plane.state.read().unwrap();
        state.bots.get(&bot).cloned().expect("the fixture Bot")
    };

    // 1. Inherited Deployment Tavily (runtime unavailable) + no Space config:
    //    solo Run reuses the owner's Personal DeepSeek Provider through
    //    `plan_run_web_search` instead of dropping it in `ClientSearchScope`.
    let inherited = space
        .deps()
        .model
        .resolve_run_model(
            None,
            &space.plane.state,
            &bot_view,
            solo_chat,
            owner.id,
            None,
        )
        .await
        .expect("inherited Deployment scope resolves");
    assert!(
        inherited.web_search.offer_web_search,
        "solo Run reuses Personal DeepSeek under an inherited Deployment backend"
    );
    assert!(inherited.web_search.native_web_search.is_none());

    // 2. Shared Group (non-solo) must never read the owner's Personal DeepSeek.
    let shared = space
        .deps()
        .model
        .resolve_run_model(
            None,
            &space.plane.state,
            &bot_view,
            shared_group,
            owner.id,
            None,
        )
        .await
        .expect("shared Group resolves");
    assert!(
        !shared.web_search.offer_web_search,
        "shared Group never reuses a Personal DeepSeek Provider"
    );
    assert!(
        shared.web_search.native_web_search.is_some(),
        "without Space or available Deployment search, OpenAI keeps Paid Native Search"
    );

    // 3. Space saved default Automatic/Automatic: solo Run still reuses
    //    Personal DeepSeek through `plan_run_web_search`.
    {
        let mut state = space.plane.state.write().unwrap();
        state.space_web_search = Some(StoredWebSearchConfig::default());
    }
    let space_auto = space
        .deps()
        .model
        .resolve_run_model(
            None,
            &space.plane.state,
            &bot_view,
            solo_chat,
            owner.id,
            None,
        )
        .await
        .expect("Space default Auto resolves");
    assert!(
        space_auto.web_search.offer_web_search,
        "solo Run reuses Personal DeepSeek when Space saved default Auto/Auto"
    );
    assert!(space_auto.web_search.native_web_search.is_none());

    // 4. Explicit Space provider (`Tavily`, no Space key) suppresses Personal
    //    DeepSeek reuse.
    {
        let mut state = space.plane.state.write().unwrap();
        state.space_web_search = Some(search_config(WebSearchProviderKind::Tavily));
    }
    let explicit_space = space
        .deps()
        .model
        .resolve_run_model(
            None,
            &space.plane.state,
            &bot_view,
            solo_chat,
            owner.id,
            None,
        )
        .await
        .expect("explicit Space provider resolves");
    assert!(
        !explicit_space.web_search.offer_web_search,
        "explicit Space Tavily without a key must not silently fall back to Personal DeepSeek"
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn local_search_survives_a_closed_identity_while_default_inheritance_fails_closed() {
    let mut off = search_config(WebSearchProviderKind::Auto);
    off.mode = WebSearchMode::Off;
    let hosted: Arc<dyn DelegatedModels> = Arc::new(HostedSearch {
        runtime: None,
        view: hosted_view(&off, false),
    });
    let space = TestSpace::builder().delegated_models(hosted).open().await;
    let provider = deepseek_provider(ProviderScope::Space, None);
    let model = deepseek_model(&provider);
    let acting = Id::new();

    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), acting)
        .await
        .unwrap();
    assert!(!plan.offer_web_search && !plan.offer_web_fetch);

    space.plane.identity.close_for_test().await;
    space.plane.state.write().unwrap().space_web_search = Some(Default::default());
    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), acting)
        .await
        .unwrap();
    assert!(plan.offer_web_search && plan.offer_web_fetch);
    let mut searxng = search_config(WebSearchProviderKind::Searxng);
    searxng.base_url = Some("https://searxng.example".to_owned());
    space.plane.state.write().unwrap().space_web_search = Some(searxng);
    let tools = space
        .plane
        .resolve_run_web_tools(
            &space.plane.state,
            &provider,
            &model,
            Id::new(),
            acting,
            ClientSearchPurpose::Execute,
        )
        .await
        .expect("local search survives the closed Identity pool");
    assert!(tools.plan.offer_web_search && tools.plan.offer_web_fetch);
    assert_eq!(
        tools.dedicated.expect("Space SearXNG search").provider,
        WebSearchProviderKind::Searxng
    );
    space.plane.state.write().unwrap().space_web_search = None;
    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), acting)
        .await
        .unwrap();
    assert!(!plan.offer_web_search && !plan.offer_web_fetch);
}

#[tokio::test]
async fn custom_https_openai_responses_proxy_enables_native_search_and_falls_back_when_blocked() {
    let space = TestSpace::open().await;
    for (vendor, metadata_vendor) in [(Some("openai"), None), (None, Some("openai"))] {
        let provider = ProviderView {
            id: Id::new(),
            protocol: "openai_responses".to_owned(),
            base_url: "https://llm.us.surac.cloud".to_owned(),
            vendor: vendor.map(str::to_owned),
            metadata_vendor: metadata_vendor.map(str::to_owned),
            discovery_mode: None,
            owner: None,
            scope: ProviderScope::Space,
            name: Some("OpenAI".to_owned()),
            enabled: None,
        };
        let model: ModelView = serde_json::from_value(json!({
            "id": Id::new(),
            "provider": provider.id,
            "name": "gpt-6.2-sol",
            "context_limit": 1_100_000,
            "max_output": 32_768,
            "reads_images": true,
            "thinks": true,
            "tools": true,
            "is_default": true,
        }))
        .unwrap();
        let provider_id = provider.id.to_string();
        space
            .plane
            .model
            .clear_native_search_block(&provider_id, &provider.base_url, &model.name);

        let plan = space
            .deps()
            .model
            .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), Id::new())
            .await
            .expect("the Space plans a custom HTTPS proxy step");
        let native = plan
            .native_web_search
            .expect("custom HTTPS OpenAI Responses proxy enables native web_search");
        assert!(native.enable_search && !native.enable_fetch);
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
        assert!(plan.unavailable.is_none());

        // Once the proxy refuses native fields, the next step falls back cleanly
        // to `web_fetch` + unavailable guidance.
        space.plane.model.block_native_search(
            &provider_id,
            &provider.base_url,
            &model.name,
            std::time::Duration::from_secs(60 * 60),
        );
        let after_refusal = space
            .deps()
            .model
            .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), Id::new())
            .await
            .expect("the Space replans after native refusal");
        assert!(after_refusal.native_web_search.is_none());
        assert!(!after_refusal.offer_web_search);
        assert!(after_refusal.offer_web_fetch);
        assert!(after_refusal.unavailable.is_some());

        space
            .plane
            .model
            .clear_native_search_block(&provider_id, &provider.base_url, &model.name);
    }
}

struct FailingCatalogDeployment;

impl DelegatedModels for FailingCatalogDeployment {
    fn catalog(
        &self,
        _: Id,
        _: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        Box::pin(async { Err("control plane unavailable".to_owned()) })
    }

    fn resolve_runtime(
        &self,
        _: Id,
        _: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn web_search_config(&self) -> BoxFuture<'_, Result<WebSearchConfigView, String>> {
        Box::pin(async { Err("control plane unavailable".to_owned()) })
    }

    fn account_credit(
        &self,
        _: Id,
        _: Option<String>,
    ) -> BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(
        &self,
        _: crate::seam::DeploymentUsageDebit,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn delegated_catalog_failure_fails_closed_for_default_scope_while_local_config_still_works() {
    let space = TestSpace::builder()
        .delegated_models(Arc::new(FailingCatalogDeployment))
        .open()
        .await;
    let acting = Id::new();
    let provider = ProviderView {
        id: Id::new(),
        protocol: "openai_responses".to_owned(),
        base_url: "https://api.openai.com/v1".to_owned(),
        vendor: Some("openai".to_owned()),
        metadata_vendor: None,
        discovery_mode: None,
        owner: None,
        scope: ProviderScope::Space,
        name: Some("OpenAI".to_owned()),
        enabled: None,
    };
    let model: ModelView = serde_json::from_value(json!({
        "id": Id::new(),
        "provider": provider.id,
        "name": "gpt-5",
        "context_limit": 128_000,
        "max_output": 8_192,
        "reads_images": true,
        "thinks": true,
        "tools": true,
        "is_default": true,
    }))
    .unwrap();

    // Default scope (inheriting from Deployment): catalog failure must fail closed.
    let err = space
        .plane
        .resolve_run_web_tools(
            &space.plane.state,
            &provider,
            &model,
            Id::new(),
            acting,
            ClientSearchPurpose::Execute,
        )
        .await
        .err()
        .expect("default scope must fail closed when delegated catalog fails");
    assert!(
        err.contains("cannot verify Deployment web search settings"),
        "{err}"
    );
    let plan = space
        .deps()
        .model
        .refresh_run_web_search(&space.plane.state, &provider, &model, Id::new(), acting)
        .await
        .unwrap();
    assert!(plan.native_web_search.is_none());
    assert!(!plan.offer_web_search);
    assert!(!plan.offer_web_fetch);

    // Explicit Space config bypasses the Deployment catalog and still works.
    space.plane.state.write().unwrap().space_web_search = Some(Default::default());
    let tools = space
        .plane
        .resolve_run_web_tools(
            &space.plane.state,
            &provider,
            &model,
            Id::new(),
            acting,
            ClientSearchPurpose::Execute,
        )
        .await
        .expect("explicit Space config does not depend on Deployment catalog");
    assert!(tools.plan.native_web_search.is_some());
    assert!(tools.plan.offer_web_fetch);
}
