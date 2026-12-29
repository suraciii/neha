//! Bounded Model discovery from a Provider's listing endpoint.
//!
//! Discovery reads one page and changes no Provider configuration. The
//! response is parsed only after its body has stayed within the byte limit.

use std::collections::HashSet;
use std::time::Duration;

use neha::model::{SpeechRole, speech_role_for_listing_type};
use neha::surface::ProviderProtocol;
use reqwest::Url;
use serde_json::{Map, Value};
use thiserror::Error;

use neha_net::net::{apply_outbound_policy, endpoint_is_allowed, find_policy_error};

/// The largest Model-list response accepted from an endpoint.
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// The API version Anthropic's Model-listing endpoint requires.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Metadata one Provider listing entry discloses.
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct DiscoveredModel {
    /// The identifier sent in a Model request.
    pub name: String,
    /// The human-readable label, when the endpoint provides one.
    pub display_name: Option<String>,
    /// The input context window, in tokens.
    pub context_limit: Option<u32>,
    /// The largest completion, in tokens.
    pub max_output: Option<u32>,
    /// The speech role the listing states through `type`/`model_type`, when any.
    pub speech: Option<SpeechRole>,
}

/// A Provider's Models could not be discovered.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[doc(hidden)]
pub enum DiscoveryError {
    /// The configured base is not an HTTP(S) URL with a host.
    #[error("the Provider base URL is not a valid HTTP(S) address")]
    InvalidBaseUrl,
    /// The destination is outside the deployment's outbound policy.
    #[error("the Provider address is not allowed by the deployment's outbound policy")]
    AddressNotAllowed,
    /// The request could not be sent or its response could not be read.
    #[error("the Provider did not answer when asked for its Model list")]
    Transport,
    /// The endpoint answered with a non-success status.
    #[error("the Provider answered HTTP {0} when asked for its Model list")]
    HttpStatus(u16),
    /// The response body outgrew the discovery limit.
    #[error("the Provider's Model list is larger than 4 MiB")]
    ResponseTooLarge,
    /// The response body was not JSON.
    #[error("the Provider's Model list is not JSON")]
    InvalidJson,
    /// The response had no supported listing shape or no usable entries.
    #[error("the Provider's Model list has no usable Models")]
    InvalidListing,
}

/// Whether a discovery error means the endpoint answered without a readable
/// `/models` listing, rather than an auth, network, or policy failure.
pub fn is_unsupported_listing(error: &DiscoveryError) -> bool {
    matches!(
        error,
        DiscoveryError::InvalidListing
            | DiscoveryError::InvalidJson
            | DiscoveryError::HttpStatus(404 | 405 | 501)
    )
}

/// Whether a discovered Model identifier looks like a conversational LLM
/// rather than a dedicated media, audio, embedding, or moderation endpoint.
///
/// Endpoints such as OpenAI's `/v1/models` mix chat Models with embeddings,
/// TTS/STT, image/video generators, and moderation utilities. Filtering these
/// clear non-chat families keeps live discovery focused while never blocking
/// manual Model declarations or catalog entries known to call tools.
///
/// Dedicated speech Models are recognized separately by
/// [`neha::model::speech_role_for_name`], which keeps them in a Provider's
/// speech candidates even though this chat filter excludes them.
pub fn is_likely_chat_model(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const SUBSTRINGS: &[&str] = &[
        "embed",
        "whisper",
        "transcrib",
        "audio",
        "realtime",
        "dall-e",
        "gpt-image",
        "imagen",
        "moderation",
        "rerank",
        "stable-diffusion",
        "text-to-speech",
        "speech-to-text",
        "davinci",
        "babbage",
        "turbo-instruct",
        "computer-use",
    ];
    if SUBSTRINGS.iter().any(|needle| lower.contains(needle)) {
        return false;
    }
    !lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|token| {
            matches!(
                token,
                "tts" | "flux" | "sora" | "veo" | "ocr" | "image" | "video"
            )
        })
}

/// Fetches one page of Models from an OpenAI- or Anthropic-compatible endpoint.
#[doc(hidden)]
pub async fn discover_models(
    base_url: &str,
    api_key: &str,
    protocol: ProviderProtocol,
    security: neha_net::net::SecurityPolicy,
) -> Result<Vec<DiscoveredModel>, DiscoveryError> {
    discover_models_with_timeout(
        base_url,
        api_key,
        protocol,
        security,
        Duration::from_secs(15),
    )
    .await
}

/// Discovers Models with a caller-owned deadline. A connection test or an
/// Operator preview uses a shorter wait than a refresh.
#[doc(hidden)]
pub async fn discover_models_with_timeout(
    base_url: &str,
    api_key: &str,
    protocol: ProviderProtocol,
    security: neha_net::net::SecurityPolicy,
    timeout: Duration,
) -> Result<Vec<DiscoveredModel>, DiscoveryError> {
    let url = listing_url(base_url, protocol)?;
    ensure_destination_allowed(&url, &security)?;

    // A redirect would replay the credential to a destination the Admin did
    // not name. Discovery asks one exact endpoint in every deployment.
    let builder = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    let builder =
        apply_outbound_policy(builder, &security, false).map_err(|_| DiscoveryError::Transport)?;
    let client = builder.build().map_err(|_| DiscoveryError::Transport)?;
    let response = authenticate(client.get(url), api_key, protocol)
        .send()
        .await
        .map_err(|error| {
            if find_policy_error(&error).is_some() {
                DiscoveryError::AddressNotAllowed
            } else {
                DiscoveryError::Transport
            }
        })?;
    if !response.status().is_success() {
        return Err(DiscoveryError::HttpStatus(response.status().as_u16()));
    }

    let bytes = read_body(response).await?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| DiscoveryError::InvalidJson)?;
    parse_listing(&body)
}

/// Joins the configured base with the protocol's listing path.
fn listing_url(base_url: &str, protocol: ProviderProtocol) -> Result<Url, DiscoveryError> {
    let base = base_url.trim_end_matches('/');
    let listing = match protocol {
        ProviderProtocol::AnthropicMessages => {
            let root = base.strip_suffix("/v1").unwrap_or(base);
            format!("{root}/v1/models?limit=1000")
        }
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
            format!("{base}/models")
        }
    };
    let url = Url::parse(&listing).map_err(|_| DiscoveryError::InvalidBaseUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(DiscoveryError::InvalidBaseUrl);
    }

    Ok(url)
}

/// Adds the protocol's credential and version headers.
fn authenticate(
    request: reqwest::RequestBuilder,
    api_key: &str,
    protocol: ProviderProtocol,
) -> reqwest::RequestBuilder {
    if api_key.trim().is_empty() {
        // A local or gateway endpoint may list its Models without a key. The
        // Anthropic version header is still required; an empty credential is
        // not sent.
        return match protocol {
            ProviderProtocol::AnthropicMessages => {
                request.header("anthropic-version", ANTHROPIC_VERSION)
            }
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => request,
        };
    }
    match protocol {
        ProviderProtocol::AnthropicMessages => request
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION),
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
            request.bearer_auth(api_key)
        }
    }
}

/// Refuses address literals outside the deployment's outbound policy.
fn ensure_destination_allowed(
    url: &Url,
    security: &neha_net::net::SecurityPolicy,
) -> Result<(), DiscoveryError> {
    if endpoint_is_allowed(security, url.host_str().unwrap_or_default(), false) {
        Ok(())
    } else {
        Err(DiscoveryError::AddressNotAllowed)
    }
}

/// Reads a response without ever buffering more than the discovery limit.
async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, DiscoveryError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(DiscoveryError::ResponseTooLarge);
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DiscoveryError::Transport)?
    {
        append_bounded(&mut body, &chunk)?;
    }

    Ok(body)
}

/// Appends one streamed chunk, leaving the buffer unchanged on overflow.
fn append_bounded(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), DiscoveryError> {
    if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
        return Err(DiscoveryError::ResponseTooLarge);
    }
    body.extend_from_slice(chunk);

    Ok(())
}

/// Parses the listing shapes shared by the supported protocols.
fn parse_listing(body: &Value) -> Result<Vec<DiscoveredModel>, DiscoveryError> {
    let mut models = Vec::new();
    if let Some(data) = body.get("data").and_then(Value::as_array) {
        for entry in data {
            if let Some(model) = parse_data_entry(entry) {
                models.push(model);
            }
        }
    } else if let Some(entries) = body.get("models").and_then(Value::as_object) {
        for (name, entry) in entries {
            if let Some(model) = parse_map_entry(name, entry) {
                models.push(model);
            }
        }
    } else if let Some(data) = body.as_array() {
        for entry in data {
            if let Some(model) = parse_data_entry(entry) {
                models.push(model);
            }
        }
    } else {
        return Err(DiscoveryError::InvalidListing);
    }

    let mut seen = HashSet::new();
    models.retain(|model| seen.insert(model.name.clone()));
    if models.is_empty() {
        return Err(DiscoveryError::InvalidListing);
    }

    Ok(models)
}

/// Parses one standard `data` entry, including legacy string entries.
fn parse_data_entry(entry: &Value) -> Option<DiscoveredModel> {
    let name = entry
        .as_str()
        .or_else(|| entry.get("id").and_then(Value::as_str))?;
    if name.trim().is_empty() {
        return None;
    }
    let fields = entry.as_object();

    Some(DiscoveredModel {
        name: name.to_owned(),
        display_name: fields.and_then(display_name),
        context_limit: fields.and_then(context_limit),
        max_output: fields.and_then(max_output),
        speech: fields.and_then(listing_speech),
    })
}

/// Parses one enriched `models` map entry; its key is the request name.
fn parse_map_entry(name: &str, entry: &Value) -> Option<DiscoveredModel> {
    if name.trim().is_empty() {
        return None;
    }
    let fields = entry.as_object()?;

    Some(DiscoveredModel {
        name: name.to_owned(),
        display_name: display_name(fields),
        context_limit: context_limit(fields),
        max_output: max_output(fields),
        speech: listing_speech(fields),
    })
}

/// Reads an explicit speech role from the listing's `type` or `model_type`.
fn listing_speech(fields: &Map<String, Value>) -> Option<SpeechRole> {
    ["type", "model_type"].iter().find_map(|key| {
        fields
            .get(*key)
            .and_then(Value::as_str)
            .and_then(speech_role_for_listing_type)
    })
}

/// Reads the first non-empty display label an entry provides.
fn display_name(fields: &Map<String, Value>) -> Option<String> {
    ["name", "display_name", "displayName"]
        .iter()
        .find_map(|key| {
            fields
                .get(*key)
                .and_then(Value::as_str)
                .filter(|label| !label.trim().is_empty())
        })
        .map(str::to_owned)
}

/// Reads the first valid input-context capacity.
fn context_limit(fields: &Map<String, Value>) -> Option<u32> {
    [
        "contextWindow",
        "context_window",
        "context_length",
        "max_input_tokens",
    ]
    .iter()
    .find_map(|key| positive_capacity(fields.get(*key)))
    .or_else(|| positive_capacity(fields.get("limit").and_then(|limit| limit.get("context"))))
}

/// Reads the first valid output capacity.
fn max_output(fields: &Map<String, Value>) -> Option<u32> {
    [
        "maxOutputTokens",
        "max_output_tokens",
        "max_tokens",
        "maxTokens",
    ]
    .iter()
    .find_map(|key| positive_capacity(fields.get(*key)))
    .or_else(|| positive_capacity(fields.get("limit").and_then(|limit| limit.get("output"))))
    .or_else(|| {
        positive_capacity(
            fields
                .get("top_provider")
                .and_then(|provider| provider.get("max_completion_tokens")),
        )
    })
}

/// Accepts only positive JSON integers that fit the Model capacity type.
fn positive_capacity(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .and_then(|capacity| u32::try_from(capacity).ok())
        .filter(|capacity| *capacity > 0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        DiscoveredModel, DiscoveryError, MAX_RESPONSE_BYTES, ProviderProtocol, append_bounded,
        authenticate, ensure_destination_allowed, listing_url, parse_listing,
    };

    #[test]
    fn openai_listing_urls_and_auth_follow_the_protocol() {
        for protocol in [
            ProviderProtocol::ChatCompletions,
            ProviderProtocol::OpenAiResponses,
        ] {
            let url = listing_url("https://gateway.example/openai/v1/", protocol).unwrap();
            assert_eq!(url.as_str(), "https://gateway.example/openai/v1/models");

            let request = authenticate(reqwest::Client::new().get(url), "sk-test", protocol)
                .build()
                .unwrap();
            assert_eq!(request.headers()["authorization"], "Bearer sk-test");
            assert!(!request.headers().contains_key("x-api-key"));
        }
    }

    #[test]
    fn anthropic_listing_normalizes_only_a_trailing_v1_and_uses_native_auth() {
        for (base, expected) in [
            (
                "https://gateway.example",
                "https://gateway.example/v1/models?limit=1000",
            ),
            (
                "https://gateway.example/v1",
                "https://gateway.example/v1/models?limit=1000",
            ),
            (
                "https://gateway.example/v1/",
                "https://gateway.example/v1/models?limit=1000",
            ),
            (
                "https://gateway.example/proxy/v10",
                "https://gateway.example/proxy/v10/v1/models?limit=1000",
            ),
        ] {
            let url = listing_url(base, ProviderProtocol::AnthropicMessages).unwrap();
            assert_eq!(url.as_str(), expected);
        }

        let request = authenticate(
            reqwest::Client::new().get("https://gateway.example/v1/models?limit=1000"),
            "sk-ant-test",
            ProviderProtocol::AnthropicMessages,
        )
        .build()
        .unwrap();
        assert_eq!(request.headers()["x-api-key"], "sk-ant-test");
        assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
        assert!(!request.headers().contains_key("authorization"));
    }

    #[test]
    fn data_listings_extract_aliases_and_skip_bad_entries() {
        let models = parse_listing(&json!({
            "data": [
                {
                    "id": "camel",
                    "name": "Camel label",
                    "contextWindow": 128_000,
                    "maxOutputTokens": 8_192
                },
                {
                    "id": "snake",
                    "display_name": "Snake label",
                    "context_window": 64_000,
                    "max_output_tokens": 4_096
                },
                {
                    "id": "length",
                    "displayName": "Length label",
                    "context_length": 32_000,
                    "max_tokens": 2_048
                },
                {
                    "id": "input",
                    "name": "",
                    "displayName": "Input label",
                    "max_input_tokens": 16_000,
                    "maxTokens": 1_024
                },
                {
                    "id": "nested",
                    "limit": {"context": 8_000, "output": 512}
                },
                {
                    "id": "router",
                    "top_provider": {"max_completion_tokens": 256}
                },
                {
                    "id": "invalid-capacities",
                    "contextWindow": 0,
                    "context_window": -1,
                    "context_length": 1.5,
                    "max_input_tokens": 4_294_967_296_u64,
                    "maxOutputTokens": "8192",
                    "max_output_tokens": null
                },
                null,
                42,
                {},
                {"id": ""},
                {"id": 7},
                "string-id",
                {"id": "camel", "name": "Duplicate"}
            ]
        }))
        .unwrap();

        assert_eq!(
            models,
            vec![
                DiscoveredModel {
                    name: "camel".to_owned(),
                    display_name: Some("Camel label".to_owned()),
                    context_limit: Some(128_000),
                    max_output: Some(8_192),
                    speech: None,
                },
                DiscoveredModel {
                    name: "snake".to_owned(),
                    display_name: Some("Snake label".to_owned()),
                    context_limit: Some(64_000),
                    max_output: Some(4_096),
                    speech: None,
                },
                DiscoveredModel {
                    name: "length".to_owned(),
                    display_name: Some("Length label".to_owned()),
                    context_limit: Some(32_000),
                    max_output: Some(2_048),
                    speech: None,
                },
                DiscoveredModel {
                    name: "input".to_owned(),
                    display_name: Some("Input label".to_owned()),
                    context_limit: Some(16_000),
                    max_output: Some(1_024),
                    speech: None,
                },
                DiscoveredModel {
                    name: "nested".to_owned(),
                    display_name: None,
                    context_limit: Some(8_000),
                    max_output: Some(512),
                    speech: None,
                },
                DiscoveredModel {
                    name: "router".to_owned(),
                    display_name: None,
                    context_limit: None,
                    max_output: Some(256),
                    speech: None,
                },
                DiscoveredModel {
                    name: "invalid-capacities".to_owned(),
                    display_name: None,
                    context_limit: None,
                    max_output: None,
                    speech: None,
                },
                DiscoveredModel {
                    name: "string-id".to_owned(),
                    display_name: None,
                    context_limit: None,
                    max_output: None,
                    speech: None,
                },
            ]
        );
    }

    #[test]
    fn models_maps_use_the_key_as_the_request_name() {
        let models = parse_listing(&json!({
            "models": {
                "gateway/alias": {
                    "id": "canonical-id",
                    "display_name": "Alias label",
                    "limit": {"context": 1_000, "output": 100}
                },
                "other": {
                    "name": "Other label",
                    "contextWindow": 2_000,
                    "max_tokens": 200
                },
                "": {"id": "empty-key"},
                "primitive": "directory metadata",
                "null-entry": null
            }
        }))
        .unwrap();

        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "gateway/alias");
        assert_eq!(models[0].display_name.as_deref(), Some("Alias label"));
        assert_eq!(models[0].context_limit, Some(1_000));
        assert_eq!(models[0].max_output, Some(100));
        assert_eq!(models[1].name, "other");
        assert_eq!(models[1].display_name.as_deref(), Some("Other label"));
    }

    #[test]
    fn listing_types_expose_explicit_speech_roles() {
        let models = parse_listing(&json!({
            "data": [
                {"id": "non-name-a", "type": "transcription"},
                {"id": "non-name-b", "model_type": "tts"},
                {"id": "non-name-c", "type": "stt"},
                {"id": "non-name-d", "model_type": "speech"},
                {"id": "whisper-1", "type": "chat"},
                {"id": "gpt-4o-realtime", "type": "realtime"},
                {"id": "gpt-4o"}
            ]
        }))
        .unwrap();
        let role = |name: &str| {
            models
                .iter()
                .find(|model| model.name == name)
                .and_then(|model| model.speech)
        };
        assert_eq!(
            role("non-name-a"),
            Some(neha::model::SpeechRole::Transcribe)
        );
        assert_eq!(
            role("non-name-b"),
            Some(neha::model::SpeechRole::Synthesize)
        );
        assert_eq!(
            role("non-name-c"),
            Some(neha::model::SpeechRole::Transcribe)
        );
        assert_eq!(
            role("non-name-d"),
            Some(neha::model::SpeechRole::Synthesize)
        );
        assert_eq!(role("whisper-1"), None);
        assert_eq!(role("gpt-4o-realtime"), None);
        assert_eq!(role("gpt-4o"), None);
    }

    #[test]
    fn a_standard_data_array_takes_precedence_over_a_models_map() {
        let models = parse_listing(&json!({
            "data": [{"id": "standard"}],
            "models": {"enriched": {"contextWindow": 1_000}}
        }))
        .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, "standard");

        let root_array = parse_listing(&json!([{"id": "legacy-root"}])).unwrap();
        assert_eq!(root_array[0].name, "legacy-root");

        for body in [
            json!({"data": {}}),
            json!({"data": [null, {}, {"id": ""}]}),
            json!({"models": {"bad": null}}),
        ] {
            assert!(matches!(
                parse_listing(&body),
                Err(DiscoveryError::InvalidListing)
            ));
        }
    }

    #[test]
    fn the_response_limit_accepts_the_boundary_and_rejects_overflow() {
        let mut body = vec![0; MAX_RESPONSE_BYTES - 3];
        append_bounded(&mut body, &[1, 2, 3]).unwrap();
        assert_eq!(body.len(), MAX_RESPONSE_BYTES);
        assert_eq!(&body[MAX_RESPONSE_BYTES - 3..], &[1, 2, 3]);

        let mut body = vec![0; MAX_RESPONSE_BYTES - 2];
        append_bounded(&mut body, &[1, 2]).unwrap();
        assert!(matches!(
            append_bounded(&mut body, &[3]),
            Err(DiscoveryError::ResponseTooLarge)
        ));
        assert_eq!(body.len(), MAX_RESPONSE_BYTES);
        assert_eq!(&body[MAX_RESPONSE_BYTES - 2..], &[1, 2]);
    }

    #[test]
    fn non_public_destinations_are_refused_before_a_request() {
        let strict = neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        };
        for base in [
            "http://127.0.0.1/v1",
            "http://10.0.0.1/v1",
            "http://169.254.169.254/v1",
            "http://[::1]/v1",
            "http://[::ffff:127.0.0.1]/v1",
        ] {
            let url = listing_url(base, ProviderProtocol::ChatCompletions).unwrap();
            assert!(matches!(
                ensure_destination_allowed(&url, &strict),
                Err(DiscoveryError::AddressNotAllowed)
            ));
        }

        let public = listing_url("https://8.8.8.8/v1", ProviderProtocol::ChatCompletions).unwrap();
        ensure_destination_allowed(&public, &strict).unwrap();
    }

    #[test]
    fn non_chat_utility_models_are_filtered_without_blocking_chat_models() {
        for keep in [
            "gpt-5.4",
            "gpt-4o",
            "o3-mini",
            "claude-sonnet-4-6",
            "deepseek-chat",
            "deepseek-reasoner",
            "qwen3-vl-plus",
            "gemini-2.5-pro",
        ] {
            assert!(
                super::is_likely_chat_model(keep),
                "chat model {keep:?} should pass"
            );
        }
        for skip in [
            "text-embedding-3-large",
            "whisper-1",
            "tts-1",
            "tts-1-hd",
            "gpt-4o-audio-preview",
            "gpt-4o-realtime-preview",
            "dall-e-3",
            "gpt-image-1",
            "omni-moderation-latest",
            "bge-reranker-v2-m3",
            "sora-2",
            "babbage-002",
            "davinci-002",
            "gpt-3.5-turbo-instruct",
            "mistral-ocr-latest",
        ] {
            assert!(
                !super::is_likely_chat_model(skip),
                "non-chat utility {skip:?} should be filtered"
            );
        }
    }

    #[test]
    fn unsupported_listing_never_matches_auth_or_transport_failures() {
        assert!(super::is_unsupported_listing(
            &DiscoveryError::InvalidListing
        ));
        assert!(super::is_unsupported_listing(&DiscoveryError::InvalidJson));
        assert!(super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            404
        )));
        assert!(super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            405
        )));
        assert!(super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            501
        )));
        assert!(!super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            401
        )));
        assert!(!super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            403
        )));
        assert!(!super::is_unsupported_listing(&DiscoveryError::HttpStatus(
            500
        )));
        assert!(!super::is_unsupported_listing(&DiscoveryError::Transport));
        assert!(!super::is_unsupported_listing(
            &DiscoveryError::AddressNotAllowed
        ));
    }
}
