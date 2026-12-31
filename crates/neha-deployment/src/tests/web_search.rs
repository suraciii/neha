//! Deployment hosted web-search administration, routing, and diagnostic Test contracts.

use neha::id::Id;
use neha::usage::{ModelPricing, ProviderScope};

use neha_space::server::{DelegatedModels, DeploymentUsageDebit};

use super::*;

#[tokio::test]
async fn operator_web_search_routes_validate_bind_and_redact_the_key() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("search-member@example.com", 1).await;
    let path = "/api/host/admin/web-search";
    // A funded Account may resolve a paid hosted search; an unfunded one cannot.
    let funded = fixture.create_space(&root_cookie, "Search").await;
    let funded_id: Id = funded["id"].as_str().unwrap().parse().unwrap();
    let owner_account_id = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(funded_id)
        .await
        .unwrap()
        .unwrap()
        .owner_account_id;
    let funded_subject = fixture
        ._running
        .hosting
        .cp
        .subject(funded_id, owner_account_id);
    let granted = fixture
        .post(
            &format!("/api/host/admin/credits/{owner_account_id}/grant"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_usd": "100" }),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::OK);

    assert_eq!(
        fixture
            .get(path, DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let initial = fixture
        .get(path, DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(initial["provider"], json!("auto"));
    assert_eq!(initial["has_api_key"], json!(false));
    assert_eq!(initial["has_dedicated_key"], json!(false));

    let no_origin = fixture
        .client
        .put(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({
            "config": {
                "mode": "auto",
                "provider": "tavily",
                "price_per_1k_micro_usd": 0
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);

    let put_config = |config: Value| {
        let fixture = &fixture;
        let root_cookie = &root_cookie;
        async move {
            fixture
                .client
                .put(format!("{}{path}", fixture.base))
                .header(reqwest::header::HOST, DOMAIN)
                .header(reqwest::header::ORIGIN, ORIGIN)
                .header(reqwest::header::COOKIE, root_cookie)
                .json(&json!({ "config": config }))
                .send()
                .await
                .unwrap()
        }
    };
    let configured = put_config(json!({
        "mode": "auto",
        "provider": "tavily",
        "price_per_1k_micro_usd": 0
    }))
    .await;
    assert_eq!(configured.status(), StatusCode::OK);
    let configured = configured.json::<Value>().await.unwrap();
    assert_eq!(configured["provider"], json!("tavily"));
    assert_eq!(configured["price_per_1k_micro_usd"], json!(0));

    let secret = "sk-hosted-search-secret";
    let keyed = fixture
        .client
        .put(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "api_key": secret }))
        .send()
        .await
        .unwrap();
    assert_eq!(keyed.status(), StatusCode::OK);
    let keyed = keyed.text().await.unwrap();
    assert!(keyed.contains("\"has_api_key\":true"), "{keyed}");
    assert!(keyed.contains("\"has_dedicated_key\":true"), "{keyed}");
    assert!(!keyed.contains(secret), "the key must never be returned");
    let runtime = fixture
        ._running
        .hosting
        .cp
        .delegated_web_search_runtime(funded_id, Some(&funded_subject))
        .await
        .unwrap()
        .expect("the sealed Tavily key resolves a runtime");
    assert_eq!(
        runtime.provider,
        neha::surface::WebSearchProviderKind::Tavily
    );
    assert_eq!(runtime.api_key, secret);
    assert_eq!(runtime.price_per_1k_micro_usd, Some(0));
    assert!(!format!("{runtime:?}").contains(secret));

    let repriced = put_config(json!({
        "mode": "auto",
        "provider": "tavily",
        "price_per_1k_micro_usd": 25
    }))
    .await;
    assert_eq!(repriced.status(), StatusCode::OK);
    let repriced = repriced.json::<Value>().await.unwrap();
    assert_eq!(repriced["has_api_key"], json!(true));
    assert_eq!(repriced["has_dedicated_key"], json!(true));
    let runtime = fixture
        ._running
        .hosting
        .cp
        .delegated_web_search_runtime(funded_id, Some(&funded_subject))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(runtime.price_per_1k_micro_usd, Some(25));

    let switched = put_config(json!({
        "mode": "prefer_native",
        "provider": "brave",
        "price_per_1k_micro_usd": 50
    }))
    .await;
    assert_eq!(switched.status(), StatusCode::OK);
    let switched = switched.json::<Value>().await.unwrap();
    assert_eq!(switched["has_api_key"], json!(false));
    assert_eq!(switched["has_dedicated_key"], json!(false));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_web_search_api_key()
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "switching providers must not resolve the cleared key"
    );

    // F1-7: Automatic and SearXNG refuse a dedicated key instead of saving one
    // that a Run would ignore.
    let automatic = put_config(json!({"mode": "auto", "provider": "auto"})).await;
    assert_eq!(automatic.status(), StatusCode::OK);
    let automatic = automatic.json::<Value>().await.unwrap();
    assert_eq!(automatic["has_api_key"], json!(false));
    assert_eq!(automatic["has_dedicated_key"], json!(false));
    let refused_auto = fixture
        .client
        .put(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "api_key": secret }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused_auto.status(), StatusCode::BAD_REQUEST);
    let refused_auto = refused_auto.json::<Value>().await.unwrap();
    assert!(
        refused_auto["message"]
            .as_str()
            .is_some_and(|message| message.contains("DeepSeek, Tavily, or Brave")),
        "{refused_auto}"
    );
    let searxng = put_config(json!({
        "mode": "auto",
        "provider": "searxng",
        "base_url": "http://127.0.0.1:8080",
        "price_per_1k_micro_usd": 0
    }))
    .await;
    assert_eq!(searxng.status(), StatusCode::OK);
    let refused_searxng = fixture
        .client
        .put(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "api_key": secret }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused_searxng.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused_searxng.json::<Value>().await.unwrap()["message"],
        json!("SearXNG does not use an API key")
    );
    let brave = put_config(json!({
        "mode": "prefer_native",
        "provider": "brave",
        "price_per_1k_micro_usd": 50
    }))
    .await;
    assert_eq!(brave.status(), StatusCode::OK);

    for config in [
        json!({"mode": "auto", "provider": "searxng", "price_per_1k_micro_usd": 0}),
        json!({"mode": "auto", "provider": "tavily"}),
        json!({"mode": "auto", "provider": "auto", "price_per_1k_micro_usd": 0}),
    ] {
        let refused = put_config(config.clone()).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{config}");
    }
    let empty_key = fixture
        .client
        .put(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "api_key": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_key.status(), StatusCode::BAD_REQUEST);
    let keyed = fixture
        .client
        .put(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "api_key": secret }))
        .send()
        .await
        .unwrap();
    assert_eq!(keyed.status(), StatusCode::OK);
    let cleared = fixture
        .client
        .delete(format!("{}{path}/key", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), StatusCode::OK);
    let cleared = cleared.text().await.unwrap();
    assert!(cleared.contains("\"has_api_key\":false"), "{cleared}");
    assert!(cleared.contains("\"has_dedicated_key\":false"), "{cleared}");
    assert!(!cleared.contains(secret));

    assert_eq!(
        fixture
            .post(
                &format!("{path}/test"),
                DOMAIN,
                Some(&member_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let tested = fixture
        .post(
            &format!("{path}/test"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(tested.status(), StatusCode::OK);
    let tested = tested.json::<Value>().await.unwrap();
    assert_eq!(tested["ok"], json!(false));
    assert_eq!(tested["provider"], json!("brave"));
    assert_eq!(tested["result_count"], json!(0));
    assert!(
        tested["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    assert!(!tested.to_string().contains(secret));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .list_deployment_usage(None, None)
            .await
            .unwrap()
            .is_empty(),
        "a diagnostic Test must not write usage"
    );
}

#[tokio::test]
async fn single_origin_refuses_deployment_web_search_writes_but_operator_test_stays_direct() {
    use axum::routing::get;

    let upstream = axum::Router::new().route(
        "/search",
        get(|| async {
            axum::Json(json!({
                "results": [{
                    "title": "Neha",
                    "url": "https://neha.test/",
                    "content": "Neha search test"
                }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let fixture = super::single_origin::SingleFixture::start(
        neha_space::config::DeploymentMode::Local,
        false,
    )
    .await;
    let operator = fixture.set_up(false).await;
    let path = "/api/host/admin/web-search";
    assert_eq!(
        fixture.get(path, Some(&operator)).await.status(),
        StatusCode::OK
    );

    // F1-8: a single-Space deployment refuses Deployment search writes instead
    // of answering 200 OK for a configuration that could never take effect.
    let refused = fixture
        .put(
            path,
            Some(&operator),
            json!({
                "config": {
                    "mode": "auto",
                    "provider": "searxng",
                    "base_url": upstream_url.clone(),
                    "price_per_1k_micro_usd": 0
                }
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.unwrap()["message"],
        json!("a single-Space deployment hosts its default Space only")
    );
    let refused = fixture
        .put(
            &format!("{path}/key"),
            Some(&operator),
            json!({ "api_key": "sk-hosted-search" }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = fixture.delete(&format!("{path}/key"), &operator).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    // The Operator's direct Test never goes through hosted admission, so a
    // saved SearXNG backend still runs in a Local deployment without recording
    // usage. Seed it through the store: the HTTP write above is refused.
    let cp = &fixture._running.hosting.cp;
    let mut deployment = cp.store().deployment_config().await.unwrap();
    deployment.web_search = Some(neha::surface::StoredWebSearchConfig {
        provider: neha::surface::WebSearchProviderKind::Searxng,
        base_url: Some(upstream_url),
        price_per_1k_micro_usd: Some(0),
        ..neha::surface::StoredWebSearchConfig::default()
    });
    cp.store().set_deployment_config(&deployment).await.unwrap();

    let tested = fixture
        .post(&format!("{path}/test"), Some(&operator), json!({}))
        .await;
    assert_eq!(tested.status(), StatusCode::OK);
    let tested = tested.json::<Value>().await.unwrap();
    assert_eq!(tested["ok"], json!(true), "{tested}");
    assert_eq!(tested["provider"], json!("searxng"));
    assert_eq!(tested["provider_name"], json!("SearXNG"));
    assert_eq!(tested["result_count"], json!(1));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .list_deployment_usage(None, None)
            .await
            .unwrap()
            .is_empty()
    );
    server.abort();
}

#[tokio::test]
async fn free_hosted_search_needs_no_credit_but_still_honors_pause_and_suspension() {
    use std::sync::{Arc, Mutex};

    use neha::billing::{CallEstimate, UsageMeter as _};
    use neha::id::Id;
    use neha::surface::AccountCreditSummary;
    use neha::usage::UsageCallKind;
    use neha_record::billing::{RunUsageMeter, build_credit_summary};
    use neha_space::home::Home;

    struct SearchModels(Mutex<Result<Option<AccountCreditSummary>, String>>);

    impl DelegatedModels for SearchModels {
        fn catalog(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> neha_space::server::BoxFuture<
            '_,
            Result<neha_space::server::DeploymentModelCatalog, String>,
        > {
            Box::pin(async { Ok(neha_space::server::DeploymentModelCatalog::default()) })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            _model_id: Id,
        ) -> neha_space::server::BoxFuture<
            '_,
            Result<Option<neha_space::server::DeploymentModelRuntime>, String>,
        > {
            Box::pin(async { Ok(None) })
        }

        fn account_credit(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> neha_space::server::BoxFuture<'_, Result<Option<AccountCreditSummary>, String>>
        {
            let credit = self.0.lock().unwrap().clone();
            Box::pin(async move { credit })
        }

        fn record_debit(
            &self,
            _debit: DeploymentUsageDebit,
        ) -> neha_space::server::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(
        neha_record_sql::store::Store::open_fast_for_test(&home)
            .await
            .unwrap(),
    );
    let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
    let models = Arc::new(SearchModels(Mutex::new(Ok(None))));
    let delegated: Arc<dyn DelegatedModels> = models.clone();
    let user = Id::new();
    let space = Id::new();
    let meter = |price, call_kind| {
        RunUsageMeter::new(
            store.backend(),
            clock.clone(),
            Some(delegated.clone()),
            Some(space),
            user,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            call_kind,
            ProviderScope::Deployment,
            Id::from_deterministic(0, &[b"deployment-web-search"]),
            "SearXNG".to_owned(),
            Id::from_deterministic(0, &[b"deployment-web-search"]),
            "SearXNG".to_owned(),
            Some(ModelPricing {
                web_search_per_1k: Some(price),
                ..ModelPricing::free()
            }),
        )
    };
    let estimate = CallEstimate {
        web_search_requests: 1,
        ..CallEstimate::default()
    };

    meter(0, UsageCallKind::WebSearch)
        .begin_attempt(estimate)
        .await
        .expect("an explicitly free hosted search needs no credit row");
    meter(0, UsageCallKind::Chat)
        .begin_attempt(CallEstimate::default())
        .await
        .expect("an explicitly free Model call with native search needs no credit row");
    let paid_refusal = meter(1, UsageCallKind::WebSearch)
        .begin_attempt(estimate)
        .await
        .unwrap_err();
    assert!(
        paid_refusal.contains("credits are exhausted"),
        "{paid_refusal}"
    );

    *models.0.lock().unwrap() = Ok(Some(build_credit_summary(0, 0, false, true)));
    let paused = meter(0, UsageCallKind::WebSearch)
        .begin_attempt(estimate)
        .await
        .unwrap_err();
    assert!(paused.contains("paused by the Operator"), "{paused}");

    *models.0.lock().unwrap() = Ok(Some(build_credit_summary(0, 0, true, false)));
    let suspended = meter(0, UsageCallKind::WebSearch)
        .begin_attempt(estimate)
        .await
        .unwrap_err();
    assert!(
        suspended.contains("suspended by the Operator"),
        "{suspended}"
    );

    *models.0.lock().unwrap() = Ok(Some(build_credit_summary(0, 0, false, false)));
    meter(0, UsageCallKind::WebSearch)
        .begin_attempt(estimate)
        .await
        .expect("an exhausted but active Space still admits free search");
    assert!(
        meter(1, UsageCallKind::WebSearch)
            .begin_attempt(estimate)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn automatic_deepseek_reuse_requires_credit_before_unsealing_the_provider_key() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;

    let configured = fixture
        .put(
            "/api/host/admin/web-search",
            DOMAIN,
            Some(&root_cookie),
            json!({ "config": { "mode": "auto", "provider": "auto" } }),
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);

    // An enabled official DeepSeek Provider is what Automatic reuses. Its
    // sealed key is deliberately unreadable: a rejected Space must not open
    // it, while a funded Space reaches the unseal step and fails there.
    let provider_id = Id::new();
    cp.store()
        .insert_host_provider_with_models(
            &neha_host::HostProviderRecord {
                id: provider_id,
                name: "Hosted DeepSeek".to_owned(),
                protocol: "chat_completions".to_owned(),
                base_url: "https://api.deepseek.com/v1".to_owned(),
                vendor: Some("deepseek".to_owned()),
                sealed_api_key: b"not-a-sealed-provider-key".to_vec(),
                enabled: true,
                created_at: 0,
                updated_at: 0,
            },
            &[],
            None,
        )
        .await
        .unwrap();

    let (unfunded_account, unfunded_cookie) =
        fixture.account_cookie("auto-unfunded@example.com", 2).await;
    let unfunded = fixture
        .create_space(&unfunded_cookie, "Auto Unfunded")
        .await;
    let unfunded_id: Id = unfunded["id"].as_str().unwrap().parse().unwrap();
    let unfunded_subject = cp.subject(unfunded_id, unfunded_account.id);
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "Automatic reuse bills DeepSeek at the fallback rate and needs Account credit"
    );

    let (funded_account, funded_cookie) =
        fixture.account_cookie("auto-funded@example.com", 2).await;
    let funded = fixture.create_space(&funded_cookie, "Auto Funded").await;
    let funded_id: Id = funded["id"].as_str().unwrap().parse().unwrap();
    let funded_subject = cp.subject(funded_id, funded_account.id);
    let granted = fixture
        .post(
            &format!("/api/host/admin/credits/{}/grant", funded_account.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_usd": "5" }),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::OK);
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .is_err(),
        "a funded Account passes admission and reaches the unreadable provider seal"
    );
}

#[tokio::test]
async fn delegated_web_search_runtime_admits_only_active_spaces_with_credit_for_paid_search() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let path = "/api/host/admin/web-search";
    let secret = "sk-hosted-admission";
    let cp = &fixture._running.hosting.cp;

    let configured = fixture
        .put(
            path,
            DOMAIN,
            Some(&root_cookie),
            json!({
                "config": {
                    "mode": "auto",
                    "provider": "tavily",
                    "price_per_1k_micro_usd": 25
                }
            }),
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    let configured = configured.json::<Value>().await.unwrap();
    assert_eq!(configured["has_dedicated_key"], json!(false));
    let keyed = fixture
        .put(
            &format!("{path}/key"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "api_key": secret }),
        )
        .await;
    assert_eq!(keyed.status(), StatusCode::OK);
    let keyed = keyed.json::<Value>().await.unwrap();
    assert_eq!(keyed["has_api_key"], json!(true));
    assert_eq!(keyed["has_dedicated_key"], json!(true));

    let set_paused = |paused: bool| {
        let fixture = &fixture;
        let root_cookie = &root_cookie;
        async move {
            fixture
                .patch(
                    "/api/host/admin/billing/config",
                    DOMAIN,
                    Some(root_cookie),
                    json!({ "managed_models_paused": paused }),
                )
                .await
        }
    };
    let set_suspended = |account_id: Id, suspended: bool| {
        let fixture = &fixture;
        let root_cookie = &root_cookie;
        async move {
            fixture
                .patch(
                    &format!("/api/host/admin/credits/{account_id}"),
                    DOMAIN,
                    Some(root_cookie),
                    json!({ "suspended": suspended }),
                )
                .await
        }
    };

    let (funded_account, funded_cookie) =
        fixture.account_cookie("funded-search@example.com", 2).await;
    let (unfunded_account, unfunded_cookie) = fixture
        .account_cookie("unfunded-search@example.com", 2)
        .await;
    let funded = fixture.create_space(&funded_cookie, "Funded").await;
    let funded_id: Id = funded["id"].as_str().unwrap().parse().unwrap();
    let granted = fixture
        .post(
            &format!("/api/host/admin/credits/{}/grant", funded_account.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_usd": "100" }),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::OK);
    let unfunded = fixture.create_space(&unfunded_cookie, "Unfunded").await;
    let unfunded_id: Id = unfunded["id"].as_str().unwrap().parse().unwrap();
    let funded_subject = cp.subject(funded_id, funded_account.id);
    let unfunded_subject = cp.subject(unfunded_id, unfunded_account.id);

    let runtime = cp
        .delegated_web_search_runtime(funded_id, Some(&funded_subject))
        .await
        .unwrap()
        .expect("an active funded Account resolves the paid hosted runtime");
    assert_eq!(runtime.api_key, secret);
    assert_eq!(runtime.price_per_1k_micro_usd, Some(25));
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "paid hosted search needs an Account with remaining credit"
    );
    let supply = cp
        .delegated_web_search_supply(funded_id, Some(&funded_subject))
        .await
        .unwrap()
        .expect("an active funded Account admits the paid hosted supply");
    assert_eq!(
        supply.provider,
        neha::surface::WebSearchProviderKind::Tavily
    );
    assert_eq!(supply.base_url, "https://api.tavily.com");
    assert!(
        cp.delegated_web_search_supply(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "paid hosted supply needs an Account with remaining credit"
    );

    // Publishing a Model makes `delegated_account_credit` synthesize a `$0`
    // balance for an Account with no credit row; a paid search still refuses it.
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Hosted Model",
                "protocol": "chat_completions",
                "base_url": "https://api.example.com/v1",
                "api_key": "sk-hosted-model",
                "models": [{
                    "name": "hosted-pro",
                    "tools": true,
                    "pricing": { "input": 2_000_000, "output": 8_000_000 },
                    "published": true
                }]
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    assert!(
        cp.delegated_account_credit(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_some_and(|credit| credit.remaining_micro_usd == 0),
        "a published Model surfaces an exhausted balance for an unfunded Account"
    );
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "paid hosted search refuses a synthesized $0 balance"
    );
    assert_eq!(
        set_suspended(funded_account.id, true).await.status(),
        StatusCode::OK
    );
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "a suspended Account cannot resolve paid hosted search"
    );
    assert_eq!(
        set_suspended(funded_account.id, false).await.status(),
        StatusCode::OK
    );
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_some(),
        "resuming the Account restores admission"
    );
    assert_eq!(set_paused(true).await.status(), StatusCode::OK);
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "a paused Deployment refuses paid hosted search"
    );
    assert!(
        cp.delegated_web_search_supply(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "a paused Deployment refuses paid hosted supply"
    );
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "a paused Deployment refuses every Account"
    );
    assert_eq!(set_paused(false).await.status(), StatusCode::OK);

    // Free ($0) hosted search admits an Account with no credit row at all.
    let free = fixture
        .put(
            path,
            DOMAIN,
            Some(&root_cookie),
            json!({
                "config": {
                    "mode": "auto",
                    "provider": "tavily",
                    "price_per_1k_micro_usd": 0
                }
            }),
        )
        .await;
    assert_eq!(free.status(), StatusCode::OK);
    let runtime = cp
        .delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
        .await
        .unwrap()
        .expect("free hosted search needs no credit");
    assert_eq!(runtime.price_per_1k_micro_usd, Some(0));
    assert_eq!(
        set_suspended(unfunded_account.id, true).await.status(),
        StatusCode::OK
    );
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_none(),
        "suspension also refuses free hosted search"
    );
    assert_eq!(
        set_suspended(unfunded_account.id, false).await.status(),
        StatusCode::OK
    );
    assert!(
        cp.delegated_web_search_runtime(unfunded_id, Some(&unfunded_subject))
            .await
            .unwrap()
            .is_some()
    );

    // Rejected admission must not open the sealed key: unreadable ciphertext
    // errors only when resolution reaches decryption, which pause short-circuits.
    let paid = fixture
        .put(
            path,
            DOMAIN,
            Some(&root_cookie),
            json!({
                "config": {
                    "mode": "auto",
                    "provider": "tavily",
                    "price_per_1k_micro_usd": 25
                }
            }),
        )
        .await;
    assert_eq!(paid.status(), StatusCode::OK);
    cp.store()
        .set_sealed_web_search_api_key(Some(b"not-a-sealed-key"))
        .await
        .unwrap();
    assert_eq!(set_paused(true).await.status(), StatusCode::OK);
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "pause refuses before the sealed key is opened"
    );
    assert!(
        cp.delegated_web_search_supply(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .is_none(),
        "pause refuses supply admission before the sealed key is opened"
    );
    assert_eq!(set_paused(false).await.status(), StatusCode::OK);
    let supply = cp
        .delegated_web_search_supply(funded_id, Some(&funded_subject))
        .await
        .unwrap()
        .expect("admission does not open the unreadable seal");
    assert_eq!(
        supply.provider,
        neha::surface::WebSearchProviderKind::Tavily
    );
    assert!(
        cp.delegated_web_search_runtime(funded_id, Some(&funded_subject))
            .await
            .is_err(),
        "without admission refusal the unreadable seal fails when opened"
    );
    let view = cp.delegated_web_search_config().await.unwrap();
    assert_eq!(view.mode, neha::surface::WebSearchMode::Auto);
    assert_eq!(view.provider, neha::surface::WebSearchProviderKind::Tavily);
    assert!(view.has_api_key && view.has_dedicated_key);
    assert_eq!(
        view,
        cp.delegated_catalog(funded_id, Some(&funded_subject))
            .await
            .unwrap()
            .web_search,
        "the lightweight view matches the catalog view"
    );
}
