//! The provider-neutral Model vocabulary shared by the Bot loop and Model adapters.

use crate::computer::Picture;
use crate::error::ErrorCode;
use crate::surface::ThinkingLevel;
use crate::usage::Usage;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::Continuation;

/// The actionable text a non-vision Model reads in place of image pixels.
///
/// The Bot loop appends it once to a User turn whose image attachments were
/// omitted; the model adapters use the same sentence for a tool picture.
pub const NON_VISION_PICTURE_NOTE: &str = "[this Model does not read images]";

/// Returns the text a Model that reads no images reads in place of a picture.
///
/// The note is stated once per Message however many pictures it carried, and a
/// Message already carrying the note is returned unchanged, so a replay that
/// drops the same picture twice never repeats it. This is the one rule the
/// Model adapters and the loop's projection both use: a text-only Model must
/// always learn that a picture was omitted rather than never made, or it would
/// answer about an image it cannot see as if it had read it.
#[must_use]
pub fn non_vision_content(content: Option<&str>) -> String {
    match content {
        Some(text) if text.contains(NON_VISION_PICTURE_NOTE) => text.to_owned(),
        Some(text) if !text.is_empty() => format!("{text}\n{NON_VISION_PICTURE_NOTE}"),
        _ => NON_VISION_PICTURE_NOTE.to_owned(),
    }
}

/// The role of a Message sent to a Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The Space's instructions.
    System,
    /// A person's Message.
    User,
    /// A Bot's Message.
    Assistant,
    /// A tool's result.
    Tool,
}

/// How a Model serves the voice pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SpeechRole {
    /// Speech to text (dictation / realtime transcription).
    Transcribe,
    /// Text to speech (read-aloud / realtime speech).
    Synthesize,
}

/// The native full-duplex realtime dialog dialect a Model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RealtimeDialogKind {
    /// OpenAI's GA Realtime API (`gpt-realtime` family).
    OpenAiRealtime,
    /// DashScope Qwen-Omni-Realtime (`qwen*omni*realtime` family).
    DashScopeQwenOmni,
}

/// Classifies a Model identifier by the native realtime dialog family it
/// belongs to.
///
/// Recognizes `gpt-realtime`, `gpt-realtime-mini`, and their dated snapshot
/// variants, with an optional vendor prefix, plus `qwen*` Omni-Realtime
/// Models (such as `qwen3.5-omni-flash-realtime`) with an optional vendor
/// prefix or date suffix. Preview, ASR transcribers, Gemini, and
/// transcription Models stay unclassified; the transcription classifier runs
/// first in [`speech_role_for_name`] and realtime names never gain a STT/TTS
/// role there.
#[must_use]
pub fn realtime_dialog_kind_for_name(name: &str) -> Option<RealtimeDialogKind> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let model = lower.rsplit('/').next().unwrap_or(lower.as_str());
    let dated = |suffix: &str| {
        let bytes = suffix.as_bytes();
        bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[..4].iter().all(u8::is_ascii_digit)
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[8..].iter().all(u8::is_ascii_digit)
    };
    if let Some(rest) = model.strip_prefix("gpt-realtime") {
        if rest.is_empty() || rest == "-mini" || dated(rest.strip_prefix('-').unwrap_or_default()) {
            return Some(RealtimeDialogKind::OpenAiRealtime);
        }
        if let Some(suffix) = rest.strip_prefix("-mini-")
            && dated(suffix)
        {
            return Some(RealtimeDialogKind::OpenAiRealtime);
        }
        return None;
    }
    let tokens: Vec<&str> = model
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let qwen = tokens
        .first()
        .is_some_and(|token| token.starts_with("qwen"));
    let omni = tokens.contains(&"omni");
    let realtime = tokens.contains(&"realtime");
    let transcriber = tokens.iter().any(|token| {
        matches!(
            *token,
            "asr" | "stt" | "transcribe" | "transcription" | "transcriber"
        )
    });
    if qwen && omni && realtime && !transcriber {
        Some(RealtimeDialogKind::DashScopeQwenOmni)
    } else {
        None
    }
}

/// Whether a Model with these derived voice capabilities is voice-only and
/// must stay out of chat defaults, tool pickers, and STT/TTS candidate lists.
#[must_use]
pub fn is_voice_only_model(
    speech: Option<SpeechRole>,
    realtime: Option<RealtimeDialogKind>,
) -> bool {
    speech.is_some() || realtime.is_some()
}

/// The catalog vendor id for Cartesia.
pub const CARTESIA_VENDOR: &str = "cartesia";
/// The fixed Cartesia Sonic snapshot this Space ships.
pub const CARTESIA_DEFAULT_MODEL: &str = "sonic-3.6-2026-08-27";
/// Cartesia's default read-aloud voice (Skylar).
pub const CARTESIA_DEFAULT_VOICE: &str = "db6b0ed5-d5d3-463d-ae85-518a07d3c2b4";
/// The Cartesia HTTP API version header value.
pub const CARTESIA_VERSION: &str = "2026-08-14";

/// The HTTP text-to-speech API a synthesis Model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeechApi {
    /// OpenAI's `/audio/speech`.
    OpenAi,
    /// Cartesia's `/tts/bytes`.
    Cartesia,
}

impl SpeechApi {
    /// Returns the wire/display name of the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Cartesia => "cartesia",
        }
    }
}

/// Selects the HTTP synthesis API for one Model.
///
/// A `sonic-*` family name or a Cartesia Provider/metadata vendor uses
/// Cartesia's `/tts/bytes`; every other speech Model keeps the OpenAI
/// `/audio/speech` path. The selector is pure so the server, wire, and tests
/// agree without persisting another metadata field.
#[must_use]
pub fn tts_api_for(
    model_name: &str,
    vendor: Option<&str>,
    metadata_vendor: Option<&str>,
) -> SpeechApi {
    let lower = model_name.trim().to_ascii_lowercase();
    let sonic = lower.starts_with("sonic")
        || lower
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|token| token == "sonic");
    let cartesia_vendor = [vendor, metadata_vendor]
        .into_iter()
        .flatten()
        .any(|vendor| vendor.trim().eq_ignore_ascii_case(CARTESIA_VENDOR));
    if sonic || cartesia_vendor {
        SpeechApi::Cartesia
    } else {
        SpeechApi::OpenAi
    }
}

/// Classifies an explicit listing `type`/`model_type` value as a speech role.
///
/// Catalog and discovery listings may state what a Model does directly rather
/// than only encoding it in the identifier. Unknown or non-speech kinds return
/// `None`, leaving the name classifier to decide the fallback.
#[must_use]
pub fn speech_role_for_listing_type(kind: &str) -> Option<SpeechRole> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "transcription" | "transcribe" | "speech-to-text" | "stt" | "asr" => {
            Some(SpeechRole::Transcribe)
        }
        "speech" | "tts" | "text-to-speech" | "synthesis" => Some(SpeechRole::Synthesize),
        _ => None,
    }
}

/// Classifies a Model identifier by the speech role its name implies.
///
/// This is the single authority catalog seeding, discovery, and the voice
/// routes share. A realtime or live transcriber (see
/// [`streaming_transcribe_kind`]) is still a transcriber; the other realtime
/// and live families, and multimodal `audio` chat models without a speech
/// marker, are not classified.
#[must_use]
pub fn speech_role_for_name(name: &str) -> Option<SpeechRole> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if streaming_transcribe_kind(&lower).is_some() {
        return Some(SpeechRole::Transcribe);
    }
    if lower.contains("realtime") {
        return None;
    }
    let tokens: Vec<&str> = lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let has_token = |wanted: &str| tokens.contains(&wanted);
    if has_token("live") {
        return None;
    }
    if lower.contains("whisper")
        || lower.contains("transcrib")
        || lower.contains("asr")
        || lower.contains("speech-to-text")
        || lower.contains("sensevoice")
        || has_token("stt")
    {
        return Some(SpeechRole::Transcribe);
    }
    if has_token("tts")
        || has_token("speech")
        || has_token("sonic")
        || lower.contains("text-to-speech")
        || lower.contains("cosyvoice")
        || lower.contains("kokoro")
        || lower.contains("fish-speech")
    {
        return Some(SpeechRole::Synthesize);
    }
    None
}

/// The realtime transcription dialect a Model name implies.
///
/// A Model of this family transcribes a live audio stream over a WebSocket
/// rather than one finished recording. The dialect names the wire protocol
/// the Model client speaks; it is not a speech role, because some of these
/// Models also serve batch dictation (see [`streaming_only_transcribe`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamingTranscribeKind {
    /// OpenAI Realtime Transcription: the `gpt-4o-transcribe` family and
    /// `live` transcribers.
    OpenAiRealtime,
    /// DashScope Qwen3-ASR Realtime, such as `qwen3-asr-flash-realtime`.
    DashScopeQwenRealtime,
    /// Deepgram Nova streaming transcription (`/v1/listen`), such as
    /// `nova-3` and `nova-2`.
    DeepgramNova,
    /// Deepgram Flux conversational transcription (`/v2/listen`), such as
    /// `flux-general-en` and `flux-general-multi`.
    DeepgramFlux,
}

/// Classifies a Model identifier by the realtime transcription dialect its
/// name implies.
///
/// The match is case-insensitive and reads the whole name, so a Provider
/// prefix (`openai/gpt-4o-transcribe`) or a date suffix still resolves.
/// Anything that is not a realtime transcriber is `None`.
#[must_use]
pub fn streaming_transcribe_kind(name: &str) -> Option<StreamingTranscribeKind> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("qwen") && lower.contains("asr") && lower.contains("realtime") {
        return Some(StreamingTranscribeKind::DashScopeQwenRealtime);
    }
    let flux_token = lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token == "flux");
    let basename = lower.rsplit('/').next().unwrap_or(lower.as_str());
    // Flux STT models are `flux-general` / `flux-general-*`; Flux TTS voices
    // (`flux-<voice>-<lang>`) are not transcribers, even when Deepgram-scoped.
    // Bare `flux` (such as Black Forest Labs FLUX image models) is not a
    // transcriber unless explicitly Deepgram-scoped (`deepgram/flux`).
    let is_flux_general = basename == "flux-general" || basename.starts_with("flux-general-");
    let flux_tts = basename.starts_with("flux-") && !is_flux_general;
    if is_flux_general || (!flux_tts && lower.contains("deepgram") && flux_token) {
        return Some(StreamingTranscribeKind::DeepgramFlux);
    }
    // Other vendors also ship models named `nova-2...`/`nova-3...` (Amazon
    // Nova, for example), so only Deepgram's basename shapes count. A
    // catalog family suffix such as `-lite` or `-pro` is not a Deepgram Model.
    let nova_model = ["nova-2", "nova-3"].iter().any(|prefix| {
        let Some(rest) = basename.strip_prefix(prefix) else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        if rest.starts_with(|character: char| character.is_ascii_digit()) {
            return false;
        }
        rest.starts_with('-')
    });
    let catalog_nova = ["lite", "pro", "micro", "sonic"].iter().any(|family| {
        lower
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|token| token == *family)
    });
    if !flux_token
        && !catalog_nova
        && (nova_model || (lower.contains("deepgram") && lower.contains("nova")))
    {
        return Some(StreamingTranscribeKind::DeepgramNova);
    }
    let live = lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token == "live");
    if lower.contains("transcrib") && (lower.contains("gpt-4o") || live) {
        return Some(StreamingTranscribeKind::OpenAiRealtime);
    }
    None
}

/// Whether the Model transcribes live audio only, so the batch
/// `/audio/transcriptions` endpoint cannot serve it.
///
/// Such a Model cannot serve a plain HTTP transcription request, so the
/// request audience excludes it; dictation (`/api/voice/dictate`) and voice
/// conversations can still use it through a streaming session and the voice
/// configuration lists it for dictation. `gpt-4o-transcribe` and
/// `gpt-4o-mini-transcribe` read a finished recording over HTTP as well, so
/// they stay HTTP candidates; Deepgram Nova, Deepgram Flux, and `live`
/// transcribers have no HTTP fallback here.
#[must_use]
pub fn streaming_only_transcribe(name: &str) -> bool {
    if streaming_transcribe_kind(name).is_none() {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    !(lower.contains("gpt-4o-transcribe") || lower.contains("gpt-4o-mini-transcribe"))
}

/// The realtime synthesis dialect a Model name implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamingTtsKind {
    /// DashScope CosyVoice over the `run-task` WebSocket protocol.
    CosyVoice,
}

/// Classifies a Model identifier by the realtime synthesis dialect its name
/// implies; a Model the batch `/audio/speech` endpoint serves is `None`.
#[must_use]
pub fn streaming_tts_kind(name: &str) -> Option<StreamingTtsKind> {
    let lower = name.trim().to_ascii_lowercase();
    (lower.contains("cosyvoice")).then_some(StreamingTtsKind::CosyVoice)
}

/// A tool call a Model requested.
///
/// The arguments stay the raw JSON string the Model produced until the
/// Computer validates them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The identifier the Model gave the call.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The raw JSON arguments.
    pub arguments: String,
}

/// The normalized reasoning text a Provider exposed for one reply.
///
/// Provider-native signatures and encrypted thinking stay in [`Continuation`].
#[derive(Clone, Debug, PartialEq)]
pub struct ReasoningCapture {
    /// The plaintext reasoning, when the Provider exposed any.
    pub text: Option<String>,
    /// Whether the Provider hid some or all of the reasoning.
    pub redacted: bool,
}

/// One Message in a Model request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The role.
    pub role: Role,
    /// The text.
    pub content: Option<String>,
    /// The tool calls an assistant Message requested.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// The call a tool Message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// The pictures this Message carries for the Model to read.
    ///
    /// A tool result usually carries one screenshot; a User Message carries
    /// the pictures attached to the latest turn. Pictures reach the Model in
    /// the request only; they never return in a reply, and a record that
    /// replays a result does not read the pictures again.
    #[serde(skip)]
    pub pictures: Vec<Picture>,
    /// Provider-native assistant turn state (such as signed thinking blocks)
    /// retained across steps of the same Run so multi-step tool loops stay
    /// append-only and preserve KV prefix caching.
    #[serde(skip)]
    pub continuation: Option<Continuation>,
}

impl Message {
    /// Builds a Message of a role.
    #[must_use]
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            pictures: Vec::new(),
            continuation: None,
        }
    }

    /// Builds a system Message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }

    /// Builds a User Message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }

    /// Builds an assistant Message.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }

    /// Builds an assistant Message that requested tools.
    #[must_use]
    pub fn assistant_with_calls(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            pictures: Vec::new(),
            continuation: None,
        }
    }

    /// Attaches provider-native assistant continuation state to this Message.
    #[must_use]
    pub fn with_continuation(mut self, continuation: Option<Continuation>) -> Self {
        self.continuation = continuation;
        self
    }

    /// Attaches pictures for the Model to read to this Message.
    #[must_use]
    pub fn with_pictures(mut self, pictures: Vec<Picture>) -> Self {
        self.pictures = pictures;
        self
    }

    /// Builds a tool result Message.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::tool_result_with_picture(tool_call_id, content, None)
    }

    /// Builds a tool result Message that may carry one picture.
    #[must_use]
    pub fn tool_result_with_picture(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        picture: Option<Picture>,
    ) -> Self {
        Self::tool_result_with_pictures(tool_call_id, content, picture.into_iter().collect())
    }

    /// Builds a tool result Message that may carry several pictures.
    ///
    /// A screen read carries one; a document render carries one picture per
    /// rendered page or area. The pictures join the Message's picture list so
    /// a vision Model reads them beside the result.
    #[must_use]
    pub fn tool_result_with_pictures(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        pictures: Vec<Picture>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            pictures,
            continuation: None,
        }
    }
}

/// A tool the Model may call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// The tool's name.
    pub name: String,
    /// What the tool does.
    pub description: String,
    /// Its JSON schema.
    pub parameters: serde_json::Value,
}

/// Which web activity produced one recorded result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum WebActivityKind {
    /// A web search.
    Search,
    /// A page read.
    Fetch,
}

/// The most sources one recorded web activity keeps.
pub const MAX_WEB_ACTIVITY_SOURCES: usize = 20;
/// The most queries one recorded web search keeps.
pub const MAX_WEB_ACTIVITY_QUERIES: usize = 4;
/// The longest source title one recorded web activity keeps, in UTF-8 bytes.
pub const MAX_WEB_SOURCE_TITLE_BYTES: usize = 200;
/// The longest source snippet one recorded web activity keeps, in UTF-8 bytes.
pub const MAX_WEB_SOURCE_SNIPPET_BYTES: usize = 300;

/// One source a web activity returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct WebSource {
    /// The page title, or the URL when the Provider gave no title.
    pub title: String,
    /// The absolute http(s) URL of the source.
    pub url: String,
    /// The Provider's short excerpt, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snippet: Option<String>,
}

impl WebSource {
    /// Builds a source whose title and snippet stay inside the recorded caps.
    #[must_use]
    pub fn new(title: impl Into<String>, url: impl Into<String>, snippet: Option<String>) -> Self {
        Self {
            title: clip_bytes(&title.into(), MAX_WEB_SOURCE_TITLE_BYTES),
            url: url.into(),
            snippet: snippet.map(|snippet| clip_bytes(&snippet, MAX_WEB_SOURCE_SNIPPET_BYTES)),
        }
    }
}

/// The normalized record of one web search or page read.
///
/// Both the vendor-native server-side tools and the Space's own `web_search`
/// and `web_fetch` tools produce these records, so taint, review, and the
/// client's folded activity view read one shape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct WebActivityRecord {
    /// Which activity produced the record.
    pub kind: WebActivityKind,
    /// The queries a search ran, when it ran any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<String>,
    /// The URL a fetch read, when it read one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The sources the activity returned, in Provider order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<WebSource>,
}

impl WebActivityRecord {
    /// Records a web search and the sources it returned.
    #[must_use]
    pub fn search(queries: Vec<String>, sources: Vec<WebSource>) -> Self {
        Self {
            kind: WebActivityKind::Search,
            queries: queries
                .into_iter()
                .take(MAX_WEB_ACTIVITY_QUERIES)
                .map(|query| clip_bytes(&query, MAX_WEB_SOURCE_TITLE_BYTES))
                .collect(),
            url: None,
            sources: sources.into_iter().take(MAX_WEB_ACTIVITY_SOURCES).collect(),
        }
    }

    /// Records a page read and the sources it returned.
    #[must_use]
    pub fn fetch(url: impl Into<String>, sources: Vec<WebSource>) -> Self {
        Self {
            kind: WebActivityKind::Fetch,
            queries: Vec::new(),
            url: Some(url.into()),
            sources: sources.into_iter().take(MAX_WEB_ACTIVITY_SOURCES).collect(),
        }
    }
}

/// The vendor-native web tools one Model step enables.
///
/// A [`None`] on the request leaves the Provider's own behavior untouched, so
/// private calls never inherit a Run's search choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeWebSearchSpec {
    /// Whether the step enables the vendor's native web search.
    pub enable_search: bool,
    /// Whether the step enables the vendor's native URL read.
    pub enable_fetch: bool,
    /// The most native web calls one reply may make.
    pub max_uses: u32,
}

/// Structured reason why live web search is unavailable for a Run (when web
/// search is not explicitly turned off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebSearchUnavailable {
    /// The explicit search backend whose API key or base URL is missing, or
    /// `None` when Automatic / PreferNative resolved no search source.
    pub missing_provider: Option<crate::surface::WebSearchProviderKind>,
    /// Whether the acting User may configure web search in Settings -> Models
    /// themselves (Space Admin, or Member in a solo container when Personal
    /// Providers are enabled).
    pub can_configure: bool,
}

/// Clips text to a byte cap without splitting a character.
fn clip_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One request to a Model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRequest {
    /// The Messages, oldest first.
    pub messages: Vec<Message>,
    /// The tools the Model may call.
    pub tools: Vec<ToolSpec>,
    /// The largest reply in tokens, or `None` when the Model's output limit
    /// was not explicitly stated and the Provider should use its own default.
    pub max_output: Option<u32>,
    /// How much thought the Model should give this reply.
    pub thinking: Option<ThinkingLevel>,
    /// Provider-native state from the previous step.
    pub continuation: Option<Continuation>,
    /// Whether an empty reply is valid.
    pub allow_empty: bool,
    /// Whether the Model may call the offered tools.
    ///
    /// A private call that only reads text keeps the tools in its request so
    /// the Provider's cached prefix stays warm, and states here that no tool
    /// call may run. Public Protocols make this explicit on the wire.
    pub disable_tools: bool,
    /// The vendor-native web tools this step enables, when any.
    ///
    /// Only a conversational Run step that chose native search sets it;
    /// compaction, review, and assistance calls always pass `None`.
    pub native_web_search: Option<NativeWebSearchSpec>,
    /// Where the static prefix of the system instruction ends, in bytes, when
    /// the caller knows it.
    ///
    /// A protocol adapter may keep this stable prefix cached separately from
    /// trailing per-record sections; `None` sends the system instruction whole.
    pub static_system_bytes: Option<usize>,
}

/// One reply from a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelReply {
    /// The text, when the Model wrote one.
    pub content: Option<String>,
    /// The normalized reasoning, separate from provider-native state.
    pub reasoning: Option<ReasoningCapture>,
    /// The tools the Model requested.
    pub tool_calls: Vec<ToolCall>,
    /// The usage the Provider reported.
    pub usage: Usage,
    /// Provider-native state the next step may need.
    pub continuation: Option<Continuation>,
    /// The web searches and page reads the Provider ran inside this reply.
    pub web_activities: Vec<WebActivityRecord>,
}

/// The stable class of a failure that stopped a Run while answering.
///
/// The class lets a client explain the failure and suggest a next step in the
/// reader's language; the raw failure text stays in the Run's `error` for
/// diagnosis. A failure outside this vocabulary keeps its text alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "error.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunFailureCode {
    /// The reply reached the Model's single-response output limit.
    Truncated,
    /// The Provider filtered the reply.
    Filtered,
    /// The Provider's reply stream ended before the reply was complete.
    StreamEnded,
    /// The Model produced an empty reply where the Run had to answer.
    EmptyReply,
    /// The request was larger than the Model's context.
    ContextTooLong,
    /// The Provider rate-limited the call.
    RateLimited,
    /// The Provider rejected the Model's credential.
    AuthFailed,
    /// The Provider or its transport failed.
    ProviderUnavailable,
    /// The Provider rejected the request itself.
    RequestRejected,
    /// The Run or Provider attempt reached its usage budget.
    BudgetExceeded,
    /// A Space or Deployment quota refused the Model call.
    QuotaExceeded,
    /// The service stopped before an action's result could be confirmed, so
    /// the Run paused for the User to confirm continuing.
    Interrupted,
}

impl RunFailureCode {
    /// Returns the stable wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::Filtered => "filtered",
            Self::StreamEnded => "stream_ended",
            Self::EmptyReply => "empty_reply",
            Self::ContextTooLong => "context_too_long",
            Self::RateLimited => "rate_limited",
            Self::AuthFailed => "auth_failed",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::RequestRejected => "request_rejected",
            Self::BudgetExceeded => "budget_exceeded",
            Self::QuotaExceeded => "quota_exceeded",
            Self::Interrupted => "interrupted",
        }
    }
}

/// A Model call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFailure {
    /// The stable error code.
    pub code: ErrorCode,
    /// A message for the Bot to repeat.
    pub detail: String,
    /// The plain text generated before a truncated reply stopped.
    pub partial_text: Option<String>,
    /// The stable failure class a client can localize, when it is known.
    pub error_code: Option<RunFailureCode>,
    /// The usage the Provider reported for the failed call.
    ///
    /// Boxed so the failure keeps `Result<_, ModelFailure>` under the
    /// `result_large_err` lint threshold for the Model seam and its adapters.
    pub usage: Box<Usage>,
    /// Whether the Provider said the request was larger than its context.
    pub context_too_large: bool,
    /// Whether the Run budget stopped the call before a Provider attempt.
    pub budget_exceeded: bool,
    /// Whether a truncated reply had already begun streaming a tool call.
    pub truncated_tool_call: bool,
    /// The tool whose call was cut off at the output limit, when the protocol
    /// already received its name.
    ///
    /// It is consumed once by the in-run truncation retry to tailor its hint,
    /// and is never written to the record, logged, or copied into a failure
    /// detail.
    pub truncated_tool_name: Option<String>,
    /// The internal reasoning the reply had produced before the output limit
    /// cut it off, when the Provider reported it in plain text.
    ///
    /// It is consumed once by the in-run truncation retry, which shows the
    /// reasoning tail back to the Model so it need not start over. It is never
    /// written to the record, logged, or copied into a failure detail.
    pub partial_reasoning: Option<Box<str>>,
}

/// The Model seam the loop calls.
pub trait Model {
    /// Runs one Model call.
    fn complete(
        &self,
        request: ModelRequest,
    ) -> impl std::future::Future<Output = Result<ModelReply, ModelFailure>> + Send;

    /// Notifies any streaming reply sink (such as live voice TTS) that the
    /// previous attempt's streamed text was discarded and a retry is starting.
    fn reset_text_stream(&self) {}
}

#[cfg(test)]
mod tests {
    use super::{
        NON_VISION_PICTURE_NOTE, RealtimeDialogKind, SpeechApi, SpeechRole,
        StreamingTranscribeKind, StreamingTtsKind, is_voice_only_model, non_vision_content,
        realtime_dialog_kind_for_name, speech_role_for_name, streaming_only_transcribe,
        streaming_transcribe_kind, streaming_tts_kind, tts_api_for,
    };

    #[test]
    fn a_dropped_picture_states_its_absence_once_per_message() {
        assert_eq!(non_vision_content(None), NON_VISION_PICTURE_NOTE);
        assert_eq!(non_vision_content(Some("")), NON_VISION_PICTURE_NOTE);
        assert_eq!(
            non_vision_content(Some("42")),
            format!("42\n{NON_VISION_PICTURE_NOTE}")
        );
        // A Message that already says it keeps its own text: a replay that drops
        // the same picture twice must not repeat the note.
        let noted = format!("42\n{NON_VISION_PICTURE_NOTE}");
        assert_eq!(non_vision_content(Some(&noted)), noted);
    }

    #[test]
    fn speech_roles_follow_model_name_families() {
        for name in [
            "whisper-1",
            "whisper-large-v3",
            "whisper-large-v3-turbo",
            "gpt-4o-transcribe",
            "gpt-4o-mini-transcribe",
            "gpt-4o-transcribe-diarize",
            "gpt-live-transcribe",
            "gemini-3.5-transcribe",
            "qwen3-asr-flash",
            "qwen3-asr-flash-realtime",
            "nova-3",
            "deepgram/nova-3",
            "nova-2-general",
            "flux-general-en",
            "flux-general-multi",
            "deepgram/flux",
            "deepgram/flux-general-en",
            "stepaudio-2.5-asr",
            "FunAudioLLM/SenseVoiceSmall",
            "paraformer-v2-asr",
            "sherpa-stt",
            "stt-model",
        ] {
            assert_eq!(
                speech_role_for_name(name),
                Some(SpeechRole::Transcribe),
                "{name:?}"
            );
        }
        for name in [
            "tts-1",
            "tts-1-hd",
            "gpt-4o-mini-tts",
            "gpt-4o-tts",
            "gemini-2.5-flash-preview-tts",
            "cosyvoice-v2",
            "cosyvoice-v2-flash",
            "speech-02-hd",
            "kokoro-v1",
            "fish-speech-1.5",
            "model-text-to-speech",
            "flux-tts",
        ] {
            assert_eq!(
                speech_role_for_name(name),
                Some(SpeechRole::Synthesize),
                "{name:?}"
            );
        }
        for name in [
            "",
            "   ",
            "gpt-4o",
            "gpt-4o-audio-preview",
            "gpt-audio",
            "gpt-4o-mini-audio-preview",
            "gpt-realtime",
            "gpt-4o-realtime-preview",
            "gemini-2.0-flash-live-001",
            "gemini-2.5-flash-preview-native-audio-dialog",
            "qwen3-omni-flash",
            "gemini-2.5-pro",
            "claude-sonnet-4-6",
            "text-embedding-3-large",
            "nova chat",
            "flux",
            "FLUX",
            "black-forest-labs/flux",
            "flux-generalized",
            "flux-alexis-en",
            "flux-1",
        ] {
            assert_eq!(speech_role_for_name(name), None, "{name:?}");
        }

        // Case and surrounding whitespace are ignored.
        assert_eq!(
            speech_role_for_name("  GPT-4o-Transcribe "),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(
            speech_role_for_name("\tGemini-2.5-Flash-Preview-TTS\n"),
            Some(SpeechRole::Synthesize)
        );
        assert_eq!(
            speech_role_for_name("sonic-3.6-2026-08-27"),
            Some(SpeechRole::Synthesize)
        );
    }

    #[test]
    fn cartesia_models_select_the_cartesia_http_api() {
        assert_eq!(
            tts_api_for("sonic-3.6-2026-08-27", None, None),
            SpeechApi::Cartesia
        );
        assert_eq!(
            tts_api_for("cartesia/sonic-3", None, None),
            SpeechApi::Cartesia
        );
        assert_eq!(
            tts_api_for("custom-voice", Some("cartesia"), None),
            SpeechApi::Cartesia
        );
        assert_eq!(
            tts_api_for("custom-voice", None, Some("Cartesia")),
            SpeechApi::Cartesia
        );
        assert_eq!(
            tts_api_for("tts-1", Some("openai"), None),
            SpeechApi::OpenAi
        );
        assert_eq!(
            tts_api_for("custom-voice", Some("other"), Some("openai")),
            SpeechApi::OpenAi
        );
    }

    #[test]
    fn gpt_realtime_family_selects_the_openai_realtime_dialog_kind() {
        for name in [
            "gpt-realtime",
            "gpt-realtime-mini",
            "gpt-realtime-2025-08-28",
            "gpt-realtime-mini-2025-12-15",
            "openai/gpt-realtime",
            "openai/gpt-realtime-mini-2025-12-15",
            "  GPT-Realtime  ",
        ] {
            assert_eq!(
                realtime_dialog_kind_for_name(name),
                Some(RealtimeDialogKind::OpenAiRealtime),
                "{name:?}"
            );
        }
        for name in [
            "",
            "gpt-realtime-preview",
            "gpt-4o-realtime-preview",
            "gpt-realtime-transcribe",
            "gemini-2.5-flash-native-audio-dialog",
            "gpt-4o-mini-tts",
        ] {
            assert_eq!(realtime_dialog_kind_for_name(name), None, "{name:?}");
        }
        assert_eq!(speech_role_for_name("gpt-realtime"), None);
        assert!(is_voice_only_model(
            None,
            Some(RealtimeDialogKind::OpenAiRealtime)
        ));
        assert!(is_voice_only_model(Some(SpeechRole::Synthesize), None));
        assert!(is_voice_only_model(
            Some(SpeechRole::Synthesize),
            Some(RealtimeDialogKind::OpenAiRealtime)
        ));
        assert!(is_voice_only_model(
            None,
            Some(RealtimeDialogKind::DashScopeQwenOmni)
        ));
    }

    #[test]
    fn qwen_omni_realtime_selects_the_dashscope_realtime_dialog_kind() {
        for name in [
            "qwen3.5-omni-flash-realtime",
            "Qwen/Qwen3.5-Omni-Flash-Realtime",
            "qwen3.5-omni-flash-realtime-2026-12-30",
            "dashscope/qwen3.5-omni-flash-realtime-2026-12-30",
            "qwen3-omni-flash-realtime",
            "  QWEN3.5-OMNI-FLASH-REALTIME  ",
        ] {
            assert_eq!(
                realtime_dialog_kind_for_name(name),
                Some(RealtimeDialogKind::DashScopeQwenOmni),
                "{name:?}"
            );
            assert_eq!(
                speech_role_for_name(name),
                None,
                "{name:?} is voice-only, not STT/TTS"
            );
        }
        for name in [
            "",
            "qwen3.5-omni-flash",
            "qwen3-omni-flash",
            "qwen3.5-omni-flash-realtime-transcribe",
            "qwen3-asr-flash-realtime",
            "Qwen/Qwen3-ASR-Flash-Realtime",
            "gemini-2.5-flash-native-audio-dialog",
        ] {
            assert_eq!(realtime_dialog_kind_for_name(name), None, "{name:?}");
        }
        assert_eq!(
            speech_role_for_name("qwen3-asr-flash-realtime"),
            Some(SpeechRole::Transcribe),
            "Qwen ASR realtime stays a streaming transcriber"
        );
    }

    #[test]
    fn streaming_kinds_name_the_realtime_dialects_only() {
        use StreamingTranscribeKind::{
            DashScopeQwenRealtime, DeepgramFlux, DeepgramNova, OpenAiRealtime,
        };

        for name in [
            "gpt-4o-transcribe",
            "gpt-4o-mini-transcribe",
            "gpt-4o-transcribe-2025-03-20",
            "openai/gpt-4o-transcribe",
            "gpt-live-transcribe",
            "GPT-4o-Transcribe",
        ] {
            assert_eq!(
                streaming_transcribe_kind(name),
                Some(OpenAiRealtime),
                "{name:?}"
            );
        }
        for name in ["qwen3-asr-flash-realtime", "Qwen3-ASR-Flash-Realtime"] {
            assert_eq!(
                streaming_transcribe_kind(name),
                Some(DashScopeQwenRealtime),
                "{name:?}"
            );
        }
        for name in [
            "nova-3",
            "nova-2",
            "NOVA-3",
            "Nova-2-General",
            "nova-3-general",
            "nova-2-phonecall",
            "deepgram/nova-3",
            "Deepgram/Nova-2",
            "deepgram/nova",
            "deepgram/nova-3-2025-01-01",
            "deepgram+nova",
            "nova-3-2024-12-11",
        ] {
            assert_eq!(
                streaming_transcribe_kind(name),
                Some(DeepgramNova),
                "{name:?}"
            );
        }
        for name in [
            "flux-general-en",
            "flux-general-multi",
            "FLUX-GENERAL-EN",
            "flux-general",
            "flux-general-en-2026-01-01",
            "deepgram/flux",
            "deepgram/flux-general-en",
            "deepgram/flux-general-multi",
            "deepgram:flux",
            "deepgram flux",
        ] {
            assert_eq!(
                streaming_transcribe_kind(name),
                Some(DeepgramFlux),
                "{name:?}"
            );
        }
        for name in [
            "",
            "  ",
            "whisper-1",
            "qwen3-asr-flash",
            "paraformer-realtime-v2",
            "nova",
            "nova-chat",
            "nova-30",
            "flux",
            "FLUX",
            "black-forest-labs/flux",
            "flux-generalized",
            "flux-1",
            "flux-alexis-en",
            "flux-tts",
            "flux-2",
            "deepgram/flux-tts",
            "deepgram/flux-alexis-en",
            "deepgram/flux-nova",
            "amazon/nova-2-lite-v1",
            "amazon.nova-2-lite-v1:0",
            "nova-2-pro-v1",
            "nova-3-lite",
            "deepgram/nova-2-lite-v1",
            "gpt-realtime",
            "gpt-4o-realtime-preview",
            "gemini-2.0-flash-live-001",
            "cosyvoice-realtime",
            "tts-live",
            "gpt-4o",
        ] {
            assert_eq!(streaming_transcribe_kind(name), None, "{name:?}");
        }

        // A realtime transcriber is a transcriber; the other realtime and
        // live families stay unclassified, and so does a TTS Model.
        assert_eq!(
            speech_role_for_name("qwen3-asr-flash-realtime"),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(
            speech_role_for_name("gpt-live-transcribe"),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(speech_role_for_name("nova-3"), Some(SpeechRole::Transcribe));
        assert_eq!(
            speech_role_for_name("deepgram/nova-3"),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(
            speech_role_for_name("flux-general-en"),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(
            speech_role_for_name("deepgram/flux"),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(speech_role_for_name("flux-alexis-en"), None);
        assert_eq!(
            speech_role_for_name("flux-tts"),
            Some(SpeechRole::Synthesize),
            "Flux TTS is a synthesizer, not a streaming transcriber"
        );
        assert!(is_voice_only_model(speech_role_for_name("nova-3"), None));
        assert!(is_voice_only_model(
            speech_role_for_name("flux-general-en"),
            None
        ));
        for name in [
            "gpt-realtime",
            "gpt-4o-realtime-preview",
            "cosyvoice-realtime",
        ] {
            assert_eq!(speech_role_for_name(name), None, "{name:?}");
        }
    }

    #[test]
    fn only_websocket_transcribers_are_streaming_only() {
        for name in [
            "gpt-4o-transcribe",
            "gpt-4o-mini-transcribe",
            "openai/gpt-4o-mini-transcribe",
            "whisper-1",
            "qwen3-asr-flash",
            "nova",
            "nova chat",
            "flux",
            "FLUX",
            "black-forest-labs/flux",
            "flux-generalized",
            "flux-alexis-en",
            "flux-tts",
            "flux-1",
            "gpt-4o",
            "",
        ] {
            assert!(!streaming_only_transcribe(name), "{name:?}");
        }
        for name in [
            "qwen3-asr-flash-realtime",
            "gpt-live-transcribe",
            "nova-3",
            "deepgram/nova-3",
            "NOVA-2",
            "deepgram/nova",
            "flux-general-en",
            "flux-general-multi",
            "deepgram/flux",
            "deepgram/flux-general-en",
            "FLUX-GENERAL",
        ] {
            assert!(streaming_only_transcribe(name), "{name:?}");
        }
    }

    #[test]
    fn cosyvoice_is_the_streaming_synthesizer() {
        for name in ["cosyvoice-v2", "cosyvoice-v2-flash", "CosyVoice-v1"] {
            assert_eq!(
                streaming_tts_kind(name),
                Some(StreamingTtsKind::CosyVoice),
                "{name:?}"
            );
        }
        for name in [
            "",
            "tts-1",
            "gpt-4o-mini-tts",
            "speech-02-hd",
            "qwen3-tts-realtime",
        ] {
            assert_eq!(streaming_tts_kind(name), None, "{name:?}");
        }
    }

    #[test]
    fn run_failure_code_serde_matches_as_str() {
        use super::RunFailureCode;

        let all = [
            RunFailureCode::Truncated,
            RunFailureCode::Filtered,
            RunFailureCode::StreamEnded,
            RunFailureCode::EmptyReply,
            RunFailureCode::ContextTooLong,
            RunFailureCode::RateLimited,
            RunFailureCode::AuthFailed,
            RunFailureCode::ProviderUnavailable,
            RunFailureCode::RequestRejected,
            RunFailureCode::BudgetExceeded,
            RunFailureCode::QuotaExceeded,
        ];
        for code in all {
            assert_eq!(
                serde_json::to_string(&code).unwrap(),
                format!("\"{}\"", code.as_str())
            );
            assert_eq!(
                serde_json::from_str::<RunFailureCode>(&format!("\"{}\"", code.as_str())).unwrap(),
                code
            );
        }
    }
}
