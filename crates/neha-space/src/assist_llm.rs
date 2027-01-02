//! Shared lightweight read-only LLM assistance.
//!
//! One [`Assist`] lives on the command plane and serves small helper tasks;
//! the WeChat batch summary is the first caller. It is deliberately narrow:
//!
//! - **One Model-resolution rule.** [`Assist::complete`] resolves the acting
//!   Account's Model through the same [`ReviewSource::resolve`] order as Auto
//!   review (the Space's explicit choice, the deployment's configured Model,
//!   the effective default, then the acting User's own Personal Model). It
//!   keeps no second copy of that order.
//! - **KV-friendly prompt shape.** The static system prefix always comes first
//!   and the dynamic, already-redacted user input comes second, so a Provider's
//!   prompt cache can reuse the system prefix across calls.
//! - **Bounded and tool-free.** Every call offers no tools, asks for
//!   `thinking: Off`, caps output at [`ASSIST_MAX_OUTPUT`] tokens (256) —
//!   except the transcript polish, whose larger rewrite may request up to
//!   [`VOICE_POLISH_MAX_OUTPUT`] (1024), and the read-aloud script, whose
//!   spoken summary of a long reply may request up to
//!   [`VOICE_SPEECH_MAX_OUTPUT`] (1024) — and is cut off after
//!   [`ASSIST_TIMEOUT`] (4 seconds).
//! - **Silent degradation.** An absent Model, resolution failure, Provider
//!   error, timeout, quota or credit refusal, or empty reply returns `None`;
//!   failures are never cached and never surface as errors, so callers fall
//!   back to their deterministic output. Background tasks also yield once the
//!   remaining budget falls below a fifth (see
//!   [`AssistKind::skips_when_low_budget`]), leaving the tail of a Member's
//!   budget to the Run they are actually waiting on; the voice tasks a User
//!   asked for themselves never yield.
//! - **Metered and quota-admitted.** Before any upstream call, the call is
//!   admitted through the same Space quota and Deployment credit rules as a
//!   Run, and a successful reply writes one usage ledger row attributed to the
//!   acting User under the existing `review` call kind (so older Space readers
//!   can decode the shared ledger), with optional Primary Bot attribution and
//!   no Run id. Cache hits and failures write nothing, and no Run budget guard
//!   applies.
//! - **Privacy.** This module never reads the Vault, Chat bodies, or Files. It
//!   only receives the caller's static `system` prefix and already-redacted
//!   `input`, trims the reply, and logs no content.
//! - **Cache.** Replies are cached for 10 minutes per `(account, kind,
//!   sha256(kind + '\0' + system + '\0' + input))` in at most 256 entries. The
//!   fingerprint covers only the kind, system, and input — never a precise
//!   clock time — so callers keep fine-grained timestamps out of the
//!   fingerprinted input (a coarse bucket such as a day is fine) or they
//!   always miss. A caller whose reply needs its own validation and retry
//!   rules uses [`Assist::complete_uncached`] instead: the raw reply never
//!   enters this cache, while resolution, budget, quota, and usage metering
//!   stay the same.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::billing::UsageMeter as _;
use neha::id::Id;
use neha::surface::ThinkingLevel;
use sha2::{Digest as _, Sha256};

use neha_model_client::{ChatMessage, ChatRequest, ChatRole, ModelClient};
use neha_record::billing::{RunUsageMeter, provider_label};

/// The wall-clock ceiling of one assist call, including Provider retries.
pub(crate) const ASSIST_TIMEOUT: Duration = Duration::from_secs(4);

/// The greatest number of output tokens one assist call asks for.
pub(crate) const ASSIST_MAX_OUTPUT: u32 = 256;

/// The greatest number of output tokens a voice transcript polish may ask for.
///
/// Tidying a long spoken transcript is a rewrite rather than a short summary,
/// so this one task may request more tokens than the shared assist ceiling.
pub(crate) const VOICE_POLISH_MAX_OUTPUT: u32 = 1024;

/// The greatest number of output tokens a read-aloud script may ask for.
///
/// Turning a long reply into a spoken script keeps its conclusions and drops
/// its code and tables, so the script is shorter than the reply but still
/// longer than the shared assist ceiling allows.
pub(crate) const VOICE_SPEECH_MAX_OUTPUT: u32 = 1024;

/// The output ceiling of a regular next-prompt suggestion.
pub(crate) const NEXT_PROMPT_MAX_OUTPUT: u32 = 128;

/// The output ceiling of a next-prompt suggestion on a thinking-required Model.
///
/// A Model that cannot turn thinking off spends part of its reply budget on
/// reasoning tokens, so the next-prompt call widens its ceiling to cover them
/// while the shared four-second deadline stays in force.
pub(crate) const NEXT_PROMPT_THINKING_MAX_OUTPUT: u32 = 512;

/// How long one cached reply stays fresh.
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// The most cached replies one [`Assist`] keeps.
const CACHE_CAPACITY: usize = 256;

/// Which auxiliary task one assist call serves.
///
/// A later task adds its own variant when it lands; the stable name keeps cache
/// entries of different tasks apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AssistKind {
    /// A WeChat batch summary of finished Board Task results.
    WechatBatch,
    /// Three starting suggestions for an empty Bot Chat.
    ///
    /// This variant stays inside the Space: it is never serialized to the
    /// wire, and the usage ledger keeps attributing assist calls to the
    /// existing `review` call kind.
    ChatSuggestions,
    /// The Primary Bot digest card's summary of waiting work and recent Board
    /// Task results.
    Digest,
    /// Tidying a spoken transcript for a composer input box.
    ///
    /// The caller validates the reply and falls back to the raw transcript, so
    /// it uses the uncached path and this variant stays inside the Space too.
    VoicePolish,
    /// Rewriting a long reply as the spoken script read aloud.
    ///
    /// The caller validates the reply and falls back to a Markdown-stripped
    /// reading of the reply, so it uses the uncached path and this variant
    /// stays inside the Space too.
    VoiceSpeech,
    /// The User's likely next message after a Bot reply.
    ///
    /// The caller validates the reply itself and keeps its own single-flight
    /// and result cache, so it uses the uncached path; this variant stays
    /// inside the Space and is attributed to the existing `review` call kind.
    NextPrompt,
}

impl AssistKind {
    /// Returns the stable name that separates cache entries of different tasks.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::WechatBatch => "wechat_batch",
            Self::ChatSuggestions => "chat_suggestions",
            Self::Digest => "digest",
            Self::VoicePolish => "voice_polish",
            Self::VoiceSpeech => "voice_speech",
            Self::NextPrompt => "next_prompt",
        }
    }

    /// Whether this task is optional enough to skip itself when the remaining
    /// budget is below a fifth of its limit.
    ///
    /// The background tasks (WeChat batch, Chat suggestions, Digest) are
    /// conveniences whose fallback is deterministic, so they leave a nearly
    /// spent budget to the Run a Member is waiting on. Voice polish and speech
    /// are direct answers to something the User just did, so they spend the
    /// budget like any other User-requested call.
    pub(crate) const fn skips_when_low_budget(self) -> bool {
        match self {
            Self::WechatBatch | Self::ChatSuggestions | Self::Digest | Self::NextPrompt => true,
            Self::VoicePolish | Self::VoiceSpeech => false,
        }
    }
}

/// Returns the output-token ceiling one assist kind may request.
pub(crate) fn max_output_for(kind: AssistKind) -> u32 {
    match kind {
        AssistKind::VoicePolish => VOICE_POLISH_MAX_OUTPUT,
        AssistKind::VoiceSpeech => VOICE_SPEECH_MAX_OUTPUT,
        AssistKind::NextPrompt => NEXT_PROMPT_THINKING_MAX_OUTPUT,
        AssistKind::WechatBatch | AssistKind::ChatSuggestions | AssistKind::Digest => {
            ASSIST_MAX_OUTPUT
        }
    }
}

/// One assist request: a static system prefix and dynamic user input.
pub(crate) struct AssistPrompt {
    /// Which task this call serves; part of the cache fingerprint.
    pub kind: AssistKind,
    /// Static system instructions; placed first for Provider prompt caching.
    pub system: &'static str,
    /// Already-redacted dynamic input; placed in the User Message.
    pub input: String,
    /// Requested output ceiling; [`Assist::complete`] clamps it to
    /// [`ASSIST_MAX_OUTPUT`].
    pub max_output: u32,
    /// The Bot the usage row is attributed to; absent means the acting User's
    /// Primary Bot, the historical default.
    pub attribution_bot: Option<Id>,
}

impl AssistPrompt {
    /// Builds a prompt with the default output ceiling.
    pub(crate) fn new(kind: AssistKind, system: &'static str, input: String) -> Self {
        Self {
            kind,
            system,
            input,
            max_output: ASSIST_MAX_OUTPUT,
            attribution_bot: None,
        }
    }

    /// Attributes this call's usage row to one specific Bot instead of the
    /// acting User's Primary Bot.
    pub(crate) fn with_attribution_bot(mut self, bot: Id) -> Self {
        self.attribution_bot = Some(bot);
        self
    }
}

/// Returns the cache fingerprint of one prompt.
///
/// The digest covers the kind, the static system prefix, and the dynamic input
/// separated by NUL bytes. It carries no clock time of its own; callers keep
/// volatile timestamps out of `input` when they want cache hits.
pub(crate) fn fingerprint(kind: AssistKind, system: &str, input: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(kind.as_str().as_bytes());
    hash.update([0]);
    hash.update(system.as_bytes());
    hash.update([0]);
    hash.update(input.as_bytes());
    let digest = hash.finalize();
    let mut fingerprint = [0_u8; 32];
    fingerprint.copy_from_slice(&digest);
    fingerprint
}

type CacheKey = (Id, AssistKind, [u8; 32]);

#[derive(Clone)]
struct CacheEntry {
    output: String,
    expires_at: Instant,
}

/// Bounded in-memory cache of successful assist replies.
///
/// The clock is injected into [`AssistCache::get_at`] and
/// [`AssistCache::insert_at`] so tests prove hits, expiry, isolation, and
/// eviction without sleeping.
pub(crate) struct AssistCache {
    entries: HashMap<CacheKey, CacheEntry>,
}

impl AssistCache {
    /// Builds an empty cache.
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Returns the cached reply when one is stored for this prompt and fresh at
    /// `now`.
    pub(crate) fn get_at(
        &mut self,
        account: Id,
        kind: AssistKind,
        system: &str,
        input: &str,
        now: Instant,
    ) -> Option<String> {
        let key = (account, kind, fingerprint(kind, system, input));
        let entry = self.entries.get(&key)?;
        if now < entry.expires_at {
            return Some(entry.output.clone());
        }
        self.entries.remove(&key);
        None
    }

    /// Stores one successful reply at `now`.
    ///
    /// Expired entries are dropped first so they never occupy capacity, and when
    /// the cache is still full the soonest-expiring entry makes room.
    pub(crate) fn insert_at(
        &mut self,
        account: Id,
        kind: AssistKind,
        system: &str,
        input: &str,
        output: String,
        now: Instant,
    ) {
        self.entries.retain(|_, entry| entry.expires_at > now);
        let Some(expires_at) = now.checked_add(CACHE_TTL) else {
            return;
        };
        let key = (account, kind, fingerprint(kind, system, input));
        if !self.entries.contains_key(&key) && self.entries.len() >= CACHE_CAPACITY {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, CacheEntry { output, expires_at });
    }
}

/// A usage meter whose completed attempts are persisted after the assist
/// deadline instead of inside it.
///
/// The Model client calls `record_attempt` the instant a Provider reply lands.
/// Awaited inside the four-second budget, a slow ledger write could be
/// cancelled after the Provider already answered and bill without a row; this
/// wrapper only buffers the record, and [`Assist::complete_with`] drains it
/// outside the timeout.
struct DeferredMeter {
    inner: Mutex<Option<Arc<RunUsageMeter>>>,
    records: Mutex<Vec<(u32, neha::usage::Usage, Option<u64>)>>,
}

impl DeferredMeter {
    fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            records: Mutex::new(Vec::new()),
        }
    }

    fn set_inner(&self, meter: Arc<RunUsageMeter>) {
        if let Ok(mut slot) = self.inner.lock() {
            *slot = Some(meter);
        }
    }

    fn inner(&self) -> Option<Arc<RunUsageMeter>> {
        self.inner.lock().ok().and_then(|slot| slot.clone())
    }

    fn take(&self) -> Vec<(u32, neha::usage::Usage, Option<u64>)> {
        self.records
            .lock()
            .map(|mut records| std::mem::take(&mut *records))
            .unwrap_or_default()
    }
}

impl neha::billing::UsageMeter for DeferredMeter {
    fn scope(&self) -> neha::usage::ProviderScope {
        self.inner()
            .map(|meter| neha::billing::UsageMeter::scope(meter.as_ref()))
            .unwrap_or(neha::usage::ProviderScope::Space)
    }

    fn begin_attempt(
        &self,
        estimate: neha::billing::CallEstimate,
    ) -> neha::billing::BoxMeterFuture<'_, Result<Option<neha::billing::ReservationGuard>, String>>
    {
        let inner = self.inner();
        Box::pin(async move {
            match inner {
                Some(meter) => meter.begin_attempt(estimate).await,
                None => Err("the assist meter is not ready".to_owned()),
            }
        })
    }

    fn record_attempt(
        &self,
        attempt: u32,
        usage: neha::usage::Usage,
        reported_cost_micro_usd: Option<u64>,
    ) -> neha::billing::BoxMeterFuture<'_, ()> {
        if let Ok(mut records) = self.records.lock() {
            records.push((attempt, usage, reported_cost_micro_usd));
        }
        Box::pin(async {})
    }
}

/// The handles one assist call reads besides its prompt.
///
/// The command plane and a command context both build this narrow bundle, so
/// the helper never depends on the whole plane.
pub(crate) struct AssistDeps<'a> {
    /// The Model resolution source: Space state, approvals policy, Provider
    /// keys, identity, and the Deployment-hosted Models.
    pub(crate) source: crate::commands::bot_ports::ReviewSource<'a>,
    /// The immutable identifier of this Space.
    pub(crate) space_id: &'a str,
    /// The clock usage rows are stamped with.
    pub(crate) expiry: &'a neha_bot::expiry::Expiry,
    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    pub(crate) reservations: &'a Arc<neha_record::billing::QuotaReservations>,
    /// Per-Space in-memory flag for deferred Deployment usage debits.
    pub(crate) unsynced_deployment: &'a Arc<neha_record::billing::UnsyncedDeploymentFlag>,
    /// The Worker manager metered usage re-checks admission on, when this
    /// Space runs Workers.
    pub(crate) worker: Option<&'a Arc<crate::workers::WorkerRuntime>>,
}

/// The shared lightweight read-only LLM helper held on the command plane.
pub(crate) struct Assist {
    client: Arc<ModelClient>,
    cache: Mutex<AssistCache>,
    timeout: Duration,
    #[cfg(any(test, feature = "test-support"))]
    timeout_override_micros: std::sync::atomic::AtomicU64,
}

impl Assist {
    /// Builds the helper sharing the Space's Model client.
    pub(crate) fn new(client: Arc<ModelClient>) -> Self {
        Self::with_client_timeout(client, ASSIST_TIMEOUT)
    }

    /// Builds the helper with a custom timeout for deterministic tests.
    #[cfg(test)]
    pub(crate) fn with_timeout(client: Arc<ModelClient>, timeout: Duration) -> Self {
        Self::with_client_timeout(client, timeout)
    }

    /// Overrides this Space's assist timeout in tests without process-global state;
    /// `Duration::ZERO` restores the default timeout.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_timeout_for_test(&self, timeout: Duration) {
        let micros = u64::try_from(timeout.as_micros()).unwrap_or(u64::MAX);
        self.timeout_override_micros
            .store(micros, std::sync::atomic::Ordering::Relaxed);
    }

    fn effective_timeout(&self) -> Duration {
        #[cfg(any(test, feature = "test-support"))]
        {
            let micros = self
                .timeout_override_micros
                .load(std::sync::atomic::Ordering::Relaxed);
            if micros > 0 {
                return Duration::from_micros(micros);
            }
        }
        self.timeout
    }

    fn with_client_timeout(client: Arc<ModelClient>, timeout: Duration) -> Self {
        Self {
            client,
            cache: Mutex::new(AssistCache::new()),
            timeout,
            #[cfg(any(test, feature = "test-support"))]
            timeout_override_micros: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Completes one prompt for `acting`, returning `None` on any failure.
    ///
    /// A fresh cache hit answers before Model resolution and costs nothing.
    /// Otherwise one timeout budget covers the whole call: resolving the acting
    /// Account's Model through the same resolution order Auto review uses (the
    /// Deployment catalog, quota policy, and Provider key reads), constructing
    /// the quota-admitted usage meter, and calling the Provider. A reply is
    /// cached only after it trims to non-empty text; timeouts, quota or credit
    /// refusals, Provider errors, an absent Model, and empty replies return
    /// `None` and leave the cache untouched.
    pub(crate) async fn complete(
        &self,
        deps: &AssistDeps<'_>,
        acting: Id,
        prompt: AssistPrompt,
    ) -> Option<String> {
        self.complete_with(deps, acting, prompt, true, None).await
    }

    /// Completes one prompt for `acting` without reading or writing the reply
    /// cache, returning `None` on any failure.
    ///
    /// A caller that validates the reply itself — an off-spec or invalid
    /// answer must be retried on the next call rather than answered from a
    /// cached raw reply — uses this path. Model resolution, the single
    /// timeout budget, quota and credit admission, usage metering under the
    /// `review` call kind, and silent degradation are identical to
    /// [`Assist::complete`]; only the reply cache is bypassed, so failures
    /// still write nothing.
    pub(crate) async fn complete_uncached(
        &self,
        deps: &AssistDeps<'_>,
        acting: Id,
        prompt: AssistPrompt,
    ) -> Option<String> {
        self.complete_with(deps, acting, prompt, false, None).await
    }

    /// Completes one uncached prompt that an in-flight cancellation can stop.
    ///
    /// `abort_watch` carrying `true` before the request starts returns `None`
    /// without reaching the Provider; a signal while the request streams ends
    /// the attempt promptly. The caller still validates and caches the reply
    /// itself, so the shared reply cache is never touched.
    pub(crate) async fn complete_uncached_with_abort(
        &self,
        deps: &AssistDeps<'_>,
        acting: Id,
        prompt: AssistPrompt,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Option<String> {
        self.complete_with(deps, acting, prompt, false, abort_watch)
            .await
    }

    /// Completes one prompt, optionally reading and writing the reply cache.
    async fn complete_with(
        &self,
        deps: &AssistDeps<'_>,
        acting: Id,
        prompt: AssistPrompt,
        cache_reply: bool,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Option<String> {
        let AssistPrompt {
            kind,
            system,
            input,
            max_output,
            attribution_bot,
        } = prompt;
        if abort_watch.as_ref().is_some_and(|watch| *watch.borrow()) {
            return None;
        }
        if cache_reply && let Some(cached) = self.cached(acting, kind, system, &input) {
            return Some(cached);
        }
        // One budget covers the whole call, including Model resolution (the
        // Deployment catalog, quota policy, and Provider key reads), meter
        // construction, and the upstream Provider request. Accounting a reply
        // that already arrived runs after the timeout instead, so a slow
        // ledger write can never cancel the usage row or turn a delivered
        // answer into a fallback.
        let deferred = Arc::new(DeferredMeter::new());
        let abort_for_request = abort_watch;
        let result = tokio::time::timeout(self.effective_timeout(), async {
            let source = &deps.source;
            let target = source.resolve(acting).await.target?;
            let (request_thinking, explicit_reasoning_effort, request_max_output) =
                if kind == AssistKind::NextPrompt {
                    let review = &target.review_thinking;
                    if !review.thinking_required {
                        let effort = review.effort.clone();
                        let thinking = effort.is_none().then_some(ThinkingLevel::Off);
                        (thinking, effort, NEXT_PROMPT_MAX_OUTPUT)
                    } else if matches!(review.label, "minimal" | "low") {
                        match review.effort.as_deref() {
                            Some(effort) => (
                                None,
                                Some(effort.to_owned()),
                                NEXT_PROMPT_THINKING_MAX_OUTPUT,
                            ),
                            None => return None,
                        }
                    } else {
                        // A thinking-required Model with no fast reasoning
                        // level would spend far past the four-second budget;
                        // skip before constructing a meter or sending.
                        return None;
                    }
                } else {
                    (
                        Some(ThinkingLevel::Off),
                        None,
                        max_output.clamp(1, max_output_for(kind)),
                    )
                };
            let (space_id, delegated_models) = match source.deployment {
                Some((space_id, delegated)) => (Some(space_id), Some(Arc::clone(delegated))),
                // A single-Space deployment has no delegated seam but still
                // carries its stable Space identity.
                None => (deps.space_id.parse::<Id>().ok(), None),
            };
            let bot = source.state.read().ok().and_then(|state| {
                let bot = attribution_bot.or_else(|| state.primary_bot(acting))?;
                let name = state.bots.get(&bot)?.name.clone();
                Some((bot, name))
            });
            let mut meter = RunUsageMeter::assist(
                source.store.record().clone(),
                deps.expiry.clock(),
                delegated_models,
                space_id,
                acting,
                bot,
                target.provider.scope,
                target.provider.id,
                provider_label(&target.provider),
                target.model.id,
                target.model.name.clone(),
                target.model.pricing.clone(),
            )
            .with_reservations(Arc::clone(deps.reservations))
            .with_unsynced_deployment(Arc::clone(deps.unsynced_deployment))
            .with_subject_resolver(source.identity.subject_resolver());
            if kind.skips_when_low_budget() {
                meter = meter.skipping_when_low_budget();
            }
            if let Some(worker) = deps.worker {
                meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
            }
            let meter = Arc::new(meter);
            let provider = target.provider.id.to_string();
            let request = ChatRequest {
                base_url: &target.provider.base_url,
                api_key: &target.api_key,
                model: &target.model.name,
                provider: &provider,
                provider_scope: target.provider.scope,
                messages: vec![
                    ChatMessage::new(ChatRole::System, system),
                    ChatMessage::new(ChatRole::User, input.as_str()),
                ],
                tools: Vec::new(),
                max_output: Some(request_max_output),
                protocol: target.protocol,
                thinking: request_thinking,
                thinking_map: None,
                explicit_reasoning_effort: explicit_reasoning_effort.as_deref(),
                continuation: None,
                allow_empty: false,
                cache_key: None,
                disable_tools: false,
                static_system_bytes: None,
                vendor: target
                    .provider
                    .vendor
                    .as_deref()
                    .or(target.provider.metadata_vendor.as_deref()),
                native_web_search: None,
                on_text_delta: None,
                on_text_restart: None,
                on_rate_limit: None,
                on_first_stream_delta: None,
            };
            deferred.set_inner(Arc::clone(&meter));
            match abort_for_request.clone() {
                Some(watch) => {
                    let guard_watch = watch.clone();
                    let abort_guard = move || {
                        if *guard_watch.borrow() {
                            Err("next prompt cancelled".to_owned())
                        } else {
                            Ok(())
                        }
                    };
                    self.client
                        .chat_with_controls_and_abort_watch(
                            request,
                            None,
                            Some(&abort_guard),
                            Some(watch),
                            Some(deferred.as_ref()),
                        )
                        .await
                        .ok()
                }
                None => self
                    .client
                    .chat_with_controls(request, None, Some(deferred.as_ref()))
                    .await
                    .ok(),
            }
        })
        .await;
        // Persist every attempt the Provider already finished, outside the
        // deadline. The answer (or the timeout fallback) is then decided.
        let inner = deferred.inner();
        for (attempt, usage, cost) in deferred.take() {
            if let Some(meter) = inner.as_ref() {
                meter.record_attempt(attempt, usage, cost).await;
            }
        }
        let reply = result.ok()??;
        let output = reply.text.trim();
        if output.is_empty() {
            return None;
        }
        let output = output.to_owned();
        if cache_reply {
            self.remember(acting, kind, system, &input, output.clone());
        }
        Some(output)
    }

    /// Returns one fresh cached reply, treating a poisoned cache as a miss.
    fn cached(&self, account: Id, kind: AssistKind, system: &str, input: &str) -> Option<String> {
        let mut cache = self.cache.lock().ok()?;
        cache.get_at(account, kind, system, input, Instant::now())
    }

    /// Stores one successful reply, ignoring a poisoned cache.
    fn remember(&self, account: Id, kind: AssistKind, system: &str, input: &str, output: String) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert_at(account, kind, system, input, output, Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use neha::id::Id;
    use neha::surface::AccountCreditSummary;
    use neha::usage::{PricingStatus, ProviderScope, UsageCallKind};
    use neha_record::state::{ModelView, ProviderView};
    use serde_json::{Value, json};

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::commands::plane::CommandPlane;
    use crate::config::SecurityPolicy;
    use crate::seam::{
        BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
        DeploymentUsageDebit,
    };
    use neha_model_client::ModelClient;

    /// How long the fake Provider waits before answering a slow request.
    const SLOW_DELAY: Duration = Duration::from_millis(200);

    /// How long the slow Deployment catalog read takes.
    const SLOW_CATALOG_DELAY: Duration = Duration::from_millis(200);

    #[test]
    fn only_the_background_tasks_yield_a_nearly_spent_budget() {
        // The background tasks are conveniences with a deterministic fallback.
        assert!(AssistKind::WechatBatch.skips_when_low_budget());
        assert!(AssistKind::ChatSuggestions.skips_when_low_budget());
        assert!(AssistKind::Digest.skips_when_low_budget());
        // The voice tasks answer something the User just did, so they spend
        // the budget like any other User-requested call.
        assert!(!AssistKind::VoicePolish.skips_when_low_budget());
        assert!(!AssistKind::VoiceSpeech.skips_when_low_budget());
    }

    #[test]
    fn fingerprint_is_stable_and_changes_with_each_component() {
        let base = fingerprint(AssistKind::WechatBatch, "system", "input");
        assert_eq!(
            base,
            fingerprint(AssistKind::WechatBatch, "system", "input")
        );
        assert_ne!(
            base,
            fingerprint(AssistKind::WechatBatch, "system", "other")
        );
        assert_ne!(base, fingerprint(AssistKind::WechatBatch, "other", "input"));
        // The NUL separators keep the system and input boundaries distinct.
        assert_ne!(
            fingerprint(AssistKind::WechatBatch, "ab", "c"),
            fingerprint(AssistKind::WechatBatch, "a", "bc"),
        );
    }

    #[test]
    fn cache_hits_expires_and_isolates_accounts_and_prompts() {
        let mut cache = AssistCache::new();
        let account = Id::new();
        let other = Id::new();
        let inserted = Instant::now();
        cache.insert_at(
            account,
            AssistKind::WechatBatch,
            "sys",
            "in",
            "out".to_owned(),
            inserted,
        );

        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "in", inserted),
            Some("out".to_owned())
        );
        let just_before = inserted + CACHE_TTL - Duration::from_millis(1);
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "in", just_before),
            Some("out".to_owned())
        );

        // Another account or another prompt never sees this entry.
        assert_eq!(
            cache.get_at(other, AssistKind::WechatBatch, "sys", "in", inserted),
            None
        );
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys2", "in", inserted),
            None
        );
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "in2", inserted),
            None
        );

        // At the TTL boundary the entry is expired and dropped.
        let at_expiry = inserted + CACHE_TTL;
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "in", at_expiry),
            None
        );
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "in", at_expiry),
            None
        );
    }

    #[test]
    fn cache_bounds_entries_to_256_and_evicts_the_soonest_expiring() {
        let mut cache = AssistCache::new();
        let account = Id::new();
        let start = Instant::now();
        for index in 0..CACHE_CAPACITY {
            cache.insert_at(
                account,
                AssistKind::WechatBatch,
                "sys",
                &format!("input-{index}"),
                format!("out-{index}"),
                start + Duration::from_secs(index as u64),
            );
        }
        assert_eq!(cache.entries.len(), CACHE_CAPACITY);

        let latest = start + Duration::from_secs(CACHE_CAPACITY as u64);
        cache.insert_at(
            account,
            AssistKind::WechatBatch,
            "sys",
            "new",
            "fresh".to_owned(),
            latest,
        );
        assert_eq!(cache.entries.len(), CACHE_CAPACITY);
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "input-0", latest),
            None,
            "the soonest-expiring entry makes room"
        );
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "new", latest),
            Some("fresh".to_owned())
        );
        let newest = format!("input-{}", CACHE_CAPACITY - 1);
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", &newest, latest),
            Some(format!("out-{}", CACHE_CAPACITY - 1))
        );

        // Expired entries are purged before capacity is checked.
        let after_ttl =
            start + CACHE_TTL + Duration::from_secs(CACHE_CAPACITY as u64) + Duration::from_secs(1);
        cache.insert_at(
            account,
            AssistKind::WechatBatch,
            "sys",
            "after",
            "fresh-2".to_owned(),
            after_ttl,
        );
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(
            cache.get_at(account, AssistKind::WechatBatch, "sys", "after", after_ttl),
            Some("fresh-2".to_owned())
        );
    }

    #[test]
    fn a_poisoned_cache_degrades_to_a_miss_and_ignores_inserts() {
        let assist = Arc::new(Assist::new(Arc::new(
            ModelClient::new(SecurityPolicy::default()).unwrap(),
        )));
        let poison = Arc::clone(&assist);
        let _ = std::thread::spawn(move || {
            let _guard = poison.cache.lock().unwrap();
            panic!("poison the assist cache");
        })
        .join();

        assert_eq!(
            assist.cached(Id::new(), AssistKind::WechatBatch, "sys", "in"),
            None
        );
        assist.remember(
            Id::new(),
            AssistKind::WechatBatch,
            "sys",
            "in",
            "out".to_owned(),
        );
    }

    /// Installs one default Space Provider and Model pointing at `base_url`.
    async fn seed_local_model(space: &TestSpace, base_url: String) -> Id {
        seed_local_model_with_thinking(space, base_url, None).await
    }

    async fn seed_local_model_with_thinking(
        space: &TestSpace,
        base_url: String,
        thinking: Option<Value>,
    ) -> Id {
        seed_local_model_full(space, base_url, "assist-model", None, thinking).await
    }

    async fn seed_local_model_full(
        space: &TestSpace,
        base_url: String,
        name: &str,
        vendor: Option<&str>,
        thinking: Option<Value>,
    ) -> Id {
        let provider_id = Id::new();
        let model_id = Id::new();
        let mut provider_json = json!({
            "id": provider_id,
            "protocol": "chat_completions",
            "base_url": base_url,
            "enabled": true,
            "scope": ProviderScope::Space,
        });
        if let Some(vendor) = vendor {
            provider_json["vendor"] = json!(vendor);
        }
        let provider: ProviderView = serde_json::from_value(provider_json).unwrap();
        let mut model_json = json!({
            "id": model_id,
            "provider": provider_id,
            "name": name,
            "context_limit": 8_000,
            "max_output": 512,
            "reads_images": false,
            "thinks": thinking.is_some(),
            "tools": true,
            "scope": ProviderScope::Space,
            "pricing": {"input": 1_000_000, "output": 1_000_000},
            "is_default": true,
        });
        if let Some(thinking) = thinking {
            model_json["thinking"] = thinking;
        }
        let model: ModelView = serde_json::from_value(model_json).unwrap();
        space
            .plane
            .secrets
            .store_provider_key(provider_id, "sk-test")
            .await
            .unwrap();
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.insert(provider_id, provider);
            state.models.insert(model_id, model);
        }
        model_id
    }

    /// Runs a fake Chat Completions Provider that records each request body.
    ///
    /// It answers immediately with `"  trimmed reply \n"` unless the User
    /// Message asks for `"slow"` (answer after [`SLOW_DELAY`]) or `"blank"`
    /// (answer with whitespace only). Only the normal reply reports usage, so
    /// the failure cases leave no billable tokens.
    async fn fake_provider() -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&bodies);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |axum::Json(body): axum::Json<Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    let user = body["messages"]
                        .as_array()
                        .and_then(|messages| messages.last())
                        .and_then(|message| message["content"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    recorded.lock().unwrap().push(body);
                    if user.contains("slow") {
                        tokio::time::sleep(SLOW_DELAY).await;
                    }
                    let (content, usage) = if user.contains("blank") {
                        ("  \n\t ", None)
                    } else if user.contains("slow") {
                        ("late reply", None)
                    } else {
                        (
                            "  trimmed reply \n",
                            Some(json!({"prompt_tokens": 1000, "completion_tokens": 10})),
                        )
                    };
                    let mut stream = format!(
                        "data: {}\n\n",
                        json!({"choices": [{"delta": {"content": content}}]})
                    );
                    if let Some(usage) = usage {
                        stream.push_str(&format!(
                            "data: {}\n\n",
                            json!({"choices": [], "usage": usage})
                        ));
                    }
                    stream.push_str("data: [DONE]\n\n");
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(stream))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}/v1"), bodies, task)
    }

    /// A Provider that records the request, signals its arrival, and waits on
    /// a watch gate before answering. Tests abort after the signal instead of
    /// sleeping for a fixed interval.
    async fn gated_provider() -> (
        String,
        Arc<Mutex<Vec<Value>>>,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::watch::Sender<bool>>,
        tokio::task::JoinHandle<()>,
    ) {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&bodies);
        let arrived = Arc::new(tokio::sync::Notify::new());
        let arrived_for_request = Arc::clone(&arrived);
        let (release_tx, _) = tokio::sync::watch::channel(false);
        let release = Arc::new(release_tx);
        let release_for_request = Arc::clone(&release);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |axum::Json(body): axum::Json<Value>| {
                let recorded = Arc::clone(&recorded);
                let arrived = Arc::clone(&arrived_for_request);
                let release = Arc::clone(&release_for_request);
                async move {
                    recorded.lock().unwrap().push(body);
                    arrived.notify_one();
                    let mut released = release.subscribe();
                    while !*released.borrow() {
                        if released.changed().await.is_err() {
                            break;
                        }
                    }
                    let mut stream = format!(
                        "data: {}\n\n",
                        json!({"choices": [{"delta": {"content": "trimmed reply"}}]})
                    );
                    stream.push_str(&format!(
                        "data: {}\n\n",
                        json!({"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 10}})
                    ));
                    stream.push_str("data: [DONE]\n\n");
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(stream))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (
            format!("http://{address}/v1"),
            bodies,
            arrived,
            release,
            task,
        )
    }

    #[tokio::test]
    async fn complete_returns_none_without_a_usable_model() {
        let space = TestSpace::open().await;
        let acting = Id::new();
        let output = space
            .plane
            .assist_complete(
                acting,
                AssistPrompt::new(
                    AssistKind::WechatBatch,
                    "Summarize in one line.",
                    "{\"text\":\"hello\"}".to_owned(),
                ),
            )
            .await;
        assert_eq!(output, None, "a Space with no Model degrades to None");
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "an absent Model must not write a cache entry"
        );
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "an absent Model must not write a usage row"
        );
    }

    #[tokio::test]
    async fn complete_caches_success_and_sends_a_tool_free_bounded_request() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let acting = Id::new();
        let primary = {
            let mut bot = crate::commands::fixtures::bot_view();
            bot.owner = acting;
            bot.name = "Primary".to_owned();
            let id = bot.id;
            space.plane.state.write().unwrap().bots.insert(id, bot);
            id
        };
        let input = "{\"text\":\"hello\"}".to_owned();
        let prompt = || AssistPrompt::new(AssistKind::WechatBatch, "Summarize.", input.clone());

        assert_eq!(
            space.plane.assist_complete(acting, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        let rows = space
            .plane
            .store
            .usage()
            .usage_records(Some(acting), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "one assist call writes one usage row");
        let row = &rows[0];
        assert_eq!(row.call_kind, UsageCallKind::Review);
        assert_eq!(row.acting_user_id, acting);
        assert_eq!(row.run_id, None);
        assert_eq!(row.bot_id, Some(primary));
        assert_eq!(row.bot_name.as_deref(), Some("Primary"));
        assert_eq!(row.usage.uncached_input, 1_000);
        assert_eq!(row.usage.output, 10);
        assert_eq!(row.cost_micro_usd, 1_010);
        assert_eq!(row.pricing_status, PricingStatus::Priced);
        assert!(
            row.idempotency_key.starts_with("assist:"),
            "an assist row carries the stable no-Run key prefix: {}",
            row.idempotency_key
        );

        // The second identical prompt answers from the cache: no upstream call
        // and no additional usage row.
        assert_eq!(
            space.plane.assist_complete(acting, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(
            bodies.lock().unwrap().len(),
            1,
            "the second identical call is served from the cache"
        );
        assert_eq!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .len(),
            1,
            "a cache hit writes no usage row"
        );

        // A different account misses the cache and attributes its own row,
        // with no Primary Bot attribution.
        let other = Id::new();
        assert_eq!(
            space.plane.assist_complete(other, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(bodies.lock().unwrap().len(), 2);
        let other_rows = space
            .plane
            .store
            .usage()
            .usage_records(Some(other), None, false)
            .await
            .unwrap();
        assert_eq!(other_rows.len(), 1);
        assert_eq!(other_rows[0].call_kind, UsageCallKind::Review);
        assert_eq!(other_rows[0].run_id, None);
        assert_eq!(other_rows[0].bot_id, None);

        // The requested output ceiling is clamped to 1..=256.
        let mut high = AssistPrompt::new(
            AssistKind::WechatBatch,
            "Summarize.",
            "{\"text\":\"clamped-high\"}".to_owned(),
        );
        high.max_output = 999;
        assert_eq!(
            space.plane.assist_complete(acting, high).await,
            Some("trimmed reply".to_owned())
        );
        let mut low = AssistPrompt::new(
            AssistKind::WechatBatch,
            "Summarize.",
            "{\"text\":\"clamped-low\"}".to_owned(),
        );
        low.max_output = 0;
        assert_eq!(
            space.plane.assist_complete(acting, low).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .len(),
            3
        );

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 4);
        let request = &bodies[0];
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][0]["content"], "Summarize.");
        assert_eq!(request["messages"][1]["role"], "user");
        assert_eq!(request["messages"][1]["content"], input.as_str());
        assert_eq!(request["max_tokens"].as_u64(), Some(256));
        assert!(
            request
                .get("tools")
                .and_then(Value::as_array)
                .is_none_or(|tools| tools.is_empty()),
            "assist offers no tools"
        );
        assert!(
            request.get("reasoning_effort").is_none(),
            "thinking Off sends no reasoning control"
        );
        assert_eq!(bodies[2]["max_tokens"].as_u64(), Some(256));
        assert_eq!(bodies[3]["max_tokens"].as_u64(), Some(1));
        task.abort();
    }

    #[tokio::test]
    async fn voice_polish_requests_its_own_output_ceiling() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let acting = Id::new();
        let prompt = |max_output| {
            let mut prompt = AssistPrompt::new(
                AssistKind::VoicePolish,
                "Tidy.",
                "Transcript: hello".to_owned(),
            );
            prompt.max_output = max_output;
            prompt
        };

        for requested in [999, 5_000, 0] {
            assert_eq!(
                space
                    .plane
                    .dispatch_context(Id::new())
                    .assist_complete_uncached(acting, prompt(requested))
                    .await,
                Some("trimmed reply".to_owned())
            );
        }

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        assert_eq!(
            bodies[0]["max_tokens"].as_u64(),
            Some(999),
            "voice polish keeps its requested ceiling up to 1024"
        );
        assert_eq!(bodies[1]["max_tokens"].as_u64(), Some(1024));
        assert_eq!(bodies[2]["max_tokens"].as_u64(), Some(1));
        task.abort();
    }

    #[tokio::test]
    async fn complete_uncached_bypasses_the_reply_cache_and_still_meters_usage() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let acting = Id::new();
        let prompt = || {
            AssistPrompt::new(
                AssistKind::ChatSuggestions,
                "Suggest.",
                "{\"text\":\"hello\"}".to_owned(),
            )
        };

        assert_eq!(
            space
                .plane
                .dispatch_context(Id::new())
                .assist_complete_uncached(acting, prompt())
                .await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(bodies.lock().unwrap().len(), 1);
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "an uncached call never writes the raw reply to the assist cache"
        );
        let rows = space
            .plane
            .store
            .usage()
            .usage_records(Some(acting), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "an uncached call still writes one usage row");
        assert_eq!(rows[0].call_kind, UsageCallKind::Review);

        // The next identical call reaches the Provider again: a caller that
        // validates the reply itself gets a fresh answer to validate.
        assert_eq!(
            space
                .plane
                .dispatch_context(Id::new())
                .assist_complete_uncached(acting, prompt())
                .await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(bodies.lock().unwrap().len(), 2);
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "the raw reply still never enters the assist cache"
        );
        task.abort();
    }

    #[tokio::test]
    async fn complete_times_out_and_never_caches_failures() {
        let space = TestSpace::open().await;
        let (base_url, _bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let assist = Assist::with_timeout(
            Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap()),
            Duration::from_millis(100),
        );
        let acting = Id::new();

        // Under load the 100 ms timeout can fire before the local HTTP request
        // reaches the fake Provider. The contract this test owns is the
        // outcome and its side effects, not the timing of the request.
        let slow = assist
            .complete(
                &space.plane.assist_deps(),
                acting,
                AssistPrompt::new(
                    AssistKind::WechatBatch,
                    "Summarize.",
                    "{\"text\":\"slow\"}".to_owned(),
                ),
            )
            .await;
        assert_eq!(
            slow, None,
            "a reply slower than the timeout degrades to None"
        );
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "a timed-out call writes no usage row"
        );

        for _ in 0..2 {
            let blank = assist
                .complete(
                    &space.plane.assist_deps(),
                    acting,
                    AssistPrompt::new(
                        AssistKind::WechatBatch,
                        "Summarize.",
                        "{\"text\":\"blank\"}".to_owned(),
                    ),
                )
                .await;
            assert_eq!(blank, None, "a reply that trims to empty degrades to None");
        }
        assert_eq!(
            assist.cache.lock().unwrap().entries.len(),
            0,
            "neither a timeout nor an empty reply leaves a cache entry"
        );
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "empty replies write no usage row"
        );
        task.abort();
    }

    #[tokio::test]
    async fn complete_refuses_before_upstream_when_quota_is_exhausted() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        space
            .plane
            .store
            .usage()
            .set_quota_policy(neha_record::billing::StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(0),
                ..Default::default()
            })
            .await
            .unwrap();
        let acting = Id::new();
        let output = space
            .plane
            .assist_complete(
                acting,
                AssistPrompt::new(
                    AssistKind::WechatBatch,
                    "Summarize.",
                    "{\"text\":\"hello\"}".to_owned(),
                ),
            )
            .await;
        assert_eq!(output, None, "a quota refusal degrades to None");
        assert!(
            bodies.lock().unwrap().is_empty(),
            "a quota refusal must not call the Provider"
        );
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "a refused call writes no usage row"
        );
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "a refused call must not be cached"
        );
        task.abort();
    }

    /// Records one Space-scope usage row for `acting` so the Member's month has
    /// already spent `cost_micro_usd`.
    async fn seed_month_spend(space: &TestSpace, acting: Id, cost_micro_usd: u64) {
        let now = neha::time::Timestamp::now();
        space
            .plane
            .store
            .usage()
            .record_usage(neha_record::store::rows::UsageRecordRow {
                id: Id::new(),
                idempotency_key: format!("seed:{}", Id::new()),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: acting,
                bot_id: None,
                bot_name: None,
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Space,
                provider_id: Id::new(),
                provider_name: "Space".to_owned(),
                model_name: "assist-model".to_owned(),
                usage: neha::usage::Usage::default(),
                cost_micro_usd,
                cache_savings_micro_usd: 0,
                pricing_status: PricingStatus::Priced,
                deployment_synced: true,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_background_task_yields_below_a_fifth_remaining_but_a_voice_task_does_not() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        space
            .plane
            .store
            .usage()
            .set_quota_policy(neha_record::billing::StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(20_000_000),
                ..Default::default()
            })
            .await
            .unwrap();
        let acting = Id::new();
        // $16.00 of $20.00 spent leaves 19.999995% of the month: below a fifth.
        seed_month_spend(&space, acting, 16_000_001).await;

        for kind in [
            AssistKind::WechatBatch,
            AssistKind::ChatSuggestions,
            AssistKind::Digest,
            AssistKind::NextPrompt,
        ] {
            let output = space
                .plane
                .assist_complete(
                    acting,
                    AssistPrompt::new(kind, "Summarize.", "{\"text\":\"hello\"}".to_owned()),
                )
                .await;
            assert_eq!(
                output, None,
                "{:?} must yield quietly rather than answer on a nearly spent budget",
                kind
            );
        }
        assert!(
            bodies.lock().unwrap().is_empty(),
            "a skipped background task must not reach the Provider"
        );
        assert_eq!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .len(),
            1,
            "a skipped background task writes no usage row of its own"
        );
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "a skipped background task must not be cached"
        );

        // A voice task answers something the User just did, so it spends the
        // last fifth like any other User-requested call.
        for kind in [AssistKind::VoicePolish, AssistKind::VoiceSpeech] {
            assert_eq!(
                space
                    .plane
                    .assist_complete(
                        acting,
                        AssistPrompt::new(kind, "Polish.", "{\"text\":\"hello\"}".to_owned()),
                    )
                    .await,
                Some("trimmed reply".to_owned()),
                "{:?} is a User-requested call and must still run",
                kind
            );
        }
        assert_eq!(
            bodies.lock().unwrap().len(),
            2,
            "each voice task reached the Provider"
        );
        assert_eq!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .len(),
            3,
            "each voice task wrote its own usage row"
        );
        task.abort();
    }

    #[tokio::test]
    async fn exactly_a_fifth_remaining_still_answers_a_background_task() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        space
            .plane
            .store
            .usage()
            .set_quota_policy(neha_record::billing::StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(20_000_000),
                ..Default::default()
            })
            .await
            .unwrap();
        let acting = Id::new();
        // $16.00 of $20.00 spent leaves exactly a fifth: not yet low.
        seed_month_spend(&space, acting, 16_000_000).await;
        let prompt = |text: &str| {
            AssistPrompt::new(
                AssistKind::WechatBatch,
                "Summarize.",
                format!("{{\"text\":\"{text}\"}}"),
            )
        };
        assert_eq!(
            space
                .plane
                .assist_complete(acting, prompt("at-the-line"))
                .await,
            Some("trimmed reply".to_owned()),
            "exactly a fifth remaining is still a full-budget answer"
        );

        // One more micro-USD of spend crosses the line, and the same task now
        // yields before the Provider instead of spending the last fifth.
        seed_month_spend(&space, acting, 1).await;
        assert_eq!(
            space
                .plane
                .assist_complete(acting, prompt("past-the-line"))
                .await,
            None
        );
        assert_eq!(
            bodies.lock().unwrap().len(),
            1,
            "only the call above the line reached the Provider"
        );
        task.abort();
    }

    /// A Deployment Models seam whose catalog read is slow.
    struct SlowDelegatedModels {
        provider: ProviderView,
        model: ModelView,
    }

    impl DelegatedModels for SlowDelegatedModels {
        fn catalog(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
            let provider = self.provider.clone();
            let model = self.model.clone();
            let default_model_id = Some(model.id);
            Box::pin(async move {
                tokio::time::sleep(SLOW_CATALOG_DELAY).await;
                Ok(DeploymentModelCatalog {
                    providers: vec![provider],
                    models: vec![model],
                    default_model_id,
                    funded: true,
                    ever_funded: true,

                    web_search: Default::default(),
                })
            })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            model_id: Id,
        ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
            let runtime = (model_id == self.model.id).then(|| DeploymentModelRuntime {
                provider: self.provider.clone(),
                model: self.model.clone(),
                api_key: "sk-test".to_owned(),
            });
            Box::pin(async move { Ok(runtime) })
        }

        fn account_credit(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
            Box::pin(async {
                Ok(Some(neha_record::billing::build_credit_summary(
                    1_000_000, 0, false, false,
                )))
            })
        }

        fn record_debit(&self, _debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// Builds a minimal plane whose Deployment Models seam is `delegated`.
    async fn plane_with_delegated(
        delegated: Arc<dyn DelegatedModels>,
    ) -> (Arc<CommandPlane>, tempfile::TempDir) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let record = neha_record_sql::store::Store::open(&home).await.unwrap();
        let store = record.open_projected().await.unwrap();
        let state = store.shared_state();
        let secrets = Arc::new(
            crate::secrets::Secrets::load(&home, store.record(), store.space_scope().to_owned())
                .await
                .unwrap(),
        );
        let (events, _) = tokio::sync::broadcast::channel(8);
        let model_client = Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap());
        let plane = Arc::new(CommandPlane {
            model: Arc::clone(&model_client),
            file_quota: Arc::new(crate::commands::FileQuota::default()),
            store,
            state,
            runtime: crate::state::SharedRuntime::default(),
            bot_runtime: neha_bot::runtime::SharedRuntime::default(),
            local_process_managers: Arc::new(
                crate::commands::bot_ports::SpaceProcessManagers::default(),
            ),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            config: Arc::new(crate::config::SpaceConfig::default()),
            local_hosted: None,
            blobs: Arc::new(
                neha_blob::blobs::Blobs::open(&home.blobs_dir(), &crate::config::Storage::Local)
                    .unwrap(),
            ),
            secrets: Arc::clone(&secrets),
            channels: None,
            assist: Assist::new(Arc::clone(&model_client)),
            suggestions: crate::commands::suggestions::SuggestionCache::new(),
            digests: crate::commands::attention::DigestCache::new(),
            next_prompt: crate::commands::next_prompt::NextPromptCache::new(),
            identity: crate::identity::Identity::open(&home).await.unwrap(),
            links: Arc::new(crate::computer_link::ComputerLinks::new()),
            ssh: neha_ssh::SshPool::new(
                secrets.clone(),
                neha_ssh::SshEgress::of(&SecurityPolicy::default()),
            ),
            screens: Arc::new(crate::screens::Screens::default()),
            presence: crate::presence::Presence::default(),
            pairings: tokio::sync::Mutex::new(crate::identity::PairingAttempts::default()),
            locks: Arc::new(crate::commands::Locks::default()),
            deployment: crate::config::DeploymentMode::Local,
            worker_runtime: None,
            compute_meter: None,
            hosted_compute: None,
            mcp_tools: crate::commands::McpToolsCache::default(),
            runs: Arc::new(neha_bot::run::RunQueue::new()),
            temp_chat: Arc::new(crate::commands::bot_temp_chat_link::TempChatGuard::default()),
            expiry: neha_bot::expiry::Expiry::with_clock(
                Arc::new(crate::clock::SystemClock),
                Duration::from_secs(30 * 60),
            ),
            automation: Arc::new(neha_bot::automation::AutomationControl::new(
                crate::config::LimitsConfig::default(),
            )),
            events,
            deferred_wake_changes: tokio::sync::broadcast::channel(128).0,
            fanout: Arc::new(crate::fanout::FanoutRouter::default()),
            catalog: Arc::new(crate::catalog::CatalogStore::open(
                home.root(),
                &crate::config::CatalogConfig::default(),
                SecurityPolicy::default(),
            )),
            package_indexes: crate::package_index::PackageIndexCache::default(),
            signins: tokio::sync::Mutex::new(HashMap::new()),
            oauth: crate::oauth::OAuthClient::new(),
            authority: Arc::new(crate::server::test_support::TestSessionAuthority),
            directory: Arc::new(crate::server::test_support::TestSpaceDirectory),
            space_id: Id::new().to_string(),
            models: Some(delegated),
            deployment_plugins: None,
            deployment_flags: None,
            quota_reservations: Arc::new(neha_record::billing::QuotaReservations::default()),
            unsynced_deployment: Arc::new(neha_record::billing::UnsyncedDeploymentFlag::new()),
            voice: Arc::new(crate::commands::plane::VoiceSessions::default()),
            browser_host: "neha-test.localhost".to_owned(),
            public_url: Some("http://neha-test.localhost:8080".to_owned()),
            external_origin: None,
            computer_updates: None,
        });
        (plane, directory)
    }

    #[tokio::test]
    async fn slow_model_resolution_shares_the_total_budget() {
        let (base_url, bodies, task) = fake_provider().await;
        let provider_id = Id::new();
        let model_id = Id::new();
        let provider: ProviderView = serde_json::from_value(json!({
            "id": provider_id,
            "protocol": "chat_completions",
            "base_url": base_url,
            "enabled": true,
            "scope": ProviderScope::Deployment,
        }))
        .unwrap();
        let model: ModelView = serde_json::from_value(json!({
            "id": model_id,
            "provider": provider_id,
            "name": "assist-model",
            "context_limit": 8_000,
            "max_output": 512,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "scope": ProviderScope::Deployment,
            "pricing": {"input": 1_000_000, "output": 1_000_000},
            "is_default": true,
        }))
        .unwrap();
        let delegated: Arc<dyn DelegatedModels> = Arc::new(SlowDelegatedModels { provider, model });
        let (plane, _directory) = plane_with_delegated(delegated).await;
        let acting = Id::new();
        let prompt = || {
            AssistPrompt::new(
                AssistKind::WechatBatch,
                "Summarize.",
                "{\"text\":\"hello\"}".to_owned(),
            )
        };

        // 50ms budget: the 200ms catalog read never finishes, so the call
        // degrades to None without a Provider request or a usage row.
        let short = Assist::with_timeout(
            Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap()),
            Duration::from_millis(50),
        );
        assert_eq!(
            short.complete(&plane.assist_deps(), acting, prompt()).await,
            None
        );
        assert!(
            bodies.lock().unwrap().is_empty(),
            "the timeout covers Model resolution, not only the Provider call"
        );
        assert!(
            plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty()
        );

        // The same slow resolution fits a larger budget and completes the call,
        // proving the short call failed because the shared budget elapsed.
        let long = Assist::with_timeout(
            Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap()),
            Duration::from_secs(2),
        );
        assert_eq!(
            long.complete(&plane.assist_deps(), acting, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(bodies.lock().unwrap().len(), 1);
        let rows = plane
            .store
            .usage()
            .usage_records(Some(acting), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].call_kind, UsageCallKind::Review);
        assert_eq!(rows[0].provider_scope, ProviderScope::Deployment);
        task.abort();
    }

    #[tokio::test]
    async fn next_prompt_uses_off_and_128_for_an_ordinary_model_and_respects_abort() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let acting = Id::new();
        let prompt = || {
            let mut prompt = AssistPrompt::new(
                AssistKind::NextPrompt,
                "Predict.",
                "{\"text\":\"hello\"}".to_owned(),
            );
            prompt.max_output = NEXT_PROMPT_MAX_OUTPUT;
            prompt
        };

        let answer = space
            .plane
            .assist
            .complete_uncached_with_abort(&space.plane.assist_deps(), acting, prompt(), None)
            .await;
        assert_eq!(answer, Some("trimmed reply".to_owned()));
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            let body = &bodies[0];
            assert_eq!(body["max_tokens"].as_u64(), Some(128));
            assert!(body.get("reasoning_effort").is_none());
            assert!(
                body.get("tools")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
            );
        }
        let rows = space
            .plane
            .store
            .usage()
            .usage_records(Some(acting), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].call_kind, UsageCallKind::Review);

        // An already-aborted watch returns None without a Provider request.
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(true);
        let aborted = space
            .plane
            .assist
            .complete_uncached_with_abort(
                &space.plane.assist_deps(),
                acting,
                prompt(),
                Some(abort_rx),
            )
            .await;
        assert_eq!(aborted, None);
        assert_eq!(bodies.lock().unwrap().len(), 1);
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "a next-prompt call never writes the shared assist cache"
        );
        task.abort();
    }

    #[tokio::test]
    async fn next_prompt_sends_explicit_none_effort_and_128_on_an_explicit_none_model() {
        let space = TestSpace::open().await;
        space.plane.catalog.use_full_seed_for_test();
        let (base_url, bodies, task) = fake_provider().await;
        let thinking = json!({
            "levels": [
                {"level": "off", "api": null},
                {"level": "minimal", "api": "minimal"}
            ]
        });
        seed_local_model_full(&space, base_url, "gpt-5.4", Some("openai"), Some(thinking)).await;
        let acting = Id::new();
        let prompt = AssistPrompt::new(
            AssistKind::NextPrompt,
            "Predict.",
            "{\"text\":\"hello\"}".to_owned(),
        );
        let answer = space
            .plane
            .assist
            .complete_uncached(&space.plane.assist_deps(), acting, prompt)
            .await;
        assert_eq!(answer, Some("trimmed reply".to_owned()));
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["reasoning_effort"], json!("none"));
        assert_eq!(bodies[0]["max_tokens"].as_u64(), Some(128));
        assert!(
            bodies[0]
                .get("tools")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        );
        task.abort();
    }

    #[tokio::test]
    async fn next_prompt_abort_mid_stream_ends_without_usage_or_cache() {
        let space = TestSpace::open().await;
        let (base_url, bodies, arrived, release, task) = gated_provider().await;
        seed_local_model(&space, base_url).await;
        let acting = Id::new();
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let deps = space.plane.assist_deps();
        let prompt = AssistPrompt::new(
            AssistKind::NextPrompt,
            "Predict.",
            "{\"text\":\"hello\"}".to_owned(),
        );
        let call =
            space
                .plane
                .assist
                .complete_uncached_with_abort(&deps, acting, prompt, Some(abort_rx));
        let arrived_for_abort = Arc::clone(&arrived);
        let aborter = async move {
            arrived_for_abort.notified().await;
            abort_tx.send_replace(true);
        };
        let (result, ()) = tokio::join!(call, aborter);
        assert_eq!(result, None);
        assert_eq!(bodies.lock().unwrap().len(), 1);
        assert_eq!(
            space.plane.assist.cache.lock().unwrap().entries.len(),
            0,
            "a next-prompt call never writes the shared assist cache"
        );
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "an aborted call writes no usage row"
        );
        let _release = release;
        task.abort();
    }

    #[tokio::test]
    async fn next_prompt_downgrades_required_thinking_or_skips_without_a_fast_level() {
        let thinking = json!({
            "levels": [
                {"level": "minimal", "api": "minimal"},
                {"level": "medium", "api": "medium"}
            ]
        });
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model_with_thinking(&space, base_url, Some(thinking)).await;
        let acting = Id::new();
        let prompt = || {
            let mut prompt = AssistPrompt::new(
                AssistKind::NextPrompt,
                "Predict.",
                "{\"text\":\"hello\"}".to_owned(),
            );
            prompt.max_output = NEXT_PROMPT_MAX_OUTPUT;
            prompt
        };
        let answer = space
            .plane
            .assist
            .complete_uncached_with_abort(&space.plane.assist_deps(), acting, prompt(), None)
            .await;
        assert_eq!(answer, Some("trimmed reply".to_owned()));
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            let body = &bodies[0];
            assert_eq!(body["max_tokens"].as_u64(), Some(512));
            assert_eq!(body["reasoning_effort"], json!("minimal"));
            assert!(body.get("thinking").is_none());
        }

        // The guard is NextPrompt-only: another assist kind keeps its old
        // Off + 256 request even on this thinking-required Model.
        let digest = space
            .plane
            .assist
            .complete_uncached(
                &space.plane.assist_deps(),
                acting,
                AssistPrompt::new(AssistKind::Digest, "Summarize.", "{}".to_owned()),
            )
            .await;
        assert_eq!(digest, Some("trimmed reply".to_owned()));
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 2);
            let body = &bodies[1];
            assert_eq!(body["max_tokens"].as_u64(), Some(256));
            assert!(body.get("reasoning_effort").is_none());
        }

        // A Model whose cheapest level is high has no fast tier: skip before
        // sending any request.
        let slow_thinking = json!({
            "levels": [
                {"level": "high", "api": "high"},
                {"level": "max", "api": "max"}
            ]
        });
        let space = TestSpace::open().await;
        let (base_url, bodies, task2) = fake_provider().await;
        seed_local_model_with_thinking(&space, base_url, Some(slow_thinking)).await;
        let skipped = space
            .plane
            .assist
            .complete_uncached_with_abort(&space.plane.assist_deps(), acting, prompt(), None)
            .await;
        assert_eq!(skipped, None);
        assert!(bodies.lock().unwrap().is_empty());
        assert!(
            space
                .plane
                .store
                .usage()
                .usage_records(Some(acting), None, false)
                .await
                .unwrap()
                .is_empty(),
            "a skipped thinking-required call writes no usage row"
        );
        task.abort();
        task2.abort();
    }
}
