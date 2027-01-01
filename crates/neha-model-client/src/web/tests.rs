use std::time::Duration;

use neha::model::{NativeWebSearchSpec, WebActivityKind};
use neha::surface::ProviderProtocol;
use serde_json::json;

use super::activity::{WebActivityCollector, count_search_calls, reported_search_requests};
use super::*;
use crate::{ChatRequest, ModelError, tests::request};

fn native_request(
    vendor: &'static str,
    base_url: &str,
    protocol: ProviderProtocol,
    model: &'static str,
) -> ChatRequest<'static> {
    let mut request = request(base_url, "sk-test");
    request.vendor = Some(vendor);
    request.protocol = protocol;
    request.model = model;
    request.provider = vendor;
    request.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: true,
        max_uses: 6,
    });
    request
}

#[tokio::test]
async fn deepseek_only_sends_client_tools_in_the_conversation_even_with_a_native_spec() {
    use crate::test_support::{
        ScriptedModelServer, anthropic_text_sse, chat_completions_text_sse, responses_text_sse,
    };
    let client = ModelClient::fast_retry().unwrap();
    for (protocol, reply) in [
        (
            ProviderProtocol::ChatCompletions,
            chat_completions_text_sse("ok"),
        ),
        (ProviderProtocol::OpenAiResponses, responses_text_sse("ok")),
        (
            ProviderProtocol::AnthropicMessages,
            anthropic_text_sse("ok"),
        ),
    ] {
        let server = ScriptedModelServer::start_sse(vec![reply]).await;
        let _guard = allow_loopback_native_for_test(server.base_url());
        let mut request = native_request("deepseek", server.base_url(), protocol, "deepseek-flash");
        request.tools = ["shell", "load_tools", "web_search", "web_fetch"]
            .map(|name| crate::ChatTool {
                name: name.to_owned(),
                description: name.to_owned(),
                parameters: json!({"type":"object"}),
            })
            .into();
        client.chat(request).await.unwrap();
        let bodies = server.bodies();
        assert_eq!(bodies.len(), 1);
        let tools = bodies[0]["tools"].as_array().unwrap();
        let names = tools
            .iter()
            .map(|tool| tool.get("function").unwrap_or(tool)["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                Some("shell"),
                Some("load_tools"),
                Some("web_search"),
                Some("web_fetch")
            ]
        );
        assert!(
            tools
                .iter()
                .all(|tool| tool["type"].is_null() || tool["type"] == "function")
        );
    }
}

#[test]
fn native_capability_matrix_supports_official_and_custom_https_hosts() {
    let cases = [
        (
            "deepseek",
            "https://api.deepseek.com/v1",
            "deepseek-flash",
            ProviderProtocol::ChatCompletions,
            true,
            false,
            false,
            NativeSearchCost::Free,
            NativeSearchStrategy::SeparateApi,
        ),
        (
            "deepseek",
            "https://api.deepseek.com/v1",
            "deepseek-flash",
            ProviderProtocol::OpenAiResponses,
            true,
            false,
            false,
            NativeSearchCost::Free,
            NativeSearchStrategy::SeparateApi,
        ),
        (
            "deepseek",
            "https://api.deepseek.com/anthropic/v1",
            "deepseek-flash",
            ProviderProtocol::AnthropicMessages,
            true,
            false,
            false,
            NativeSearchCost::Free,
            NativeSearchStrategy::SeparateApi,
        ),
        (
            "openai",
            "https://api.openai.com/v1",
            "gpt-5",
            ProviderProtocol::OpenAiResponses,
            true,
            false,
            false,
            NativeSearchCost::Paid,
            NativeSearchStrategy::ServerTools,
        ),
        (
            "anthropic",
            "https://api.anthropic.com/v1",
            "claude-sonnet-4",
            ProviderProtocol::AnthropicMessages,
            true,
            false,
            false,
            NativeSearchCost::Paid,
            NativeSearchStrategy::ServerTools,
        ),
        (
            "alibaba-cn",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "qwen3-max",
            ProviderProtocol::ChatCompletions,
            true,
            false,
            false,
            NativeSearchCost::Paid,
            NativeSearchStrategy::TopLevel,
        ),
        (
            "zai",
            "https://open.bigmodel.cn/api/paas/v4",
            "glm-4.7",
            ProviderProtocol::ChatCompletions,
            true,
            false,
            false,
            NativeSearchCost::Paid,
            NativeSearchStrategy::ServerTools,
        ),
    ];
    for (vendor, base, model, protocol, search, official_fetch, proxy_fetch, cost, strategy) in
        cases
    {
        let capability = native_search_capability(protocol, Some(vendor), None, base, model);
        assert_eq!(capability.supports_search, search, "{vendor}");
        assert_eq!(capability.supports_fetch, official_fetch, "{vendor}");
        assert_eq!(capability.per_call_cost, cost, "{vendor}");
        assert_eq!(capability.strategy, strategy, "{vendor}");

        let proxied = native_search_capability(
            protocol,
            Some(vendor),
            None,
            "https://llm.us.surac.cloud:8443/v1",
            model,
        );
        assert_eq!(proxied.supports_search, search, "{vendor} proxy");
        assert_eq!(proxied.supports_fetch, proxy_fetch, "{vendor} proxy");
        assert_eq!(proxied.per_call_cost, cost, "{vendor} proxy");
        assert_eq!(proxied.strategy, strategy, "{vendor} proxy");
    }

    assert_eq!(
        native_search_capability(
            ProviderProtocol::ChatCompletions,
            Some("moonshotai"),
            None,
            "https://llm.us.surac.cloud:8443/v1",
            "kimi-k2",
        ),
        NativeSearchCapability::default(),
        "Kimi's separate search API stays restricted to official hosts"
    );

    // Both official and custom HTTPS proxies honor `metadata_vendor` fallback.
    for base in ["https://api.openai.com/v1", "https://llm.us.surac.cloud"] {
        assert!(
            native_search_capability(
                ProviderProtocol::OpenAiResponses,
                None,
                Some("openai"),
                base,
                "gpt-6.2-sol",
            )
            .supports_search,
            "{base}"
        );
    }

    // Plain HTTP, embedded credentials, query/fragment, and anonymous custom
    // endpoints remain unsupported.
    for invalid in [
        "http://api.openai.com/v1",
        "http://proxy.example/v1",
        "http://127.0.0.1:8080/v1",
        "https://user:pass@llm.us.surac.cloud/v1",
        "https://llm.us.surac.cloud/v1?foo=bar",
        "https://llm.us.surac.cloud/v1#frag",
    ] {
        assert_eq!(
            native_search_capability(
                ProviderProtocol::OpenAiResponses,
                Some("openai"),
                None,
                invalid,
                "gpt-5",
            ),
            NativeSearchCapability::default(),
            "{invalid}"
        );
    }
    assert_eq!(
        native_search_capability(
            ProviderProtocol::OpenAiResponses,
            None,
            None,
            "https://llm.us.surac.cloud/v1",
            "gpt-6.2-sol",
        ),
        NativeSearchCapability::default(),
        "an anonymous endpoint without vendor or metadata_vendor gets no vendor search"
    );
    let kimi = native_request(
        "moonshotai",
        "https://api.moonshot.cn/v1",
        ProviderProtocol::ChatCompletions,
        "kimi-k2",
    );
    assert_eq!(
        capability_for(&kimi).strategy,
        NativeSearchStrategy::SeparateApi
    );
    assert!(
        native_tools(&kimi).is_empty(),
        "Kimi never gets a recursive $web_search tool"
    );
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    assert!(!native_fields_enabled(&client, &kimi));
}

#[test]
fn max_tool_calls_refusal_is_isolated_from_native_search_refusal() {
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let request = native_request(
        "openai",
        "https://llm.us.surac.cloud/v1",
        ProviderProtocol::OpenAiResponses,
        "gpt-6.2-sol",
    );
    assert!(!is_official_host(&request));
    assert!(native_fields_enabled(&client, &request));
    assert_eq!(native_max_tool_calls(&request), Some(6));

    let max_calls_error = ModelError::Request {
        status: 400,
        detail: "Unknown parameter: max_tool_calls".to_owned(),
        body: json!({
            "error": {
                "message": "Unknown parameter: 'max_tool_calls'",
                "param": "max_tool_calls",
                "code": "unknown_parameter"
            }
        })
        .to_string(),
    };
    assert!(rejects_max_tool_calls(&max_calls_error, &request));
    assert!(
        !rejects_native_fields(&max_calls_error, &request),
        "rejecting max_tool_calls must not disable web_search itself"
    );

    let search_error = ModelError::Request {
        status: 400,
        detail: "Tool type web_search is not supported".to_owned(),
        body: json!({
            "error": {
                "message": "Tool type 'web_search' is not supported",
                "code": "invalid_request_error"
            }
        })
        .to_string(),
    };
    assert!(!rejects_max_tool_calls(&search_error, &request));
    assert!(rejects_native_fields(&search_error, &request));
}

#[test]
fn a_concurrent_native_refusal_never_skips_another_requests_400_fallback() {
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let request = native_request(
        "openai",
        "https://llm.us.surac.cloud/v1",
        ProviderProtocol::OpenAiResponses,
        "gpt-6.2-sol",
    );
    let max_calls_error = ModelError::Request {
        status: 400,
        detail: "Unknown parameter: max_tool_calls".to_owned(),
        body: json!({
            "error": {
                "message": "Unknown parameter: 'max_tool_calls'",
                "param": "max_tool_calls",
                "code": "unknown_parameter"
            }
        })
        .to_string(),
    };
    let search_error = ModelError::Request {
        status: 422,
        detail: "Tool type web_search is not supported".to_owned(),
        body: json!({
            "error": {
                "message": "Tool type 'web_search' is not supported",
                "code": "invalid_request_error"
            }
        })
        .to_string(),
    };

    // Request 1 already wrote the shared native-refusal cache while request 2
    // is in flight; request 2 still sent the native fields and must degrade.
    remember_native_refusal(&client, &request);
    assert!(client.native_search_is_blocked(
        "openai",
        "https://llm.us.surac.cloud/v1",
        "gpt-6.2-sol"
    ));
    assert!(rejects_max_tool_calls(&max_calls_error, &request));
    assert!(!rejects_native_fields(&max_calls_error, &request));
    assert!(!rejects_max_tool_calls(&search_error, &request));
    assert!(rejects_native_fields(&search_error, &request));
}

#[test]
fn native_fields_are_never_offered_when_tools_are_disabled() {
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    for (vendor, base, protocol, model) in [
        (
            "openai",
            "https://api.openai.com/v1",
            ProviderProtocol::OpenAiResponses,
            "gpt-5",
        ),
        (
            "anthropic",
            "https://api.anthropic.com/v1",
            ProviderProtocol::AnthropicMessages,
            "claude-sonnet-4",
        ),
        (
            "alibaba-cn",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ProviderProtocol::ChatCompletions,
            "qwen3-max",
        ),
        (
            "zhipuai",
            "https://open.bigmodel.cn/api/paas/v4",
            ProviderProtocol::ChatCompletions,
            "glm-4.7",
        ),
    ] {
        let mut request = native_request(vendor, base, protocol, model);
        request.disable_tools = true;
        assert!(!native_fields_enabled(&client, &request), "{vendor}");
        assert!(native_tools(&request).is_empty(), "{vendor}");
        assert!(!native_top_level_enabled(&request), "{vendor}");
    }
}

#[test]
fn a_native_refusal_is_remembered_per_provider_base_and_model() {
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let request = native_request(
        "zhipuai",
        "https://open.bigmodel.cn/api/paas/v4",
        ProviderProtocol::ChatCompletions,
        "glm-4.7",
    );
    let error = ModelError::Request {
        status: 400,
        detail: "other tools cannot be used together with web_search".to_owned(),
        body: json!({
            "error": {
                "code": "invalid_request_error",
                "message": "other tools cannot be used together with web_search"
            }
        })
        .to_string(),
    };
    assert!(rejects_native_fields(&error, &request));
    assert!(!rejects_native_fields(&error, &{
        let mut unrelated = native_request(
            "zhipuai",
            "https://open.bigmodel.cn/api/paas/v4",
            ProviderProtocol::ChatCompletions,
            "glm-4.7",
        );
        unrelated.native_web_search = None;
        unrelated
    }));

    remember_native_refusal(&client, &request);
    assert!(client.native_search_is_blocked(
        "zhipuai",
        "https://open.bigmodel.cn/api/paas/v4/",
        "glm-4.7"
    ));
    assert!(!native_fields_enabled(&client, &request));
    assert!(!client.native_search_is_blocked(
        "zhipuai",
        "https://open.bigmodel.cn/api/paas/v4",
        "glm-4"
    ));
    assert!(!client.native_search_is_blocked(
        "another-provider",
        "https://open.bigmodel.cn/api/paas/v4",
        "glm-4.7"
    ));
    client.clear_native_search_block("zhipuai", "https://open.bigmodel.cn/api/paas/v4", "glm-4.7");
    assert!(native_fields_enabled(&client, &request));

    client.block_native_search(
        "ttl-test",
        "https://api.deepseek.com",
        "model",
        Duration::ZERO,
    );
    assert!(client.native_search_is_blocked("ttl-test", "https://api.deepseek.com", "model"));
    client.clear_native_search_block("ttl-test", "https://api.deepseek.com", "model");
}

#[test]
fn deepseek_tools_urls_normalize_a_single_v1_suffix() {
    for base in [
        "https://api.deepseek.com",
        "https://api.deepseek.com/",
        "https://api.deepseek.com/v1",
        "https://api.deepseek.com/v1/",
    ] {
        assert_eq!(
            deepseek::deepseek_tools_url(base, deepseek::DeepSeekTool::Search).unwrap(),
            "https://api.deepseek.com/v1/tools/search"
        );
    }
    assert!(
        deepseek::deepseek_tools_url("http://api.deepseek.com/v1", deepseek::DeepSeekTool::Search)
            .is_err()
    );
    assert!(
        deepseek::deepseek_tools_url(
            "https://user:password@api.deepseek.com/v1",
            deepseek::DeepSeekTool::Search
        )
        .is_err()
    );
}

#[test]
fn serde_enum_refusals_strip_native_tools_and_are_remembered() {
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let request = native_request(
        "zhipuai",
        "https://open.bigmodel.cn/api/paas/v4",
        ProviderProtocol::ChatCompletions,
        "glm-4.7",
    );
    let request = ChatRequest {
        provider: "serde-enum-provider",
        ..request
    };
    let body = "tools[1]: unknown variant 'web_search', expected 'function'";
    let error = ModelError::Request {
        status: 400,
        detail: body.to_owned(),
        body: body.to_owned(),
    };
    assert!(rejects_native_fields(&error, &request));
    assert!(!rejects_native_fields(
        &ModelError::Request {
            status: 400,
            detail: "unknown variant 'other', expected 'function'".to_owned(),
            body: "unknown variant 'other', expected 'function'".to_owned(),
        },
        &request,
    ));
    remember_native_refusal(&client, &request);
    assert!(client.native_search_is_blocked(
        "serde-enum-provider",
        "https://open.bigmodel.cn/api/paas/v4",
        "glm-4.7"
    ));
    assert!(!native_fields_enabled(&client, &request));
}

#[test]
fn two_model_clients_isolate_web_search_cooldown_and_native_refusal_caches() {
    let tenant_a = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let tenant_b = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();

    tenant_a.record_search_failure(
        SearchBackend::Tavily,
        "",
        &WebError::Http {
            status: 429,
            detail: "rate limited".to_owned(),
            retry_after: Some(Duration::from_secs(60)),
        },
    );
    assert!(tenant_a.is_search_cooling_down(SearchBackend::Tavily, ""));
    assert!(
        !tenant_b.is_search_cooling_down(SearchBackend::Tavily, ""),
        "tenant A's Tavily 429 must not cool down tenant B"
    );

    tenant_a.block_native_search(
        "shared-proxy",
        "https://proxy.example/v1",
        "gpt-5",
        NATIVE_BLOCKED_MIN_TTL,
    );
    assert!(tenant_a.native_search_is_blocked("shared-proxy", "https://proxy.example/v1", "gpt-5"));
    assert!(
        !tenant_b.native_search_is_blocked("shared-proxy", "https://proxy.example/v1", "gpt-5"),
        "tenant A's native refusal must not bleed into tenant B"
    );
}

#[test]
fn glm_top_level_web_search_results_keep_sources_and_count_a_search() {
    let mut collector = WebActivityCollector::default();
    collector.observe(&json!({
        "web_search": [
            {"title": "Rust", "link": "https://example.com/rust", "content": "A systems language", "media": "site"},
            {"title": "Cargo", "link": "https://example.com/cargo", "content": "The package manager"}
        ]
    }));
    collector.observe(&json!({
        "web_search": [
            {"title": "Rust", "link": "https://example.com/rust", "content": "A systems language", "media": "site"},
            {"title": "Cargo", "link": "https://example.com/cargo", "content": "The package manager"}
        ]
    }));
    assert_eq!(collector.search_call_count(), 1);
    let search_requests = collector.search_call_count();
    let records = collector.into_records(search_requests);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, WebActivityKind::Search);
    assert_eq!(records[0].sources[0].title, "Rust");
    assert_eq!(records[0].sources[0].url, "https://example.com/rust");
    assert_eq!(
        records[0].sources[0].snippet.as_deref(),
        Some("A systems language")
    );
}

#[test]
fn glm_search_results_tolerates_an_empty_link_entry_in_a_mixed_batch() {
    let mut collector = WebActivityCollector::default();
    collector.observe(&json!({
        "web_search": [
            {"title": "Rust", "link": "https://example.com/rust", "content": "Systems language"},
            {"title": "Missing link", "link": ""},
        ]
    }));
    assert_eq!(collector.search_call_count(), 1);
    let records = collector.into_records(1);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, WebActivityKind::Search);
    assert_eq!(records[0].sources.len(), 1);
    assert_eq!(records[0].sources[0].url, "https://example.com/rust");

    for invalid in [
        json!({"web_search": [{"title": "Missing link", "link": ""}]}),
        json!({"web_search": [
            {"title": "Rust", "link": "https://example.com/rust"},
            {"type": "web_search_result", "link": "https://example.com/typed"},
        ]}),
    ] {
        let mut collector = WebActivityCollector::default();
        collector.observe(&invalid);
        assert_eq!(collector.search_call_count(), 0, "{invalid}");
        assert!(collector.into_records(0).is_empty(), "{invalid}");
    }
}

#[test]
fn ordinary_or_typed_web_search_fields_are_not_glm_result_arrays() {
    for value in [
        json!({"web_search": {"title": "Ordinary", "url": "https://example.com"}}),
        json!({"web_search": [{"type": "web_search_result", "title": "Typed", "url": "https://example.com"}]}),
        json!({"web_search": "enabled"}),
        json!({"web_search": []}),
        json!({"type": "web_search", "web_search": {"enable": true, "search_result": true}}),
    ] {
        let mut collector = WebActivityCollector::default();
        collector.observe(&value);
        assert_eq!(collector.search_call_count(), 0, "{value}");
        assert!(collector.into_records(0).is_empty(), "{value}");
    }
}

#[test]
fn fetch_activity_without_a_valid_url_still_taints_and_read_url_is_not_search() {
    for value in [
        json!({"type": "web_fetch_tool_result", "content": [{"type": "web_fetch_tool_result_error", "url": "file:///etc/passwd"}]}),
        json!({"type": "deepseek_read_url"}),
        json!({"type": "deepseek_read_url", "action": {"type": "read_url", "url": "not a url"}}),
    ] {
        let mut collector = WebActivityCollector::default();
        collector.observe(&value);
        assert_eq!(collector.search_call_count(), 0, "{value}");
        let records = collector.into_records(0);
        assert_eq!(records.len(), 1, "{value}");
        assert_eq!(records[0].kind, WebActivityKind::Fetch);
        assert!(records[0].queries.is_empty());
        assert!(records[0].url.is_none());
        assert!(records[0].sources.is_empty());
    }

    for value in [
        json!({"type": "deepseek_read_url", "url": "https://example.com/page"}),
        json!({"type": "deepseek_read_url", "action": {"type": "anything", "url": "https://example.com/page"}}),
    ] {
        let mut collector = WebActivityCollector::default();
        collector.observe(&value);
        assert_eq!(collector.search_call_count(), 0);
        let records = collector.into_records(0);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, WebActivityKind::Fetch);
        assert_eq!(records[0].url.as_deref(), Some("https://example.com/page"));
    }
}

#[test]
fn responses_count_both_search_call_types_but_not_fetches_or_failures() {
    let items = vec![
        json!({"type": "web_search_call", "id": "openai-1", "status": "completed"}),
        json!({"type": "deepseek_web_search", "id": "deepseek-1", "status": "completed"}),
        json!({"type": "deepseek_web_search", "status": "completed"}),
        json!({"type": "deepseek_web_search", "id": "failed", "status": "failed"}),
        json!({"type": "deepseek_read_url", "id": "fetch", "status": "completed"}),
        json!({"type": "deepseek_web_search", "id": "read", "kind": "read_link", "status": "completed"}),
    ];
    assert_eq!(count_search_calls(&items), 3);
}

#[test]
fn native_blocks_and_citations_become_taint_records_without_client_tool_calls() {
    let mut collector = WebActivityCollector::default();
    collector.observe(&json!({
        "type": "server_tool_use",
        "id": "srv-1",
        "name": "deepseek_web_search",
        "input": {"action": "search", "queries": ["one", "two"]},
        "kind": "search",
    }));
    collector.observe(&json!({
        "type": "web_search_tool_result",
        "tool_use_id": "srv-1",
        "content": [{
            "type": "web_search_result",
            "title": "Result",
            "url": "https://example.com/result",
            "snippet": "A source",
        }],
    }));
    collector.observe(&json!({
        "type": "text",
        "text": "Answer",
        "citations": [{
            "type": "web_search_result_location",
            "title": "Result",
            "url": "https://example.com/result",
        }],
    }));
    let records = collector.into_records(0);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, WebActivityKind::Search);
    assert_eq!(records[0].queries, ["one", "two"]);
    assert_eq!(records[0].sources.len(), 1);
    assert_eq!(records[0].sources[0].url, "https://example.com/result");
}

#[test]
fn qwen_search_info_reads_queries_and_singular_results() {
    let mut collector = WebActivityCollector::default();
    collector.observe(&json!({
        "search_info": {
            "search_queries": "first",
            "query": "second",
            "search_result": {
                "type": "web_search_result",
                "title": "Result",
                "url": "https://example.com/result",
            },
        },
    }));

    let records = collector.into_records(1);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, WebActivityKind::Search);
    assert_eq!(records[0].queries, ["first", "second"]);
    assert_eq!(records[0].sources.len(), 1);
    assert_eq!(records[0].sources[0].url, "https://example.com/result");
}

#[test]
fn search_taint_requires_a_search_result_shape_not_an_unrelated_query_field() {
    let mut collector = WebActivityCollector::default();
    collector.observe(&json!({
        "type": "tool_use",
        "input": {"queries": ["ordinary tool input"]},
        "search_info": {"search_results": "not a result collection"},
    }));

    assert!(collector.into_records(0).is_empty());
}

#[test]
fn reported_search_requests_understands_qwen_usage_shapes() {
    for (value, expected) in [
        (json!({"usage": {"x_tools": {"search": {"count": 2}}}}), 2),
        (
            json!({"usage": {"x_tools": {"web_search": {"count": 3}}}}),
            3,
        ),
        (json!({"usage": {"plugins": {"search": 4}}}), 4),
        (
            json!({"response": {"usage": {"x_tools": {"search": 5}}}}),
            5,
        ),
        (
            json!({"message": {"usage": {"plugins": {"search": {"count": 6}}}}}),
            6,
        ),
    ] {
        assert_eq!(reported_search_requests(&value), Some(expected), "{value}");
    }
}
