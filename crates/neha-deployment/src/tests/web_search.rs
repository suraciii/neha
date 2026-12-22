//! Deployment hosted web-search administration, routing, and diagnostic Test contracts.

use neha::usage::{ModelPricing, ProviderScope};

use neha_space::server::{DelegatedModels, DeploymentUsageDebit};

use super::*;

#[tokio::test]
async fn operator_web_search_routes_validate_bind_and_redact_the_key() {
    let fixture = Fixture::start_multi().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("search-member@example.com", 1).await;
    let path = "/api/host/admin/web-search";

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
    assert!(!keyed.contains(secret), "the key must never be returned");
    let runtime = fixture
        ._running
        .hosting
        .cp
        .delegated_web_search_runtime()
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
    assert_eq!(
        repriced.json::<Value>().await.unwrap()["has_api_key"],
        json!(true)
    );
    let runtime = fixture
        ._running
        .hosting
        .cp
        .delegated_web_search_runtime()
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
    assert_eq!(
        switched.json::<Value>().await.unwrap()["has_api_key"],
        json!(false)
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store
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
            .delegated_web_search_runtime()
            .await
            .unwrap()
            .is_none(),
        "switching providers must not resolve the cleared key"
    );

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
            .store
            .list_deployment_usage(None, None)
            .await
            .unwrap()
            .is_empty(),
        "a diagnostic Test must not write usage"
    );
}

#[tokio::test]
async fn local_operator_can_test_searxng_without_recording_usage() {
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
    let configured = fixture
        .put(
            path,
            Some(&operator),
            json!({
                "config": {
                    "mode": "auto",
                    "provider": "searxng",
                    "base_url": upstream_url,
                    "price_per_1k_micro_usd": 0
                }
            }),
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    assert_eq!(
        configured.json::<Value>().await.unwrap()["has_api_key"],
        json!(false)
    );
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
            .store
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
    use neha::surface::SpaceCreditSummary;
    use neha::usage::UsageCallKind;
    use neha_record::billing::{RunUsageMeter, build_credit_summary};
    use neha_space::home::Home;

    struct SearchModels(Mutex<Result<Option<SpaceCreditSummary>, String>>);

    impl DelegatedModels for SearchModels {
        fn catalog(
            &self,
            _space_id: Id,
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

        fn space_credit(
            &self,
            _space_id: Id,
        ) -> neha_space::server::BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>> {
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
    let store = Arc::new(neha_record_sql::store::Store::open(&home).await.unwrap());
    let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_record::clock::SystemClock);
    let models = Arc::new(SearchModels(Mutex::new(Ok(None))));
    let delegated: Arc<dyn DelegatedModels> = models.clone();
    let user = Id::new();
    let space = Id::new();
    let meter = |price, call_kind| {
        RunUsageMeter::new(
            store.clone(),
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
        paid_refusal.contains("credit is exhausted"),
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
