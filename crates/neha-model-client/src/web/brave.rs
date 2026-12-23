//! Brave's fixed official Web Search API.

use serde_json::Value;

use super::{
    WebError, WebSearchResult, dedicated_search_result, successful_json, transport_error,
    validate_search_query,
};
use crate::ModelClient;

pub(super) const SEARCH_URL: &str = "https://api.search.brave.com/res/v1/web/search";

pub(super) fn request(
    client: &ModelClient,
    api_key: &str,
    query: &str,
) -> Result<reqwest::RequestBuilder, WebError> {
    let query = validate_search_query(query)?;
    let mut url = reqwest::Url::parse(SEARCH_URL)
        .map_err(|_| WebError::InvalidUrl("the Brave Search URL is not valid".to_owned()))?;
    url.query_pairs_mut().append_pair("q", query);
    Ok(client
        .get_web_api(url.as_str())?
        .header("X-Subscription-Token", api_key)
        .header(reqwest::header::ACCEPT, "application/json"))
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
        .pointer("/web/results")
        .and_then(Value::as_array)
        .ok_or(WebError::Protocol)?;
    Ok(dedicated_search_result(query, results, "description"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Method;
    use serde_json::json;

    #[test]
    fn request_uses_the_fixed_authenticated_get_shape() {
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let request = request(&client, "brave-test-key", "Rust & web")
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.method(), Method::GET);
        let url = request.url();
        assert_eq!(
            (url.scheme(), url.host_str(), url.path()),
            ("https", Some("api.search.brave.com"), "/res/v1/web/search")
        );
        let pairs = url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        assert_eq!(pairs, vec![("q".to_owned(), "Rust & web".to_owned())]);
        assert_eq!(
            request.headers().get("X-Subscription-Token").unwrap(),
            "brave-test-key"
        );
        assert_eq!(
            request.headers().get(reqwest::header::ACCEPT).unwrap(),
            "application/json"
        );
        assert!(request.body().is_none());
    }

    #[test]
    fn response_maps_description_to_snippet_and_counts_empty_success() {
        let value = json!({"web": {"results": [
            {"title": "Rust", "url": "https://example.com/rust", "description": "A language"},
            {"title": "Bad", "url": "file:///etc/passwd", "description": "hidden"}
        ]}});
        let result = parse_response(&value, "rust").unwrap();
        assert_eq!(result.billable_requests, 1);
        assert_eq!(result.results.len(), 1);
        assert_eq!(result.results[0].snippet.as_deref(), Some("A language"));
        assert_eq!(
            result.activity.sources[0].snippet.as_deref(),
            Some("A language")
        );

        let empty = parse_response(&json!({"web": {"results": []}}), "rust").unwrap();
        assert_eq!(empty.billable_requests, 1);
        assert!(empty.results.is_empty());
        assert!(parse_response(&json!({"web": {}}), "rust").is_err());
    }

    #[test]
    fn provider_errors_never_reflect_the_api_key() {
        let key = "brave-secret-key";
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
