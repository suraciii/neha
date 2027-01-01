//! Voice input and read-aloud: speech Model discovery, transcription, and
//! speech synthesis endpoints.
//!
//! `GET /api/voice/config` lists the speech Models the signed-in Account may
//! use — transcription and synthesis separately — in the order the automatic
//! choice follows, and names each automatic pick. `POST /api/voice/transcribe`
//! sends one recording's original bytes to the chosen OpenAI-compatible
//! Provider, bills the call through the shared usage ledger, and optionally
//! tidies the transcript through the existing lightweight assist path. `POST
//! /api/voice/speech` reads one reply aloud: a long or code-bearing reply is
//! first rewritten into a spoken script, the text goes to the chosen Provider's
//! speech endpoint, and the audio streams back to the client byte for byte
//! once its ledger row is written. Nothing here transcodes audio, keeps a
//! transcript, or changes a Message.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::billing::{CallEstimate, UsageMeter as _};
use neha::error::ErrorCode;
use neha::flags::FeatureFlag;
use neha::id::Id;
use neha::model::{
    CARTESIA_DEFAULT_VOICE, RealtimeDialogKind, SpeechApi, SpeechRole, streaming_only_transcribe,
    streaming_transcribe_kind, tts_api_for,
};
use neha::surface::ProviderProtocol;
use neha::usage::{ModelPricing, ProviderScope, Usage};
use neha_model_client::{
    ModelError, SpeechAudioFormat, SynthesizeRequest, SynthesizeStream, TranscribeReply,
    TranscribeRequest,
};
use neha_record::billing::{DeploymentModelCatalog, RunUsageMeter, provider_label};
use neha_record::state::{ModelView, ProviderView, State as RecordState, StateAccess as _};
use neha_record::store::read::MessagePageQuery;
use neha_space_api::voice::{
    VoiceConfig, VoiceModelOption, VoiceRealtimeConfig, VoiceRealtimeModelOption, VoiceRoleConfig,
    VoiceSpeechApi, VoiceSpeechRequest, VoiceTranscribeResult,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assist_llm::{
    AssistKind, AssistPrompt, VOICE_POLISH_MAX_OUTPUT, VOICE_SPEECH_MAX_OUTPUT,
};
use crate::error::ApiError;
use crate::identity::Account;

use super::{Authed, SpaceServer};

/// The largest recording one transcription request may carry.
pub(crate) const MAX_VOICE_AUDIO_BYTES: usize = 25 * 1024 * 1024;

/// The largest JSON body one read-aloud request may carry.
pub(crate) const MAX_VOICE_SPEECH_BYTES: usize = 1024 * 1024;

/// The most characters of text one read-aloud request may carry.
pub(crate) const MAX_SPEECH_CHARS: usize = 4096;

/// The voice OpenAI's speech endpoints require when a client asks for no
/// particular voice.
const DEFAULT_SPEECH_VOICE: &str = "alloy";

/// OpenAI's built-in voice names. A device that saved one for an older TTS
/// Model must not send it to Cartesia, whose voice ids are different; the
/// server drops these defensively and falls back to Cartesia's default.
const OPENAI_BUILTIN_VOICES: &[&str] = &[
    "alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage",
    "shimmer", "verse",
];

/// The longest reply read aloud as written; a longer one is first rewritten
/// into a spoken script.
pub(crate) const SPEECH_SUMMARY_THRESHOLD: usize = 600;

/// The longest voice name one read-aloud request may select.
const MAX_SPEECH_VOICE_CHARS: usize = 64;

/// The longest recording duration one request may report, in milliseconds.
const MAX_DURATION_MILLISECONDS: u64 = 3_600_000;

/// The most names one transcript polish prompt carries.
const MAX_POLISH_NAMES: usize = 60;

/// The most Bots added to one transcript polish prompt.
const MAX_POLISH_BOTS: usize = 40;

/// The most characters one name contributes to a polish prompt.
const MAX_POLISH_NAME_CHARS: usize = 60;

/// The most characters all names of one polish prompt contribute together.
const MAX_POLISH_NAME_TOTAL_CHARS: usize = 1200;

/// The longest raw transcript the polish pass accepts.
///
/// A tidy-up is a rewrite; a longer transcript cannot fit the bounded assist
/// reply without risking truncation, so it keeps its raw text.
const MAX_POLISH_INPUT_CHARS: usize = 800;

/// How many recent Chat Messages supply dictation context terms (three turns).
const CONTEXT_HISTORY_MESSAGES: usize = 6;

/// The most context terms one prompt carries.
const MAX_CONTEXT_TERMS: usize = 30;

/// The most characters the joined context terms may occupy. Whisper accepts
/// 224 prompt tokens; 185 term characters stay within roughly 200 characters
/// after the prompt prefixes, conservatively bounding CJK input too.
const MAX_CONTEXT_TERMS_CHARS: usize = 185;

/// The longest one quoted, extracted, or known-name context term.
const MAX_CONTEXT_TERM_CHARS: usize = 48;

/// The most words one quoted or known-name term may have.
const MAX_CONTEXT_TERM_WORDS: usize = 5;

/// Common English function words that carry no dictation hotword value.
const CONTEXT_STOPWORDS: &[&str] = &[
    "about",
    "above",
    "after",
    "again",
    "against",
    "all",
    "also",
    "am",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "being",
    "below",
    "between",
    "both",
    "build",
    "but",
    "by",
    "can",
    "check",
    "could",
    "deploy",
    "did",
    "do",
    "does",
    "doing",
    "down",
    "during",
    "each",
    "explain",
    "expires",
    "few",
    "flow",
    "for",
    "from",
    "further",
    "had",
    "has",
    "have",
    "having",
    "he",
    "hello",
    "her",
    "here",
    "hers",
    "herself",
    "him",
    "himself",
    "his",
    "how",
    "i",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "itself",
    "just",
    "known",
    "left",
    "let",
    "like",
    "made",
    "make",
    "me",
    "meet",
    "more",
    "most",
    "my",
    "myself",
    "no",
    "nor",
    "not",
    "now",
    "of",
    "off",
    "okay",
    "on",
    "once",
    "only",
    "or",
    "other",
    "our",
    "ours",
    "ourselves",
    "out",
    "over",
    "own",
    "page",
    "please",
    "ready",
    "rotate",
    "run",
    "said",
    "same",
    "set",
    "share",
    "she",
    "should",
    "so",
    "some",
    "soon",
    "such",
    "tested",
    "than",
    "thank",
    "thanks",
    "that",
    "the",
    "their",
    "theirs",
    "them",
    "themselves",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "through",
    "to",
    "too",
    "under",
    "until",
    "up",
    "use",
    "used",
    "uses",
    "using",
    "very",
    "version",
    "was",
    "we",
    "well",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "who",
    "whom",
    "why",
    "will",
    "with",
    "would",
    "yes",
    "you",
    "your",
    "yours",
    "yourself",
    "yourselves",
];

/// The static instruction for tidying a spoken transcript.
const POLISH_SYSTEM: &str = "You tidy a spoken transcript for a chat input box. Keep the \
speaker's language and meaning. Remove filler words and false starts, apply self-corrections, \
fix obvious punctuation, and correct clearly intended names from the Names and Context terms \
lists. Reply with only the tidied text.";

/// The static instruction for turning a reply into a spoken script.
const SPEECH_SUMMARY_SYSTEM: &str = "You rewrite a chat reply as a script to be read aloud by \
text-to-speech. Keep the reply's language. Keep every conclusion and key point in order, but \
drop code blocks, tables, links, and addresses. Use natural short sentences a listener can \
follow, with no Markdown. The Names list holds people, Bots, and Boards you may use to spell \
proper nouns; never read the list itself. Reply with only the spoken script.";

/// Projects ordered candidates into the wire shape of one speech role.
fn role_config(candidates: Vec<Candidate>) -> VoiceRoleConfig {
    let models: Vec<VoiceModelOption> = candidates.iter().map(Candidate::option).collect();
    let auto = models.first().cloned();
    VoiceRoleConfig {
        available: auto.is_some(),
        auto,
        models,
    }
}

/// One speech Model of one role the acting Account may call.
///
/// The type is shared with the voice conversation socket, which resolves the
/// same candidates and targets a dictation or a read-aloud does.
#[derive(Clone)]
pub(super) struct Candidate {
    model: ModelView,
    provider: ProviderView,
    protocol: ProviderProtocol,
    scope: ProviderScope,
    deployment: bool,
    role: SpeechRole,
}

impl Candidate {
    /// Projects the candidate into the wire option.
    fn option(&self) -> VoiceModelOption {
        let api = (self.role == SpeechRole::Synthesize).then(|| match self.tts_api() {
            SpeechApi::OpenAi => VoiceSpeechApi::OpenAi,
            SpeechApi::Cartesia => VoiceSpeechApi::Cartesia,
        });
        VoiceModelOption {
            provider_id: self.provider.id,
            provider_name: provider_display_name(&self.provider),
            provider_scope: self.scope,
            model_id: self.model.id,
            model: self.model.name.clone(),
            display_name: self
                .model
                .display_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| self.model.name.clone()),
            api,
            streaming_only: self.role == SpeechRole::Transcribe && self.live_only_transcription(),
        }
    }

    /// The HTTP synthesis API this candidate speaks; transcription ignores it.
    fn tts_api(&self) -> SpeechApi {
        tts_api_for(
            &self.model.name,
            self.provider.vendor.as_deref(),
            self.provider.metadata_vendor.as_deref(),
        )
    }

    /// Returns whether a realtime transcription session can feed this
    /// Model's audio as it arrives, rather than one recording at a time.
    pub(super) fn streams_transcription(&self) -> bool {
        streaming_transcribe_kind(&self.model.name).is_some()
    }

    /// Returns whether only a realtime session can feed this transcription
    /// Model, so the batch endpoint cannot serve a fallback recording.
    pub(super) fn live_only_transcription(&self) -> bool {
        streaming_only_transcribe(&self.model.name)
    }
}

/// One realtime dialog Model the acting Account may open a native Talker with.
///
/// Realtime dialog Models are derived from their names (see
/// [`RealtimeDialogKind`]) and never appear in the transcription or synthesis
/// candidate lists; they serve only the native Talker.
#[derive(Clone)]
pub(super) struct RealtimeCandidate {
    model: ModelView,
    provider: ProviderView,
    protocol: ProviderProtocol,
    scope: ProviderScope,
    deployment: bool,
}

impl RealtimeCandidate {
    /// The Model name at the Provider.
    pub(super) fn model_name(&self) -> &str {
        &self.model.name
    }

    /// Projects the candidate into the wire shape of the realtime summary.
    fn option(&self) -> VoiceRealtimeModelOption {
        VoiceRealtimeModelOption {
            provider_id: self.provider.id,
            provider_name: provider_display_name(&self.provider),
            provider_scope: self.scope,
            model_id: self.model.id,
            model: self.model.name.clone(),
            display_name: self
                .model
                .display_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| self.model.name.clone()),
        }
    }

    /// The speech candidate view used to resolve the Model's key and target.
    fn speech_candidate(&self) -> Candidate {
        Candidate {
            model: self.model.clone(),
            provider: self.provider.clone(),
            protocol: self.protocol,
            scope: self.scope,
            deployment: self.deployment,
            role: SpeechRole::Synthesize,
        }
    }
}

/// One resolved voice target and its billing identity.
///
/// Shared with the voice conversation socket, whose transcription and
/// synthesis calls bill through the same identity.
#[derive(Clone)]
pub(super) struct Target {
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) model_name: String,
    pub(super) provider_id: Id,
    pub(super) provider_label: String,
    pub(super) model_id: Id,
    pub(super) scope: ProviderScope,
    pub(super) protocol: ProviderProtocol,
    pub(super) tts_api: SpeechApi,
    pub(super) pricing: Option<ModelPricing>,
    /// The native realtime dialog dialect this target speaks, when it is a
    /// realtime Model; `None` for transcription and synthesis targets.
    pub(super) realtime_kind: Option<RealtimeDialogKind>,
}

/// The optional override and hints a transcription carries.
#[derive(Debug, Default, Deserialize)]
pub(super) struct TranscribeQuery {
    polish: Option<String>,
    duration_ms: Option<u64>,
    provider: Option<Id>,
    model: Option<Id>,
    model_name: Option<String>,
    chat: Option<Id>,
    timestamps: Option<String>,
    language: Option<String>,
    details: Option<String>,
}

/// One read-aloud request, validated.
struct SpeechRequest {
    text: String,
    bot_id: Option<Id>,
    message_id: Option<Id>,
    provider: Option<Id>,
    model: Option<Id>,
    voice: Option<String>,
    format: SpeechAudioFormat,
}

impl SpeechRequest {
    /// Parses and validates the request body.
    fn parse(body: Result<Bytes, BytesRejection>) -> Result<Self, ApiError> {
        let bytes = match body {
            Ok(bytes) => bytes,
            Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    ErrorCode::InvalidArgument,
                    "the speech request is larger than 1 MiB",
                ));
            }
            Err(_) => {
                return Err(ApiError::invalid_argument(
                    "the speech request body could not be read",
                ));
            }
        };
        let body: VoiceSpeechRequest = serde_json::from_slice(&bytes).map_err(|_| {
            ApiError::invalid_argument("the speech request body is not a valid speech request")
        })?;
        Self::validate(body)
    }

    /// Validates every field and normalizes the text and voice.
    fn validate(body: VoiceSpeechRequest) -> Result<Self, ApiError> {
        let VoiceSpeechRequest {
            text,
            bot_id,
            message_id,
            provider,
            model,
            voice,
            format,
        } = body;
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::invalid_argument("the text to read is empty"));
        }
        if text.chars().count() > MAX_SPEECH_CHARS {
            return Err(ApiError::invalid_argument(
                "the text to read is longer than 4096 characters",
            ));
        }
        if text.contains('\0') {
            return Err(ApiError::invalid_argument(
                "the text to read contains a NUL character",
            ));
        }
        let format = match format.as_deref() {
            None => SpeechAudioFormat::Pcm,
            Some(format) => SpeechAudioFormat::from_request(format).ok_or_else(|| {
                ApiError::invalid_argument("the audio format must be either pcm or mp3")
            })?,
        };
        let voice = match voice.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(voice) if acceptable_voice(voice) => Some(voice.to_owned()),
            Some(_) => {
                return Err(ApiError::invalid_argument(
                    "the voice must be 1 to 64 characters of letters, digits, '_', '.', or '-'",
                ));
            }
        };
        let (provider, model) = match (provider, model) {
            (Some(provider), Some(model)) => (Some(provider), Some(model)),
            (None, None) => (None, None),
            _ => {
                return Err(ApiError::invalid_argument(
                    "a voice Model override needs both provider and model",
                ));
            }
        };
        Ok(Self {
            text: text.to_owned(),
            bot_id,
            message_id,
            provider,
            model,
            voice,
            format,
        })
    }
}

/// The text one read-aloud call speaks.
struct Spoken {
    text: String,
    /// Whether a Model rewrote the reply into a spoken script.
    summarized: bool,
}

/// Lists the speech Models the Account may use, in automatic order.
pub(super) async fn config(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<VoiceConfig>, ApiError> {
    let (transcribe, synthesize) = dictation_candidates(&server, account.id).await?;
    let transcribe = role_config(transcribe);
    let realtime = realtime_config(&server, &account).await?;
    Ok(Json(VoiceConfig {
        available: transcribe.available,
        auto: transcribe.auto,
        models: transcribe.models,
        tts: Some(role_config(synthesize)),
        realtime: Some(realtime),
    }))
}

/// Transcribes one recording and optionally tidies its transcript.
pub(super) async fn transcribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    headers: HeaderMap,
    query: Result<Query<TranscribeQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    {
        let context = server.command_context();
        crate::commands::admit_write_gate(&context, account.id, true).await?;
    }
    let voice_lock = server.voice_lock(account.id);
    let Ok(_in_flight) = voice_lock.try_lock() else {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "a voice transcription is already in progress; wait for it to finish",
        ));
    };
    execute_transcribe(
        &server, account.id, None, &headers, query, body, true, false,
    )
    .await
}

/// Transcribes one audio file for a Bot's Run, billed to its Acting User.
pub(super) async fn bot_transcribe(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    query: Result<Query<TranscribeQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let (token, _) = super::files::bot_bearer(&server, &headers).await?;
    let bot_name = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !super::files::bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        state
            .bots
            .get(&token.bot)
            .map(|bot| bot.name.clone())
            .unwrap_or_else(|| token.bot.to_string())
    };
    {
        let context = server.command_context();
        crate::commands::admit_write_gate(&context, token.acting, true).await?;
    }
    let permits = server.bot_transcribe_permits(token.acting);
    let Ok(_permit) = permits.try_acquire_owned() else {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many concurrent audio transcriptions; retry after one finishes",
        ));
    };
    execute_transcribe(
        &server,
        token.acting,
        Some((token.bot, bot_name, token.run)),
        &headers,
        query,
        body,
        false,
        true,
    )
    .await
}

/// Runs one HTTP speech-to-text request for a signed-in User or a Bot Run.
#[allow(clippy::too_many_arguments)]
async fn execute_transcribe(
    server: &Arc<SpaceServer>,
    acting: Id,
    bot: Option<(Id, String, Id)>,
    headers: &HeaderMap,
    query: Result<Query<TranscribeQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
    allow_polish: bool,
    include_metadata: bool,
) -> Result<Response, ApiError> {
    let media_type = normalize_content_type(headers)?;
    let bytes = recording_bytes(body)?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the voice request parameters are not valid"))?;
    let selection = match (query.provider, query.model, query.model_name.as_deref()) {
        (Some(provider), Some(model), None) => TranscribeSelection::Exact(provider, model),
        (None, None, None) => TranscribeSelection::Auto,
        (None, None, Some(name)) => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                TranscribeSelection::Auto
            } else {
                TranscribeSelection::ByName(trimmed.to_owned())
            }
        }
        (Some(_), None, None) | (None, Some(_), None) => {
            return Err(ApiError::invalid_argument(
                "a voice Model override needs both provider and model",
            ));
        }
        (Some(_), Some(_), Some(_)) | (Some(_), None, Some(_)) | (None, Some(_), Some(_)) => {
            return Err(ApiError::invalid_argument(
                "a voice Model override cannot combine model_name with provider or model",
            ));
        }
    };
    let duration_ms = query
        .duration_ms
        .unwrap_or(0)
        .min(MAX_DURATION_MILLISECONDS);
    let polish = allow_polish && query.polish.as_deref().is_some_and(flag_enabled);
    let timestamps = query.timestamps.as_deref().is_some_and(flag_enabled);
    let details =
        include_metadata || timestamps || query.details.as_deref().is_some_and(flag_enabled);
    // Request verbose_json whenever timestamps were asked for OR when an
    // external CLI/Bot caller sends no duration_ms hint, so minute-priced
    // Models (like whisper-1) report their duration for accurate billing.
    let request_verbose = timestamps || (details && query.duration_ms.is_none());
    let language = parse_language_hint(query.language.as_deref())?;
    let context_terms = if bot.is_none() {
        recent_context_terms(server, acting, query.chat).await
    } else {
        Vec::new()
    };
    let context_prompt = context_terms_prompt(&context_terms);
    let hints = TranscribeHints {
        language: language.as_deref(),
        prompt: context_prompt.as_deref(),
    };

    let candidates = candidates_for_role(server, acting, SpeechRole::Transcribe).await?;
    let auto_timestamps = matches!(selection, TranscribeSelection::Auto) && timestamps;
    let selected = choose_transcribe_candidates(candidates, selection, timestamps)?;
    let (target, meter, reservation, reply) = if auto_timestamps && selected.len() > 1 {
        transcribe_auto_with_timestamps(
            server,
            acting,
            bot.as_ref(),
            &selected,
            media_type,
            bytes.as_ref(),
            hints,
        )
        .await?
    } else {
        let candidate = selected
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::invalid_argument(NO_TRANSCRIPTION_MODEL))?;
        let target = resolve_target(server, &candidate, SpeechRole::Transcribe).await?;
        let meter = make_transcribe_meter(server, acting, &target, bot.as_ref());
        let reservation = reserve_transcribe_attempt(&meter, &target).await?;
        let reply = transcribe_dictation_http(
            server,
            &target,
            media_type,
            bytes.as_ref(),
            request_verbose,
            hints,
        )
        .await?;
        (target, meter, reservation, reply)
    };
    let TranscribeReply {
        text,
        usage,
        audio_milliseconds,
        language: detected_language,
        segments,
    } = reply;
    // The Provider's reported duration wins. A Provider that reports none is
    // billed from the bounded client duration, which the query already
    // clamped to one hour; the reservation above never used it.
    let billed_audio_ms = audio_milliseconds.unwrap_or(duration_ms);
    meter
        .record_transcription_attempt(0, usage, billed_audio_ms, None)
        .await;
    drop(reservation);

    // An empty transcript is a successful answer with no text: the Provider
    // call is billed, and the composer decides how to ask for another take.
    let raw_text = text.trim().to_owned();
    let (text, polished) = polish_if_requested(
        server,
        acting,
        query.chat,
        &raw_text,
        polish,
        &context_terms,
    )
    .await;
    tracing::info!(
        target: "neha::voice",
        event = "voice.transcribe",
        ok = true,
        provider_scope = target.scope.as_str(),
        model = %target.model_name,
        duration_ms = billed_audio_ms,
        polished,
        timestamps,
        segments = segments.len(),
        empty = raw_text.is_empty(),
        "voice transcription finished"
    );
    if !details {
        return Ok(Json(VoiceTranscribeResult { raw_text, text }).into_response());
    }
    let mut payload = serde_json::Map::new();
    payload.insert("raw_text".to_owned(), json!(raw_text));
    payload.insert("text".to_owned(), json!(text));
    payload.insert("model".to_owned(), json!(target.model_name));
    payload.insert("provider".to_owned(), json!(target.provider_label));
    if let Some(detected) = detected_language {
        payload.insert("language".to_owned(), json!(detected));
    }
    if let Some(ms) = audio_milliseconds {
        payload.insert("duration_ms".to_owned(), json!(ms));
    }
    if timestamps {
        payload.insert("segments".to_owned(), json!(segments));
    }
    Ok(Json(Value::Object(payload)).into_response())
}

/// How one transcription request picks its Model.
enum TranscribeSelection {
    Auto,
    Exact(Id, Id),
    ByName(String),
}

/// Validates an optional ISO-639 language hint (e.g. `en`, `zh`, `zh-CN`).
pub(super) fn parse_language_hint(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let valid = (2..=16).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic());
    if !valid {
        return Err(ApiError::invalid_argument(
            "the language code must be 2 to 16 ASCII letters, digits, or hyphens (for example en or zh)",
        ));
    }
    Ok(Some(value.to_owned()))
}

/// Ranks a speech-to-text Model by expected `verbose_json` segment-timestamp
/// support when `Auto` selection serves a `--timestamps` request.
///
/// Known Whisper-family models rank first (`0`), custom or unknown models stay
/// neutral (`1`), and models known to reject `verbose_json` (`gpt-4o-transcribe`
/// family) rank last (`2`). Sorting with this key is stable, so existing
/// Personal > Space > Deployment precedence holds within each tier.
fn timestamp_candidate_rank(model_name: &str) -> u8 {
    let lower = model_name.trim().to_ascii_lowercase();
    if lower.contains("whisper") {
        0
    } else if lower.contains("gpt-4o-transcribe")
        || lower.contains("gpt-4o-mini-transcribe")
        || lower.contains("gpt-transcribe")
    {
        2
    } else {
        1
    }
}

/// Selects one or more transcription candidates by exact `(provider, model)`
/// ids, by Model name, or automatically.
fn choose_transcribe_candidates(
    mut candidates: Vec<Candidate>,
    selection: TranscribeSelection,
    timestamps: bool,
) -> Result<Vec<Candidate>, ApiError> {
    match selection {
        TranscribeSelection::Auto => {
            if candidates.is_empty() {
                return Err(ApiError::invalid_argument(NO_TRANSCRIPTION_MODEL));
            }
            if timestamps {
                candidates.sort_by_key(|candidate| timestamp_candidate_rank(&candidate.model.name));
                Ok(candidates)
            } else {
                Ok(vec![choose_candidate(
                    candidates,
                    None,
                    NO_TRANSCRIPTION_MODEL,
                )?])
            }
        }
        TranscribeSelection::Exact(provider, model) => Ok(vec![choose_candidate(
            candidates,
            Some((provider, model)),
            NO_TRANSCRIPTION_MODEL,
        )?]),
        TranscribeSelection::ByName(wanted) => {
            let needle = wanted.to_ascii_lowercase();
            let matched = candidates
                .into_iter()
                .find(|candidate| {
                    candidate.model.name.trim().to_ascii_lowercase() == needle
                        || candidate
                            .model
                            .display_name
                            .as_deref()
                            .is_some_and(|display| display.trim().to_ascii_lowercase() == needle)
                })
                .ok_or_else(|| {
                    ApiError::invalid_argument(format!(
                        "the selected speech-to-text Model {wanted:?} is not available"
                    ))
                })?;
            Ok(vec![matched])
        }
    }
}

fn make_transcribe_meter(
    server: &Arc<SpaceServer>,
    acting: Id,
    target: &Target,
    bot: Option<&(Id, String, Id)>,
) -> RunUsageMeter {
    let meter = usage_meter(server, acting, target, SpeechRole::Transcribe);
    match bot {
        Some((bot_id, bot_name, run_id)) => {
            meter.with_bot(*bot_id, bot_name.clone()).with_run(*run_id)
        }
        None => meter,
    }
}

pub(super) async fn reserve_transcribe_attempt(
    meter: &RunUsageMeter,
    target: &Target,
) -> Result<Option<neha::billing::ReservationGuard>, ApiError> {
    meter
        .begin_attempt(CallEstimate {
            // An audio-priced reservation never trusts the client's hint: the
            // largest billable take is one hour, so a low hint cannot shrink
            // the in-flight reservation below the real charge.
            audio_milliseconds: MAX_DURATION_MILLISECONDS,
            ..CallEstimate::default()
        })
        .await
        .map_err(|detail| {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.transcribe",
                ok = false,
                error_kind = "quota",
                provider_scope = target.scope.as_str(),
                model = %target.model_name,
                "voice transcription refused by quota"
            );
            ApiError::quota(detail)
        })
}

/// Optional language and hotword prompt shared by both HTTP attempts.
#[derive(Clone, Copy)]
pub(super) struct TranscribeHints<'a> {
    pub(super) language: Option<&'a str>,
    pub(super) prompt: Option<&'a str>,
}

/// Tries `verbose_json` across Auto-selected candidates when timestamps were
/// requested, advancing only on format-rejection 400/422 responses, and falls
/// back once to plain transcription on the first candidate if none accept
/// `verbose_json`.
async fn transcribe_auto_with_timestamps(
    server: &Arc<SpaceServer>,
    acting: Id,
    bot: Option<&(Id, String, Id)>,
    candidates: &[Candidate],
    media_type: &str,
    audio: &[u8],
    hints: TranscribeHints<'_>,
) -> Result<
    (
        Target,
        RunUsageMeter,
        Option<neha::billing::ReservationGuard>,
        TranscribeReply,
    ),
    ApiError,
> {
    for candidate in candidates {
        let target = resolve_target(server, candidate, SpeechRole::Transcribe).await?;
        let meter = make_transcribe_meter(server, acting, &target, bot);
        let reservation = reserve_transcribe_attempt(&meter, &target).await?;
        let provider = target.provider_id.to_string();
        let request = TranscribeRequest {
            base_url: &target.base_url,
            api_key: &target.api_key,
            model: &target.model_name,
            provider: &provider,
            provider_scope: target.scope,
            protocol: target.protocol,
            media_type,
            audio,
            timestamps: true,
            language: hints.language,
            prompt: hints.prompt,
        };
        match server.model.transcribe(&request).await {
            Ok(reply) => return Ok((target, meter, reservation, reply)),
            Err(ModelError::Request {
                status: 400 | 422, ..
            }) => {
                drop(reservation);
                tracing::info!(
                    target: "neha::voice",
                    event = "voice.transcribe",
                    provider_scope = target.scope.as_str(),
                    model = %target.model_name,
                    "Auto timestamp transcription candidate refused verbose_json; trying next candidate"
                );
            }
            Err(error) => {
                let (api_error, kind, status) = voice_error(error, TRANSCRIPTION);
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.transcribe",
                    ok = false,
                    error_kind = kind,
                    status = status,
                    provider_scope = target.scope.as_str(),
                    model = %target.model_name,
                    "voice transcription failed"
                );
                return Err(api_error);
            }
        }
    }

    // No candidate accepted verbose_json; fall back once to plain transcription
    // on the first candidate so callers still receive the text.
    let first = candidates
        .first()
        .ok_or_else(|| ApiError::invalid_argument(NO_TRANSCRIPTION_MODEL))?;
    let target = resolve_target(server, first, SpeechRole::Transcribe).await?;
    let meter = make_transcribe_meter(server, acting, &target, bot);
    let reservation = reserve_transcribe_attempt(&meter, &target).await?;
    let provider = target.provider_id.to_string();
    let request = TranscribeRequest {
        base_url: &target.base_url,
        api_key: &target.api_key,
        model: &target.model_name,
        provider: &provider,
        provider_scope: target.scope,
        protocol: target.protocol,
        media_type,
        audio,
        timestamps: false,
        language: hints.language,
        prompt: hints.prompt,
    };
    let reply = server.model.transcribe(&request).await.map_err(|error| {
        let (api_error, kind, status) = voice_error(error, TRANSCRIPTION);
        tracing::warn!(
            target: "neha::voice",
            event = "voice.transcribe",
            ok = false,
            error_kind = kind,
            status = status,
            provider_scope = target.scope.as_str(),
            model = %target.model_name,
            "voice transcription failed"
        );
        api_error
    })?;
    Ok((target, meter, reservation, reply))
}

/// Transcribes one recording, falling back once from `verbose_json` timestamps
/// to plain transcription when the Provider rejects the verbose format.
async fn transcribe_with_fallback(
    server: &SpaceServer,
    target: &Target,
    provider: &str,
    media_type: &str,
    audio: &[u8],
    timestamps: bool,
    hints: TranscribeHints<'_>,
) -> Result<TranscribeReply, (ApiError, &'static str, Option<u16>)> {
    let build = |with_timestamps| TranscribeRequest {
        base_url: &target.base_url,
        api_key: &target.api_key,
        model: &target.model_name,
        provider,
        provider_scope: target.scope,
        protocol: target.protocol,
        media_type,
        audio,
        timestamps: with_timestamps,
        language: hints.language,
        prompt: hints.prompt,
    };
    match server.model.transcribe(&build(timestamps)).await {
        Ok(reply) => return Ok(reply),
        Err(ModelError::Request {
            status: 400..=499, ..
        }) if timestamps => {}
        Err(error) => return Err(voice_error(error, TRANSCRIPTION)),
    }
    tracing::info!(
        target: "neha::voice",
        event = "voice.transcribe",
        provider_scope = target.scope.as_str(),
        model = %target.model_name,
        "the Provider refused verbose_json timestamps; retrying plain transcription once"
    );
    server
        .model
        .transcribe(&build(false))
        .await
        .map_err(|error| voice_error(error, TRANSCRIPTION))
}

/// Sends one recording to the configured HTTP transcription endpoint with the
/// same verbose-to-plain retry rule as the HTTP dictation endpoint.
pub(super) async fn transcribe_dictation_http(
    server: &SpaceServer,
    target: &Target,
    media_type: &str,
    audio: &[u8],
    timestamps: bool,
    hints: TranscribeHints<'_>,
) -> Result<TranscribeReply, ApiError> {
    let provider = target.provider_id.to_string();
    transcribe_with_fallback(
        server, target, &provider, media_type, audio, timestamps, hints,
    )
    .await
    .map_err(|(api_error, kind, status)| {
        tracing::warn!(
            target: "neha::voice",
            event = "voice.transcribe",
            ok = false,
            error_kind = kind,
            status = status,
            provider_scope = target.scope.as_str(),
            model = %target.model_name,
            "voice transcription failed"
        );
        api_error
    })
}

/// Reads one reply aloud and streams the audio back.
///
/// The Account lock, validation, the spoken script, and the Provider request
/// all run before the handler returns; from then on only the audio streams,
/// so a listener who disconnects mid-way cancels the upstream read while the
/// ledger row written at the first byte stays.
pub(super) async fn speech(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    {
        let context = server.command_context();
        crate::commands::admit_write_gate(&context, account.id, true).await?;
    }
    let speech_lock = server.speech_lock(account.id);
    let Ok(_in_flight) = speech_lock.try_lock() else {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "a speech request is already in progress; wait for it to finish",
        ));
    };
    let request = SpeechRequest::parse(body)?;
    let bot = match request.bot_id {
        Some(bot) => Some(speakable_bot(&server, account.id, bot)?),
        None => None,
    };
    let bot_id = bot.as_ref().map(|(id, _)| *id);

    let candidates = candidates_for_role(&server, account.id, SpeechRole::Synthesize).await?;
    let candidate = choose_candidate(
        candidates,
        request.provider.zip(request.model),
        NO_SYNTHESIS_MODEL,
    )?;
    let target = resolve_target(&server, &candidate, SpeechRole::Synthesize).await?;

    let meter = usage_meter(&server, account.id, &target, SpeechRole::Synthesize);
    let meter = match bot {
        Some((bot, name)) => meter.with_bot(bot, name),
        None => meter,
    };
    // Admit the call before asking the assist Model for a spoken script: a
    // refused synthesis must not spend an assist call first. The raw reply is
    // a safe upper bound; the accepted script is what the ledger charges.
    let reservation = meter
        .begin_attempt(CallEstimate {
            tts_characters: u64::try_from(request.text.chars().count()).unwrap_or(u64::MAX),
            ..CallEstimate::default()
        })
        .await
        .map_err(|detail| {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.speech",
                ok = false,
                error_kind = "quota",
                provider_scope = target.scope.as_str(),
                model = %target.model_name,
                "voice speech refused by quota"
            );
            ApiError::quota(detail)
        })?;

    // A long or code-bearing reply becomes a spoken script. This only changes
    // the text sent to the Provider; the Message and the record stay.
    let spoken = speech_text(&server, account.id, &request.text).await;
    let chars = u64::try_from(spoken.text.chars().count()).unwrap_or(u64::MAX);

    let voice = speech_voice_for(target.tts_api, &target.model_name, request.voice.as_deref());
    let (stream, format) = match synthesize_with_format_fallback(
        &server,
        &target,
        &spoken.text,
        voice.as_deref(),
        request.format,
        true,
    )
    .await
    {
        Ok(synthesized) => synthesized,
        Err(error) => {
            let (api_error, kind, status) = voice_error(error, SYNTHESIS);
            tracing::warn!(
                target: "neha::voice",
                event = "voice.speech",
                ok = false,
                error_kind = kind,
                status = status,
                provider_scope = target.scope.as_str(),
                model = %target.model_name,
                "voice speech failed"
            );
            return Err(api_error);
        }
    };
    // The Provider accepted the text: the attempt is billed now, before the
    // first byte reaches the client, so a disconnect mid-stream cannot lose
    // the row. Dropping the reservation here releases the in-flight quota;
    // the stream itself holds no reservation.
    meter
        .record_speech_attempt(0, chars, Usage::default(), None)
        .await;
    drop(reservation);
    tracing::info!(
        target: "neha::voice",
        event = "voice.speech",
        ok = true,
        provider_scope = target.scope.as_str(),
        model = %target.model_name,
        format = format.as_str(),
        chars,
        summarized = spoken.summarized,
        bot_id = ?bot_id,
        message_id = ?request.message_id,
        "voice speech started"
    );
    Ok(audio_response(stream, format))
}

/// Who a candidate list serves.
///
/// One plain HTTP request serves transcribe/read-aloud, while dictation and a
/// voice conversation can also open a streaming STT session. The request
/// audience therefore excludes streaming-only Models; dictation and
/// conversation include them and prefer streaming transcription Models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Audience {
    /// Plain HTTP transcription and synthesis, one request each.
    Request,
    /// The dictation socket, which can use both HTTP-capable and
    /// streaming-only transcription Models.
    Dictation,
    /// A realtime voice conversation.
    Conversation,
}

/// Builds the ordered transcription and synthesis candidates from one read.
async fn all_candidates(
    server: &SpaceServer,
    account: Id,
) -> Result<(Vec<Candidate>, Vec<Candidate>), ApiError> {
    candidates_for(server, account, Audience::Request).await
}

/// Builds the ordered transcription and synthesis candidates one voice
/// conversation may use, from one read.
pub(super) async fn conversation_candidates(
    server: &SpaceServer,
    account: Id,
) -> Result<(Vec<Candidate>, Vec<Candidate>), ApiError> {
    candidates_for(server, account, Audience::Conversation).await
}

/// Builds the ordered transcription and synthesis candidates for dictation
/// and the voice configuration summary.
pub(super) async fn dictation_candidates(
    server: &SpaceServer,
    account: Id,
) -> Result<(Vec<Candidate>, Vec<Candidate>), ApiError> {
    candidates_for(server, account, Audience::Dictation).await
}

/// Resolves the HTTP transcription Model a conversation falls back to when
/// its realtime session cannot open or fails.
///
/// A realtime-only Model cannot serve `/audio/transcriptions`, so this asks
/// the plain-request audience for a separate Model; `None` means this Space
/// has no HTTP-capable transcription Model and the conversation must report
/// that there is no fallback instead of posting WAV audio to a live-only one.
pub(super) async fn http_transcription_target(
    server: &SpaceServer,
    account: Id,
) -> Result<Option<Target>, ApiError> {
    let (transcribe, _) = candidates_for(server, account, Audience::Request).await?;
    match choose_candidate(transcribe, None, "no speech-to-text Model is connected") {
        Ok(candidate) => Ok(Some(
            resolve_target(server, &candidate, SpeechRole::Transcribe).await?,
        )),
        Err(error) if error.code() == ErrorCode::InvalidArgument => Ok(None),
        Err(error) => Err(error),
    }
}

/// Builds the native realtime summary of `GET /api/voice/config`.
///
/// The summary is `available` only when both voice Labs flags are on for this
/// Account and a complete realtime candidate exists; listing the Models still
/// lets a reader see what the Space could offer once the flags are enabled.
/// OpenAI and DashScope Qwen-Omni candidates share the summary; reading the
/// configuration never reserves quota.
pub(super) async fn realtime_config(
    server: &SpaceServer,
    account: &Account,
) -> Result<VoiceRealtimeConfig, ApiError> {
    let context = server.command_context();
    let ruleset = context.deployment_flags();
    let enabled = |flag| {
        crate::commands::authority::evaluate_flag(context.state(), &ruleset, flag, account).enabled
    };
    let realtime_on = enabled(FeatureFlag::VoiceRealtime);
    let talker_on = enabled(FeatureFlag::VoiceLiveTalker);
    let candidates = realtime_candidates(server, account.id).await?;
    let models: Vec<VoiceRealtimeModelOption> =
        candidates.iter().map(RealtimeCandidate::option).collect();
    let available = realtime_on && talker_on && !models.is_empty();
    let auto = available.then(|| models[0].clone());
    Ok(VoiceRealtimeConfig {
        available,
        auto,
        models,
    })
}

/// Lists the realtime dialog Models one Account may use for the native Talker.
///
/// A candidate must be a native realtime dialog Model (OpenAI or DashScope
/// Qwen-Omni) on a Provider that serves speech, be enabled and reachable by
/// the Account, carry complete realtime pricing, and permit the Space to open
/// a tenant WebSocket (a configured tenant outbound proxy disables tenant WS).
/// Deployment Models run on Operator egress and are ordered after Personal and
/// Space Models.
pub(super) async fn realtime_candidates(
    server: &SpaceServer,
    account: Id,
) -> Result<Vec<RealtimeCandidate>, ApiError> {
    let catalog = crate::model::deployment::load_deployment_catalog(
        server.plane.delegated_models(),
        Some((&server.plane.identity, account)),
    )
    .await;
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let allow_personal = state.allow_personal_providers();
    let tenant_ws_allowed = server
        .command_context()
        .config()
        .policy
        .security
        .outbound_proxy
        .is_none();
    let mut candidates = Vec::new();
    for model in state.models.values() {
        if model.realtime.is_none() {
            continue;
        }
        if model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            == Some(false)
        {
            continue;
        }
        let Some(provider) = state.providers.get(&model.provider) else {
            continue;
        };
        if provider.enabled == Some(false) {
            continue;
        }
        let personal = provider.owner.is_some()
            || provider.scope == ProviderScope::Personal
            || model.scope == ProviderScope::Personal;
        let scope = if personal {
            if !allow_personal || provider.owner != Some(account) {
                continue;
            }
            ProviderScope::Personal
        } else {
            if provider.scope != ProviderScope::Space || model.scope == ProviderScope::Deployment {
                continue;
            }
            ProviderScope::Space
        };
        if !tenant_ws_allowed {
            continue;
        }
        let Some(protocol) = parse_protocol(provider) else {
            continue;
        };
        if !protocol.serves_speech()
            || !model
                .pricing
                .as_ref()
                .is_some_and(ModelPricing::has_complete_realtime_pricing)
        {
            continue;
        }
        candidates.push(RealtimeCandidate {
            model: model.clone(),
            provider: provider.clone(),
            protocol,
            scope,
            deployment: false,
        });
    }
    if let Some(catalog) = catalog.as_ref() {
        for model in &catalog.models {
            if model.realtime.is_none() {
                continue;
            }
            if model
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.enabled)
                == Some(false)
            {
                continue;
            }
            let Some(provider) = catalog
                .providers
                .iter()
                .find(|provider| provider.id == model.provider)
            else {
                continue;
            };
            if provider.enabled == Some(false) {
                continue;
            }
            if provider.owner.is_some() || model.scope == ProviderScope::Personal {
                continue;
            }
            let Some(protocol) = parse_protocol(provider) else {
                continue;
            };
            if !protocol.serves_speech()
                || !model
                    .pricing
                    .as_ref()
                    .is_some_and(ModelPricing::has_complete_realtime_pricing)
            {
                continue;
            }
            candidates.push(RealtimeCandidate {
                model: model.clone(),
                provider: provider.clone(),
                protocol,
                scope: ProviderScope::Deployment,
                deployment: true,
            });
        }
    }
    sort_realtime_candidates(&mut candidates);
    Ok(candidates)
}

/// Orders realtime candidates by scope, preferred dialog Model, and stable
/// tie-breakers.
fn sort_realtime_candidates(candidates: &mut [RealtimeCandidate]) {
    candidates.sort_by(|left, right| {
        scope_rank(left.scope)
            .cmp(&scope_rank(right.scope))
            .then_with(|| {
                realtime_preference_rank(&left.model.name)
                    .cmp(&realtime_preference_rank(&right.model.name))
            })
            .then_with(|| {
                left.model
                    .name
                    .trim()
                    .to_ascii_lowercase()
                    .cmp(&right.model.name.trim().to_ascii_lowercase())
            })
            .then_with(|| {
                provider_display_name(&left.provider)
                    .to_ascii_lowercase()
                    .cmp(&provider_display_name(&right.provider).to_ascii_lowercase())
            })
            .then_with(|| left.provider.id.cmp(&right.provider.id))
            .then_with(|| left.model.id.cmp(&right.model.id))
    });
}

/// Preferred native dialog Model names, in order, for the automatic choice.
fn realtime_preference_rank(name: &str) -> usize {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("gpt-realtime-mini") {
        1
    } else if lower.contains("gpt-realtime") {
        0
    } else {
        2
    }
}

/// Resolves the Provider key or Deployment runtime of one realtime candidate.
pub(super) async fn resolve_realtime_target(
    server: &SpaceServer,
    candidate: &RealtimeCandidate,
) -> Result<Target, ApiError> {
    resolve_target(
        server,
        &candidate.speech_candidate(),
        SpeechRole::Synthesize,
    )
    .await
}

/// The native realtime voice for one OpenAI session's explicit preference.
///
/// Only OpenAI's built-in voice names are passed to an OpenAI realtime
/// session; a TTS voice of another Provider (such as a Cartesia id) never
/// reaches it and the dialog defaults to `alloy`.
pub(super) fn realtime_voice(preference: Option<&str>) -> Option<&str> {
    preference.filter(|voice| OPENAI_BUILTIN_VOICES.contains(voice))
}

/// The native realtime voice for one session's kind and explicit preference.
///
/// OpenAI Models use [`realtime_voice`]; DashScope Qwen-Omni Models use the
/// adapter's default (`Tina`) and must never receive an OpenAI voice name.
pub(super) fn realtime_voice_for(
    kind: RealtimeDialogKind,
    preference: Option<&str>,
) -> Option<&str> {
    match kind {
        RealtimeDialogKind::OpenAiRealtime => realtime_voice(preference),
        RealtimeDialogKind::DashScopeQwenOmni => None,
    }
}

/// One transcription target selected for a streaming dictation, together
/// with the HTTP-capable target that serves its final recording when it does
/// not stream (or its live session fails).
pub(super) struct DictationPlan {
    pub(super) target: Target,
    pub(super) streaming: bool,
    pub(super) http_target: Option<Target>,
}

/// Resolves one dictation's selected speech-to-text target.
///
/// The candidate order includes Realtime STT Models so a live-only Model can
/// serve the socket; a live-only selection gets a separate HTTP-capable
/// fallback target from the plain-request audience.
pub(super) async fn resolve_dictation_plan(
    server: &SpaceServer,
    account: Id,
    stt_provider: Option<Id>,
    stt_model: Option<Id>,
) -> Result<DictationPlan, ApiError> {
    let selection = match (stt_provider, stt_model) {
        (Some(provider), Some(model)) => Some((provider, model)),
        (None, None) => None,
        _ => {
            return Err(ApiError::invalid_argument(
                "a voice Model override needs both provider and model",
            ));
        }
    };
    let (transcribe, _) = dictation_candidates(server, account).await?;
    let candidate = choose_candidate(transcribe, selection, NO_TRANSCRIPTION_MODEL)?;
    let streaming = candidate.streams_transcription();
    let live_only = candidate.live_only_transcription();
    let target = resolve_target(server, &candidate, SpeechRole::Transcribe).await?;
    let http_target = if streaming && live_only {
        http_transcription_target(server, account).await?
    } else {
        Some(target.clone())
    };
    Ok(DictationPlan {
        target,
        streaming,
        http_target,
    })
}

/// Builds both roles' ordered candidates for one audience from one read.
async fn candidates_for(
    server: &SpaceServer,
    account: Id,
    audience: Audience,
) -> Result<(Vec<Candidate>, Vec<Candidate>), ApiError> {
    let catalog = crate::model::deployment::load_deployment_catalog(
        server.plane.delegated_models(),
        Some((&server.plane.identity, account)),
    )
    .await;
    let state = server
        .plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    Ok((
        role_candidates(
            &state,
            catalog.as_ref(),
            account,
            SpeechRole::Transcribe,
            audience,
        ),
        role_candidates(
            &state,
            catalog.as_ref(),
            account,
            SpeechRole::Synthesize,
            audience,
        ),
    ))
}

/// Builds the ordered candidates of one speech role available to one Account.
async fn candidates_for_role(
    server: &SpaceServer,
    account: Id,
    role: SpeechRole,
) -> Result<Vec<Candidate>, ApiError> {
    let (transcribe, synthesize) = all_candidates(server, account).await?;
    Ok(match role {
        SpeechRole::Transcribe => transcribe,
        SpeechRole::Synthesize => synthesize,
    })
}

/// Lists, filters, and orders one role's Space, own Personal, and Deployment
/// Models.
fn role_candidates(
    state: &RecordState,
    catalog: Option<&DeploymentModelCatalog>,
    account: Id,
    role: SpeechRole,
    audience: Audience,
) -> Vec<Candidate> {
    let mut candidates = state_candidates(state, account, role, audience);
    if let Some(catalog) = catalog {
        candidates.extend(deployment_candidates(catalog, role, audience));
    }
    sort_candidates(&mut candidates, role, audience);
    candidates
}

/// Lists the Space and own Personal speech Models of one role a candidate
/// view may use.
fn state_candidates(
    state: &RecordState,
    account: Id,
    role: SpeechRole,
    audience: Audience,
) -> Vec<Candidate> {
    let allow_personal = state.allow_personal_providers();
    state
        .models
        .values()
        .filter_map(|model| {
            if !serves_audience(model, role, audience) {
                return None;
            }
            if model
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.enabled)
                == Some(false)
            {
                return None;
            }
            let provider = state.providers.get(&model.provider)?;
            if provider.enabled == Some(false) {
                return None;
            }
            let personal = provider.owner.is_some()
                || provider.scope == ProviderScope::Personal
                || model.scope == ProviderScope::Personal;
            let scope = if personal {
                if !allow_personal || provider.owner != Some(account) {
                    return None;
                }
                ProviderScope::Personal
            } else {
                if provider.scope != ProviderScope::Space
                    || model.scope == ProviderScope::Deployment
                {
                    return None;
                }
                ProviderScope::Space
            };
            let protocol = parse_protocol(provider)?;
            if !protocol.serves_speech() {
                return None;
            }
            Some(Candidate {
                model: model.clone(),
                provider: provider.clone(),
                protocol,
                scope,
                deployment: false,
                role,
            })
        })
        .collect()
}

/// Lists the Deployment speech Models of one role an Account may use.
fn deployment_candidates(
    catalog: &DeploymentModelCatalog,
    role: SpeechRole,
    audience: Audience,
) -> Vec<Candidate> {
    catalog
        .models
        .iter()
        .filter_map(|model| {
            if !serves_audience(model, role, audience) {
                return None;
            }
            if model
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.enabled)
                == Some(false)
            {
                return None;
            }
            let provider = catalog
                .providers
                .iter()
                .find(|provider| provider.id == model.provider)?;
            if provider.enabled == Some(false) {
                return None;
            }
            if provider.owner.is_some() || model.scope == ProviderScope::Personal {
                return None;
            }
            let protocol = parse_protocol(provider)?;
            if !protocol.serves_speech() {
                return None;
            }
            Some(Candidate {
                model: model.clone(),
                provider: provider.clone(),
                protocol,
                scope: ProviderScope::Deployment,
                deployment: true,
                role,
            })
        })
        .collect()
}

/// Returns whether one Model of a speech role may serve one audience.
///
/// Every caller takes the Models whose name implies the role. A Model only a
/// realtime transcription session can feed never serves a plain request:
/// dictation would otherwise pick a Model its HTTP call cannot use.
fn serves_audience(model: &ModelView, role: SpeechRole, audience: Audience) -> bool {
    if model.speech != Some(role) {
        return false;
    }
    role != SpeechRole::Transcribe
        || audience != Audience::Request
        || !streaming_only_transcribe(&model.name)
}

/// Parses one Provider's stored protocol name.
fn parse_protocol(provider: &ProviderView) -> Option<ProviderProtocol> {
    serde_json::from_value(Value::String(provider.protocol.clone())).ok()
}

/// Orders candidates by scope, the role's preferred Model names, and stable
/// tie-breakers.
fn sort_candidates(candidates: &mut [Candidate], role: SpeechRole, audience: Audience) {
    candidates.sort_by(|left, right| {
        scope_rank(left.scope)
            .cmp(&scope_rank(right.scope))
            // A conversation prefers a Model a realtime session can feed;
            // within that, the ordinary preference order stands.
            .then_with(|| realtime_rank(left, audience).cmp(&realtime_rank(right, audience)))
            .then_with(|| {
                preference_rank(&left.model.name, role)
                    .cmp(&preference_rank(&right.model.name, role))
            })
            .then_with(|| {
                left.model
                    .name
                    .trim()
                    .to_ascii_lowercase()
                    .cmp(&right.model.name.trim().to_ascii_lowercase())
            })
            .then_with(|| {
                provider_display_name(&left.provider)
                    .to_ascii_lowercase()
                    .cmp(&provider_display_name(&right.provider).to_ascii_lowercase())
            })
            .then_with(|| left.provider.id.cmp(&right.provider.id))
            .then_with(|| left.model.id.cmp(&right.model.id))
    });
}

/// Where one candidate sits relative to the Models a realtime session feeds.
fn realtime_rank(candidate: &Candidate, audience: Audience) -> u8 {
    match audience {
        Audience::Request => 0,
        Audience::Dictation | Audience::Conversation => {
            u8::from(!candidate.streams_transcription())
        }
    }
}

/// The scope priority of the automatic choice: Personal, then Space, then Deployment.
fn scope_rank(scope: ProviderScope) -> u8 {
    match scope {
        ProviderScope::Personal => 0,
        ProviderScope::Space => 1,
        ProviderScope::Deployment => 2,
    }
}

/// Preferred speech-to-text Model names, in order, for the automatic choice.
const VOICE_MODEL_PREFERENCE: &[&str] = &[
    "gpt-4o-transcribe",
    "gpt-4o-mini-transcribe",
    "whisper-large-v3-turbo",
    "whisper-large-v3",
    "qwen3-asr-flash",
    "funaudiollm/sensevoicesmall",
    "whisper-1",
];

/// Preferred text-to-speech Model names, in order, for the automatic choice.
///
/// `tts-1` also matches `tts-1-hd`; the name tie-break then puts the plain
/// Model first, so the list names both for clarity.
const TTS_MODEL_PREFERENCE: &[&str] = &[
    "gpt-4o-mini-tts",
    "tts-1",
    "tts-1-hd",
    "cosyvoice-v2",
    "cosyvoice-v1",
    "kokoro",
    "fish-speech-1.5",
    "speech-02-hd",
];

/// Ranks one Model name against the preferred families of its speech role.
fn preference_rank(name: &str, role: SpeechRole) -> usize {
    let preferred = match role {
        SpeechRole::Transcribe => VOICE_MODEL_PREFERENCE,
        SpeechRole::Synthesize => TTS_MODEL_PREFERENCE,
    };
    let lower = name.trim().to_ascii_lowercase();
    preferred
        .iter()
        .position(|wanted| lower.contains(wanted))
        .unwrap_or(usize::MAX)
}

/// Returns the label a Provider is shown and billed under.
///
/// An unnamed custom Provider falls back to its host and port, the same label
/// its usage ledger rows carry, rather than an opaque identifier.
fn provider_display_name(provider: &ProviderView) -> String {
    provider_label(provider)
}

/// The refusal of a transcription call without any usable Model.
const NO_TRANSCRIPTION_MODEL: &str =
    "no speech-to-text Model is connected; add one in Models settings";

/// The refusal of a read-aloud call without any usable Model.
const NO_SYNTHESIS_MODEL: &str =
    "no speech synthesis Model is connected; add one in Models settings";

/// Selects the requested or automatic candidate.
pub(super) fn choose_candidate(
    candidates: Vec<Candidate>,
    selection: Option<(Id, Id)>,
    missing_model: &'static str,
) -> Result<Candidate, ApiError> {
    match selection {
        Some((provider, model)) => candidates
            .into_iter()
            .find(|candidate| candidate.provider.id == provider && candidate.model.id == model)
            .ok_or_else(|| ApiError::invalid_argument("the selected voice Model is not available")),
        None => candidates
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::invalid_argument(missing_model)),
    }
}

/// Resolves the Provider key or Deployment runtime for one candidate.
pub(super) async fn resolve_target(
    server: &SpaceServer,
    candidate: &Candidate,
    role: SpeechRole,
) -> Result<Target, ApiError> {
    let service = service_for(role);
    if candidate.deployment {
        let (space_id, delegated) = server.plane.delegated_models().ok_or_else(|| {
            ApiError::unavailable("the Deployment hosted Model is unavailable; try again")
        })?;
        let runtime = delegated
            .resolve_runtime(space_id, candidate.model.id)
            .await
            .map_err(|_| {
                ApiError::unavailable("the Deployment hosted Model is unavailable; try again")
            })?
            .ok_or_else(|| {
                ApiError::invalid_argument("the Deployment hosted Model is not available")
            })?;
        let protocol = parse_protocol(&runtime.provider).ok_or_else(|| {
            ApiError::unavailable("the Deployment hosted Model is unavailable; try again")
        })?;
        if !protocol.serves_speech() {
            return Err(ApiError::invalid_argument(format!(
                "the Deployment hosted Model does not support {}",
                service.capability
            )));
        }
        let provider_label = provider_label(&runtime.provider);
        let tts_api = tts_api_for(
            &runtime.model.name,
            runtime.provider.vendor.as_deref(),
            runtime.provider.metadata_vendor.as_deref(),
        );
        return Ok(Target {
            base_url: runtime.provider.base_url,
            api_key: runtime.api_key,
            model_name: runtime.model.name,
            provider_id: runtime.provider.id,
            provider_label,
            model_id: runtime.model.id,
            scope: ProviderScope::Deployment,
            protocol,
            tts_api,
            pricing: runtime.model.pricing,
            realtime_kind: runtime.model.realtime,
        });
    }
    let api_key = match server.secrets.provider_key(candidate.provider.id).await {
        Ok(key) => key,
        Err(_) => {
            tracing::warn!(
                target: "neha::voice",
                event = service.event,
                ok = false,
                error_kind = "provider_key",
                provider_scope = candidate.scope.as_str(),
                model = %candidate.model.name,
                "the voice Model's Provider key could not be read"
            );
            return Err(ApiError::invalid_argument(
                "the voice Model's Provider key could not be read; check the Provider in Models settings",
            ));
        }
    };
    Ok(Target {
        base_url: candidate.provider.base_url.clone(),
        api_key,
        model_name: candidate.model.name.clone(),
        provider_id: candidate.provider.id,
        provider_label: provider_label(&candidate.provider),
        model_id: candidate.model.id,
        scope: candidate.scope,
        protocol: candidate.protocol,
        tts_api: candidate.tts_api(),
        pricing: candidate.model.pricing.clone(),
        realtime_kind: candidate.model.realtime,
    })
}

/// How one voice service names itself in refusals and logs.
pub(super) struct Service {
    pub(super) event: &'static str,
    pub(super) noun: &'static str,
    pub(super) capability: &'static str,
}

/// The transcription service in refusals and logs.
pub(super) const TRANSCRIPTION: &Service = &Service {
    event: "voice.transcribe",
    noun: "speech-to-text",
    capability: "transcription",
};

/// The speech synthesis service in refusals and logs.
pub(super) const SYNTHESIS: &Service = &Service {
    event: "voice.speech",
    noun: "speech synthesis",
    capability: "speech synthesis",
};

/// Returns how the speech service of one role names itself.
pub(super) fn service_for(role: SpeechRole) -> &'static Service {
    match role {
        SpeechRole::Transcribe => TRANSCRIPTION,
        SpeechRole::Synthesize => SYNTHESIS,
    }
}

/// Builds the usage meter of one voice call from its resolved target.
pub(super) fn usage_meter(
    server: &SpaceServer,
    acting: Id,
    target: &Target,
    role: SpeechRole,
) -> RunUsageMeter {
    let delegated = server
        .plane
        .delegated_models()
        .map(|(space_id, delegated)| (space_id, Arc::clone(delegated)));
    let space_id = delegated
        .as_ref()
        .map(|(space_id, _)| *space_id)
        .or_else(|| server.plane.space_id.parse::<Id>().ok());
    let delegated_models = delegated.map(|(_, delegated)| delegated);
    let mut meter = match role {
        SpeechRole::Transcribe => RunUsageMeter::transcribe(
            server.store.record(),
            server.expiry.clock(),
            delegated_models,
            space_id,
            acting,
            target.scope,
            target.provider_id,
            target.provider_label.clone(),
            target.model_id,
            target.model_name.clone(),
            target.pricing.clone(),
        ),
        SpeechRole::Synthesize => RunUsageMeter::speech(
            server.store.record(),
            server.expiry.clock(),
            delegated_models,
            space_id,
            acting,
            target.scope,
            target.provider_id,
            target.provider_label.clone(),
            target.model_id,
            target.model_name.clone(),
            target.pricing.clone(),
        ),
    };
    meter = meter
        .with_reservations(Arc::clone(&server.plane.quota_reservations))
        .with_unsynced_deployment(Arc::clone(&server.plane.unsynced_deployment))
        .with_subject_resolver(server.plane.identity.subject_resolver());
    if let Some(worker) = server.plane.worker_runtime.as_ref() {
        meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
    }
    meter
}

/// Builds the usage meter of one native realtime session.
///
/// The ledger rows reuse `UsageCallKind::Speech`, attribute the Acting User
/// and the Bot, carry no `run_id`, and price each response with the realtime
/// audio/text rates.
pub(super) fn realtime_usage_meter(
    server: &SpaceServer,
    acting: Id,
    target: &Target,
    bot: Id,
    bot_name: String,
) -> RunUsageMeter {
    let delegated = server
        .plane
        .delegated_models()
        .map(|(space_id, delegated)| (space_id, Arc::clone(delegated)));
    let space_id = delegated
        .as_ref()
        .map(|(space_id, _)| *space_id)
        .or_else(|| server.plane.space_id.parse::<Id>().ok());
    let delegated_models = delegated.map(|(_, delegated)| delegated);
    let mut meter = RunUsageMeter::realtime(
        server.store.record(),
        server.expiry.clock(),
        delegated_models,
        space_id,
        acting,
        target.scope,
        target.provider_id,
        target.provider_label.clone(),
        target.model_id,
        target.model_name.clone(),
        target.pricing.clone(),
    )
    .with_bot(bot, bot_name);
    meter = meter
        .with_reservations(Arc::clone(&server.plane.quota_reservations))
        .with_unsynced_deployment(Arc::clone(&server.plane.unsynced_deployment))
        .with_subject_resolver(server.plane.identity.subject_resolver());
    if let Some(worker) = server.plane.worker_runtime.as_ref() {
        meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
    }
    meter
}

/// Maps one Model client failure to the stable HTTP refusal vocabulary.
pub(super) fn voice_error(
    error: ModelError,
    service: &'static Service,
) -> (ApiError, &'static str, Option<u16>) {
    match error {
        ModelError::RateLimited { status, .. } => (
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                format!("the {} Provider is busy; try again shortly", service.noun),
            ),
            "rate_limited",
            Some(status),
        ),
        ModelError::Unauthorized { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                format!(
                    "the {} Provider rejected its credential; check the Provider in Models settings",
                    service.noun
                ),
            ),
            "unauthorized",
            Some(status),
        ),
        ModelError::Request { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                format!("the {} Provider refused the request", service.noun),
            ),
            "request",
            Some(status),
        ),
        ModelError::Server { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                format!("the {} Provider did not answer; try again", service.noun),
            ),
            "server",
            Some(status),
        ),
        ModelError::Transport { .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                format!("the {} Provider did not answer; try again", service.noun),
            ),
            "transport",
            None,
        ),
        ModelError::Protocol { .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                format!("the {} Provider did not answer; try again", service.noun),
            ),
            "protocol",
            None,
        ),
        other => {
            let status = other.http_status();
            (
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    ErrorCode::Unavailable,
                    format!("the {} Provider did not answer; try again", service.noun),
                ),
                "other",
                status,
            )
        }
    }
}

/// Synthesizes one spoken script, falling back from pcm to mp3 once.
///
/// Shared by read-aloud and the voice conversation's HTTP sentences. The
/// first request asks for `format`; when `format` is pcm, `allow_mp3` is true,
/// and the Provider refuses the format with a 4xx that is neither an
/// authorization nor a rate-limit refusal, the text is asked for once more as
/// `mp3` and the response names the format that was served. A request that
/// already asked for mp3, or a caller that did not advertise mp3 support, is
/// never retried.
pub(super) async fn synthesize_with_format_fallback(
    server: &SpaceServer,
    target: &Target,
    input: &str,
    voice: Option<&str>,
    format: SpeechAudioFormat,
    allow_mp3: bool,
) -> Result<(SynthesizeStream, SpeechAudioFormat), ModelError> {
    let provider = target.provider_id.to_string();
    let build = |format| SynthesizeRequest {
        base_url: &target.base_url,
        api_key: &target.api_key,
        model: &target.model_name,
        provider: &provider,
        provider_scope: target.scope,
        protocol: target.protocol,
        input,
        voice,
        format,
    };
    let result = match target.tts_api {
        SpeechApi::Cartesia => server.model.synthesize_cartesia_stream(build(format)).await,
        SpeechApi::OpenAi => server.model.synthesize_stream(build(format)).await,
    };
    match result {
        Ok(stream) => return Ok((stream, format)),
        // Only a refusal of the format itself is worth a second attempt; an
        // authorization or rate-limit refusal, or a server failure, answers
        // the same way in every format.
        Err(ModelError::Request { status, .. })
            if format == SpeechAudioFormat::Pcm
                && allow_mp3
                && (400..=499).contains(&status)
                && !matches!(status, 401 | 403 | 429) => {}
        Err(error) => return Err(error),
    }
    tracing::info!(
        target: "neha::voice",
        event = "voice.speech",
        provider_scope = target.scope.as_str(),
        model = %target.model_name,
        "the Provider refused pcm; asking for mp3 once"
    );
    let stream = match target.tts_api {
        SpeechApi::Cartesia => {
            server
                .model
                .synthesize_cartesia_stream(build(SpeechAudioFormat::Mpeg))
                .await
        }
        SpeechApi::OpenAi => {
            server
                .model
                .synthesize_stream(build(SpeechAudioFormat::Mpeg))
                .await
        }
    }?;
    Ok((stream, SpeechAudioFormat::Mpeg))
}

/// Returns the voice a Model requires when the client asks for none.
///
/// OpenAI's `/audio/speech` rejects a request without a voice, so its TTS
/// family resolves "Default" to `alloy`. Other synthesis Providers own their
/// voice identifiers and their defaults, so no foreign id is forced on them.
pub(super) fn default_voice_for(model: &str) -> Option<&'static str> {
    let name = model.to_ascii_lowercase();
    let openai_tts = matches!(
        name.as_str(),
        "tts-1" | "tts-1-hd" | "gpt-4o-mini-tts" | "gpt-4o-tts"
    ) || (name.contains("gpt-4o") && name.contains("tts"));
    openai_tts.then_some(DEFAULT_SPEECH_VOICE)
}

/// Resolves the voice one synthesis request carries for its API.
///
/// Cartesia ids are its own; when no voice is given (or an old device sends
/// an OpenAI built-in name), its default Skylar voice is used. OpenAI keeps
/// its existing `Default` resolution and still accepts an explicit voice for
/// custom synthesis Models.
pub(super) fn speech_voice_for(
    api: SpeechApi,
    model: &str,
    requested: Option<&str>,
) -> Option<String> {
    match api {
        SpeechApi::Cartesia => {
            let requested = requested.map(str::trim).filter(|voice| {
                !voice.is_empty()
                    && !OPENAI_BUILTIN_VOICES
                        .iter()
                        .any(|builtin| voice.eq_ignore_ascii_case(builtin))
            });
            Some(requested.unwrap_or(CARTESIA_DEFAULT_VOICE).to_owned())
        }
        SpeechApi::OpenAi => requested
            .map(str::to_owned)
            .or_else(|| default_voice_for(model).map(str::to_owned)),
    }
}

/// Wraps one synthesis stream in the audio response.
///
/// The format header lets a client decode the bytes without sniffing them,
/// and `no-store` keeps a billable audio reply out of every cache.
fn audio_response(stream: SynthesizeStream, format: SpeechAudioFormat) -> Response {
    let content_type = match format {
        SpeechAudioFormat::Pcm => "application/octet-stream",
        SpeechAudioFormat::Mpeg => "audio/mpeg",
    };
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .header("x-voice-audio-format", format.as_str())
        .header(CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream.into_byte_stream()))
        .expect("the audio response headers are static")
}

/// Returns the Bot a read-aloud request names, once the Account may use it.
fn speakable_bot(server: &SpaceServer, account: Id, bot: Id) -> Result<(Id, String), ApiError> {
    let state = server
        .plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    state
        .can_use_bot(bot, account)
        .map(|bot| (bot.id, bot.name.clone()))
        .ok_or_else(|| ApiError::invalid_argument("the Bot named by bot_id is not available"))
}

/// Returns whether a voice name is a plain Provider voice identifier.
pub(super) fn acceptable_voice(voice: &str) -> bool {
    !voice.is_empty()
        && voice.chars().count() <= MAX_SPEECH_VOICE_CHARS
        && voice.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-')
        })
}

/// Returns the text one read-aloud call speaks.
///
/// A reply longer than [`SPEECH_SUMMARY_THRESHOLD`], or one carrying a code
/// fence or a table, is first rewritten into a spoken script. Any failure —
/// no Model, a timeout, a quota refusal, or an unusable script — reads the
/// reply with its Markdown stripped instead.
async fn speech_text(server: &SpaceServer, account: Id, text: &str) -> Spoken {
    if !needs_summary(text) {
        return Spoken {
            text: speech_markdown(text),
            summarized: false,
        };
    }
    match summarize_for_speech(server, account, text).await {
        Some(script) => Spoken {
            text: script,
            summarized: true,
        },
        None => Spoken {
            text: speech_markdown(text),
            summarized: false,
        },
    }
}

/// Returns whether a reply needs a Model to turn it into a spoken script.
fn needs_summary(text: &str) -> bool {
    text.chars().count() > SPEECH_SUMMARY_THRESHOLD
        || text.contains("```")
        || text.lines().any(is_table_separator)
}

/// Rewrites one reply into a spoken script, or returns `None`.
async fn summarize_for_speech(server: &SpaceServer, account: Id, text: &str) -> Option<String> {
    let names = match server.plane.state.read() {
        Ok(state) => polish_names(&state, account, None),
        Err(_) => Vec::new(),
    };
    let names_text = if names.is_empty() {
        "(none)".to_owned()
    } else {
        names.join(", ")
    };
    let input = format!("Names: {names_text}\nReply: {text}");
    let raw_chars = text.chars().count();
    // The script keeps the reply's points and drops its code, so it is
    // shorter than the reply; one token per character is a generous ceiling.
    let mut prompt = AssistPrompt::new(AssistKind::VoiceSpeech, SPEECH_SUMMARY_SYSTEM, input);
    prompt.max_output = u32::try_from(raw_chars)
        .unwrap_or(u32::MAX)
        .clamp(128, VOICE_SPEECH_MAX_OUTPUT);
    let output = server
        .plane
        .assist
        .complete_uncached(&server.plane.assist_deps(), account, prompt)
        .await?;
    // The script is spoken as-is, so it gets the same Markdown stripping as
    // a fallback and must stay a rewrite of the reply rather than grow.
    let script = speech_markdown(&output);
    acceptable_script(raw_chars, &script).then_some(script)
}

/// Returns whether one spoken script is a usable rewrite of the reply rather
/// than an empty, NUL-bearing, or runaway answer.
fn acceptable_script(raw_chars: usize, script: &str) -> bool {
    let chars = script.chars().count();
    if script.is_empty() || script.contains('\0') || chars > MAX_SPEECH_CHARS {
        return false;
    }
    chars <= raw_chars.saturating_mul(2).saturating_add(200)
}

/// Strips the Markdown a listener cannot hear.
///
/// Code fences and their contents, table separator rows, horizontal rules,
/// link targets, and addresses go; headings, quotes, list bullets, emphasis
/// markers, inline code marks, and table pipes collapse into plain text.
fn speech_markdown(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut fence: Option<char> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        match (fence, fence_marker(trimmed)) {
            (None, Some(marker)) => {
                fence = Some(marker);
                continue;
            }
            (Some(open), Some(marker)) if open == marker => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            (None, None) => {}
        }
        if is_table_separator(trimmed) || is_horizontal_rule(trimmed) {
            continue;
        }
        lines.push(if trimmed.starts_with('|') {
            table_row(trimmed)
        } else {
            strip_inline(trimmed)
        });
    }
    clean_speech(&lines.join("\n"))
}

/// Returns the fence marker a line opens or closes with, when it is one.
fn fence_marker(line: &str) -> Option<char> {
    let marker = line.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    (line
        .chars()
        .take_while(|character| *character == marker)
        .count()
        >= 3)
        .then_some(marker)
}

/// Returns whether a line is a Markdown table's separator row.
fn is_table_separator(line: &str) -> bool {
    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    cells.len() > 1
        && cells
            .iter()
            .all(|cell| cell.is_empty() || is_separator_cell(cell))
        && cells.iter().any(|cell| is_separator_cell(cell))
}

/// Returns whether one table cell is a separator such as `---` or `:--:`.
fn is_separator_cell(cell: &str) -> bool {
    let dashes = cell.trim_matches(':');
    !dashes.is_empty() && dashes.chars().all(|character| character == '-')
}

/// Returns whether a line is a Markdown horizontal rule.
fn is_horizontal_rule(line: &str) -> bool {
    let Some(rule) = line.chars().next() else {
        return false;
    };
    matches!(rule, '-' | '*' | '_')
        && line.chars().filter(|character| *character == rule).count() >= 3
        && line
            .chars()
            .all(|character| character == rule || character == ' ')
}

/// Turns one table row into the comma-separated text of its cells.
fn table_row(line: &str) -> String {
    line.split('|')
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Strips the inline Markdown of one prose line.
pub(super) fn strip_inline(line: &str) -> String {
    let line = strip_list_prefixes(line);
    let line = strip_links(line);
    let line = strip_autolinks(&line);
    let line = strip_bare_urls(&line);
    let line = strip_bare_entity_uris(&line);
    let line = strip_marks(&line);
    let line = strip_bare_uuidv7s(&line);
    strip_emphasis(&line).trim_end().to_owned()
}

/// Removes bare internal `neha:<kind>/<uuidv7>` URIs from prose a listener
/// hears; an embedded identifier stays untouched.
fn strip_bare_entity_uris(line: &str) -> String {
    neha::entity_ref::strip_bare_entity_uris(line).unwrap_or_else(|| line.to_owned())
}

/// Removes canonical lowercase UUIDv7 tokens from prose a listener hears.
/// Adjacent hex digits or hyphens keep an embedded identifier from matching.
fn strip_bare_uuidv7s(line: &str) -> String {
    neha::entity_ref::strip_bare_uuidv7s(line).unwrap_or_else(|| line.to_owned())
}

/// Strips heading, quote, task, and list markers from the start of a line.
fn strip_list_prefixes(line: &str) -> &str {
    let mut rest = line;
    loop {
        let before = rest;
        let hashes = rest
            .chars()
            .take_while(|character| *character == '#')
            .count();
        if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
            rest = &rest[hashes + 1..];
        }
        if let Some(after) = rest.strip_prefix('>') {
            rest = after.strip_prefix(' ').unwrap_or(after);
        }
        rest = rest.trim_start();
        let bytes = rest.as_bytes();
        let marker = match bytes.first() {
            Some(b'-' | b'*' | b'+') if bytes.get(1) == Some(&b' ') => 2,
            Some(b'0'..=b'9') => {
                let digits = bytes
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
                match bytes.get(digits) {
                    Some(b'.' | b')') if digits <= 3 && bytes.get(digits + 1) == Some(&b' ') => {
                        digits + 2
                    }
                    _ => 0,
                }
            }
            _ => 0,
        };
        if marker > 0 {
            rest = &rest[marker..];
        }
        for task in ["[ ] ", "[x] ", "[X] "] {
            if let Some(after) = rest.strip_prefix(task) {
                rest = after;
            }
        }
        rest = rest.trim_start();
        if rest == before {
            return rest;
        }
    }
}

/// Returns the index of the bracket or parenthesis closing the one at the
/// start of `text`, when it is closed.
fn matching_delimiter(text: &str, open: char, close: char) -> Option<usize> {
    if !text.starts_with(open) {
        return None;
    }
    let mut depth = 0_usize;
    for (index, character) in text.char_indices() {
        match character {
            '\\' => return None,
            character if character == open => depth += 1,
            character if character == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Replaces links and images with their text and drops footnote markers.
fn strip_links(line: &str) -> String {
    let line = line.replace("![", "[");
    let mut out = String::with_capacity(line.len());
    let mut rest = line.as_str();
    while let Some(open) = rest.find('[') {
        let Some(close) = matching_delimiter(&rest[open..], '[', ']') else {
            break;
        };
        out.push_str(&rest[..open]);
        let inner = &rest[open + 1..open + close];
        let after = &rest[open + close + 1..];
        if !inner.starts_with('^') {
            out.push_str(inner);
        }
        let skipped = after
            .strip_prefix('(')
            .and_then(|_| matching_delimiter(after, '(', ')'))
            .map(|end| end + 1)
            .or_else(|| {
                after
                    .strip_prefix('[')
                    .and_then(|_| matching_delimiter(after, '[', ']'))
                    .map(|end| end + 1)
            })
            .unwrap_or(0);
        rest = &after[skipped..];
    }
    out.push_str(rest);
    out
}

/// Drops angle-bracketed addresses such as `<https://example.com>`.
fn strip_autolinks(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        let address = &rest[open + 1..open + close];
        if ["http://", "https://", "mailto:"]
            .iter()
            .any(|scheme| address.starts_with(scheme))
        {
            rest = &rest[open + close + 1..];
        } else {
            out.push('<');
            rest = &rest[open + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Drops bare web addresses a listener cannot use.
fn strip_bare_urls(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = [rest.find("http://"), rest.find("https://")]
        .into_iter()
        .flatten()
        .min()
    {
        let end = rest[start..]
            .find(char::is_whitespace)
            .map_or(rest.len(), |offset| start + offset);
        out.push_str(&rest[..start]);
        if rest[end..].starts_with(char::is_whitespace) {
            out.truncate(out.trim_end().len());
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Removes inline code marks and strikethrough.
fn strip_marks(line: &str) -> String {
    line.replace(['`', '~'], "")
}

/// Removes emphasis markers, keeping underscores and asterisks between
/// word characters such as `snake_case` and `2*3` as they are.
fn strip_emphasis(line: &str) -> String {
    let mut doubled = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("**").or_else(|| rest.find("__")) {
        doubled.push_str(&rest[..at]);
        rest = &rest[at + 2..];
    }
    doubled.push_str(rest);

    let characters: Vec<char> = doubled.chars().collect();
    let mut out = String::with_capacity(doubled.len());
    for (index, character) in characters.iter().copied().enumerate() {
        if matches!(character, '*' | '_') {
            let before = characters[..index].last().copied();
            let after = characters.get(index + 1).copied();
            let before_edge = before.is_none_or(|c| c.is_whitespace() || is_punctuation(c));
            let after_edge = after.is_none_or(|c| c.is_whitespace() || is_punctuation(c));
            let opens = before_edge && after.is_some_and(|c| !c.is_whitespace());
            let closes = before.is_some_and(|c| !c.is_whitespace()) && after_edge;
            if opens || closes {
                continue;
            }
        }
        out.push(character);
    }
    out
}

/// Returns whether a character is ASCII punctuation.
fn is_punctuation(character: char) -> bool {
    character.is_ascii_punctuation()
}

/// Drops control characters a speaker cannot voice and collapses blank runs.
fn clean_speech(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut newlines = 0_usize;
    let mut characters = text.chars().peekable();
    while let Some(mut character) = characters.next() {
        if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
            }
            character = '\n';
        }
        if character == '\n' {
            newlines += 1;
            if newlines <= 2 {
                out.push(character);
            }
        } else if character == '\t' || !character.is_control() {
            newlines = 0;
            out.push(character);
        }
    }
    out.trim().to_owned()
}

/// Normalizes a browser recording's Content-Type into the upstream media type.
fn normalize_content_type(headers: &HeaderMap) -> Result<&'static str, ApiError> {
    let raw = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let base = raw
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/webm" => Ok("audio/webm"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Ok("audio/mp4"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Ok("audio/wav"),
        "audio/mpeg" | "audio/mp3" => Ok("audio/mpeg"),
        "audio/ogg" => Ok("audio/ogg"),
        "audio/aac" => Ok("audio/aac"),
        _ => Err(ApiError::invalid_argument(
            "this audio format is not supported; use webm, mp4, ogg, wav, mp3, or aac",
        )),
    }
}

/// Returns the non-empty recording bytes or the request's refusal.
fn recording_bytes(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    match body {
        Ok(bytes) if bytes.is_empty() => Err(ApiError::invalid_argument("the recording is empty")),
        Ok(bytes) => Ok(bytes),
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "the recording is larger than 25 MiB",
            ))
        }
        Err(_) => Err(ApiError::invalid_argument(
            "the request body could not be read",
        )),
    }
}

/// Reads one boolean-ish query flag; absent or unknown values are false.
fn flag_enabled(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// One quoted or backticked span of a Message, with the byte range to mask
/// from identifier scanning.
struct QuotedContextSpan {
    start: usize,
    end: usize,
    term: String,
}

/// Reads the latest three turns of a Chat and extracts safe dictation
/// hotwords. Any permission or store failure degrades to no terms.
pub(super) async fn recent_context_terms(
    server: &SpaceServer,
    account: Id,
    chat: Option<Id>,
) -> Vec<String> {
    let Some(chat) = chat else {
        return Vec::new();
    };
    let names = match server.plane.state.read() {
        Ok(state) => {
            if !state.reads_container(chat, account) {
                return Vec::new();
            }
            polish_names(&state, account, Some(chat))
        }
        Err(_) => return Vec::new(),
    };
    let page = server
        .store
        .reader()
        .message_page(MessagePageQuery {
            chat,
            thread: None,
            roots_only: false,
            after: None,
            before: None,
            message: None,
            limit: CONTEXT_HISTORY_MESSAGES,
        })
        .await;
    let Ok(page) = page else {
        return context_terms_from_history(None, &names);
    };
    // Only ordinary Message text is context. Card content, attachment
    // messages, and non-text Messages are never read into a hotword prompt.
    let texts: Vec<&str> = page
        .messages
        .iter()
        .rev()
        .filter(|message| {
            message.card.is_none() && message.file.is_none() && message.files.is_empty()
        })
        .map(|message| message.text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    context_terms_from_history(Some(&texts), &names)
}

/// Extracts bounded, deterministic context terms from Messages already in
/// newest-first order. `None` is the read-failure path and yields no terms.
fn context_terms_from_history(history: Option<&[&str]>, known_names: &[String]) -> Vec<String> {
    let Some(history) = history else {
        return Vec::new();
    };
    let recent: Vec<&str> = history
        .iter()
        .take(CONTEXT_HISTORY_MESSAGES)
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if recent.is_empty() {
        return Vec::new();
    }
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    let mut used_chars = 0_usize;
    {
        let mut push = |raw: &str, keep_common_english: bool| {
            push_context_term(
                &mut terms,
                &mut seen,
                &mut used_chars,
                raw,
                keep_common_english,
            );
        };
        for text in recent {
            let sensitive = sensitive_text_ranges(text);
            let quoted = quoted_context_spans(text);
            for span in &quoted {
                if !range_overlaps(&sensitive, span.start, span.end) {
                    push(&span.term, true);
                }
            }
            let lower = text.to_lowercase();
            let same_byte_len = lower.len() == text.len();
            let name_ranges = known_name_ranges(text, known_names);
            for name in known_names {
                if name.is_empty() {
                    continue;
                }
                let needle = name.to_lowercase();
                let visible = if same_byte_len {
                    let mut offset = 0_usize;
                    let mut found_visible = false;
                    while let Some(found) = lower[offset..].find(&needle) {
                        let start = offset + found;
                        if !range_overlaps(&sensitive, start, start + needle.len()) {
                            found_visible = true;
                            break;
                        }
                        offset = start + needle.len();
                    }
                    found_visible
                } else {
                    lower.contains(&needle)
                };
                if visible {
                    push(name, true);
                }
            }
            let mut blocked: Vec<(usize, usize)> =
                quoted.iter().map(|span| (span.start, span.end)).collect();
            blocked.extend(name_ranges);
            blocked.extend(sensitive);
            for token in ascii_context_tokens(text, &blocked) {
                push(token, false);
            }
        }
    }
    terms
}

/// Byte ranges of known Bot/Board names in one Message, so their individual
/// words are not also added as separate identifier hotwords.
fn known_name_ranges(text: &str, known_names: &[String]) -> Vec<(usize, usize)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for name in known_names {
        let needle = name.to_lowercase();
        if needle.is_empty() {
            continue;
        }
        let mut offset = 0_usize;
        while let Some(found) = lower[offset..].find(&needle) {
            let start = offset + found;
            ranges.push((start, start + needle.len()));
            offset = start + needle.len();
        }
    }
    ranges
}

/// Whether a byte range touches any masked span.
fn range_overlaps(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges
        .iter()
        .any(|(range_start, range_end)| start < *range_end && end > *range_start)
}

/// Adds one normalized term within every count, length, and safety bound.
fn push_context_term(
    terms: &mut Vec<String>,
    seen: &mut HashSet<String>,
    used_chars: &mut usize,
    raw: &str,
    keep_common_english: bool,
) {
    if terms.len() >= MAX_CONTEXT_TERMS {
        return;
    }
    let Some(term) = normalize_context_term(raw) else {
        return;
    };
    let chars = term.chars().count();
    if !(2..=MAX_CONTEXT_TERM_CHARS).contains(&chars) {
        return;
    }
    let words: Vec<&str> = term.split_whitespace().collect();
    if words.len() > MAX_CONTEXT_TERM_WORDS
        || looks_like_sentence(&term)
        || is_pure_number(&term)
        || sensitive_context_term(&term)
    {
        return;
    }
    if !keep_common_english {
        let parts: Vec<&str> = term
            .split(|character: char| !character.is_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect();
        if parts.is_empty()
            || parts
                .iter()
                .all(|part| is_context_stopword(part) || is_pure_number(part))
        {
            return;
        }
    }
    let key = term.to_lowercase();
    if seen.contains(&key) {
        return;
    }
    let added = chars + if terms.is_empty() { 0 } else { 2 };
    if used_chars.saturating_add(added) > MAX_CONTEXT_TERMS_CHARS {
        return;
    }
    *used_chars += added;
    seen.insert(key);
    terms.push(term);
}

/// Collapses whitespace and strips accidental wrapping quotes.
fn normalize_context_term(raw: &str) -> Option<String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned
        .trim_matches(|character: char| {
            matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’')
        })
        .trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

/// Whether a term reads like a full sentence rather than a hotword.
fn looks_like_sentence(term: &str) -> bool {
    term.chars()
        .last()
        .is_some_and(|character| matches!(character, '.' | '!' | '?' | '。' | '！' | '？'))
}

/// Whether a term is only digits and numeric separators.
fn is_pure_number(term: &str) -> bool {
    let mut saw_digit = false;
    for character in term.chars() {
        if character.is_ascii_digit() {
            saw_digit = true;
        } else if !matches!(character, '.' | ',' | '-' | '_' | '+' | ':' | '/') {
            return false;
        }
    }
    saw_digit
}

/// Whether a single term is a common English function word.
fn is_context_stopword(term: &str) -> bool {
    let lower = term.to_lowercase();
    CONTEXT_STOPWORDS.contains(&lower.as_str())
}

/// Whether an ASCII token has a file-name, identifier, or initialism shape.
/// Plain English words such as "Explain" or "ready" are noise, while
/// `kube-ops`, `voice.toml`, `config_alpha`, and `ProjectAurora` qualify.
fn has_identifier_feature(token: &str) -> bool {
    if token
        .chars()
        .any(|character| matches!(character, '_' | '.' | '-'))
    {
        return true;
    }
    if token.chars().any(|character| character.is_ascii_digit()) {
        return true;
    }
    token
        .chars()
        .skip(1)
        .any(|character| character.is_ascii_uppercase())
        || (token.len() >= 2
            && token
                .chars()
                .all(|character| character.is_ascii_uppercase()))
}

/// Whether a term looks like a credential or other sensitive value.
fn sensitive_context_term(term: &str) -> bool {
    let lower = term.to_lowercase();
    if lower.contains("://") || lower.contains('@') || lower.contains('=') {
        return true;
    }
    if neha::redact::has_credential_prefix(term) {
        return true;
    }
    if lower.len() >= 16 && lower.chars().all(|character| character.is_ascii_hexdigit()) {
        return true;
    }
    let components: Vec<&str> = lower
        .split(|character: char| !character.is_alphanumeric())
        .filter(|component| !component.is_empty())
        .collect();
    components.iter().any(|component| {
        matches!(
            *component,
            "password"
                | "passwd"
                | "secret"
                | "token"
                | "credential"
                | "credentials"
                | "authorization"
                | "bearer"
                | "vault"
                | "passcode"
                | "apikey"
                | "cookie"
                | "otp"
        )
    }) || components.windows(2).any(|pair| {
        matches!(
            (pair[0], pair[1]),
            ("api", "key") | ("private", "key") | ("access", "key") | ("session", "id")
        )
    })
}

/// Whether an ASCII token introduces a credential assignment whose next
/// tokens should not become hotwords.
fn is_sensitive_assignment_key(token: &str) -> bool {
    if sensitive_context_term(token) {
        return true;
    }
    token
        .to_ascii_lowercase()
        .split(['_', '-'])
        .filter(|component| !component.is_empty())
        .any(|component| {
            matches!(
                component,
                "password"
                    | "passwd"
                    | "secret"
                    | "token"
                    | "key"
                    | "credential"
                    | "credentials"
                    | "authorization"
                    | "bearer"
                    | "cookie"
                    | "otp"
                    | "passcode"
                    | "private"
                    | "access"
                    | "apikey"
                    | "vault"
            )
        })
}

/// Finds quoted and backticked spans; all spans mask identifier scanning,
/// whether or not their own content becomes a hotword.
fn quoted_context_spans(text: &str) -> Vec<QuotedContextSpan> {
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut index = 0_usize;
    while index < characters.len() {
        let (start, open) = characters[index];
        let closer = match open {
            '"' => Some('"'),
            '“' => Some('”'),
            '‘' => Some('’'),
            '`' => Some('`'),
            _ => None,
        };
        let Some(closer) = closer else {
            index += 1;
            continue;
        };
        let Some(close_index) =
            (index + 1..characters.len()).find(|&candidate| characters[candidate].1 == closer)
        else {
            index += 1;
            continue;
        };
        let inner_start = start + open.len_utf8();
        let inner_end = characters[close_index].0;
        let end = inner_end + characters[close_index].1.len_utf8();
        spans.push(QuotedContextSpan {
            start,
            end,
            term: text[inner_start..inner_end].to_owned(),
        });
        index = close_index + 1;
    }
    spans
}

/// PEM blocks, URLs, email addresses, and credential assignments that must
/// never contribute a quoted term or identifier fragment to a hotword prompt.
fn sensitive_text_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = pem_ranges(text);
    ranges.extend(url_or_email_ranges(text));
    ranges.extend(unicode_credential_ranges(text));
    for (token_start, token_end, token) in ascii_token_spans(text) {
        if range_overlaps(&ranges, token_start, token_end) {
            continue;
        }
        let key = token.trim_end_matches('.');
        let key_end = token_start + key.len();
        // An unprefixed mixed-case+digit random token is secret material too,
        // unless it is part of a file path (a path segment is context, not a
        // credential). Known-prefix secrets and key=value assignments keep
        // their existing rules below.
        if !key.is_empty()
            && !is_path_adjacent(text, token_start, key_end)
            && high_entropy_secret_token(key)
        {
            ranges.push((token_start, key_end));
            continue;
        }
        if key.is_empty() || !is_sensitive_assignment_key(key) {
            continue;
        }
        let mut after = skip_context_whitespace(text, key_end);
        // A JSON-style `"password": "value"` has a closing quote between the
        // key token and its separator.
        if matches!(peek_context_char(text, after), Some('"' | '\'' | '`')) {
            let quote_end = after + text[after..].chars().next().map_or(0, char::len_utf8);
            let probe = skip_context_whitespace(text, quote_end);
            if matches!(peek_context_char(text, probe), Some('=' | ':')) {
                after = probe;
            }
        }
        let value_start = if matches!(peek_context_char(text, after), Some('=' | ':')) {
            assignment_value_start(text, after)
        } else {
            match skip_credential_connectors(text, after) {
                Some(position) => assignment_value_start(text, position),
                None => {
                    let position = skip_context_whitespace(text, after);
                    let starts_value = matches!(
                        peek_context_char(text, position),
                        Some('"' | '\'' | '`' | '“' | '‘')
                    ) || peek_context_char(text, position)
                        .is_some_and(|character| character.is_ascii_alphanumeric());
                    if starts_value {
                        position
                    } else {
                        continue;
                    }
                }
            }
        };
        if let Some(value_end) = assignment_value_end(text, value_start) {
            let value_end = extend_auth_scheme_value(text, value_start, value_end);
            ranges.push((token_start, value_end));
        }
    }
    ranges
}

/// Chinese/Unicode credential keywords whose following token/value must not
/// become a hotword.
const UNICODE_CREDENTIAL_KEYWORDS: &[&str] = &[
    "密码",
    "密钥",
    "秘钥",
    "口令",
    "令牌",
    "私钥",
    "验证码",
    "授权码",
    "凭据",
    "凭证",
    "通行码",
    "安全码",
];

/// Whether a token has the shape of an unprefixed high-entropy secret:
/// at least 12 characters, mixed upper/lowercase and digits, and not a path
/// or filename.
fn high_entropy_secret_token(token: &str) -> bool {
    let token = token.trim_end_matches('.');
    if token.chars().count() < 12 || token.contains(['/', '\\', '.']) {
        return false;
    }
    let has_upper = token
        .chars()
        .any(|character| character.is_ascii_uppercase());
    let has_lower = token
        .chars()
        .any(|character| character.is_ascii_lowercase());
    let has_digit = token.chars().any(|character| character.is_ascii_digit());
    has_upper && has_lower && has_digit
}

/// Whether one token touches a path separator, so it is context rather than a
/// standalone credential.
fn is_path_adjacent(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    matches!(before, Some('/') | Some('\\')) || matches!(after, Some('/') | Some('\\'))
}

/// Finds Chinese/Unicode credential keywords and masks the keyword plus its
/// following token/value, including quoted or JSON-shaped values.
fn unicode_credential_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut covered: Vec<(usize, usize)> = Vec::new();
    for keyword in UNICODE_CREDENTIAL_KEYWORDS {
        for (start, _) in text.match_indices(keyword) {
            let key_end = start + keyword.len();
            if covered
                .iter()
                .any(|(range_start, range_end)| start < *range_end && key_end > *range_start)
            {
                continue;
            }
            let mut value_start = key_end;
            // If the keyword (or a compound key ending with it, such as
            // `{"管理员密码": "Secret123"}` or `“登录密码”是 hunter2`) was
            // wrapped in quotes, step past its closing quote before looking
            // for separators or connectors so the closing quote is not
            // mistaken for a value opener.
            if let Some(closing @ ('"' | '\'' | '`' | '”' | '’' | '」' | '』')) =
                peek_context_char(text, value_start)
            {
                let after_quote = value_start + closing.len_utf8();
                let probe = skip_context_whitespace(text, after_quote);
                let matched_opener = text[..start]
                    .chars()
                    .next_back()
                    .and_then(credential_quote_closer)
                    == Some(closing);
                let followed_by_delimiter = matches!(
                    peek_context_char(text, probe),
                    Some(':' | '=' | '：' | '＝')
                ) || skip_credential_connectors(text, probe).is_some();
                if matched_opener || followed_by_delimiter {
                    value_start = after_quote;
                }
            }
            loop {
                value_start = skip_context_whitespace(text, value_start);
                let Some(character) = peek_context_char(text, value_start) else {
                    break;
                };
                if matches!(character, ':' | '=' | '：' | '＝') {
                    value_start += character.len_utf8();
                    continue;
                }
                if let Some(closer) = credential_quote_closer(character) {
                    let inner_start = value_start + character.len_utf8();
                    if let Some(found) = text[inner_start..].find(closer) {
                        let after_quote = inner_start + found + closer.len_utf8();
                        let after_space = skip_context_whitespace(text, after_quote);
                        if let Some(separator @ (':' | '=' | '：' | '＝')) =
                            peek_context_char(text, after_space)
                        {
                            value_start = after_space + separator.len_utf8();
                            continue;
                        }
                    }
                }
                if let Some(next) = skip_credential_connectors(text, value_start) {
                    value_start = next;
                    continue;
                }
                break;
            }
            let value_end = unicode_credential_value_end(text, value_start).unwrap_or(key_end);
            let end = value_end.max(key_end);
            ranges.push((start, end));
            covered.push((start, end));
        }
    }
    ranges
}

fn credential_quote_closer(opener: char) -> Option<char> {
    match opener {
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        '“' => Some('”'),
        '‘' => Some('’'),
        '「' => Some('」'),
        '『' => Some('』'),
        _ => None,
    }
}

fn unicode_credential_value_end(text: &str, position: usize) -> Option<usize> {
    let position = skip_context_whitespace(text, position);
    let first = peek_context_char(text, position)?;
    if let Some(closer) = credential_quote_closer(first) {
        let inner_start = position + first.len_utf8();
        if let Some(found) = text[inner_start..].find(closer) {
            return Some(inner_start + found + closer.len_utf8());
        }
        return Some(
            text[inner_start..]
                .find('\n')
                .map_or(text.len(), |newline| inner_start + newline),
        );
    }
    let mut end = position;
    for (offset, character) in text[position..].char_indices() {
        if character.is_whitespace()
            || matches!(
                character,
                ',' | ';'
                    | '，'
                    | '。'
                    | '；'
                    | '、'
                    | '！'
                    | '？'
                    | '!'
                    | '?'
                    | '）'
                    | ')'
                    | ']'
                    | '}'
                    | '>'
                    | '”'
                    | '’'
                    | '」'
                    | '』'
                    | '"'
                    | '\''
                    | '`'
            )
        {
            break;
        }
        end = position + offset + character.len_utf8();
    }
    (end > position).then_some(end)
}

/// Line ranges of PEM armor and its base64 body, including BEGIN/END lines.
fn pem_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut offset = 0_usize;
    let mut in_pem = false;
    for line in text.split_inclusive('\n') {
        let start = offset;
        let end = offset + line.len();
        offset = end;
        let has_begin = line.contains("-----BEGIN");
        let has_end = line.contains("-----END");
        if has_begin {
            ranges.push((start, end));
            in_pem = !has_end;
        } else if in_pem {
            ranges.push((start, end));
            if has_end {
                in_pem = false;
            }
        } else if has_end {
            ranges.push((start, end));
        }
    }
    ranges
}

/// Whitespace-delimited words that look like URLs or email addresses.
fn url_or_email_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut word_start: Option<usize> = None;
    for (index, character) in text.char_indices() {
        if character.is_whitespace() {
            if let Some(start) = word_start.take() {
                let word = &text[start..index];
                if word.contains("://") || word.contains('@') {
                    ranges.push((start, index));
                }
            }
        } else if word_start.is_none() {
            word_start = Some(index);
        }
    }
    if let Some(start) = word_start {
        let word = &text[start..];
        if word.contains("://") || word.contains('@') {
            ranges.push((start, text.len()));
        }
    }
    ranges
}

/// ASCII token spans with byte positions, used to find credential keys and
/// their following values.
fn ascii_token_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0_usize;
    for (index, character) in text.char_indices() {
        let allowed = character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-');
        if allowed {
            if start.is_none() {
                start = Some(index);
            }
            end = index + character.len_utf8();
        } else if let Some(token_start) = start.take() {
            tokens.push((token_start, end, &text[token_start..end]));
        }
    }
    if let Some(token_start) = start {
        tokens.push((token_start, end, &text[token_start..end]));
    }
    tokens
}

fn peek_context_char(text: &str, position: usize) -> Option<char> {
    text[position..].chars().next()
}

fn skip_context_whitespace(text: &str, mut position: usize) -> usize {
    while let Some(character) = peek_context_char(text, position) {
        if character.is_whitespace() {
            position += character.len_utf8();
        } else {
            break;
        }
    }
    position
}

/// Skips `:`/`=` separators and spaces after one credential key.
fn assignment_value_start(text: &str, mut position: usize) -> usize {
    loop {
        position = skip_context_whitespace(text, position);
        if matches!(peek_context_char(text, position), Some('=' | ':')) {
            position += 1;
        } else {
            return position;
        }
    }
}

/// Skips filler such as `is`, `are`, or `set to` between a key and its value.
fn skip_credential_connectors(text: &str, mut position: usize) -> Option<usize> {
    let mut consumed = false;
    for _ in 0..3 {
        position = skip_context_whitespace(text, position);
        if let Some(next) = skip_unicode_credential_connector(text, position) {
            consumed = true;
            position = next;
            continue;
        }
        let Some((word, word_end)) = next_context_ascii_word(text, position) else {
            break;
        };
        if is_credential_connector(word) {
            consumed = true;
            position = word_end;
        } else {
            break;
        }
    }
    consumed.then(|| skip_context_whitespace(text, position))
}

/// Chinese credential connectors such as "密码是..." or "密钥如下..." that
/// sit between a key and its value.
fn skip_unicode_credential_connector(text: &str, position: usize) -> Option<usize> {
    for connector in [
        "如下所示",
        "设置为",
        "等于为",
        "如下",
        "设置",
        "设为",
        "等于",
        "是",
        "为",
        "叫",
    ] {
        if text[position..].starts_with(connector) {
            return Some(position + connector.len());
        }
    }
    None
}

fn next_context_ascii_word(text: &str, start: usize) -> Option<(&str, usize)> {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        let allowed = character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-');
        if !allowed {
            break;
        }
        end = start + offset + character.len_utf8();
    }
    (end > start).then(|| (&text[start..end], end))
}

fn is_credential_connector(word: &str) -> bool {
    matches!(
        word.trim_end_matches('.').to_ascii_lowercase().as_str(),
        "is" | "are"
            | "was"
            | "were"
            | "be"
            | "equals"
            | "equal"
            | "set"
            | "to"
            | "as"
            | "the"
            | "a"
            | "an"
            | "not"
            | "no"
            | "value"
    )
}

/// End of the value immediately following a credential assignment. Quoted
/// values consume the closing quote; bare values end at whitespace.
fn assignment_value_end(text: &str, position: usize) -> Option<usize> {
    let position = skip_context_whitespace(text, position);
    let first = peek_context_char(text, position)?;
    let closer = match first {
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        '“' => Some('”'),
        '‘' => Some('’'),
        _ => None,
    };
    if let Some(closer) = closer {
        let inner_start = position + first.len_utf8();
        if let Some(found) = text[inner_start..].find(closer) {
            return Some(inner_start + found + closer.len_utf8());
        }
        return Some(
            text[position..]
                .find('\n')
                .map_or(text.len(), |newline| position + newline),
        );
    }
    for (offset, character) in text[position..].char_indices() {
        if character.is_whitespace() {
            return Some(position + offset);
        }
    }
    Some(text.len())
}

/// Includes the token after an authentication scheme such as `Bearer` or
/// `Basic`, since the scheme word alone is not the credential value.
fn extend_auth_scheme_value(text: &str, value_start: usize, value_end: usize) -> usize {
    let value = text[value_start..value_end].trim();
    if !matches!(
        value.to_ascii_lowercase().as_str(),
        "bearer" | "basic" | "token" | "digest"
    ) {
        return value_end;
    }
    let next = skip_context_whitespace(text, value_end);
    assignment_value_end(text, next).unwrap_or(value_end)
}

/// Extracts ASCII identifier/path tokens not covered by a masked span.
fn ascii_context_tokens<'a>(text: &'a str, blocked: &[(usize, usize)]) -> Vec<&'a str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0_usize;
    for (index, character) in text.char_indices() {
        let allowed = character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-');
        if allowed {
            if start.is_none() {
                start = Some(index);
            }
            end = index + character.len_utf8();
        } else if let Some(token_start) = start.take() {
            collect_ascii_context_token(
                &text[token_start..end],
                token_start,
                text,
                blocked,
                &mut tokens,
            );
        }
    }
    if let Some(token_start) = start {
        collect_ascii_context_token(
            &text[token_start..end],
            token_start,
            text,
            blocked,
            &mut tokens,
        );
    }
    tokens
}

/// Keeps one ASCII token when it is outside blocked spans and has an
/// identifier shape, rejecting stopwords, pure numbers, and sensitive values.
fn collect_ascii_context_token<'a>(
    token: &'a str,
    token_start: usize,
    context: &str,
    blocked: &[(usize, usize)],
    tokens: &mut Vec<&'a str>,
) {
    // A sentence-ending period is sentence punctuation, not part of a file
    // name or identifier token.
    let token = token.trim_end_matches('.');
    let token_end = token_start + token.len();
    if token.is_empty() {
        return;
    }
    if range_overlaps(blocked, token_start, token_end) {
        return;
    }
    let path_context = is_path_adjacent(context, token_start, token_end);
    let chars = token.chars().count();
    if !(3..=32).contains(&chars)
        || !token
            .chars()
            .any(|character| character.is_ascii_alphabetic())
        || is_context_stopword(token)
        || is_pure_number(token)
        || sensitive_context_term(token)
        || (!path_context && high_entropy_secret_token(token))
        || !has_identifier_feature(token)
    {
        return;
    }
    tokens.push(token);
}

/// Builds the optional transcription prompt from selected context terms.
pub(super) fn context_terms_prompt(terms: &[String]) -> Option<String> {
    (!terms.is_empty()).then(|| format!("Terms: {}", terms.join(", ")))
}

/// Applies the optional tidy pass and reports whether it changed the raw
/// transcript, the same rule the HTTP dictation endpoint uses.
pub(super) async fn polish_if_requested(
    server: &SpaceServer,
    account: Id,
    chat: Option<Id>,
    raw_text: &str,
    polish: bool,
    context_terms: &[String],
) -> (String, bool) {
    let text = if polish && !raw_text.is_empty() {
        polish_transcript(server, account, chat, raw_text, context_terms).await
    } else {
        raw_text.to_owned()
    };
    let polished = text != raw_text;
    (text, polished)
}

/// Tidies one transcript through the assist path, falling back to the raw text.
async fn polish_transcript(
    server: &SpaceServer,
    account: Id,
    chat: Option<Id>,
    raw_text: &str,
    context_terms: &[String],
) -> String {
    let raw_chars = raw_text.chars().count();
    if raw_chars == 0 || raw_chars > MAX_POLISH_INPUT_CHARS {
        return raw_text.to_owned();
    }
    let names = match server.plane.state.read() {
        Ok(state) => polish_names(&state, account, chat),
        Err(_) => Vec::new(),
    };
    let names_text = if names.is_empty() {
        "(none)".to_owned()
    } else {
        names.join(", ")
    };
    let terms_text = if context_terms.is_empty() {
        "(none)".to_owned()
    } else {
        context_terms.join(", ")
    };
    let input = format!("Names: {names_text}\nContext terms: {terms_text}\nTranscript: {raw_text}");
    let max_output = u32::try_from(raw_text.chars().count().saturating_mul(2))
        .unwrap_or(u32::MAX)
        .clamp(128, VOICE_POLISH_MAX_OUTPUT);
    let mut prompt = AssistPrompt::new(AssistKind::VoicePolish, POLISH_SYSTEM, input);
    prompt.max_output = max_output;
    let Some(output) = server
        .plane
        .assist
        .complete_uncached(&server.plane.assist_deps(), account, prompt)
        .await
    else {
        return raw_text.to_owned();
    };
    let candidate = output.trim();
    if !acceptable_polish(raw_text, candidate) {
        return raw_text.to_owned();
    }
    candidate.to_owned()
}

/// Returns whether one tidy-up reply is a plausible rewrite of the raw
/// transcript rather than an empty, NUL-bearing, runaway, or shrinking answer.
fn acceptable_polish(raw_text: &str, candidate: &str) -> bool {
    if candidate.is_empty() || candidate.contains('\0') {
        return false;
    }
    let raw_chars = raw_text.chars().count();
    let candidate_chars = candidate.chars().count();
    if candidate_chars > raw_chars.saturating_mul(3).saturating_add(80) {
        return false;
    }
    // A tidy-up removes fillers and false starts; it must not collapse a
    // full dictation into a short summary. Only tiny takes (shorter than a
    // short sentence) keep a floor below one third of the raw length.
    raw_chars < 24 || candidate_chars.saturating_mul(3) >= raw_chars
}

/// Collects the visible Bot and Board names one polish prompt may correct.
fn polish_names(state: &RecordState, account: Id, chat: Option<Id>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut used_chars = 0_usize;
    let mut push = |name: &str| {
        let cleaned = clean_polish_name(name);
        if cleaned.is_empty()
            || names.len() >= MAX_POLISH_NAMES
            || names.iter().any(|existing| existing == &cleaned)
        {
            return;
        }
        let chars = cleaned.chars().count();
        if used_chars.saturating_add(chars) > MAX_POLISH_NAME_TOTAL_CHARS {
            return;
        }
        used_chars += chars;
        names.push(cleaned);
    };

    if let Some(chat_id) = chat
        && state.reads_container(chat_id, account)
        && let Some(chat_view) = state.chats.get(&chat_id)
        && let Some(bot) = state.bots.get(&chat_view.bot)
    {
        push(&bot.name);
    }

    let mut bots: Vec<_> = state
        .bots
        .values()
        .filter(|bot| bot.access.allows(bot.owner, account))
        .collect();
    bots.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    for bot in bots.into_iter().take(MAX_POLISH_BOTS) {
        push(&bot.name);
    }

    let mut boards: Vec<_> = state
        .boards
        .iter()
        .filter(|(id, _)| state.reads_board(**id, account).is_some())
        .map(|(_, board)| board)
        .collect();
    boards.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.board.cmp(&right.board))
    });
    for board in boards {
        push(&board.name);
    }

    drop(push);
    names
}

/// Collapses a name's whitespace and bounds its length for the polish prompt.
fn clean_polish_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|character| !character.is_control() || character.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    cleaned.chars().take(MAX_POLISH_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_CONTEXT_TERMS, MAX_CONTEXT_TERMS_CHARS, MAX_POLISH_NAME_CHARS, MAX_POLISH_NAMES,
        MAX_SPEECH_CHARS, SPEECH_SUMMARY_THRESHOLD, acceptable_polish, acceptable_script,
        acceptable_voice, clean_polish_name, context_terms_from_history, context_terms_prompt,
        default_voice_for, flag_enabled, is_table_separator, needs_summary, normalize_content_type,
        preference_rank, realtime_preference_rank, realtime_voice, realtime_voice_for,
        speech_markdown, speech_voice_for, strip_inline,
    };
    use axum::http::HeaderMap;
    use axum::http::header::CONTENT_TYPE;
    use neha::model::{CARTESIA_DEFAULT_VOICE, RealtimeDialogKind, SpeechApi, SpeechRole};

    #[test]
    fn realtime_voice_preferences_follow_the_dialog_kind() {
        assert_eq!(realtime_voice(Some("alloy")), Some("alloy"));
        assert_eq!(realtime_voice(Some("Tina")), None);
        assert_eq!(
            realtime_voice_for(RealtimeDialogKind::OpenAiRealtime, Some("alloy")),
            Some("alloy")
        );
        assert_eq!(
            realtime_voice_for(RealtimeDialogKind::OpenAiRealtime, Some("Tina")),
            None
        );
        assert_eq!(
            realtime_voice_for(RealtimeDialogKind::DashScopeQwenOmni, Some("alloy")),
            None,
            "an OpenAI voice preference must never reach Qwen"
        );
        assert_eq!(
            realtime_voice_for(RealtimeDialogKind::DashScopeQwenOmni, Some("Tina")),
            None,
            "Qwen uses the adapter's default voice"
        );
    }

    #[test]
    fn openai_realtime_defaults_outrank_qwen_candidates() {
        assert_eq!(realtime_preference_rank("gpt-realtime"), 0);
        assert_eq!(realtime_preference_rank("gpt-realtime-mini"), 1);
        assert_eq!(realtime_preference_rank("qwen3.5-omni-flash-realtime"), 2);
    }

    #[test]
    fn content_types_normalize_to_the_upstream_audio_types() {
        for (sent, expected) in [
            ("audio/webm", "audio/webm"),
            ("audio/webm;codecs=opus", "audio/webm"),
            ("AUDIO/MP4", "audio/mp4"),
            ("audio/m4a", "audio/mp4"),
            ("audio/x-m4a", "audio/mp4"),
            ("audio/wav", "audio/wav"),
            ("audio/x-wav", "audio/wav"),
            ("audio/wave", "audio/wav"),
            ("audio/mpeg", "audio/mpeg"),
            ("audio/mp3", "audio/mpeg"),
            ("audio/ogg", "audio/ogg"),
            ("audio/aac", "audio/aac"),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, sent.parse().unwrap());
            assert_eq!(
                normalize_content_type(&headers).unwrap(),
                expected,
                "{sent}"
            );
        }
        for sent in ["video/mp4", "audio/flac", "text/plain", ""] {
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, sent.parse().unwrap());
            assert!(normalize_content_type(&headers).is_err(), "{sent}");
        }
    }

    #[test]
    fn polish_flag_accepts_the_browser_spellings() {
        for enabled in ["1", "true", " TRUE ", "yes", "on"] {
            assert!(flag_enabled(enabled), "{enabled}");
        }
        for disabled in ["0", "false", "", "no", "off"] {
            assert!(!flag_enabled(disabled), "{disabled}");
        }
    }

    #[test]
    fn preferred_model_names_rank_before_unknown_ones() {
        assert_eq!(
            preference_rank("GPT-4o-Transcribe", SpeechRole::Transcribe),
            0
        );
        assert_eq!(
            preference_rank("whisper-large-v3-turbo", SpeechRole::Transcribe),
            2
        );
        assert_eq!(
            preference_rank("FunAudioLLM/SenseVoiceSmall", SpeechRole::Transcribe),
            5
        );
        assert_eq!(
            preference_rank("custom-stt", SpeechRole::Transcribe),
            usize::MAX
        );

        assert_eq!(
            preference_rank("GPT-4o-Mini-TTS", SpeechRole::Synthesize),
            0
        );
        assert_eq!(preference_rank("tts-1", SpeechRole::Synthesize), 1);
        // The plain Model outranks its hd sibling through the name tie-break.
        assert_eq!(preference_rank("tts-1-hd", SpeechRole::Synthesize), 1);
        assert_eq!(preference_rank("cosyvoice-v2", SpeechRole::Synthesize), 3);
        assert_eq!(
            preference_rank("Fish-Speech-1.5", SpeechRole::Synthesize),
            6
        );
        assert_eq!(
            preference_rank("whisper-1", SpeechRole::Synthesize),
            usize::MAX
        );
        assert_eq!(
            preference_rank("gpt-4o-mini-tts", SpeechRole::Transcribe),
            usize::MAX,
            "each role keeps its own preference list"
        );
    }

    #[test]
    fn polish_names_collapse_whitespace_and_bound_length() {
        assert_eq!(clean_polish_name("  Research\n\tBot  "), "Research Bot");
        let long = "a".repeat(MAX_POLISH_NAME_CHARS + 20);
        assert_eq!(
            clean_polish_name(&long).chars().count(),
            MAX_POLISH_NAME_CHARS
        );
        assert_eq!(MAX_POLISH_NAMES, 60);
    }

    #[test]
    fn polish_accepts_a_tidy_rewrite_and_rejects_summaries() {
        let raw = "please remind me to call the design team tomorrow morning before the standup";
        assert!(acceptable_polish(raw, raw));
        assert!(acceptable_polish("um, so build it", "Build it."));
        assert!(!acceptable_polish(raw, ""));
        assert!(!acceptable_polish(raw, "Call design team."));
        assert!(!acceptable_polish(raw, &"x".repeat(400)));
        assert!(!acceptable_polish(raw, "build\0it"));
        let long = "x".repeat(800);
        assert!(!acceptable_polish(&long, &"y".repeat(24)));
        assert!(acceptable_polish(&long, &"y".repeat(300)));
    }

    #[test]
    fn voice_names_accept_plain_identifiers_only() {
        for voice in ["alloy", "Nova", "echo_2", "v1.5", "long-xu", "a"] {
            assert!(acceptable_voice(voice), "{voice}");
        }
        for voice in ["", "  ", "bad voice", "a/b", &"x".repeat(65), "音色"] {
            assert!(!acceptable_voice(voice), "{voice:?}");
        }
        assert!(acceptable_voice(&"v".repeat(64)));
    }

    #[test]
    fn only_openai_tts_models_get_the_default_voice() {
        for model in [
            "tts-1",
            "tts-1-hd",
            "gpt-4o-mini-tts",
            "gpt-4o-tts",
            "openai/gpt-4o-mini-tts",
        ] {
            assert_eq!(default_voice_for(model), Some("alloy"), "{model}");
        }
        for model in [
            "cosyvoice-v2",
            "cosyvoice-v1",
            "kokoro",
            "fish-speech-1.5",
            "speech-02-hd",
            "whisper-1",
        ] {
            assert_eq!(default_voice_for(model), None, "{model}");
        }
    }

    #[test]
    fn speech_voice_resolution_follows_the_synthesis_api() {
        for model in ["sonic-3.6-2026-08-27", "custom-voice"] {
            assert_eq!(
                speech_voice_for(SpeechApi::Cartesia, model, None).as_deref(),
                Some(CARTESIA_DEFAULT_VOICE)
            );
            for legacy in ["alloy", "Alloy", "ash", "echo", "nova", "shimmer", "verse"] {
                assert_eq!(
                    speech_voice_for(SpeechApi::Cartesia, model, Some(legacy)).as_deref(),
                    Some(CARTESIA_DEFAULT_VOICE),
                    "{legacy} is an OpenAI voice and must not reach Cartesia"
                );
            }
        }
        assert_eq!(
            speech_voice_for(
                SpeechApi::Cartesia,
                "sonic-3.6-2026-08-27",
                Some("my-cartesia-voice")
            )
            .as_deref(),
            Some("my-cartesia-voice")
        );
        assert_eq!(
            speech_voice_for(SpeechApi::OpenAi, "tts-1", None).as_deref(),
            Some("alloy")
        );
        assert_eq!(
            speech_voice_for(SpeechApi::OpenAi, "tts-1", Some("nova")).as_deref(),
            Some("nova")
        );
        assert_eq!(speech_voice_for(SpeechApi::OpenAi, "kokoro", None), None);
    }

    #[test]
    fn a_spoken_script_must_fit_the_synthesis_limit() {
        assert!(acceptable_script(4096, &"s".repeat(4096)));
        assert!(!acceptable_script(4096, &"s".repeat(4097)));
        assert!(!acceptable_script(4096, &"s".repeat(8392)));
    }

    #[test]
    fn long_code_or_table_replies_need_a_spoken_script() {
        let short = "The build passed and the fix is ready for review.";
        assert!(!needs_summary(short));
        assert_eq!(SPEECH_SUMMARY_THRESHOLD, 600);
        assert!(!needs_summary(&"a".repeat(SPEECH_SUMMARY_THRESHOLD)));
        assert!(needs_summary(&"a".repeat(SPEECH_SUMMARY_THRESHOLD + 1)));
        assert!(
            !needs_summary(&"中文".repeat(300)),
            "the threshold counts characters"
        );
        assert!(needs_summary(&"中文".repeat(301)));
        assert!(needs_summary(
            "Run this:\n```sh\ncargo test\n```\nthen report."
        ));
        assert!(needs_summary("| Name | Value |\n| --- | --- |\n| a | 1 |"));
        assert!(
            !needs_summary("a | b\n1 | 2"),
            "prose with pipes is not a table"
        );
    }

    #[test]
    fn table_separators_and_rules_are_recognized() {
        for separator in [
            "| --- | --- |",
            "|:---|---:|",
            "|-|-|",
            "  | --- | --- |  ",
            "--- | ---",
            "| :---: | ---: |",
        ] {
            assert!(is_table_separator(separator), "{separator:?}");
        }
        for prose in [
            "| Name | Value |",
            "a | b",
            "|",
            "",
            "1 | 2 - 3",
            "| a | - |",
        ] {
            assert!(!is_table_separator(prose), "{prose:?}");
        }
    }

    #[test]
    fn spoken_scripts_strip_code_tables_links_and_markup() {
        let reply = "## Result\n\nThe **build** passed; see [the log](https://ci.example/1) \
for _details_.\n\n```sh\ncargo test\n```\n\n| Step | Status |\n| --- | --- |\n| build | ok |\n\
\n- first\n* second\n1. third\n> quoted\n\nVisit https://example.com/a or <https://example.com/b>.\n\
\nEdit `Cargo.toml` in snake_case_path, 2*3*4, a * b.";
        assert_eq!(
            speech_markdown(reply),
            "Result\n\nThe build passed; see the log for details.\n\nStep, Status\nbuild, ok\n\n\
first\nsecond\nthird\nquoted\n\nVisit or .\n\nEdit Cargo.toml in snake_case_path, 2*3*4, a * b.",
            "fences and rules go, table rows become lists, markup collapses"
        );
        assert_eq!(
            speech_markdown("~~~\nhidden\n~~~\nvisible"),
            "visible",
            "a tilde fence also hides its content"
        );
        assert_eq!(
            speech_markdown("  \r\n\r\n\r\nx\u{7}\u{0}y  \n\r\n"),
            "xy",
            "control characters are dropped; blank runs collapse"
        );
        assert_eq!(
            speech_markdown("no [link] target ![alt text](a_b.png)"),
            "no link target alt text"
        );
        assert_eq!(strip_inline("### Title ###"), "Title ###");
        assert_eq!(strip_inline("- [x] done"), "done");
        assert_eq!(
            strip_inline("__init__ and ~~gone~~ and *that*"),
            "init and gone and that"
        );
        assert_eq!(
            strip_inline("not_a_link [bracket"),
            "not_a_link [bracket",
            "an unclosed bracket stays"
        );
        assert_eq!(
            strip_inline("a.b < c > d"),
            "a.b < c > d",
            "comparison operators are not addresses"
        );
        assert_eq!(speech_markdown(""), "");

        let id = "01a2badf-226b-7770-9c89-89afef9eaf16";
        assert_eq!(
            strip_inline(&format!("See [Design](neha:thread/{id}) now.")),
            "See Design now."
        );
        assert_eq!(strip_inline(&format!("[](neha:file/{id})")), "");
        assert_eq!(strip_inline(&format!("Open {id}.")), "Open .");

        let uri = format!("neha:thread/{id}");
        let plain = strip_inline(&format!("See {uri} now."));
        assert_eq!(plain, "See  now.");
        assert!(!plain.contains("neha:"), "{plain}");
        assert!(!plain.contains(id), "{plain}");
        assert_eq!(
            speech_markdown(&format!("```\n{uri}\n```\nSee {uri} now.")),
            "See  now.",
            "a fenced block still hides its content and prose strips the URI"
        );
    }

    #[test]
    fn spoken_scripts_are_bounded_rewrites_of_the_reply() {
        assert!(acceptable_script(700, "Short script."));
        assert!(!acceptable_script(700, ""));
        assert!(!acceptable_script(700, "bad\0script"));
        assert!(!acceptable_script(100, &"s".repeat(401)));
        assert!(acceptable_script(100, &"s".repeat(400)));
        assert!(acceptable_script(4096, &"s".repeat(MAX_SPEECH_CHARS)));
    }

    #[test]
    fn timestamp_candidate_rank_prefers_whisper_then_custom_then_gpt4o_transcribe() {
        assert_eq!(super::timestamp_candidate_rank("whisper-1"), 0);
        assert_eq!(super::timestamp_candidate_rank("whisper-large-v3-turbo"), 0);
        assert_eq!(super::timestamp_candidate_rank("custom-stt-v2"), 1);
        assert_eq!(super::timestamp_candidate_rank("gpt-4o-transcribe"), 2);
        assert_eq!(super::timestamp_candidate_rank("gpt-4o-mini-transcribe"), 2);
    }

    #[test]
    fn context_terms_extract_recent_terms_and_skip_old_history() {
        let names = vec![
            "Research Bot".to_owned(),
            "Release Board".to_owned(),
            "Neha".to_owned(),
        ];
        let texts = [
            "Please deploy “Project Aurora” with `voice.toml` and config_alpha for Research Bot.",
            "The second turn mentions Project_Aurora, 12345 and the.",
            "Use “Bluebird” and beta.v2 for the Release Board; the config_alpha repeats.",
            "Third recent turn has gamma-service.",
            "Fourth recent turn has delta.input.",
            "Fifth recent turn has epsilon_42.",
            "Old history has legacyterm and excluded.toml.",
        ];
        let terms = context_terms_from_history(Some(&texts), &names);
        for expected in [
            "Project Aurora",
            "voice.toml",
            "config_alpha",
            "Research Bot",
            "Project_Aurora",
            "Bluebird",
            "beta.v2",
            "gamma-service",
            "delta.input",
            "epsilon_42",
            "Release Board",
        ] {
            assert!(
                terms.iter().any(|term| term == expected),
                "missing {expected}: {terms:?}"
            );
        }
        for forbidden in ["legacyterm", "excluded.toml", "12345", "the", "Please"] {
            assert!(
                terms
                    .iter()
                    .all(|term| !term.eq_ignore_ascii_case(forbidden)),
                "unexpected {forbidden}: {terms:?}"
            );
        }
        assert!(
            terms.iter().all(|term| term != "Neha"),
            "known names only appear when the history mentions them: {terms:?}"
        );
        assert_eq!(
            terms
                .iter()
                .filter(|term| term.eq_ignore_ascii_case("config_alpha"))
                .count(),
            1,
            "case-insensitive duplicates keep the newest occurrence once"
        );
        assert!(
            terms.iter().position(|term| term == "Project Aurora")
                < terms.iter().position(|term| term == "epsilon_42"),
            "newer terms come before older ones: {terms:?}"
        );
    }

    #[test]
    fn context_terms_redact_compound_credentials_and_pem_blocks() {
        let texts = [
            "Use AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY and AWS_SECRET_ACCESS_KEY = wJalrSecond/K7Second for the bucket.",
            "Set DATABASE_PASSWORD is BlueDragon2024 before deploy; DATABASE_PASSWORD is \"BlueDragon2026\" stays hidden.",
            "secret_key = abcdef123456 and client_secret: \"q8w9e7r6t5y4\" and client_id: visible-id.",
            "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7\n-----END PRIVATE KEY-----",
            "Also DATABASE_PASSWORD \"BlueDragon2025\", {\"token\":\"jwt-secret-value\"} and API_KEY hunter2 stay private; leave glpat-abc123, hf_abc123, sk-ant-abc123, shpat_abc123 and dop_v1_abc123 out.",
            "Keep kube-ops, \"Bluebird\", voice.toml and config_alpha, plus normal_identifier.",
        ];
        let terms = context_terms_from_history(Some(&texts), &[]);
        let joined = terms.join(" ");
        for forbidden in [
            "wJalrXUtnFEMI",
            "K7MDENG",
            "bPxRfiCYEXAMPLEKEY",
            "wJalrSecond",
            "K7Second",
            "BlueDragon2024",
            "BlueDragon2025",
            "BlueDragon2026",
            "abcdef123456",
            "q8w9e7r6t5y4",
            "jwt-secret-value",
            "hunter2",
            "glpat-abc123",
            "hf_abc123",
            "sk-ant-abc123",
            "shpat_abc123",
            "dop_v1_abc123",
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7",
            "PRIVATE KEY",
            "BEGIN",
        ] {
            assert!(
                !joined.contains(forbidden),
                "credential or PEM content leaked ({forbidden}): {terms:?}"
            );
        }
        for expected in [
            "kube-ops",
            "Bluebird",
            "voice.toml",
            "config_alpha",
            "normal_identifier",
            "client_id",
            "visible-id",
        ] {
            assert!(
                terms.iter().any(|term| term == expected),
                "missing {expected}: {terms:?}"
            );
        }
    }

    #[test]
    fn context_terms_redact_unicode_credentials_and_unprefixed_random_tokens() {
        let texts = [
            "登录密码是 BlueDragon2025，数据库密钥：q8w9e7r6t5y4，访问令牌 = abcDEF123456xyz，授权码为 AUTH-code-9988。",
            "验证码 123456，私钥“MIIEvQIBADAN” 不要记；口令是hunter2。",
            "“密码是 hunter2” 与 “密钥: Xq7bT9mP2vL8” 都别当热词；保留 kube-ops、voice.toml 和 ProjectAurora。",
            "随机串 Xq7bT9mP2vL8 与 A1b2C3d4E5f6G7 要过滤；路径 /tmp/ReportAurora2026 和 deploy/ProjectAurora2026 可保留。",
        ];
        let terms = context_terms_from_history(Some(&texts), &[]);
        let joined = terms.join(" ");
        for forbidden in [
            "BlueDragon2025",
            "q8w9e7r6t5y4",
            "abcDEF123456xyz",
            "AUTH-code-9988",
            "123456",
            "MIIEvQIBADAN",
            "hunter2",
            "Xq7bT9mP2vL8",
            "A1b2C3d4E5f6G7",
            "密码",
            "密钥",
            "令牌",
            "验证码",
            "口令",
            "私钥",
        ] {
            assert!(
                !joined.contains(forbidden),
                "Unicode credential or random token leaked ({forbidden}): {terms:?}"
            );
        }
        for expected in [
            "kube-ops",
            "voice.toml",
            "ProjectAurora",
            "ReportAurora2026",
            "ProjectAurora2026",
        ] {
            assert!(
                terms.iter().any(|term| term == expected),
                "missing {expected}: {terms:?}"
            );
        }
    }

    #[test]
    fn context_terms_ordinary_key_and_secret_sentences_keep_later_identifiers() {
        let texts = [
            "Set the api key. Keep kube-ops, voice.toml, config_alpha, ProjectAurora.",
            "Make sure the secret is set before deploying kube-ops and voice.toml.",
        ];
        let terms = context_terms_from_history(Some(&texts), &[]);
        for expected in ["kube-ops", "voice.toml", "config_alpha", "ProjectAurora"] {
            assert!(
                terms.iter().any(|term| term == expected),
                "ordinary key/secret prose must not swallow later {expected}: {terms:?}"
            );
        }
        for not_a_hotword in ["key", "secret", "before", "deploying"] {
            assert!(
                terms
                    .iter()
                    .all(|term| !term.eq_ignore_ascii_case(not_a_hotword)),
                "plain prose word {not_a_hotword} should not be a hotword: {terms:?}"
            );
        }
    }

    #[test]
    fn context_terms_keep_known_names_and_quoted_common_words() {
        let names = vec!["Build".to_owned(), "Version".to_owned()];
        let terms = context_terms_from_history(
            Some(&["Build and Version were named; “Explain” was quoted."]),
            &names,
        );
        for expected in ["Build", "Version", "Explain"] {
            assert!(
                terms.iter().any(|term| term == expected),
                "known names and quoted words bypass common-English noise filtering: {terms:?}"
            );
        }
        let plain = context_terms_from_history(Some(&["Explain Build Version well-known."]), &[]);
        for noise in ["Explain", "Build", "Version", "well-known"] {
            assert!(
                plain.iter().all(|term| !term.eq_ignore_ascii_case(noise)),
                "unquoted plain noise {noise} stays filtered: {plain:?}"
            );
        }
    }

    #[test]
    fn context_terms_skip_plain_english_noise_but_keep_identifiers() {
        let texts = [
            "Explain ready Deploy Run Build Check rotate share expires soon said left Set flow page Meet Version well-known well-tested.",
            "Keep kube-ops, ProjectAurora, voice.toml, config_alpha and “Quoted Term”.",
        ];
        let terms = context_terms_from_history(Some(&texts), &[]);
        let lower: Vec<String> = terms.iter().map(|term| term.to_lowercase()).collect();
        for noise in [
            "explain",
            "ready",
            "deploy",
            "run",
            "build",
            "check",
            "rotate",
            "share",
            "expires",
            "soon",
            "said",
            "left",
            "set",
            "flow",
            "page",
            "meet",
            "version",
            "well-known",
            "well-tested",
        ] {
            assert!(
                lower.iter().all(|term| term != noise),
                "ordinary English noise stayed in the terms ({noise}): {terms:?}"
            );
        }
        for expected in [
            "kube-ops",
            "ProjectAurora",
            "voice.toml",
            "config_alpha",
            "Quoted Term",
        ] {
            assert!(
                terms.iter().any(|term| term == expected),
                "missing identifier or quoted term {expected}: {terms:?}"
            );
        }
    }

    #[test]
    fn context_terms_skip_credentials_sentences_and_numbers() {
        let texts = [
            "Never include \"sk-live-secret-123\" or `ghp_abcdefghijklmnop` or password=hunter2 or Authorization: Bearer abc123 or vault://my-secret.",
            "Also skip \"one two three four five six seven\" and 12345 and ...",
            "Keep voice.toml and “Bluebird”.",
        ];
        let terms = context_terms_from_history(Some(&texts), &[]);
        let joined = terms.join(" ");
        for forbidden in [
            "sk-live-secret-123",
            "ghp_abcdefghijklmnop",
            "hunter2",
            "abc123",
            "my-secret",
            "vault",
            "one two three",
            "12345",
        ] {
            assert!(
                !joined.contains(forbidden),
                "sensitive or sentence text leaked ({forbidden}): {terms:?}"
            );
        }
        assert!(terms.iter().any(|term| term == "voice.toml"), "{terms:?}");
        assert!(terms.iter().any(|term| term == "Bluebird"), "{terms:?}");

        // Quoted JSON and CJK credential labels (including prefixed compound keys)
        // must not leak their secret values.
        let quoted_secrets = [
            r#"{"密码": "Secret123", "管理员密码": "AdminPass77", "token": "Tok987654"}"#,
            "“密码”是 hunter2，“登录密码”是 LoginKey88，‘密钥’：AbcDef99，「口令」为 TopSecret42",
            "Keep ProjectAurora safe.",
        ];
        let quoted_terms = context_terms_from_history(Some(&quoted_secrets), &[]);
        let quoted_joined = quoted_terms.join(" ");
        for forbidden in [
            "Secret123",
            "AdminPass77",
            "Tok987654",
            "hunter2",
            "LoginKey88",
            "AbcDef99",
            "TopSecret42",
        ] {
            assert!(
                !quoted_joined.contains(forbidden),
                "quoted credential value leaked ({forbidden}): {quoted_terms:?}"
            );
        }
        assert!(
            quoted_terms.iter().any(|term| term == "ProjectAurora"),
            "{quoted_terms:?}"
        );
    }

    #[test]
    fn context_terms_bound_count_and_character_budget() {
        let short_messages: Vec<String> = (0..6)
            .map(|message| {
                (0..8)
                    .map(|index| format!("t{:02}", message * 8 + index))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .chain(std::iter::once("oldterm".to_owned()))
            .collect();
        let short_refs: Vec<&str> = short_messages.iter().map(String::as_str).collect();
        let terms = context_terms_from_history(Some(&short_refs), &[]);
        assert_eq!(terms.len(), MAX_CONTEXT_TERMS);
        assert!(terms.iter().any(|term| term == "t00"), "{terms:?}");
        assert!(
            terms.iter().all(|term| term != "t30"),
            "terms after the cap stay out: {terms:?}"
        );
        assert!(terms.iter().all(|term| term != "oldterm"));
        let joined_chars =
            terms.iter().map(|term| term.chars().count()).sum::<usize>() + (terms.len() - 1) * 2;
        assert!(joined_chars <= MAX_CONTEXT_TERMS_CHARS);

        let long_messages: Vec<String> = (0..6)
            .map(|message| {
                (0..8)
                    .map(|index| format!("identifier{:02}{}", message * 8 + index, "x".repeat(20)))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        let long_refs: Vec<&str> = long_messages.iter().map(String::as_str).collect();
        let long_terms = context_terms_from_history(Some(&long_refs), &[]);
        let long_joined = long_terms
            .iter()
            .map(|term| term.chars().count())
            .sum::<usize>()
            + long_terms.len().saturating_sub(1) * 2;
        assert!(long_terms.len() <= MAX_CONTEXT_TERMS);
        assert!(
            long_joined <= MAX_CONTEXT_TERMS_CHARS,
            "the character budget bounds long identifier terms: {long_joined}"
        );

        let cjk_text = (0..40)
            .map(|index| format!("“语音识别{index:02}”"))
            .collect::<Vec<_>>()
            .join(" ");
        let cjk_terms = context_terms_from_history(Some(&[cjk_text.as_str()]), &[]);
        let cjk_joined = cjk_terms
            .iter()
            .map(|term| term.chars().count())
            .sum::<usize>()
            + cjk_terms.len().saturating_sub(1) * 2;
        assert!(
            cjk_terms.len() < MAX_CONTEXT_TERMS,
            "CJK terms respect the character budget before the term cap: {cjk_terms:?}"
        );
        assert!(
            cjk_joined <= MAX_CONTEXT_TERMS_CHARS,
            "CJK terms stay within the conservative character budget: {cjk_joined}"
        );
        let prompt = context_terms_prompt(&cjk_terms).unwrap();
        assert!(
            prompt.chars().count() <= 200,
            "CJK prompt stays within roughly 200 characters: {prompt}"
        );
        assert!(
            15 + cjk_joined <= 200,
            "the polish Context terms line also stays within roughly 200 characters"
        );
    }

    #[test]
    fn context_terms_empty_history_and_read_failure_yield_no_prompt() {
        let names = vec!["Research Bot".to_owned()];
        assert!(context_terms_from_history(None, &names).is_empty());
        assert!(context_terms_from_history(Some(&[]), &names).is_empty());
        assert!(
            context_terms_from_history(Some(&["", "   "]), &names).is_empty(),
            "empty messages do not create a names-only prompt"
        );
        assert!(context_terms_prompt(&[]).is_none());
        assert_eq!(
            context_terms_prompt(&["Project Aurora".to_owned()]),
            Some("Terms: Project Aurora".to_owned())
        );
    }
}
