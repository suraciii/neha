//! DeepSeek's model-independent Search and Fetch API.

use neha::model::WebActivityRecord;
use serde_json::{Value, json};

use super::activity::source_from_value;
use super::{WebError, WebSearchResult, WebSearchResultItem};
use crate::ModelClient;

/// One DeepSeek Tools API operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekTool {
    /// Find web pages for a query.
    Search,
    /// Read one web page as Markdown.
    Fetch,
}

/// A page returned by DeepSeek's Fetch API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekFetch {
    /// The page title, when the Provider supplied one.
    pub title: String,
    /// The page Markdown.
    pub content: String,
    /// The activity to persist for taint and source display.
    pub activity: WebActivityRecord,
    /// Successful billable API requests (`0` when no content was returned).
    pub billable_requests: u64,
}

/// Builds a Tools API URL without duplicating a configured `/v1` suffix.
///
/// The API is HTTPS-only and refuses embedded credentials. Both
/// `https://api.deepseek.com` and `https://api.deepseek.com/v1` produce
/// `https://api.deepseek.com/v1/tools/{search,fetch}`.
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
            Self::Fetch => "fetch",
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

/// Reads one page through DeepSeek's independent Fetch API.
pub async fn fetch(
    client: &ModelClient,
    base_url: &str,
    api_key: &str,
    url: &str,
) -> Result<DeepSeekFetch, WebError> {
    super::fetch::validate_fetch_url(url, false)?;
    let endpoint = deepseek_tools_url(base_url, DeepSeekTool::Fetch)?;
    ensure_api_host_allowed(client, &endpoint).await?;
    let response = client
        .post_web_api(&endpoint)?
        .bearer_auth(api_key)
        .json(&json!({"url": url}))
        .send()
        .await
        .map_err(transport_error)?;
    let value = successful_json(response, api_key).await?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let content = value
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if content.trim().is_empty() {
        return Err(WebError::Empty);
    }
    let activity = WebActivityRecord::fetch(
        url,
        vec![neha::model::WebSource::new(
            if title.is_empty() { url } else { &title },
            url,
            None,
        )],
    );
    Ok(DeepSeekFetch {
        title,
        content,
        activity,
        billable_requests: 1,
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

async fn successful_json(response: reqwest::Response, api_key: &str) -> Result<Value, WebError> {
    let status = response.status();
    if !status.is_success() {
        let bytes = super::fetch::read_body_limit(response).await?;
        let body = String::from_utf8_lossy(&bytes).into_owned();
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .map(|value| crate::provider_error(&value, "").trim().to_owned())
            .filter(|detail: &String| !detail.is_empty())
            .unwrap_or_else(|| crate::truncate_detail(&body));
        let secrets = neha::redact::SecretSet::single(api_key);
        let detail = secrets.scrub_text(&detail);
        return Err(WebError::Http {
            status: status.as_u16(),
            detail: crate::truncate_detail(&if secrets.contains_unredacted_in_text(&detail) {
                "[redacted]".to_owned()
            } else {
                detail
            }),
        });
    }
    let bytes = super::fetch::read_body_limit(response).await?;
    serde_json::from_slice(&bytes).map_err(|_| WebError::Protocol)
}

fn transport_error(error: reqwest::Error) -> WebError {
    if error.is_timeout() {
        WebError::Timeout
    } else if neha_net::net::find_policy_error(&error).is_some() {
        WebError::Policy
    } else {
        let detail = error.url().map_or_else(
            || error.to_string(),
            |url| error.to_string().replace(url.as_str(), "<url>"),
        );
        WebError::Transport(crate::truncate_detail(&detail))
    }
}
