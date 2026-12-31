use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{
    Catalog, CatalogCache, CatalogConfig, CatalogStore, DEFAULT_URL, WireReasoningOption, is_due,
    thinking_mapping,
};
use neha::model::SpeechRole;
use neha::surface::{
    ProviderProtocol, ReviewEffortSupport, Thinking, ThinkingApi, ThinkingLevel, review_thinking,
};
use neha::usage::ModelPricing;

fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    (dir, root)
}

fn config(url: &str) -> CatalogConfig {
    CatalogConfig {
        url: url.to_owned(),
        refresh_hours: 24,
    }
}

fn open(root: &Path, config: &CatalogConfig) -> CatalogStore {
    CatalogStore::open(root, config, neha_net::net::SecurityPolicy::default())
}

fn catalog_from(document: &str) -> Catalog {
    Catalog::from_json(document.as_bytes()).unwrap()
}

#[test]
fn native_search_pricing_defaults_follow_the_vendor_cost_class() {
    let catalog = catalog_from(
        r#"{
            "openai": {"id":"openai","npm":"@ai-sdk/openai","models":{
                "gpt-5":{"id":"gpt-5","cost":{"input":1,"output":2}}
            }},
            "anthropic": {"id":"anthropic","npm":"@ai-sdk/anthropic","models":{
                "claude":{"id":"claude","cost":{"input":1,"output":2}}
            }},
            "deepseek": {"id":"deepseek","npm":"@ai-sdk/openai-compatible","models":{
                "deepseek-flash":{"id":"deepseek-flash","cost":{"input":1,"output":2}}
            }}
        }"#,
    );
    assert_eq!(
        catalog.provider("openai").unwrap().models["gpt-5"]
            .pricing
            .as_ref()
            .unwrap()
            .web_search_per_1k,
        Some(10_000_000)
    );
    assert_eq!(
        catalog.provider("anthropic").unwrap().models["claude"]
            .pricing
            .as_ref()
            .unwrap()
            .web_search_per_1k,
        Some(10_000_000)
    );
    assert_eq!(
        catalog.provider("deepseek").unwrap().models["deepseek-flash"]
            .pricing
            .as_ref()
            .unwrap()
            .web_search_per_1k,
        Some(0)
    );
}

/// What the fake models.dev server answers once.
#[derive(Clone)]
struct Reply {
    status: u16,
    etag: Option<String>,
    body: String,
}

impl Reply {
    fn ok(etag: &str, body: &str) -> Self {
        Self {
            status: 200,
            etag: Some(etag.to_owned()),
            body: body.to_owned(),
        }
    }

    fn answer(status: u16) -> Self {
        Self {
            status,
            etag: None,
            body: String::new(),
        }
    }

    fn not_modified() -> Self {
        Self::answer(304)
    }

    fn malformed() -> Self {
        Self {
            status: 200,
            etag: None,
            body: "this is not JSON".to_owned(),
        }
    }
}

#[derive(Clone)]
struct FakeState {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    requests: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Option<String>>>>,
}

async fn answer(State(state): State<FakeState>, headers: HeaderMap) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    state.seen.lock().unwrap().push(
        headers
            .get(IF_NONE_MATCH)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    );
    let reply = {
        let mut replies = state.replies.lock().unwrap();
        if replies.len() > 1 {
            replies.pop_front().unwrap()
        } else {
            replies[0].clone()
        }
    };
    let mut response = Response::builder().status(StatusCode::from_u16(reply.status).unwrap());
    if let Some(etag) = reply.etag {
        response = response.header(ETAG, etag);
    }

    response.body(Body::from(reply.body)).unwrap()
}

struct FakeServer {
    url: String,
    requests: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Option<String>>>>,
    task: JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fake_server(replies: Vec<Reply>) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let state = FakeState {
        replies: Arc::new(Mutex::new(replies.into())),
        requests: requests.clone(),
        seen: seen.clone(),
    };
    let app = Router::new()
        .route("/api.json", get(answer))
        .with_state(state);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    FakeServer {
        url: format!("http://{addr}/api.json"),
        requests,
        seen,
        task,
    }
}

fn fake_catalog() -> String {
    json!({
        "fake": {
            "id": "fake",
            "name": "Fake",
            "npm": "@ai-sdk/openai",
            "env": ["FAKE_API_KEY"],
            "models": {
                "fake-large": {
                    "id": "fake-large",
                    "name": "Fake Large",
                    "attachment": true,
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "high"]}
                    ],
                    "tool_call": true,
                    "release_date": "2025-01-01",
                    "limit": {"context": 200000, "output": 32000}
                }
            }
        }
    })
    .to_string()
}

#[tokio::test]
async fn shipped_seed_invariants() {
    let (_dir, root) = home();
    let store = open(&root, &config("http://127.0.0.1:9/api.json")).with_full_seed_for_test();

    let catalog = store.catalog().await.unwrap();
    assert!(
        Arc::ptr_eq(&catalog, &store.catalog().await.unwrap()),
        "the parsed catalog is kept in memory"
    );

    assert!(
        catalog.provider_count() > 300,
        "{}",
        catalog.provider_count()
    );
    assert!(catalog.model_count() > 10_000, "{}", catalog.model_count());
    assert!(catalog.provider("openai").is_some());
    assert!(
        !root.join("catalog").join("catalog.json").exists(),
        "reading the seed must not write a cache"
    );

    let status = store.status().await.unwrap();
    assert!(status.builtin);
    assert_eq!(status.source, "builtin");
    assert!(!status.stale);
    assert_eq!(status.etag, None);
    assert_eq!(status.fetched_at, None);
    assert_eq!(status.checked_at, None);
    assert_eq!(status.age_seconds, None);
    assert_eq!(status.provider_count, catalog.provider_count());
    assert_eq!(status.model_count, catalog.model_count());
    assert!(Path::new(&status.cache_path).ends_with("catalog/catalog.json"));

    assert_shipped_seed_protocol_gate(&catalog);
    assert_shipped_seed_thinking_levels(&catalog);
    assert_shipped_seed_review_thinking(&catalog);
    assert_shipped_seed_speech_defaults(&catalog);
    assert_shipped_seed_search_excludes_speech(&catalog);
    assert_shipped_seed_defaults_avoid_verticals(&catalog);
    assert_shipped_seed_vendorless_lookup_and_search(&catalog);
}

#[tokio::test]
async fn a_memory_cache_neither_reads_nor_writes_a_local_file() {
    let (_dir, root) = home();
    let cache = root.join("catalog").join("catalog.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, b"not a catalog").unwrap();
    let server = fake_server(vec![Reply::ok("\"fake\"", &fake_catalog())]).await;
    let store = CatalogStore::with_cache(
        &config(&server.url),
        CatalogCache::Memory,
        neha_net::net::SecurityPolicy::default(),
    );

    assert!(store.status().await.unwrap().builtin);
    assert!(store.status().await.unwrap().cache_path.is_empty());
    store.refresh().await.unwrap();
    assert_eq!(std::fs::read(&cache).unwrap(), b"not a catalog");
}

fn assert_shipped_seed_protocol_gate(catalog: &Catalog) {
    let openai = catalog.provider("openai").unwrap();
    assert_eq!(openai.protocol(), Some(ProviderProtocol::OpenAiResponses));
    assert_eq!(
        openai.base_url().as_deref(),
        Some("https://api.openai.com/v1")
    );

    let anthropic = catalog.provider("anthropic").unwrap();
    assert_eq!(
        anthropic.protocol(),
        Some(ProviderProtocol::AnthropicMessages)
    );
    assert_eq!(
        anthropic.base_url().as_deref(),
        Some("https://api.anthropic.com/v1")
    );

    let deepseek = catalog.provider("deepseek").unwrap();
    assert_eq!(deepseek.protocol(), Some(ProviderProtocol::ChatCompletions));
    assert_eq!(
        deepseek.base_url().as_deref(),
        Some("https://api.deepseek.com"),
        "a catalog address is used verbatim"
    );

    let google = catalog.provider("google").unwrap();
    assert_eq!(google.protocol(), None);
    assert_eq!(google.base_url(), None);
    assert!(catalog.provider("no-such-vendor").is_none());
}

fn assert_shipped_seed_thinking_levels(catalog: &Catalog) {
    let openai = catalog.provider("openai").unwrap();

    let pro = &openai.models["gpt-5.2-pro"];
    let pro_thinking = pro.thinking_for(ProviderProtocol::OpenAiResponses).unwrap();
    assert_eq!(
        pro_thinking.levels(),
        [
            ThinkingLevel::Off,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max
        ],
        "xhigh is the top level when the catalog names no max"
    );
    assert_eq!(
        pro_thinking.api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Text("xhigh".to_owned())))
    );
    let five = &openai.models["gpt-5.1"];
    let five_thinking = five
        .thinking_for(ProviderProtocol::OpenAiResponses)
        .unwrap();
    assert_eq!(
        five_thinking.levels(),
        [
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High
        ],
        "none has no exact level and is not offered as Minimal"
    );
    assert_eq!(
        five_thinking.api_for(ThinkingLevel::Minimal),
        None,
        "a level the options do not name is not accepted"
    );

    let anthropic = catalog.provider("anthropic").unwrap();
    let claude = &anthropic.models["claude-sonnet-5"];
    assert_eq!(
        claude.thinking_for(ProviderProtocol::AnthropicMessages),
        Some(Thinking::defaults(ProviderProtocol::AnthropicMessages)),
        "Anthropic Messages reads the protocol's budget table"
    );

    // `attachment` says a file can be attached, not that it is an image.
    let pdf = &catalog.provider("nano-gpt").unwrap().models["qwen/qwen3-32b"];
    assert!(!pdf.reads_images);
    assert!(pdf.tool_call);
    assert!(openai.models["gpt-4.1"].reads_images);
}

fn assert_shipped_seed_review_thinking(catalog: &Catalog) {
    let control = |vendor: &str, model: &str, protocol: ProviderProtocol| {
        let lookup = catalog
            .lookup_model(Some(vendor), model, protocol)
            .unwrap_or_else(|| panic!("the shipped catalog names {vendor}/{model}"));
        let resolved = review_thinking(
            protocol,
            lookup.thinking.as_ref(),
            lookup.review_effort_support,
        );
        (lookup.review_effort_support, resolved)
    };

    let (support, resolved) = control("openai", "gpt-4o", ProviderProtocol::ChatCompletions);
    assert_eq!(support, ReviewEffortSupport::Declared);
    assert_eq!(resolved.effort, None);
    assert!(!resolved.thinking_required);

    let (support, resolved) = control("openai", "gpt-5-mini", ProviderProtocol::ChatCompletions);
    assert_eq!(support, ReviewEffortSupport::Declared);
    assert_eq!(resolved.effort.as_deref(), Some("minimal"));
    assert!(resolved.thinking_required);

    for protocol in [
        ProviderProtocol::ChatCompletions,
        ProviderProtocol::OpenAiResponses,
    ] {
        let (support, resolved) = control("openai", "gpt-5.4", protocol);
        assert_eq!(support, ReviewEffortSupport::ExplicitNone);
        assert_eq!(resolved.effort.as_deref(), Some("none"));
        assert!(!resolved.thinking_required);
    }

    let (support, resolved) = control("openai", "o3", ProviderProtocol::ChatCompletions);
    assert_eq!(support, ReviewEffortSupport::Declared);
    assert_eq!(resolved.effort.as_deref(), Some("low"));
    assert!(resolved.thinking_required);

    let (support, resolved) = control("openai", "gpt-5-pro", ProviderProtocol::ChatCompletions);
    assert_eq!(support, ReviewEffortSupport::Declared);
    assert_eq!(resolved.effort.as_deref(), Some("high"));
    assert!(resolved.thinking_required);

    let (support, resolved) = control(
        "deepseek",
        "deepseek-v4-pro",
        ProviderProtocol::ChatCompletions,
    );
    assert_eq!(support, ReviewEffortSupport::Declared);
    assert_eq!(resolved.effort.as_deref(), Some("low"));
    assert!(resolved.thinking_required);

    let (_, resolved) = control(
        "anthropic",
        "claude-sonnet-4-6",
        ProviderProtocol::AnthropicMessages,
    );
    assert_eq!(resolved.effort, None);
    assert_eq!(resolved.label, "off");
    assert!(!resolved.thinking_required);

    let (support, resolved) = control(
        "openrouter",
        "deepseek/deepseek-r1-0528",
        ProviderProtocol::ChatCompletions,
    );
    assert_eq!(support, ReviewEffortSupport::Unspecified);
    assert_eq!(resolved.effort, None);
    assert!(resolved.thinking_required);
}

#[test]
fn speech_roles_follow_the_wire_type_or_the_model_name() {
    let catalog = catalog_from(
        r#"{
            "vendor": {
                "id": "vendor",
                "name": "Vendor",
                "npm": "@ai-sdk/openai",
                "env": ["VENDOR_API_KEY"],
                "models": {
                    "typed-transcribe": {"id": "typed-transcribe", "type": "transcription", "name": "Typed Transcribe"},
                    "typed-speech": {"id": "typed-speech", "type": "speech", "name": "Typed Speech"},
                    "typed-tts": {"id": "typed-tts", "type": "tts", "name": "Typed TTS"},
                    "typed-stt": {"id": "typed-stt", "type": "stt", "name": "Typed STT"},
                    "realtime-whisper": {"id": "realtime-whisper", "type": "realtime", "name": "Realtime Whisper"},
                    "typed-chat-tts": {"id": "typed-chat-tts", "type": "chat", "name": "TTS"},
                    "named-asr": {"id": "qwen3-asr-flash", "name": "Qwen3-ASR"},
                    "named-tts": {"id": "gpt-4o-mini-tts", "name": "GPT-4o mini TTS"},
                    "plain-chat": {"id": "gpt-4o", "name": "GPT-4o", "tool_call": true}
                }
            }
        }"#,
    );
    let models = &catalog.provider("vendor").unwrap().models;
    assert_eq!(
        models["typed-transcribe"].speech,
        Some(SpeechRole::Transcribe)
    );
    assert_eq!(models["typed-speech"].speech, Some(SpeechRole::Synthesize));
    assert_eq!(models["typed-tts"].speech, Some(SpeechRole::Synthesize));
    assert_eq!(models["typed-stt"].speech, Some(SpeechRole::Transcribe));
    assert_eq!(
        models["realtime-whisper"].speech, None,
        "an explicit realtime type is not a batch speech role"
    );
    assert_eq!(
        models["typed-chat-tts"].speech,
        Some(SpeechRole::Synthesize)
    );
    assert_eq!(
        models["qwen3-asr-flash"].speech,
        Some(SpeechRole::Transcribe)
    );
    assert_eq!(
        models["gpt-4o-mini-tts"].speech,
        Some(SpeechRole::Synthesize)
    );
    assert_eq!(models["gpt-4o"].speech, None);
}

fn assert_shipped_seed_speech_defaults(catalog: &Catalog) {
    let openai = catalog.provider("openai").unwrap();
    let transcribe = &openai.models["gpt-4o-transcribe"];
    assert_eq!(transcribe.name, "GPT-4o Transcribe");
    assert_eq!(transcribe.speech, Some(SpeechRole::Transcribe));
    assert_eq!(
        transcribe.pricing.as_ref().map(|p| (p.input, p.output)),
        Some((2_500_000, 10_000_000))
    );
    assert!(!transcribe.tool_call);
    let mini = &openai.models["gpt-4o-mini-transcribe"];
    assert_eq!(mini.speech, Some(SpeechRole::Transcribe));
    assert_eq!(
        mini.pricing.as_ref().map(|p| (p.input, p.output)),
        Some((1_250_000, 5_000_000))
    );
    let whisper = &openai.models["whisper-1"];
    assert_eq!(whisper.speech, Some(SpeechRole::Transcribe));
    let whisper_pricing = whisper.pricing.as_ref().unwrap();
    assert_eq!(whisper_pricing.audio_input_per_minute, Some(6_000));
    assert_eq!(whisper_pricing.calculate_audio_input(60_000), 6_000);

    // OpenAI's text-to-speech Models bill by input character, in the order
    // the speech route prefers them: the mini Model first, then the tts-1
    // pair by quality.
    for (id, name, rate) in [
        ("gpt-4o-mini-tts", "GPT-4o mini TTS", 16_000_000u64),
        ("tts-1", "TTS-1", 15_000_000),
        ("tts-1-hd", "TTS-1 HD", 30_000_000),
    ] {
        let tts = &openai.models[id];
        assert_eq!(tts.name, name, "{id}");
        assert_eq!(tts.speech, Some(SpeechRole::Synthesize), "{id}");
        assert!(!tts.tool_call && !tts.reasoning, "{id}");
        let pricing = tts
            .pricing
            .as_ref()
            .unwrap_or_else(|| panic!("{id} pricing"));
        assert_eq!((pricing.input, pricing.output), (0, 0), "{id}");
        assert_eq!(pricing.tts_per_million_chars, Some(rate), "{id}");
        assert_eq!(pricing.calculate_tts_characters(1_000_000), rate, "{id}");
    }
    assert_eq!(
        openai.default_model_name().as_deref(),
        Some("gpt-6.2-sol"),
        "transcription and synthesis entries never become the Provider's chat default"
    );

    let siliconflow = catalog.provider("siliconflow").unwrap();
    let sense = &siliconflow.models["FunAudioLLM/SenseVoiceSmall"];
    assert_eq!(sense.name, "SenseVoice Small");
    assert_eq!(sense.speech, Some(SpeechRole::Transcribe));
    assert!(sense.pricing.as_ref().unwrap().is_free());

    let groq = catalog.provider("groq").unwrap();
    for model in ["whisper-large-v3-turbo", "whisper-large-v3"] {
        assert_eq!(
            groq.models[model].speech,
            Some(SpeechRole::Transcribe),
            "groq {model}"
        );
    }
    for vendor in ["alibaba", "alibaba-cn"] {
        let alibaba = catalog.provider(vendor).unwrap();
        assert_eq!(
            alibaba.models["qwen3-asr-flash"].speech,
            Some(SpeechRole::Transcribe),
            "{vendor} qwen3-asr-flash"
        );
        let qwen = &alibaba.models["qwen3.5-omni-flash-realtime"];
        assert_eq!(qwen.speech, None);
        assert!(!qwen.tool_call);
        assert!(!qwen.reads_images);
        let pricing = qwen.pricing.as_ref().expect("Qwen-Omni realtime pricing");
        assert!(pricing.has_complete_realtime_pricing());
        assert!(
            !pricing.has_image_pricing(),
            "Qwen-Omni ships no image rate, so inspect_screen stays hidden"
        );
        let rates = pricing
            .realtime
            .as_deref()
            .expect("Qwen-Omni realtime rates");
        assert_eq!(rates.text_input_per_million, 550_000);
        assert_eq!(rates.text_output_per_million, 3_300_000);
        assert_eq!(rates.audio_input_per_million, 4_500_000);
        assert_eq!(rates.audio_output_per_million, 17_700_000);
        assert_eq!(rates.cached_text_input_per_million, None);
        assert_eq!(rates.image_input_per_million, None);
        assert_eq!(rates.cached_image_input_per_million, None);
        assert_ne!(
            alibaba.default_model_name().as_deref(),
            Some("qwen3.5-omni-flash-realtime")
        );
    }
    assert!(
        catalog
            .search_models(
                "qwen3.5 omni realtime",
                ProviderProtocol::ChatCompletions,
                10
            )
            .is_empty(),
        "a realtime dialog Model never appears in catalog search"
    );

    // Native realtime dialog Models ship with fixed realtime rates and never
    // become a chat default or a catalog search hit.
    for (id, name, text_in, text_out, audio_in, audio_out, cached_text, image_in, cached_image) in [
        (
            "gpt-realtime",
            "GPT-Realtime",
            4_000_000u64,
            16_000_000,
            32_000_000,
            64_000_000,
            400_000,
            5_000_000,
            500_000,
        ),
        (
            "gpt-realtime-mini",
            "GPT-Realtime mini",
            600_000,
            2_400_000,
            10_000_000,
            20_000_000,
            60_000,
            800_000,
            80_000,
        ),
    ] {
        let realtime = &openai.models[id];
        assert_eq!(realtime.name, name);
        assert_eq!(realtime.speech, None);
        assert!(!realtime.tool_call);
        let rates = realtime
            .pricing
            .as_ref()
            .and_then(|pricing| pricing.realtime.as_deref())
            .unwrap_or_else(|| panic!("{id} realtime rates"));
        assert_eq!(rates.text_input_per_million, text_in);
        assert_eq!(rates.text_output_per_million, text_out);
        assert_eq!(rates.audio_input_per_million, audio_in);
        assert_eq!(rates.audio_output_per_million, audio_out);
        assert_eq!(rates.cached_text_input_per_million, Some(cached_text));
        assert_eq!(rates.image_input_per_million, Some(image_in));
        assert_eq!(rates.cached_image_input_per_million, Some(cached_image));
        assert!(rates.has_image_pricing());
        assert!(
            realtime
                .pricing
                .as_ref()
                .is_some_and(ModelPricing::has_image_pricing),
            "{id} advertises inspect_screen"
        );
    }
    assert_ne!(openai.default_model_name().as_deref(), Some("gpt-realtime"));
    assert_ne!(
        openai.default_model_name().as_deref(),
        Some("gpt-realtime-mini")
    );
    assert!(
        catalog
            .search_models("gpt realtime", ProviderProtocol::OpenAiResponses, 10)
            .is_empty()
    );
}

#[test]
fn builtin_speech_defaults_preserve_existing_entries_and_own_cartesia() {
    let catalog = catalog_from(
        r#"{
            "openai": {
                "id": "openai",
                "name": "OpenAI",
                "npm": "@ai-sdk/openai",
                "env": [],
                "models": {
                    "gpt-4o-transcribe": {
                        "id": "gpt-4o-transcribe",
                        "type": "transcription",
                        "name": "Vendor Override",
                        "limit": {"context": 4096, "output": 512}
                    },
                    "tts-1": {
                        "id": "tts-1",
                        "type": "speech",
                        "name": "Vendor TTS"
                    }
                }
            }
        }"#,
    );
    let openai = catalog.provider("openai").unwrap();
    assert_eq!(openai.models["gpt-4o-transcribe"].name, "Vendor Override");
    assert_eq!(openai.models["gpt-4o-transcribe"].context_limit, 4096);
    assert_eq!(openai.models["tts-1"].name, "Vendor TTS");
    assert!(openai.models.contains_key("gpt-4o-mini-transcribe"));
    assert!(openai.models.contains_key("whisper-1"));
    assert!(openai.models.contains_key("gpt-4o-mini-tts"));
    assert!(openai.models.contains_key("tts-1-hd"));
    assert!(catalog.provider("siliconflow").is_none());
    assert!(catalog.provider("cartesia").is_some());
}

#[test]
fn cartesia_overlay_ships_a_fixed_speech_snapshot_and_price() {
    let catalog = catalog_from(
        r#"{
            "anchor": {
                "id": "anchor",
                "name": "Anchor",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://anchor.example/v1",
                "env": [],
                "models": {"chat": {"id": "chat", "tool_call": true}}
            }
        }"#,
    );
    let cartesia = catalog.provider("cartesia").expect("the Cartesia overlay");
    assert_eq!(cartesia.name, "Cartesia");
    assert_eq!(
        cartesia.base_url().as_deref(),
        Some("https://api.cartesia.ai")
    );
    assert!(cartesia.discovery_disabled());
    assert!(cartesia.supports_speech());
    assert!(!cartesia.selectable());
    assert_eq!(cartesia.default_model_name(), None);
    let model = cartesia
        .models
        .get("sonic-3.6-2026-08-27")
        .expect("the fixed Sonic snapshot");
    assert_eq!(model.speech, Some(SpeechRole::Synthesize));
    assert_eq!(model.context_limit, 4096);
    assert_eq!(model.max_output, 4096);
    assert_eq!(
        model
            .pricing
            .as_ref()
            .and_then(|pricing| pricing.tts_per_million_chars),
        Some(65_000_000)
    );
}

fn assert_shipped_seed_search_excludes_speech(catalog: &Catalog) {
    assert!(
        catalog
            .search_models("whisper", ProviderProtocol::OpenAiResponses, 10)
            .is_empty()
    );
    assert!(
        catalog
            .search_models("qwen3 asr", ProviderProtocol::OpenAiResponses, 10)
            .is_empty()
    );
    assert!(
        catalog
            .search_models("sensevoice", ProviderProtocol::OpenAiResponses, 10)
            .is_empty()
    );
    assert!(
        !catalog
            .search_models("gpt-4o", ProviderProtocol::OpenAiResponses, 10)
            .is_empty()
    );
}

#[test]
fn supports_speech_follows_the_connect_and_voice_rules() {
    let catalog = catalog_from(
        r#"{
            "voice": {
                "id": "voice",
                "name": "Voice",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://voice.example/v1",
                "env": ["VOICE_API_KEY"],
                "models": {
                    "chatter": {"id": "chatter", "tool_call": true},
                    "whisper-1": {"id": "whisper-1", "type": "transcription"}
                }
            },
            "unclassified": {
                "id": "unclassified",
                "name": "Unclassified",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://unclassified.example/v1",
                "env": [],
                "models": {
                    "chatter": {"id": "chatter", "tool_call": true},
                    "elevenlabs-v3": {"id": "elevenlabs-v3", "type": "speech"}
                }
            },
            "chat-only": {
                "id": "chat-only",
                "name": "Chat Only",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://chat.example/v1",
                "env": [],
                "models": {
                    "chatter": {"id": "chatter", "tool_call": true},
                    "chatter-pro": {"id": "chatter-pro", "tool_call": true}
                }
            },
            "speech-only": {
                "id": "speech-only",
                "name": "Speech Only",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://speech.example/v1",
                "env": [],
                "models": {
                    "whisper-1": {"id": "whisper-1", "type": "transcription"}
                }
            },
            "anthropic-voice": {
                "id": "anthropic-voice",
                "name": "Anthropic Voice",
                "npm": "@ai-sdk/anthropic",
                "api": "https://anthropic.example/v1",
                "env": [],
                "models": {
                    "chatter": {"id": "chatter", "tool_call": true},
                    "whisper-1": {"id": "whisper-1", "type": "transcription"}
                }
            }
        }"#,
    );
    let speech = |vendor: &str| {
        catalog
            .provider(vendor)
            .expect("the vendor exists")
            .supports_speech()
    };
    assert!(
        speech("voice"),
        "a connectable vendor with a real speech Model"
    );
    assert!(
        speech("unclassified"),
        "an explicit catalog speech type is enough; the name classifier is only a fallback"
    );
    assert!(
        !speech("chat-only"),
        "a vendor with only chat Models offers no voice"
    );
    assert!(
        speech("speech-only"),
        "a speech-only catalog vendor can be connected without a chat default"
    );
    assert!(
        !speech("anthropic-voice"),
        "the Anthropic Messages protocol serves no speech endpoint"
    );
}

#[test]
fn catalog_lookup_carries_explicit_speech_only_when_the_protocol_serves_it() {
    let catalog = catalog_from(
        r#"{
            "voice": {
                "id": "voice",
                "name": "Voice",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://voice.example/v1",
                "env": [],
                "models": {
                    "custom-voice": {"id": "custom-voice", "type": "transcription"}
                }
            }
        }"#,
    );
    let served = catalog
        .lookup_model(
            Some("voice"),
            "custom-voice",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the catalog entry matches");
    assert_eq!(served.speech, Some(SpeechRole::Transcribe));
    let gated = catalog
        .lookup_model(
            Some("voice"),
            "custom-voice",
            ProviderProtocol::AnthropicMessages,
        )
        .expect("the catalog entry matches");
    assert_eq!(
        gated.speech, None,
        "a protocol without speech endpoints gates the role"
    );
}

#[test]
fn a_missing_limit_falls_back_to_the_defaults() {
    let catalog = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "absent": {"id": "absent", "name": "Absent"},
                        "zero": {
                            "id": "zero",
                            "name": "Zero",
                            "limit": {"context": 0, "output": 0}
                        }
                    }
                }
            }"#,
    );

    let provider = catalog.provider("vendor").unwrap();
    assert_eq!(provider.models["absent"].context_limit, 128_000);
    assert_eq!(provider.models["absent"].max_output, 8_192);
    assert_eq!(provider.models["zero"].context_limit, 128_000);
    assert_eq!(provider.models["zero"].max_output, 8_192);
}

#[test]
fn malformed_models_are_skipped_individually() {
    let catalog = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "good": {
                            "id": "good",
                            "name": "Good",
                            "modalities": {"input": ["text", "image"]},
                            "limit": {"context": 200000, "output": 32000},
                            "future_field": {"ignored": true}
                        },
                        "bad-limit": {
                            "id": "bad-limit",
                            "limit": {"context": "large"}
                        },
                        "bad-shape": null
                    }
                },
                "empty": {
                    "id": "empty",
                    "name": "Empty",
                    "npm": "@ai-sdk/openai",
                    "models": {"bad": false}
                },
                "other": {
                    "id": "other",
                    "name": "Other",
                    "npm": "@ai-sdk/openai",
                    "models": {"only": {"id": "only", "name": "Only", "tool_call": true}}
                }
            }"#,
    );

    // The fixture's three Providers plus the Neha-owned Cartesia overlay.
    assert_eq!(catalog.provider_count(), 4);
    assert_eq!(catalog.model_count(), 3);
    let vendor = catalog.provider("vendor").unwrap();
    assert_eq!(
        vendor.models.keys().map(String::as_str).collect::<Vec<_>>(),
        ["good"]
    );
    let good = &vendor.models["good"];
    assert_eq!(good.name, "Good");
    assert_eq!(good.context_limit, 200_000);
    assert_eq!(good.max_output, 32_000);
    assert!(good.reads_images);
    assert!(catalog.provider("empty").unwrap().models.is_empty());
    assert_eq!(
        catalog.provider("other").unwrap().models["only"].name,
        "Only"
    );
}

#[test]
fn malformed_provider_data_still_rejects_the_catalog() {
    let error = Catalog::from_json(br#"{"vendor": {"models": []}}"#).unwrap_err();

    assert!(error.starts_with("it is not a provider map:"), "{error}");
}

#[test]
fn thinking_mappings_follow_the_reasoning_options_and_protocol() {
    let option = |kind: &str, values: &[&str]| WireReasoningOption {
        kind: kind.to_owned(),
        values: values.iter().map(|value| (*value).to_owned()).collect(),
    };
    let levels = |mapping: Option<Thinking>| {
        mapping
            .unwrap()
            .levels()
            .into_iter()
            .filter(|level| *level != ThinkingLevel::Off)
            .collect::<Vec<_>>()
    };
    let effort = ProviderProtocol::ChatCompletions;

    assert_eq!(
        thinking_mapping(false, &[option("effort", &["high"])], effort),
        None
    );
    assert_eq!(
        levels(thinking_mapping(true, &[], effort)),
        vec![
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max
        ],
        "an absent option list uses the protocol's defaults"
    );
    assert_eq!(
        levels(thinking_mapping(
            true,
            &[option(
                "effort",
                &[
                    "none", "minimal", "low", "medium", "high", "xhigh", "max", "default"
                ]
            )],
            effort
        )),
        vec![
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max
        ],
        "every representable effort value maps into the levels"
    );
    let top = thinking_mapping(
        true,
        &[option("effort", &["medium", "high", "xhigh"])],
        effort,
    )
    .unwrap();
    assert_eq!(
        top.levels(),
        [
            ThinkingLevel::Off,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max
        ]
    );
    assert_eq!(
        top.api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Text("xhigh".to_owned()))),
        "xhigh is the top level when the catalog names no max"
    );
    assert_eq!(
        levels(thinking_mapping(
            true,
            &[option("effort", &["none"])],
            effort
        )),
        Vec::new(),
        "an explicit list with no recognized value accepts no level"
    );
    assert_eq!(
        levels(thinking_mapping(
            true,
            &[option("effort", &["high", "low"])],
            effort
        )),
        [ThinkingLevel::Low, ThinkingLevel::High],
        "levels are ordered weakest first"
    );
    assert_eq!(
        levels(thinking_mapping(true, &[option("toggle", &[])], effort)),
        Vec::new(),
        "a toggle has no exact effort level"
    );
    assert_eq!(
        thinking_mapping(
            true,
            &[option("toggle", &[])],
            ProviderProtocol::AnthropicMessages
        ),
        Some(Thinking::defaults(ProviderProtocol::AnthropicMessages)),
        "Anthropic Messages takes the protocol's budget table"
    );
    assert_eq!(
        levels(thinking_mapping(
            true,
            &[option("toggle", &[]), option("effort", &["low"])],
            effort
        )),
        [ThinkingLevel::Low],
        "mixed options offer only the exact effort levels"
    );
}

#[test]
fn the_default_model_prefers_tools_and_the_newest_release() {
    let dated = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "newest-plain": {
                            "id": "newest-plain",
                            "name": "Newest Plain",
                            "release_date": "2026-01-01",
                            "tool_call": false
                        },
                        "older-tool": {
                            "id": "older-tool",
                            "name": "Older Tool",
                            "release_date": "2025-01-01",
                            "tool_call": true
                        },
                        "newer-tool": {
                            "id": "newer-tool",
                            "name": "Newer Tool",
                            "release_date": "2026-01-01",
                            "tool_call": true
                        },
                        "deprecated-tool": {
                            "id": "deprecated-tool",
                            "name": "Deprecated Tool",
                            "release_date": "2027-01-01",
                            "tool_call": true,
                            "status": "deprecated"
                        },
                        "undated-tool": {
                            "id": "undated-tool",
                            "name": "Undated Tool",
                            "tool_call": true
                        }
                    }
                }
            }"#,
    );
    assert_eq!(
        dated
            .provider("vendor")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("newer-tool")
    );

    let undated = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "alpha-tool": {"id": "alpha-tool", "tool_call": true},
                        "beta-tool": {"id": "beta-tool", "tool_call": true}
                    }
                }
            }"#,
    );
    assert_eq!(
        undated
            .provider("vendor")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("beta-tool"),
        "without release dates the latest id wins"
    );

    let plain = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "first": {"id": "first"},
                        "second": {"id": "second"}
                    }
                }
            }"#,
    );
    assert_eq!(
        plain
            .provider("vendor")
            .unwrap()
            .default_model_name()
            .as_deref(),
        None,
        "without a tool-calling Model the vendor has no default"
    );
}

#[test]
fn the_default_model_prefers_an_image_reading_model_at_the_same_tier() {
    let catalog = catalog_from(
        r#"{
                "vendor": {
                    "id": "vendor",
                    "name": "Vendor",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "chat-vision": {
                            "id": "chat-vision",
                            "name": "Chat Vision",
                            "release_date": "2026-01-01",
                            "tool_call": true,
                            "modalities": {"input": ["text", "image"]}
                        },
                        "chat-text": {
                            "id": "chat-text",
                            "name": "Chat Text",
                            "release_date": "2026-02-01",
                            "tool_call": true
                        },
                        "chat-vision-flash": {
                            "id": "chat-vision-flash",
                            "name": "Chat Vision Flash",
                            "release_date": "2026-03-01",
                            "tool_call": true,
                            "modalities": {"input": ["text", "image"]}
                        }
                    }
                }
            }"#,
    );

    assert_eq!(
        catalog
            .provider("vendor")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("chat-vision"),
        "image support breaks a same-tier tie before the release date, while a fast variant still ranks below the mainline"
    );
}

#[test]
fn the_default_model_prefers_images_only_within_one_generation() {
    fn candidate<'a>(
        id: &'a str,
        release_date: Option<&'a str>,
        reads_images: bool,
    ) -> super::DefaultModelCandidate<'a> {
        super::DefaultModelCandidate {
            id,
            display_name: None,
            release_date,
            reads_images,
        }
    }
    let compare = |left: (Option<&'static str>, bool), right: (Option<&'static str>, bool)| {
        super::compare_default_models(
            None,
            &candidate("model-a", left.0, left.1),
            &candidate("model-b", right.0, right.1),
        )
    };
    assert_eq!(
        compare((Some("2026-01-01"), true), (Some("2026-04-01"), false)),
        std::cmp::Ordering::Greater,
        "within 90 days the image-reading Model wins the same-generation tie"
    );
    assert_eq!(
        compare((Some("2025-12-31"), true), (Some("2026-04-01"), false)),
        std::cmp::Ordering::Less,
        "a Model released more than 90 days later is a newer generation"
    );
    assert_eq!(
        compare((None, true), (None, false)),
        std::cmp::Ordering::Greater,
        "two undated Models are compared by image support"
    );
    assert_eq!(
        compare((None, true), (Some("2026-01-01"), false)),
        std::cmp::Ordering::Less,
        "a dated Model leads an undated one without image tie-breaking"
    );
}

#[test]
fn the_default_model_avoids_vertical_and_cobranded_models() {
    let vertical = catalog_from(
        r#"{
                "zhipuai": {
                    "id": "zhipuai",
                    "name": "Zhipu AI",
                    "npm": "@ai-sdk/openai-compatible",
                    "env": [],
                    "models": {
                        "glm-5.3-flashx-legal": {
                            "id": "glm-5.3-flashx-legal",
                            "name": "GLM-5.3-FlashX-Legal",
                            "release_date": "2026-11-02",
                            "tool_call": true
                        },
                        "glm-5.3-flashx": {
                            "id": "glm-5.3-flashx",
                            "name": "GLM-5.3-FlashX",
                            "release_date": "2026-09-18",
                            "tool_call": true
                        },
                        "glm-5.3": {
                            "id": "glm-5.3",
                            "name": "GLM-5.3",
                            "release_date": "2026-08-14",
                            "tool_call": true
                        }
                    }
                },
                "openai": {
                    "id": "openai",
                    "name": "OpenAI",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {
                        "gpt-6.2-sol-healthcare": {
                            "id": "gpt-6.2-sol-healthcare",
                            "name": "GPT-6.2 Sol Healthcare",
                            "release_date": "2026-11-24",
                            "tool_call": true
                        },
                        "gpt-6.2-sol": {
                            "id": "gpt-6.2-sol",
                            "name": "GPT-6.2 Sol",
                            "release_date": "2026-11-17",
                            "tool_call": true
                        }
                    }
                },
                "volcengine": {
                    "id": "volcengine",
                    "name": "Volcengine Ark",
                    "npm": "@ai-sdk/openai-compatible",
                    "env": [],
                    "models": {
                        "kimi-k3-1-pro-261024": {
                            "id": "kimi-k3-1-pro-261024",
                            "name": "Kimi K3.1 Pro",
                            "release_date": "2026-10-23",
                            "tool_call": true
                        },
                        "deepseek-v4-pro-ga-260813": {
                            "id": "deepseek-v4-pro-ga-260813",
                            "name": "DeepSeek V4 Pro 0813",
                            "release_date": "2026-08-13",
                            "tool_call": true
                        },
                        "doubao-seed-2-1-pro-260915": {
                            "id": "doubao-seed-2-1-pro-260915",
                            "name": "Seed 2.1 Pro",
                            "release_date": "2026-06-23",
                            "modalities": {"input": ["text", "image"]},
                            "tool_call": true
                        },
                        "doubao-seed-2-1-pro-260628": {
                            "id": "doubao-seed-2-1-pro-260628",
                            "name": "Seed 2.1 Pro",
                            "release_date": "2026-06-23",
                            "tool_call": true
                        }
                    }
                },
                "gateway": {
                    "id": "gateway",
                    "name": "Gateway",
                    "npm": "@ai-sdk/openai-compatible",
                    "env": [],
                    "models": {
                        "model-legal": {
                            "id": "model-legal",
                            "name": "Model Legal",
                            "release_date": "2026-11-01",
                            "tool_call": true
                        },
                        "model-plain": {
                            "id": "model-plain",
                            "name": "Model Plain",
                            "release_date": "2026-10-01",
                            "tool_call": true
                        }
                    }
                }
            }"#,
    );

    assert_eq!(
        vertical
            .provider("zhipuai")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("glm-5.3"),
        "Zhipu AI leads with its GLM main line, not the legal vertical model"
    );
    assert_eq!(
        vertical
            .provider("openai")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("gpt-6.2-sol"),
        "OpenAI leads with its general model, not the healthcare vertical model"
    );
    assert_eq!(
        vertical
            .provider("volcengine")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("doubao-seed-2-1-pro-260915"),
        "Volcengine leads with Seed, not the newer hosted Kimi co-brand"
    );
    assert_eq!(
        vertical
            .provider("gateway")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("model-plain"),
        "an unknown vendor still avoids a vertical model"
    );
}

fn assert_shipped_seed_defaults_avoid_verticals(catalog: &Catalog) {
    for (vendor, expected, forbidden) in [
        // GLM-4.6V is eight months older than GLM-5.3, so the image
        // preference no longer pulls Zhipu AI back a generation; the
        // specialized legal variant still stays out.
        ("zhipuai", "glm-5.3", "legal"),
        ("zai", "glm-5.3", "legal"),
        ("openai", "gpt-6.2-sol", "healthcare"),
        ("volcengine", "doubao-seed-2-1-pro-260915", "kimi"),
        ("deepseek", "deepseek-v4-pro", "flash"),
        ("alibaba-cn", "qwen4-max", "glm"),
        ("moonshotai-cn", "kimi-k3.1-pro", "highspeed"),
        ("siliconflow-cn", "deepseek-ai/DeepSeek-V4-Pro", "flash"),
        ("minimax-cn", "MiniMax-M3", "flash"),
        ("stepfun", "step-5-preview", "flash"),
        ("tencent-tokenhub", "hy4", "flash"),
    ] {
        let chosen = catalog
            .provider(vendor)
            .unwrap_or_else(|| panic!("the seed names {vendor}"))
            .default_model_name()
            .unwrap_or_else(|| panic!("{vendor} names a default"));
        assert_eq!(chosen, expected, "{vendor} default");
        assert!(
            !chosen.contains(forbidden),
            "{vendor} default avoids {forbidden}: {chosen}"
        );
    }
}

#[test]
fn a_cache_without_models_has_no_default_model() {
    let catalog = catalog_from(
        r#"{
                "empty": {
                    "id": "empty",
                    "name": "Empty",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {}
                },
                "full": {
                    "id": "full",
                    "name": "Full",
                    "npm": "@ai-sdk/openai",
                    "env": [],
                    "models": {"only": {"id": "only", "tool_call": true}}
                }
            }"#,
    );

    assert_eq!(
        catalog.provider("empty").unwrap().default_model_name(),
        None
    );
    assert_eq!(
        catalog
            .provider("full")
            .unwrap()
            .default_model_name()
            .as_deref(),
        Some("only")
    );
}

#[test]
fn a_cache_is_due_after_its_refresh_interval() {
    let config = config(DEFAULT_URL);
    let now = 1_000_000;

    assert!(!is_due(&config, now, now));
    assert!(!is_due(&config, now - 86_399, now));
    assert!(is_due(&config, now - 86_400, now));

    let disabled = CatalogConfig {
        refresh_hours: 0,
        ..config
    };
    assert!(!is_due(&disabled, now - 10 * 86_400, now));
    assert!(!is_due(&disabled, now, now));
}

#[tokio::test]
async fn a_stale_cache_is_reported_as_stale() {
    let (_dir, root) = home();
    let server = fake_server(vec![Reply::ok("v1", &fake_catalog())]).await;
    let config = config(&server.url);
    let store = open(&root, &config);
    let written = store.refresh().await.unwrap();
    let cache_path = written.status.cache_path;
    let old = super::unix_now() - 2 * 24 * 60 * 60;
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
    envelope["fetched_at"] = json!(old);
    envelope["checked_at"] = json!(old);
    std::fs::write(&cache_path, serde_json::to_vec(&envelope).unwrap()).unwrap();

    let reopened = open(&root, &config);
    let status = reopened.status().await.unwrap();
    assert!(status.stale);
    assert!(status.age_seconds.unwrap() >= 2 * 24 * 60 * 60);
    assert_eq!(status.checked_at, Some(old));
    assert_eq!(status.provider_count, 2);

    let never = CatalogConfig {
        refresh_hours: 0,
        ..config
    };
    let reopened = open(&root, &never);
    assert!(
        !reopened.status().await.unwrap().stale,
        "zero hours disables staleness"
    );
}

#[tokio::test]
async fn a_refresh_writes_the_cache_and_reports_the_change() {
    let (_dir, root) = home();
    let server = fake_server(vec![Reply::ok("v1", &fake_catalog())]).await;
    let config = config(&server.url);
    let store = open(&root, &config);

    let refresh = store.refresh().await.unwrap();

    assert!(refresh.changed);
    assert!(!refresh.status.builtin);
    assert_eq!(refresh.status.source, server.url);
    assert_eq!(refresh.status.etag.as_deref(), Some("v1"));
    assert_eq!(refresh.status.provider_count, 2);
    assert_eq!(refresh.status.model_count, 2);
    assert!(refresh.status.fetched_at.is_some());
    assert_eq!(refresh.status.fetched_at, refresh.status.checked_at);
    assert!(refresh.status.age_seconds.unwrap() <= 5);
    assert!(!refresh.status.stale);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    assert_eq!(server.seen.lock().unwrap()[0], None);
    let cache_path = Path::new(&refresh.status.cache_path);
    assert!(cache_path.is_file());
    let envelope: serde_json::Value =
        serde_json::from_slice(&std::fs::read(cache_path).unwrap()).unwrap();
    assert_eq!(envelope["version"], json!(4));
    assert_eq!(envelope["source"], json!(server.url));
    assert_eq!(envelope["etag"], json!("v1"));

    let reopened = open(&root, &config);
    let cached = reopened.catalog().await.unwrap();
    assert_eq!(cached.provider_count(), 2);
    assert!(cached.provider("fake").is_some());
    let status = reopened.status().await.unwrap();
    assert!(!status.builtin);
    assert_eq!(status.source, server.url);
    assert_eq!(status.provider_count, 2);
    assert_eq!(status.model_count, 2);
    assert_eq!(status.fetched_at, refresh.status.fetched_at);
    assert_eq!(status.checked_at, refresh.status.checked_at);
}

#[tokio::test]
async fn a_not_modified_answer_keeps_the_cached_catalog() {
    let (_dir, root) = home();
    let server = fake_server(vec![
        Reply::ok("abc", &fake_catalog()),
        Reply::not_modified(),
    ])
    .await;
    let store = open(&root, &config(&server.url));

    let first = store.refresh().await.unwrap();
    let second = store.refresh().await.unwrap();

    assert!(!second.changed);
    assert_eq!(second.status.etag.as_deref(), Some("abc"));
    assert_eq!(second.status.provider_count, 2);
    assert!(second.status.checked_at >= first.status.checked_at);
    assert_eq!(
        server.seen.lock().unwrap()[1].as_deref(),
        Some("abc"),
        "the second request carries the cached entity tag"
    );
    assert_eq!(store.catalog().await.unwrap().provider_count(), 2);
}

#[tokio::test]
async fn a_failed_refresh_keeps_the_last_known_good_catalog() {
    let (_dir, root) = home();
    let server = fake_server(vec![
        Reply::ok("good", &fake_catalog()),
        Reply::answer(500),
        Reply::malformed(),
        Reply::ok("empty", "{}"),
        Reply::ok(
            "no-models",
            r#"{"fake": {"id": "fake", "npm": "@ai-sdk/openai", "env": [], "models": {}}}"#,
        ),
    ])
    .await;
    let store = open(&root, &config(&server.url));

    let first = store.refresh().await.unwrap();
    let cache_path = Path::new(&first.status.cache_path);
    let written = std::fs::read(cache_path).unwrap();

    for expected in ["500", "malformed", "empty map", "no models"] {
        let error = store.refresh().await.unwrap_err();
        assert!(
            matches!(error, super::CatalogError::Invalid { .. }),
            "{expected}: {error}"
        );
        assert_eq!(
            store.catalog().await.unwrap().provider_count(),
            2,
            "{expected}: the last good catalog is kept"
        );
        assert_eq!(
            std::fs::read(cache_path).unwrap(),
            written,
            "{expected}: the cache is not touched"
        );
        assert_eq!(
            store.status().await.unwrap().checked_at,
            first.status.checked_at,
            "{expected}: the cache metadata is not touched"
        );
    }
}

#[tokio::test]
async fn an_unusable_cache_falls_back_to_the_seed() {
    let (_dir, root) = home();
    let server = fake_server(vec![Reply::ok("v1", &fake_catalog())]).await;
    let config = config(&server.url);
    let store = open(&root, &config);
    let written = store.refresh().await.unwrap();
    let cache_path = written.status.cache_path.clone();
    let valid = std::fs::read(&cache_path).unwrap();

    std::fs::write(&cache_path, b"this is not a cache").unwrap();
    let store = open(&root, &config);
    let catalog = store.catalog().await.unwrap();
    assert!(catalog.provider("fake").is_none());
    assert!(catalog.provider("openai").is_some());
    assert!(store.status().await.unwrap().builtin);

    for unsupported_version in [3, 5] {
        let mut envelope: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        envelope["version"] = json!(unsupported_version);
        std::fs::write(&cache_path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        let store = open(&root, &config);
        let catalog = store.catalog().await.unwrap();
        assert!(catalog.provider("fake").is_none());
        assert!(catalog.provider("openai").is_some());
        assert!(store.status().await.unwrap().builtin);
    }

    std::fs::write(&cache_path, &valid).unwrap();
    let store = open(&root, &config);
    assert_eq!(store.catalog().await.unwrap().provider_count(), 2);
    assert!(!store.status().await.unwrap().builtin);
}

#[tokio::test]
async fn a_fresh_home_does_not_fetch_in_the_background() {
    let (_dir, root) = home();
    let server = fake_server(vec![Reply::ok("v1", &fake_catalog())]).await;
    let store = Arc::new(open(&root, &config(&server.url)));

    store.spawn_background().await.unwrap();

    assert_eq!(server.requests.load(Ordering::SeqCst), 0);
    assert!(!root.join("catalog").join("catalog.json").exists());
}

#[test]
fn tolerant_limit_consensus_clusters_decimal_and_binary_and_rejects_splits() {
    use super::tolerant_limit_consensus;

    assert_eq!(
        tolerant_limit_consensus([1_000_000, 1_048_576, 1_048_576]),
        Some(1_000_000)
    );
    assert_eq!(
        tolerant_limit_consensus([64_000, 64_000, 65_536, 65_536, 250_000]),
        Some(64_000)
    );
    // A single low outlier must not split a majority decimal/binary cluster.
    assert_eq!(
        tolerant_limit_consensus([979_000, 1_000_000, 1_000_000, 1_048_576, 1_048_576]),
        Some(1_000_000)
    );
    assert_eq!(
        tolerant_limit_consensus([196_000, 196_000, 200_000, 204_800, 204_800]),
        Some(196_000)
    );
    assert_eq!(tolerant_limit_consensus([32_768, 128_000]), None);
    assert_eq!(tolerant_limit_consensus(std::iter::empty::<u32>()), None);
}

fn assert_shipped_seed_vendorless_lookup_and_search(catalog: &Catalog) {
    for spelling in [
        "deepseek-v4.1-flash",
        "deepseek-ai/DeepSeek-V4.1-Flash",
        "deepseek/deepseek-v4.1-flash:free",
    ] {
        let hit = catalog
            .lookup_model(None, spelling, ProviderProtocol::OpenAiResponses)
            .unwrap_or_else(|| panic!("expected cross-vendor catalog match for {spelling}"));
        assert!(!hit.exact);
        assert_eq!(hit.context_limit, Some(1_000_000), "{spelling}");
        assert_eq!(hit.max_output, Some(384_000), "{spelling}");
        assert!(hit.reads_images, "{spelling}");
        assert!(hit.tools, "{spelling}");
        assert!(
            hit.thinking.as_ref().is_some_and(Thinking::is_thinking),
            "{spelling} should keep consensus thinking levels"
        );
        assert_eq!(hit.pricing, None, "cross-vendor never borrows pricing");
        assert_eq!(hit.status, None, "cross-vendor never borrows status");
    }

    // Decimal/binary split (64000 vs 65536) and prefixed catalog ids resolve cleanly.
    let qwen = catalog
        .lookup_model(None, "qwen3-coder-plus", ProviderProtocol::ChatCompletions)
        .expect("qwen3-coder-plus matches stripped prefix across catalog");
    assert_eq!(qwen.context_limit, Some(1_000_000));
    assert_eq!(qwen.max_output, Some(64_000));

    // Short canonical first-party ids (`o3`) and prefixed gateway ids resolve to first-party specs.
    let o3 = catalog
        .lookup_model(None, "o3", ProviderProtocol::OpenAiResponses)
        .expect("o3 resolves via openai first-party");
    assert_eq!(o3.vendor, "openai");
    assert!(o3.reads_images);
    let claude = catalog
        .lookup_model(
            None,
            "anthropic/claude-opus-4-6",
            ProviderProtocol::AnthropicMessages,
        )
        .expect("prefixed anthropic/claude-opus-4-6 prefers first-party anthropic");
    assert_eq!(claude.vendor, "anthropic");
    assert_eq!(claude.context_limit, Some(1_000_000));
    let gemini = catalog
        .lookup_model(
            None,
            "google/gemini-2.5-pro",
            ProviderProtocol::ChatCompletions,
        )
        .expect("prefixed google/gemini-2.5-pro prefers first-party google");
    assert_eq!(gemini.vendor, "google");
    assert_eq!(gemini.context_limit, Some(1_048_576));
    assert_eq!(gemini.max_output, Some(65_536));
    let grok = catalog
        .lookup_model(None, "x-ai/grok-4.7", ProviderProtocol::ChatCompletions)
        .expect("x-ai/grok-4.7 unifies unprefixed first-party and prefixed reseller entries");
    assert_eq!(grok.vendor, "xai");
    assert_eq!(grok.context_limit, Some(500_000));
    assert_eq!(grok.max_output, Some(500_000));

    // Generic router aliases must never match cross-vendor even when a preferred vendor missed.
    for placeholder in ["auto", "custom", "default", "fast", "m1"] {
        assert_eq!(
            catalog.lookup_model(None, placeholder, ProviderProtocol::OpenAiResponses),
            None,
            "{placeholder} must not hijack a custom alias"
        );
        assert_eq!(
            catalog.lookup_model(
                Some("openai"),
                placeholder,
                ProviderProtocol::OpenAiResponses
            ),
            None,
            "{placeholder} must not match cross-vendor after preferred vendor misses"
        );
    }

    // Search deduplicates and ranks deepseek-v4.1-flash without leaking pricing.
    let hits = catalog.search_models("deepseek v4.1 flash", ProviderProtocol::OpenAiResponses, 10);
    assert!(!hits.is_empty());
    let top = &hits[0];
    assert_eq!(super::normalized_tail_id(&top.id), "deepseek-v4-1-flash");
    assert_eq!(top.context_limit, Some(1_000_000));
    assert_eq!(top.max_output, Some(384_000));
    assert!(top.reads_images);
    assert!(top.thinking.as_ref().is_some_and(Thinking::is_thinking));
}
