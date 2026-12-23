//! Policy-aware Search on an Operator-configured SearXNG instance.

use serde_json::Value;

use super::{
    WebError, WebSearchResult, dedicated_search_result, successful_json, transport_error,
    validate_search_query,
};
use crate::ModelClient;

pub(super) fn search_url(base_url: &str) -> Result<reqwest::Url, WebError> {
    let base_url = base_url.trim();
    if base_url.is_empty() || base_url.len() > 8_192 || base_url.chars().any(char::is_control) {
        return Err(WebError::InvalidUrl(
            "the SearXNG base URL must contain 1 to 8192 bytes and no control characters"
                .to_owned(),
        ));
    }
    let mut url = reqwest::Url::parse(base_url)
        .map_err(|_| WebError::InvalidUrl("the SearXNG base URL is not valid".to_owned()))?;
    let has_userinfo = base_url
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@'));
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || has_userinfo
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(WebError::InvalidUrl(
            "the SearXNG base URL must use HTTP(S), include a host, and have no credentials, query, or fragment".to_owned(),
        ));
    }
    let path = url
        .path()
        .trim_end_matches('/')
        .trim_end_matches("/search")
        .trim_end_matches('/')
        .to_owned();
    url.set_path(&format!("{path}/search"));
    Ok(url)
}

pub(super) async fn search(
    client: &ModelClient,
    base_url: &str,
    query: &str,
) -> Result<WebSearchResult, WebError> {
    let query = validate_search_query(query)?;
    let mut url = search_url(base_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| WebError::InvalidUrl("the SearXNG base URL has no host".to_owned()))?;
    client
        .search_resolver()
        .resolve_allowed(host)
        .await
        .map_err(|_| WebError::Policy)?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json");
    let response = client
        .search_client()?
        .get(url)
        .send()
        .await
        .map_err(transport_error)?;
    let value = successful_json(response, "").await?;
    parse_response(&value, query)
}

fn parse_response(value: &Value, query: &str) -> Result<WebSearchResult, WebError> {
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .ok_or(WebError::Protocol)?;
    Ok(dedicated_search_result(query, results, "content"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::{Json, Router};
    use neha_net::net::SecurityPolicy;
    use serde_json::json;

    use super::*;
    use crate::web::cooldown;
    use crate::web::{SearchBackend, search};

    fn client(local: bool) -> ModelClient {
        ModelClient::new(SecurityPolicy {
            allow_private_endpoints: local,
            ..SecurityPolicy::default()
        })
        .unwrap()
    }

    async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}"), task)
    }

    #[test]
    fn invalid_base_urls_are_rejected_before_any_request() {
        for base in [
            "",
            "ftp://example.com",
            "https://user:password@example.com",
            "https://@example.com",
            "https://example.com?token=secret",
            "https://example.com/#fragment",
            "https://",
            "http://example.com/\npath",
        ] {
            assert!(
                matches!(search_url(base), Err(WebError::InvalidUrl(_))),
                "{base:?}"
            );
        }
        assert_eq!(
            search_url(" https://example.com/instance/ ")
                .unwrap()
                .as_str(),
            "https://example.com/instance/search"
        );
        for base in [
            "https://example.com/search",
            "https://example.com/search/",
            "https://example.com/instance/search",
            "https://example.com/instance/search/",
        ] {
            let expected = if base.contains("/instance/") {
                "https://example.com/instance/search"
            } else {
                "https://example.com/search"
            };
            assert_eq!(search_url(base).unwrap().as_str(), expected, "{base}");
        }
    }

    #[tokio::test]
    async fn local_search_uses_loopback_while_strict_and_metadata_are_refused() {
        let seen = Arc::new(Mutex::new(None::<(HashMap<String, String>, HeaderMap)>));
        let captured = Arc::clone(&seen);
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&requests);
        let app = Router::new().route(
            "/instance/search",
            get(
                move |Query(params): Query<HashMap<String, String>>, headers: HeaderMap| {
                    let captured = Arc::clone(&captured);
                    let counted = Arc::clone(&counted);
                    async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        *captured.lock().unwrap() = Some((params, headers));
                        Json(json!({"results": [{
                            "title": "Rust",
                            "url": "https://example.com/rust",
                            "content": "A systems language"
                        }]}))
                    }
                },
            ),
        );
        let (base, server) = serve(app).await;
        let local = client(true);
        let base = format!("{base}/instance/");
        let result = search(
            &local,
            SearchBackend::Searxng,
            &base,
            "ignored-key",
            "Rust & web",
        )
        .await
        .unwrap();
        assert_eq!(result.billable_requests, 1);
        assert_eq!(
            result.results[0].snippet.as_deref(),
            Some("A systems language")
        );
        assert_eq!(result.activity.sources[0].url, "https://example.com/rust");
        {
            let guard = seen.lock().unwrap();
            let (params, headers) = guard.as_ref().unwrap();
            assert_eq!(params.get("q").map(String::as_str), Some("Rust & web"));
            assert_eq!(params.get("format").map(String::as_str), Some("json"));
            assert!(!headers.contains_key(header::AUTHORIZATION));
        }

        let strict = client(false);
        assert!(matches!(
            search(&strict, SearchBackend::Searxng, &base, "", "Rust").await,
            Err(WebError::Policy)
        ));
        for client in [&local, &strict] {
            for metadata in [
                "http://169.254.169.254/latest",
                "http://[::ffff:169.254.169.254]/latest",
                "http://100.100.100.200/latest",
            ] {
                assert!(matches!(
                    search(client, SearchBackend::Searxng, metadata, "", "Rust").await,
                    Err(WebError::Policy)
                ));
            }
        }
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn redirects_are_errors_and_are_never_followed() {
        let redirected = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&redirected);
        let app = Router::new()
            .route(
                "/search",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/final")],
                        "redirect",
                    )
                }),
            )
            .route(
                "/final",
                get(move || {
                    let counted = Arc::clone(&counted);
                    async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"results": []}))
                    }
                }),
            );
        let (base, server) = serve(app).await;
        let result = search(&client(true), SearchBackend::Searxng, &base, "", "Rust").await;
        assert!(matches!(result, Err(WebError::Http { status: 302, .. })));
        assert_eq!(redirected.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn transient_failures_cool_down_but_empty_success_and_unauthorized_do_not() {
        let app = Router::new().route(
            "/search",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let (status, body) = match params.get("q").map(String::as_str) {
                    Some("limited") => (
                        StatusCode::TOO_MANY_REQUESTS,
                        json!({"error": {"message": "slow down"}}),
                    ),
                    Some("unauthorized") => (
                        StatusCode::UNAUTHORIZED,
                        json!({"error": {"message": "bad credentials"}}),
                    ),
                    Some("server") => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"error": {"message": "offline"}}),
                    ),
                    _ => (StatusCode::OK, json!({"results": []})),
                };
                let mut response = (status, Json(body)).into_response();
                if status == StatusCode::TOO_MANY_REQUESTS {
                    response.headers_mut().insert(
                        header::RETRY_AFTER,
                        axum::http::HeaderValue::from_static("120"),
                    );
                }
                response
            }),
        );
        let (base, server) = serve(app).await;
        cooldown::clear(SearchBackend::Searxng, &base);
        let client = client(true);
        assert!(matches!(
            search(&client, SearchBackend::Searxng, &base, "", "limited").await,
            Err(WebError::Http {
                status: 429,
                retry_after: Some(delay),
                ..
            }) if delay == Duration::from_secs(120)
        ));
        assert!(cooldown::is_cooling_down(SearchBackend::Searxng, &base));

        let empty = search(&client, SearchBackend::Searxng, &base, "", "empty")
            .await
            .unwrap();
        assert_eq!(empty.billable_requests, 1);
        assert!(!cooldown::is_cooling_down(SearchBackend::Searxng, &base));

        assert!(matches!(
            search(&client, SearchBackend::Searxng, &base, "", "unauthorized").await,
            Err(WebError::Http { status: 401, .. })
        ));
        assert!(!cooldown::is_cooling_down(SearchBackend::Searxng, &base));

        assert!(matches!(
            search(&client, SearchBackend::Searxng, &base, "", "server").await,
            Err(WebError::Http { status: 503, .. })
        ));
        assert!(cooldown::is_cooling_down(SearchBackend::Searxng, &base));
        cooldown::clear(SearchBackend::Searxng, &base);
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_cools_down_without_a_real_sleep() {
        let app = Router::new().route(
            "/search",
            get(|| async { std::future::pending::<()>().await }),
        );
        let (base, server) = serve(app).await;
        cooldown::clear(SearchBackend::Searxng, &base);
        assert!(matches!(
            search(&client(true), SearchBackend::Searxng, &base, "", "Rust").await,
            Err(WebError::Timeout)
        ));
        assert!(cooldown::is_cooling_down(SearchBackend::Searxng, &base));
        cooldown::clear(SearchBackend::Searxng, &base);
        server.abort();
    }
}
