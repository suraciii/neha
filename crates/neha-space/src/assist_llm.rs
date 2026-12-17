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
//!   `thinking: Off`, caps output at [`ASSIST_MAX_OUTPUT`] tokens (256), and is
//!   cut off after [`ASSIST_TIMEOUT`] (4 seconds).
//! - **Silent degradation.** An absent Model, resolution failure, Provider
//!   error, timeout, or empty reply returns `None`; failures are never cached
//!   and never surface as errors, so callers fall back to their deterministic
//!   output.
//! - **No ledger entry.** Calls pass no usage meter and no Run budget guard:
//!   this base exists for auxiliary helpers, not billed Bot Runs, so it writes
//!   neither usage nor credit records.
//! - **Privacy.** This module never reads the Vault, Chat bodies, or Files. It
//!   only receives the caller's static `system` prefix and already-redacted
//!   `input`, trims the reply, and logs no content.
//! - **Cache.** Replies are cached for 10 minutes per `(account, kind,
//!   sha256(kind + '\0' + system + '\0' + input))` in at most 256 entries. The
//!   fingerprint covers only the kind, system, and input — never a precise
//!   clock time — so callers keep fine-grained timestamps out of the
//!   fingerprinted input (a coarse bucket such as a day is fine) or they
//!   always miss.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::surface::ThinkingLevel;
use sha2::{Digest as _, Sha256};

use crate::commands::bot_ports::ReviewSource;
use crate::model::{ChatMessage, ChatRequest, ChatRole, ModelClient};

/// The wall-clock ceiling of one assist call, including Provider retries.
pub(crate) const ASSIST_TIMEOUT: Duration = Duration::from_secs(4);

/// The greatest number of output tokens one assist call asks for.
pub(crate) const ASSIST_MAX_OUTPUT: u32 = 256;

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
}

impl AssistKind {
    /// Returns the stable name that separates cache entries of different tasks.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::WechatBatch => "wechat_batch",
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
}

impl AssistPrompt {
    /// Builds a prompt with the default output ceiling.
    pub(crate) fn new(kind: AssistKind, system: &'static str, input: String) -> Self {
        Self {
            kind,
            system,
            input,
            max_output: ASSIST_MAX_OUTPUT,
        }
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

/// The shared lightweight read-only LLM helper held on the command plane.
pub(crate) struct Assist {
    client: Arc<ModelClient>,
    cache: Mutex<AssistCache>,
    timeout: Duration,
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

    fn with_client_timeout(client: Arc<ModelClient>, timeout: Duration) -> Self {
        Self {
            client,
            cache: Mutex::new(AssistCache::new()),
            timeout,
        }
    }

    /// Completes one prompt for `acting`, returning `None` on any failure.
    ///
    /// The Model is resolved exactly as Auto review resolves its reviewer, and
    /// a fresh cache hit answers without resolving anything. A reply is cached
    /// only after it trims to non-empty text; timeouts, Provider errors, an
    /// absent Model, and empty replies return `None` and leave the cache
    /// untouched.
    pub(crate) async fn complete(
        &self,
        source: &ReviewSource<'_>,
        acting: Id,
        prompt: AssistPrompt,
    ) -> Option<String> {
        let AssistPrompt {
            kind,
            system,
            input,
            max_output,
        } = prompt;
        if let Some(cached) = self.cached(acting, kind, system, &input) {
            return Some(cached);
        }
        let target = source.resolve(acting).await.target?;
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
            max_output: max_output.clamp(1, ASSIST_MAX_OUTPUT),
            protocol: target.protocol,
            thinking: Some(ThinkingLevel::Off),
            thinking_map: None,
            continuation: None,
            allow_empty: false,
            cache_key: None,
            disable_tools: false,
        };
        let reply = tokio::time::timeout(
            self.timeout,
            self.client.chat_with_controls(request, None, None),
        )
        .await
        .ok()?
        .ok()?;
        let output = reply.text.trim();
        if output.is_empty() {
            return None;
        }
        let output = output.to_owned();
        self.remember(acting, kind, system, &input, output.clone());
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
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use neha::id::Id;
    use neha::usage::ProviderScope;
    use neha_record::state::{ModelView, ProviderView};
    use serde_json::{Value, json};

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::config::SecurityPolicy;
    use crate::model::ModelClient;

    /// How long the fake Provider waits before answering a slow request.
    const SLOW_DELAY: Duration = Duration::from_millis(200);

    #[test]
    fn defaults_match_the_shared_budget() {
        assert_eq!(ASSIST_TIMEOUT, Duration::from_secs(4));
        assert_eq!(ASSIST_MAX_OUTPUT, 256);
        let prompt = AssistPrompt::new(AssistKind::WechatBatch, "system", "input".to_owned());
        assert_eq!(prompt.max_output, 256);
        assert_eq!(AssistKind::WechatBatch.as_str(), "wechat_batch");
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
        let provider_id = Id::new();
        let model_id = Id::new();
        let provider: ProviderView = serde_json::from_value(json!({
            "id": provider_id,
            "protocol": "chat_completions",
            "base_url": base_url,
            "enabled": true,
            "scope": ProviderScope::Space,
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
            "scope": ProviderScope::Space,
            "is_default": true,
        }))
        .unwrap();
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
    /// (answer with whitespace only).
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
                    let content = if user.contains("blank") {
                        "  \n\t "
                    } else if user.contains("slow") {
                        "late reply"
                    } else {
                        "  trimmed reply \n"
                    };
                    let stream = format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"delta": {"content": content}}]})
                    );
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

    #[tokio::test]
    async fn complete_returns_none_without_a_usable_model() {
        let space = TestSpace::open().await;
        let output = space
            .plane
            .assist
            .complete(
                &space.plane.review_source(),
                Id::new(),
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
    }

    #[tokio::test]
    async fn complete_caches_success_and_sends_a_tool_free_bounded_request() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let assist = Assist::new(Arc::new(
            ModelClient::new(SecurityPolicy::default()).unwrap(),
        ));
        let source = space.plane.review_source();
        let acting = Id::new();
        let input = "{\"text\":\"hello\"}".to_owned();
        let prompt = || AssistPrompt::new(AssistKind::WechatBatch, "Summarize.", input.clone());

        assert_eq!(
            assist.complete(&source, acting, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(
            assist.complete(&source, acting, prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(
            bodies.lock().unwrap().len(),
            1,
            "the second identical call is served from the cache"
        );

        // A different account misses the cache.
        assert_eq!(
            assist.complete(&source, Id::new(), prompt()).await,
            Some("trimmed reply".to_owned())
        );
        assert_eq!(bodies.lock().unwrap().len(), 2);

        // The requested output ceiling is clamped to 1..=256.
        let mut high = AssistPrompt::new(
            AssistKind::WechatBatch,
            "Summarize.",
            "{\"text\":\"clamped-high\"}".to_owned(),
        );
        high.max_output = 999;
        assert_eq!(
            assist.complete(&source, acting, high).await,
            Some("trimmed reply".to_owned())
        );
        let mut low = AssistPrompt::new(
            AssistKind::WechatBatch,
            "Summarize.",
            "{\"text\":\"clamped-low\"}".to_owned(),
        );
        low.max_output = 0;
        assert_eq!(
            assist.complete(&source, acting, low).await,
            Some("trimmed reply".to_owned())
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
    async fn complete_times_out_and_never_caches_failures() {
        let space = TestSpace::open().await;
        let (base_url, bodies, task) = fake_provider().await;
        seed_local_model(&space, base_url).await;
        let assist = Assist::with_timeout(
            Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap()),
            Duration::from_millis(100),
        );
        let source = space.plane.review_source();
        let acting = Id::new();

        let slow = assist
            .complete(
                &source,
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
        assert_eq!(
            bodies.lock().unwrap().len(),
            1,
            "the request reached the Provider before the timeout cut it off"
        );

        for _ in 0..2 {
            let blank = assist
                .complete(
                    &source,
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
            bodies.lock().unwrap().len(),
            3,
            "neither the timeout nor the empty reply is cached"
        );
        assert_eq!(
            assist.cache.lock().unwrap().entries.len(),
            0,
            "failures leave the cache untouched"
        );
        task.abort();
    }
}
