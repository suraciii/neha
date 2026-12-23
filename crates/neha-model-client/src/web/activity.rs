//! Provider-response extraction shared by the three protocol adapters.

use std::collections::BTreeSet;

use neha::model::{WebActivityRecord, WebSource};
use serde_json::Value;

/// Collects normalized web activity from streaming Provider events.
///
/// The same call can arrive as a progress event and again in the final output;
/// call ids and source URLs keep those duplicates from inflating the record.
#[derive(Debug, Default)]
pub struct WebActivityCollector {
    queries: Vec<String>,
    search_sources: Vec<WebSource>,
    search_urls: BTreeSet<String>,
    fetches: Vec<(String, Vec<WebSource>)>,
    fetch_urls: BTreeSet<String>,
    calls: BTreeSet<String>,
    saw_search: bool,
    saw_fetch: bool,
    result_search_count: u64,
}

impl WebActivityCollector {
    /// Observes one Provider event or final output item.
    pub fn observe(&mut self, value: &Value) {
        self.observe_inner(value, 0);
    }

    fn observe_inner(&mut self, value: &Value, depth: usize) {
        const MAX_DEPTH: usize = 16;
        if depth > MAX_DEPTH {
            return;
        }
        match value {
            Value::Array(values) => {
                for value in values {
                    self.observe_inner(value, depth + 1);
                }
            }
            Value::Object(object) => {
                let kind = object
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match kind {
                    "server_tool_use" => self.server_tool_use(object),
                    "web_search_call" => self.web_search_call(object),
                    "deepseek_web_search" => self.web_search_call(object),
                    "deepseek_read_url" => self.deepseek_read_url(object),
                    "web_search_tool_result" => {
                        self.saw_search = true;
                        if let Some(content) = object.get("content") {
                            self.sources(Some(content));
                        }
                    }
                    "web_fetch_tool_result" => {
                        self.saw_fetch = true;
                        if let Some(content) = object.get("content") {
                            self.fetched_content(content);
                        }
                    }
                    "url_citation" => {
                        if let Some(citation) = object.get("url_citation") {
                            if let Some(citation) = citation.as_object() {
                                self.citation(citation);
                            }
                        } else {
                            self.citation(object);
                        }
                    }
                    "web_search_result_location" => self.citation(object),
                    _ => {}
                }
                for key in ["search_results", "search_result"] {
                    if let Some(value) = object.get(key)
                        && matches!(value, Value::Array(_) | Value::Object(_))
                    {
                        self.saw_search = true;
                        self.sources(Some(value));
                    }
                }
                if let Some(value) = object.get("web_search")
                    && let Some(count) = self.glm_search_results(value)
                {
                    self.result_search_count = self.result_search_count.saturating_add(count);
                }
                if let Some(search_info) = object.get("search_info") {
                    self.search_info(search_info);
                }
                for key in [
                    "annotations",
                    "annotation",
                    "citations",
                    "references",
                    "search_results",
                    "sources",
                    "server_tool_calls",
                    "message",
                    "delta",
                    "content",
                    "response",
                    "output",
                    "item",
                    "web_search",
                    "choices",
                    "calls",
                    "action",
                    "search_info",
                ] {
                    if let Some(nested) = object.get(key) {
                        self.observe_inner(nested, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    fn search_info(&mut self, value: &Value) {
        let Some(object) = value.as_object() else {
            return;
        };
        for key in ["search_queries", "queries"] {
            if let Some(queries) = object.get(key) {
                self.search_queries(queries);
            }
        }
        if let Some(query) = object.get("query").and_then(Value::as_str) {
            self.query(query);
        }
    }

    fn search_queries(&mut self, value: &Value) {
        match value {
            Value::Array(values) => {
                for query in values.iter().filter_map(Value::as_str) {
                    self.query(query);
                }
            }
            Value::String(query) => self.query(query),
            _ => {}
        }
    }

    fn server_tool_use(&mut self, object: &serde_json::Map<String, Value>) {
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let input = object.get("input").or_else(|| object.get("action"));
        let action = input
            .and_then(|input| input.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_fetch = name.contains("read_url")
            || matches!(action, "open_page" | "read_link")
            || matches!(kind, "read_link");
        if is_fetch {
            self.saw_fetch = true;
            if let Some(url) = input
                .and_then(|input| input.get("url"))
                .and_then(Value::as_str)
            {
                self.fetch(url, None);
            }
            return;
        }
        self.saw_search = true;
        self.remember_call(object);
        if let Some(input) = input {
            if let Some(queries) = input.get("queries").and_then(Value::as_array) {
                for query in queries.iter().filter_map(Value::as_str) {
                    self.query(query);
                }
            } else if let Some(query) = input.get("query").and_then(Value::as_str) {
                self.query(query);
            }
            self.sources(input.get("sources"));
        }
    }

    fn web_search_call(&mut self, object: &serde_json::Map<String, Value>) {
        let action = object.get("action");
        let action_type = action
            .and_then(|action| action.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(action_type, "open_page" | "read_link") || kind == "read_link" {
            self.saw_fetch = true;
            let page = object.get("page");
            let url = page
                .and_then(|page| page.get("url"))
                .or_else(|| action.and_then(|action| action.get("url")))
                .and_then(Value::as_str);
            if let Some(url) = url {
                let title = page
                    .and_then(|page| page.get("title"))
                    .and_then(Value::as_str);
                self.fetch(url, title);
            }
            return;
        }
        self.saw_search = true;
        self.remember_call(object);
        if let Some(action) = action {
            if let Some(queries) = action.get("queries").and_then(Value::as_array) {
                for query in queries.iter().filter_map(Value::as_str) {
                    self.query(query);
                }
            } else if let Some(query) = action.get("query").and_then(Value::as_str) {
                self.query(query);
            }
            self.sources(action.get("sources"));
        }
        self.sources(object.get("sources"));
    }

    fn deepseek_read_url(&mut self, object: &serde_json::Map<String, Value>) {
        self.saw_fetch = true;
        let action = object.get("action");
        let page = object.get("page");
        let url = object
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| {
                action
                    .and_then(|action| action.get("url"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                page.and_then(|page| page.get("url"))
                    .and_then(Value::as_str)
            });
        if let Some(url) = url {
            let title = page
                .and_then(|page| page.get("title"))
                .and_then(Value::as_str);
            self.fetch(url, title);
        }
    }

    /// Recognizes Zhipu's top-level result array without treating an ordinary
    /// `web_search` object or a typed provider tool result as that shape.
    ///
    /// A streaming endpoint can repeat the same array. Count a batch only when
    /// it contributes at least one new valid source, so duplicates do not bill
    /// extra searches.
    fn glm_search_results(&mut self, value: &Value) -> Option<u64> {
        let values = value.as_array()?;
        if values.is_empty()
            || !values.iter().all(|value| {
                value
                    .as_object()
                    .is_some_and(|object| !object.contains_key("type"))
            })
            || !values.iter().any(|value| {
                value.as_object().is_some_and(|object| {
                    ["url", "href", "link"].iter().any(|key| {
                        object
                            .get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(is_http_url)
                    })
                })
            })
        {
            return None;
        }
        let new_source = values.iter().any(|value| {
            source_from_value(value).is_some_and(|source| !self.search_urls.contains(&source.url))
        });
        self.saw_search = true;
        self.sources(Some(value));
        Some(u64::from(new_source))
    }

    fn fetched_content(&mut self, content: &Value) {
        match content {
            Value::Array(values) => {
                for value in values {
                    self.fetched_content(value);
                }
            }
            Value::Object(object) => {
                let kind = object
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if matches!(kind, "web_fetch_result" | "web_fetch_tool_result_error") {
                    if let Some(url) = object.get("url").and_then(Value::as_str) {
                        let title = object
                            .get("content")
                            .and_then(|content| content.get("title"))
                            .and_then(Value::as_str);
                        self.fetch(url, title);
                    }
                } else if let Some(url) = object.get("url").and_then(Value::as_str) {
                    self.fetch(url, object.get("title").and_then(Value::as_str));
                }
                if let Some(content) = object.get("content") {
                    self.fetched_content(content);
                }
            }
            _ => {}
        }
    }

    fn sources(&mut self, value: Option<&Value>) {
        let Some(value) = value else {
            return;
        };
        match value {
            Value::Array(values) => {
                for value in values {
                    if let Some(source) = source_from_value(value) {
                        self.search_source(source);
                    }
                }
            }
            Value::Object(_) => {
                if let Some(source) = source_from_value(value) {
                    self.search_source(source);
                }
            }
            _ => {}
        }
    }

    fn citation(&mut self, object: &serde_json::Map<String, Value>) {
        if let Some(source) = source_from_map(object) {
            self.saw_search = true;
            self.search_source(source);
        }
    }

    fn search_source(&mut self, source: WebSource) {
        if self.search_urls.insert(source.url.clone()) {
            self.search_sources.push(source);
        }
    }

    fn fetch(&mut self, url: &str, title: Option<&str>) {
        if !is_http_url(url) || self.fetch_urls.contains(url) {
            return;
        }
        self.fetch_urls.insert(url.to_owned());
        self.fetches.push((
            url.to_owned(),
            vec![WebSource::new(title.unwrap_or(url), url, None)],
        ));
    }

    fn query(&mut self, query: &str) {
        if self.queries.len() < neha::model::MAX_WEB_ACTIVITY_QUERIES
            && !self.queries.iter().any(|known| known == query)
        {
            self.queries.push(query.to_owned());
        }
    }

    fn remember_call(&mut self, object: &serde_json::Map<String, Value>) {
        if let Some(id) = object.get("id").and_then(Value::as_str)
            && !id.is_empty()
        {
            self.calls.insert(id.to_owned());
        }
    }

    /// The number of distinct identified search calls observed.
    #[must_use]
    pub fn search_call_count(&self) -> u64 {
        u64::try_from(self.calls.len())
            .unwrap_or(u64::MAX)
            .max(self.result_search_count)
    }

    /// Finishes collection into the records the Run persists.
    #[must_use]
    pub fn into_records(self, web_search_requests: u64) -> Vec<WebActivityRecord> {
        let mut records = Vec::new();
        if self.saw_search || !self.search_sources.is_empty() || web_search_requests > 0 {
            records.push(WebActivityRecord::search(self.queries, self.search_sources));
        }
        if self.saw_fetch && self.fetches.is_empty() {
            records.push(WebActivityRecord {
                kind: neha::model::WebActivityKind::Fetch,
                queries: Vec::new(),
                url: None,
                sources: Vec::new(),
            });
        }
        records.extend(
            self.fetches
                .into_iter()
                .map(|(url, sources)| WebActivityRecord::fetch(url, sources)),
        );
        records
    }
}

/// Parses one Provider source/citation object into the domain's capped shape.
#[must_use]
pub fn source_from_value(value: &Value) -> Option<WebSource> {
    let object = value.as_object()?;
    source_from_map(object)
}

fn source_from_map(object: &serde_json::Map<String, Value>) -> Option<WebSource> {
    let url = ["url", "href", "link"]
        .iter()
        .find_map(|key| object.get(*key).and_then(Value::as_str))?;
    if !is_http_url(url) {
        return None;
    }
    let title = ["title", "name", "site_name"]
        .iter()
        .find_map(|key| object.get(*key).and_then(Value::as_str))
        .filter(|title| !title.is_empty())
        .unwrap_or(url);
    let snippet = ["snippet", "summary", "content", "description"]
        .iter()
        .find_map(|key| object.get(*key).and_then(Value::as_str))
        .filter(|snippet| !snippet.is_empty())
        .map(str::to_owned);
    Some(WebSource::new(title, url, snippet))
}

/// Counts distinct completed search calls in a final Responses output array.
#[must_use]
pub fn count_search_calls(items: &[Value]) -> u64 {
    let mut seen = BTreeSet::new();
    let mut anonymous = 0_u64;
    for item in items {
        if !matches!(
            item.get("type").and_then(Value::as_str),
            Some("web_search_call" | "deepseek_web_search")
        ) {
            continue;
        }
        if matches!(
            item.get("status").and_then(Value::as_str),
            Some("failed" | "in_progress")
        ) {
            continue;
        }
        let action = item.get("action");
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        let action_type = action
            .and_then(|action| action.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind == "read_link" || matches!(action_type, "open_page" | "read_link") {
            continue;
        }
        if let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            seen.insert(id.to_owned());
        } else {
            anonymous = anonymous.saturating_add(1);
        }
    }
    u64::try_from(seen.len())
        .unwrap_or(u64::MAX)
        .saturating_add(anonymous)
}

pub(super) fn is_http_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// Extracts a successful per-call search count from common Provider usage shapes.
#[must_use]
pub fn reported_search_requests(value: &Value) -> Option<u64> {
    for usage in [
        value.pointer("/usage"),
        value.pointer("/response/usage"),
        value.pointer("/message/usage"),
    ]
    .into_iter()
    .flatten()
    {
        for pointer in [
            "/server_tool_use/web_search_requests",
            "/server_tool_use/tool_search",
            "/web_search_requests",
            "/x_tools/search/count",
            "/x_tools/web_search/count",
            "/x_tools/search",
            "/plugins/search/count",
            "/plugins/search",
        ] {
            if let Some(count) = usage.pointer(pointer).and_then(search_request_count) {
                return Some(count);
            }
        }
    }
    for pointer in [
        "/server_tool_use/web_search_requests",
        "/server_tool_use/tool_search",
    ] {
        if let Some(count) = value.pointer(pointer).and_then(search_request_count) {
            return Some(count);
        }
    }
    None
}

/// Reads a Provider search count written either as a number or `{ "count": n }`.
#[must_use]
pub(super) fn search_request_count(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.get("count").and_then(Value::as_u64))
}

/// Reads Qwen/DashScope's native-search count from `x_tools` or `plugins`.
#[must_use]
pub(crate) fn native_search_request_count(value: &Value) -> Option<u64> {
    ["search", "web_search"]
        .into_iter()
        .filter_map(|key| value.get(key))
        .find_map(search_request_count)
}
