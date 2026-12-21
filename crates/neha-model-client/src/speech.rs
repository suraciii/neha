//! Speech-to-text over an OpenAI-compatible transcription endpoint.
//!
//! One request posts the recording's original bytes as multipart form data and
//! normalizes the reply into the shared usage vocabulary. There is no retry
//! loop: the caller decides whether a failed dictation is attempted again.

use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use serde_json::Value;

use super::{ModelClient, ModelError};

/// The largest transcription reply body accepted from a Provider.
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// One speech-to-text request to an OpenAI-compatible Provider.
pub struct TranscribeRequest<'a> {
    /// The Provider's base address, such as `https://api.openai.com/v1`.
    pub base_url: &'a str,
    /// The Provider's API key; an empty key attaches no Authorization header.
    pub api_key: &'a str,
    /// The Model's name at the Provider.
    pub model: &'a str,
    /// The Provider's identifier, for logs and native state.
    pub provider: &'a str,
    /// Whether this call targets an Operator-configured Deployment Provider or
    /// a tenant-configured Space/Personal Provider.
    pub provider_scope: ProviderScope,
    /// The protocol the Provider speaks.
    pub protocol: ProviderProtocol,
    /// The recording's media type, such as `audio/webm`.
    pub media_type: &'a str,
    /// The recording's original bytes; never transcoded here.
    pub audio: &'a [u8],
}

/// A transcription reply normalized into the shared usage vocabulary.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscribeReply {
    /// The text the Provider transcribed.
    pub text: String,
    /// Token usage the Provider reported, when it reported any.
    pub usage: Usage,
    /// Audio duration the Provider reported in its `usage`, when present.
    pub audio_milliseconds: Option<u64>,
}

impl ModelClient {
    /// Transcribes one recording through the Provider's
    /// `/audio/transcriptions` endpoint.
    ///
    /// Only OpenAI-compatible protocols serve the endpoint. The request is
    /// attempted once; rate limits, server failures, and invalid replies are
    /// returned to the caller without a retry loop.
    pub async fn transcribe(
        &self,
        request: &TranscribeRequest<'_>,
    ) -> Result<TranscribeReply, ModelError> {
        match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {}
            ProviderProtocol::AnthropicMessages => {
                return Err(request_error(
                    "the Anthropic Messages protocol does not support audio transcription",
                ));
            }
        }
        let (file_name, content_type) = recording_media(request.media_type).ok_or_else(|| {
            request_error(
                "this audio format is not supported; use webm, mp4, m4a, wav, mp3, ogg, or aac",
            )
        })?;
        let file = reqwest::multipart::Part::bytes(request.audio.to_vec())
            .file_name(file_name)
            .mime_str(content_type)
            .map_err(|_| protocol_error())?;
        let form = reqwest::multipart::Form::new()
            .text("model", request.model.to_owned())
            .part("file", file);
        let url = format!(
            "{}/audio/transcriptions",
            request.base_url.trim_end_matches('/')
        );
        let mut builder = self
            .post_for_scope(&url, request.provider_scope)?
            .multipart(form);
        if !request.api_key.trim().is_empty() {
            builder = builder.bearer_auth(request.api_key);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = super::retry_after(response.headers());
            let body = read_error_body(response).await;
            let detail = super::response_detail(status, &body, request.protocol, request.base_url);
            return Err(map_status(status, retry_after, detail, body));
        }
        let bytes = read_json_body(response).await?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| protocol_error())?;
        parse_reply(&value)
    }
}

/// The accepted recording media types mapped to the multipart file name and
/// content type the transcription endpoint expects.
///
/// Parameters such as `;codecs=opus` are ignored. The audio is never
/// transcoded; only the declared type is normalized.
fn recording_media(media_type: &str) -> Option<(&'static str, &'static str)> {
    let base = media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/webm" => Some(("audio.webm", "audio/webm")),
        "audio/mp4" => Some(("audio.mp4", "audio/mp4")),
        "audio/m4a" | "audio/x-m4a" => Some(("audio.m4a", "audio/mp4")),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some(("audio.wav", "audio/wav")),
        "audio/mpeg" | "audio/mp3" => Some(("audio.mp3", "audio/mpeg")),
        "audio/ogg" => Some(("audio.ogg", "audio/ogg")),
        "audio/aac" => Some(("audio.aac", "audio/aac")),
        _ => None,
    }
}

/// The failure of a reply whose body is not a usable transcription object.
fn protocol_error() -> ModelError {
    ModelError::Protocol {
        usage: Usage::default(),
        reported_cost_micro_usd: None,
    }
}

/// The failure of a request refused before it reaches the Provider.
fn request_error(detail: impl Into<String>) -> ModelError {
    ModelError::Request {
        status: 400,
        detail: detail.into(),
        body: String::new(),
    }
}

/// Classifies one failed transcription response into the shared vocabulary.
fn map_status(
    status: reqwest::StatusCode,
    retry_after: Option<std::time::Duration>,
    detail: String,
    body: String,
) -> ModelError {
    let code = status.as_u16();
    match code {
        401 | 403 => ModelError::Unauthorized {
            status: code,
            detail,
        },
        429 => ModelError::RateLimited {
            retry_after,
            status: code,
            detail,
        },
        500..=599 => ModelError::Server {
            retry_after,
            status: code,
            detail,
        },
        _ => ModelError::Request {
            status: code,
            detail,
            body,
        },
    }
}

/// Reads a successful reply without buffering more than the accepted limit.
async fn read_json_body(mut response: reqwest::Response) -> Result<Vec<u8>, ModelError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(protocol_error());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| super::transport_error(&error))?
    {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            return Err(protocol_error());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Reads a failed reply's bounded error body for detail extraction.
///
/// Any read or overflow failure yields an empty body, which the detail
/// cleaner folds to the HTTP status phrase instead of echoing provider text.
async fn read_error_body(mut response: reqwest::Response) -> String {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return String::new();
    }
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            break;
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Parses one transcription reply into its text and normalized usage.
fn parse_reply(value: &Value) -> Result<TranscribeReply, ModelError> {
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(protocol_error)?
        .to_owned();
    let mut usage = Usage::default();
    let mut audio_milliseconds = None;
    if let Some(raw_usage) = value.get("usage").filter(|usage| !usage.is_null()) {
        let Some(object) = raw_usage.as_object() else {
            return Err(protocol_error());
        };
        let input = object
            .get("input_tokens")
            .or_else(|| object.get("prompt_tokens"))
            .and_then(Value::as_u64);
        let output = object
            .get("output_tokens")
            .or_else(|| object.get("completion_tokens"))
            .and_then(Value::as_u64);
        if input.is_some() || output.is_some() {
            usage = Usage {
                uncached_input: input.unwrap_or(0),
                output: output.unwrap_or(0),
                ..Usage::default()
            };
        }
        if object.get("type").and_then(Value::as_str) == Some("duration")
            && let Some(seconds) = object.get("seconds").and_then(Value::as_f64)
            && seconds.is_finite()
            && seconds >= 0.0
        {
            audio_milliseconds = Some(round_milliseconds(seconds));
        }
    }
    Ok(TranscribeReply {
        text,
        usage,
        audio_milliseconds,
    })
}

/// Rounds a reported duration in seconds to whole milliseconds.
fn round_milliseconds(seconds: f64) -> u64 {
    let millis = (seconds * 1000.0).round();
    if millis >= u64::MAX as f64 {
        u64::MAX
    } else {
        millis as u64
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::extract::State;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use tokio::net::TcpListener;

    use super::{TranscribeRequest, recording_media};
    use crate::{ModelClient, ModelError, ProviderProtocol, ProviderScope, Usage};

    #[derive(Clone, Debug)]
    struct Captured {
        authorization: Option<String>,
        content_type: String,
        body: Vec<u8>,
    }

    impl Captured {
        fn body_text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
    }

    async fn fake_provider<F, Fut>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(Captured) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(
                move |State(handler): State<Arc<F>>, headers: HeaderMap, body: Bytes| async move {
                    let captured = Captured {
                        authorization: headers
                            .get(AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                        content_type: headers
                            .get(CONTENT_TYPE)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                        body: body.to_vec(),
                    };
                    handler(captured).await
                },
            ),
        )
        .with_state(handler);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/v1"), task)
    }

    fn json_response(body: &str) -> Response {
        Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    fn status_response(status: StatusCode, body: &str) -> Response {
        (
            status,
            [(CONTENT_TYPE, "application/json")],
            body.to_owned(),
        )
            .into_response()
    }

    fn request<'a>(
        base_url: &'a str,
        api_key: &'a str,
        media_type: &'a str,
        audio: &'a [u8],
    ) -> TranscribeRequest<'a> {
        TranscribeRequest {
            base_url,
            api_key,
            model: "whisper-1",
            provider: "test-provider",
            provider_scope: ProviderScope::Space,
            protocol: ProviderProtocol::ChatCompletions,
            media_type,
            audio,
        }
    }

    fn client() -> ModelClient {
        ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap()
    }

    #[tokio::test]
    async fn transcription_posts_multipart_and_parses_token_usage() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_provider(move |captured| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(captured);
                json_response(
                    r#"{"text":" hello world ","usage":{"input_tokens":12,"output_tokens":3}}"#,
                )
            }
        })
        .await;
        let audio = [0x1a_u8, 0x45, 0xdf, 0xa3, 0x00, 0xff];

        let reply = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();

        assert_eq!(reply.text, " hello world ");
        assert_eq!(
            reply.usage,
            Usage {
                uncached_input: 12,
                output: 3,
                ..Usage::default()
            }
        );
        assert_eq!(reply.audio_milliseconds, None);

        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let sent = &captured[0];
        assert_eq!(sent.authorization.as_deref(), Some("Bearer sk-test"));
        assert!(
            sent.content_type
                .starts_with("multipart/form-data; boundary="),
            "unexpected content type: {}",
            sent.content_type
        );
        let body = sent.body_text();
        assert!(body.contains("name=\"model\""), "{body}");
        assert!(body.contains("\r\n\r\nwhisper-1\r\n"), "{body}");
        assert!(
            body.contains("name=\"file\"; filename=\"audio.webm\""),
            "{body}"
        );
        assert!(body.contains("Content-Type: audio/webm"), "{body}");
        assert!(
            sent.body.windows(audio.len()).any(|window| window == audio),
            "the original audio bytes must be sent unchanged"
        );
        task.abort();
    }

    #[tokio::test]
    async fn transcription_accepts_prompt_token_names_duration_and_both() {
        let responses = Arc::new(Mutex::new(vec![
            json_response(r#"{"text":"one","usage":{"prompt_tokens":7,"completion_tokens":2}}"#),
            json_response(r#"{"text":"two","usage":{"type":"duration","seconds":6.25}}"#),
            json_response(
                r#"{"text":"three","usage":{"type":"duration","seconds":6,"input_tokens":10,"output_tokens":4}}"#,
            ),
            json_response(r#"{"text":"","usage":null}"#),
        ]));
        let queue = Arc::clone(&responses);
        let (base, task) = fake_provider(move |_| {
            let queue = Arc::clone(&queue);
            async move { queue.lock().unwrap().remove(0) }
        })
        .await;
        let client = client();
        let audio = [1_u8, 2, 3];

        let prompt = client
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();
        assert_eq!(prompt.text, "one");
        assert_eq!(
            prompt.usage,
            Usage {
                uncached_input: 7,
                output: 2,
                ..Usage::default()
            }
        );
        assert_eq!(prompt.audio_milliseconds, None);

        let duration = client
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();
        assert_eq!(duration.text, "two");
        assert_eq!(duration.usage, Usage::default());
        assert_eq!(duration.audio_milliseconds, Some(6_250));

        let both = client
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();
        assert_eq!(both.audio_milliseconds, Some(6_000));
        assert_eq!(
            both.usage,
            Usage {
                uncached_input: 10,
                output: 4,
                ..Usage::default()
            }
        );

        let empty = client
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();
        assert_eq!(empty.text, "");
        assert_eq!(empty.usage, Usage::default());
        assert_eq!(empty.audio_milliseconds, None);
        task.abort();
    }

    #[tokio::test]
    async fn empty_api_key_sends_no_authorization_header() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_provider(move |captured| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(captured);
                json_response(r#"{"text":"local"}"#)
            }
        })
        .await;
        let reply = client()
            .transcribe(&request(&base, "", "audio/ogg", &[9_u8]))
            .await
            .unwrap();
        assert_eq!(reply.text, "local");
        assert_eq!(seen.lock().unwrap()[0].authorization, None);
        task.abort();
    }

    #[tokio::test]
    async fn failed_statuses_map_to_the_shared_error_vocabulary() {
        let (base, task) = fake_provider(|_| async {
            status_response(
                StatusCode::UNAUTHORIZED,
                r#"{"error":{"message":"bad key"}}"#,
            )
        })
        .await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Unauthorized { status: 401, ref detail } if detail.contains("bad key")
        ));
        task.abort();

        let (base, task) = fake_provider(|_| async {
            Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header(CONTENT_TYPE, "application/json")
                .header("retry-after", "2")
                .body(Body::from(r#"{"error":{"message":"slow down"}}"#))
                .unwrap()
        })
        .await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::RateLimited {
                status: 429,
                retry_after: Some(delay),
                ..
            } if delay == Duration::from_secs(2)
        ));
        task.abort();

        let (base, task) =
            fake_provider(|_| async { status_response(StatusCode::INTERNAL_SERVER_ERROR, "oops") })
                .await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Server { status: 500, .. }));
        task.abort();

        let (base, task) = fake_provider(|_| async {
            status_response(
                StatusCode::BAD_REQUEST,
                r#"{"error":{"message":"unsupported model"}}"#,
            )
        })
        .await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Request { status: 400, ref detail, .. } if detail.contains("unsupported model")
        ));
        task.abort();
    }

    #[tokio::test]
    async fn malformed_and_oversized_replies_are_protocol_errors() {
        let (base, task) = fake_provider(|_| async { json_response("not json") }).await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol { .. }));
        task.abort();

        let (base, task) = fake_provider(|_| async { json_response(r#"{"usage":{}}"#) }).await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol { .. }));
        task.abort();

        let (base, task) = fake_provider(|_| async { json_response(r#"{"text":42}"#) }).await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol { .. }));
        task.abort();

        let oversized = format!("{{\"text\":\"{}\"}}", "a".repeat(super::MAX_RESPONSE_BYTES));
        let (base, task) = fake_provider(move |_| {
            let oversized = oversized.clone();
            async move { json_response(&oversized) }
        })
        .await;
        let error = client()
            .transcribe(&request(&base, "sk-test", "audio/webm", &[1_u8]))
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol { .. }));
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_and_unknown_media_are_refused_before_any_request() {
        let client = client();
        let mut anthropic = request("http://127.0.0.1:1/v1", "sk-test", "audio/webm", &[1_u8]);
        anthropic.protocol = ProviderProtocol::AnthropicMessages;
        assert!(matches!(
            client.transcribe(&anthropic).await,
            Err(ModelError::Request { status: 400, .. })
        ));

        let unsupported = request("http://127.0.0.1:1/v1", "sk-test", "video/mp4", &[1_u8]);
        assert!(matches!(
            client.transcribe(&unsupported).await,
            Err(ModelError::Request { status: 400, ref detail, body })
                if detail.contains("not supported") && body.is_empty()
        ));
    }

    #[test]
    fn accepted_media_types_map_to_filenames_and_content_types() {
        for (media, file, content) in [
            ("audio/webm", "audio.webm", "audio/webm"),
            ("audio/webm;codecs=opus", "audio.webm", "audio/webm"),
            ("AUDIO/MP4", "audio.mp4", "audio/mp4"),
            ("audio/m4a", "audio.m4a", "audio/mp4"),
            ("audio/x-m4a", "audio.m4a", "audio/mp4"),
            ("audio/wav", "audio.wav", "audio/wav"),
            ("audio/x-wav", "audio.wav", "audio/wav"),
            ("audio/wave", "audio.wav", "audio/wav"),
            ("audio/mpeg", "audio.mp3", "audio/mpeg"),
            ("audio/mp3", "audio.mp3", "audio/mpeg"),
            ("audio/ogg", "audio.ogg", "audio/ogg"),
            ("audio/aac", "audio.aac", "audio/aac"),
        ] {
            assert_eq!(recording_media(media), Some((file, content)), "{media:?}");
        }
        for media in ["video/mp4", "audio/flac", "text/plain", ""] {
            assert_eq!(recording_media(media), None, "{media:?}");
        }
    }

    #[tokio::test]
    async fn openai_responses_protocol_reuses_the_transcription_endpoint() {
        let (base, task) = fake_provider(|_| async {
            json_response(r#"{"text":"responses","usage":{"type":"duration","seconds":1}}"#)
        })
        .await;
        let mut responses = request(&base, "sk-test", "audio/mp4", &[1_u8]);
        responses.protocol = ProviderProtocol::OpenAiResponses;
        let reply = client().transcribe(&responses).await.unwrap();
        assert_eq!(reply.text, "responses");
        assert_eq!(reply.audio_milliseconds, Some(1_000));
        task.abort();
    }
}
