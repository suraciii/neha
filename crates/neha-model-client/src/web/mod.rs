//! Web-search capability, provider APIs, and the safe built-in page fetcher.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use neha::surface::ProviderProtocol;
use serde_json::Value;

use crate::ModelClient;

pub(crate) mod activity;
mod brave;
pub mod cooldown;
pub mod deepseek;
pub mod fetch;
mod searxng;
mod tavily;

pub use cooldown::is_cooling_down;

/// Backend selector for the unified standalone search call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchBackend {
    /// DeepSeek's independent Tools API.
    DeepSeek,
    /// Tavily's fixed official Search API.
    Tavily,
    /// Brave's fixed official Web Search API.
    Brave,
    /// A self-hosted or Operator-configured SearXNG instance.
    Searxng,
}

/// Runs one search on the named backend. `api_key` is ignored for SearXNG.
///
/// A successful Tavily, Brave, or SearXNG call counts one request even when it
/// returns no results. DeepSeek retains its non-empty-result billing behavior.
/// Cool down is recorded only for rate limits, server errors, timeouts, and
/// transport failures; callers decide whether to skip a cooling backend.
pub async fn search(
    client: &ModelClient,
    backend: SearchBackend,
    base_url: &str,
    api_key: &str,
    query: &str,
) -> Result<WebSearchResult, WebError> {
    let result = match backend {
        SearchBackend::DeepSeek => deepseek::search(client, base_url, api_key, query).await,
        SearchBackend::Tavily => tavily::search(client, api_key, query).await,
        SearchBackend::Brave => brave::search(client, api_key, query).await,
        SearchBackend::Searxng => searxng::search(client, base_url, query).await,
    };
    match result {
        Ok(result) => {
            cooldown::clear(backend, base_url);
            Ok(result)
        }
        Err(mut error) => {
            scrub_search_error(&mut error, api_key);
            if error.is_cooldown_worthy() {
                cooldown::record_failure(backend, base_url, &error);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests;

/// How a Provider exposes native web search to a conversational Model call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeSearchStrategy {
    /// Native entries ride beside client function tools in `tools`.
    ServerTools,
    /// A Provider-specific top-level boolean enables search.
    TopLevel,
    /// Search is a separate API, never a recursive tool in the Model loop.
    SeparateApi,
    /// This Provider/protocol/host combination has no known native search.
    Unsupported,
}

/// Whether native search adds a per-request charge beyond Model tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeSearchCost {
    /// Native searches are included in token billing.
    Free,
    /// Each successful native search has a per-request charge.
    Paid,
}

/// The native web capability of one Provider, protocol, host, and Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSearchCapability {
    /// Whether the Model can search the web natively.
    pub supports_search: bool,
    /// Whether the Model can read a URL natively.
    pub supports_fetch: bool,
    /// The per-search cost class used by Automatic routing.
    pub per_call_cost: NativeSearchCost,
    /// The request shape or separate API the Provider uses.
    pub strategy: NativeSearchStrategy,
}

impl Default for NativeSearchCapability {
    fn default() -> Self {
        Self {
            supports_search: false,
            supports_fetch: false,
            per_call_cost: NativeSearchCost::Free,
            strategy: NativeSearchStrategy::Unsupported,
        }
    }
}

/// Returns the native web capability for an official direct Provider host.
///
/// A custom proxy is deliberately unsupported: sending a vendor's private
/// fields to an unknown relay can leak them or break an otherwise compatible
/// gateway. `metadata_vendor` is the fallback when the connection did not name
/// a vendor explicitly.
#[must_use]
pub fn native_search_capability(
    protocol: ProviderProtocol,
    vendor: Option<&str>,
    metadata_vendor: Option<&str>,
    base_url: &str,
    model: &str,
) -> NativeSearchCapability {
    let vendor = vendor
        .map(str::trim)
        .filter(|vendor| !vendor.is_empty())
        .or_else(|| {
            metadata_vendor
                .map(str::trim)
                .filter(|vendor| !vendor.is_empty())
        })
        .unwrap_or_default()
        .to_ascii_lowercase();
    let model = model.trim().to_ascii_lowercase();
    if model.is_empty() || is_non_chat_model(&model) {
        return NativeSearchCapability::default();
    }
    let url = reqwest::Url::parse(base_url).ok();
    let Some(url) = url.filter(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443)
            && url.query().is_none()
            && url.fragment().is_none()
    }) else {
        return NativeSearchCapability::default();
    };
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let direct = |expected: &[&str]| expected.contains(&host.as_str());
    let capability = |supports_fetch, cost, strategy| NativeSearchCapability {
        supports_search: true,
        supports_fetch,
        per_call_cost: cost,
        strategy,
    };
    match vendor.as_str() {
        "deepseek" if direct(&["api.deepseek.com"]) => {
            if matches!(
                protocol,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
            ) {
                capability(
                    true,
                    NativeSearchCost::Free,
                    NativeSearchStrategy::ServerTools,
                )
            } else {
                NativeSearchCapability::default()
            }
        }
        "openai" if direct(&["api.openai.com"]) => {
            if protocol == ProviderProtocol::OpenAiResponses {
                capability(
                    false,
                    NativeSearchCost::Paid,
                    NativeSearchStrategy::ServerTools,
                )
            } else {
                NativeSearchCapability::default()
            }
        }
        "anthropic" if direct(&["api.anthropic.com"]) => {
            if protocol == ProviderProtocol::AnthropicMessages {
                // The Fetch beta's header/version contract is not ratified for
                // this build yet; callers keep the built-in `web_fetch` tool.
                capability(
                    false,
                    NativeSearchCost::Paid,
                    NativeSearchStrategy::ServerTools,
                )
            } else {
                NativeSearchCapability::default()
            }
        }
        "alibaba" | "alibaba-cn"
            if direct(&["dashscope.aliyuncs.com", "dashscope-intl.aliyuncs.com"])
                && protocol == ProviderProtocol::ChatCompletions
                && model.contains("qwen") =>
        {
            capability(
                false,
                NativeSearchCost::Paid,
                NativeSearchStrategy::TopLevel,
            )
        }
        "zhipuai" | "zai"
            if direct(&["open.bigmodel.cn", "api.z.ai"])
                && protocol == ProviderProtocol::ChatCompletions
                && model.contains("glm") =>
        {
            capability(
                false,
                NativeSearchCost::Paid,
                NativeSearchStrategy::ServerTools,
            )
        }
        "moonshotai" | "moonshotai-cn"
            if direct(&["api.moonshot.cn", "api.moonshot.ai"])
                && protocol == ProviderProtocol::ChatCompletions
                && (model.contains("kimi") || model.contains("moonshot")) =>
        {
            capability(
                false,
                NativeSearchCost::Paid,
                NativeSearchStrategy::SeparateApi,
            )
        }
        _ => NativeSearchCapability::default(),
    }
}

fn is_non_chat_model(model: &str) -> bool {
    [
        "embed",
        "rerank",
        "whisper",
        "transcri",
        "tts",
        "realtime",
        "audio",
        "ocr",
        "moderation",
        "dall-e",
        "sora",
        "gpt-image",
    ]
    .iter()
    .any(|marker| model.contains(marker))
}

/// The shortest process-local memory of a Provider refusing native fields.
pub const NATIVE_BLOCKED_MIN_TTL: Duration = Duration::from_secs(30 * 60);
/// The longest process-local memory of a Provider refusing native fields.
pub const NATIVE_BLOCKED_MAX_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// The maximum number of remembered Provider/Model refusals.
pub const NATIVE_BLOCKED_CAPACITY: usize = 1_024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct NativeBlockedKey {
    provider: String,
    base_url: String,
    model: String,
}

#[derive(Debug)]
struct NativeBlockedEntry {
    expires_at: Instant,
    last_used: Instant,
}

fn native_blocked_cache() -> &'static Mutex<HashMap<NativeBlockedKey, NativeBlockedEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<NativeBlockedKey, NativeBlockedEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn native_blocked_key(provider_id: &str, base_url: &str, model: &str) -> NativeBlockedKey {
    NativeBlockedKey {
        provider: provider_id.to_owned(),
        base_url: base_url.trim_end_matches('/').to_owned(),
        model: model.to_owned(),
    }
}

/// Returns whether this Provider/Model recently refused native web fields.
///
/// The key is the stable `(provider_id, base_url, model)` tuple. Expired
/// entries are removed on lookup; the cache is process-local and bounded.
#[must_use]
pub fn native_search_is_blocked(provider_id: &str, base_url: &str, model: &str) -> bool {
    let key = native_blocked_key(provider_id, base_url, model);
    let mut cache = native_blocked_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    cache.retain(|_, entry| entry.expires_at > now);
    let Some(entry) = cache.get_mut(&key) else {
        return false;
    };
    entry.last_used = now;
    true
}

/// Remembers a native-field refusal for `ttl`, clamped to 30 minutes–24 hours.
pub fn block_native_search(provider_id: &str, base_url: &str, model: &str, ttl: Duration) {
    let key = native_blocked_key(provider_id, base_url, model);
    let ttl = ttl.clamp(NATIVE_BLOCKED_MIN_TTL, NATIVE_BLOCKED_MAX_TTL);
    let mut cache = native_blocked_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    cache.retain(|_, entry| entry.expires_at > now);
    if cache.len() >= NATIVE_BLOCKED_CAPACITY
        && !cache.contains_key(&key)
        && let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
    {
        cache.remove(&oldest);
    }
    cache.insert(
        key,
        NativeBlockedEntry {
            expires_at: now + ttl,
            last_used: now,
        },
    );
}

/// Clears one remembered refusal, for an explicit Provider re-test or recovery.
pub fn clear_native_search_block(provider_id: &str, base_url: &str, model: &str) {
    let key = native_blocked_key(provider_id, base_url, model);
    native_blocked_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&key);
}

pub(super) fn capability_for(request: &super::ChatRequest<'_>) -> NativeSearchCapability {
    native_search_capability(
        request.protocol,
        request.vendor,
        None,
        request.base_url,
        request.model,
    )
}

pub(super) fn native_fields_enabled(request: &super::ChatRequest<'_>) -> bool {
    let Some(spec) = request.native_web_search else {
        return false;
    };
    let capability = capability_for(request);
    !request.disable_tools
        && (spec.enable_search || spec.enable_fetch)
        && !native_search_is_blocked(request.provider, request.base_url, request.model)
        && ((spec.enable_search && capability.supports_search)
            || (spec.enable_fetch && capability.supports_fetch))
        && !matches!(
            capability.strategy,
            NativeSearchStrategy::SeparateApi | NativeSearchStrategy::Unsupported
        )
}

pub(super) fn native_tools(request: &super::ChatRequest<'_>) -> Vec<Value> {
    if !native_fields_enabled(request) {
        return Vec::new();
    }
    let Some(spec) = request.native_web_search else {
        return Vec::new();
    };
    let capability = capability_for(request);
    let max_uses = if spec.max_uses == 0 { 6 } else { spec.max_uses };
    let mut tools = Vec::new();
    match capability.strategy {
        NativeSearchStrategy::ServerTools => {
            if capability.supports_search && spec.enable_search {
                match request
                    .vendor
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "deepseek" => tools.push(serde_json::json!({"type": "deepseek_web_search"})),
                    "openai" => tools.push(serde_json::json!({"type": "web_search"})),
                    "anthropic" => tools.push(serde_json::json!({
                        "type": "web_search_20250305",
                        "name": "web_search",
                        "max_uses": max_uses,
                    })),
                    "zhipuai" | "zai" => tools.push(serde_json::json!({
                        "type": "web_search",
                        "web_search": {"enable": true, "search_result": true},
                    })),
                    _ => {}
                }
            }
            if capability.supports_fetch && spec.enable_fetch {
                tools.push(serde_json::json!({"type": "deepseek_read_url"}));
            }
        }
        NativeSearchStrategy::TopLevel
        | NativeSearchStrategy::SeparateApi
        | NativeSearchStrategy::Unsupported => {}
    }
    tools
}

pub(super) fn native_top_level_enabled(request: &super::ChatRequest<'_>) -> bool {
    native_fields_enabled(request)
        && capability_for(request).strategy == NativeSearchStrategy::TopLevel
        && request
            .native_web_search
            .is_some_and(|spec| spec.enable_search)
}

/// The Responses API's top-level cap shared by all built-in tools.
pub(super) fn native_max_tool_calls(request: &super::ChatRequest<'_>) -> Option<u32> {
    let spec = request.native_web_search?;
    if !native_fields_enabled(request)
        || !spec.enable_search
        || !request
            .vendor
            .is_some_and(|vendor| vendor.eq_ignore_ascii_case("openai"))
    {
        return None;
    }
    Some(if spec.max_uses == 0 { 6 } else { spec.max_uses })
}

/// Whether a 400/422 response rejects the native fields this request sent.
pub(super) fn rejects_native_fields(
    error: &super::ModelError,
    request: &super::ChatRequest<'_>,
) -> bool {
    if !native_fields_enabled(request)
        || !super::refuses_parameter(error.http_status().unwrap_or(0))
    {
        return false;
    }
    let super::ModelError::Request { body, .. } = error else {
        return false;
    };
    let lower = body.to_ascii_lowercase();
    let strategy = capability_for(request).strategy;
    let markers: Vec<String> = match strategy {
        NativeSearchStrategy::TopLevel => {
            if native_top_level_enabled(request) {
                vec!["enable_search".to_owned()]
            } else {
                Vec::new()
            }
        }
        NativeSearchStrategy::ServerTools => {
            // Match only the native tool values this request actually sent
            // (`deepseek_web_search`, `web_search`, ...), not the generic
            // `tools` path: a malformed MCP/function tool schema also reports
            // `tools.0... expected ...` and must not block native search.
            let mut markers: Vec<String> = native_tools(request)
                .iter()
                .flat_map(|tool| {
                    ["type", "name"]
                        .into_iter()
                        .filter_map(|key| tool.get(key).and_then(Value::as_str))
                })
                .filter(|value| !matches!(*value, "function" | "custom" | "tool"))
                .map(str::to_owned)
                .collect();
            if native_max_tool_calls(request).is_some() {
                markers.push("max_tool_calls".to_owned());
            }
            markers
        }
        NativeSearchStrategy::SeparateApi | NativeSearchStrategy::Unsupported => Vec::new(),
    };
    if !markers.iter().any(|marker| lower.contains(marker)) {
        return false;
    }
    super::rejects_parameter(&lower)
        || [
            "cannot be used together",
            "can only be declared once",
            "other tools cannot",
            "only 'auto' is supported",
            "not a valid tool",
            "invalid tool",
            "not valid",
            "is invalid",
            "cannot be used",
            "can't be used",
            "not allowed",
            "unknown variant",
            "expected",
            "invalid_value",
            "input should be",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
}

pub(super) fn remember_native_refusal(request: &super::ChatRequest<'_>) {
    block_native_search(
        request.provider,
        request.base_url,
        request.model,
        NATIVE_BLOCKED_MIN_TTL,
    );
}

/// Why a built-in web operation failed.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    /// The URL is malformed or uses a forbidden scheme/credential form.
    #[error("invalid web URL: {0}")]
    InvalidUrl(String),
    /// The destination is forbidden by the deployment's Fetch policy.
    #[error("the web destination is blocked by the deployment's outbound policy")]
    Policy,
    /// A tainted Run would cross an ungrounded host by following a redirect.
    #[error("redirect to {url} requires a new web_fetch approval")]
    RedirectApprovalRequired {
        /// The unapproved redirect target.
        url: String,
    },
    /// The redirect chain exceeded five hops.
    #[error("the web URL redirected more than 5 times")]
    TooManyRedirects,
    /// The response body exceeded the 5 MiB limit.
    #[error("the web response is larger than 5 MiB")]
    BodyTooLarge,
    /// The response is binary or PDF rather than readable text.
    #[error("web_fetch cannot read binary or PDF content; use the Computer browser tool instead")]
    UnsupportedContent,
    /// The complete operation exceeded 15 seconds.
    #[error("the web request timed out after 15 seconds")]
    Timeout,
    /// The HTTP request failed.
    #[error("the web request failed: {0}")]
    Transport(String),
    /// The Provider answered with a non-success status.
    #[error("the web Provider answered HTTP {status}: {detail}")]
    Http {
        /// The HTTP status code.
        status: u16,
        /// A short Provider-supplied detail.
        detail: String,
        /// The Provider's requested delay, clamped to the cool down cap.
        retry_after: Option<Duration>,
    },
    /// The Provider response did not fit the expected API.
    #[error("the web Provider returned an invalid response")]
    Protocol,
    /// The operation completed without usable content.
    #[error("the web Provider returned no usable content")]
    Empty,
}

impl From<super::ModelError> for WebError {
    fn from(error: super::ModelError) -> Self {
        match &error {
            super::ModelError::Transport { kind, .. } => match kind {
                super::TransportKind::Policy => Self::Policy,
                super::TransportKind::Timeout => Self::Timeout,
                _ => Self::Transport(super::truncate_detail(&error.to_string())),
            },
            _ => Self::Transport(super::truncate_detail(&error.to_string())),
        }
    }
}

impl WebError {
    /// Whether this failure should pause standalone Search for this backend.
    ///
    /// Policy refusals and request/protocol errors are not transient outages.
    #[must_use]
    pub fn is_cooldown_worthy(&self) -> bool {
        match self {
            Self::Timeout | Self::Transport(_) => true,
            Self::Http { status, .. } => *status == 429 || (500..=599).contains(status),
            _ => false,
        }
    }
}

/// A successful client-side search and its normalized activity record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSearchResult {
    /// The activity to persist for taint and source display.
    pub activity: neha::model::WebActivityRecord,
    /// Successful billable API requests. Dedicated backends count an empty
    /// result; DeepSeek retains its non-empty-result behavior.
    pub billable_requests: u64,
    /// Model-facing results, including long summaries when the Provider gave one.
    pub results: Vec<WebSearchResultItem>,
}

/// One model-facing search result, keeping the long summary beside the UI
/// snippet instead of collapsing both into the activity record's short excerpt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSearchResultItem {
    /// The result title.
    pub title: String,
    /// The absolute source URL.
    pub url: String,
    /// The Provider's short display excerpt, when present.
    pub snippet: Option<String>,
    /// The Provider's longer model-oriented summary, when present.
    pub summary: Option<String>,
}

/// A successful page read and its normalized activity record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFetchPage {
    /// The final URL after validated redirects.
    pub final_url: String,
    /// The page title, when one could be extracted.
    pub title: String,
    /// The requested Markdown page slice.
    pub content: String,
    /// Zero-based character offset of this slice.
    pub offset: usize,
    /// Total Markdown characters in the complete page.
    pub total_chars: usize,
    /// The next offset, or `None` at the end.
    pub next_offset: Option<usize>,
    /// The activity to persist for taint and source display.
    pub activity: neha::model::WebActivityRecord,
    /// Successful billable Provider API requests; built-in Fetch is always `0`.
    pub billable_requests: u64,
}

pub(super) fn validate_search_query(query: &str) -> Result<&str, WebError> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 10_000 {
        return Err(WebError::InvalidUrl(
            "the search query must contain 1 to 10000 characters".to_owned(),
        ));
    }
    Ok(query)
}

pub(super) fn dedicated_search_result(
    query: &str,
    values: &[Value],
    content_key: &str,
) -> WebSearchResult {
    let results = values
        .iter()
        .filter_map(|value| dedicated_search_result_item(value, content_key))
        .take(neha::model::MAX_WEB_ACTIVITY_SOURCES)
        .collect::<Vec<_>>();
    let sources = results
        .iter()
        .map(|item| neha::model::WebSource::new(&item.title, &item.url, item.snippet.clone()))
        .collect();
    WebSearchResult {
        activity: neha::model::WebActivityRecord::search(vec![query.to_owned()], sources),
        billable_requests: 1,
        results,
    }
}

fn dedicated_search_result_item(value: &Value, content_key: &str) -> Option<WebSearchResultItem> {
    let source = activity::source_from_value(value)?;
    Some(WebSearchResultItem {
        title: source.title,
        url: source.url,
        snippet: value
            .get(content_key)
            .and_then(Value::as_str)
            .filter(|snippet| !snippet.is_empty())
            .map(|snippet| snippet.chars().take(1_000).collect()),
        summary: None,
    })
}

pub(super) async fn successful_json(
    response: reqwest::Response,
    api_key: &str,
) -> Result<Value, WebError> {
    let status = response.status();
    if !status.is_success() {
        let retry_after = if status.as_u16() == 429 || status.is_server_error() {
            cooldown::retry_after(response.headers())
        } else {
            None
        };
        let bytes = fetch::read_body_limit(response).await?;
        let body = String::from_utf8_lossy(&bytes).into_owned();
        return Err(http_error(status, &body, api_key, retry_after));
    }
    let bytes = fetch::read_body_limit(response).await?;
    serde_json::from_slice(&bytes).map_err(|_| WebError::Protocol)
}

pub(super) fn http_error(
    status: reqwest::StatusCode,
    body: &str,
    api_key: &str,
    retry_after: Option<Duration>,
) -> WebError {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .map(|value| crate::provider_error(&value, "").trim().to_owned())
        .filter(|detail: &String| !detail.is_empty())
        .unwrap_or_else(|| crate::truncate_detail(body));
    let secrets = neha::redact::SecretSet::single(api_key);
    let detail = secrets.scrub_text(&detail);
    WebError::Http {
        status: status.as_u16(),
        detail: crate::truncate_detail(&if secrets.contains_unredacted_in_text(&detail) {
            "[redacted]".to_owned()
        } else {
            detail
        }),
        retry_after,
    }
}

pub(super) fn transport_error(error: reqwest::Error) -> WebError {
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

fn scrub_search_error(error: &mut WebError, api_key: &str) {
    if api_key.is_empty() {
        return;
    }
    let secrets = neha::redact::SecretSet::single(api_key);
    let scrub = |detail: &mut String| {
        *detail = secrets.scrub_text(detail);
        if secrets.contains_unredacted_in_text(detail) {
            *detail = "[redacted]".to_owned();
        }
    };
    match error {
        WebError::InvalidUrl(detail) | WebError::Transport(detail) => scrub(detail),
        WebError::Http { detail, .. } => scrub(detail),
        WebError::RedirectApprovalRequired { url } => scrub(url),
        _ => {}
    }
}
