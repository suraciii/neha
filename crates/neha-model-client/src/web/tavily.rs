//! Tavily's fixed official Search API.

use serde_json::{Value, json};

use super::{
    WebError, WebSearchResult, dedicated_search_result, successful_json, transport_error,
    validate_search_query,
};
use crate::ModelClient;

pub(super) const SEARCH_URL: &str = "https://api.tavily.com/search";

pub(super) fn request(
    client: &ModelClient,
    api_key: &str,
    query: &str,
) -> Result<reqwest::RequestBuilder, WebError> {
    let query = validate_search_query(query)?;
    Ok(client
        .post_web_api(SEARCH_URL)?
        .bearer_auth(api_key)
        .json(&json!({"query": query, "max_results": 5})))
}

pub(super) async fn search(
    client: &ModelClient,
    api_key: &str,
    query: &str,
) -> Result<WebSearchResult, WebError> {
    let query = validate_search_query(query)?;
    let response = request(client, api_key, query)?
        .send()
        .await
        .map_err(transport_error)?;
    let value = successful_json(response, api_key).await?;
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
    use super::*;
    use reqwest::Method;
    use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};

    #[test]
    fn request_uses_the_fixed_bearer_post_shape() {
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let request = request(&client, "sk-tavily-test", "  Rust & web  ")
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.method(), Method::POST);
        assert_eq!(request.url().as_str(), SEARCH_URL);
        assert_eq!(
            request.headers().get(AUTHORIZATION).unwrap(),
            "Bearer sk-tavily-test"
        );
        assert_eq!(
            request.headers().get(CONTENT_TYPE).unwrap(),
            "application/json"
        );
        let body = request.body().and_then(|body| body.as_bytes()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(body).unwrap(),
            json!({"query": "Rust & web", "max_results": 5})
        );
    }

    #[test]
    fn response_maps_content_to_snippet_and_filters_non_http_sources() {
        let value = json!({"results": [
            {"title": "Rust", "url": "https://example.com/rust", "content": "A language"},
            {"title": "Bad", "url": "javascript:alert(1)", "content": "hidden"},
            {"title": "Credentials", "url": "https://user:password@example.com/", "content": "hidden"}
        ]});
        let result = parse_response(&value, "rust").unwrap();
        assert_eq!(result.billable_requests, 1);
        assert_eq!(result.activity.queries, ["rust"]);
        assert_eq!(result.activity.sources.len(), 1);
        assert_eq!(
            result.activity.sources[0].snippet.as_deref(),
            Some("A language")
        );
        assert_eq!(result.results[0].snippet.as_deref(), Some("A language"));
        assert_eq!(result.results[0].summary, None);

        let empty = parse_response(&json!({"results": []}), "rust").unwrap();
        assert_eq!(empty.billable_requests, 1);
        assert!(empty.results.is_empty());
        assert_eq!(empty.activity.queries, ["rust"]);
        assert!(parse_response(&json!({"unexpected": []}), "rust").is_err());
    }

    #[test]
    fn provider_errors_never_reflect_the_api_key() {
        let key = "sk-tavily-secret";
        let error = super::super::http_error(
            reqwest::StatusCode::UNAUTHORIZED,
            &json!({"error": {"message": format!("invalid key {key}")}}).to_string(),
            key,
            None,
        );
        assert!(matches!(error, WebError::Http { status: 401, .. }));
        assert!(!error.to_string().contains(key), "{error}");
    }
}
