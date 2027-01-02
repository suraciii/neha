//! The Model protocol adapters and provider catalog.
//!
//! The Space speaks one protocol to a Provider, streams the reply, and
//! records the usage the Provider reports in one normalized form.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MAX_ATTEMPTS: u32 = 5;
const BASE_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(10);
/// How often a guard without an event signal is polled while an attempt
/// streams or a retry wait sleeps. A caller-supplied cancellation watch wakes
/// an in-flight attempt and a retry wait instead of waiting for this tick;
/// the poll stays for closure-only guards and for the wall-clock budget.
const GUARD_POLL: Duration = Duration::from_millis(50);

/// The longest one Model attempt may take: the client timeout of a single
/// Provider call.
///
/// A Pod drain waits at most this long for a Run's in-flight attempt to
/// finish, so the drain budget is derived from this constant rather than
/// configured separately.
#[doc(hidden)]
pub const MODEL_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(120);

/// The longest one auxiliary native-search call may take: one search-only
/// Model turn plus its upstream retrievals.
const AUX_SEARCH_TIMEOUT: Duration = Duration::from_secs(40);

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use neha::error::ErrorCode;
use neha::model::{NativeWebSearchSpec, ReasoningCapture, WebActivityRecord};
use neha::surface::{ProviderProtocol, Thinking, ThinkingApi, ThinkingLevel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub use neha::usage::{ProviderScope, Usage};

mod anthropic;
pub mod catalog;
mod discovery;
mod loop_model;
mod openai_chat;
mod openai_responses;
pub mod speech;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod web;

pub use catalog::{
    Catalog, CatalogCache, CatalogError, CatalogLookup, CatalogModel, CatalogModelSearchHit,
    CatalogProvider, CatalogStore,
};
#[doc(hidden)]
pub use discovery::{
    DiscoveredModel, DiscoveryError, discover_models, discover_models_with_timeout,
    is_likely_chat_model, is_unsupported_listing,
};
pub use loop_model::SpaceModel;
pub use speech::{
    CosyVoiceRequest, CosyVoiceSession, RealtimeDialogEvent, RealtimeDialogRequest,
    RealtimeDialogSession, RealtimeSttRequest, RealtimeSttSession, RealtimeToolDefinition,
    RealtimeToolOutputPart, RealtimeUsage, SpeechAudioFormat, SttDialect, SttEagerness, SttEvent,
    SttTurnDetection, SynthesizeRequest, SynthesizeStream, TranscribeReply, TranscribeRequest,
    TranscriptSegment, TtsEvent,
};
pub use web::{
    NativeSearchCapability, NativeSearchCost, NativeSearchStrategy, SearchBackend,
    native_search_capability, search,
};

#[cfg(test)]
use tests::{
    bodies, event_stream, mapping, provider, record, recorder, request, screenshot_call,
    screenshot_result, sse, sse_reply, tool_image, two_images, wire,
};

/// The role of a Message sent to a Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// The Space's instructions.
    System,
    /// A person's Message.
    User,
    /// A Bot's earlier Message.
    Assistant,
    /// A tool result.
    Tool,
}

/// A tool call on the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatToolCall {
    /// The identifier the Model gave the call.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The raw JSON arguments.
    pub arguments: String,
}

/// An image a Message carries for the Model to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatImage {
    /// The media type, such as `image/jpeg`.
    pub media_type: String,
    /// The picture's bytes, shared cheaply when the image is cloned.
    pub bytes: Arc<[u8]>,
}

/// One Message in a Model request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    /// The role.
    pub role: ChatRole,
    /// The text.
    pub content: Option<String>,
    /// The tool calls an assistant Message requested.
    pub tool_calls: Vec<ChatToolCall>,
    /// The call a tool Message answers.
    pub tool_call_id: Option<String>,
    /// The images a Message carries beside its text.
    ///
    /// A tool result carries at most one screenshot; a User Message carries
    /// the pictures attached to the turn.
    pub images: Vec<ChatImage>,
    /// Provider-native assistant turn state retained across steps of one Run
    /// so multi-step tool rounds preserve signed thinking blocks and prefix
    /// caching.
    pub continuation: Option<neha::Continuation>,
}

impl ChatMessage {
    /// Builds a Message.
    #[must_use]
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
            continuation: None,
        }
    }

    /// Builds an assistant Message that requested tools.
    #[must_use]
    pub fn assistant_calls(content: Option<String>, tool_calls: Vec<ChatToolCall>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            images: Vec::new(),
            continuation: None,
        }
    }

    /// Attaches provider-native assistant continuation state to this Message.
    #[must_use]
    pub fn with_continuation(mut self, continuation: Option<neha::Continuation>) -> Self {
        self.continuation = continuation;
        self
    }

    /// Builds a tool result Message.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            images: Vec::new(),
            continuation: None,
        }
    }

    /// Builds a tool result Message that carries one image.
    #[must_use]
    pub fn tool_result_with_image(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        image: ChatImage,
    ) -> Self {
        Self {
            images: vec![image],
            ..Self::tool_result(tool_call_id, content)
        }
    }

    /// Attaches images for the Model to read to this Message.
    #[must_use]
    pub fn with_images(mut self, images: Vec<ChatImage>) -> Self {
        self.images = images;
        self
    }
}

/// The data URL a Provider reads one image from.
fn image_data_url(image: &ChatImage) -> String {
    format!(
        "data:{};base64,{}",
        image.media_type,
        STANDARD.encode(&image.bytes)
    )
}

/// A tool offered to a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatTool {
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// Its JSON schema.
    pub parameters: serde_json::Value,
}

/// A reply from a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatReply {
    /// The reply text.
    pub text: String,
    /// The normalized reasoning, separate from provider-native state.
    pub reasoning: Option<ReasoningCapture>,
    /// The tool calls the Model requested.
    pub tool_calls: Vec<ChatToolCall>,
    /// The usage the Provider reported.
    pub usage: Usage,
    /// Exact call cost natively reported by a compatible Provider/gateway, in micro-USD.
    pub reported_cost_micro_usd: Option<u64>,
    /// Provider-native state the next step may need.
    pub continuation: Option<neha::Continuation>,
    /// Native searches and page reads the Provider performed inside this reply.
    pub web_activities: Vec<WebActivityRecord>,
}

/// A request to a Provider.
pub struct ChatRequest<'a> {
    /// The Provider's base address.
    pub base_url: &'a str,
    /// The Provider's API key.
    pub api_key: &'a str,
    /// The Model's name at the Provider.
    pub model: &'a str,
    /// The Provider's identifier, so native state can be matched to it.
    pub provider: &'a str,
    /// The Provider's vendor id, when the connection names one.
    pub vendor: Option<&'a str>,
    /// Whether this call targets an Operator-configured Deployment Provider or
    /// a tenant-configured Space/Personal Provider.
    pub provider_scope: ProviderScope,
    /// The Messages, oldest first.
    pub messages: Vec<ChatMessage>,
    /// The tools the Model may call.
    pub tools: Vec<ChatTool>,
    /// The largest reply in tokens, or `None` to let optional-cap protocols
    /// use the Model's own native output ceiling.
    pub max_output: Option<u32>,
    /// The protocol the Provider speaks.
    pub protocol: ProviderProtocol,
    /// How much thought the Model should give this reply.
    pub thinking: Option<ThinkingLevel>,
    /// The thinking mapping of the Model this call runs on.
    ///
    /// Absent means the record names no mapping; the protocol's default table
    /// then stands in for it.
    pub thinking_map: Option<&'a Thinking>,
    /// An explicit textual reasoning effort on an OpenAI protocol.
    ///
    /// A low-latency review resolves the Model's cheapest setting itself,
    /// including OpenAI's explicit `"none"`, and sends it directly. `None`
    /// leaves the reasoning control to `thinking` and `thinking_map`.
    pub explicit_reasoning_effort: Option<&'a str>,
    /// Provider-native state from the previous step.
    pub continuation: Option<neha::Continuation>,
    /// Whether an empty reply is valid.
    pub allow_empty: bool,
    /// The stable cache-affinity key this Conversation sends, when a Protocol
    /// accepts one.
    ///
    /// The key is opaque: an adapter forwards it only where its Provider
    /// defines it, so a compatible gateway never receives an unknown field.
    pub cache_key: Option<String>,
    /// Whether the Protocol should offer the tools but forbid calling them.
    ///
    /// The tools stay in the request so the cached prefix keeps them; only
    /// the Model's choice is disabled.
    pub disable_tools: bool,
    /// The vendor-native web tools this conversational step enables.
    ///
    /// Private calls pass `None`; adapters also refuse these fields whenever
    /// `disable_tools` is true, whatever the caller supplied.
    pub native_web_search: Option<NativeWebSearchSpec>,
    /// Where the static prefix of the system instruction ends, in bytes, when
    /// the caller knows it.
    ///
    /// Anthropic keeps this stable prefix cached separately from trailing
    /// per-record sections; `None` sends the system instruction whole.
    pub static_system_bytes: Option<usize>,
    /// Receives each non-empty text increment as the Provider streams it,
    /// before the complete reply exists.
    ///
    /// Only a caller that speaks the reply aloud while it arrives registers a
    /// sink; the reply itself is unchanged, and `None` (every text Chat) keeps
    /// the ordinary non-streaming behavior byte for byte. A sink must return
    /// promptly: it runs on the stream's own poll, and a panic inside it is
    /// contained without reaching the Provider stream.
    pub on_text_delta: Option<TextDeltaSink>,
    /// Tells the caller that the next attempt starts from an empty reply.
    ///
    /// A retried step streams its text again from the beginning, so a sink
    /// that already received text of a failed attempt hears this first and
    /// discards what it showed. It runs only when the failed attempt emitted
    /// at least one text increment.
    pub on_text_restart: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called for each Provider attempt that answered HTTP 429, before the
    /// client retries or returns the failure.
    pub on_rate_limit: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called once per Provider attempt when the first streaming content
    /// delta (text, thinking, or tool call) arrives. Subagent dispatch uses
    /// it to open the Leader warmup gate without waiting for visible text.
    pub on_first_stream_delta: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// The sink that receives a reply's text increments while they stream in.
pub type TextDeltaSink = Arc<dyn Fn(&str) + Send + Sync>;

impl ChatRequest<'_> {
    /// The native state left by this same Provider, Model, and protocol.
    ///
    /// A continuation from another Model or adapter is not this request's
    /// history. Each adapter keeps the protocol it accepts explicit; the
    /// identity check that makes the state safe to read belongs here.
    fn continuation_state(&self, protocol: ProviderProtocol) -> Option<&Value> {
        let continuation = self.continuation.as_ref()?;
        self.matching_continuation_state(continuation, protocol)
    }

    /// The native state attached to one assistant Message when it was produced
    /// by this same Provider, Model, and protocol.
    fn message_continuation_state<'a>(
        &self,
        message: &'a ChatMessage,
        protocol: ProviderProtocol,
    ) -> Option<&'a Value> {
        let continuation = message.continuation.as_ref()?;
        self.matching_continuation_state(continuation, protocol)
    }

    fn matching_continuation_state<'a>(
        &self,
        continuation: &'a neha::Continuation,
        protocol: ProviderProtocol,
    ) -> Option<&'a Value> {
        if continuation.protocol != protocol_wire(protocol)
            || continuation.provider != self.provider
            || continuation.model != self.model
        {
            return None;
        }
        Some(&continuation.state)
    }

    /// Hands one text increment to the sink; an empty increment is not text.
    fn emit_text_delta(&self, delta: &str) {
        if let Some(sink) = &self.on_text_delta
            && !delta.is_empty()
        {
            sink(delta);
        }
    }

    /// Tells the caller once per attempt that streaming content has begun.
    fn emit_first_stream_delta(&self) {
        if let Some(sink) = &self.on_first_stream_delta {
            contained(|| sink());
        }
    }
}

/// How a step retries a failed call.
#[derive(Clone, Copy, Debug)]
struct RetryPolicy {
    max_attempts: u32,
    base_delay: Duration,
    max_delay: Duration,
    jitter: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: MAX_ATTEMPTS,
            base_delay: BASE_DELAY,
            max_delay: MAX_DELAY,
            jitter: true,
        }
    }
}

/// A client for Model providers.
pub struct ModelClient {
    pools: Arc<ModelPools>,
    policy: RetryPolicy,
    /// Per-client cool down state for transient standalone-search failures.
    search_cooldowns: web::cooldown::SearchCooldownCache,
    /// Per-client memory of Providers that recently refused native web fields.
    native_blocked: web::NativeBlockedCache,
}

/// Process-sharable HTTP pools and egress policy behind one [`ModelClient`].
///
/// Hosted Spaces share one `ModelPools` through [`ModelClient::with_isolated_caches`]
/// so connection pools and TLS roots are reused without leaking per-Space web
/// search cool downs or native-search refusal memory across tenants.
struct ModelPools {
    /// Pools for a call that must end within [`MODEL_ATTEMPT_TIMEOUT`]:
    /// chat steps, discovery, and transcription.
    bounded: HttpPools,
    /// Pools for a reply that streams for as long as its content lasts, such
    /// as speech synthesis. No total timeout bounds them, so a long read-aloud
    /// ends when the Provider stops sending or a read stalls, never when the
    /// attempt budget runs out.
    unbounded: HttpPools,
    unrestricted: bool,
    security: neha_net::net::SecurityPolicy,
    /// The dedicated no-redirect pool used by built-in and Provider web APIs.
    web: OnceLock<Result<Arc<reqwest::Client>, String>>,
    /// The dedicated policy-aware pool used by configurable SearXNG endpoints.
    search: OnceLock<Result<Arc<reqwest::Client>, String>>,
    /// Auxiliary Model calls never follow redirects, even on trusted Providers.
    auxiliary: HttpPools,
    /// Official search endpoints use the deployment's web egress policy on the
    /// auxiliary no-redirect, 40-second pool.
    official_search: OnceLock<Result<Arc<reqwest::Client>, String>>,
}

/// One family of Provider HTTP pools.
///
/// Every pool is built on first use so a Space that never calls a Model does
/// not initialize TLS roots and connection pools at startup. The families
/// differ only in whether a request carries a total timeout.
struct HttpPools {
    follow_redirects: bool,
    /// The total timeout of one request, from connecting until the body ends;
    /// `None` lets a streamed body run for as long as the Provider sends.
    timeout: Option<Duration>,
    /// Space and Personal Providers, under the tenant outbound policy.
    tenant: OnceLock<Result<Arc<reqwest::Client>, String>>,
    /// Operator-configured Deployment Providers, which the Operator trusts.
    deployment: OnceLock<Result<Arc<reqwest::Client>, String>>,
    /// Plain-HTTP loopback pool without native TLS root loading, used in
    /// tests for `http://127.0.0.1` / `http://[::1]` / `http://localhost` when
    /// no proxy is configured. Fails closed on HTTPS because its root store is
    /// empty.
    #[cfg(any(test, feature = "test-support"))]
    loopback: OnceLock<Result<Arc<reqwest::Client>, String>>,
}

impl HttpPools {
    /// Empty pools; every request in the family carries `timeout` in total
    /// when it has one.
    fn new(timeout: Option<Duration>) -> Self {
        Self {
            follow_redirects: true,
            timeout,
            tenant: OnceLock::new(),
            deployment: OnceLock::new(),
            #[cfg(any(test, feature = "test-support"))]
            loopback: OnceLock::new(),
        }
    }

    /// The builder every pool of this family is built from: a connection has
    /// ten seconds to open and a read stalls after sixty, so a dead upstream
    /// ends even a stream without a total timeout.
    fn builder(&self) -> reqwest::ClientBuilder {
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60));
        let builder = if self.follow_redirects {
            builder
        } else {
            builder.redirect(reqwest::redirect::Policy::none())
        };
        match self.timeout {
            Some(timeout) => builder.timeout(timeout),
            None => builder,
        }
    }

    /// The client one lazily built cell holds.
    fn built(
        cell: &Result<Arc<reqwest::Client>, String>,
    ) -> Result<&Arc<reqwest::Client>, ModelError> {
        cell.as_ref().map_err(|detail| ModelError::Transport {
            kind: TransportKind::Other,
            detail: detail.clone(),
        })
    }

    fn tenant(
        &self,
        unrestricted: bool,
        security: &neha_net::net::SecurityPolicy,
    ) -> Result<&Arc<reqwest::Client>, ModelError> {
        let cell = self.tenant.get_or_init(|| {
            let builder = if unrestricted {
                self.builder()
            } else {
                neha_net::net::apply_outbound_policy(self.builder(), security, false)
                    .map_err(|error| error.to_string())?
            };
            builder
                .build()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        Self::built(cell)
    }

    fn deployment(
        &self,
        unrestricted: bool,
        security: &neha_net::net::SecurityPolicy,
    ) -> Result<&Arc<reqwest::Client>, ModelError> {
        if unrestricted {
            return self.tenant(unrestricted, security);
        }
        let cell = self.deployment.get_or_init(|| {
            self.builder()
                .build()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        Self::built(cell)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn loopback(&self) -> Result<&Arc<reqwest::Client>, ModelError> {
        let cell = self.loopback.get_or_init(|| {
            self.builder()
                .tls_certs_only(std::iter::empty())
                .build()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        Self::built(cell)
    }
}

#[cfg(any(test, feature = "test-support"))]
fn is_loopback_http(parsed: &reqwest::Url) -> bool {
    parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1" | "::1" | "[::1]" | "localhost")
        )
}

impl ModelClient {
    /// Builds the client under the deployment's egress policy.
    pub fn new(security: neha_net::net::SecurityPolicy) -> Result<Self, ModelError> {
        if let Some(proxy_url) = security.outbound_proxy.as_deref() {
            reqwest::Proxy::all(proxy_url).map_err(|error| ModelError::Transport {
                kind: TransportKind::Other,
                detail: error.to_string(),
            })?;
        }
        let unrestricted = private_endpoints_for_test()
            || (security.allow_private_endpoints && security.outbound_proxy.is_none());

        Ok(Self {
            pools: Arc::new(ModelPools {
                bounded: HttpPools::new(Some(MODEL_ATTEMPT_TIMEOUT)),
                unbounded: HttpPools::new(None),
                unrestricted,
                security,
                web: OnceLock::new(),
                search: OnceLock::new(),
                auxiliary: HttpPools {
                    follow_redirects: false,
                    ..HttpPools::new(Some(AUX_SEARCH_TIMEOUT))
                },
                official_search: OnceLock::new(),
            }),
            policy: RetryPolicy::default(),
            search_cooldowns: web::cooldown::SearchCooldownCache::default(),
            native_blocked: web::NativeBlockedCache::default(),
        })
    }

    /// Returns a sibling client sharing the underlying HTTP pools and egress
    /// policy with fresh per-Space web cool down and native-search caches.
    #[must_use]
    pub fn with_isolated_caches(&self) -> Self {
        Self {
            pools: Arc::clone(&self.pools),
            policy: self.policy,
            search_cooldowns: web::cooldown::SearchCooldownCache::default(),
            native_blocked: web::NativeBlockedCache::default(),
        }
    }

    /// Returns whether this standalone search backend/base recently failed
    /// transiently on this client.
    #[must_use]
    pub fn is_search_cooling_down(&self, backend: SearchBackend, base_url: &str) -> bool {
        self.search_cooldowns.is_cooling_down(backend, base_url)
    }

    /// Records one transient standalone search failure on this client.
    pub fn record_search_failure(
        &self,
        backend: SearchBackend,
        base_url: &str,
        error: &web::WebError,
    ) {
        self.search_cooldowns
            .record_failure(backend, base_url, error);
    }

    /// Clears standalone search cool down for this backend/base on this client.
    pub fn clear_search_cooldown(&self, backend: SearchBackend, base_url: &str) {
        self.search_cooldowns.clear(backend, base_url);
    }

    /// Returns whether this Provider/Model recently refused native web fields
    /// on this client.
    #[must_use]
    pub fn native_search_is_blocked(&self, provider_id: &str, base_url: &str, model: &str) -> bool {
        self.native_blocked.is_blocked(provider_id, base_url, model)
    }

    /// Remembers a native-field refusal for `ttl` (clamped to 30m..=24h) on
    /// this client.
    pub fn block_native_search(
        &self,
        provider_id: &str,
        base_url: &str,
        model: &str,
        ttl: Duration,
    ) {
        self.native_blocked.block(provider_id, base_url, model, ttl);
    }

    /// Clears one remembered native-field refusal on this client.
    pub fn clear_native_search_block(&self, provider_id: &str, base_url: &str, model: &str) {
        self.native_blocked.clear(provider_id, base_url, model);
    }

    /// Returns the dedicated `web_fetch`/Tools API pool.
    fn web_client(&self) -> Result<&Arc<reqwest::Client>, ModelError> {
        let cell = self.pools.web.get_or_init(|| {
            let builder = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(web::fetch::FETCH_TIMEOUT);
            let builder = neha_net::net::apply_web_fetch_policy(builder, &self.pools.security)
                .map_err(|error| error.to_string())?;
            builder
                .build()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        cell.as_ref().map_err(|detail| ModelError::Transport {
            kind: TransportKind::Other,
            detail: detail.clone(),
        })
    }

    /// Returns a fresh Fetch-policy resolver for destination preflight.
    pub(crate) fn web_fetch_resolver(&self) -> neha_net::net::WebFetchResolver {
        neha_net::net::WebFetchResolver::new(self.pools.security.clone())
    }

    /// Returns the dedicated policy-aware SearXNG pool.
    pub(crate) fn search_client(&self) -> Result<&Arc<reqwest::Client>, ModelError> {
        let cell = self.pools.search.get_or_init(|| {
            let builder = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(web::fetch::FETCH_TIMEOUT);
            let builder = neha_net::net::apply_web_search_policy(builder, &self.pools.security)
                .map_err(|error| error.to_string())?;
            builder
                .build()
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        cell.as_ref().map_err(|detail| ModelError::Transport {
            kind: TransportKind::Other,
            detail: detail.clone(),
        })
    }

    /// Returns a standalone-search resolver without proxy-dial exemptions.
    pub(crate) fn search_resolver(&self) -> neha_net::net::WebFetchResolver {
        neha_net::net::WebFetchResolver::for_search(self.pools.security.clone())
    }

    /// Opens an HTTPS-only Provider web API request on the dedicated pool.
    pub(crate) fn post_web_api(&self, url: &str) -> Result<reqwest::RequestBuilder, ModelError> {
        let url = Self::web_api_url(url)?;
        Ok(self.web_client()?.post(url))
    }

    /// Opens an HTTPS-only Provider web API GET on the dedicated pool.
    pub(crate) fn get_web_api(&self, url: &str) -> Result<reqwest::RequestBuilder, ModelError> {
        let url = Self::web_api_url(url)?;
        Ok(self.web_client()?.get(url))
    }

    fn web_api_url(url: &str) -> Result<reqwest::Url, ModelError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| ModelError::Transport {
            kind: TransportKind::Policy,
            detail: "the web API address is not a valid URL".to_owned(),
        })?;
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err(ModelError::Transport {
                kind: TransportKind::Policy,
                detail: "credentialed web APIs require HTTPS without embedded credentials"
                    .to_owned(),
            });
        }
        Ok(parsed)
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn http_for_test(&self) -> &Arc<reqwest::Client> {
        self.pools
            .bounded
            .tenant(self.pools.unrestricted, &self.pools.security)
            .expect("the Model HTTP pool")
    }

    /// Opens one Space-scoped Provider request after checking an address literal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn post(&self, url: &str) -> Result<reqwest::RequestBuilder, ModelError> {
        self.post_for_scope(url, ProviderScope::Space)
    }

    /// Opens one Provider request under the egress policy for `scope`.
    ///
    /// Operator-configured Deployment Providers use the trusted pool; Space
    /// and Personal Providers enforce the tenant outbound policy. The request
    /// runs on a pool bounded by [`MODEL_ATTEMPT_TIMEOUT`]; a streamed reply
    /// uses [`Self::post_stream_for_scope`] instead.
    pub(crate) fn post_for_scope(
        &self,
        url: &str,
        scope: ProviderScope,
    ) -> Result<reqwest::RequestBuilder, ModelError> {
        self.post_through(&self.pools.bounded, url, scope)
    }

    /// Opens one speech synthesis request under the same egress policy for
    /// `scope`, on the pools without a total timeout.
    pub(crate) fn post_stream_for_scope(
        &self,
        url: &str,
        scope: ProviderScope,
    ) -> Result<reqwest::RequestBuilder, ModelError> {
        self.post_through(&self.pools.unbounded, url, scope)
    }

    /// A configured relay keeps the Provider's policy. The official API
    /// follows the deployment's web egress policy, including Local Fake-IP
    /// answers and the Hosted outbound allowlist, while still refusing
    /// redirects under the auxiliary timeout.
    async fn post_aux_search(
        &self,
        url: &str,
        scope: ProviderScope,
        public_host: Option<&str>,
    ) -> Result<reqwest::RequestBuilder, web::WebError> {
        let Some(host) = public_host else {
            return Ok(self.post_through(&self.pools.auxiliary, url, scope)?);
        };
        self.web_fetch_resolver()
            .resolve_allowed(host)
            .await
            .map_err(|_| web::WebError::Policy)?;
        let pool = self.pools.official_search.get_or_init(|| {
            neha_net::net::apply_web_fetch_policy(
                self.pools.auxiliary.builder(),
                &self.pools.security,
            )
            .map_err(|error| error.to_string())?
            .build()
            .map(Arc::new)
            .map_err(|error| error.to_string())
        });
        Ok(HttpPools::built(pool)?.post(url))
    }

    /// Opens one Provider request on `pools` after the egress checks `scope`
    /// and the address require.
    fn post_through(
        &self,
        pools: &HttpPools,
        url: &str,
        scope: ProviderScope,
    ) -> Result<reqwest::RequestBuilder, ModelError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| ModelError::Transport {
            kind: TransportKind::Policy,
            detail: "the Provider address is not a valid URL".to_owned(),
        })?;
        if scope == ProviderScope::Deployment {
            #[cfg(any(test, feature = "test-support"))]
            if is_loopback_http(&parsed) && self.pools.security.outbound_proxy.is_none() {
                return Ok(pools.loopback()?.post(url));
            }
            return Ok(pools
                .deployment(self.pools.unrestricted, &self.pools.security)?
                .post(url));
        }
        if !private_endpoints_for_test()
            && !neha_net::net::endpoint_is_allowed(
                &self.pools.security,
                parsed.host_str().unwrap_or_default(),
                false,
            )
        {
            return Err(ModelError::Transport {
                kind: TransportKind::Policy,
                detail: "the Provider address is not allowed by the deployment's outbound policy"
                    .to_owned(),
            });
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.pools.unrestricted
            && self.pools.security.outbound_proxy.is_none()
            && is_loopback_http(&parsed)
        {
            return Ok(pools.loopback()?.post(url));
        }
        Ok(pools
            .tenant(self.pools.unrestricted, &self.pools.security)?
            .post(url))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fast_retry() -> Result<Self, ModelError> {
        Self::fast_retry_with_policy(neha_net::net::SecurityPolicy::default())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fast_retry_with_policy(
        security: neha_net::net::SecurityPolicy,
    ) -> Result<Self, ModelError> {
        let mut client = Self::new(security)?;
        client.policy = RetryPolicy {
            max_attempts: MAX_ATTEMPTS,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            jitter: false,
        };

        Ok(client)
    }

    /// Sends a request and returns the complete reply.
    ///
    /// A step is retried as a whole: rate limits, provider failures, empty
    /// replies, and transport failures try again up to five times with
    /// jittered exponential backoff, honoring `Retry-After` when it is in
    /// range. A rejected or oversized request is not retried.
    pub async fn chat(&self, request: ChatRequest<'_>) -> Result<ChatReply, ModelError> {
        self.chat_instrumented(request, None, None, None, None)
            .await
    }

    /// Sends a request while checking a Run budget before every Provider attempt.
    pub async fn chat_with_guard(
        &self,
        request: ChatRequest<'_>,
        guard: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<ChatReply, ModelError> {
        self.chat_instrumented(request, Some(guard), Some(guard), None, None)
            .await
    }

    /// Sends a request while enforcing an optional Run budget guard and an
    /// authoritative per-attempt usage meter (pre-attempt quota check +
    /// in-flight reservation + immediate post-attempt ledger write).
    pub async fn chat_with_controls(
        &self,
        request: ChatRequest<'_>,
        guard: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        meter: Option<&dyn neha::billing::UsageMeter>,
    ) -> Result<ChatReply, ModelError> {
        self.chat_instrumented(request, guard, guard, None, meter)
            .await
    }

    /// Sends a request with separate guards for the boundaries between
    /// attempts and the in-flight stream.
    ///
    /// `guard` is checked before an attempt and while a retry waits; `abort`
    /// is checked while a Provider attempt is streaming, so an in-flight stop
    /// can end it promptly without making the wall-clock budget act before its
    /// next safe point. `None` falls back to `guard`.
    pub async fn chat_with_controls_and_abort(
        &self,
        request: ChatRequest<'_>,
        guard: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        meter: Option<&dyn neha::billing::UsageMeter>,
    ) -> Result<ChatReply, ModelError> {
        self.chat_instrumented(request, guard, abort, None, meter)
            .await
    }

    /// Sends a request with separate guards for the boundaries between
    /// attempts and the in-flight stream, plus an event-driven abort signal.
    ///
    /// `abort_watch` carries the caller's cancellation signal (for example a
    /// Run's cancellation channel). When it signals, an in-flight attempt
    /// ends as soon as the signal changes instead of waiting for a guard
    /// poll; `abort` stays authoritative for the outcome. A channel that
    /// closes, `abort` being `None`, or `None` for the watch falls back to
    /// the guard poll: with `abort` absent, `guard` is checked in flight by
    /// that poll, exactly as [`Self::chat_with_controls_and_abort`] does.
    pub async fn chat_with_controls_and_abort_watch(
        &self,
        request: ChatRequest<'_>,
        guard: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
        meter: Option<&dyn neha::billing::UsageMeter>,
    ) -> Result<ChatReply, ModelError> {
        self.chat_instrumented(request, guard, abort, abort_watch, meter)
            .await
    }

    async fn chat_instrumented(
        &self,
        request: ChatRequest<'_>,
        guard: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
        meter: Option<&dyn neha::billing::UsageMeter>,
    ) -> Result<ChatReply, ModelError> {
        use tracing::Instrument as _;

        let span = tracing::info_span!(
            target: "neha::model",
            "model.call",
            "gen_ai.operation.name" = "chat",
            "gen_ai.provider.name" = %request.provider,
            "gen_ai.request.model" = %request.model,
            otel.kind = "client",
        );
        let protocol = protocol_label(request.protocol);
        // The log carries only classification, never the Provider body: an
        // error body can quote an API key, an org id, or a billing balance.
        // An ordinary call's host carries no secret, so the probe avoids
        // compiling a secret set on every successful Model call.
        let provider_host = log_safe_key(
            request.api_key,
            reqwest::Url::parse(request.base_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default(),
        );
        let started = std::time::Instant::now();
        let result = self
            .chat_inner(request, guard, abort, abort_watch, meter)
            .instrument(span.clone())
            .await;
        let elapsed = started.elapsed();
        let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let metrics = neha_telemetry::metrics::install();
        match &result {
            Ok(reply) => {
                metrics.model_call(protocol, "ok", elapsed.as_secs_f64());
                metrics.tokens("uncached_input", reply.usage.uncached_input);
                metrics.tokens("cache_read", reply.usage.cache_read);
                metrics.tokens("cache_write", reply.usage.cache_write);
                metrics.tokens("output", reply.usage.output);
                metrics.tokens("reasoning", reply.usage.reasoning);
            }
            Err(error) => {
                let kind = model_error_kind(error);
                metrics.model_call(protocol, "failed", elapsed.as_secs_f64());
                metrics.model_failure(kind);
                if let Some(usage) = error.usage() {
                    metrics.tokens("uncached_input", usage.uncached_input);
                    metrics.tokens("cache_read", usage.cache_read);
                    metrics.tokens("cache_write", usage.cache_write);
                    metrics.tokens("output", usage.output);
                    metrics.tokens("reasoning", usage.reasoning);
                }
            }
        }
        span.in_scope(|| match &result {
            Ok(reply) => tracing::info!(
                target: "neha::model",
                event = "model.call",
                outcome = "ok",
                http_status = 200_u16,
                transport_kind = Option::<&str>::None,
                provider_host = %provider_host,
                duration_ms,
                input_tokens = reply.usage.uncached_input,
                cache_read_tokens = reply.usage.cache_read,
                cache_write_tokens = reply.usage.cache_write,
                output_tokens = reply.usage.output,
                reasoning_tokens = reply.usage.reasoning,
                "the Model answered"
            ),
            Err(error) => tracing::warn!(
                target: "neha::model",
                event = "model.call",
                outcome = "failed",
                error_kind = model_error_kind(error),
                http_status = error.http_status(),
                transport_kind = error.transport_kind(),
                provider_host = %provider_host,
                duration_ms,
                "the Model call failed"
            ),
        });
        result
    }

    async fn chat_inner(
        &self,
        mut request: ChatRequest<'_>,
        guard: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
        meter: Option<&dyn neha::billing::UsageMeter>,
    ) -> Result<ChatReply, ModelError> {
        let mut attempt = 0_u32;
        let mut reported = Usage::default();
        let estimate = estimate_request(self, &request);
        // Whether the current attempt streamed text to the sink. A retry
        // starts the reply over, so the sink hears a restart first.
        let emitted = Arc::new(AtomicBool::new(false));
        // A registered sink hears each attempt's text through a wrapper that
        // records whether any was emitted, so the retry below knows to announce
        // a restart, and that keeps a panicking sink off the Provider stream.
        // The wrapper is installed once before the retry loop: wrapping the
        // request again per attempt would nest the wrappers around the sink.
        if let Some(sink) = request.on_text_delta.take() {
            let emitted = Arc::clone(&emitted);
            request.on_text_delta = Some(Arc::new(move |delta: &str| {
                emitted.store(true, Ordering::SeqCst);
                contained(|| sink(delta));
            }));
        }
        loop {
            if let Some(guard) = guard
                && let Err(message) = guard()
            {
                let error = ModelError::BudgetExceeded(message);
                return Err(if reported == Usage::default() {
                    error
                } else {
                    ModelError::Retried {
                        usage: reported,
                        source: Box::new(error),
                    }
                });
            }
            let reservation = if let Some(meter) = meter {
                match meter.begin_attempt(estimate).await {
                    Ok(reservation) => reservation,
                    Err(detail) => {
                        let error = ModelError::QuotaExceeded(detail);
                        return Err(if reported == Usage::default() {
                            error
                        } else {
                            ModelError::Retried {
                                usage: reported,
                                source: Box::new(error),
                            }
                        });
                    }
                }
            } else {
                None
            };
            // The billing reservation can wait on the ledger. A guard that now
            // refuses (a drained Pod, a spent Run budget) stops before the
            // Provider request, with the same outcome as the top check.
            if let Some(guard) = guard
                && let Err(message) = guard()
            {
                drop(reservation);
                let error = ModelError::BudgetExceeded(message);
                return Err(if reported == Usage::default() {
                    error
                } else {
                    ModelError::Retried {
                        usage: reported,
                        source: Box::new(error),
                    }
                });
            }
            // The Provider attempt can stream for up to its client timeout.
            // Polling the in-flight abort while it runs lets a stop abort the
            // HTTP request and its stream promptly instead of holding the Bot's
            // lane until the attempt ends. The Run budget stays on `guard`, so
            // it is checked between attempts and during retry waits rather than
            // cutting a streaming reply off before its next safe point.
            let outcome = self
                .guarded_attempt(&request, abort.or(guard), abort.and(abort_watch.clone()))
                .await;
            match outcome {
                Ok(mut reply) => {
                    if let Some(meter) = meter {
                        meter
                            .record_attempt(attempt, reply.usage, reply.reported_cost_micro_usd)
                            .await;
                    }
                    drop(reservation);
                    reply.usage += reported;
                    return Ok(reply);
                }
                Err(error) => {
                    if matches!(error, ModelError::RateLimited { .. })
                        && let Some(sink) = &request.on_rate_limit
                    {
                        contained(|| sink());
                    }
                    let attempt_usage = error.usage().unwrap_or_default();
                    let attempt_cost = error.reported_cost_micro_usd();
                    if let Some(meter) = meter
                        && (!attempt_usage.is_empty() || attempt_cost.unwrap_or(0) > 0)
                    {
                        meter
                            .record_attempt(attempt, attempt_usage, attempt_cost)
                            .await;
                    }
                    drop(reservation);
                    if error.retryable() && attempt + 1 < self.policy.max_attempts {
                        neha_telemetry::metrics::install().model_retry(
                            protocol_label(request.protocol),
                            model_error_kind(&error),
                        );
                        reported += attempt_usage;
                        // A guard that refuses the next attempt (an exhausted
                        // Run budget, a draining Pod, or a closed Space) stops
                        // the retry now instead of sleeping toward a refusal
                        // the next iteration would report.
                        if let Some(guard) = guard
                            && let Err(message) = guard()
                        {
                            let error = ModelError::BudgetExceeded(message);
                            return Err(if reported == Usage::default() {
                                error
                            } else {
                                ModelError::Retried {
                                    usage: reported,
                                    source: Box::new(error),
                                }
                            });
                        }
                        // The text a sink received from the failed attempt will
                        // stream again from the beginning; it hears that now,
                        // before the backoff, so it can drop what it showed.
                        if let Some(restart) = &request.on_text_restart
                            && emitted.swap(false, Ordering::SeqCst)
                        {
                            contained(|| restart());
                        }
                        let delay = error.retry_after().unwrap_or_else(|| self.backoff(attempt));
                        let remaining = delay.min(self.policy.max_delay);
                        if let Some(guard) = guard {
                            // Poll the guard during long retry backoffs (such as
                            // Retry-After) so a Pod drain or spent budget stops
                            // waiting instead of sleeping out the whole delay.
                            // The abort signal wakes the wait early on a stop;
                            // the wall-clock budget still needs the poll because
                            // it has no event source of its own.
                            let deadline = tokio::time::Instant::now() + remaining;
                            let mut watch = abort_watch.clone();
                            loop {
                                let now = tokio::time::Instant::now();
                                if now >= deadline {
                                    break;
                                }
                                let step = (deadline - now).min(GUARD_POLL);
                                let mut closed = false;
                                if let Some(receiver) = watch.as_mut() {
                                    tokio::select! {
                                        _ = tokio::time::sleep(step) => {}
                                        changed = receiver.changed() => {
                                            closed = changed.is_err();
                                        }
                                    }
                                } else {
                                    tokio::time::sleep(step).await;
                                }
                                if closed {
                                    watch = None;
                                }
                                if let Err(message) = guard() {
                                    let error = ModelError::BudgetExceeded(message);
                                    return Err(if reported == Usage::default() {
                                        error
                                    } else {
                                        ModelError::Retried {
                                            usage: reported,
                                            source: Box::new(error),
                                        }
                                    });
                                }
                            }
                        } else {
                            tokio::time::sleep(remaining).await;
                        }
                        attempt += 1;
                    } else if reported == Usage::default() {
                        return Err(error);
                    } else {
                        return Err(ModelError::Retried {
                            usage: reported + attempt_usage,
                            source: Box::new(error),
                        });
                    }
                }
            }
        }
    }

    fn backoff(&self, attempt: u32) -> Duration {
        let base = self
            .policy
            .base_delay
            .saturating_mul(1_u32 << attempt.min(5));
        let factor = if self.policy.jitter {
            0.5 + rand::random::<f64>()
        } else {
            1.0
        };
        base.mul_f64(factor).min(self.policy.max_delay)
    }

    /// Runs one Provider attempt while watching `abort`, so an in-flight stop
    /// ends the stream promptly instead of holding the Bot's lane until the
    /// attempt ends. A cancellation watch wakes the attempt on its signal
    /// without polling; without one, or once its channel closes, `abort` is
    /// polled every [`GUARD_POLL`]. `None` lets the attempt run to its own end.
    async fn guarded_attempt(
        &self,
        request: &ChatRequest<'_>,
        abort: Option<&(dyn Fn() -> Result<(), String> + Send + Sync)>,
        abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<ChatReply, ModelError> {
        let Some(abort) = abort else {
            return self.attempt(request).await;
        };
        let mut attempt = Box::pin(self.attempt(request));
        if let Some(mut watch) = abort_watch {
            // The caller's signal ends the attempt as soon as it changes. The
            // abort closure still decides the outcome, so the same check runs
            // once before waiting (a cancellation that predates this call)
            // and a closed channel falls back to the guard poll below.
            if let Err(message) = abort() {
                return Err(ModelError::BudgetExceeded(message));
            }
            loop {
                tokio::select! {
                    biased;
                    result = attempt.as_mut() => return result,
                    changed = watch.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        if let Err(message) = abort() {
                            return Err(ModelError::BudgetExceeded(message));
                        }
                    }
                }
            }
        }
        loop {
            tokio::select! {
                biased;
                result = attempt.as_mut() => return result,
                _ = tokio::time::sleep(GUARD_POLL) => {
                    if let Err(message) = abort() {
                        return Err(ModelError::BudgetExceeded(message));
                    }
                }
            }
        }
    }

    async fn attempt(&self, request: &ChatRequest<'_>) -> Result<ChatReply, ModelError> {
        // The mapping resolves before the call: a level the Model does not
        // offer, or a value its protocol cannot send, fails without asking the
        // Provider.
        let reasoning = resolve_thinking(request)?;
        match request.protocol {
            ProviderProtocol::ChatCompletions => {
                openai_chat::chat_completions(self, request, &reasoning).await
            }
            ProviderProtocol::OpenAiResponses => {
                openai_responses::openai_responses(self, request, &reasoning).await
            }
            ProviderProtocol::AnthropicMessages => {
                anthropic::anthropic_messages(self, request, &reasoning).await
            }
        }
    }
}

/// Runs one caller-registered callback of a streaming reply.
///
/// A panic inside a sink or restart callback is logged by category and
/// dropped: the Provider stream keeps reading, and the reply it builds is
/// the one it would have built without the callback.
fn contained(callback: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback)).is_err() {
        tracing::warn!(
            target: "neha::model",
            event = "model.callback_panicked",
            "a Model callback panicked; the reply continues without it"
        );
    }
}

/// Estimates a conservative input/output token bound from a `ChatRequest`
/// without allocating serialized copies of tool JSON schemas.
fn estimate_request(
    client: &ModelClient,
    request: &ChatRequest<'_>,
) -> neha::billing::CallEstimate {
    let mut chars: usize = 0;
    for msg in &request.messages {
        if let Some(content) = &msg.content {
            chars = chars.saturating_add(content.len());
        }
        for call in &msg.tool_calls {
            chars = chars
                .saturating_add(call.name.len())
                .saturating_add(call.arguments.len());
        }
        chars = chars.saturating_add(msg.images.len().saturating_mul(4_000));
    }
    for tool in &request.tools {
        chars = chars
            .saturating_add(tool.name.len())
            .saturating_add(tool.description.len())
            .saturating_add(json_char_len(&tool.parameters));
    }
    let estimated_input_tokens = u64::try_from(chars / 4).unwrap_or(u64::MAX).max(1);
    neha::billing::CallEstimate {
        estimated_input_tokens,
        max_output_tokens: request.max_output.unwrap_or(0),
        audio_milliseconds: 0,
        tts_characters: 0,
        web_search_requests: request
            .native_web_search
            .filter(|_| web::native_fields_enabled(client, request))
            .map_or(0, |spec| {
                u64::from(if spec.enable_search {
                    if spec.max_uses == 0 { 6 } else { spec.max_uses }
                } else {
                    0
                })
            }),
    }
}

fn json_char_len(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(_) => 8,
        Value::String(s) => s.len().saturating_add(2),
        Value::Array(items) => items
            .iter()
            .fold(2usize, |acc, item| acc.saturating_add(json_char_len(item))),
        Value::Object(map) => map.iter().fold(2usize, |acc, (k, v)| {
            acc.saturating_add(k.len())
                .saturating_add(4)
                .saturating_add(json_char_len(v))
        }),
    }
}

/// Allows the process-chaos fixture to reach its loopback Model server.
/// Production builds do not compile this hatch, and the environment variable
/// has no effect without the `test-support` feature.
fn private_endpoints_for_test() -> bool {
    cfg!(feature = "test-support")
        && std::env::var_os("NEHA_TEST_ALLOW_PRIVATE_MODEL_ENDPOINTS").is_some()
}

/// Sends a request, mapping a failed status to the shared error vocabulary.
async fn send(
    builder: reqwest::RequestBuilder,
    request: &ChatRequest<'_>,
) -> Result<reqwest::Response, ModelError> {
    let response = builder
        .send()
        .await
        .map_err(|error| transport_error(&error))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = retry_after(response.headers());
    let text = response.text().await.unwrap_or_default();
    Err(map_status(
        status,
        retry_after,
        &text,
        request.protocol,
        request.base_url,
    ))
}

/// Classifies one failed `reqwest` exchange.
///
/// The classification is what a log and a `model.call` record show; the
/// detail keeps the root cause instead of replacing it with a bare variant.
fn transport_error(error: &reqwest::Error) -> ModelError {
    if neha_net::net::find_policy_error(error).is_some() {
        return ModelError::Transport {
            kind: TransportKind::Policy,
            detail: "the Provider address resolved to a non-public address blocked by the deployment's outbound policy"
                .to_owned(),
        };
    }
    let causes = transport_causes(error);
    let kind = classify_transport(error.is_timeout(), &causes);
    // `reqwest`'s own message names the request URL, so it never reaches the
    // detail: the source chain names the real cause, and a URL that survives
    // anywhere else in the chain is replaced rather than logged.
    let detail = if causes.is_empty() {
        error.url().map_or_else(
            || error.to_string(),
            |url| error.to_string().replace(url.as_str(), "<url>"),
        )
    } else {
        sanitize_transport_causes(&causes.join(": "), error.url())
    };
    ModelError::Transport {
        kind,
        detail: truncate_detail(&detail),
    }
}

/// Every message below a failed exchange, outermost cause first.
///
/// The walk starts at the first `source` because `reqwest`'s own `Display`
/// only repeats the request URL; that URL is what used to make an error with
/// `ssl` in its host look like a TLS failure.
fn transport_causes(error: &(dyn std::error::Error + 'static)) -> Vec<String> {
    let mut causes = Vec::new();
    let mut current = error.source();
    while let Some(layer) = current {
        let message = layer.to_string();
        if !message.is_empty() && !causes.iter().any(|known| known == &message) {
            causes.push(message);
        }
        current = layer.source();
    }
    causes
}

/// Removes a request URL a lower layer may have repeated.
fn sanitize_transport_causes(causes: &str, url: Option<&reqwest::Url>) -> String {
    url.map_or_else(
        || causes.to_owned(),
        |url| causes.replace(url.as_str(), "<url>"),
    )
}

/// Names one failed exchange from its inner causes.
///
/// The order is the decision: a policy refusal also looks like a DNS error,
/// and a refusal also names the transport that carried it.
fn classify_transport(timeout: bool, causes: &[String]) -> TransportKind {
    if timeout {
        return TransportKind::Timeout;
    }
    let lower = causes.join(" ").to_ascii_lowercase();
    if lower.contains("no public address")
        || lower.contains("no public or allowlisted address")
        || lower.contains("outbound policy")
    {
        TransportKind::Policy
    } else if lower.contains("timed out") || lower.contains("timeout") {
        TransportKind::Timeout
    } else if lower.contains("dns error")
        || lower.contains("failed to lookup address")
        || lower.contains("name or service not known")
        || lower.contains("nodename nor servname")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("no address associated with hostname")
    {
        TransportKind::Dns
    } else if lower.contains("connection refused") || lower.contains("actively refused") {
        TransportKind::ConnectionRefused
    } else if lower.contains("certificate")
        || lower.contains("tls")
        || lower.contains("handshake")
        || lower.contains("unknown issuer")
        || lower.contains("rustls")
    {
        TransportKind::Tls
    } else {
        TransportKind::Other
    }
}

/// The error a stream read raises after the response started.
fn stream_transport_error(error: impl std::fmt::Display) -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Stream,
        detail: truncate_detail(&error.to_string()),
    }
}

/// Scrub one log-only value and refuse it when a secret still survives.
fn log_safe(secrets: &neha::redact::SecretSet, text: String) -> String {
    let scrubbed = secrets.scrub_text(&text);
    if secrets.contains_unredacted_in_text(&scrubbed) {
        "[redacted]".to_owned()
    } else {
        scrubbed
    }
}

/// Scrub one log-only value against `api_key`, compiling the secret set only
/// when the value could carry the key.
fn log_safe_key(api_key: &str, text: String) -> String {
    if !neha::redact::might_contain_secret(api_key, &text) {
        return text;
    }
    let secrets = if api_key.is_empty() {
        neha::redact::SecretSet::empty()
    } else {
        neha::redact::SecretSet::single(api_key)
    };
    log_safe(&secrets, text)
}

/// Deserializes an optional field while distinguishing an absent field from a
/// present JSON `null`.
///
/// `None` means the field was absent; `Some(None)` means it was present as
/// `null`; `Some(Some(value))` means it held `value`. Typed stream events use
/// this where the former `Value`-based reader told absence and `null` apart.
pub(crate) fn present_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// The delay an HTTP response names, when it names one this client honors.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// The reasoning control one call sends.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reasoning {
    /// Send no reasoning control.
    None,
    /// A textual effort value on an OpenAI protocol.
    Effort(String),
    /// A token budget on Anthropic Messages.
    Budget(u32),
}

impl Reasoning {
    /// The effort value this control sends on an OpenAI protocol.
    fn effort(&self) -> Option<String> {
        match self {
            Self::Effort(value) => Some(value.clone()),
            Self::None | Self::Budget(_) => None,
        }
    }
}

/// Resolves the Bot's level against the Model's mapping.
///
/// This is the one place a level becomes a wire value: a level the Model does
/// not offer, or a value the protocol cannot send, fails before the Provider
/// is called. A record written before mappings existed falls back to its
/// protocol's default table, which is what the adapters used to hardcode.
fn resolve_thinking(request: &ChatRequest<'_>) -> Result<Reasoning, ModelError> {
    if let Some(effort) = request.explicit_reasoning_effort {
        let effort = effort.trim();
        if effort.is_empty() {
            return Ok(Reasoning::None);
        }
        return match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Ok(Reasoning::Effort(effort.to_owned()))
            }
            ProviderProtocol::AnthropicMessages => Err(ModelError::Thinking(
                "Anthropic Messages sends a token budget, not a text reasoning effort".to_owned(),
            )),
        };
    }
    let Some(level) = request.thinking else {
        return Ok(Reasoning::None);
    };
    let defaults;
    let mapping = match request.thinking_map {
        Some(mapping) => mapping,
        None => {
            defaults = Thinking::defaults(request.protocol);
            &defaults
        }
    };
    // `off` is a level like any other: the Model states whether it is offered,
    // and a mapping without it refuses the step before the Provider is called.
    let Some(option) = mapping.option(level) else {
        return Err(ModelError::Thinking(format!(
            "the Model does not accept the {level:?} thinking level"
        )));
    };
    if level == ThinkingLevel::Off {
        return Ok(Reasoning::None);
    }
    match option.api.as_ref() {
        None => Ok(Reasoning::None),
        Some(ThinkingApi::Text(value)) => match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Ok(Reasoning::Effort(value.clone()))
            }
            ProviderProtocol::AnthropicMessages => Err(ModelError::Thinking(
                "Anthropic Messages sends a token budget, not a text thinking value".to_owned(),
            )),
        },
        Some(ThinkingApi::Tokens(tokens)) => match request.protocol {
            ProviderProtocol::AnthropicMessages => Ok(Reasoning::Budget(*tokens)),
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Err(ModelError::Thinking(
                    "an OpenAI protocol sends an effort value, not a token budget".to_owned(),
                ))
            }
        },
    }
}

/// The wire name of a Provider protocol, exactly as the surface serializes it.
fn protocol_wire(protocol: ProviderProtocol) -> String {
    match serde_json::to_value(protocol) {
        Ok(Value::String(wire)) => wire,
        _ => String::new(),
    }
}

/// The message a protocol's error payload carries.
fn provider_error(value: &Value, fallback: &str) -> String {
    [
        "/error/message",
        "/response/error/message",
        "/message",
        "/title",
        "/error_code",
    ]
    .into_iter()
    .find_map(|pointer| {
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
    })
    .unwrap_or(fallback)
    .to_owned()
}

fn map_status(
    status: reqwest::StatusCode,
    retry_after: Option<Duration>,
    body: &str,
    protocol: ProviderProtocol,
    base_url: &str,
) -> ModelError {
    let detail = response_detail(status, body, protocol, base_url);
    match status.as_u16() {
        401 | 403 => ModelError::Unauthorized {
            status: status.as_u16(),
            detail,
        },
        429 => ModelError::RateLimited {
            retry_after,
            status: status.as_u16(),
            detail,
        },
        413 => ModelError::ContextTooLarge,
        500..=599 => ModelError::Server {
            retry_after,
            status: status.as_u16(),
            detail,
        },
        _ if body_says_input_too_long(body) => ModelError::ContextTooLarge,
        _ => ModelError::Request {
            status: status.as_u16(),
            detail,
            body: body.to_owned(),
        },
    }
}

/// The short, scrubbed detail one failed response shows.
///
/// A protocol error body names its message in JSON; an HTML proxy page is
/// folded to its text; an empty body falls back to the HTTP status phrase.
/// The caller never sees a dangling colon after "rejected the request:".
fn response_detail(
    status: reqwest::StatusCode,
    body: &str,
    protocol: ProviderProtocol,
    base_url: &str,
) -> String {
    let trimmed = body.trim();
    let detail = if trimmed.is_empty() {
        http_status_detail(status)
    } else if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        let message = provider_error(&value, "").trim().to_owned();
        if message.is_empty() {
            http_status_detail(status)
        } else {
            truncate_detail(&message)
        }
    } else if looks_like_html(trimmed) {
        let text = html_text(trimmed);
        if text.is_empty() {
            http_status_detail(status)
        } else {
            truncate_detail(&text)
        }
    } else {
        truncate_detail(trimmed)
    };
    with_v1_hint(detail, status, protocol, base_url)
}

/// The status phrase an empty or unreadable error body leaves.
fn http_status_detail(status: reqwest::StatusCode) -> String {
    // `StatusCode`'s Display already carries the canonical phrase.
    format!("HTTP {status}")
}

/// Whether a response body is an HTML page rather than a protocol error.
fn looks_like_html(body: &str) -> bool {
    let lower = body
        .get(..body.len().min(512))
        .unwrap_or(body)
        .to_ascii_lowercase();
    lower.starts_with('<') || lower.contains("<html") || lower.contains("<!doctype")
}

/// Folds an HTML error page to its visible text.
fn html_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len().min(512));
    let mut in_tag = false;
    let mut in_hidden = false;
    let lower = html.to_ascii_lowercase();
    let mut index = 0;
    while index < html.len() {
        if !in_tag
            && (lower[index..].starts_with("<script") || lower[index..].starts_with("<style"))
        {
            in_hidden = true;
        }
        let character = html[index..].chars().next().unwrap_or_default();
        match character {
            '<' => {
                in_tag = true;
                if lower[index..].starts_with("</script") || lower[index..].starts_with("</style") {
                    in_hidden = false;
                }
            }
            '>' => in_tag = false,
            _ if !in_tag && !in_hidden => text.push(character),
            _ => {}
        }
        index += character.len_utf8();
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapses one detail to a stable short line.
fn truncate_detail(text: &str) -> String {
    const MAX_DETAIL_CHARS: usize = 240;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_DETAIL_CHARS {
        return collapsed;
    }
    let mut short: String = collapsed.chars().take(MAX_DETAIL_CHARS).collect();
    short.push('…');
    short
}

/// Returns the plain text a truncated reply generated before its limit.
///
/// Whitespace alone is no partial answer: the Run fails the same way it did
/// before partial text was kept. The text stays as generated, so the reader
/// sees exactly what the Model wrote.
pub(crate) fn partial_text(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

/// Adds the `/v1` troubleshooting hint to an OpenAI 404.
///
/// A gateway's OpenAI-compatible base usually ends in `/v1`; a base without it
/// answers 404 for every chat request, and the hint names the address to try.
fn with_v1_hint(
    detail: String,
    status: reqwest::StatusCode,
    protocol: ProviderProtocol,
    base_url: &str,
) -> String {
    if status != reqwest::StatusCode::NOT_FOUND
        || !matches!(
            protocol,
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
        )
    {
        return detail;
    }
    let Some(suggested) = suggested_v1_base(base_url) else {
        return detail;
    };
    format!("{detail}; check the base URL — did you mean {suggested}?")
}

/// The `/v1` sibling of an OpenAI base URL that does not end in `/v1`.
pub fn suggested_v1_base(base_url: &str) -> Option<String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let path = reqwest::Url::parse(base)
        .ok()
        .map(|url| url.path().trim_end_matches('/').to_owned())
        .unwrap_or_else(|| base.to_owned());
    if path.ends_with("/v1") {
        return None;
    }
    Some(format!("{base}/v1"))
}

/// The phrases a Provider uses for an input larger than its context.
///
/// Only these mean the request was too long. A rejected parameter that merely
/// mentions the context (`unsupported context parameter`) is a request error
/// and must not compact the conversation.
const INPUT_TOO_LONG_MARKERS: [&str; 6] = [
    "context_length_exceeded",
    "context length exceeded",
    "context_window_exceeded",
    "prompt is too long",
    "input is too long",
    "maximum context length",
];

/// Returns whether one error text names an input that is too long.
fn text_says_input_too_long(text: &str) -> bool {
    let text = text.to_lowercase();

    INPUT_TOO_LONG_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

/// Returns the protocol-defined error strings of one error object.
///
/// A Provider error carries its meaning in `code`, `type`, and `message`.
/// Nothing else in the payload is read: unrelated data that happens to
/// contain one of the phrases must not change a run.
fn error_strings<'a>(value: &'a Value, base: &str) -> Vec<&'a str> {
    let Some(error) = value.pointer(base) else {
        return Vec::new();
    };

    ["code", "type", "message"]
        .iter()
        .filter_map(|field| error.get(*field).and_then(Value::as_str))
        .collect()
}

/// Returns whether one parsed Provider error names an input that is too long.
///
/// The fields read are the protocol's own: an HTTP error body's `error`
/// object, a Responses failure's `response.error`, and the zero-level error
/// object some protocols put the fields on.
fn says_input_too_long(value: &Value) -> bool {
    ["/error", "/response/error", ""].iter().any(|base| {
        error_strings(value, base)
            .iter()
            .any(|text| text_says_input_too_long(text))
    })
}

/// Parses one raw HTTP error body and reads only its protocol error fields.
fn body_says_input_too_long(body: &str) -> bool {
    serde_json::from_str::<Value>(body).is_ok_and(|value| says_input_too_long(&value))
}

/// Whether one error text says a parameter is not accepted.
///
/// The phrases are the protocol's own refusals. A body that merely mentions a
/// parameter is not a rejection: an unrelated error that quotes the field name
/// must keep the request as it is.
pub(crate) fn rejects_parameter(text: &str) -> bool {
    [
        "unsupported",
        "unknown field",
        "unknown parameter",
        "unknown_parameter",
        "unknown_field",
        "unsupported_parameter",
        "unrecognized",
        "not supported",
        "does not support",
        "invalid parameter",
        "extra inputs",
        "extra_forbidden",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// Whether a rejected request says the Provider does not accept one field.
///
/// Only the protocol's own error fields are read. A structured `param` names
/// the field authoritatively, so a sibling such as `reasoning.summary_format`
/// never triggers a fallback meant for `reasoning.summary`; a prose error must
/// name the field and one of the protocol's rejection phrases.
pub(crate) fn rejects_named_field(error: &ModelError, field: &str) -> bool {
    let ModelError::Request { body, .. } = error else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        let body = body.to_ascii_lowercase();
        return body.contains(field) && rejects_parameter(&body);
    };
    for base in ["/error", "/response/error", ""] {
        let Some(error) = value.pointer(base) else {
            continue;
        };
        let texts: Vec<String> = ["code", "type", "message"]
            .iter()
            .filter_map(|name| error.get(*name).and_then(Value::as_str))
            .map(str::to_ascii_lowercase)
            .collect();
        let names_field = texts.iter().any(|text| text.contains(field));
        let rejected = texts.iter().any(|text| rejects_parameter(text));
        if let Some(param) = error.get("param").and_then(Value::as_str)
            && !param.is_empty()
        {
            // A structured parameter is authoritative: only the exact field,
            // never a sibling that shares a prefix.
            if param == field {
                return true;
            }
            continue;
        }
        if names_field && rejected {
            return true;
        }
    }
    false
}

/// The HTTP statuses a Provider answers when it refuses a request parameter.
///
/// OpenAI-compatible endpoints answer 400; Zhipu and DashScope answer 422 for
/// the same kind of refusal (`InvalidParameter`).
pub(crate) fn refuses_parameter(status: u16) -> bool {
    matches!(status, 400 | 422)
}

/// Whether a rejected request says the Provider refuses the `tool_choice`
/// control.
///
/// The generic field rejection covers an endpoint that names the field with a
/// protocol refusal phrase. Compatible Providers word it their own way, so the
/// raw body is read for those spellings as well: DashScope's `InvalidParameter`
/// code beside the field, Zhipu's `only 'auto' is supported`, and a message
/// saying what `tool_choice` must be. Each still has to name the control.
pub(crate) fn rejects_tool_choice(error: &ModelError) -> bool {
    if rejects_named_field(error, "tool_choice") {
        return true;
    }
    let ModelError::Request { body, .. } = error else {
        return false;
    };
    let body = body.to_ascii_lowercase();
    if !body.contains("tool_choice") {
        return false;
    }

    [
        "invalidparameter",
        "only 'auto' is supported",
        "tool_choice must be",
    ]
    .iter()
    .any(|marker| body.contains(marker))
}

/// Whether the Messages hold a tool round: an assistant call or its result.
///
/// A strict endpoint refuses a tool Message or a `tool_calls` turn when the
/// request defines no tools, so a retry that keeps these Messages keeps the
/// tool table too and drops only the control it refused.
pub(crate) fn carries_tool_round(messages: &[ChatMessage]) -> bool {
    messages
        .iter()
        .any(|message| message.role == ChatRole::Tool || !message.tool_calls.is_empty())
}

/// A Model call failed.
/// Names a Provider protocol for a metric label.
fn protocol_label(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::ChatCompletions => "chat_completions",
        ProviderProtocol::OpenAiResponses => "openai_responses",
        ProviderProtocol::AnthropicMessages => "anthropic_messages",
    }
}

/// Names a Model failure without its display text, which can quote a
/// Provider body.
fn model_error_kind(error: &ModelError) -> &'static str {
    match error {
        ModelError::Unauthorized { .. } => "unauthorized",
        ModelError::RateLimited { .. } => "rate_limited",
        ModelError::ContextTooLarge => "context_too_large",
        ModelError::Server { .. } => "server",
        ModelError::Transport { .. } => "transport",
        ModelError::Empty { .. } => "empty",
        ModelError::StreamEnded { .. } => "stream_ended",
        ModelError::Truncated { .. } => "truncated",
        ModelError::Filtered { .. } => "filtered",
        ModelError::ProviderStream { .. } => "provider_stream",
        ModelError::Retried { .. } => "retried",
        ModelError::Protocol { .. } => "protocol",
        ModelError::Provider(_) => "provider",
        ModelError::Request { .. } => "request",
        ModelError::Thinking(_) => "thinking",
        ModelError::BudgetExceeded(_) => "budget_exceeded",
        ModelError::QuotaExceeded(_) => "quota_exceeded",
    }
}

/// How a Provider exchange failed before its reply could be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    /// The Provider host did not resolve.
    Dns,
    /// The connection was refused.
    ConnectionRefused,
    /// TLS setup failed.
    Tls,
    /// The exchange timed out.
    Timeout,
    /// The deployment's outbound policy refused the destination.
    Policy,
    /// The reply stream failed after the response started.
    Stream,
    /// Any other transport failure.
    Other,
}

impl std::fmt::Display for TransportKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Dns => "dns",
            Self::ConnectionRefused => "connection_refused",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Policy => "policy",
            Self::Stream => "stream",
            Self::Other => "other",
        })
    }
}

#[derive(Debug, Error)]
pub enum ModelError {
    /// The Provider's credential is not accepted.
    #[error("the Provider rejected the credential (HTTP {status}): {detail}")]
    Unauthorized {
        /// The HTTP status the Provider answered.
        status: u16,
        /// A short, cleaned message the Provider supplied.
        detail: String,
    },
    /// The Provider asked the Space to slow down.
    #[error("the Provider rate-limited the call (HTTP {status}): {detail}")]
    RateLimited {
        /// The delay the Provider named.
        retry_after: Option<Duration>,
        /// The HTTP status the Provider answered.
        status: u16,
        /// A short, cleaned message the Provider supplied.
        detail: String,
    },
    /// The request is larger than the Model's context.
    #[error("the request is larger than the Model's context")]
    ContextTooLarge,
    /// The Provider failed.
    #[error("the Provider failed (HTTP {status}): {detail}")]
    Server {
        /// The delay the Provider named.
        retry_after: Option<Duration>,
        /// The HTTP status the Provider answered.
        status: u16,
        /// A short, cleaned message the Provider supplied.
        detail: String,
    },
    /// The connection failed.
    #[error("the Provider could not be reached ({kind}): {detail}")]
    Transport {
        /// How the exchange failed.
        kind: TransportKind,
        /// The root cause `reqwest` reported.
        detail: String,
    },
    /// The reply was empty.
    #[error("the Model returned an empty reply")]
    Empty {
        /// The usage the Provider reported before returning an empty reply.
        usage: Usage,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
    },
    /// The provider stream ended before it said the reply was complete.
    #[error("the Provider closed the stream before the reply was complete")]
    StreamEnded {
        /// The usage it reported before it ended.
        usage: Usage,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
    },
    /// The provider cut the reply at its output limit.
    #[error("the Provider cut the reply at its output limit")]
    Truncated {
        /// The usage it reported.
        ///
        /// Boxed so the variant keeps `Result<_, ModelError>` under the
        /// `result_large_err` lint threshold.
        usage: Box<Usage>,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
        /// The plain text generated before the limit; incomplete tool-call
        /// arguments are never part of it.
        partial_text: Option<String>,
        /// The internal reasoning the reply produced before the limit, when
        /// the Provider reported it in plain text.
        ///
        /// It is consumed once by the Run's in-memory truncation retry, which
        /// shows the reasoning tail back to the Model so it need not start
        /// over. It is never written to the record, logged, or copied into a
        /// failure detail.
        partial_reasoning: Option<String>,
        /// Whether the truncated reply included a partial tool call.
        truncated_tool_call: bool,
        /// The tool whose call was cut off at the output limit, when the
        /// protocol already received its name.
        ///
        /// It is consumed once by the Run's in-memory truncation retry to
        /// tailor its hint, and is never written to the record, logged, or
        /// copied into a failure detail.
        truncated_tool_name: Option<String>,
    },
    /// The provider filtered the reply.
    #[error("the Provider filtered the reply")]
    Filtered {
        /// The usage it reported.
        usage: Usage,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
    },
    /// The Provider reported a failure inside the stream.
    #[error("the Provider reported an error: {message}")]
    ProviderStream {
        /// What the Provider said.
        message: String,
        /// The usage it reported before the failure.
        usage: Usage,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
        /// Whether the Provider's error looks transient.
        retryable: bool,
    },
    /// The call failed after earlier attempts reported usage.
    #[error("{source}")]
    Retried {
        /// The usage every attempt reported.
        usage: Usage,
        /// The failure that ended the call.
        source: Box<ModelError>,
    },
    /// The Provider's stream did not fit the protocol.
    #[error("the Provider's reply did not fit the protocol")]
    Protocol {
        /// Any usage the Provider reported before the protocol mismatch.
        usage: Usage,
        /// Exact call cost natively reported by the Provider, if any.
        reported_cost_micro_usd: Option<u64>,
    },
    /// The Provider reported an error in the stream.
    #[error("the Provider reported an error: {0}")]
    Provider(String),
    /// The request itself was rejected.
    #[error("the Provider rejected the request (HTTP {status}): {detail}")]
    Request {
        /// The HTTP status the Provider answered.
        status: u16,
        /// A short, cleaned message the Provider supplied.
        detail: String,
        /// The raw body, kept for protocol-specific retry decisions.
        body: String,
    },
    /// The Model's thinking mapping cannot serve the step, so nothing is sent.
    #[error("the Model cannot serve this thinking level: {0}")]
    Thinking(String),
    /// The Run budget ended before this Provider attempt.
    #[error("{0}")]
    BudgetExceeded(String),
    /// A Space Member quota, Deployment credit, or unpriced-Model gate refused this attempt.
    #[error("{0}")]
    QuotaExceeded(String),
}

impl ModelError {
    /// Returns the HTTP status the Provider answered, when it answered.
    #[must_use]
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::Unauthorized { status, .. }
            | Self::RateLimited { status, .. }
            | Self::Server { status, .. }
            | Self::Request { status, .. } => Some(*status),
            Self::Retried { source, .. } => source.http_status(),
            _ => None,
        }
    }

    /// Returns how a transport failure happened, for logs.
    #[must_use]
    pub fn transport_kind(&self) -> Option<&'static str> {
        match self {
            Self::Transport { kind, .. } => Some(match kind {
                TransportKind::Dns => "dns",
                TransportKind::ConnectionRefused => "connection_refused",
                TransportKind::Tls => "tls",
                TransportKind::Timeout => "timeout",
                TransportKind::Policy => "policy",
                TransportKind::Stream => "stream",
                TransportKind::Other => "other",
            }),
            Self::Retried { source, .. } => source.transport_kind(),
            _ => None,
        }
    }

    /// Returns whether retrying the step can help.
    #[must_use]
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::Server { .. }
                | Self::Transport {
                    kind: TransportKind::Dns
                        | TransportKind::ConnectionRefused
                        | TransportKind::Tls
                        | TransportKind::Timeout
                        | TransportKind::Stream
                        | TransportKind::Other,
                    ..
                }
                | Self::Empty { .. }
                | Self::StreamEnded { .. }
                | Self::ProviderStream {
                    retryable: true,
                    ..
                }
        )
    }

    /// Returns the delay the Provider asked for, when it named one.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after, .. } | Self::Server { retry_after, .. } => {
                *retry_after
            }
            Self::Retried { source, .. } => source.retry_after(),
            _ => None,
        }
    }

    /// Returns the usage the Provider reported for a failed call.
    #[must_use]
    pub fn usage(&self) -> Option<Usage> {
        match self {
            Self::Empty { usage, .. }
            | Self::StreamEnded { usage, .. }
            | Self::Filtered { usage, .. }
            | Self::ProviderStream { usage, .. }
            | Self::Protocol { usage, .. }
            | Self::Retried { usage, .. } => Some(*usage),
            Self::Truncated { usage, .. } => Some(**usage),
            _ => None,
        }
    }

    /// Returns any exact call cost natively reported by the Provider for a failed attempt.
    #[must_use]
    pub fn reported_cost_micro_usd(&self) -> Option<u64> {
        match self {
            Self::Empty {
                reported_cost_micro_usd,
                ..
            }
            | Self::StreamEnded {
                reported_cost_micro_usd,
                ..
            }
            | Self::Truncated {
                reported_cost_micro_usd,
                ..
            }
            | Self::Filtered {
                reported_cost_micro_usd,
                ..
            }
            | Self::ProviderStream {
                reported_cost_micro_usd,
                ..
            }
            | Self::Protocol {
                reported_cost_micro_usd,
                ..
            } => *reported_cost_micro_usd,
            Self::Retried { source, .. } => source.reported_cost_micro_usd(),
            _ => None,
        }
    }

    /// Returns whether the Provider said the request was larger than the
    /// Model's context.
    #[must_use]
    pub fn context_too_large(&self) -> bool {
        match self {
            Self::ContextTooLarge => true,
            Self::Retried { source, .. } => source.context_too_large(),
            _ => false,
        }
    }

    /// Returns whether a Run budget or quota gate stopped this call or one of its retries.
    #[must_use]
    pub fn is_budget_exceeded(&self) -> bool {
        match self {
            Self::BudgetExceeded(_) | Self::QuotaExceeded(_) => true,
            Self::Retried { source, .. } => source.is_budget_exceeded(),
            _ => false,
        }
    }

    /// Returns the command-surface code for this failure.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unauthorized { .. } => ErrorCode::Unauthorized,
            Self::RateLimited { .. } => ErrorCode::RateLimited,
            Self::QuotaExceeded(_) => ErrorCode::Quota,
            Self::Server { .. }
            | Self::Transport { .. }
            | Self::StreamEnded { .. }
            | Self::ProviderStream { .. } => ErrorCode::Unavailable,
            Self::Retried { source, .. } => source.code(),
            Self::ContextTooLarge
            | Self::Empty { .. }
            | Self::Protocol { .. }
            | Self::Truncated { .. }
            | Self::Filtered { .. }
            | Self::Provider(_)
            | Self::Request { .. }
            | Self::Thinking(_)
            | Self::BudgetExceeded(_) => ErrorCode::InvalidArgument,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{StatusCode, header::CONTENT_TYPE};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::{
        ChatImage, ChatMessage, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError,
        ProviderProtocol, ProviderScope, RetryPolicy, Thinking, ThinkingApi, ThinkingLevel,
        TransportKind, classify_transport, map_status, says_input_too_long, transport_causes,
        transport_error,
    };
    use neha::surface::ThinkingOption;

    pub(super) async fn provider(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{addr}/v1"), task)
    }

    #[test]
    fn a_tool_choice_refusal_is_read_from_the_protocol_fields_or_the_providers_wording() {
        use super::{carries_tool_round, refuses_parameter, rejects_tool_choice};

        let rejection = |status, body: serde_json::Value| ModelError::Request {
            status,
            detail: body.to_string(),
            body: body.to_string(),
        };
        // An OpenAI-compatible endpoint names the field with a protocol phrase.
        assert!(rejects_tool_choice(&rejection(
            400,
            json!({"error": {"param": "tool_choice", "message": "Unsupported parameter"}})
        )));
        // DashScope answers 422 with its own code beside the field.
        assert!(rejects_tool_choice(&rejection(
            422,
            json!({"error": {
                "code": "InvalidParameter",
                "message": "The parameter `tool_choice` specified in the request is not valid",
                "request_id": "req-1",
            }})
        )));
        // Zhipu only accepts `auto`.
        assert!(rejects_tool_choice(&rejection(
            400,
            json!({"error": {"code": "1214", "message": "tool_choice only 'auto' is supported"}})
        )));
        assert!(rejects_tool_choice(&rejection(
            422,
            json!({"message": "tool_choice must be one of: auto"})
        )));
        // Another parameter's refusal, or a body that never names the control,
        // keeps the request as it is.
        assert!(!rejects_tool_choice(&rejection(
            422,
            json!({"error": {"code": "InvalidParameter", "message": "`max_tokens` is not valid"}})
        )));
        assert!(!rejects_tool_choice(&rejection(
            400,
            json!({"error": {"code": "InvalidParameter", "message": "bad request"}})
        )));
        assert!(
            !rejects_tool_choice(&rejection(
                400,
                json!({"error": {"message": "the tool_choice value is fine"}})
            )),
            "a body that names the control without a refusal phrase keeps the request"
        );
        assert!(!rejects_tool_choice(&ModelError::ContextTooLarge));
        assert!(!rejects_tool_choice(&ModelError::Provider(
            "tool_choice must be auto".to_owned()
        )));

        assert!(refuses_parameter(400) && refuses_parameter(422));
        assert!(!refuses_parameter(404) && !refuses_parameter(500));

        let plain = vec![ChatMessage::new(ChatRole::User, "hello")];
        assert!(!carries_tool_round(&plain));
        assert!(!carries_tool_round(&[ChatMessage::new(
            ChatRole::Assistant,
            "text"
        )]));
        let called = ChatMessage::assistant_calls(
            Some("calling".to_owned()),
            vec![ChatToolCall {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: "{}".to_owned(),
            }],
        );
        assert!(carries_tool_round(&[plain[0].clone(), called]));
        assert!(carries_tool_round(&[
            plain[0].clone(),
            ChatMessage::tool_result("call-1", "ok")
        ]));
    }

    #[test]
    fn a_log_only_host_scrubs_a_key_it_carries_and_skips_a_plain_host() {
        use base64::Engine as _;

        let key = "sk-log-only-secret-key-123";
        assert!(!neha::redact::might_contain_secret(key, "api.example.com"));
        assert_eq!(
            super::log_safe_key(key, "api.example.com".to_owned()),
            "api.example.com",
            "a host that cannot carry the key is logged unchanged"
        );
        assert_eq!(
            super::log_safe_key(key, format!("{key}.example.com")),
            "[redacted].example.com",
            "a host naming the raw key is scrubbed"
        );
        let encoded = base64::engine::general_purpose::STANDARD.encode(key);
        assert_eq!(
            super::log_safe_key(key, format!("{encoded}.example.com")),
            "[redacted].example.com",
            "a host naming an encoded key is scrubbed"
        );
    }

    #[test]
    fn native_search_reservation_uses_the_requested_cap_and_disappears_when_tools_are_disabled() {
        use neha::model::NativeWebSearchSpec;

        let mut native = request("https://open.bigmodel.cn/api/paas/v4", "sk-test");
        native.vendor = Some("zhipuai");
        native.model = "glm-4.7";
        native.native_web_search = Some(NativeWebSearchSpec {
            enable_search: true,
            enable_fetch: true,
            max_uses: 3,
        });
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        assert_eq!(
            super::estimate_request(&client, &native).web_search_requests,
            3
        );
        native.disable_tools = true;
        assert_eq!(
            super::estimate_request(&client, &native).web_search_requests,
            0
        );
    }

    #[test]
    fn two_policies_in_one_process_keep_their_own_egress_rules() {
        let local = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let strict = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        })
        .unwrap();

        // Constructing the strict client must not change the one built before it.
        assert!(local.post("http://127.0.0.1:1/v1/chat").is_ok());
        assert!(matches!(
            strict.post("http://127.0.0.1:1/v1/chat"),
            Err(ModelError::Transport {
                kind: TransportKind::Policy,
                ..
            })
        ));
        assert!(local.post("https://api.example.com/v1/chat").is_ok());
        assert!(strict.post("https://api.example.com/v1/chat").is_ok());
        // Operator-configured Deployment Providers are exempt from the tenant restriction.
        assert!(
            strict
                .post_for_scope("http://127.0.0.1:1/v1/chat", ProviderScope::Deployment)
                .is_ok()
        );
        // The streamed speech pools follow the same egress rules as the
        // bounded ones; only their timeout differs.
        assert!(matches!(
            strict
                .post_stream_for_scope("http://127.0.0.1:1/v1/audio/speech", ProviderScope::Space),
            Err(ModelError::Transport {
                kind: TransportKind::Policy,
                ..
            })
        ));
        assert!(
            strict
                .post_stream_for_scope(
                    "https://api.example.com/v1/audio/speech",
                    ProviderScope::Space
                )
                .is_ok()
        );
        assert!(
            strict
                .post_stream_for_scope(
                    "http://127.0.0.1:1/v1/audio/speech",
                    ProviderScope::Deployment
                )
                .is_ok()
        );
    }

    #[tokio::test]
    async fn strict_policy_blocks_dns_to_private_without_retrying_or_leaking_ip() {
        let mut strict = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        })
        .unwrap();
        strict.policy = RetryPolicy {
            max_attempts: 5,
            base_delay: Duration::from_secs(60),
            max_delay: Duration::from_secs(60),
            jitter: false,
        };
        let started = std::time::Instant::now();
        let error = strict
            .chat(request("http://localhost:1/v1", "sk-test"))
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "policy refusal must not retry: elapsed {:?}",
            started.elapsed()
        );
        assert!(!error.retryable());
        assert_eq!(error.transport_kind(), Some("policy"));
        let text = error.to_string();
        assert!(
            text.contains("outbound policy"),
            "expected clear policy message, got: {text}"
        );
        assert!(
            !text.contains("127.0.0.1") && !text.contains("::1"),
            "tenant-facing message must not expose resolved private IPs: {text}"
        );
    }

    #[tokio::test]
    async fn deployment_provider_and_allowlisted_host_reach_loopback_under_strict_policy() {
        let server = crate::test_support::ScriptedModelServer::start(vec![
            crate::test_support::ScriptedReply::text_with_usage("ok", 1, 1),
        ])
        .await;

        let strict = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        })
        .unwrap();
        let mut deployment_req = request(server.base_url(), "sk-operator");
        deployment_req.provider_scope = ProviderScope::Deployment;
        let reply = strict.chat(deployment_req).await.unwrap();
        assert_eq!(reply.text, "ok");

        // Space-scoped request against the same loopback literal stays blocked,
        // unless allowlisted by CIDR.
        let space_err = strict
            .chat(request(server.base_url(), "sk-space"))
            .await
            .unwrap_err();
        assert_eq!(space_err.transport_kind(), Some("policy"));

        let allowlisted = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            outbound_allowlist: Arc::from(vec![
                neha_net::net::OutboundAllowEntry::parse("127.0.0.0/8").unwrap(),
            ]),
            ..Default::default()
        })
        .unwrap();
        let reply = allowlisted
            .chat(request(server.base_url(), "sk-space"))
            .await
            .unwrap();
        assert_eq!(reply.text, "ok");
    }

    #[tokio::test]
    async fn outbound_proxy_routes_tenant_requests_through_configured_proxy() {
        let proxied_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&proxied_hits);
        // Plain HTTP forward proxy receives the full absolute-form request URL.
        let proxy_app = Router::new().fallback(move || {
            let hits = Arc::clone(&hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                event_stream(sse(&[
                    json!({
                        "choices": [{"delta": {"content": "via-proxy"}, "finish_reason": "stop"}]
                    }),
                    json!({
                        "choices": [],
                        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
                    }),
                ]))
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(listener, proxy_app).await;
        });

        let direct_app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(sse(&[
                    json!({
                        "choices": [{"delta": {"content": "direct-deployment"}, "finish_reason": "stop"}]
                    }),
                    json!({
                        "choices": [],
                        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
                    }),
                ]))
            }),
        );
        let (direct_base, direct_task) = provider(direct_app).await;

        let client = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            outbound_proxy: Some(Arc::from(format!("http://{proxy_addr}"))),
            ..Default::default()
        })
        .unwrap();
        let reply = client
            .chat(request("http://10.255.255.1:9999/v1", "sk-space"))
            .await
            .unwrap();
        assert_eq!(reply.text, "via-proxy");
        assert_eq!(proxied_hits.load(Ordering::SeqCst), 1);

        // Operator Deployment Providers stay direct and bypass NEHA_OUTBOUND_PROXY.
        let mut deployment_req = request(&direct_base, "sk-operator");
        deployment_req.provider_scope = ProviderScope::Deployment;
        let direct_reply = client.chat(deployment_req).await.unwrap();
        assert_eq!(direct_reply.text, "direct-deployment");
        assert_eq!(proxied_hits.load(Ordering::SeqCst), 1);

        direct_task.abort();
        proxy_task.abort();
    }

    #[tokio::test]
    async fn official_aux_search_follows_the_deployment_egress_policy_without_redirects() {
        let proxy_app =
            Router::new().fallback(|| async { (StatusCode::FOUND, [("location", "/final")]) });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(listener, proxy_app).await;
        });

        let hosted = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            ..Default::default()
        })
        .unwrap();
        let local = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: true,
            outbound_proxy: Some(Arc::from(format!("http://{proxy_addr}"))),
            ..Default::default()
        })
        .unwrap();
        let allowlisted = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: false,
            outbound_proxy: Some(Arc::from(format!("http://{proxy_addr}"))),
            outbound_allowlist: Arc::from(vec![
                neha_net::net::OutboundAllowEntry::parse("10.0.0.0/8").unwrap(),
            ]),
            ..Default::default()
        })
        .unwrap();

        let endpoint = "https://api.deepseek.com/chat/completions";
        for (client, host) in [
            (&hosted, "198.18.0.1"),
            (&hosted, "127.0.0.1"),
            (&hosted, "169.254.169.254"),
            (&local, "127.0.0.1"),
            (&local, "169.254.169.254"),
        ] {
            assert!(
                matches!(
                    client
                        .post_aux_search(endpoint, ProviderScope::Space, Some(host))
                        .await,
                    Err(crate::web::WebError::Policy)
                ),
                "the deployment policy keeps refusing {host}"
            );
        }

        for (client, host) in [(&local, "198.18.0.1"), (&allowlisted, "10.255.255.1")] {
            let response = client
                .post_aux_search(
                    &format!("http://{host}/v1/chat/completions"),
                    ProviderScope::Space,
                    Some(host),
                )
                .await
                .unwrap()
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FOUND,
                "{host} reaches the policy pool and stops at the redirect"
            );
        }

        proxy_task.abort();
    }

    pub(super) fn request(base_url: &str, api_key: &'static str) -> ChatRequest<'static> {
        let base: &'static str = Box::leak(base_url.to_owned().into_boxed_str());

        ChatRequest {
            base_url: base,
            api_key,
            model: "test-model",
            provider: "test-provider",
            vendor: None,
            provider_scope: ProviderScope::Space,
            tools: Vec::new(),
            messages: vec![
                ChatMessage::new(ChatRole::System, "be brief"),
                ChatMessage::new(ChatRole::User, "hello"),
            ],
            max_output: Some(128),
            protocol: ProviderProtocol::ChatCompletions,
            thinking: None,
            thinking_map: None,
            explicit_reasoning_effort: None,
            continuation: None,
            allow_empty: false,
            cache_key: None,
            disable_tools: false,
            native_web_search: None,
            static_system_bytes: None,
            on_text_delta: None,
            on_text_restart: None,
            on_rate_limit: None,
            on_first_stream_delta: None,
        }
    }

    /// A mapping a test binds to a request, kept for the request's lifetime.
    pub(super) fn mapping(levels: &[(ThinkingLevel, Option<ThinkingApi>)]) -> &'static Thinking {
        let thinking = Thinking {
            levels: levels
                .iter()
                .map(|(level, api)| ThinkingOption {
                    level: *level,
                    api: api.clone(),
                })
                .collect(),
        };
        Box::leak(Box::new(thinking))
    }

    type Recorded = Arc<std::sync::Mutex<Vec<serde_json::Value>>>;

    pub(super) fn recorder() -> Recorded {
        Arc::new(std::sync::Mutex::new(Vec::new()))
    }

    pub(super) fn record(recorded: &Recorded, body: &[u8]) {
        recorded
            .lock()
            .unwrap()
            .push(serde_json::from_slice(body).unwrap());
    }

    pub(super) fn bodies(recorded: &Recorded) -> Vec<serde_json::Value> {
        recorded.lock().unwrap().clone()
    }

    pub(super) fn sse(events: &[serde_json::Value]) -> String {
        crate::test_support::sse_data(events)
    }

    pub(super) fn wire(protocol: ProviderProtocol) -> String {
        serde_json::to_value(protocol)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub(super) fn event_stream(body: impl Into<String>) -> Response {
        crate::test_support::event_stream(body)
    }

    // ModelClient owns retry and status mapping. These cases use the Chat
    // Completions route as a deterministic Provider; protocol-shaped behavior
    // is tested in openai_chat.
    #[tokio::test]
    async fn a_stream_that_ends_early_is_retried_and_never_released() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                        ))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await;

        assert!(matches!(error, Err(ModelError::StreamEnded { .. })));
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
        task.abort();
    }

    #[tokio::test]
    async fn a_guard_that_refuses_the_next_attempt_stops_retrying() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::INTERNAL_SERVER_ERROR, "provider unavailable").into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        // The Pod begins draining while the first attempt is in flight: the
        // guard refuses the retry, so the Provider is asked exactly once and
        // the Run stops at this attempt instead of sleeping toward a refusal.
        let seen = Arc::clone(&attempts);
        let guard = move || {
            if seen.load(Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err("the Pod is draining".to_owned())
            }
        };

        let error = client
            .chat_with_guard(request(&base, "sk-test"), &guard)
            .await;

        assert!(
            error.is_err_and(|error| error.is_budget_exceeded()),
            "the refusal is the call's outcome"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn a_guard_that_refuses_during_the_stream_aborts_the_attempt() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let arrived = Arc::new(tokio::sync::Notify::new());
        let seen = Arc::clone(&arrived);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.notify_one();
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::pending::<
                            Result<axum::body::Bytes, std::io::Error>,
                        >()))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let refused = Arc::new(AtomicBool::new(false));
        let guard_refused = Arc::clone(&refused);
        let guard = move || {
            if guard_refused.load(Ordering::SeqCst) {
                Err("the Run was stopped".to_owned())
            } else {
                Ok(())
            }
        };

        let mut chat = Box::pin(client.chat_with_guard(request(&base, "sk-test"), &guard));
        tokio::select! {
            _ = chat.as_mut() => panic!("the stream stays open until the guard refuses"),
            _ = arrived.notified() => {}
        }
        refused.store(true, Ordering::SeqCst);

        let error = tokio::time::timeout(Duration::from_secs(2), chat)
            .await
            .expect("a stop aborts the in-flight stream promptly")
            .expect_err("the refused guard ends the call");
        assert!(
            error.is_budget_exceeded(),
            "the stop is the call's outcome: {error}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_budget_guard_does_not_cut_an_in_flight_attempt_short() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let arrived = Arc::new(tokio::sync::Notify::new());
        let seen = Arc::clone(&arrived);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.notify_one();
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    event_stream(sse(&[
                        json!({
                            "choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]
                        }),
                        json!({"choices": [], "usage": {"prompt_tokens": 1, "completion_tokens": 1}}),
                    ]))
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let over_budget = Arc::new(AtomicBool::new(false));
        let guard_flag = Arc::clone(&over_budget);
        let guard = move || {
            if guard_flag.load(Ordering::SeqCst) {
                Err("I stopped this run at its next safe point because it reached its wall-clock limit: 24h elapsed (limit: 24h).".to_owned())
            } else {
                Ok(())
            }
        };
        let abort = || Ok(());
        let mut chat = Box::pin(client.chat_with_controls_and_abort(
            request(&base, "sk-test"),
            Some(&guard),
            Some(&abort),
            None,
        ));
        tokio::select! {
            _ = chat.as_mut() => panic!("the attempt ends only after the Provider answers"),
            _ = arrived.notified() => {}
        }
        over_budget.store(true, Ordering::SeqCst);
        let reply = tokio::time::timeout(Duration::from_secs(2), chat)
            .await
            .expect("an in-flight request outlives the budget check")
            .expect("the Provider answer is accepted");
        assert_eq!(reply.text, "ok");
        task.abort();
    }

    #[tokio::test]
    async fn an_abort_guard_stops_the_stream_while_the_budget_allows_it() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let arrived = Arc::new(tokio::sync::Notify::new());
        let seen = Arc::clone(&arrived);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.notify_one();
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::pending::<
                            Result<axum::body::Bytes, std::io::Error>,
                        >()))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let refused = Arc::new(AtomicBool::new(false));
        let abort_flag = Arc::clone(&refused);
        let guard = || Ok(());
        let abort = move || {
            if abort_flag.load(Ordering::SeqCst) {
                Err("the Run was stopped".to_owned())
            } else {
                Ok(())
            }
        };
        let mut chat = Box::pin(client.chat_with_controls_and_abort(
            request(&base, "sk-test"),
            Some(&guard),
            Some(&abort),
            None,
        ));
        tokio::select! {
            _ = chat.as_mut() => panic!("the stream stays open until the abort guard refuses"),
            _ = arrived.notified() => {}
        }
        refused.store(true, Ordering::SeqCst);
        let error = tokio::time::timeout(Duration::from_secs(2), chat)
            .await
            .expect("an in-flight stop aborts promptly")
            .expect_err("the abort guard ends the call");
        assert!(error.is_budget_exceeded());
        task.abort();
    }

    #[tokio::test]
    async fn a_watched_abort_ends_a_pending_stream_without_a_poll_tick() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let arrived = Arc::new(tokio::sync::Notify::new());
        let seen = Arc::clone(&arrived);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.notify_one();
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::pending::<
                            Result<axum::body::Bytes, std::io::Error>,
                        >()))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let refused = Arc::new(AtomicBool::new(false));
        let refused_in_guard = Arc::clone(&refused);
        let abort = move || {
            if refused_in_guard.load(Ordering::SeqCst) {
                Err("the Run was stopped".to_owned())
            } else {
                Ok(())
            }
        };
        let guard = || Ok(());
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let mut chat = Box::pin(client.chat_with_controls_and_abort_watch(
            request(&base, "sk-test"),
            Some(&guard),
            Some(&abort),
            Some(receiver),
            None,
        ));
        tokio::select! {
            _ = chat.as_mut() => panic!("the stream stays open until the signal changes"),
            _ = arrived.notified() => {}
        }
        // Pause only after the loopback TCP stream is open so reqwest's own
        // connect/read timers cannot auto-advance during socket I/O. With the
        // clock paused, a poll-based abort has to advance a full GUARD_POLL
        // tick before it can notice; the watch must wake the attempt without
        // advancing the clock at all.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        refused.store(true, Ordering::SeqCst);
        sender.send_replace(true);
        let error = chat.await.expect_err("the cancellation ends the call");
        assert!(
            error.is_budget_exceeded(),
            "the stop is the call's outcome: {error}"
        );
        assert!(
            started.elapsed() < super::GUARD_POLL,
            "the watched abort waits for no poll tick: {:?}",
            started.elapsed()
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_watched_stop_ends_a_retry_wait_without_a_poll_tick() {
        use std::sync::Arc;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let sender = Arc::new(sender);
        let sender_in_handler = Arc::clone(&sender);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                let sender = Arc::clone(&sender_in_handler);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    sender.send_replace(true);
                    Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header(reqwest::header::RETRY_AFTER, "30")
                        .body(Body::from("slow down"))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let mut client = ModelClient::fast_retry().unwrap();
        client.policy.max_delay = Duration::from_secs(30);
        client.policy.base_delay = Duration::from_secs(30);
        // The first three checks are the attempt boundary, the pre-attempt
        // check, and the post-attempt refusal check; the fourth is the first
        // wait iteration. Pause the clock on the post-attempt check (after the
        // HTTP 429 loopback I/O has finished) so reqwest timers cannot
        // auto-advance during the request, then verify the watched stop wakes
        // the retry wait without advancing the paused clock.
        let guard_calls = Arc::new(AtomicUsize::new(0));
        let calls_in_guard = Arc::clone(&guard_calls);
        let wait_started = Arc::new(Mutex::new(None));
        let wait_started_in_guard = Arc::clone(&wait_started);
        let guard = move || {
            let call = calls_in_guard.fetch_add(1, Ordering::SeqCst);
            if call == 2 {
                tokio::time::pause();
                *wait_started_in_guard.lock().unwrap() = Some(tokio::time::Instant::now());
            }
            if call < 3 {
                Ok(())
            } else {
                Err("the Run was stopped".to_owned())
            }
        };
        let abort = || Ok(());
        let error = client
            .chat_with_controls_and_abort_watch(
                request(&base, "sk-test"),
                Some(&guard),
                Some(&abort),
                Some(receiver.clone()),
                None,
            )
            .await
            .expect_err("the stop ends the retry wait");
        let started = wait_started
            .lock()
            .unwrap()
            .expect("the retry wait started after the post-attempt guard");
        assert!(
            error.is_budget_exceeded(),
            "the stop is the call's outcome: {error}"
        );
        assert!(
            started.elapsed() < super::GUARD_POLL,
            "the watched stop waits for no poll tick: {:?}",
            started.elapsed()
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(guard_calls.load(Ordering::SeqCst), 4);
        task.abort();
    }

    #[tokio::test]
    async fn a_guard_that_refuses_during_a_retry_wait_returns_promptly() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let refused = Arc::new(AtomicBool::new(false));
        let refused_in_handler = Arc::clone(&refused);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                let refused = Arc::clone(&refused_in_handler);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    refused.store(true, Ordering::SeqCst);
                    Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header(reqwest::header::RETRY_AFTER, "30")
                        .body(Body::from("slow down"))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let mut client = ModelClient::fast_retry().unwrap();
        // Long enough to observe a real wait: the guard must end it instead of
        // sleeping out the Retry-After while the stopped Run holds its lane.
        client.policy.max_delay = Duration::from_secs(30);
        client.policy.base_delay = Duration::from_secs(30);
        let guard_refused = Arc::clone(&refused);
        let guard = move || {
            if guard_refused.load(Ordering::SeqCst) {
                Err("the Run was stopped".to_owned())
            } else {
                Ok(())
            }
        };

        let error = tokio::time::timeout(
            Duration::from_secs(2),
            client.chat_with_guard(request(&base, "sk-test"), &guard),
        )
        .await
        .expect("a stop ends the retry wait promptly")
        .expect_err("the refused guard ends the call");
        assert!(
            error.is_budget_exceeded(),
            "the stop is the call's outcome: {error}"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn a_guard_that_refuses_during_the_billing_reservation_starts_no_provider_attempt() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use neha::billing::{BoxMeterFuture, CallEstimate, ReservationGuard, UsageMeter};

        /// A meter whose quota reservation is where the Pod starts draining.
        struct DrainingDuringBilling {
            draining: Arc<AtomicBool>,
        }

        impl UsageMeter for DrainingDuringBilling {
            fn scope(&self) -> neha::usage::ProviderScope {
                neha::usage::ProviderScope::Space
            }

            fn begin_attempt(
                &self,
                _estimate: CallEstimate,
            ) -> BoxMeterFuture<'_, Result<Option<ReservationGuard>, String>> {
                self.draining.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(None) })
            }

            fn record_attempt(
                &self,
                _attempt: u32,
                _usage: neha::usage::Usage,
                _reported_cost_micro_usd: Option<u64>,
            ) -> BoxMeterFuture<'_, ()> {
                Box::pin(async {})
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    event_stream(sse(&[json!({"choices":[{"delta":{"content":"unused"}}]})]))
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let draining = Arc::new(AtomicBool::new(false));
        let meter = DrainingDuringBilling {
            draining: Arc::clone(&draining),
        };
        let guard_draining = Arc::clone(&draining);
        let guard = move || {
            if guard_draining.load(Ordering::SeqCst) {
                Err("the Pod is draining".to_owned())
            } else {
                Ok(())
            }
        };

        let error = client
            .chat_with_controls(request(&base, "sk-test"), Some(&guard), Some(&meter))
            .await;

        assert!(
            error.is_err_and(|error| error.is_budget_exceeded()),
            "the refusal is the call's outcome"
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            0,
            "a drain that begins during billing starts no Provider request"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_retry_keeps_the_usage_of_every_attempt() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    let body = if attempt == 0 {
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12}}\n\n",
                        )
                    } else {
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"complete\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":2}}\n\n",
                            "data: [DONE]\n\n",
                        )
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(reply.text, "complete");
        assert_eq!(reply.usage.uncached_input, 48);
        assert_eq!(reply.usage.output, 14);
        task.abort();
    }

    #[tokio::test]
    async fn a_sink_hears_each_text_increment_and_a_restart_before_the_retry() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    // The first attempt cuts off after text it already
                    // streamed; the retry streams the whole reply again.
                    let body = if attempt == 0 {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n\
                         data: {\"choices\":[{\"delta\":{\"content\":\"tial\"}}]}\n\n"
                    } else {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"com\"}}]}\n\n\
                         data: {\"choices\":[{\"delta\":{\"content\":\"plete\"}}]}\n\n\
                         data: [DONE]\n\n"
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let deltas = Arc::clone(&heard);
        let restarts = Arc::clone(&heard);
        let mut request = request(&base, "sk-test");
        request.on_text_delta = Some(Arc::new(move |delta| {
            deltas.lock().unwrap().push(format!("delta {delta}"));
        }));
        request.on_text_restart = Some(Arc::new(move || {
            restarts.lock().unwrap().push("restart".to_owned());
        }));

        let reply = client.chat(request).await.unwrap();

        assert_eq!(reply.text, "complete");
        assert_eq!(
            *heard.lock().unwrap(),
            [
                "delta par",
                "delta tial",
                "restart",
                "delta com",
                "delta plete"
            ],
            "the failed attempt's text is withdrawn before the retry streams"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_sink_that_panics_never_reaches_the_provider_stream() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(sse(&[
                    json!({"choices": [{"delta": {"content": "Hel"}}]}),
                    json!({"choices": [{"delta": {"content": "lo"}, "finish_reason": "stop"}]}),
                ]))
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let mut request = request(&base, "sk-test");
        request.on_text_delta = Some(Arc::new(|_| panic!("a sink with a bug")));

        let reply = client.chat(request).await.unwrap();

        assert_eq!(reply.text, "Hello", "the reply is what the Provider sent");
        task.abort();
    }

    #[tokio::test]
    async fn maps_an_unauthorized_reply() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async { (StatusCode::UNAUTHORIZED, "no") }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

        assert!(matches!(error, ModelError::Unauthorized { .. }));
        assert_eq!(error.code(), neha::error::ErrorCode::Unauthorized);
        task.abort();
    }

    #[tokio::test]
    async fn a_transient_failure_is_retried_once() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"retried\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "later").into_response();
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "retried");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn an_empty_reply_is_retried() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    let body = if attempt == 0 {
                        "data: [DONE]\n\n"
                    } else {
                        sse
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "second");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_five_hundred_with_retry_after_is_retried_immediately() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            "later",
                        )
                            .into_response();
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "recovered");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_rate_limit_stops_after_five_attempts() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

        assert!(matches!(
            error,
            ModelError::RateLimited {
                retry_after: Some(_),
                ..
            }
        ));
        assert_eq!(error.code(), neha::error::ErrorCode::RateLimited);
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
        task.abort();
    }

    #[tokio::test]
    async fn a_rate_limit_reports_every_429_attempt_before_retrying() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let reported = Arc::new(AtomicUsize::new(0));
        let reported_for_hook = Arc::clone(&reported);
        let mut request = request(&base, "sk-test");
        request.on_rate_limit = Some(Arc::new(move || {
            reported_for_hook.fetch_add(1, Ordering::SeqCst);
        }));

        let error = client.chat(request).await.unwrap_err();

        assert!(matches!(error, ModelError::RateLimited { .. }));
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
        assert_eq!(
            reported.load(Ordering::SeqCst),
            5,
            "the hook hears each 429 attempt, including the retried ones"
        );
        task.abort();
    }

    #[test]
    fn only_an_input_too_long_error_compacts() {
        let too_large = |body: &str| {
            matches!(
                map_status(
                    reqwest::StatusCode::BAD_REQUEST,
                    None,
                    body,
                    ProviderProtocol::ChatCompletions,
                    "https://api.example.com/v1"
                ),
                ModelError::ContextTooLarge
            )
        };
        // An explicit too-long status or code is the context limit.
        assert!(matches!(
            map_status(
                reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                None,
                "",
                ProviderProtocol::ChatCompletions,
                "https://api.example.com/v1"
            ),
            ModelError::ContextTooLarge
        ));
        assert!(too_large(r#"{"error":{"code":"context_length_exceeded"}}"#));
        assert!(too_large(
            r#"{"error":{"message":"the prompt is too long"}}"#
        ));
        assert!(too_large(
            r#"{"error":{"message":"input is too long for this model"}}"#
        ));
        assert!(too_large(
            r#"{"error":{"message":"maximum context length is 128000 tokens"}}"#
        ));
        // A rejected parameter that merely mentions the context is a request
        // error: it must not compact the conversation.
        assert!(!too_large(
            r#"{"error":{"message":"unsupported context parameter"}}"#
        ));
        assert!(matches!(
            map_status(
                reqwest::StatusCode::BAD_REQUEST,
                None,
                r#"{"error":{"message":"unsupported context parameter"}}"#,
                ProviderProtocol::ChatCompletions,
                "https://api.example.com/v1"
            ),
            ModelError::Request { .. }
        ));
        assert!(!says_input_too_long(
            &json!({"error": {"message": "the request is fine"}})
        ));
        // Unrelated data that mentions the phrase is not an error field.
        assert!(!says_input_too_long(&json!({
            "error": {"code": "invalid_api_key", "message": "invalid API key"},
            "metadata": {"test_case": "context_length_exceeded"},
        })));
        assert!(says_input_too_long(&json!({
            "error": {"code": "context_length_exceeded"},
        })));
    }

    #[test]
    fn a_failed_status_carries_a_cleaned_short_detail() {
        let map = |status, body, base_url| {
            map_status(
                status,
                None,
                body,
                ProviderProtocol::ChatCompletions,
                base_url,
            )
        };

        // An empty body names the status instead of leaving a dangling colon.
        match map(
            reqwest::StatusCode::NOT_FOUND,
            "",
            "https://api.example.com/v1",
        ) {
            ModelError::Request { status, detail, .. } => {
                assert_eq!(status, 404);
                assert_eq!(detail, "HTTP 404 Not Found");
            }
            error => panic!("expected a request error, got {error:?}"),
        }

        // A JSON protocol error reads the message the Provider wrote.
        match map(
            reqwest::StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"Incorrect API key provided"}}"#,
            "https://api.example.com/v1",
        ) {
            ModelError::Unauthorized { status, detail } => {
                assert_eq!(status, 401);
                assert_eq!(detail, "Incorrect API key provided");
            }
            error => panic!("expected an unauthorized error, got {error:?}"),
        }

        // An HTML proxy page folds to its visible text, not raw markup.
        match map(
            reqwest::StatusCode::BAD_GATEWAY,
            "<html><head><title>502</title><style>body { color: red }</style></head><body><h1>502 Bad Gateway</h1><p>nginx</p><script>hidden()</script></body></html>",
            "https://api.example.com/v1",
        ) {
            ModelError::Server { status, detail, .. } => {
                assert_eq!(status, 502);
                assert!(detail.contains("502 Bad Gateway"), "{detail}");
                assert!(detail.contains("nginx"), "{detail}");
                assert!(!detail.contains("<"), "{detail}");
                assert!(!detail.contains("hidden"), "{detail}");
                assert!(
                    !detail.contains("color"),
                    "a style block is not visible text: {detail}"
                );
            }
            error => panic!("expected a server error, got {error:?}"),
        }

        // An OpenAI 404 on a base without `/v1` names the address to try.
        match map(
            reqwest::StatusCode::NOT_FOUND,
            "",
            "https://api.example.com",
        ) {
            ModelError::Request { detail, .. } => assert!(
                detail.contains("did you mean https://api.example.com/v1?"),
                "{detail}"
            ),
            error => panic!("expected a request error, got {error:?}"),
        }
        // A base that already ends in `/v1` gets no misleading hint.
        match map(
            reqwest::StatusCode::NOT_FOUND,
            "",
            "https://api.example.com/v1",
        ) {
            ModelError::Request { detail, .. } => assert_eq!(detail, "HTTP 404 Not Found"),
            error => panic!("expected a request error, got {error:?}"),
        }
        // A non-OpenAI protocol keeps its own error message unhinted.
        let anthropic = map_status(
            reqwest::StatusCode::NOT_FOUND,
            None,
            "not found",
            ProviderProtocol::AnthropicMessages,
            "https://api.example.com",
        );
        assert!(matches!(
            anthropic,
            ModelError::Request { ref detail, .. } if detail == "not found"
        ));
    }

    /// One layer of a synthetic error chain.
    #[derive(Debug)]
    struct FakeCause {
        message: &'static str,
        source: Option<Box<FakeCause>>,
    }

    impl std::fmt::Display for FakeCause {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(self.message)
        }
    }

    impl std::error::Error for FakeCause {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.source
                .as_deref()
                .map(|source| source as &(dyn std::error::Error + 'static))
        }
    }

    /// Builds an error chain whose first message is the outermost one.
    fn fake_chain(messages: &[&'static str]) -> FakeCause {
        let mut current: Option<Box<FakeCause>> = None;
        for message in messages.iter().rev() {
            current = Some(Box::new(FakeCause {
                message,
                source: current,
            }));
        }
        *current.expect("a chain names at least one cause")
    }

    /// The kind one synthetic chain classifies as.
    fn fake_kind(messages: &[&'static str]) -> TransportKind {
        let error = fake_chain(messages);
        classify_transport(false, &transport_causes(&error))
    }

    #[test]
    fn a_transport_failure_is_classified_from_its_inner_causes() {
        // The outer message names a URL with `ssl` in it; only the inner
        // cause decides the kind.
        let refused = fake_chain(&[
            "error sending request for url (http://ssl.example.com/v1/chat)",
            "client error (Connect)",
            "tcp connect error: Connection refused (os error 111)",
        ]);
        let causes = transport_causes(&refused);
        assert_eq!(
            classify_transport(false, &causes),
            TransportKind::ConnectionRefused
        );
        assert!(
            causes
                .iter()
                .all(|cause| !cause.contains("ssl.example.com")),
            "the request URL never reaches the detail: {causes:?}"
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://api.example.com/v1/chat)",
                "client error (Connect)",
                "No connection could be made because the target machine actively refused it. (os error 10061)",
            ]),
            TransportKind::ConnectionRefused,
            "Windows names the same refusal with different words"
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://api.example.com/v1/chat)",
                "client error (Connect)",
                "dns error: failed to lookup address information: Name or service not known",
            ]),
            TransportKind::Dns
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://api.example.com/v1/chat)",
                "client error (Connect)",
                "invalid peer certificate: UnknownIssuer",
            ]),
            TransportKind::Tls
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://api.example.com)",
                "operation timed out"
            ]),
            TransportKind::Timeout
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://api.example.com/v1/chat)",
                "dns error: the outbound endpoint has no public address",
            ]),
            TransportKind::Policy
        );
        assert_eq!(
            fake_kind(&[
                "error sending request for url (https://ssl.example.com/v1/chat)",
                "connection closed before message completed",
            ]),
            TransportKind::Other,
            "an ssl-looking URL does not make an unrelated failure a TLS failure"
        );
        assert_eq!(classify_transport(true, &[]), TransportKind::Timeout);
    }

    #[tokio::test]
    async fn a_refused_connection_keeps_its_real_cause_without_the_url() {
        let reserved = tokio::net::TcpSocket::new_v4().unwrap();
        reserved
            .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap();
        let address = reserved.local_addr().unwrap();

        let client = ModelClient::new(neha_net::net::SecurityPolicy {
            allow_private_endpoints: true,
            ..Default::default()
        })
        .unwrap();
        assert!(
            client.pools.bounded.tenant.get().is_none(),
            "ModelClient::new must not initialize its TLS pool until first use"
        );
        let error = client
            .http_for_test()
            .get(format!("http://{address}/ssl/v1/chat"))
            .send()
            .await
            .expect_err("no listener accepts connections on the reserved port");
        let ModelError::Transport { kind, detail } = transport_error(&error) else {
            panic!("expected a transport error");
        };

        assert_eq!(kind, TransportKind::ConnectionRefused);
        let lower = detail.to_ascii_lowercase();
        assert!(
            lower.contains("connection refused") || lower.contains("actively refused"),
            "{detail}"
        );
        assert!(!detail.contains(&address.to_string()), "{detail}");
        drop(reserved);
    }

    #[test]
    fn model_client_validates_outbound_proxy_eagerly_without_building_tls_pool() {
        let valid = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        assert!(valid.pools.bounded.tenant.get().is_none());
        assert!(valid.pools.bounded.deployment.get().is_none());
        assert!(valid.pools.unbounded.tenant.get().is_none());
        assert!(valid.pools.unbounded.deployment.get().is_none());

        let invalid = ModelClient::new(neha_net::net::SecurityPolicy {
            outbound_proxy: Some(Arc::from("http://[::1")),
            ..Default::default()
        });
        assert!(matches!(
            invalid,
            Err(ModelError::Transport {
                kind: TransportKind::Other,
                ..
            })
        ));
    }

    #[test]
    fn only_bounded_pools_carry_the_attempt_timeout() {
        // A chat step is cut off at the attempt timeout; a speech synthesis
        // stream outlives it, because its length follows the audio. reqwest
        // exposes no getter for either rule, so the test reads them back from
        // the Debug output instead of waiting out a real two-minute stream.
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let bounded = format!("{:?}", client.pools.bounded.builder());
        let unbounded = format!("{:?}", client.pools.unbounded.builder());
        assert!(
            bounded.contains(&format!(", timeout: {:?}", crate::MODEL_ATTEMPT_TIMEOUT)),
            "{bounded}"
        );
        assert!(
            !unbounded.contains(", timeout:"),
            "a streamed reply must not be bounded by the attempt timeout: {unbounded}"
        );
        assert!(bounded.contains("connect_timeout: 10s"), "{bounded}");
        assert!(unbounded.contains("connect_timeout: 10s"), "{unbounded}");
        assert!(
            client.pools.bounded.tenant.get().is_none()
                && client.pools.unbounded.tenant.get().is_none(),
            "inspecting the builder rule must not build a pool"
        );
        // A stalled read, not the clock, ends a streamed reply: both families
        // report the per-read timeout on their built pools.
        let bounded_pool = client
            .pools
            .bounded
            .tenant(client.pools.unrestricted, &client.pools.security)
            .unwrap();
        let unbounded_pool = client
            .pools
            .unbounded
            .tenant(client.pools.unrestricted, &client.pools.security)
            .unwrap();
        for pool in [bounded_pool, unbounded_pool] {
            let described = format!("{pool:?}");
            assert!(described.contains("read_timeout: 60s"), "{described}");
        }
    }

    /// One SSE reply for a scripted Provider.
    pub(super) fn sse_reply(app: Router, protocol: ProviderProtocol, body: String) -> Router {
        let route = match protocol {
            ProviderProtocol::ChatCompletions => "/v1/chat/completions",
            ProviderProtocol::OpenAiResponses => "/v1/responses",
            ProviderProtocol::AnthropicMessages => "/v1/messages",
        };
        let body = Arc::new(body);
        app.route(
            route,
            post(move || {
                let body = Arc::clone(&body);
                async move { event_stream((*body).clone()) }
            }),
        )
    }

    #[tokio::test]
    async fn a_level_or_value_the_model_cannot_serve_fails_before_the_call() {
        use axum::body::Bytes;

        let client = ModelClient::fast_retry().unwrap();

        // The mapping does not offer the level. These are local refusals: the
        // Space never sends a request, and the failure does not blame the
        // Provider for it.
        let mut missing = request("http://127.0.0.1:1/v1", "sk-test");
        missing.thinking = Some(ThinkingLevel::High);
        missing.thinking_map = Some(mapping(&[(
            ThinkingLevel::Low,
            Some(ThinkingApi::Text("low".to_owned())),
        )]));
        let error = client.chat(missing).await.unwrap_err();
        assert!(matches!(error, ModelError::Thinking(_)));
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            !error.to_string().contains("Provider rejected"),
            "a local refusal does not say the Provider rejected it: {error}"
        );

        // The value is a budget, which Chat Completions cannot send.
        let mut tokens = request("http://127.0.0.1:1/v1", "sk-test");
        tokens.thinking = Some(ThinkingLevel::High);
        tokens.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Tokens(2048)),
        )]));
        assert!(matches!(
            client.chat(tokens).await.unwrap_err(),
            ModelError::Thinking(_)
        ));

        // The value is text, which Anthropic Messages cannot send.
        let mut text = request("http://127.0.0.1:1/v1", "sk-test");
        text.protocol = ProviderProtocol::AnthropicMessages;
        text.thinking = Some(ThinkingLevel::High);
        text.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Text("high".to_owned())),
        )]));
        assert!(matches!(
            client.chat(text).await.unwrap_err(),
            ModelError::Thinking(_)
        ));

        // `off` is a level too: a mapping that does not offer it refuses the
        // step before any Provider call.
        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                async move {
                    record(&seen, &body);
                    event_stream(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                        "data: [DONE]\n\n",
                    ))
                }
            }),
        );
        let (base, task) = provider(app).await;
        let mut off = request(&base, "sk-test");
        off.thinking = Some(ThinkingLevel::Off);
        off.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Text("high".to_owned())),
        )]));
        let error = client.chat(off).await.unwrap_err();
        assert!(matches!(error, ModelError::Thinking(_)));
        assert!(
            error.to_string().contains("Off"),
            "the refusal names the level: {error}"
        );
        assert!(
            bodies(&recorded).is_empty(),
            "no Provider request is made for a refused level"
        );
        task.abort();
    }

    /// The picture one tool result carries in the golden request tests.
    pub(super) fn tool_image() -> ChatImage {
        ChatImage {
            media_type: "image/jpeg".to_owned(),
            bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        }
    }

    /// Two pictures with distinct media types and bytes for multi-image tests.
    pub(super) fn two_images() -> Vec<ChatImage> {
        vec![
            tool_image(),
            ChatImage {
                media_type: "image/png".to_owned(),
                bytes: vec![0x89, 0x50, 0x4e, 0x47].into(),
            },
        ]
    }

    /// The tool result every golden request sends: its text and one picture.
    pub(super) fn screenshot_result(image: ChatImage) -> ChatMessage {
        ChatMessage::tool_result_with_image("call_1", "screenshot 1280x800 (4 bytes)", image)
    }

    /// The assistant turn the golden requests answer with their tool call.
    pub(super) fn screenshot_call() -> ChatMessage {
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call_1".to_owned(),
                name: "screenshot".to_owned(),
                arguments: "{}".to_owned(),
            }],
        )
    }
}
