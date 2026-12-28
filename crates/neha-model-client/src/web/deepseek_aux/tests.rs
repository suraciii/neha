use axum::http::StatusCode;
use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use serde_json::json;

use super::*;
use crate::test_support::{ScriptedModelServer, ScriptedReply, sse_data_done};

const QUERY: &str = "find rust";
const WRAPPED: &str = "Perform a web search for the query: find rust";
const KEY: &str = "sk-aux-secret";

fn aux_request<'a>(base_url: &'a str, protocol: ProviderProtocol) -> DeepSeekAuxRequest<'a> {
    DeepSeekAuxRequest {
        provider: "aux-test",
        scope: ProviderScope::Deployment,
        protocol,
        base_url,
        model: "deepseek-flash",
        api_key: KEY,
        query: QUERY,
    }
}

fn source(title: &str, url: &str, snippet: &str) -> Value {
    json!({"type": "web_search_result", "title": title, "url": url, "snippet": snippet})
}

fn sources() -> Value {
    json!([
        source("One", "https://example.com/one", "first"),
        source("Duplicate", "https://example.com/one", "duplicate"),
        source("Key reflected", "https://example.com/leak", KEY),
        source("Two", "https://example.com/two", "second"),
    ])
}

fn unrelated() -> Value {
    json!({
        "sources": [{"title": "Invented", "url": "https://invented.example/x"}],
        "usage": {"input_tokens": 99_999, "web_search_requests": 99},
        "tokens": 99_999,
    })
}

fn error_reply(status: StatusCode, message: &str) -> ScriptedReply {
    ScriptedReply::Json {
        status,
        body: json!({"error": {"message": message}}),
    }
}

fn usage_tuple(usage: Usage) -> (u64, u64, u64, u64, u64, u64) {
    (
        usage.uncached_input,
        usage.cache_read,
        usage.cache_write,
        usage.output,
        usage.reasoning,
        usage.web_search_requests,
    )
}

#[test]
fn catalog_default_keeps_the_route_and_wraps_the_query() {
    let request = aux_request(
        "https://api.deepseek.com",
        ProviderProtocol::ChatCompletions,
    );
    let base = reqwest::Url::parse(request.base_url).unwrap();
    assert_eq!(
        aux_endpoint(&base, request.protocol),
        "https://api.deepseek.com/chat/completions"
    );
    let body = aux_body(&request, QUERY);
    assert_eq!(body["max_tokens"], MAX_AUX_OUTPUT_TOKENS);
    assert!(body.get("thinking").is_none());
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": WRAPPED}])
    );
}

struct Case {
    protocol: ProviderProtocol,
    path: &'static str,
    reply: ScriptedReply,
    tool: &'static str,
    usage: (u64, u64, u64, u64, u64, u64),
}

#[tokio::test]
async fn aux_search_reads_structured_sources_and_usage_for_json_and_sse() {
    let cases = [
        Case {
            protocol: ProviderProtocol::AnthropicMessages,
            path: "/v1/messages",
            reply: ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "content": [
                        {"type": "text", "text": "prose https://prose.example/ignored"},
                        unrelated(),
                        {"type": "web_search_tool_result", "content": sources()},
                    ],
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 20,
                        "output_tokens": 5,
                        "server_tool_use": {"web_search_requests": 2},
                    },
                }),
            },
            tool: "web_search_20250305",
            usage: (100, 20, 0, 5, 0, 2),
        },
        Case {
            protocol: ProviderProtocol::ChatCompletions,
            path: "/v1/chat/completions",
            reply: ScriptedReply::Sse(sse_data_done(&[
                json!({"choices": [{"delta": {
                    "content": "prose https://prose.example/ignored",
                    "unrelated": unrelated(),
                }}]}),
                json!({"choices": [{"delta": {"server_tool_calls": [{
                    "index": 0,
                    "calls": [{"type": "deepseek_web_search", "sources": sources()}],
                }]}}]}),
                json!({
                    "choices": [],
                    "usage": {
                        "prompt_tokens": 3281,
                        "completion_tokens": 207,
                        "prompt_tokens_details": {"cached_tokens": 1024},
                        "completion_tokens_details": {"reasoning_tokens": 154},
                        "server_tool_use": {"tool_search": 1},
                    },
                    "unrelated": unrelated(),
                }),
            ])),
            tool: "deepseek_web_search",
            usage: (2257, 1024, 0, 207, 154, 1),
        },
    ];
    for case in cases {
        let server = ScriptedModelServer::start(vec![case.reply]).await;
        let _guard = crate::web::allow_loopback_native_for_test(server.base_url());
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let request = aux_request(server.base_url(), case.protocol);
        let result = deepseek_aux_search(&client, request).await.unwrap();
        assert_eq!(result.billable_requests, 0);
        let urls: Vec<&str> = result
            .results
            .iter()
            .map(|item| item.url.as_str())
            .collect();
        assert_eq!(urls, ["https://example.com/one", "https://example.com/two"]);
        assert_eq!(result.auxiliary_usage.map(usage_tuple), Some(case.usage));

        let recorded = server.requests();
        assert_eq!(recorded[0].path, case.path);
        assert_eq!(
            recorded[0].body["messages"],
            json!([{"role": "user", "content": WRAPPED}])
        );
        let tools = recorded[0].body["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["type"], case.tool);
        assert!(recorded[0].body.get("reasoning_effort").is_none());
    }
}

#[tokio::test]
async fn responses_search_reads_direct_items_in_json_and_stream_events() {
    let call =
        |url: &str| json!({"type":"deepseek_web_search", "action":{"sources":[{"url":url}]}});
    let usage = json!({"input_tokens":45, "output_tokens":9});
    let one = "https://example.com/first";
    let two = "https://example.com/second";
    let mut combined = call(one);
    combined["sources"] = json!([{"url":one}, {"url":two}]);
    for reply in [
        ScriptedReply::Json {
            status: StatusCode::OK,
            body: json!({"output":[call(one), {"calls":[call(two)]}],"usage":usage}),
        },
        ScriptedReply::Raw {
            status: StatusCode::OK,
            content_type: Some("Text/Event-Stream; charset=utf-8".to_owned()),
            body: sse_data_done(&[
                json!({"type":"response.output_item.done", "item":call(one)}),
                json!({"type":"response.output_item.delta", "delta":call(two)}),
                json!({"type":"response.completed", "response":{"usage":usage}}),
            ]),
        },
        ScriptedReply::Sse(sse_data_done(&[
            json!({"type":"response.completed", "response":{
                "output":[unrelated(), {"type":"deepseek_web_search", "status":"failed", "sources":[{"url":"https://failed.example"}]}, combined],
                "usage":usage
            }}),
        ])),
    ] {
        let server = ScriptedModelServer::start(vec![reply]).await;
        let _guard = crate::web::allow_loopback_native_for_test(server.base_url());
        let request = aux_request(server.base_url(), ProviderProtocol::OpenAiResponses);
        let result = deepseek_aux_search(&ModelClient::fast_retry().unwrap(), request)
            .await
            .unwrap();
        assert_eq!(
            result
                .results
                .iter()
                .map(|item| item.url.as_str())
                .collect::<Vec<_>>(),
            [one, two]
        );
        assert_eq!(
            result.auxiliary_usage.map(usage_tuple),
            Some((45, 0, 0, 9, 0, 0))
        );
    }
}

#[test]
fn failed_frames_keep_their_final_usage() {
    for (protocol, frame) in [
        (
            ProviderProtocol::OpenAiResponses,
            json!({"type":"response.failed", "response":{"usage":{"input_tokens":17,"output_tokens":2}}}),
        ),
        (
            ProviderProtocol::ChatCompletions,
            json!({"error":{"message":"failed"}, "usage":{"prompt_tokens":17,"completion_tokens":2}}),
        ),
    ] {
        let error = SearchReply::default()
            .observe(protocol, frame.to_string().as_bytes())
            .unwrap_err();
        assert!(
            matches!(error, WebError::NoSearchResults(u) if (u.uncached_input, u.output) == (17,2))
        );
    }
}

#[test]
fn citations_only_fill_missing_snippets_for_matching_anthropic_results() {
    let frame = json!({"content":[
        {"type":"text", "citations":[
            {"url":"https://invented.example", "cited_text":"not a source"},
            {"url":"https://example.com/1", "cited_text":"override"},
            {"url":"https://example.com/2", "cited_text":"matched"},
            {"url":"https://example.com/3", "cited_text":KEY}
        ]},
        {"type":"web_search_tool_result", "content":[
            source("One", "https://example.com/1", "original"),
            {"type":"web_search_result", "url":"https://example.com/2"},
            {"type":"web_search_result", "url":"https://example.com/3"}
        ]}
    ]});
    let mut reply = SearchReply {
        secrets: neha::redact::SecretSet::single(KEY),
        ..Default::default()
    };
    reply
        .observe(
            ProviderProtocol::AnthropicMessages,
            frame.to_string().as_bytes(),
        )
        .unwrap();
    assert_eq!(
        reply
            .items
            .iter()
            .map(|item| item.snippet.as_deref())
            .collect::<Vec<_>>(),
        [Some("original"), Some("matched"), None]
    );
}

#[tokio::test]
async fn responses_search_limits_results_and_preserves_the_proxy_path() {
    let sources = (0..12)
        .map(|index| {
            source(
                "Found",
                &format!("https://example.com/{index}"),
                &"a".repeat(1500),
            )
        })
        .collect::<Vec<_>>();
    let server = ScriptedModelServer::start_sse(vec![sse_data_done(&[json!({
        "type":"response.completed", "response":{
            "output":[{"server_tool_calls":[{"type":"deepseek_web_search", "sources":sources}]}],
            "usage":{"input_tokens":42,"output_tokens":7}
        }
    })])])
    .await;
    let _guard = crate::web::allow_loopback_native_for_test(server.base_url());
    let request = aux_request(server.base_url(), ProviderProtocol::OpenAiResponses);
    let result = deepseek_aux_search(&ModelClient::fast_retry().unwrap(), request)
        .await
        .unwrap();
    assert_eq!(server.requests()[0].path, "/v1/responses");
    assert_eq!(result.results.len(), 10);
    assert_eq!(result.results[0].snippet.as_ref().unwrap().len(), 1000);
    assert_eq!(result.auxiliary_usage.unwrap().uncached_input, 42);
}

#[tokio::test]
async fn auxiliary_calls_never_follow_redirects() {
    let app = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(|| async { (StatusCode::FOUND, [("location", "/other")]) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let _guard = crate::web::allow_loopback_native_for_test(&base);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let request = aux_request(&base, ProviderProtocol::ChatCompletions);
    let error = deepseek_aux_search(&ModelClient::fast_retry().unwrap(), request)
        .await
        .unwrap_err();
    task.abort();
    assert!(matches!(error, WebError::Http { status: 302, .. }));
}

#[tokio::test]
async fn aux_search_without_a_structured_block_returns_reported_usage() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "content": [{"type": "text", "text": "See https://prose.example/answer"}],
            "usage": {
                "input_tokens": 42,
                "output_tokens": 7,
                "server_tool_use": {"web_search_requests": 1},
            },
        }),
    }])
    .await;
    let _guard = crate::web::allow_loopback_native_for_test(server.base_url());
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let request = aux_request(server.base_url(), ProviderProtocol::AnthropicMessages);
    match deepseek_aux_search(&client, request).await.unwrap_err() {
        WebError::NoSearchResults(usage) => {
            assert_eq!(
                (
                    usage.uncached_input,
                    usage.output,
                    usage.web_search_requests
                ),
                (42, 7, 1)
            );
        }
        other => panic!("expected NoSearchResults, got {other:?}"),
    }
}

#[tokio::test]
async fn aux_search_scrubs_keys_and_remembers_custom_refusals() {
    let server = ScriptedModelServer::start(vec![
        error_reply(
            StatusCode::BAD_REQUEST,
            "tools[0].type: unknown variant `deepseek_web_search`, expected `function`",
        ),
        error_reply(StatusCode::BAD_REQUEST, "unknown field 'thinking'"),
        error_reply(StatusCode::UNAUTHORIZED, "invalid api key sk-aux-secret"),
    ])
    .await;
    let _guard = crate::web::allow_loopback_native_for_test(server.base_url());
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();

    for (protocol, expected) in [
        (ProviderProtocol::ChatCompletions, 400),
        (ProviderProtocol::AnthropicMessages, 400),
    ] {
        let request = aux_request(server.base_url(), protocol);
        assert!(
            matches!(deepseek_aux_search(&client, request).await, Err(WebError::Http {status, ..}) if status == expected)
        );
        assert!(crate::web::native_search_is_blocked(
            "aux-test",
            server.base_url(),
            "deepseek-flash"
        ));
        crate::web::clear_native_search_block("aux-test", server.base_url(), "deepseek-flash");
    }

    let request = aux_request(server.base_url(), ProviderProtocol::AnthropicMessages);
    let error = deepseek_aux_search(&client, request).await.unwrap_err();
    assert!(
        matches!(error, WebError::Http { status: 401, .. }),
        "{error}"
    );
    assert!(!error.to_string().contains("sk-aux-secret"), "{error}");
}
