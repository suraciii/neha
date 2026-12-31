//! The models.dev model catalog.
//!
//! The catalog names the Providers a Space can connect to and the Models each
//! one offers. A build carries a seed of it, so a Space that never reached the
//! network still knows the vendors. A cache holds the catalog a fetch brought
//! back, together with the metadata that says when it was fetched and when it
//! was last confirmed. The seed is read locally; only an explicit refresh and a
//! stale cache on an existing cache reach the network.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use neha::catalog::CatalogConfig;
use neha::model::{
    CARTESIA_DEFAULT_MODEL, CARTESIA_VENDOR, SpeechRole, realtime_dialog_kind_for_name,
    speech_role_for_listing_type, speech_role_for_name,
};
use neha::surface::{ProviderProtocol, ReviewEffortSupport, Thinking, ThinkingApi, ThinkingLevel};
use neha::usage::{ModelPricing, RealtimePricing, TierPricing, usd_f64_to_micro_usd};
use neha_net::net::SecurityPolicy;
use reqwest::StatusCode;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use neha::catalog::DEFAULT_URL;

/// Where a catalog cache keeps its bytes.
#[derive(Clone, Debug)]
pub enum CatalogCache {
    /// Keep the catalog only in this process's memory.
    Memory,
    /// Keep the catalog in one local file.
    File(PathBuf),
}

impl CatalogCache {
    /// Returns the local cache under a Space home.
    #[must_use]
    pub fn local(root: &Path) -> Self {
        Self::File(root.join(CACHE_DIRECTORY).join(CACHE_FILE))
    }

    fn path(&self) -> Option<&Path> {
        match self {
            Self::Memory => None,
            Self::File(path) => Some(path),
        }
    }
}

/// The seed shipped with the build.
const SEED: &[u8] = include_bytes!("../data/models.dev.json.gz");

/// The version of the cache file this build reads and writes.
const CACHE_VERSION: u32 = 4;

/// The directory under the home that holds the catalog cache.
const CACHE_DIRECTORY: &str = "catalog";

/// The cache file's name inside the cache directory.
const CACHE_FILE: &str = "catalog.json";

/// How long one catalog fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// The context window a Model gets when the catalog does not name one.
const DEFAULT_CONTEXT_LIMIT: u32 = 128_000;

/// The most input characters OpenAI's speech endpoint accepts, the nominal
/// limit the built-in text-to-speech entries carry.
const SPEECH_INPUT_CHARACTERS: u32 = 4_096;

/// The output limit a Model gets when the catalog does not name one.
const DEFAULT_MAX_OUTPUT: u32 = 8_192;

/// The base address of OpenAI when the catalog does not name one.
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// The base address of Anthropic when the catalog does not name one.
const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";

/// Reads the catalog and keeps the last good copy in memory.
pub struct CatalogStore {
    security: SecurityPolicy,
    cache: CatalogCache,
    config: CatalogConfig,
    /// The Hosting-owned lazy pool, or `None` for an independent standalone store.
    http: Option<Arc<OnceLock<Arc<reqwest::Client>>>>,
    /// The loaded catalog and its cache metadata, filled on first use.
    loaded: Mutex<Option<Arc<Loaded>>>,
    /// Serializes fetches so two callers never write the cache at once.
    fetching: tokio::sync::Mutex<()>,
    /// Opts a test fixture into parsing the full shipped models.dev seed
    /// instead of the small single-vendor test seed.
    #[cfg(any(test, feature = "test-support"))]
    use_full_seed: std::sync::atomic::AtomicBool,
}

/// One loaded catalog and the metadata of the cache it came from.
struct Loaded {
    catalog: Arc<Catalog>,
    /// The cache metadata; absent means the built-in seed is in use.
    cache: Option<CacheMetadata>,
}

/// The metadata stored beside one cached catalog.
#[derive(Clone, Debug)]
struct CacheMetadata {
    etag: Option<String>,
    fetched_at: i64,
    checked_at: i64,
    source: String,
}

impl CatalogStore {
    /// Opens the local-file catalog cache used by existing callers.
    #[must_use]
    pub fn open(root: &Path, config: &CatalogConfig, security: SecurityPolicy) -> Self {
        Self::with_cache(config, CatalogCache::local(root), security)
    }

    /// Opens the catalog with an explicit cache; nothing is read or fetched yet.
    #[must_use]
    pub fn with_cache(
        config: &CatalogConfig,
        cache: CatalogCache,
        security: SecurityPolicy,
    ) -> Self {
        Self {
            security,
            cache,
            config: config.clone(),
            http: None,
            loaded: Mutex::new(None),
            fetching: tokio::sync::Mutex::new(()),
            #[cfg(any(test, feature = "test-support"))]
            use_full_seed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Opens the catalog with an explicit cache and a lazily initialized shared pool.
    #[must_use]
    pub fn with_cache_and_lazy_http(
        config: &CatalogConfig,
        cache: CatalogCache,
        http: Arc<OnceLock<Arc<reqwest::Client>>>,
        security: SecurityPolicy,
    ) -> Self {
        Self {
            security,
            cache,
            config: config.clone(),
            http: Some(http),
            loaded: Mutex::new(None),
            fetching: tokio::sync::Mutex::new(()),
            #[cfg(any(test, feature = "test-support"))]
            use_full_seed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Opts this store into parsing the full shipped models.dev seed instead of
    /// the small test seed.
    ///
    /// Tests that assert the real seed's size or vendor set call this on their
    /// own store instance; other tests keep the small built-in seed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_full_seed_for_test(&self) {
        self.use_full_seed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if loaded.as_ref().is_some_and(|entry| entry.cache.is_none()) {
            *loaded = None;
        }
    }

    /// Builder form of [`Self::use_full_seed_for_test`].
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_full_seed_for_test(self) -> Self {
        self.use_full_seed_for_test();
        self
    }

    /// Returns the injected pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn http_for_test(&self) -> Option<&Arc<reqwest::Client>> {
        self.http.as_ref().map(|slot| {
            slot.get_or_init(|| {
                Arc::new(
                    build_http_client(&self.security)
                        .expect("catalog HTTP pool validated by caller"),
                )
            })
        })
    }

    /// Returns the catalog, preferring the cache over the seed once.
    ///
    /// The parsed catalog is kept in memory, so later calls are cheap.
    pub async fn catalog(&self) -> Result<Arc<Catalog>, CatalogError> {
        Ok(self.current().await.catalog.clone())
    }

    /// Returns the cache state and how many Providers and Models the catalog has.
    pub async fn status(&self) -> Result<CatalogStatus, CatalogError> {
        Ok(self.status_now().await)
    }

    /// Returns how many hours the cache stays fresh; 0 disables background refresh.
    #[must_use]
    pub fn refresh_hours(&self) -> u64 {
        self.config.refresh_hours
    }

    /// Fetches the catalog again, keeping the last good copy when the fetch fails.
    ///
    /// Callers are serialized: a second refresh waits for the first one and
    /// then fetches on its own. The cache is written only after the body parsed
    /// and validated, so a broken answer never replaces a working cache.
    pub async fn refresh(&self) -> Result<CatalogRefresh, CatalogError> {
        let result = self.refresh_inner().await;
        neha_telemetry::metrics::install().catalog_refresh(if result.is_ok() {
            "ok"
        } else {
            "failed"
        });
        result
    }

    async fn refresh_inner(&self) -> Result<CatalogRefresh, CatalogError> {
        let _fetching = self.fetching.lock().await;
        let loaded = self.current().await;
        let known_etag = loaded
            .cache
            .as_ref()
            .and_then(|metadata| metadata.etag.clone());

        let client = match &self.http {
            Some(slot) => {
                if let Some(client) = slot.get() {
                    Arc::clone(client)
                } else {
                    let built = Arc::new(build_http_client(&self.security).map_err(|source| {
                        CatalogError::Fetch {
                            url: self.config.url.clone(),
                            source,
                        }
                    })?);
                    Arc::clone(slot.get_or_init(|| built))
                }
            }
            None => Arc::new(build_http_client(&self.security).map_err(|source| {
                CatalogError::Fetch {
                    url: self.config.url.clone(),
                    source,
                }
            })?),
        };
        let mut request = client.get(&self.config.url);
        if let Some(etag) = &known_etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = request.send().await.map_err(|source| CatalogError::Fetch {
            url: self.config.url.clone(),
            source,
        })?;
        let status = response.status();
        if status == StatusCode::NOT_MODIFIED {
            return self.confirm(loaded).await;
        }
        if !status.is_success() {
            return Err(CatalogError::Invalid {
                url: self.config.url.clone(),
                message: format!("the server answered {status}"),
            });
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response
            .bytes()
            .await
            .map_err(|source| CatalogError::Fetch {
                url: self.config.url.clone(),
                source,
            })?;
        let catalog = Catalog::from_json(&body).map_err(|message| CatalogError::Invalid {
            url: self.config.url.clone(),
            message,
        })?;

        let now = unix_now();
        let metadata = CacheMetadata {
            etag,
            fetched_at: now,
            checked_at: now,
            source: self.config.url.clone(),
        };
        self.write_cache(&catalog, &metadata).await?;
        self.remember(Loaded {
            catalog: Arc::new(catalog),
            cache: Some(metadata),
        });

        Ok(CatalogRefresh {
            status: self.status_now().await,
            changed: true,
        })
    }

    /// Spawns a refresh when an existing cache is older than its refresh interval.
    ///
    /// A fresh home has no cache and never touches the network here: a Space
    /// that starts offline must not wait on, or fail because of, the fetch.
    pub fn spawn_background(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let Some(path) = self.cache.path() else {
                return;
            };
            if !path.is_file() {
                return;
            }
            let loaded = self.current().await;
            let Some(metadata) = loaded.cache.as_ref() else {
                return;
            };
            if !is_due(&self.config, last_checked(metadata), unix_now()) {
                return;
            }
            if let Err(error) = self.refresh().await {
                tracing::warn!(
                    target: "neha::catalog",
                    event = "catalog.refresh",
                    outcome = "failed",
                    error_kind = catalog_error_kind(&error),
                    "the model catalog did not refresh"
                );
            }
        })
    }

    /// Handles a 304 answer: the cached catalog is still current.
    async fn confirm(&self, loaded: Arc<Loaded>) -> Result<CatalogRefresh, CatalogError> {
        let Some(metadata) = loaded.cache.as_ref() else {
            return Err(CatalogError::Invalid {
                url: self.config.url.clone(),
                message: "the server answered 304 Not Modified for a Space with no catalog cache"
                    .to_owned(),
            });
        };
        let metadata = CacheMetadata {
            checked_at: unix_now(),
            ..metadata.clone()
        };
        self.write_cache(&loaded.catalog, &metadata).await?;
        self.remember(Loaded {
            catalog: loaded.catalog.clone(),
            cache: Some(metadata),
        });

        Ok(CatalogRefresh {
            status: self.status_now().await,
            changed: false,
        })
    }

    /// Returns the cache state without fetching anything.
    async fn status_now(&self) -> CatalogStatus {
        let loaded = self.current().await;
        let now = unix_now();
        let (source, builtin, etag, fetched_at, checked_at, stale) = match &loaded.cache {
            Some(metadata) => (
                metadata.source.clone(),
                false,
                metadata.etag.clone(),
                Some(metadata.fetched_at),
                Some(metadata.checked_at),
                is_due(&self.config, last_checked(metadata), now),
            ),
            None => ("builtin".to_owned(), true, None, None, None, false),
        };
        let age_seconds = loaded
            .cache
            .as_ref()
            .map(|metadata| age_seconds(now, last_checked(metadata)));

        CatalogStatus {
            source,
            builtin,
            etag,
            fetched_at,
            checked_at,
            age_seconds,
            stale,
            provider_count: loaded.catalog.provider_count(),
            model_count: loaded.catalog.model_count(),
            cache_path: self
                .cache
                .path()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
        }
    }

    /// Returns the loaded catalog, reading the cache or the seed once.
    async fn current(&self) -> Arc<Loaded> {
        if let Some(loaded) = self.memory() {
            return loaded;
        }
        let loaded = Arc::new(self.load().await);
        let mut memory = self.loaded.lock().unwrap_or_else(|poisoned| {
            // The catalog lock holds no value that a panic could corrupt.
            poisoned.into_inner()
        });
        memory.get_or_insert_with(|| loaded.clone()).clone()
    }

    /// Returns the in-memory catalog when a caller loaded it already.
    fn memory(&self) -> Option<Arc<Loaded>> {
        self.loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Replaces the in-memory catalog and its cache metadata.
    fn remember(&self, loaded: Loaded) {
        *self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(loaded));
    }

    /// Reads the cache; anything unusable falls back to the seed.
    ///
    /// The file read, seed decompression, and JSON parsing all run on a
    /// blocking worker so they never hold a Tokio worker thread.
    async fn load(&self) -> Loaded {
        let cache = self.cache.clone();
        #[cfg(any(test, feature = "test-support"))]
        let use_full_seed = self.use_full_seed.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(any(test, feature = "test-support")))]
        let use_full_seed = true;
        match tokio::task::spawn_blocking(move || match read_cache(&cache) {
            Some((catalog, metadata)) => Loaded {
                catalog: Arc::new(catalog),
                cache: Some(metadata),
            },
            None => Loaded {
                catalog: seed(use_full_seed),
                cache: None,
            },
        })
        .await
        {
            Ok(loaded) => loaded,
            // A panic keeps its usual propagation; a cancelled blocking
            // worker (runtime shutdown) falls back to the built-in seed
            // instead of panicking on a non-panic join error.
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(_) => Loaded {
                catalog: seed(use_full_seed),
                cache: None,
            },
        }
    }

    /// Writes the cache atomically through a temporary file in the same directory.
    ///
    /// Serialization and the filesystem write run on a blocking worker so the
    /// Tokio worker is never held for disk I/O.
    async fn write_cache(
        &self,
        catalog: &Catalog,
        metadata: &CacheMetadata,
    ) -> Result<(), CatalogError> {
        let Some(path) = self.cache.path() else {
            return Ok(());
        };
        let path = path.to_path_buf();
        let report_path = path.clone();
        let envelope = CacheEnvelope {
            version: CACHE_VERSION,
            etag: metadata.etag.clone(),
            fetched_at: metadata.fetched_at,
            checked_at: metadata.checked_at,
            source: metadata.source.clone(),
            catalog: catalog.clone(),
        };
        match tokio::task::spawn_blocking(move || write_cache_file(&path, &envelope)).await {
            Ok(result) => result,
            // A panic keeps its usual propagation; a cancelled blocking
            // worker (runtime shutdown) reports the cache as unwritten
            // instead of panicking on a non-panic join error.
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(_) => Err(CatalogError::Cache {
                path: report_path,
                message: "the cache write was cancelled".to_owned(),
            }),
        }
    }
}

/// Returns the cached catalog and its metadata when the cache is usable.
///
/// Runs on a blocking worker: the file read and JSON parse are blocking work.
fn read_cache(cache: &CatalogCache) -> Option<(Catalog, CacheMetadata)> {
    let bytes = std::fs::read(cache.path()?).ok()?;
    let mut envelope: CacheEnvelope = serde_json::from_slice(&bytes).ok()?;
    if envelope.version != CACHE_VERSION {
        return None;
    }
    if envelope.catalog.providers.is_empty() || envelope.catalog.model_count() == 0 {
        return None;
    }
    envelope.catalog.apply_speech_defaults();

    Some((
        envelope.catalog,
        CacheMetadata {
            etag: envelope.etag,
            fetched_at: envelope.fetched_at,
            checked_at: envelope.checked_at,
            source: envelope.source,
        },
    ))
}

/// Writes one cache envelope to `path` atomically through a sibling temporary file.
///
/// Runs on a blocking worker: it serializes the catalog and writes the file.
fn write_cache_file(path: &Path, envelope: &CacheEnvelope) -> Result<(), CatalogError> {
    let directory = path.parent().unwrap_or(path);
    std::fs::create_dir_all(directory).map_err(|error| CatalogError::Cache {
        path: directory.to_path_buf(),
        message: error.to_string(),
    })?;
    let bytes = serde_json::to_vec(envelope).map_err(|error| CatalogError::Cache {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let temporary = path.with_file_name(format!("{CACHE_FILE}.tmp"));
    if let Err(error) =
        std::fs::write(&temporary, &bytes).and_then(|()| std::fs::rename(&temporary, path))
    {
        let _ = std::fs::remove_file(&temporary);
        return Err(CatalogError::Cache {
            path: path.to_path_buf(),
            message: error.to_string(),
        });
    }

    Ok(())
}

/// Builds the catalog pool with the standalone refresh policy.
pub fn build_http_client(security: &SecurityPolicy) -> Result<reqwest::Client, reqwest::Error> {
    let builder = reqwest::Client::builder().timeout(FETCH_TIMEOUT);
    neha_net::net::apply_outbound_policy(builder, security, false)?.build()
}

/// The typed form of the cache file.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct CacheEnvelope {
    version: u32,
    #[serde(default)]
    etag: Option<String>,
    fetched_at: i64,
    checked_at: i64,
    source: String,
    catalog: Catalog,
}

/// The models.dev catalog: every Provider it knows, ordered by id.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    providers: BTreeMap<String, CatalogProvider>,
    #[serde(skip, default)]
    lookup_index: lookup::LookupIndexCell,
}

impl Catalog {
    /// Returns one Provider by its catalog id.
    #[must_use]
    pub fn provider(&self, id: &str) -> Option<&CatalogProvider> {
        self.providers.get(id)
    }

    /// Returns every Provider, ordered by id.
    pub fn providers(&self) -> impl Iterator<Item = &CatalogProvider> {
        self.providers.values()
    }

    /// Returns how many Providers the catalog names.
    #[must_use]
    pub fn provider_count(&self) -> usize {
        self.providers.len()
    }

    /// Returns how many Models every Provider together offers.
    #[must_use]
    pub fn model_count(&self) -> usize {
        self.providers
            .values()
            .map(|provider| provider.models.len())
            .sum()
    }

    /// Parses and validates one models.dev provider map.
    fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let wire: BTreeMap<String, WireProvider> = serde_json::from_slice(bytes)
            .map_err(|error| format!("it is not a provider map: {error}"))?;
        let mut catalog = Self::from_wire(wire);
        if catalog.providers.is_empty() {
            return Err("it names no providers".to_owned());
        }
        if catalog.model_count() == 0 {
            return Err("it names no models".to_owned());
        }
        catalog.apply_speech_defaults();

        Ok(catalog)
    }

    /// Turns the wire provider map into the catalog.
    fn from_wire(wire: BTreeMap<String, WireProvider>) -> Self {
        let providers = wire
            .into_iter()
            .map(|(key, provider)| {
                let WireProvider {
                    id,
                    name,
                    npm,
                    api,
                    env,
                    doc,
                    models,
                } = provider;
                let id = if id.is_empty() { key } else { id };
                let name = if name.is_empty() { id.clone() } else { name };
                let native_search_per_1k = match id.as_str() {
                    "deepseek" => Some(0),
                    "openai" | "anthropic" => Some(10_000_000),
                    _ => None,
                };
                let models = models
                    .into_iter()
                    .filter_map(|(key, value)| {
                        let model = serde_json::from_value::<WireModel>(value).ok()?;
                        let model = model.into_catalog_model(key, native_search_per_1k);
                        Some((model.id.clone(), model))
                    })
                    .collect();
                let provider = CatalogProvider {
                    id: id.clone(),
                    name,
                    npm,
                    api: api.filter(|value| !value.is_empty()),
                    env,
                    doc: doc.filter(|value| !value.is_empty()),
                    models,
                };

                (id, provider)
            })
            .collect();

        Self {
            providers,
            lookup_index: lookup::LookupIndexCell::default(),
        }
    }

    /// Adds the shipped speech-to-text entries a seed or cache lacks.
    ///
    /// models.dev names some vendors' transcription Models (Groq's Whisper,
    /// DashScope's Qwen3-ASR) but omits OpenAI's and SiliconFlow's. The
    /// built-in defaults make those Providers offer dictation as soon as they
    /// are connected. An existing entry with the same id always wins for those
    /// vendor defaults, and a Provider the catalog does not know is never
    /// invented there. OpenAI's text-to-speech Models are missing the same way,
    /// so read-aloud gets its entries here too. The Neha-owned Cartesia
    /// overlay is the explicit exception: it ships its own fixed vendor and
    /// snapshot below.
    fn apply_speech_defaults(&mut self) {
        if let Some(openai) = self.providers.get_mut("openai") {
            openai
                .models
                .entry("gpt-4o-transcribe".to_owned())
                .or_insert_with(|| {
                    CatalogModel::speech_entry(
                        "gpt-4o-transcribe",
                        "GPT-4o Transcribe",
                        SpeechRole::Transcribe,
                        16_000,
                        2_000,
                        Some(token_pricing(2_500_000, 10_000_000)),
                        Some("2025-03-20"),
                    )
                });
            openai
                .models
                .entry("gpt-4o-mini-transcribe".to_owned())
                .or_insert_with(|| {
                    CatalogModel::speech_entry(
                        "gpt-4o-mini-transcribe",
                        "GPT-4o mini Transcribe",
                        SpeechRole::Transcribe,
                        16_000,
                        2_000,
                        Some(token_pricing(1_250_000, 5_000_000)),
                        Some("2025-03-20"),
                    )
                });
            openai
                .models
                .entry("whisper-1".to_owned())
                .or_insert_with(|| {
                    CatalogModel::speech_entry(
                        "whisper-1",
                        "Whisper",
                        SpeechRole::Transcribe,
                        16_000,
                        2_000,
                        Some(ModelPricing {
                            input: 0,
                            output: 0,
                            cache_read: None,
                            cache_write: None,
                            reasoning: None,
                            context_over_200k: None,
                            audio_input_per_minute: Some(6_000),
                            tts_per_million_chars: None,
                            web_search_per_1k: None,
                            realtime: None,
                        }),
                        None,
                    )
                });
            // OpenAI's text-to-speech Models bill by input character at the
            // published list prices. `gpt-4o-mini-tts` is priced in tokens
            // instead ($0.60 per 1M text tokens in, $12 per 1M audio tokens
            // out, about $0.015 a minute); at roughly 940 characters a minute
            // of English speech that works out to about $16 per 1M characters.
            // The endpoint accepts at most 4,096 input characters, so the
            // nominal token limits keep every speech entry shaped alike.
            for (id, name, rate, release) in [
                (
                    "gpt-4o-mini-tts",
                    "GPT-4o mini TTS",
                    16_000_000u64,
                    "2025-03-20",
                ),
                ("tts-1", "TTS-1", 15_000_000, "2023-11-06"),
                ("tts-1-hd", "TTS-1 HD", 30_000_000, "2023-11-06"),
            ] {
                openai.models.entry(id.to_owned()).or_insert_with(|| {
                    CatalogModel::speech_entry(
                        id,
                        name,
                        SpeechRole::Synthesize,
                        SPEECH_INPUT_CHARACTERS,
                        SPEECH_INPUT_CHARACTERS,
                        Some(character_pricing(rate)),
                        Some(release),
                    )
                });
            }
            // Neha-owned OpenAI realtime overlay: these fixed rates are from
            // OpenAI's published gpt-realtime pricing checked 2026-12-29
            // (text/audio input and output, cached text input). They live in
            // the overlay instead of the models.dev seed and price native
            // full-duplex dialog exactly like the rest of the catalog.
            for (id, name, release) in [
                ("gpt-realtime", "GPT-Realtime", "2025-08-28"),
                ("gpt-realtime-mini", "GPT-Realtime mini", "2025-12-15"),
            ] {
                openai.models.insert(
                    id.to_owned(),
                    CatalogModel::realtime_entry(id, name, realtime_pricing(id), Some(release)),
                );
            }
            // Also pin the fixed realtime rates (and voice-only shape) onto
            // any dated or aliased gpt-realtime family entries a seed/cache
            // already carries.
            for (model_id, model) in &mut openai.models {
                if realtime_dialog_kind_for_name(model_id).is_none() {
                    continue;
                }
                model.tool_call = false;
                model.speech = None;
                model.pricing.get_or_insert(ModelPricing {
                    input: 0,
                    output: 0,
                    cache_read: None,
                    cache_write: None,
                    reasoning: None,
                    context_over_200k: None,
                    audio_input_per_minute: None,
                    tts_per_million_chars: None,
                    web_search_per_1k: None,
                    realtime: None,
                });
                if let Some(pricing) = model.pricing.as_mut() {
                    pricing.realtime = Some(Box::new(realtime_rates(model_id)));
                }
            }
        }
        if let Some(siliconflow) = self.providers.get_mut("siliconflow") {
            siliconflow
                .models
                .entry("FunAudioLLM/SenseVoiceSmall".to_owned())
                .or_insert_with(|| {
                    // SiliconFlow offers SenseVoiceSmall without a metered
                    // per-token or per-minute charge; explicit free pricing
                    // keeps it a priced Model for Space quota admission.
                    CatalogModel::speech_entry(
                        "FunAudioLLM/SenseVoiceSmall",
                        "SenseVoice Small",
                        SpeechRole::Transcribe,
                        16_384,
                        4_096,
                        Some(ModelPricing::free()),
                        None,
                    )
                });
        }
        // Neha-owned DashScope Qwen-Omni realtime overlay: fixed USD/1M-token
        // rates from Alibaba Model Studio checked 2026-12-30 (text/audio input
        // and output). Qwen has no published image-input rate here, so image
        // pricing stays None and `inspect_screen` is not advertised. Other
        // Qwen Models need explicit complete realtime pricing to become native
        // candidates.
        for vendor in ["alibaba", "alibaba-cn"] {
            if let Some(provider) = self.providers.get_mut(vendor) {
                provider.models.insert(
                    "qwen3.5-omni-flash-realtime".to_owned(),
                    CatalogModel::realtime_entry(
                        "qwen3.5-omni-flash-realtime",
                        "Qwen3.5-Omni-Flash-Realtime",
                        qwen_omni_realtime_pricing(),
                        None,
                    ),
                );
            }
        }
        // Neha owns the Cartesia overlay: models.dev does not describe
        // Cartesia's speech-only HTTP surface, so the fixed Sonic snapshot,
        // root base URL, and conservative per-character price ship here.
        self.providers.insert(
            CARTESIA_VENDOR.to_owned(),
            CatalogProvider {
                id: CARTESIA_VENDOR.to_owned(),
                name: "Cartesia".to_owned(),
                npm: "@ai-sdk/openai-compatible".to_owned(),
                api: Some("https://api.cartesia.ai".to_owned()),
                env: vec!["CARTESIA_API_KEY".to_owned()],
                doc: Some("https://docs.cartesia.ai".to_owned()),
                models: BTreeMap::from([(
                    CARTESIA_DEFAULT_MODEL.to_owned(),
                    CatalogModel::speech_entry(
                        CARTESIA_DEFAULT_MODEL,
                        "Sonic 3.6",
                        SpeechRole::Synthesize,
                        SPEECH_INPUT_CHARACTERS,
                        SPEECH_INPUT_CHARACTERS,
                        Some(character_pricing(65_000_000)),
                        Some("2026-08-27"),
                    ),
                )]),
            },
        );
    }
}

/// Per-million-token pricing without an audio per-minute rate.
fn token_pricing(input: u64, output: u64) -> ModelPricing {
    ModelPricing {
        input,
        output,
        cache_read: None,
        cache_write: None,
        reasoning: None,
        context_over_200k: None,
        audio_input_per_minute: None,
        tts_per_million_chars: None,
        web_search_per_1k: None,
        realtime: None,
    }
}

/// Pricing of a text-to-speech Model that bills by input character, not token.
fn character_pricing(tts_per_million_chars: u64) -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
        cache_read: None,
        cache_write: None,
        reasoning: None,
        context_over_200k: None,
        audio_input_per_minute: None,
        tts_per_million_chars: Some(tts_per_million_chars),
        web_search_per_1k: None,
        realtime: None,
    }
}

/// Fixed realtime dialog rates in micro-USD per million tokens, from
/// OpenAI's published gpt-realtime pricing (text, audio, image and cached
/// input) checked 2026-12-29.
fn realtime_rates(model_id: &str) -> RealtimePricing {
    let mini = model_id.to_ascii_lowercase().contains("mini");
    if mini {
        RealtimePricing {
            text_input_per_million: 600_000,
            text_output_per_million: 2_400_000,
            audio_input_per_million: 10_000_000,
            audio_output_per_million: 20_000_000,
            cached_text_input_per_million: Some(60_000),
            image_input_per_million: Some(800_000),
            cached_image_input_per_million: Some(80_000),
        }
    } else {
        RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: Some(5_000_000),
            cached_image_input_per_million: Some(500_000),
        }
    }
}

/// Builds the fixed realtime [`ModelPricing`] entry for one family model.
fn realtime_pricing(model_id: &str) -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
        cache_read: None,
        cache_write: None,
        reasoning: None,
        context_over_200k: None,
        audio_input_per_minute: None,
        tts_per_million_chars: None,
        web_search_per_1k: None,
        realtime: Some(Box::new(realtime_rates(model_id))),
    }
}

/// Fixed Qwen-Omni-Realtime rates in micro-USD per million tokens, from
/// Alibaba Model Studio's published USD/1M-token pricing checked 2026-12-30.
/// Published Alibaba Model Studio USD rates for the international
/// deployment of `qwen3.5-omni-flash-realtime`, checked 2026-12-30. Text and
/// audio outputs are priced separately even though one console row says a
/// spoken reply's text is not billed, so this is conservative (may overstate).
/// Cached and image inputs keep no rate; Qwen screen inspection is not
/// advertised in this slice.
fn qwen_omni_realtime_pricing() -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
        cache_read: None,
        cache_write: None,
        reasoning: None,
        context_over_200k: None,
        audio_input_per_minute: None,
        tts_per_million_chars: None,
        web_search_per_1k: None,
        realtime: Some(Box::new(RealtimePricing {
            text_input_per_million: 550_000,
            text_output_per_million: 3_300_000,
            audio_input_per_million: 4_500_000,
            audio_output_per_million: 17_700_000,
            cached_text_input_per_million: None,
            image_input_per_million: None,
            cached_image_input_per_million: None,
        })),
    }
}

/// One Provider the catalog knows.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogProvider {
    /// The provider's catalog id.
    pub id: String,
    /// The provider's display name.
    pub name: String,
    /// The AI SDK package that speaks the provider's protocol.
    pub npm: String,
    /// The base address the catalog names; absent means the protocol's preset.
    pub api: Option<String>,
    /// The environment variables that hold the provider's API key.
    pub env: Vec<String>,
    /// The provider's documentation address.
    pub doc: Option<String>,
    /// The Models the provider offers, ordered by id.
    pub models: BTreeMap<String, CatalogModel>,
}

impl CatalogProvider {
    /// Returns the protocol the Space can speak to this Provider, if any.
    #[must_use]
    pub fn protocol(&self) -> Option<ProviderProtocol> {
        match self.npm.as_str() {
            "@ai-sdk/openai" => Some(ProviderProtocol::OpenAiResponses),
            "@ai-sdk/anthropic" => Some(ProviderProtocol::AnthropicMessages),
            "@ai-sdk/openai-compatible" => Some(ProviderProtocol::ChatCompletions),
            _ => None,
        }
    }

    /// Returns the base address the Provider's protocol expects.
    ///
    /// The catalog's own address wins, verbatim; only a missing address falls
    /// back to a protocol preset, and only the protocols that have one.
    #[must_use]
    pub fn base_url(&self) -> Option<String> {
        let preset = match self.npm.as_str() {
            "@ai-sdk/openai" => Some(OPENAI_BASE_URL),
            "@ai-sdk/anthropic" => Some(ANTHROPIC_BASE_URL),
            "@ai-sdk/openai-compatible" => None,
            _ => return None,
        };
        match &self.api {
            Some(api) if !api.contains("${") => Some(api.clone()),
            Some(_) => None,
            None => preset.map(str::to_owned),
        }
    }

    /// Whether the catalog names enough to connect the Provider without overrides.
    #[must_use]
    pub fn selectable(&self) -> bool {
        self.protocol().is_some()
            && self.base_url().is_some()
            && self.default_model_name().is_some()
    }

    /// Whether this catalog vendor uses live `/models` discovery.
    ///
    /// Cartesia's catalog overlay is fixed and speech-only, so connecting it
    /// uses the catalog snapshot directly and never probes an OpenAI-style
    /// `/models` endpoint.
    #[must_use]
    pub fn discovery_disabled(&self) -> bool {
        self.id == CARTESIA_VENDOR
    }

    /// Whether the catalog can offer this Provider for voice.
    ///
    /// A catalog speech tag needs a protocol that serves speech and a base
    /// address; a speech-only vendor needs no chat/tool default to offer
    /// read-aloud. The voice routes use the explicit role after connection.
    #[must_use]
    pub fn supports_speech(&self) -> bool {
        self.protocol().is_some_and(ProviderProtocol::serves_speech)
            && self.base_url().is_some()
            && self.models.values().any(|model| model.speech.is_some())
    }

    /// Returns the Model a fresh connection should use.
    ///
    /// A Model that calls tools is preferred; among those a general Model
    /// leads a specialized vertical Model (`-legal`, `-healthcare`, ...), the
    /// vendor's own main line leads the partner families it hosts, and a
    /// mainline variant leads fast or experimental variants. At the same tier
    /// a Model that reads images leads a text-only one when their release
    /// dates are in the same generation window; otherwise the newer release
    /// date leads, and the larger id breaks remaining ties. Without a
    /// tool-calling non-speech Model the vendor has no default.
    #[must_use]
    pub fn default_model_name(&self) -> Option<String> {
        let active = |model: &&CatalogModel| model.status.as_deref() != Some("deprecated");
        let mut candidates: Vec<&CatalogModel> = self
            .models
            .values()
            .filter(|model| {
                model.tool_call
                    && model.speech.is_none()
                    && realtime_dialog_kind_for_name(&model.id).is_none()
                    && active(model)
            })
            .collect();
        if candidates.is_empty() {
            candidates = self
                .models
                .values()
                .filter(|model| {
                    model.tool_call
                        && model.speech.is_none()
                        && realtime_dialog_kind_for_name(&model.id).is_none()
                })
                .collect();
        }
        let vendor = Some(self.id.as_str());
        candidates
            .into_iter()
            .max_by(|left, right| {
                compare_default_models(
                    vendor,
                    &DefaultModelCandidate {
                        id: &left.id,
                        display_name: Some(&left.name),
                        release_date: left.release_date.as_deref(),
                        reads_images: left.reads_images,
                    },
                    &DefaultModelCandidate {
                        id: &right.id,
                        display_name: Some(&right.name),
                        release_date: right.release_date.as_deref(),
                        reads_images: right.reads_images,
                    },
                )
            })
            .map(|model| model.id.clone())
    }
}

/// One Model's inputs to a Provider's default choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultModelCandidate<'a> {
    /// The Model id the Provider expects.
    pub id: &'a str,
    /// The Model's display name, when it differs from the id.
    pub display_name: Option<&'a str>,
    /// The day the vendor released the Model, when the catalog names one.
    pub release_date: Option<&'a str>,
    /// Whether the Model reads images as input.
    pub reads_images: bool,
}

/// Orders two Models for a Provider's default slot; the greater one wins.
///
/// The policy follows the connect form's curated starts so a quick connect or
/// a CLI command does not land on a vertical or co-branded Model:
///
/// 1. A general Model leads a specialized or vertical one (`-legal`,
///    `-healthcare`, `moderation`, `safety`, `embedding`, `character`, ...).
/// 2. A known Chinese direct-connect vendor's own main line leads the partner
///    families it hosts: Volcengine's Seed leads the Kimi and GLM Models it
///    hosts, and Zhipu AI's GLM leads its hosted families.
/// 3. A mainline variant leads fast (`flash`, `lite`, `mini`, ...) and
///    experimental (`evolving`, `exp`, ...) variants.
/// 4. At the same tier, a Model that reads images leads a text-only Model only
///    when both release dates are missing or within 90 days of each other;
///    a clearly newer generation keeps its lead over an older image-reading
///    Model. The larger id breaks remaining ties. Callers compare only
///    tool-calling candidates, so an image-reading Model that calls tools
///    wins a tier within the same generation.
#[must_use]
pub fn compare_default_models(
    vendor: Option<&str>,
    left: &DefaultModelCandidate<'_>,
    right: &DefaultModelCandidate<'_>,
) -> Ordering {
    let left_label = default_model_label(left);
    let right_label = default_model_label(right);
    let rank = |label: &str| -> (u8, u8, u8) {
        (
            u8::from(is_specialized_model(label)),
            family_rank(vendor, label),
            model_tier(label),
        )
    };
    // A lower rank tuple is better, so reverse that part of the comparison.
    rank(&right_label)
        .cmp(&rank(&left_label))
        .then_with(|| compare_default_tie_breakers(left, right))
}

/// The widest release-date gap that still counts as one Model generation.
const SAME_GENERATION_WINDOW_DAYS: i64 = 90;

/// Orders two same-tier Models by generation, image support, date, and id.
///
/// Image support only breaks a tie inside one generation: a Model released
/// more than 90 days after an older vision Model is a newer generation and
/// keeps its lead instead of regressing to the older one. Two undated Models
/// count as the same generation.
fn compare_default_tie_breakers(
    left: &DefaultModelCandidate<'_>,
    right: &DefaultModelCandidate<'_>,
) -> Ordering {
    let same_generation = match (left.release_date, right.release_date) {
        (None, None) => true,
        (Some(left_date), Some(right_date)) => {
            match (release_date_days(left_date), release_date_days(right_date)) {
                (Some(left_days), Some(right_days)) => {
                    (left_days - right_days).abs() <= SAME_GENERATION_WINDOW_DAYS
                }
                _ => false,
            }
        }
        _ => false,
    };
    if same_generation {
        left.reads_images
            .cmp(&right.reads_images)
            .then_with(|| left.release_date.cmp(&right.release_date))
            .then_with(|| left.id.cmp(right.id))
    } else {
        left.release_date
            .cmp(&right.release_date)
            .then_with(|| left.id.cmp(right.id))
    }
}

/// Converts a `YYYY-MM-DD` or `YYYY-MM` release date to a day number.
///
/// Malformed dates yield `None` so the comparison falls back to the raw date
/// and id without treating the dates as one generation.
fn release_date_days(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year = parts.next()?.parse::<i64>().ok()?;
    let month = parts.next()?.parse::<i64>().ok()?;
    let day = match parts.next() {
        Some(day) => day.parse::<i64>().ok()?,
        None => 1,
    };
    if parts.next().is_some()
        || !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let month_index = usize::try_from(month - 1).ok()?;
    if day > i64::from(month_lengths[month_index]) {
        return None;
    }
    let previous_year = year - 1;
    let mut days = 365 * previous_year + previous_year.div_euclid(4)
        - previous_year.div_euclid(100)
        + previous_year.div_euclid(400);
    for length in &month_lengths[..month_index] {
        days += i64::from(*length);
    }
    Some(days + day - 1)
}

/// Returns the lowercased id and display name the default rules read.
fn default_model_label(candidate: &DefaultModelCandidate<'_>) -> String {
    format!(
        "{} {}",
        candidate.id,
        candidate.display_name.unwrap_or_default()
    )
    .to_ascii_lowercase()
}

/// The families a known Chinese direct-connect vendor leads with, in order.
///
/// A vendor's own leading families come first; partner families it hosts stay
/// available but rank after them. This keeps Volcengine on Seed/DeepSeek
/// rather than the newest Kimi entry it hosts. Vendors not named here rank
/// only by tier, release date, images, and id.
const VENDOR_FAMILY_ORDER: &[(&str, &[&str])] = &[
    ("alibaba", &["qwen", "deepseek", "kimi", "glm"]),
    ("alibaba-cn", &["qwen", "deepseek", "kimi", "glm"]),
    ("deepseek", &["deepseek"]),
    ("minimax", &["minimax"]),
    ("minimax-cn", &["minimax"]),
    ("moonshotai", &["kimi"]),
    ("moonshotai-cn", &["kimi"]),
    (
        "siliconflow",
        &["deepseek", "qwen", "glm", "kimi", "minimax", "step"],
    ),
    (
        "siliconflow-cn",
        &["deepseek", "qwen", "glm", "kimi", "minimax", "step"],
    ),
    ("stepfun", &["step"]),
    (
        "tencent-tokenhub",
        &["hunyuan", "deepseek", "kimi", "glm", "minimax", "step"],
    ),
    ("volcengine", &["seed", "deepseek", "glm", "kimi"]),
    ("zai", &["glm", "deepseek", "kimi"]),
    ("zhipuai", &["glm", "deepseek", "kimi"]),
];

/// Keywords that name a vertical, utility, or partner-specialized Model.
const SPECIALIZED_MARKERS: &[&str] = &[
    "legal",
    "moderation",
    "safety",
    "guardrail",
    "guard",
    "embedding",
    "embed",
    "rerank",
    "tts",
    "asr",
    "audio",
    "ocr",
    "math",
    "intent-detect",
    "deep-research",
    "character",
    "healthcare",
    "medical",
    "clinical",
    "finance",
    "financial",
    "insurance",
    "tax",
];

/// Variants that are fast rather than a vendor's main line.
const FAST_MARKERS: &[&str] = &[
    "flash",
    "flashx",
    "lite",
    "mini",
    "air",
    "small",
    "turbo",
    "highspeed",
];

/// Variants that are experimental rather than a vendor's main line.
const EXPERIMENTAL_MARKERS: &[&str] = &["evolving", "experimental", "exp"];

/// Returns the family rank a label takes for one vendor; lower is better.
fn family_rank(vendor: Option<&str>, label: &str) -> u8 {
    let Some(vendor) = vendor else {
        return 0;
    };
    let vendor = vendor.trim();
    let Some((_, order)) = VENDOR_FAMILY_ORDER
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(vendor))
    else {
        return 0;
    };
    let rank = model_family(label)
        .and_then(|family| order.iter().position(|known| *known == family))
        .unwrap_or(order.len());
    u8::try_from(rank).unwrap_or(u8::MAX)
}

/// Returns the Model family a lowercased label names, when recognizable.
fn model_family(label: &str) -> Option<&'static str> {
    if label.contains("qwen") {
        Some("qwen")
    } else if label.contains("glm") {
        Some("glm")
    } else if label.contains("deepseek") {
        Some("deepseek")
    } else if label.contains("kimi") || label.contains("moonshot") {
        Some("kimi")
    } else if label.contains("doubao") || label.contains("seed") {
        Some("seed")
    } else if label.contains("minimax") {
        Some("minimax")
    } else if label.contains("step") {
        Some("step")
    } else if label.contains("hunyuan") || contains_hy_number(label) {
        Some("hunyuan")
    } else {
        None
    }
}

/// Returns whether a lowercased label names a Hunyuan Model such as `hy4`.
fn contains_hy_number(label: &str) -> bool {
    let bytes = label.as_bytes();
    bytes.windows(3).enumerate().any(|(index, window)| {
        window[0] == b'h'
            && window[1] == b'y'
            && window[2].is_ascii_digit()
            && (index == 0 || !bytes[index - 1].is_ascii_lowercase())
    })
}

/// Returns whether a lowercased label names a vertical or specialized Model.
fn is_specialized_model(label: &str) -> bool {
    SPECIALIZED_MARKERS
        .iter()
        .any(|marker| has_ascii_word(label, marker))
}

/// Returns whether a lowercased label carries one variant tier: mainline 0,
/// fast 1, or experimental 2.
fn model_tier(label: &str) -> u8 {
    if EXPERIMENTAL_MARKERS
        .iter()
        .any(|marker| has_ascii_word(label, marker))
    {
        2
    } else if FAST_MARKERS
        .iter()
        .any(|marker| has_ascii_word(label, marker))
    {
        1
    } else {
        0
    }
}

/// Returns whether a lowercased label carries `marker` as a whole ASCII
/// alphanumeric token, so `legal` matches `-legal` but not `legacy`.
fn has_ascii_word(label: &str, marker: &str) -> bool {
    label.match_indices(marker).any(|(index, _)| {
        let before = label[..index]
            .chars()
            .next_back()
            .is_none_or(|character| !character.is_ascii_alphanumeric());
        let after = label[index + marker.len()..]
            .chars()
            .next()
            .is_none_or(|character| !character.is_ascii_alphanumeric());
        before && after
    })
}

/// One Model the catalog knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModel {
    /// The model name the provider expects.
    pub id: String,
    /// The model's display name.
    pub name: String,
    /// Whether the Model can think before it answers.
    pub reasoning: bool,
    /// Whether the Model can call tools.
    pub tool_call: bool,
    /// Whether the Model reads images as input.
    pub reads_images: bool,
    /// The context window in tokens.
    pub context_limit: u32,
    /// Whether the wire entry stated a positive context limit.
    #[serde(default)]
    #[doc(hidden)]
    pub context_limit_stated: bool,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether the wire entry stated a positive output limit.
    #[serde(default)]
    #[doc(hidden)]
    pub max_output_stated: bool,
    /// The reasoning options the vendor names, kept raw so a connection can
    /// derive the values its protocol accepts.
    pub(crate) reasoning_options: Vec<WireReasoningOption>,
    /// The day the vendor released the Model, when the catalog names one.
    ///
    /// `default_model_name` ranks equal Models by it; the wire model drops the
    /// field otherwise, so it is kept beside the declared capabilities.
    pub release_date: Option<String>,
    /// The lifecycle status the catalog names, such as `deprecated`.
    #[serde(default)]
    pub status: Option<String>,
    /// Per-million-token pricing in micro-USD, when the catalog states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    /// The speech role this Model serves, when it is a speech-to-text or
    /// text-to-speech Model rather than a conversational one.
    #[serde(default)]
    pub speech: Option<SpeechRole>,
}

impl CatalogModel {
    /// Returns the thinking mapping this Model derives for a protocol.
    #[must_use]
    pub fn thinking_for(&self, protocol: ProviderProtocol) -> Option<Thinking> {
        thinking_mapping(self.reasoning, &self.reasoning_options, protocol)
    }

    /// Returns what this catalog entry declares for Auto review's cheapest
    /// effort control.
    ///
    /// `Thinking::defaults` and an `Off` entry with no API value mean "send no
    /// reasoning control", never "the Model accepts OpenAI's `none` effort".
    /// Only an explicit `effort` value list naming `none` authorizes sending
    /// `"none"`; a reasoning Model with no effort values at all is left
    /// unspecified so review omits the field instead of guessing.
    #[must_use]
    pub fn review_effort_support(&self, protocol: ProviderProtocol) -> ReviewEffortSupport {
        if protocol == ProviderProtocol::AnthropicMessages {
            return ReviewEffortSupport::Unspecified;
        }
        if !self.reasoning {
            // A custom mapping on a non-reasoning catalog Model still names
            // concrete levels; `review_thinking` handles `thinking: None`
            // before consulting this support value.
            return ReviewEffortSupport::Declared;
        }
        let mut explicit_none = false;
        let mut declared_effort = false;
        for option in &self.reasoning_options {
            if option.kind != "effort" {
                continue;
            }
            for value in &option.values {
                match value.as_str() {
                    "none" => explicit_none = true,
                    "minimal" | "low" | "medium" | "high" | "max" | "xhigh" => {
                        declared_effort = true;
                    }
                    _ => {}
                }
            }
        }
        if explicit_none {
            ReviewEffortSupport::ExplicitNone
        } else if declared_effort {
            ReviewEffortSupport::Declared
        } else {
            ReviewEffortSupport::Unspecified
        }
    }

    /// Builds a speech-only catalog entry with the shipped defaults.
    fn speech_entry(
        id: &str,
        name: &str,
        role: SpeechRole,
        context_limit: u32,
        max_output: u32,
        pricing: Option<ModelPricing>,
        release_date: Option<&str>,
    ) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            reasoning: false,
            tool_call: false,
            reads_images: false,
            context_limit,
            context_limit_stated: true,
            max_output,
            max_output_stated: true,
            reasoning_options: Vec::new(),
            release_date: release_date.map(str::to_owned),
            status: None,
            pricing,
            speech: Some(role),
        }
    }

    /// Builds a native realtime dialog catalog entry with the shipped rates.
    fn realtime_entry(
        id: &str,
        name: &str,
        pricing: ModelPricing,
        release_date: Option<&str>,
    ) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            reasoning: false,
            tool_call: false,
            reads_images: false,
            context_limit: 32_768,
            context_limit_stated: true,
            max_output: 4_096,
            max_output_stated: true,
            reasoning_options: Vec::new(),
            release_date: release_date.map(str::to_owned),
            status: None,
            pricing: Some(pricing),
            speech: None,
        }
    }
}

pub use neha::catalog::{CatalogRefresh, CatalogStatus};

/// Why a catalog fetch or cache write failed.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// The request to the catalog's address did not finish.
    #[error("cannot fetch the catalog at {url}: {source}")]
    Fetch {
        /// The address the request went to.
        url: String,
        /// Why the request failed.
        #[source]
        source: reqwest::Error,
    },
    /// The server answered with something this build cannot use.
    #[error("the catalog at {url} is unusable: {message}")]
    Invalid {
        /// The address the answer came from.
        url: String,
        /// What is wrong with the answer.
        message: String,
    },
    /// The cache file cannot be written.
    #[error("cannot write the catalog cache at {}: {message}", path.display())]
    Cache {
        /// The file or directory the write touched.
        path: PathBuf,
        /// Why the write failed.
        message: String,
    },
}

/// Names the stage a catalog refresh failed in, for logs.
fn catalog_error_kind(error: &CatalogError) -> &'static str {
    match error {
        CatalogError::Fetch { .. } => "fetch",
        CatalogError::Invalid { .. } => "invalid",
        CatalogError::Cache { .. } => "cache",
    }
}

/// The minimal catalog an ordinary test Space starts with.
///
/// The full models.dev seed is 6.85 MB and costs about 0.35 s to decompress
/// and parse in every test process. Most tests use the catalog only as a
/// fixture and need one connectable vendor; tests that assert the shipped
/// catalog's contents opt their [`CatalogStore`] into the full seed with
/// [`CatalogStore::use_full_seed_for_test`].
#[cfg(any(test, feature = "test-support"))]
mod test_seed {
    use std::sync::OnceLock;

    use super::Catalog;

    const MINIMAL_SEED: &str = r#"{
        "openai": {
            "id": "openai",
            "name": "OpenAI",
            "npm": "@ai-sdk/openai",
            "api": "https://api.openai.com/v1",
            "env": ["OPENAI_API_KEY"],
            "doc": "https://platform.openai.com/docs/models",
            "models": {
                "gpt-4o": {
                    "id": "gpt-4o",
                    "name": "GPT-4o",
                    "release_date": "2024-05-13",
                    "reasoning": false,
                    "tool_call": true,
                    "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "limit": {"context": 128000, "output": 16384}
                }
            }
        }
    }"#;

    static MINIMAL_CATALOG: OnceLock<std::sync::Arc<Catalog>> = OnceLock::new();

    pub(super) fn minimal() -> std::sync::Arc<Catalog> {
        MINIMAL_CATALOG
            .get_or_init(|| {
                std::sync::Arc::new(
                    Catalog::from_json(MINIMAL_SEED.as_bytes())
                        .expect("the minimal test catalog is valid"),
                )
            })
            .clone()
    }
}

/// Returns the seed catalog, parsed once per process.
fn seed(use_full: bool) -> Arc<Catalog> {
    #[cfg(any(test, feature = "test-support"))]
    if !use_full {
        return test_seed::minimal();
    }
    let _ = use_full;
    full_seed()
}

/// Returns the full shipped models.dev seed, parsed once per process.
fn full_seed() -> Arc<Catalog> {
    static SEED_CATALOG: OnceLock<Arc<Catalog>> = OnceLock::new();

    SEED_CATALOG
        .get_or_init(|| {
            let mut json = Vec::new();
            GzDecoder::new(SEED)
                .read_to_end(&mut json)
                .expect("the embedded catalog decompresses");
            Arc::new(Catalog::from_json(&json).expect("the embedded catalog is valid"))
        })
        .clone()
}

/// Returns how long a cache may stay fresh, or `None` when background refresh is off.
fn refresh_interval(config: &CatalogConfig) -> Option<u64> {
    (config.refresh_hours > 0).then_some(config.refresh_hours.saturating_mul(60 * 60))
}

/// Returns whether a cache last confirmed at `checked_at` needs a refresh.
fn is_due(config: &CatalogConfig, checked_at: i64, now: i64) -> bool {
    let Some(interval) = refresh_interval(config) else {
        return false;
    };

    age_seconds(now, checked_at) >= interval
}

/// Returns the instant a cache was last confirmed, tolerating an absent check.
fn last_checked(metadata: &CacheMetadata) -> i64 {
    if metadata.checked_at > 0 {
        metadata.checked_at
    } else {
        metadata.fetched_at
    }
}

/// Returns the whole seconds between `now` and `since`, saturating at zero.
fn age_seconds(now: i64, since: i64) -> u64 {
    u64::try_from(now.saturating_sub(since)).unwrap_or(0)
}

/// Returns the current time in unix seconds.
fn unix_now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Returns the mapping a Model derives for the protocol the Space speaks.
///
/// The connected protocol decides: Anthropic Messages takes a token budget,
/// so its default table stands whatever options the catalog names. An
/// effort-based protocol maps the exact effort values the vendor names, and
/// the cheapest reading of the catalog's silence is the protocol's default.
fn thinking_mapping(
    reasoning: bool,
    options: &[WireReasoningOption],
    protocol: ProviderProtocol,
) -> Option<Thinking> {
    if !reasoning {
        return None;
    }
    if protocol == ProviderProtocol::AnthropicMessages {
        return Some(Thinking::defaults(protocol));
    }
    let efforts: Vec<&str> = options
        .iter()
        .filter(|option| option.kind == "effort")
        .flat_map(|option| option.values.iter().map(String::as_str))
        .collect();
    if efforts.is_empty() && options.is_empty() {
        // The snapshot names no reasoning option: the protocol's own default
        // mapping is the only known answer.
        return Some(Thinking::defaults(protocol));
    }

    let mut levels = Vec::new();
    for (level, value) in [
        (ThinkingLevel::Minimal, "minimal"),
        (ThinkingLevel::Low, "low"),
        (ThinkingLevel::Medium, "medium"),
        (ThinkingLevel::High, "high"),
    ] {
        if efforts.contains(&value) {
            levels.push(neha::surface::ThinkingOption {
                level,
                api: Some(ThinkingApi::Text(value.to_owned())),
            });
        }
    }
    // `xhigh` is the only value beyond `max` an OpenAI-style protocol names
    // for the top level; a catalog that names both keeps `max`.
    if efforts.contains(&"max") {
        levels.push(neha::surface::ThinkingOption {
            level: ThinkingLevel::Max,
            api: Some(ThinkingApi::Text("max".to_owned())),
        });
    } else if efforts.contains(&"xhigh") {
        levels.push(neha::surface::ThinkingOption {
            level: ThinkingLevel::Max,
            api: Some(ThinkingApi::Text("xhigh".to_owned())),
        });
    }
    if levels.is_empty() {
        // An explicit option list with no value this build can spell names no
        // level: `none` is not the same request as sending nothing.
        return Some(Thinking { levels });
    }
    levels.insert(
        0,
        neha::surface::ThinkingOption {
            level: ThinkingLevel::Off,
            api: None,
        },
    );

    Some(Thinking { levels })
}

/// The models.dev provider map, before it becomes the catalog.
#[derive(Debug, Deserialize)]
struct WireProvider {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    npm: String,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    /// Kept raw so one malformed model does not reject the whole catalog.
    models: BTreeMap<String, serde_json::Value>,
}

/// One provider's models on the wire.
#[derive(Debug, Deserialize)]
struct WireModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    modalities: Option<WireModalities>,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    tool_call: bool,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: WireLimit,
    #[serde(default)]
    reasoning_options: Vec<WireReasoningOption>,
    #[serde(default)]
    cost: Option<WireCost>,
}

impl WireModel {
    /// Turns one wire model into the catalog's Model.
    fn into_catalog_model(self, key: String, native_search_per_1k: Option<u64>) -> CatalogModel {
        let Self {
            id,
            name,
            kind,
            modalities,
            reasoning,
            tool_call,
            release_date,
            status,
            limit,
            reasoning_options,
            cost,
        } = self;
        let id = if id.is_empty() { key } else { id };
        let name = if name.is_empty() { id.clone() } else { name };
        let context_limit = limit.context.filter(|limit| *limit > 0);
        let max_output = limit.output.filter(|limit| *limit > 0);
        let speech = match kind
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("realtime") => None,
            Some(kind) => speech_role_for_listing_type(kind).or_else(|| speech_role_for_name(&id)),
            None => speech_role_for_name(&id),
        };
        let mut pricing = cost.and_then(WireCost::into_pricing);
        if speech.is_none()
            && let Some(rate) = native_search_per_1k
            && let Some(pricing) = pricing.as_mut()
        {
            pricing.web_search_per_1k = Some(rate);
        }

        CatalogModel {
            reasoning_options,
            id,
            name,
            reasoning,
            tool_call,
            reads_images: modalities
                .map(|modalities| modalities.input.iter().any(|kind| kind == "image"))
                .unwrap_or(false),
            context_limit: context_limit.unwrap_or(DEFAULT_CONTEXT_LIMIT),
            context_limit_stated: context_limit.is_some(),
            max_output: max_output.unwrap_or(DEFAULT_MAX_OUTPUT),
            max_output_stated: max_output.is_some(),
            release_date: release_date.filter(|date| !date.is_empty()),
            status: status.filter(|status| !status.is_empty()),
            pricing,
            speech,
        }
    }
}

/// Per-million-token USD pricing reported in the models.dev catalog.
#[derive(Debug, Default, Deserialize)]
struct WireCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
    #[serde(default)]
    cache_read: Option<f64>,
    #[serde(default)]
    cache_write: Option<f64>,
    #[serde(default)]
    reasoning: Option<f64>,
    #[serde(default)]
    context_over_200k: Option<WireTierCost>,
}

#[derive(Debug, Default, Deserialize)]
struct WireTierCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
    #[serde(default)]
    cache_read: Option<f64>,
    #[serde(default)]
    cache_write: Option<f64>,
}

impl WireCost {
    fn into_pricing(self) -> Option<ModelPricing> {
        let input = usd_f64_to_micro_usd(self.input?)?;
        let output = usd_f64_to_micro_usd(self.output?)?;
        let cache_read = self.cache_read.and_then(usd_f64_to_micro_usd);
        let cache_write = self.cache_write.and_then(usd_f64_to_micro_usd);
        let reasoning = self.reasoning.and_then(usd_f64_to_micro_usd);
        let context_over_200k = self.context_over_200k.and_then(|tier| {
            let tier_input = usd_f64_to_micro_usd(tier.input?)?;
            let tier_output = usd_f64_to_micro_usd(tier.output?)?;
            Some(Box::new(TierPricing {
                input: tier_input,
                output: tier_output,
                cache_read: tier.cache_read.and_then(usd_f64_to_micro_usd),
                cache_write: tier.cache_write.and_then(usd_f64_to_micro_usd),
            }))
        });
        Some(ModelPricing {
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            context_over_200k,
            audio_input_per_minute: None,
            tts_per_million_chars: None,
            web_search_per_1k: None,
            realtime: None,
        })
    }
}

/// The input and output kinds one model accepts on the wire.
#[derive(Debug, Default, Deserialize)]
struct WireModalities {
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)]
    output: Vec<String>,
}

/// One model's limits on the wire; an absent limit is zero here.
#[derive(Debug, Default, Deserialize)]
struct WireLimit {
    #[serde(default)]
    context: Option<u32>,
    #[serde(default)]
    output: Option<u32>,
}

/// One reasoning option on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WireReasoningOption {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    values: Vec<String>,
}

mod lookup;
pub use lookup::{
    CatalogLookup, CatalogModelSearchHit, base_model_id, normalized_model_id, normalized_tail_id,
    strict_majority, strip_model_prefix_and_route, tolerant_limit_consensus,
};

#[cfg(test)]
mod tests;
