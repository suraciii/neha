//! Request tracing, metrics, readiness, and admin diagnostics.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn every_response_carries_a_request_id_and_a_traceparent() {
    let (_dir, running, _invite) = running().await;
    let client = crate::server::http_client().clone();
    let first = client
        .get(format!("{}/healthz", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    let request_id = first
        .headers()
        .get("x-request-id")
        .expect("every response names its request")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!request_id.is_empty());
    let traceparent = first
        .headers()
        .get("traceparent")
        .expect("every response carries its trace")
        .to_str()
        .unwrap()
        .to_owned();
    let parts: Vec<&str> = traceparent.split('-').collect();
    assert_eq!(parts.len(), 4, "traceparent: {traceparent}");
    assert_eq!(parts[0], "00");
    assert_eq!(parts[1].len(), 32);
    assert_eq!(parts[2].len(), 16);

    let second = client
        .get(format!("{}/healthz", running.url()))
        .send()
        .await
        .unwrap();
    assert_ne!(
        request_id,
        second
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "each request gets its own id"
    );

    let supplied = client
        .get(format!("{}/healthz", running.url()))
        .header("x-request-id", "review-client-007")
        .send()
        .await
        .unwrap();
    assert_eq!(
        supplied
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "review-client-007",
        "a valid caller request id is kept"
    );

    let invalid = client
        .get(format!("{}/healthz", running.url()))
        .header("x-request-id", "not a request id")
        .send()
        .await
        .unwrap();
    assert_ne!(
        invalid
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "not a request id",
        "an invalid caller request id is replaced"
    );

    let inbound = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let propagated = client
        .get(format!("{}/healthz", running.url()))
        .header("traceparent", inbound)
        .send()
        .await
        .unwrap();
    let traceparent = propagated
        .headers()
        .get("traceparent")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        traceparent.contains("4bf92f3577b34da6a3ce929d0e0e4736"),
        "the inbound trace id is kept: {traceparent}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn metrics_are_token_protected_and_readyz_turns_503_when_closed() {
    let (_dir, running, _invite) = running().await;
    let client = crate::server::http_client().clone();
    let url = running.url();

    // A disabled endpoint must not reveal that the route exists, whatever the
    // host environment or method.
    neha_space::metrics::disable_token_for_test();
    let _restore = MetricsToken;
    for method in [
        reqwest::Method::GET,
        reqwest::Method::HEAD,
        reqwest::Method::POST,
    ] {
        assert_eq!(
            client
                .request(method, format!("{url}/metrics"))
                .send()
                .await
                .unwrap()
                .status(),
            404,
            "a disabled endpoint answers 404 for every method"
        );
    }

    let token = "metrics-test-token-0123456789abcdef";
    neha_space::metrics::set_token_for_test(Some(token));

    assert_eq!(
        client
            .get(format!("{url}/metrics"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "a missing token is refused"
    );
    assert_eq!(
        client
            .get(format!("{url}/metrics"))
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "a wrong token is refused"
    );
    for method in [reqwest::Method::HEAD, reqwest::Method::POST] {
        assert_eq!(
            client
                .request(method, format!("{url}/metrics"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            405,
            "only GET is served"
        );
    }

    let response = client
        .get(format!("{url}/metrics"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/plain; version=0.0.4"),
        "Prometheus text content type"
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap(),
        "no-store"
    );
    let first = response.text().await.unwrap();
    assert!(first.contains("neha_build_info"), "{first}");
    assert!(
        first.contains(&format!(
            "schema_version=\"{}\"",
            neha_record_sql::schema::build_schema_version()
        )),
        "a scrape names the Space's schema version: {first}"
    );
    assert!(first.contains("neha_http_requests_total"), "{first}");
    assert!(first.contains("neha_workers_running"), "{first}");
    assert!(
        first.contains("neha_http_request_duration_seconds_bucket"),
        "the HTTP histogram has fixed buckets: {first}"
    );
    for boundary in ["0.001", "0.005", "10"] {
        assert!(
            first.contains(&format!("le=\"{boundary}\"")),
            "bucket {boundary} is exported: {first}"
        );
    }
    assert!(
        !first.contains("_total_total"),
        "counter names end in one _total: {first}"
    );
    assert!(
        !first.contains("target_info") && !first.contains("otel_scope"),
        "the exporter adds no resource or scope labels: {first}"
    );

    let ready_before = counter_value(&first, "GET", "/readyz", "2xx");
    client.get(format!("{url}/readyz")).send().await.unwrap();
    let second = client
        .get(format!("{url}/metrics"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let ready_after = counter_value(&second, "GET", "/readyz", "2xx");
    assert!(
        ready_after > ready_before,
        "a real request increments its route counter: {ready_before} -> {ready_after}"
    );

    let ready = client.get(format!("{url}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 200);
    assert_eq!(ready.text().await.unwrap(), r#"{"status":"ready"}"#);

    neha_space::test_support::server::close(&running);
    let stopping = client.get(format!("{url}/readyz")).send().await.unwrap();
    assert_eq!(stopping.status(), 503);
    assert_eq!(
        stopping.text().await.unwrap(),
        r#"{"status":"shutting_down"}"#
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn diagnostics_answers_the_admin_and_refuses_a_member() {
    let (_dir, running, invite) = running().await;
    let client = crate::server::http_client().clone();
    let (account, token) = admin(&running, &invite).await;
    let _ = account;

    let answer = client
        .get(format!("{}/api/diagnostics", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    let report: serde_json::Value = answer.json().await.unwrap();
    assert_eq!(report["report"], "neha-diagnostics/1");
    assert_eq!(report["counts"]["accounts"], 1);
    assert!(report["build"]["version"].is_string());
    assert!(
        report["notice"]
            .as_str()
            .unwrap()
            .contains("no message content")
    );

    let member_token = add_joined_account(&running, "Bob").await;
    let refused = client
        .get(format!("{}/api/diagnostics", running.url()))
        .bearer_auth(member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
}
