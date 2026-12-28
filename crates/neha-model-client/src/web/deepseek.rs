//! DeepSeek's model-independent Search API.

use neha::model::WebActivityRecord;
use serde_json::{Value, json};

use super::activity::source_from_value;
use super::{WebError, WebSearchResult, WebSearchResultItem, successful_json, transport_error};
use crate::ModelClient;

/// One DeepSeek Tools API operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekTool {
    /// Find web pages for a query.
    Search,
}

/// Builds a Tools API URL without duplicating a configured `/v1` suffix.
///
/// The API is HTTPS-only and refuses embedded credentials. Both
/// `https://api.deepseek.com` and `https://api.deepseek.com/v1` produce
/// `https://api.deepseek.com/v1/tools/search`.
pub fn deepseek_tools_url(base_url: &str, tool: DeepSeekTool) -> Result<String, WebError> {
    let parsed = validate_https_base(base_url)?;
    let base = base_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/v1");
    // Validate the normalized spelling too: trimming must not turn a malformed
    // authority or path into a different endpoint.
    let normalized = format!("{base}/v1/tools/{}", tool.as_str());
    let checked = reqwest::Url::parse(&normalized)
        .map_err(|_| WebError::InvalidUrl("the DeepSeek base URL is not valid".to_owned()))?;
    if checked.scheme() != parsed.scheme() || checked.host_str() != parsed.host_str() {
        return Err(WebError::InvalidUrl(
            "the DeepSeek base URL changed authority during normalization".to_owned(),
        ));
    }
    Ok(normalized)
}

impl DeepSeekTool {
    fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
        }
    }
}

/// Searches the web through DeepSeek's independent API.
///
/// One successful non-empty response is one billable request. The returned
/// activity is already normalized for persistence and external taint.
pub async fn search(
    client: &ModelClient,
    base_url: &str,
    api_key: &str,
    query: &str,
) -> Result<WebSearchResult, WebError> {
    let query = query.trim();
    let query_chars = query.chars().count();
    if query.is_empty() || query_chars > 10_000 {
        return Err(WebError::InvalidUrl(
            "the search query must contain 1 to 10000 characters".to_owned(),
        ));
    }
    let url = deepseek_tools_url(base_url, DeepSeekTool::Search)?;
    ensure_api_host_allowed(client, &url).await?;
    let response = client
        .post_web_api(&url)?
        .bearer_auth(api_key)
        .json(&json!({
            "query": query,
            "count": 10,
            "need_content": false,
        }))
        .send()
        .await
        .map_err(transport_error)?;
    let value = successful_json(response, api_key).await?;
    let results = value.get("results").and_then(Value::as_array);
    let billable_requests = u64::from(results.is_some_and(|results| !results.is_empty()));
    let sources = results
        .into_iter()
        .flatten()
        .filter_map(source_from_value)
        .take(neha::model::MAX_WEB_ACTIVITY_SOURCES)
        .collect();
    let results = results
        .into_iter()
        .flatten()
        .filter_map(search_result_item)
        .take(neha::model::MAX_WEB_ACTIVITY_SOURCES)
        .collect();
    Ok(WebSearchResult {
        activity: WebActivityRecord::search(vec![query.to_owned()], sources),
        billable_requests,
        results,
        auxiliary_usage: None,
    })
}

fn search_result_item(value: &Value) -> Option<WebSearchResultItem> {
    let source = source_from_value(value)?;
    let object = value.as_object()?;
    Some(WebSearchResultItem {
        title: source.title,
        url: source.url,
        snippet: object
            .get("snippet")
            .and_then(Value::as_str)
            .filter(|snippet| !snippet.is_empty())
            .map(|snippet| snippet.chars().take(1_000).collect()),
        summary: object
            .get("summary")
            .and_then(Value::as_str)
            .filter(|summary| !summary.is_empty())
            .map(|summary| summary.chars().take(4_000).collect()),
    })
}

async fn ensure_api_host_allowed(client: &ModelClient, url: &str) -> Result<(), WebError> {
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .ok_or_else(|| WebError::InvalidUrl("the DeepSeek Tools API URL has no host".to_owned()))?;
    client
        .web_fetch_resolver()
        .resolve_allowed(&host)
        .await
        .map(|_| ())
        .map_err(|_| WebError::Policy)
}

fn validate_https_base(base_url: &str) -> Result<reqwest::Url, WebError> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|_| WebError::InvalidUrl("the DeepSeek base URL is not valid".to_owned()))?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(WebError::InvalidUrl(
            "the DeepSeek Tools API requires an HTTPS base URL without credentials".to_owned(),
        ));
    }
    Ok(parsed)
}
