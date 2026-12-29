//! Speech over OpenAI-compatible endpoints: transcription in, synthesis out.
//!
//! One transcription request posts the recording's original bytes as multipart
//! form data and normalizes the reply into the shared usage vocabulary. One
//! synthesis request posts the text and hands the Provider's audio back as a
//! stream. Neither has a retry loop: the caller decides whether a failed call
//! is attempted again. The `realtime` module speaks the same two roles over a
//! live WebSocket instead.

use futures_util::StreamExt;
use neha::model::{CARTESIA_DEFAULT_VOICE, CARTESIA_VERSION};
use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use serde::Serialize;
use serde_json::Value;

use super::{ModelClient, ModelError};

mod realtime;
pub use realtime::{
    CosyVoiceRequest, CosyVoiceSession, RealtimeSttRequest, RealtimeSttSession, SttDialect,
    SttEagerness, SttEvent, SttTurnDetection, TtsEvent, default_cosyvoice_voice,
};
pub mod realtime_dialog;
pub use realtime_dialog::{
    RealtimeDialogEvent, RealtimeDialogRequest, RealtimeDialogSession, RealtimeToolDefinition,
    RealtimeToolOutputPart, RealtimeUsage,
};
mod ws;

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
    /// Whether to request `verbose_json` segment timestamps.
    pub timestamps: bool,
    /// Optional ISO-639-1 language hint passed to the Provider.
    pub language: Option<&'a str>,
    /// Optional context prompt for ambiguous words and names.
    pub prompt: Option<&'a str>,
}

/// One timed segment reported by a transcription Provider (`verbose_json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TranscriptSegment {
    /// Start offset from the beginning of the recording, in milliseconds.
    pub start_ms: u64,
    /// End offset from the beginning of the recording, in milliseconds.
    pub end_ms: u64,
    /// The text spoken during this segment.
    pub text: String,
}

/// A transcription reply normalized into the shared usage vocabulary.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscribeReply {
    /// The text the Provider transcribed.
    pub text: String,
    /// Token usage the Provider reported, when it reported any.
    pub usage: Usage,
    /// Audio duration the Provider reported in its `usage` or `duration`, when present.
    pub audio_milliseconds: Option<u64>,
    /// Detected or reported language code, when present.
    pub language: Option<String>,
    /// Timed segments reported by `verbose_json`, when present.
    pub segments: Vec<TranscriptSegment>,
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
        let mut form = reqwest::multipart::Form::new()
            .text("model", request.model.to_owned())
            .part("file", file);
        if request.timestamps {
            form = form
                .text("response_format", "verbose_json")
                .text("timestamp_granularities[]", "segment");
        }
        if let Some(language) = request.language.map(str::trim).filter(|s| !s.is_empty()) {
            form = form.text("language", language.to_owned());
        }
        if let Some(prompt) = request.prompt {
            form = form.text("prompt", prompt.to_owned());
        }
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

    /// Synthesizes one text through the Provider's `/audio/speech` endpoint
    /// and returns the audio as a stream.
    ///
    /// Only OpenAI-compatible protocols serve the endpoint. The request is
    /// attempted once: a refused or failed status comes back as a
    /// [`ModelError`] without a retry, and only a 2xx answer yields a stream.
    /// The stream runs on pools without a total timeout, so a long read-aloud
    /// is bounded by the Provider's own pace rather than the chat attempt
    /// budget; dropping it cancels the upstream request.
    pub async fn synthesize_stream(
        &self,
        request: SynthesizeRequest<'_>,
    ) -> Result<SynthesizeStream, ModelError> {
        match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {}
            ProviderProtocol::AnthropicMessages => {
                return Err(request_error(
                    "the Anthropic Messages protocol does not support speech synthesis",
                ));
            }
        }
        let url = format!("{}/audio/speech", request.base_url.trim_end_matches('/'));
        let mut builder = self
            .post_stream_for_scope(&url, request.provider_scope)?
            .json(&SpeechBody {
                model: request.model,
                input: request.input,
                response_format: request.format.as_str(),
                voice: request.voice,
            });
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
        // Some gateways answer a successful status with a JSON error body.
        // Handing those bytes to an audio decoder would play noise, so treat
        // a declared JSON success as a protocol mismatch before streaming.
        let json_content = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("application/json")
            });
        if json_content {
            return Err(protocol_error());
        }
        Ok(SynthesizeStream {
            format: request.format,
            response,
            first_chunk: None,
        })
    }

    /// Synthesizes one spoken script through Cartesia's HTTP `/tts/bytes`.
    ///
    /// The request uses Cartesia's own JSON shape and version header, streams
    /// the audio bytes in the requested format, and is attempted exactly once:
    /// a non-2xx refusal, a JSON/empty/invalid success body, or a mid-stream
    /// transport error is reported without a retry. Dropping the returned
    /// stream cancels the upstream response read.
    pub async fn synthesize_cartesia_stream(
        &self,
        request: SynthesizeRequest<'_>,
    ) -> Result<SynthesizeStream, ModelError> {
        match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {}
            ProviderProtocol::AnthropicMessages => {
                return Err(request_error(
                    "the Anthropic Messages protocol does not support speech synthesis",
                ));
            }
        }
        let url = format!("{}/tts/bytes", request.base_url.trim_end_matches('/'));
        let voice = request
            .voice
            .map(str::trim)
            .filter(|voice| !voice.is_empty())
            .unwrap_or(CARTESIA_DEFAULT_VOICE);
        let body = CartesiaSpeechBody {
            model_id: request.model,
            transcript: request.input,
            voice: CartesiaVoice { id: voice },
            output_format: CartesiaOutputFormat::for_format(request.format),
        };
        let mut builder = self
            .post_stream_for_scope(&url, request.provider_scope)?
            .header("Cartesia-Version", CARTESIA_VERSION)
            .json(&body);
        if !request.api_key.trim().is_empty() {
            builder = builder.bearer_auth(request.api_key);
        }
        let mut response = builder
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
        // A successful status carrying JSON, text, or an empty body is a
        // protocol mismatch, not audio; reject it before any audio reaches a
        // listener and without retrying.
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.trim().to_ascii_lowercase());
        let invalid_content_type = content_type
            .as_deref()
            .is_some_and(|value| value.contains("json") || value.starts_with("text/"));
        if invalid_content_type || response.content_length() == Some(0) {
            return Err(protocol_error());
        }
        // Read the first non-empty chunk so a chunked success that turns out
        // to be empty, or an undeclared JSON error object, is a protocol error
        // before the caller can write a ledger row or play audio. The rest of
        // the body stays streaming; the first chunk is replayed first.
        let first_chunk = loop {
            match response
                .chunk()
                .await
                .map_err(|error| super::transport_error(&error))?
            {
                Some(chunk) if chunk.is_empty() => continue,
                Some(chunk) => break chunk.to_vec(),
                None => return Err(protocol_error()),
            }
        };
        let trimmed: Vec<u8> = first_chunk
            .iter()
            .copied()
            .skip_while(u8::is_ascii_whitespace)
            .collect();
        if (trimmed.first() == Some(&b'{') || trimmed.first() == Some(&b'['))
            && serde_json::from_slice::<Value>(&trimmed).is_ok()
        {
            return Err(protocol_error());
        }
        Ok(SynthesizeStream {
            format: request.format,
            response,
            first_chunk: Some(first_chunk),
        })
    }
}

/// The audio container one synthesis asks the Provider for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechAudioFormat {
    /// Uncompressed 24 kHz 16-bit little-endian mono PCM, which a browser
    /// plays with the least delay because it needs no decoder.
    Pcm,
    /// MPEG audio, which every browser plays from a plain audio element.
    Mpeg,
}

impl SpeechAudioFormat {
    /// The `response_format` value the endpoint names.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pcm => "pcm",
            Self::Mpeg => "mp3",
        }
    }

    /// Parses the format name a speech request carries.
    #[must_use]
    pub fn from_request(value: &str) -> Option<Self> {
        match value {
            "pcm" => Some(Self::Pcm),
            "mp3" => Some(Self::Mpeg),
            _ => None,
        }
    }
}

/// One text-to-speech request to an OpenAI-compatible Provider.
pub struct SynthesizeRequest<'a> {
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
    /// The text to read aloud.
    pub input: &'a str,
    /// The Provider's voice name; `None` lets the Provider pick its default.
    pub voice: Option<&'a str>,
    /// The audio container to ask for.
    pub format: SpeechAudioFormat,
}

/// The JSON body of one synthesis request.
#[derive(Serialize)]
struct SpeechBody<'a> {
    model: &'a str,
    input: &'a str,
    response_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    voice: Option<&'a str>,
}

/// The JSON body of one Cartesia `/tts/bytes` request.
#[derive(Serialize)]
struct CartesiaSpeechBody<'a> {
    model_id: &'a str,
    transcript: &'a str,
    voice: CartesiaVoice<'a>,
    output_format: CartesiaOutputFormat,
}

#[derive(Serialize)]
struct CartesiaVoice<'a> {
    id: &'a str,
}

#[derive(Serialize)]
struct CartesiaOutputFormat {
    container: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    encoding: Option<&'static str>,
    sample_rate: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    bit_rate: Option<u32>,
}

impl CartesiaOutputFormat {
    fn for_format(format: SpeechAudioFormat) -> Self {
        match format {
            SpeechAudioFormat::Pcm => Self {
                container: "raw",
                encoding: Some("pcm_s16le"),
                sample_rate: 24_000,
                bit_rate: None,
            },
            SpeechAudioFormat::Mpeg => Self {
                container: "mp3",
                encoding: None,
                sample_rate: 24_000,
                bit_rate: Some(128_000),
            },
        }
    }
}

/// A successful synthesis reply whose audio streams on demand.
///
/// Only a 2xx answer yields a stream; a refused or failed request comes back
/// as a [`ModelError`] before any audio is read. The body is neither buffered
/// nor bounded by the chat attempt timeout, so a long read-aloud streams for
/// as long as the Provider keeps sending; dropping the stream cancels the
/// upstream request.
#[derive(Debug)]
pub struct SynthesizeStream {
    /// The audio container the Provider was asked for.
    pub format: SpeechAudioFormat,
    response: reqwest::Response,
    /// The first audio chunk read while validating a streaming reply.
    first_chunk: Option<Vec<u8>>,
}

impl SynthesizeStream {
    /// Consumes the reply into its audio chunks, in the order the Provider
    /// sent them, without buffering or re-framing.
    ///
    /// A transport failure while streaming is the last item, as an
    /// `io::Error` that ends the body for the HTTP caller.
    pub fn into_byte_stream(
        self,
    ) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static {
        let first = futures_util::stream::iter(
            self.first_chunk
                .into_iter()
                .map(Ok::<Vec<u8>, std::io::Error>),
        );
        let rest = self.response.bytes_stream().map(|chunk| match chunk {
            Ok(bytes) => Ok(bytes.to_vec()),
            Err(error) => Err(std::io::Error::other(super::transport_error(&error))),
        });
        first.chain(rest)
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
    if audio_milliseconds.is_none()
        && let Some(seconds) = value.get("duration").and_then(Value::as_f64)
        && seconds.is_finite()
        && seconds >= 0.0
    {
        audio_milliseconds = Some(round_milliseconds(seconds));
    }
    let language = value
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let segments = parse_segments(value.get("segments"));
    Ok(TranscribeReply {
        text,
        usage,
        audio_milliseconds,
        language,
        segments,
    })
}

/// Parses timed segments from a `verbose_json` transcription reply.
fn parse_segments(raw: Option<&Value>) -> Vec<TranscriptSegment> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let start = object.get("start").and_then(Value::as_f64)?;
            let end = object.get("end").and_then(Value::as_f64)?;
            if !start.is_finite() || !end.is_finite() || start < 0.0 || end < 0.0 {
                return None;
            }
            let text = object.get("text").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let start_ms = round_milliseconds(start);
            let end_ms = round_milliseconds(end).max(start_ms);
            Some(TranscriptSegment {
                start_ms,
                end_ms,
                text: text.to_owned(),
            })
        })
        .collect()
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::extract::State;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use futures_util::StreamExt;
    use tokio::net::TcpListener;
    use tokio::sync::Semaphore;

    use super::{
        SpeechAudioFormat, SynthesizeRequest, SynthesizeStream, TranscribeRequest, recording_media,
    };
    use crate::{ModelClient, ModelError, ProviderProtocol, ProviderScope, Usage};

    struct DropSignal(Arc<AtomicBool>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[derive(Clone, Debug)]
    struct Captured {
        authorization: Option<String>,
        content_type: String,
        cartesia_version: Option<String>,
        body: Vec<u8>,
    }

    impl Captured {
        fn body_text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }

        fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).expect("a JSON request body")
        }
    }

    async fn fake_endpoint<F, Fut>(
        route: &'static str,
        handler: F,
    ) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(Captured) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let app = Router::new().route(
            route,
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
                        cartesia_version: headers
                            .get("cartesia-version")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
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

    async fn fake_provider<F, Fut>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(Captured) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        fake_endpoint("/v1/audio/transcriptions", handler).await
    }

    /// A speech fake: it records each request and answers `200` with `chunks`
    /// in order, holding every chunk after the first until `release` gains a
    /// permit, so a reader that buffered the whole reply would never see the
    /// first chunk.
    async fn fake_speech_provider(
        chunks: Vec<Bytes>,
        release: Arc<Semaphore>,
    ) -> (
        Arc<Mutex<Vec<Captured>>>,
        String,
        tokio::task::JoinHandle<()>,
    ) {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_endpoint("/v1/audio/speech", move |captured| {
            let recorded = Arc::clone(&recorded);
            let chunks = chunks.clone();
            let release = Arc::clone(&release);
            async move {
                recorded.lock().unwrap().push(captured);
                let body = Body::from_stream(futures_util::stream::unfold(
                    (chunks.into_iter(), false, release),
                    |(mut chunks, held, release)| async move {
                        let chunk = chunks.next()?;
                        if held {
                            let _permit = Arc::clone(&release).acquire_owned().await;
                        }
                        Some((Ok::<_, std::io::Error>(chunk), (chunks, true, release)))
                    },
                ));
                Response::builder()
                    .header(CONTENT_TYPE, "application/octet-stream")
                    .body(body)
                    .unwrap()
            }
        })
        .await;
        (seen, base, task)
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
            timestamps: false,
            language: None,
            prompt: None,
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
    async fn transcription_requests_verbose_json_segments_and_language() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_provider(move |captured| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(captured);
                json_response(
                    r#"{
                        "text": "Good morning. Please open your books.",
                        "language": "english",
                        "duration": 4.25,
                        "segments": [
                            {"id": 0, "start": 0.0, "end": 1.5, "text": " Good morning. "},
                            {"id": 1, "start": 1.5, "end": 4.25, "text": "Please open your books."}
                        ]
                    }"#,
                )
            }
        })
        .await;
        let audio = [0xff_u8, 0xfb, 0x90, 0x00];
        let mut req = request(&base, "sk-test", "audio/mpeg", &audio);
        req.timestamps = true;
        req.language = Some("en");

        let reply = client().transcribe(&req).await.unwrap();
        assert_eq!(reply.text, "Good morning. Please open your books.");
        assert_eq!(reply.language.as_deref(), Some("english"));
        assert_eq!(reply.audio_milliseconds, Some(4250));
        assert_eq!(
            reply.segments,
            vec![
                super::TranscriptSegment {
                    start_ms: 0,
                    end_ms: 1500,
                    text: "Good morning.".to_owned(),
                },
                super::TranscriptSegment {
                    start_ms: 1500,
                    end_ms: 4250,
                    text: "Please open your books.".to_owned(),
                },
            ]
        );

        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let body = captured[0].body_text();
        assert!(
            body.contains("name=\"response_format\"\r\n\r\nverbose_json\r\n"),
            "{body}"
        );
        assert!(
            body.contains("name=\"timestamp_granularities[]\"\r\n\r\nsegment\r\n"),
            "{body}"
        );
        assert!(body.contains("name=\"language\"\r\n\r\nen\r\n"), "{body}");
        task.abort();
    }

    #[tokio::test]
    async fn transcription_includes_prompt_only_when_provided() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_provider(move |captured| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(captured);
                json_response(r#"{"text":"ok"}"#)
            }
        })
        .await;
        let audio = [1_u8, 2, 3];
        let client = client();

        client
            .transcribe(&request(&base, "sk-test", "audio/webm", &audio))
            .await
            .unwrap();
        let mut with_prompt = request(&base, "sk-test", "audio/webm", &audio);
        with_prompt.prompt = Some("Project Aurora, 语音");
        client.transcribe(&with_prompt).await.unwrap();

        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(
            !captured[0].body_text().contains("name=\"prompt\""),
            "no prompt field is sent by default: {}",
            captured[0].body_text()
        );
        let body = captured[1].body_text();
        assert!(
            body.contains("name=\"prompt\"\r\n\r\nProject Aurora, 语音\r\n"),
            "{body}"
        );
        task.abort();
    }

    #[test]
    fn parse_segments_drops_negative_or_empty_and_clamps_reversed_end() {
        let value = serde_json::json!([
            {"start": -1.0, "end": 0.5, "text": "Negative start"},
            {"start": 2.5, "end": 1.0, "text": "Reversed end"},
            {"start": 3.0, "end": 4.0, "text": "   "},
            {"start": "bad", "end": 5.0, "text": "Missing start"}
        ]);
        let segments = super::parse_segments(Some(&value));
        assert_eq!(
            segments,
            vec![super::TranscriptSegment {
                start_ms: 2500,
                end_ms: 2500,
                text: "Reversed end".to_owned(),
            }]
        );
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

    fn speech_request<'a>(base_url: &'a str, api_key: &'a str) -> SynthesizeRequest<'a> {
        SynthesizeRequest {
            base_url,
            api_key,
            model: "tts-1",
            provider: "test-provider",
            provider_scope: ProviderScope::Space,
            protocol: ProviderProtocol::ChatCompletions,
            input: "hello world",
            voice: None,
            format: SpeechAudioFormat::Pcm,
        }
    }

    fn cartesia_request<'a>(base_url: &'a str, api_key: &'a str) -> SynthesizeRequest<'a> {
        let mut request = speech_request(base_url, api_key);
        request.model = "sonic-3.6-2026-08-27";
        request
    }

    #[tokio::test]
    async fn synthesis_streams_the_audio_chunks_in_order_without_buffering() {
        let release = Arc::new(Semaphore::new(0));
        let (seen, base, task) = fake_speech_provider(
            vec![
                Bytes::from_static(&[1, 2, 3]),
                Bytes::from_static(&[4, 5]),
                Bytes::from_static(&[6]),
            ],
            Arc::clone(&release),
        )
        .await;

        let reply = client()
            .synthesize_stream(speech_request(&base, "sk-test"))
            .await
            .unwrap();
        assert_eq!(reply.format, SpeechAudioFormat::Pcm);
        let mut stream = reply.into_byte_stream();
        // The first chunk arrives while the Provider still holds the rest of
        // the body: the reply streams instead of waiting for the whole answer.
        let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the first chunk must stream before the body ends")
            .unwrap()
            .unwrap();
        assert_eq!(first, vec![1, 2, 3]);
        release.add_permits(1);
        let rest: Vec<Vec<u8>> =
            tokio::time::timeout(Duration::from_secs(5), stream.collect::<Vec<_>>())
                .await
                .expect("the held chunks arrive once released")
                .into_iter()
                .map(Result::unwrap)
                .collect();
        assert_eq!(rest, vec![vec![4, 5], vec![6]]);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].authorization.as_deref(), Some("Bearer sk-test"));
        assert!(
            seen[0].content_type.starts_with("application/json"),
            "unexpected content type: {}",
            seen[0].content_type
        );
        assert_eq!(
            seen[0].json(),
            serde_json::json!({
                "model": "tts-1",
                "input": "hello world",
                "response_format": "pcm",
            }),
            "an unset voice stays off the wire"
        );
        task.abort();
    }

    #[tokio::test]
    async fn synthesis_sends_the_requested_format_and_voice() {
        // One permit up front: nothing is held, so the body streams through.
        let (seen, base, task) = fake_speech_provider(
            vec![
                Bytes::from_static(&[0xff, 0xfb]),
                Bytes::from_static(&[0x90, 0x00]),
            ],
            Arc::new(Semaphore::new(1)),
        )
        .await;
        let mut request = speech_request(&base, "");
        request.format = SpeechAudioFormat::Mpeg;
        request.voice = Some("nova");
        request.input = "你好";
        let reply = client().synthesize_stream(request).await.unwrap();
        assert_eq!(reply.format, SpeechAudioFormat::Mpeg);
        let audio = audio_bytes(reply).await;
        assert_eq!(audio, vec![0xff, 0xfb, 0x90, 0x00]);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].authorization, None,
            "an empty key attaches no Authorization header"
        );
        assert_eq!(
            seen[0].json(),
            serde_json::json!({
                "model": "tts-1",
                "input": "你好",
                "response_format": "mp3",
                "voice": "nova",
            })
        );
        task.abort();
    }

    #[tokio::test]
    async fn failed_synthesis_statuses_map_to_the_shared_error_vocabulary() {
        let (base, task) = fake_endpoint("/v1/audio/speech", |_| async {
            status_response(
                StatusCode::UNAUTHORIZED,
                r#"{"error":{"message":"bad key"}}"#,
            )
        })
        .await;
        let error = client()
            .synthesize_stream(speech_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Unauthorized { status: 401, ref detail } if detail.contains("bad key")
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/audio/speech", |_| async {
            Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header(CONTENT_TYPE, "application/json")
                .header("retry-after", "3")
                .body(Body::from(r#"{"error":{"message":"slow down"}}"#))
                .unwrap()
        })
        .await;
        let error = client()
            .synthesize_stream(speech_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::RateLimited {
                status: 429,
                retry_after: Some(delay),
                ..
            } if delay == Duration::from_secs(3)
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/audio/speech", |_| async {
            status_response(StatusCode::INTERNAL_SERVER_ERROR, "oops")
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_stream(speech_request(&base, "sk-test"))
                .await
                .unwrap_err(),
            ModelError::Server { status: 500, .. }
        ));
        task.abort();

        // A plain 4xx stays a `Request` refusal, which is what a speech route
        // reads as "try the other audio format".
        let (base, task) = fake_endpoint("/v1/audio/speech", |_| async {
            status_response(
                StatusCode::BAD_REQUEST,
                r#"{"error":{"message":"pcm is not supported"}}"#,
            )
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_stream(speech_request(&base, "sk-test"))
                .await
                .unwrap_err(),
            ModelError::Request { status: 400, ref detail, .. }
                if detail.contains("pcm is not supported")
        ));
        task.abort();
    }

    #[tokio::test]
    async fn a_json_success_reply_is_a_protocol_mismatch_not_audio() {
        let (base, task) = fake_endpoint("/v1/audio/speech", |_| async {
            json_response(r#"{"error":{"message":"that voice is not available"}}"#)
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_stream(speech_request(&base, "sk-test"))
                .await
                .unwrap_err(),
            ModelError::Protocol { .. }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_synthesis_is_refused_before_any_request() {
        let mut anthropic = speech_request("http://127.0.0.1:1/v1", "sk-test");
        anthropic.protocol = ProviderProtocol::AnthropicMessages;
        assert!(matches!(
            client().synthesize_stream(anthropic).await,
            Err(ModelError::Request { status: 400, .. })
        ));
    }

    #[test]
    fn speech_format_names_round_trip() {
        for (format, name) in [
            (SpeechAudioFormat::Pcm, "pcm"),
            (SpeechAudioFormat::Mpeg, "mp3"),
        ] {
            assert_eq!(format.as_str(), name);
            assert_eq!(SpeechAudioFormat::from_request(name), Some(format));
        }
        for rejected in ["", " PCM", "wav", "opus", "mpeg"] {
            assert_eq!(
                SpeechAudioFormat::from_request(rejected),
                None,
                "{rejected:?}"
            );
        }
    }

    #[tokio::test]
    async fn openai_responses_protocol_reuses_the_speech_endpoint() {
        let (seen, base, task) =
            fake_speech_provider(vec![Bytes::from_static(&[9])], Arc::new(Semaphore::new(1))).await;
        let mut responses = speech_request(&base, "sk-test");
        responses.protocol = ProviderProtocol::OpenAiResponses;
        let reply = client().synthesize_stream(responses).await.unwrap();
        let audio = audio_bytes(reply).await;
        assert_eq!(audio, vec![9]);
        assert_eq!(seen.lock().unwrap().len(), 1);
        task.abort();
    }

    #[tokio::test]
    async fn cartesia_streams_pcm_with_its_headers_and_body() {
        let release = Arc::new(Semaphore::new(0));
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let chunks = vec![Bytes::from_static(&[1, 2, 3]), Bytes::from_static(&[4, 5])];
        let handler_release = Arc::clone(&release);
        let (base, task) = fake_endpoint("/v1/tts/bytes", move |captured| {
            let recorded = Arc::clone(&recorded);
            let chunks = chunks.clone();
            let release = Arc::clone(&handler_release);
            async move {
                recorded.lock().unwrap().push(captured);
                let body = Body::from_stream(futures_util::stream::unfold(
                    (chunks.into_iter(), false, release),
                    |(mut chunks, held, release)| async move {
                        let chunk = chunks.next()?;
                        if held {
                            let _permit = Arc::clone(&release).acquire_owned().await;
                        }
                        Some((Ok::<_, std::io::Error>(chunk), (chunks, true, release)))
                    },
                ));
                Response::builder()
                    .header(CONTENT_TYPE, "application/octet-stream")
                    .body(body)
                    .unwrap()
            }
        })
        .await;
        let reply = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-cartesia"))
            .await
            .unwrap();
        assert_eq!(reply.format, SpeechAudioFormat::Pcm);
        let mut stream = reply.into_byte_stream();
        let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the first Cartesia chunk streams before the body ends")
            .unwrap()
            .unwrap();
        assert_eq!(first, vec![1, 2, 3]);
        release.add_permits(1);
        let rest: Vec<Vec<u8>> =
            tokio::time::timeout(Duration::from_secs(5), stream.collect::<Vec<_>>())
                .await
                .expect("the held Cartesia chunk arrives")
                .into_iter()
                .map(Result::unwrap)
                .collect();
        assert_eq!(rest, vec![vec![4, 5]]);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].authorization.as_deref(), Some("Bearer sk-cartesia"));
        assert_eq!(seen[0].cartesia_version.as_deref(), Some("2026-08-14"));
        assert!(seen[0].content_type.starts_with("application/json"));
        assert_eq!(
            seen[0].json(),
            serde_json::json!({
                "model_id": "sonic-3.6-2026-08-27",
                "transcript": "hello world",
                "voice": {"id": neha::model::CARTESIA_DEFAULT_VOICE},
                "output_format": {
                    "container": "raw",
                    "encoding": "pcm_s16le",
                    "sample_rate": 24000,
                },
            })
        );
        task.abort();
    }

    #[tokio::test]
    async fn cartesia_requests_mp3_and_an_explicit_voice() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let (base, task) = fake_endpoint("/v1/tts/bytes", move |captured| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(captured);
                Response::builder()
                    .header(CONTENT_TYPE, "audio/mpeg")
                    .body(Body::from(vec![0xff, 0xfb]))
                    .unwrap()
            }
        })
        .await;
        let mut request = cartesia_request(&base, "sk-cartesia");
        request.format = SpeechAudioFormat::Mpeg;
        request.voice = Some("my-voice-id");
        request.input = "你好";
        let reply = client().synthesize_cartesia_stream(request).await.unwrap();
        assert_eq!(reply.format, SpeechAudioFormat::Mpeg);
        assert_eq!(audio_bytes(reply).await, vec![0xff, 0xfb]);
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen[0].json(),
            serde_json::json!({
                "model_id": "sonic-3.6-2026-08-27",
                "transcript": "你好",
                "voice": {"id": "my-voice-id"},
                "output_format": {
                    "container": "mp3",
                    "sample_rate": 24000,
                    "bit_rate": 128000,
                },
            })
        );
        task.abort();
    }

    #[tokio::test]
    async fn cartesia_error_details_read_top_level_fields_without_retry() {
        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            status_response(
                StatusCode::UNAUTHORIZED,
                r#"{"message":"bad key","error_code":"unauthorized"}"#,
            )
        })
        .await;
        let error = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Unauthorized { status: 401, ref detail } if detail.contains("bad key")
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            status_response(
                StatusCode::FORBIDDEN,
                r#"{"title":"forbidden title","error_code":"forbidden"}"#,
            )
        })
        .await;
        let error = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Unauthorized { status: 403, ref detail } if detail.contains("forbidden title")
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header(CONTENT_TYPE, "application/json")
                .header("retry-after", "3")
                .body(Body::from(
                    r#"{"title":"slow down","error_code":"rate_limited"}"#,
                ))
                .unwrap()
        })
        .await;
        let error = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::RateLimited {
                status: 429,
                retry_after: Some(delay),
                ref detail,
            } if delay == Duration::from_secs(3) && detail.contains("slow down")
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            status_response(StatusCode::BAD_REQUEST, r#"{"error_code":"invalid_voice"}"#)
        })
        .await;
        let error = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Request { status: 400, ref detail, .. } if detail.contains("invalid_voice")
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            status_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"message":"upstream exploded"}"#,
            )
        })
        .await;
        let error = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Server { status: 500, ref detail, .. } if detail.contains("upstream exploded")
        ));
        task.abort();
    }

    #[tokio::test]
    async fn cartesia_rejects_successful_json_text_and_empty_bodies() {
        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            json_response(r#"{"error":"not audio"}"#)
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
                .await,
            Err(ModelError::Protocol { .. })
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            Response::builder()
                .header(CONTENT_TYPE, "text/plain")
                .body(Body::from("not audio"))
                .unwrap()
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
                .await,
            Err(ModelError::Protocol { .. })
        ));
        task.abort();

        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            Response::builder()
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(Body::empty())
                .unwrap()
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
                .await,
            Err(ModelError::Protocol { .. })
        ));
        task.abort();

        // An undeclared JSON object on a 2xx is rejected as well.
        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            Response::builder()
                .body(Body::from(r#"{"error":"not audio"}"#))
                .unwrap()
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
                .await,
            Err(ModelError::Protocol { .. })
        ));
        task.abort();

        // A chunked 200 with no chunks is empty, not an empty audio reply.
        let (base, task) = fake_endpoint("/v1/tts/bytes", |_| async {
            Response::builder()
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(Body::from_stream(futures_util::stream::empty::<
                    Result<Bytes, std::io::Error>,
                >()))
                .unwrap()
        })
        .await;
        assert!(matches!(
            client()
                .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
                .await,
            Err(ModelError::Protocol { .. })
        ));
        task.abort();
    }

    #[tokio::test]
    async fn dropping_a_cartesia_stream_cancels_the_upstream_body() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let handler_cancelled = Arc::clone(&cancelled);
        let (base, task) = fake_endpoint("/v1/tts/bytes", move |_| {
            let cancelled = Arc::clone(&handler_cancelled);
            async move {
                let guard = DropSignal(cancelled);
                let stream =
                    futures_util::stream::unfold((guard, false), |(guard, sent)| async move {
                        if !sent {
                            Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from_static(&[1, 2])),
                                (guard, true),
                            ))
                        } else {
                            std::future::pending::<()>().await;
                            None
                        }
                    });
                Response::builder()
                    .header(CONTENT_TYPE, "application/octet-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        })
        .await;
        let reply = client()
            .synthesize_cartesia_stream(cartesia_request(&base, "sk-test"))
            .await
            .unwrap();
        let mut stream = reply.into_byte_stream();
        let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the first chunk arrives")
            .unwrap()
            .unwrap();
        assert_eq!(first, vec![1, 2]);
        drop(stream);
        let mut dropped = false;
        for _ in 0..50 {
            if cancelled.load(Ordering::SeqCst) {
                dropped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            dropped,
            "dropping the Cartesia stream cancels the upstream response body"
        );
        task.abort();
    }

    #[tokio::test]
    async fn cartesia_streaming_uses_the_strict_egress_policy() {
        let strict = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        })
        .unwrap();
        let error = strict
            .synthesize_cartesia_stream(cartesia_request("http://127.0.0.1:1/v1", "sk-test"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ModelError::Transport {
                kind: crate::TransportKind::Policy,
                ..
            }
        ));
    }

    /// Reads one reply to the end as the audio bytes it carried, in order.
    async fn audio_bytes(reply: SynthesizeStream) -> Vec<u8> {
        reply
            .into_byte_stream()
            .then(|chunk| async move { chunk.expect("a streamed audio chunk") })
            .collect::<Vec<Vec<u8>>>()
            .await
            .concat()
    }
}
