//! Run one search with the active DeepSeek Model. Never include the Chat
//! history or client tools, and never turn Model prose into trusted sources.

use eventsource_stream2::Eventsource;
use futures_util::StreamExt;
use neha::model::{WebActivityRecord, WebSource};
use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use serde_json::{Value, json};

use super::{
    NATIVE_BLOCKED_MIN_TTL, SearchBackend, WebError, WebSearchResult, WebSearchResultItem,
    contains_native_rejection_phrase, dedicated_search_result_item, finish_search,
    is_official_vendor_host, parse_native_url, successful_body, transport_error,
    validate_search_query,
};
use crate::{ModelClient, anthropic, openai_chat, openai_responses};

/// Also used for the pre-dispatch token reservation.
pub const MAX_AUX_OUTPUT_TOKENS: u32 = 2048;

/// Credentials and routing are pinned to the Run, not the Bot's current default.
pub struct DeepSeekAuxRequest<'a> {
    /// Stable Provider ID for refusal memory.
    pub provider: &'a str,
    /// The outbound policy of this Model's Provider.
    pub scope: ProviderScope,
    /// The configured protocol, including any Catalog override.
    pub protocol: ProviderProtocol,
    /// Provider base address, including any proxy path.
    pub base_url: &'a str,
    /// Model name as sent to the Provider.
    pub model: &'a str,
    /// The same key used for the conversation.
    pub api_key: &'a str,
    /// The only user content sent on this call.
    pub query: &'a str,
}

/// Search once, without retrying a rejected field as a normal Model request.
pub async fn deepseek_aux_search(
    client: &ModelClient,
    request: DeepSeekAuxRequest<'_>,
) -> Result<WebSearchResult, WebError> {
    let result = tokio::time::timeout(crate::AUX_SEARCH_TIMEOUT, search(client, &request))
        .await
        .unwrap_or(Err(WebError::Timeout));
    if let Err(WebError::Http {
        status: 400 | 422,
        detail,
        ..
    }) = &result
    {
        let lower = detail.to_ascii_lowercase();
        // Only Messages sends `thinking`. Remember an incompatible proxy rather
        // than replaying the query or dropping the search tool on a retry.
        let refused_field = lower.contains("web_search")
            || (request.protocol == ProviderProtocol::AnthropicMessages
                && lower.contains("thinking"));
        if refused_field && contains_native_rejection_phrase(&lower) {
            client.block_native_search(
                request.provider,
                request.base_url,
                request.model,
                NATIVE_BLOCKED_MIN_TTL,
            );
        }
    }
    finish_search(
        client,
        SearchBackend::DeepSeekNativeAux,
        request.base_url,
        request.api_key,
        result,
    )
}

async fn search(
    client: &ModelClient,
    request: &DeepSeekAuxRequest<'_>,
) -> Result<WebSearchResult, WebError> {
    let query = validate_search_query(request.query)?;
    let base = parse_native_url(request.base_url).ok_or(WebError::Policy)?;
    let endpoint = aux_endpoint(&base, request.protocol);
    let public_host = base
        .host_str()
        .filter(|_| is_official_vendor_host("deepseek", &base));
    let post = client
        .post_aux_search(&endpoint, request.scope, public_host)
        .await?;
    let post = match request.protocol {
        ProviderProtocol::AnthropicMessages => post
            .header("x-api-key", request.api_key)
            .header("anthropic-version", anthropic::ANTHROPIC_VERSION),
        _ => post.bearer_auth(request.api_key),
    };
    let response = post
        .json(&aux_body(request, query))
        .send()
        .await
        .map_err(transport_error)?;
    let sse = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"));
    let bytes = successful_body(response, request.api_key).await?;
    let mut reply = SearchReply {
        secrets: neha::redact::SecretSet::single(request.api_key),
        ..Default::default()
    };
    if sse {
        // Parse the already size-bounded body; never buffer an unbounded SSE event.
        let mut events = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes)]).eventsource();
        while let Some(event) = events.next().await {
            let event = event.map_err(|_| WebError::Protocol)?;
            let data = event.data.trim();
            if data == "[DONE]" {
                break;
            }
            if !data.is_empty() {
                reply.observe(request.protocol, data.as_bytes())?;
            }
        }
    } else {
        reply.observe(request.protocol, &bytes)?;
    }
    if reply.items.is_empty() {
        return Err(WebError::NoSearchResults(reply.usage));
    }
    let sources = reply
        .items
        .iter()
        .map(|item| WebSource::new(&item.title, &item.url, item.snippet.clone()))
        .collect();
    Ok(WebSearchResult {
        activity: WebActivityRecord::search(vec![query.to_owned()], sources),
        results: reply.items,
        billable_requests: 0,
        auxiliary_usage: Some(reply.usage),
    })
}

fn aux_endpoint(base: &reqwest::Url, protocol: ProviderProtocol) -> String {
    let path = match protocol {
        ProviderProtocol::ChatCompletions => "chat/completions",
        ProviderProtocol::OpenAiResponses => "responses",
        ProviderProtocol::AnthropicMessages => "messages",
    };
    format!("{}/{path}", base.as_str().trim_end_matches('/'))
}

fn aux_body(request: &DeepSeekAuxRequest<'_>, query: &str) -> Value {
    let prompt = format!("Perform a web search for the query: {query}");
    match request.protocol {
        ProviderProtocol::AnthropicMessages => json!({
            "model": request.model, "max_tokens": MAX_AUX_OUTPUT_TOKENS,
            "messages": [{"role":"user", "content":prompt}],
            "tools": [{"type":"web_search_20250305", "name":"web_search", "max_uses":3}],
            "thinking": {"type":"disabled"},
        }),
        // Budget for reasoning as well as output. Not all Chat-compatible
        // endpoints accept a vendor-specific switch to disable thinking.
        ProviderProtocol::ChatCompletions => json!({
            "model": request.model, "max_tokens": MAX_AUX_OUTPUT_TOKENS,
            "messages": [{"role":"user", "content":prompt}],
            "tools": [{"type":"deepseek_web_search"}],
            "stream": true, "stream_options": {"include_usage":true},
        }),
        ProviderProtocol::OpenAiResponses => json!({
            "model": request.model, "max_output_tokens": MAX_AUX_OUTPUT_TOKENS,
            "input":prompt, "tools":[{"type":"deepseek_web_search"}], "stream":true,
        }),
    }
}

#[derive(Default)]
struct SearchReply {
    items: Vec<WebSearchResultItem>,
    usage: Usage,
    secrets: neha::redact::SecretSet,
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

impl SearchReply {
    fn observe(&mut self, protocol: ProviderProtocol, bytes: &[u8]) -> Result<(), WebError> {
        let frame: Value = serde_json::from_slice(bytes).map_err(|_| WebError::Protocol)?;
        // A failed terminal frame may be the only one reporting billable usage.
        let usage = match protocol {
            ProviderProtocol::AnthropicMessages => anthropic::reported_usage(&frame),
            ProviderProtocol::ChatCompletions => openai_chat::reported_usage(&frame),
            ProviderProtocol::OpenAiResponses => openai_responses::reported_usage(&frame),
        };
        if let Some(usage) = usage {
            self.usage = usage;
        }
        if !frame["error"].is_null() || frame["type"] == "response.failed" {
            return Err(WebError::NoSearchResults(self.usage));
        }
        match protocol {
            ProviderProtocol::AnthropicMessages => self.anthropic_results(array(&frame["content"])),
            ProviderProtocol::ChatCompletions => {
                for choice in array(&frame["choices"]) {
                    for key in ["delta", "message"] {
                        self.server_calls(&choice[key]["server_tool_calls"]);
                    }
                }
            }
            ProviderProtocol::OpenAiResponses => {
                for output in [&frame, &frame["response"], &frame["item"], &frame["delta"]] {
                    self.server_call(output);
                    self.server_calls(&output["server_tool_calls"]);
                    self.server_calls(&output["output"]);
                    for item in array(&output["output"]) {
                        self.server_calls(&item["server_tool_calls"]);
                    }
                }
            }
        }
        Ok(())
    }

    fn anthropic_results(&mut self, blocks: &[Value]) {
        for block in blocks {
            if block["type"] == "web_search_tool_result" {
                for item in array(&block["content"]) {
                    if item["type"] == "web_search_result" {
                        self.source(item);
                    }
                }
            }
        }
        // Citations may precede results. They can supply an excerpt, never a URL.
        for block in blocks.iter().filter(|b| b["type"] == "text") {
            for citation in array(&block["citations"]) {
                if let Some(url) = citation["url"].as_str()
                    && let Some(item) = self
                        .items
                        .iter_mut()
                        .find(|item| item.snippet.is_none() && item.url == url)
                    && !self.secrets.contains_in_json(citation)
                    && let Some(cited) = dedicated_search_result_item(citation, "cited_text")
                {
                    item.snippet = cited.snippet;
                }
            }
        }
    }

    fn server_calls(&mut self, groups: &Value) {
        for group in array(groups) {
            for call in array(&group["calls"]).iter().chain([group]) {
                self.server_call(call);
            }
        }
    }

    fn server_call(&mut self, call: &Value) {
        if call["type"] != "deepseek_web_search" || call["status"] == "failed" {
            return;
        }
        for source in array(&call["sources"])
            .iter()
            .chain(array(&call["action"]["sources"]))
        {
            self.source(source);
        }
    }

    fn source(&mut self, value: &Value) {
        // Discard a reflected key before any clipping could expose a prefix.
        if self.items.len() < 10
            && !self.secrets.contains_in_json(value)
            && let Some(item) = dedicated_search_result_item(value, "snippet")
            && !self.items.iter().any(|other| other.url == item.url)
        {
            self.items.push(item);
        }
    }
}

#[cfg(test)]
mod tests;
