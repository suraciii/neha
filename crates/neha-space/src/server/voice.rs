//! Voice input: speech-to-text Model discovery and transcription endpoints.
//!
//! `GET /api/voice/config` lists the speech-to-text Models the signed-in
//! Account may use, in the order the automatic choice follows, and names the
//! automatic pick. `POST /api/voice/transcribe` sends one recording's original
//! bytes to the chosen OpenAI-compatible Provider, bills the call through the
//! shared usage ledger, and optionally tidies the transcript through the
//! existing lightweight assist path. Nothing here transcodes audio or keeps a
//! transcript in the record.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use neha::billing::{CallEstimate, UsageMeter as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::model::{SpeechRole, speech_role_for_name};
use neha::surface::ProviderProtocol;
use neha::usage::{ModelPricing, ProviderScope};
use neha_model_client::{ModelError, TranscribeReply, TranscribeRequest};
use neha_record::billing::{DeploymentModelCatalog, RunUsageMeter, provider_label};
use neha_record::state::{ModelView, ProviderView, State as RecordState, StateAccess as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::assist_llm::{AssistKind, AssistPrompt, VOICE_POLISH_MAX_OUTPUT};
use crate::error::ApiError;

use super::{Authed, SpaceServer};

/// The largest recording one transcription request may carry.
pub(crate) const MAX_VOICE_AUDIO_BYTES: usize = 25 * 1024 * 1024;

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

/// The static instruction for tidying a spoken transcript.
const POLISH_SYSTEM: &str = "You tidy a spoken transcript for a chat input box. Keep the \
speaker's language and meaning. Remove filler words and false starts, apply self-corrections, \
fix obvious punctuation, and correct clearly intended names from the Names list. Reply with \
only the tidied text.";

/// One speech-to-text Model a client may select.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct VoiceModelOption {
    provider_id: Id,
    provider_name: String,
    provider_scope: ProviderScope,
    model_id: Id,
    model: String,
    display_name: String,
}

/// The answer to `GET /api/voice/config`.
#[derive(Debug, Serialize)]
pub(super) struct VoiceConfigResponse {
    available: bool,
    auto: Option<VoiceModelOption>,
    models: Vec<VoiceModelOption>,
}

/// One speech-to-text Model the acting Account may call.
#[derive(Clone)]
struct Candidate {
    model: ModelView,
    provider: ProviderView,
    protocol: ProviderProtocol,
    scope: ProviderScope,
    deployment: bool,
}

impl Candidate {
    /// Projects the candidate into the wire option.
    fn option(&self) -> VoiceModelOption {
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
        }
    }
}

/// One resolved transcription target and its billing identity.
struct Target {
    base_url: String,
    api_key: String,
    model_name: String,
    provider_id: Id,
    provider_label: String,
    model_id: Id,
    scope: ProviderScope,
    protocol: ProviderProtocol,
    pricing: Option<ModelPricing>,
}

/// The optional override and hints a transcription carries.
#[derive(Debug, Default, Deserialize)]
pub(super) struct TranscribeQuery {
    polish: Option<String>,
    duration_ms: Option<u64>,
    provider: Option<Id>,
    model: Option<Id>,
    chat: Option<Id>,
}

/// Lists the speech-to-text Models the Account may use, in automatic order.
pub(super) async fn config(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<VoiceConfigResponse>, ApiError> {
    let candidates = candidates_for(&server, account.id).await?;
    let models: Vec<VoiceModelOption> = candidates.iter().map(Candidate::option).collect();
    let auto = models.first().cloned();
    Ok(Json(VoiceConfigResponse {
        available: auto.is_some(),
        auto,
        models,
    }))
}

/// Transcribes one recording and optionally tidies its transcript.
pub(super) async fn transcribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    headers: HeaderMap,
    query: Result<Query<TranscribeQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    {
        let context = server.command_context();
        crate::commands::admit_write_gate(&context, account.id, false, true).await?;
    }
    let voice_lock = server.voice_lock(account.id);
    let Ok(_in_flight) = voice_lock.try_lock() else {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "a voice transcription is already in progress; wait for it to finish",
        ));
    };
    let media_type = normalize_content_type(&headers)?;
    let bytes = recording_bytes(body)?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the voice request parameters are not valid"))?;
    let selection = match (query.provider, query.model) {
        (Some(provider), Some(model)) => Some((provider, model)),
        (None, None) => None,
        _ => {
            return Err(ApiError::invalid_argument(
                "a voice Model override needs both provider and model",
            ));
        }
    };
    let duration_ms = query
        .duration_ms
        .unwrap_or(0)
        .min(MAX_DURATION_MILLISECONDS);
    let polish = query.polish.as_deref().is_some_and(flag_enabled);

    let candidates = candidates_for(&server, account.id).await?;
    let candidate = choose_candidate(candidates, selection)?;
    let target = resolve_target(&server, &candidate).await?;

    let delegated = server
        .plane
        .delegated_models()
        .map(|(space_id, delegated)| (space_id, Arc::clone(delegated)));
    let space_id = delegated
        .as_ref()
        .map(|(space_id, _)| *space_id)
        .or_else(|| server.plane.space_id.parse::<Id>().ok());
    let delegated_models = delegated.map(|(_, delegated)| delegated);
    let mut meter = RunUsageMeter::transcribe(
        server.store.record(),
        server.expiry.clock(),
        delegated_models,
        space_id,
        account.id,
        target.scope,
        target.provider_id,
        target.provider_label.clone(),
        target.model_id,
        target.model_name.clone(),
        target.pricing.clone(),
    )
    .with_reservations(Arc::clone(&server.plane.quota_reservations));
    if let Some(worker) = server.plane.worker_runtime.as_ref() {
        meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
    }
    let reservation = meter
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
        })?;

    let provider = target.provider_id.to_string();
    let reply = match server
        .model
        .transcribe(&TranscribeRequest {
            base_url: &target.base_url,
            api_key: &target.api_key,
            model: &target.model_name,
            provider: &provider,
            provider_scope: target.scope,
            protocol: target.protocol,
            media_type,
            audio: bytes.as_ref(),
        })
        .await
    {
        Ok(reply) => reply,
        Err(error) => {
            let (api_error, kind, status) = transcribe_error(error);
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
    };
    let TranscribeReply {
        text,
        usage,
        audio_milliseconds,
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
    let text = if polish && !raw_text.is_empty() {
        polish_transcript(&server, account.id, query.chat, &raw_text).await
    } else {
        raw_text.clone()
    };
    let polished = text != raw_text;
    tracing::info!(
        target: "neha::voice",
        event = "voice.transcribe",
        ok = true,
        provider_scope = target.scope.as_str(),
        model = %target.model_name,
        duration_ms = billed_audio_ms,
        polished,
        empty = raw_text.is_empty(),
        "voice transcription finished"
    );
    Ok(Json(json!({
        "raw_text": raw_text,
        "text": text,
    })))
}

/// Builds the ordered speech-to-text candidates available to one Account.
async fn candidates_for(server: &SpaceServer, account: Id) -> Result<Vec<Candidate>, ApiError> {
    let catalog =
        crate::model::deployment::load_deployment_catalog(server.plane.delegated_models()).await;
    let state = server
        .plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let mut candidates = state_candidates(&state, account);
    drop(state);
    if let Some(catalog) = catalog.as_ref() {
        candidates.extend(deployment_candidates(catalog));
    }
    sort_candidates(&mut candidates);
    Ok(candidates)
}

/// Lists the Space and own Personal speech-to-text Models a candidate view may use.
fn state_candidates(state: &RecordState, account: Id) -> Vec<Candidate> {
    let allow_personal = state.allow_personal_providers();
    state
        .models
        .values()
        .filter_map(|model| {
            if speech_role_for_name(&model.name) != Some(SpeechRole::Transcribe) {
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
            if !openai_compatible(protocol) {
                return None;
            }
            Some(Candidate {
                model: model.clone(),
                provider: provider.clone(),
                protocol,
                scope,
                deployment: false,
            })
        })
        .collect()
}

/// Lists the Deployment speech-to-text Models an Account may use.
fn deployment_candidates(catalog: &DeploymentModelCatalog) -> Vec<Candidate> {
    catalog
        .models
        .iter()
        .filter_map(|model| {
            if speech_role_for_name(&model.name) != Some(SpeechRole::Transcribe) {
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
            if !openai_compatible(protocol) {
                return None;
            }
            Some(Candidate {
                model: model.clone(),
                provider: provider.clone(),
                protocol,
                scope: ProviderScope::Deployment,
                deployment: true,
            })
        })
        .collect()
}

/// Parses one Provider's stored protocol name.
fn parse_protocol(provider: &ProviderView) -> Option<ProviderProtocol> {
    serde_json::from_value(Value::String(provider.protocol.clone())).ok()
}

/// Returns whether a protocol can serve the OpenAI-compatible transcription endpoint.
fn openai_compatible(protocol: ProviderProtocol) -> bool {
    matches!(
        protocol,
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
    )
}

/// Orders candidates by scope, preferred Model names, and stable tie-breakers.
fn sort_candidates(candidates: &mut [Candidate]) {
    candidates.sort_by(|left, right| {
        scope_rank(left.scope)
            .cmp(&scope_rank(right.scope))
            .then_with(|| {
                preference_rank(&left.model.name).cmp(&preference_rank(&right.model.name))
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

/// Ranks one Model name against the preferred speech-to-text families.
fn preference_rank(name: &str) -> usize {
    let lower = name.trim().to_ascii_lowercase();
    VOICE_MODEL_PREFERENCE
        .iter()
        .position(|preferred| lower.contains(preferred))
        .unwrap_or(usize::MAX)
}

/// Returns the label a Provider is shown and billed under.
///
/// An unnamed custom Provider falls back to its host and port, the same label
/// its usage ledger rows carry, rather than an opaque identifier.
fn provider_display_name(provider: &ProviderView) -> String {
    provider_label(provider)
}

/// Selects the requested or automatic candidate.
fn choose_candidate(
    candidates: Vec<Candidate>,
    selection: Option<(Id, Id)>,
) -> Result<Candidate, ApiError> {
    match selection {
        Some((provider, model)) => candidates
            .into_iter()
            .find(|candidate| candidate.provider.id == provider && candidate.model.id == model)
            .ok_or_else(|| ApiError::invalid_argument("the selected voice Model is not available")),
        None => candidates.into_iter().next().ok_or_else(|| {
            ApiError::invalid_argument(
                "no speech-to-text Model is connected; add one in Models settings",
            )
        }),
    }
}

/// Resolves the Provider key or Deployment runtime for one candidate.
async fn resolve_target(server: &SpaceServer, candidate: &Candidate) -> Result<Target, ApiError> {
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
        if !openai_compatible(protocol) {
            return Err(ApiError::invalid_argument(
                "the Deployment hosted Model does not support transcription",
            ));
        }
        let provider_label = provider_label(&runtime.provider);
        return Ok(Target {
            base_url: runtime.provider.base_url,
            api_key: runtime.api_key,
            model_name: runtime.model.name,
            provider_id: runtime.provider.id,
            provider_label,
            model_id: runtime.model.id,
            scope: ProviderScope::Deployment,
            protocol,
            pricing: runtime.model.pricing,
        });
    }
    let api_key = match server.secrets.provider_key(candidate.provider.id).await {
        Ok(key) => key,
        Err(_) => {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.transcribe",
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
        pricing: candidate.model.pricing.clone(),
    })
}

/// Maps one Model client failure to the stable HTTP refusal vocabulary.
fn transcribe_error(error: ModelError) -> (ApiError, &'static str, Option<u16>) {
    match error {
        ModelError::RateLimited { status, .. } => (
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                "the speech-to-text Provider is busy; try again shortly",
            ),
            "rate_limited",
            Some(status),
        ),
        ModelError::Unauthorized { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                "the speech-to-text Provider rejected its credential; check the Provider in Models settings",
            ),
            "unauthorized",
            Some(status),
        ),
        ModelError::Request { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                "the speech-to-text Provider refused the request",
            ),
            "request",
            Some(status),
        ),
        ModelError::Server { status, .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                "the speech-to-text Provider did not answer; try again",
            ),
            "server",
            Some(status),
        ),
        ModelError::Transport { .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                "the speech-to-text Provider did not answer; try again",
            ),
            "transport",
            None,
        ),
        ModelError::Protocol { .. } => (
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Unavailable,
                "the speech-to-text Provider did not answer; try again",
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
                    "the speech-to-text Provider did not answer; try again",
                ),
                "other",
                status,
            )
        }
    }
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

/// Tidies one transcript through the assist path, falling back to the raw text.
async fn polish_transcript(
    server: &SpaceServer,
    account: Id,
    chat: Option<Id>,
    raw_text: &str,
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
    let input = format!("Names: {names_text}\nTranscript: {raw_text}");
    let max_output = u32::try_from(raw_text.chars().count().saturating_mul(2))
        .unwrap_or(u32::MAX)
        .clamp(128, VOICE_POLISH_MAX_OUTPUT);
    let mut prompt = AssistPrompt::new(AssistKind::VoicePolish, POLISH_SYSTEM, input);
    prompt.max_output = max_output;
    let Some(output) = server
        .plane
        .assist
        .complete_uncached(server.plane.as_ref(), account, prompt)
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
        MAX_POLISH_NAME_CHARS, MAX_POLISH_NAMES, acceptable_polish, clean_polish_name,
        flag_enabled, normalize_content_type, preference_rank,
    };
    use axum::http::HeaderMap;
    use axum::http::header::CONTENT_TYPE;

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
        assert_eq!(preference_rank("GPT-4o-Transcribe"), 0);
        assert_eq!(preference_rank("whisper-large-v3-turbo"), 2);
        assert_eq!(preference_rank("FunAudioLLM/SenseVoiceSmall"), 5);
        assert_eq!(preference_rank("custom-stt"), usize::MAX);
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
}
