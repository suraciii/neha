use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::response::IntoResponse;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use neha::surface::ProviderProtocol;
use neha::usage::ProviderScope;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::super::ws::Resampler16To24;
use super::{
    CosyVoiceRequest, CosyVoiceSession, RealtimeSttRequest, RealtimeSttSession,
    STT_AUDIO_QUEUE_CAPACITY, STT_CONTROL_RESERVE, STT_FINISH_RESERVE, SttCommand, SttDialect,
    SttEagerness, SttEvent, SttTurnDetection, TTS_CONTROL_RESERVE, TTS_TEXT_QUEUE_CAPACITY,
    TtsCommand, TtsEvent, default_cosyvoice_voice, stt_endpoint, stt_frame, tts_endpoint,
    turn_detection_settings,
};
use crate::{ModelClient, ModelError, TransportKind};

type Socket = WebSocketStream<TcpStream>;
type Shared = Arc<Mutex<Seen>>;

/// What the fake Provider saw: its handshake and every frame, in order.
#[derive(Debug, Default)]
struct Seen {
    uri: String,
    headers: BTreeMap<String, String>,
    frames: Vec<Value>,
    binary: Vec<u8>,
    pings: usize,
    closed: bool,
}

/// Starts one fake Provider WebSocket on loopback and returns the base URL a
/// request names and the handle to what it saw.
async fn fake_socket<F, Fut>(handler: F) -> (String, tokio::task::JoinHandle<Shared>)
where
    F: FnOnce(Socket, Shared) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Shared = Arc::new(Mutex::new(Seen::default()));
    let task = tokio::spawn({
        let seen = Arc::clone(&seen);
        async move {
            let (stream, _) = listener.accept().await.unwrap();
            let recorded = Arc::clone(&seen);
            let socket = tokio_tungstenite::accept_hdr_async(
                stream,
                move |request: &Request, response: Response| {
                    let mut seen = recorded.lock().unwrap();
                    seen.uri = request.uri().to_string();
                    seen.headers = request
                        .headers()
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.as_str().to_owned(),
                                value.to_str().unwrap_or_default().to_owned(),
                            )
                        })
                        .collect();
                    Ok(response)
                },
            )
            .await
            .unwrap();
            handler(socket, Arc::clone(&seen)).await;
            seen
        }
    });

    (format!("http://{addr}/v1"), task)
}

/// Reads the next frame as JSON and records it.
async fn next_json(socket: &mut Socket, seen: &Shared) -> Value {
    let message = socket
        .next()
        .await
        .expect("a frame")
        .expect("a clean frame");
    let Message::Text(text) = message else {
        panic!("expected a text frame, got {message:?}");
    };
    let value: Value = serde_json::from_str(text.as_str()).expect("a JSON frame");
    seen.lock().unwrap().frames.push(value.clone());
    value
}

/// Reads the next binary frame and records its bytes.
async fn next_binary(socket: &mut Socket, seen: &Shared) -> Vec<u8> {
    let message = socket
        .next()
        .await
        .expect("a frame")
        .expect("a clean frame");
    let Message::Binary(bytes) = message else {
        panic!("expected a binary frame, got {message:?}");
    };
    seen.lock().unwrap().binary.extend_from_slice(&bytes);
    bytes.to_vec()
}

/// Reads binary frames until at least `bytes` bytes arrived, returning what
/// this call read. The session may coalesce queued chunks into one frame.
async fn read_binary_at_least(socket: &mut Socket, seen: &Shared, bytes: usize) -> Vec<u8> {
    let mut audio = Vec::new();
    while audio.len() < bytes {
        audio.extend_from_slice(&next_binary(socket, seen).await);
    }
    audio
}

async fn send_json(socket: &mut Socket, frame: &Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

/// Reads until the client commits the utterance, recording every frame;
/// only audio may precede the commit.
async fn read_until_commit(socket: &mut Socket, seen: &Shared) {
    loop {
        let frame = next_json(socket, seen).await;
        match frame["type"].as_str() {
            Some("input_audio_buffer.append") => {}
            Some("input_audio_buffer.commit") => return,
            _ => panic!("only audio precedes the commit: {frame}"),
        }
    }
}

/// Closes the socket from the Provider's side and reads the client's echo.
async fn close_from_server(socket: &mut Socket) {
    socket.send(Message::Close(None)).await.unwrap();
    let _ = socket.next().await;
}

/// Reads until the client closes the socket, records every frame, and
/// completes the closing handshake.
async fn read_until_close(socket: &mut Socket, seen: &Shared) {
    while let Some(frame) = socket.next().await {
        match frame {
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(Message::Binary(bytes)) => seen.lock().unwrap().binary.extend_from_slice(&bytes),
            Ok(Message::Text(text)) => seen
                .lock()
                .unwrap()
                .frames
                .push(serde_json::from_str(text.as_str()).unwrap()),
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
        }
    }
    let _ = socket.close(None).await;
    seen.lock().unwrap().closed = true;
}

/// The next transcription event; a session that stays silent fails the test.
async fn next_stt(events: &mut mpsc::Receiver<SttEvent>) -> SttEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event in time")
        .expect("the session stays open")
}

async fn next_tts(events: &mut mpsc::Receiver<TtsEvent>) -> TtsEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event in time")
        .expect("the session stays open")
}

fn partial(event: SttEvent) -> String {
    match event {
        SttEvent::Partial(text) => text,
        other => panic!("expected a partial transcript, got {other:?}"),
    }
}

fn final_(event: SttEvent) -> (String, Option<u64>) {
    match event {
        SttEvent::Final { text, duration_ms } => (text, duration_ms),
        other => panic!("expected a final transcript, got {other:?}"),
    }
}

fn audio(event: TtsEvent) -> Vec<u8> {
    match event {
        TtsEvent::Audio(bytes) => bytes,
        other => panic!("expected audio, got {other:?}"),
    }
}

fn provider_stream(error: ModelError) -> String {
    match error {
        ModelError::ProviderStream { message, .. } => message,
        other => panic!("expected a provider stream error, got {other:?}"),
    }
}

fn sentence_started(event: TtsEvent) -> (u32, String) {
    match event {
        TtsEvent::SentenceStarted { index, text } => (index, text),
        other => panic!("expected a sentence start, got {other:?}"),
    }
}

fn sentence_ended(event: TtsEvent) -> (u32, String, Option<u64>) {
    match event {
        TtsEvent::SentenceEnded {
            index,
            text,
            characters,
        } => (index, text, characters),
        other => panic!("expected a sentence end, got {other:?}"),
    }
}

fn stt_request<'a>(base_url: &'a str, dialect: SttDialect) -> RealtimeSttRequest<'a> {
    RealtimeSttRequest {
        base_url,
        api_key: "sk-test",
        model: match dialect {
            SttDialect::OpenAi => "gpt-4o-transcribe",
            SttDialect::DashScopeQwen => "qwen3-asr-flash-realtime",
            SttDialect::DeepgramNova => "nova-3",
            SttDialect::DeepgramFlux => "flux-general-en",
        },
        provider: "fake",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        dialect,
        language: Some("en"),
        turn_detection: None,
    }
}

fn deepgram_request<'a>(base_url: &'a str) -> RealtimeSttRequest<'a> {
    RealtimeSttRequest {
        base_url,
        api_key: "sk-test",
        model: "nova-3",
        provider: "deepgram",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        dialect: SttDialect::DeepgramNova,
        language: Some("en-US"),
        turn_detection: None,
    }
}

fn flux_request<'a>(base_url: &'a str) -> RealtimeSttRequest<'a> {
    RealtimeSttRequest {
        base_url,
        api_key: "sk-test",
        model: "flux-general-en",
        provider: "deepgram",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        dialect: SttDialect::DeepgramFlux,
        language: None,
        turn_detection: None,
    }
}

fn tts_request<'a>(base_url: &'a str, voice: Option<&'a str>) -> CosyVoiceRequest<'a> {
    CosyVoiceRequest {
        base_url,
        api_key: "sk-test",
        model: "cosyvoice-v2",
        provider: "dashscope",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        voice,
        sample_rate: 24000,
    }
}

/// 100 ms of a 16 kHz ascending ramp, 3200 bytes.
fn ramp() -> Vec<u8> {
    (0..1600_i32)
        .flat_map(|sample| i16::try_from(sample * 7).unwrap().to_le_bytes())
        .collect()
}

/// The audio every append frame carried, decoded and concatenated.
fn appended_audio(seen: &Seen) -> Vec<u8> {
    seen.frames
        .iter()
        .filter(|frame| frame["type"] == "input_audio_buffer.append")
        .flat_map(|frame| STANDARD.decode(frame["audio"].as_str().unwrap()).unwrap())
        .collect()
}

/// Every DashScope Qwen client event carries a unique, non-empty `event_id`.
fn assert_unique_qwen_event_ids(seen: &Seen) {
    let mut ids = BTreeSet::new();
    for (index, frame) in seen.frames.iter().enumerate() {
        let id = frame["event_id"].as_str().unwrap_or_else(|| {
            panic!("DashScope client event {index} carries no event_id: {frame}")
        });
        assert!(!id.is_empty(), "event {index} has an empty event_id");
        assert!(
            ids.insert(id.to_owned()),
            "event {index} repeats event_id {id}"
        );
    }
}

fn i16_samples(bytes: &[u8]) -> Vec<i16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

/// Answers the client's `run-task` with `task-started` and returns the task id.
async fn start_task(socket: &mut Socket, seen: &Shared) -> String {
    let run = next_json(socket, seen).await;
    assert_eq!(run["header"]["action"], "run-task");
    let task_id = run["header"]["task_id"].as_str().unwrap().to_owned();
    send_json(
        socket,
        &json!({"header": {"event": "task-started", "task_id": task_id}}),
    )
    .await;
    task_id
}

/// A `result-generated` event: the Provider's `kind` of sentence `index`,
/// which read `text`; only some events report the task's usage.
fn generated(task_id: &str, kind: &str, index: u64, text: &str, characters: Option<u64>) -> Value {
    let mut payload = json!({
        "output": {"type": kind, "sentence": {"index": index}, "original_text": text},
    });
    if let Some(characters) = characters {
        payload["usage"] = json!({"characters": characters});
    }
    json!({
        "header": {"event": "result-generated", "task_id": task_id},
        "payload": payload,
    })
}

#[tokio::test]
async fn openai_transcription_session_speaks_the_realtime_protocol() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let config = next_json(&mut socket, &seen).await;
        assert_eq!(config["type"], "transcription_session.update");
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_1"}}),
        )
        .await;
        read_until_commit(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started", "audio_start_ms": 0}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "conversation.item.input_audio_transcription.delta", "delta": "hel"}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "item_1", "transcript": "hello"}),
        )
        .await;
        close_from_server(&mut socket).await;
        seen.lock().unwrap().closed = true;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    assert!(!session.is_closed());

    session.send_pcm16(&ramp());
    session.commit();
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    assert!(matches!(next_stt(events).await, SttEvent::SpeechStarted));
    assert_eq!(partial(next_stt(events).await), "hel");
    assert_eq!(
        final_(next_stt(events).await),
        ("hello".to_owned(), Some(100))
    );
    assert!(matches!(next_stt(events).await, SttEvent::Closed));
    assert!(session.is_closed());
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.uri, "/v1/realtime?intent=transcription");
    assert_eq!(seen.headers["authorization"], "Bearer sk-test");
    assert_eq!(seen.headers["openai-beta"], "realtime=v1");
    assert_eq!(
        seen.frames[0]["session"],
        json!({
            "input_audio_format": "pcm16",
            "input_audio_transcription": {"model": "gpt-4o-transcribe", "language": "en"},
            "turn_detection": null,
        })
    );
    assert_eq!(
        seen.frames.last().unwrap()["type"],
        "input_audio_buffer.commit",
        "the utterance ends with a commit"
    );
    // 100 ms of 16 kHz audio reaches the Provider as 24 kHz audio interpolated
    // between the input samples; the output reading past the last input
    // sample waits for the next chunk.
    let audio = appended_audio(&seen);
    assert_eq!(audio.len(), 2399 * 2);
    assert_eq!(&i16_samples(&audio)[..4], &[0, 5, 9, 14]);
    assert!(seen.closed, "the Provider's close ends the session");
}

#[tokio::test]
async fn dashscope_transcription_session_passes_16khz_through_and_finishes() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let config = next_json(&mut socket, &seen).await;
        assert_eq!(config["type"], "session.update");
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_1"}}),
        )
        .await;
        // The commit and the finish may arrive back to back; each is answered
        // in its turn.
        loop {
            let frame = next_json(&mut socket, &seen).await;
            match frame["type"].as_str() {
                Some("input_audio_buffer.append") => {}
                Some("input_audio_buffer.commit") => {
                    send_json(
                        &mut socket,
                        &json!({"type": "conversation.item.input_audio_transcription.text", "text": "你", "stash": "好"}),
                    )
                    .await;
                    send_json(
                        &mut socket,
                        &json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "你好"}),
                    )
                    .await;
                }
                Some("session.finish") => break,
                _ => panic!("unexpected frame: {frame}"),
            }
        }
        send_json(&mut socket, &json!({"type": "session.finished"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::DashScopeQwen))
        .await
        .unwrap();

    // An utterance arrives in arbitrary chunks, even one with an odd length.
    let ramp = ramp();
    session.send_pcm16(&ramp[..1333]);
    session.send_pcm16(&ramp[1333..]);
    session.commit();
    session.finish();
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    assert_eq!(partial(next_stt(events).await), "你好");
    assert_eq!(
        final_(next_stt(events).await),
        ("你好".to_owned(), Some(100))
    );
    assert!(matches!(next_stt(events).await, SttEvent::Closed));
    assert!(session.is_closed());
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/api-ws/v1/realtime?model=qwen3-asr-flash-realtime"
    );
    assert_eq!(seen.headers["authorization"], "Bearer sk-test");
    assert!(!seen.headers.contains_key("openai-beta"));
    assert_eq!(
        seen.frames[0]["session"],
        json!({
            "input_audio_format": "pcm",
            "sample_rate": 16000,
            "input_audio_transcription": {"language": "en"},
            "turn_detection": null,
        })
    );
    assert_eq!(appended_audio(&seen), ramp, "16 kHz audio is not resampled");
    assert_unique_qwen_event_ids(&seen);
    for kind in [
        "session.update",
        "input_audio_buffer.append",
        "input_audio_buffer.commit",
        "session.finish",
    ] {
        assert!(
            seen.frames.iter().any(|frame| frame["type"] == kind),
            "the session sends {kind}"
        );
    }
    assert!(seen.closed, "the finished session closes the socket");
}

#[tokio::test]
async fn a_session_without_a_language_leaves_the_field_off_the_wire() {
    for dialect in [SttDialect::OpenAi, SttDialect::DashScopeQwen] {
        let (base, task) = fake_socket(|mut socket, seen| async move {
            next_json(&mut socket, &seen).await;
            read_until_close(&mut socket, &seen).await;
        })
        .await;
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let mut request = stt_request(&base, dialect);
        request.language = None;
        let session = client.connect_realtime_stt(request).await.unwrap();
        drop(session);
        let seen = task.await.unwrap();
        let seen = seen.lock().unwrap();
        let transcription = &seen.frames[0]["session"]["input_audio_transcription"];
        assert!(
            transcription.get("language").is_none(),
            "{dialect:?} sent a language for None: {transcription}"
        );
        match dialect {
            SttDialect::OpenAi => assert_eq!(
                transcription["model"], "gpt-4o-transcribe",
                "the OpenAI transcription Model stays in the configuration"
            ),
            SttDialect::DashScopeQwen => assert_eq!(
                transcription,
                &json!({}),
                "the Qwen configuration carries no language field"
            ),
            SttDialect::DeepgramNova => {
                panic!("Deepgram sends no session transcription configuration")
            }
            SttDialect::DeepgramFlux => {
                panic!("Deepgram Flux sends no session transcription configuration")
            }
        }
        assert!(seen.closed);
    }
}

#[tokio::test]
async fn a_vad_session_configures_the_providers_turn_detection() {
    let cases = [
        (SttDialect::OpenAi, None, json!(null)),
        (
            SttDialect::OpenAi,
            Some(SttTurnDetection::SemanticVad {
                eagerness: SttEagerness::Auto,
            }),
            json!({"type": "semantic_vad", "eagerness": "auto"}),
        ),
        (
            SttDialect::OpenAi,
            Some(SttTurnDetection::ServerVad),
            json!({
                "type": "server_vad",
                "threshold": 0.5,
                "prefix_padding_ms": 300,
                "silence_duration_ms": 500,
            }),
        ),
        (SttDialect::DashScopeQwen, None, json!(null)),
        (
            SttDialect::DashScopeQwen,
            Some(SttTurnDetection::ServerVad),
            json!({
                "type": "server_vad",
                "threshold": 0.2,
                "silence_duration_ms": 400,
            }),
        ),
        (
            SttDialect::DashScopeQwen,
            Some(SttTurnDetection::SemanticVad {
                eagerness: SttEagerness::High,
            }),
            json!({
                "type": "server_vad",
                "threshold": 0.2,
                "silence_duration_ms": 400,
            }),
        ),
    ];
    for (dialect, detection, expected) in cases {
        let (base, task) = fake_socket(|mut socket, seen| async move {
            next_json(&mut socket, &seen).await;
            read_until_close(&mut socket, &seen).await;
        })
        .await;
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let mut request = stt_request(&base, dialect);
        request.turn_detection = detection;
        let session = client.connect_realtime_stt(request).await.unwrap();
        drop(session);
        let seen = task.await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.frames[0]["session"]["turn_detection"], expected,
            "{dialect:?} {detection:?}"
        );
        assert!(seen.closed);
    }
}

#[tokio::test]
async fn a_vad_session_ends_turns_without_commits_and_reports_duration() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let config = next_json(&mut socket, &seen).await;
        assert_eq!(
            config["session"]["turn_detection"],
            json!({"type": "semantic_vad", "eagerness": "auto"})
        );
        let frame = next_json(&mut socket, &seen).await;
        assert_eq!(
            frame["type"], "input_audio_buffer.append",
            "only audio precedes speech_started"
        );
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        let frame = next_json(&mut socket, &seen).await;
        assert_eq!(
            frame["type"], "input_audio_buffer.append",
            "only audio precedes speech_stopped"
        );
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_stopped"}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.delta",
                "delta": "hel",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "hello",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = stt_request(&base, SttDialect::OpenAi);
    request.turn_detection = Some(SttTurnDetection::SemanticVad {
        eagerness: SttEagerness::Auto,
    });
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    assert_eq!(partial(next_stt(session.events()).await), "hel");
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello".to_owned(), Some(200)),
        "the duration is the audio between speech_started and the final"
    );
    session.finish();
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(
        seen.frames
            .iter()
            .all(|frame| frame["type"] != "input_audio_buffer.commit"),
        "VAD mode never commits: {:?}",
        seen.frames
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn an_item_failure_is_nonfatal_in_vad_mode_and_fatal_manually() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let config = next_json(&mut socket, &seen).await;
        assert_eq!(
            config["session"]["turn_detection"],
            json!({"type": "semantic_vad", "eagerness": "auto"})
        );
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.failed",
                "error": {"message": "this item did not transcribe"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "recovered",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = stt_request(&base, SttDialect::OpenAi);
    request.turn_detection = Some(SttTurnDetection::SemanticVad {
        eagerness: SttEagerness::Auto,
    });
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::ItemFailed
    ));
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("recovered".to_owned(), Some(0))
    );
    assert!(
        !session.is_closed(),
        "a failed item leaves the VAD session open"
    );
    session.finish();
    drop(session);
    {
        let seen = task.await.unwrap();
        let seen = seen.lock().unwrap();
        assert!(
            seen.frames
                .iter()
                .all(|frame| frame["type"] != "input_audio_buffer.commit"),
            "VAD mode never commits: {:?}",
            seen.frames
        );
        assert!(seen.closed);
    }

    // Without turn detection an item failure keeps the old fatal fallback.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let config = next_json(&mut socket, &seen).await;
        assert_eq!(config["session"]["turn_detection"], json!(null));
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.failed",
                "error": {"message": "this item did not transcribe"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    match next_stt(session.events()).await {
        SttEvent::Error(error) => {
            assert_eq!(provider_stream(error), "this item did not transcribe");
        }
        other => panic!("expected a provider error, got {other:?}"),
    }
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    assert!(session.is_closed());
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.closed);
}

#[tokio::test]
async fn dropping_a_transcription_session_closes_its_socket() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let frame = next_json(&mut socket, &seen).await;
        assert_eq!(frame["type"], "transcription_session.update");
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    session.send_pcm16(&ramp());
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 2, "the configuration and one append");
    assert!(seen.closed, "dropping the session closes the socket");
}

#[tokio::test]
async fn a_provider_error_event_ends_the_transcription_session() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "error", "error": {"type": "invalid_request_error", "code": "bad_audio", "message": "sk-test is not accepted here"}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    match next_stt(events).await {
        SttEvent::Error(error) => {
            assert_eq!(provider_stream(error), "[redacted] is not accepted here");
        }
        other => panic!("expected a provider error, got {other:?}"),
    }
    assert!(matches!(next_stt(events).await, SttEvent::Closed));
    assert!(session.is_closed());
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn cosyvoice_task_runs_the_dashscope_run_task_protocol() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["header"]["action"], "run-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-started", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        socket.send(Message::binary(vec![1, 2, 3])).await.unwrap();
        socket.send(Message::binary(vec![4, 5])).await.unwrap();
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        // A finished task leaves the socket open; it closes when the
        // session is dropped.
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, Some("longxiaochun_v2")))
        .await
        .unwrap();
    session.send_text("你好，世界");
    session.finish();
    let events = session.events();
    assert_eq!(audio(next_tts(events).await), vec![1, 2, 3]);
    assert_eq!(audio(next_tts(events).await), vec![4, 5]);
    assert!(matches!(next_tts(events).await, TtsEvent::Finished));
    assert!(
        !session.is_closed(),
        "a finished task leaves the session open for the next one"
    );
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.uri, "/api-ws/v1/inference");
    assert_eq!(seen.headers["authorization"], "Bearer sk-test");
    let task_id = seen.frames[0]["header"]["task_id"].as_str().unwrap();
    assert_eq!(task_id.len(), 36, "a UUID names the task");
    assert_eq!(seen.frames[0]["header"]["streaming"], "duplex");
    assert_eq!(
        seen.frames[0]["payload"],
        json!({
            "task_group": "audio",
            "task": "tts",
            "function": "SpeechSynthesizer",
            "model": "cosyvoice-v2",
            "input": {},
            "parameters": {
                "text_type": "PlainText",
                "voice": "longxiaochun_v2",
                "format": "pcm",
                "sample_rate": 24000,
            },
        })
    );
    assert_eq!(seen.frames[1]["payload"]["input"]["text"], "你好，世界");
    assert_eq!(seen.frames[1]["header"]["task_id"], task_id);
    assert_eq!(seen.frames[2]["header"]["action"], "finish-task");
    assert!(seen.closed, "dropping the idle session closes the socket");
}

#[tokio::test]
async fn a_cosyvoice_task_failed_before_it_starts_is_a_redacted_connect_error() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["header"]["action"], "run-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-failed", "task_id": run["header"]["task_id"], "error_code": "InvalidParameter", "error_message": "voice rejected for sk-test"}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let error = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .err()
        .expect("a task that fails before it starts is a connect error");
    assert_eq!(provider_stream(error), "voice rejected for [redacted]");
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.len(),
        1,
        "no text or finish frame is sent before task-started"
    );
    assert_eq!(
        seen.frames[0]["payload"]["parameters"]["voice"], "longxiaochun_v2",
        "a v2 request without a voice uses the v2 default"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn a_cosyvoice_task_withheld_before_task_started_receives_no_early_text() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["header"]["action"], "run-task");
        // Withhold task-started: no continue-task or finish-task may arrive
        // while the Provider has not started the task.
        let early = tokio::time::timeout(Duration::from_millis(100), socket.next()).await;
        assert!(
            early.is_err(),
            "a client frame arrived before task-started: {early:?}"
        );
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-started", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        assert_eq!(text["payload"]["input"]["text"], "hello");
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .unwrap();
    session.send_text("hello");
    session.finish();
    let events = session.events();
    assert!(matches!(next_tts(events).await, TtsEvent::Finished));
    assert!(
        !session.is_closed(),
        "a finished task keeps the session open"
    );
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().closed);
}

#[tokio::test]
async fn result_generated_events_reach_the_caller_in_provider_order() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let task_id = start_task(&mut socket, &seen).await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-begin", 0, "你好，", None),
        )
        .await;
        // `sentence-synthesis` announces the binary audio that follows it.
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-synthesis", 0, "", None),
        )
        .await;
        socket.send(Message::binary(vec![1, 2])).await.unwrap();
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-end", 0, "你好，", Some(3)),
        )
        .await;
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-begin", 1, "世界。", None),
        )
        .await;
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-synthesis", 1, "", None),
        )
        .await;
        socket.send(Message::binary(vec![3])).await.unwrap();
        // The usage is cumulative for the task: the second end counts both.
        send_json(
            &mut socket,
            &generated(&task_id, "sentence-end", 1, "世界。", Some(6)),
        )
        .await;
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": task_id}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .unwrap();
    session.send_text("你好，世界。");
    session.finish();
    let events = session.events();
    assert_eq!(
        sentence_started(next_tts(events).await),
        (0, "你好，".to_owned())
    );
    assert_eq!(audio(next_tts(events).await), vec![1, 2]);
    assert_eq!(
        sentence_ended(next_tts(events).await),
        (0, "你好，".to_owned(), Some(3))
    );
    assert_eq!(
        sentence_started(next_tts(events).await),
        (1, "世界。".to_owned())
    );
    assert_eq!(audio(next_tts(events).await), vec![3]);
    assert_eq!(
        sentence_ended(next_tts(events).await),
        (1, "世界。".to_owned(), Some(6)),
        "the reported usage is the task's total, not this sentence's"
    );
    assert!(matches!(next_tts(events).await, TtsEvent::Finished));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn the_next_text_after_a_finished_task_starts_a_new_task_on_the_same_socket() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = start_task(&mut socket, &seen).await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        assert_eq!(text["header"]["task_id"], first);
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": first}}),
        )
        .await;
        // The idle socket takes the next task under a new id, and no text
        // reaches the wire before the Provider started it.
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["header"]["action"], "run-task");
        let second = run["header"]["task_id"].as_str().unwrap().to_owned();
        assert_ne!(second, first, "each task has its own id");
        let early = tokio::time::timeout(Duration::from_millis(100), socket.next()).await;
        assert!(
            early.is_err(),
            "a client frame arrived before the second task-started: {early:?}"
        );
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-started", "task_id": second}}),
        )
        .await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        assert_eq!(text["header"]["task_id"], second);
        assert_eq!(text["payload"]["input"]["text"], "second");
        socket.send(Message::binary(vec![9])).await.unwrap();
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        assert_eq!(finish["header"]["task_id"], second);
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": second}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .unwrap();
    session.send_text("first");
    session.finish();
    assert!(matches!(
        next_tts(session.events()).await,
        TtsEvent::Finished
    ));
    assert!(
        !session.is_closed(),
        "a finished task keeps the session open"
    );
    // A finish with no task running sends nothing; the next text starts the
    // next task on the same socket.
    session.finish();
    session.send_text("second");
    assert_eq!(audio(next_tts(session.events()).await), vec![9]);
    session.finish();
    assert!(matches!(
        next_tts(session.events()).await,
        TtsEvent::Finished
    ));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    let actions: Vec<&str> = seen
        .frames
        .iter()
        .map(|frame| frame["header"]["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "run-task",
            "continue-task",
            "finish-task",
            "run-task",
            "continue-task",
            "finish-task",
        ],
        "an idle finish sends no frame"
    );
    assert_eq!(
        seen.frames[3]["payload"], seen.frames[0]["payload"],
        "every task of the session runs with the same parameters"
    );
    assert_eq!(seen.frames[3]["header"]["streaming"], "duplex");
    assert!(seen.closed);
}

#[tokio::test]
async fn a_cosyvoice_task_failed_after_it_started_is_an_error_and_closes() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let task_id = start_task(&mut socket, &seen).await;
        let text = next_json(&mut socket, &seen).await;
        assert_eq!(text["header"]["action"], "continue-task");
        socket.send(Message::binary(vec![1])).await.unwrap();
        send_json(
            &mut socket,
            &json!({
                "header": {
                    "event": "task-failed",
                    "task_id": task_id,
                    "error_code": "InternalError",
                    "error_message": "synthesis broke for sk-test",
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .unwrap();
    session.send_text("hello");
    let events = session.events();
    assert_eq!(audio(next_tts(events).await), vec![1]);
    match next_tts(events).await {
        TtsEvent::Error(error) => {
            assert_eq!(provider_stream(error), "synthesis broke for [redacted]");
        }
        other => panic!("expected a provider error, got {other:?}"),
    }
    assert!(matches!(next_tts(events).await, TtsEvent::Closed));
    assert!(session.is_closed());
    drop(session);
    let seen = task.await.unwrap();
    assert!(
        seen.lock().unwrap().closed,
        "a failed task closes the socket"
    );
}

#[tokio::test]
async fn a_provider_close_on_the_idle_socket_ends_the_session() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let task_id = start_task(&mut socket, &seen).await;
        let finish = next_json(&mut socket, &seen).await;
        assert_eq!(finish["header"]["action"], "finish-task");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-finished", "task_id": task_id}}),
        )
        .await;
        close_from_server(&mut socket).await;
        seen.lock().unwrap().closed = true;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .unwrap();
    session.finish();
    let events = session.events();
    assert!(matches!(next_tts(events).await, TtsEvent::Finished));
    assert!(
        matches!(next_tts(events).await, TtsEvent::Closed),
        "the Provider's close ends the idle session"
    );
    assert!(session.is_closed());
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn a_cosyvoice_close_before_task_started_is_a_transport_error() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        close_from_server(&mut socket).await;
        seen.lock().unwrap().closed = true;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let error = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .err()
        .expect("a close before task-started is an error");
    assert!(matches!(
        error,
        ModelError::Transport {
            kind: TransportKind::Stream,
            ..
        }
    ));
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 1, "only run-task is sent");
    assert!(seen.closed);
}

#[tokio::test(start_paused = true)]
async fn a_cosyvoice_task_that_never_starts_times_out() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let error = client
        .connect_cosyvoice_tts(tts_request(&base, None))
        .await
        .err()
        .expect("a task that never starts times out");
    assert!(matches!(
        error,
        ModelError::Transport {
            kind: TransportKind::Timeout,
            ref detail,
        } if detail.contains("did not start")
    ));
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.len(),
        1,
        "only run-task is sent before the timeout"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn cosyvoice_defaults_follow_the_model_and_an_explicit_voice_wins() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["header"]["action"], "run-task");
        assert_eq!(run["payload"]["parameters"]["voice"], "longanyang");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-started", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = tts_request(&base, None);
    request.model = "cosyvoice-v3-flash";
    let session = client.connect_cosyvoice_tts(request).await.unwrap();
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().closed);

    // A v3.5 Model has no system voice: without an explicit voice the call
    // is refused before any connection is attempted.
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused = probe.local_addr().unwrap();
    drop(probe);
    let unused_base = format!("http://{unused}/v1");
    let mut request = tts_request(&unused_base, None);
    request.model = "cosyvoice-v3.5-flash";
    let error = client
        .connect_cosyvoice_tts(request)
        .await
        .err()
        .expect("a Model without a system voice requires an explicit voice");
    assert!(matches!(
        error,
        ModelError::Request { status: 400, ref detail, .. }
            if detail.contains("no default voice")
    ));

    // The same Model starts when a voice is named, trimmed of whitespace.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let run = next_json(&mut socket, &seen).await;
        assert_eq!(run["payload"]["parameters"]["voice"], "cloned_voice");
        send_json(
            &mut socket,
            &json!({"header": {"event": "task-started", "task_id": run["header"]["task_id"]}}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut request = tts_request(&base, Some(" cloned_voice "));
    request.model = "cosyvoice-v3.5-flash";
    let session = client.connect_cosyvoice_tts(request).await.unwrap();
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().closed);
}

#[test]
fn cosyvoice_default_voice_follows_the_model_family() {
    for (model, voice) in [
        ("cosyvoice-v1", Some("longxiaochun")),
        ("cosyvoice-v2", Some("longxiaochun_v2")),
        ("cosyvoice-v3-flash", Some("longanyang")),
        ("cosyvoice-v3-plus", Some("longanyang")),
        ("cosyvoice-v3.5-flash", None),
        ("cosyvoice-v3.5-plus", None),
        ("  CosyVoice-V2 ", Some("longxiaochun_v2")),
        ("dashscope/cosyvoice-v1", Some("longxiaochun")),
        ("cosyvoice-v9", None),
        ("", None),
    ] {
        assert_eq!(default_cosyvoice_voice(model), voice, "{model:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_realtime_handshake_that_never_answers_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // Accept the connection but never answer the HTTP upgrade.
        let _held = stream;
        std::future::pending::<()>().await;
    });
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let error = client
        .connect_cosyvoice_tts(tts_request(&format!("http://{addr}/v1"), None))
        .await
        .err()
        .expect("an unanswered handshake times out");
    assert!(matches!(
        error,
        ModelError::Transport {
            kind: TransportKind::Timeout,
            ref detail,
        } if detail == "the realtime handshake timed out"
    ));
    server.abort();
}

#[tokio::test]
async fn a_refused_handshake_maps_to_the_shared_status_vocabulary() {
    let app = axum::Router::new()
        .fallback(|| async { (axum::http::StatusCode::UNAUTHORIZED, "no key").into_response() });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let http = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();

    let error = client
        .connect_realtime_stt(stt_request(
            &format!("http://{addr}/v1"),
            SttDialect::OpenAi,
        ))
        .await
        .err()
        .expect("the handshake is refused");

    assert!(matches!(
        error,
        ModelError::Unauthorized { status: 401, .. }
    ));
    let error = client
        .connect_cosyvoice_tts(tts_request(&format!("http://{addr}/v1"), None))
        .await
        .err()
        .expect("the synthesis handshake is refused");
    assert!(matches!(
        error,
        ModelError::Unauthorized { status: 401, .. }
    ));
    http.abort();
}

#[tokio::test]
async fn tenant_sessions_follow_the_egress_policy_and_deployment_ones_are_trusted() {
    // A deployment that routes tenant requests through an outbound proxy
    // cannot carry the WebSocket: the tenant call fails before any dial, and
    // the caller falls back to the batch endpoint.
    let proxied = neha_net::net::SecurityPolicy {
        outbound_proxy: Some("http://127.0.0.1:9".into()),
        ..neha_net::net::SecurityPolicy::default()
    };
    let client = ModelClient::new(proxied).unwrap();
    let error = client
        .connect_realtime_stt(stt_request("http://127.0.0.1:1/v1", SttDialect::OpenAi))
        .await
        .err()
        .expect("a proxied tenant session is refused");
    assert!(matches!(
        error,
        ModelError::Transport {
            kind: TransportKind::Policy,
            ..
        }
    ));

    // A strict policy refuses a loopback literal for a tenant Provider too.
    let strict = neha_net::net::SecurityPolicy {
        allow_private_endpoints: false,
        ..neha_net::net::SecurityPolicy::default()
    };
    let client = ModelClient::new(strict).unwrap();
    let mut request = tts_request("http://127.0.0.1:1/v1", None);
    request.provider_scope = ProviderScope::Personal;
    let error = client
        .connect_cosyvoice_tts(request)
        .await
        .err()
        .expect("a loopback tenant session is refused");
    assert!(matches!(
        error,
        ModelError::Transport {
            kind: TransportKind::Policy,
            ..
        }
    ));

    // A Deployment Provider is trusted even under the proxy: its socket
    // dials directly.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy {
        outbound_proxy: Some("http://127.0.0.1:9".into()),
        ..neha_net::net::SecurityPolicy::default()
    })
    .unwrap();
    let mut request = stt_request(&base, SttDialect::OpenAi);
    request.provider_scope = ProviderScope::Deployment;
    let session = client.connect_realtime_stt(request).await.unwrap();
    assert!(!session.is_closed());
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().closed);
}

#[test]
fn endpoints_derive_from_the_base_address_of_each_dialect() {
    fn request(base_url: &str, dialect: SttDialect) -> RealtimeSttRequest<'_> {
        RealtimeSttRequest {
            base_url,
            api_key: "sk-test",
            model: "qwen3-asr-flash-realtime",
            provider: "dashscope",
            provider_scope: ProviderScope::Space,
            protocol: ProviderProtocol::ChatCompletions,
            dialect,
            language: None,
            turn_detection: None,
        }
    }
    let openai = stt_endpoint(&request("https://api.openai.com/v1", SttDialect::OpenAi)).unwrap();
    assert_eq!(
        openai.url,
        "wss://api.openai.com/v1/realtime?intent=transcription"
    );
    assert_eq!(openai.headers.len(), 2);

    let prefixed = stt_endpoint(&request(
        "https://gw.example.com/openai/v1/",
        SttDialect::OpenAi,
    ))
    .unwrap();
    assert_eq!(
        prefixed.url,
        "wss://gw.example.com/openai/v1/realtime?intent=transcription"
    );

    let bare = stt_endpoint(&request("http://127.0.0.1:1234", SttDialect::OpenAi)).unwrap();
    assert_eq!(
        bare.url,
        "ws://127.0.0.1:1234/realtime?intent=transcription"
    );

    let dashscope = stt_endpoint(&request(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        SttDialect::DashScopeQwen,
    ))
    .unwrap();
    assert_eq!(
        dashscope.url,
        "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen3-asr-flash-realtime"
    );
    assert_eq!(dashscope.headers.len(), 1, "no OpenAI beta header");

    let already = stt_endpoint(&request(
        "wss://dashscope-intl.aliyuncs.com/api-ws/v1/",
        SttDialect::DashScopeQwen,
    ))
    .unwrap();
    assert_eq!(
        already.url,
        "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime?model=qwen3-asr-flash-realtime"
    );

    let mut keyed = tts_request("https://dashscope.aliyuncs.com/compatible-mode/v1", None);
    keyed.api_key = " sk-test ";
    let tts = tts_endpoint(&keyed).unwrap();
    assert_eq!(tts.url, "wss://dashscope.aliyuncs.com/api-ws/v1/inference");
    assert_eq!(
        tts.headers[0],
        ("authorization", "Bearer sk-test".to_owned())
    );

    assert!(stt_endpoint(&request("ftp://example.com/v1", SttDialect::OpenAi)).is_err());
    assert!(stt_endpoint(&request("sk-test", SttDialect::OpenAi)).is_err());

    // The dialect a Model name implies converts without a second table.
    assert_eq!(
        SttDialect::from(neha::model::StreamingTranscribeKind::DashScopeQwenRealtime),
        SttDialect::DashScopeQwen
    );
    assert_eq!(
        SttDialect::from(neha::model::StreamingTranscribeKind::OpenAiRealtime),
        SttDialect::OpenAi
    );
}

#[test]
fn transcription_frames_accept_the_documented_event_aliases() {
    use super::SttFrame;

    let secrets = neha::redact::SecretSet::empty();
    let partial = |kind: &str| match stt_frame(
        &json!({"type": kind, "delta": "par", "text": "par", "stash": "tial"}),
        &secrets,
    ) {
        Some(SttFrame::Partial(text)) => text,
        other => panic!("expected a partial, got {other:?}"),
    };
    assert_eq!(
        partial("conversation.item.input_audio_transcription.delta"),
        "par"
    );
    assert_eq!(partial("input_audio_transcription.delta"), "par");
    assert_eq!(
        partial("conversation.item.input_audio_transcription.text"),
        "partial"
    );
    assert!(matches!(
        stt_frame(
            &json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "done"}),
            &secrets
        ),
        Some(SttFrame::Final(_))
    ));
    assert!(matches!(
        stt_frame(
            &json!({"type": "input_audio_transcription.done", "text": "done"}),
            &secrets
        ),
        Some(SttFrame::Final(_))
    ));
    assert!(matches!(
        stt_frame(
            &json!({"type": "input_audio_buffer.speech_started"}),
            &secrets
        ),
        Some(SttFrame::SpeechStarted)
    ));
    assert!(matches!(
        stt_frame(
            &json!({"type": "input_audio_buffer.speech_stopped"}),
            &secrets
        ),
        Some(SttFrame::SpeechStopped)
    ));
    assert!(matches!(
        stt_frame(
            &json!({
                "type": "conversation.item.input_audio_transcription.failed",
                "error": {"message": "could not transcribe"},
            }),
            &secrets
        ),
        Some(SttFrame::ItemFailed(_))
    ));
    assert!(matches!(
        stt_frame(&json!({"type": "session.finished"}), &secrets),
        Some(SttFrame::Finished)
    ));
    // Frames that carry no text for the caller are not events.
    for ignored in [
        json!({"type": "session.created"}),
        json!({"type": "session.updated"}),
        json!({"type": "conversation.item.created", "item": {"id": "item_1"}}),
        json!({"type": "conversation.item.input_audio_transcription.text", "text": "", "stash": ""}),
    ] {
        assert!(stt_frame(&ignored, &secrets).is_none(), "{ignored}");
    }
}

#[test]
fn tts_frames_parse_the_lifecycle_and_sentence_events() {
    use super::{TtsFrame, tts_frame};

    let secrets = neha::redact::SecretSet::single("sk-test");
    let generated = |output: Value, characters: Option<u64>| {
        let mut payload = json!({"output": output});
        if let Some(characters) = characters {
            payload["usage"] = json!({"characters": characters});
        }
        json!({
            "header": {"event": "result-generated", "task_id": "task"},
            "payload": payload,
        })
    };

    // A sentence begin carries its text next to the sentence object...
    assert!(matches!(
        tts_frame(
            &generated(
                json!({"type": "sentence-begin", "sentence": {"index": 0}, "original_text": "你好"}),
                None,
            ),
            &secrets,
        ),
        Some(TtsFrame::SentenceStarted { index: 0, ref text }) if text == "你好"
    ));
    // ... and a sentence end reads the nested alias too; its usage is the
    // task's total as reported, absent when the event reports none.
    for (characters, expected) in [(Some(7), Some(7)), (None, None)] {
        assert!(matches!(
            tts_frame(
                &generated(
                    json!({"type": "sentence-end", "sentence": {"index": 4, "original_text": "世界"}}),
                    characters,
                ),
                &secrets,
            ),
            Some(TtsFrame::SentenceEnded { index: 4, ref text, characters })
                if text == "世界" && characters == expected
        ));
    }
    // A sentence without a usable index cannot be placed, and a missing
    // text reads as empty so the caller's mapping falls back on it.
    assert!(
        tts_frame(
            &generated(json!({"type": "sentence-end", "original_text": "无"}), None),
            &secrets,
        )
        .is_none()
    );
    assert!(
        tts_frame(
            &generated(
                json!({"type": "sentence-end", "sentence": {"index": u64::MAX}}),
                None
            ),
            &secrets,
        )
        .is_none()
    );
    assert!(matches!(
        tts_frame(
            &generated(json!({"type": "sentence-begin", "sentence": {"index": 1}}), None),
            &secrets,
        ),
        Some(TtsFrame::SentenceStarted { index: 1, ref text }) if text.is_empty()
    ));
    // `sentence-synthesis` announces the binary frame that follows it, and
    // an output type the caller does not know is no event either.
    for output in [
        json!({"type": "sentence-synthesis", "sentence": {"index": 0}}),
        json!({"type": "word-begin", "sentence": {"index": 0}, "original_text": "你"}),
    ] {
        assert!(
            tts_frame(&generated(output.clone(), Some(1)), &secrets).is_none(),
            "{output}"
        );
    }

    // The lifecycle events keep their meaning, and a failure is scrubbed.
    assert!(matches!(
        tts_frame(&json!({"header": {"event": "task-started"}}), &secrets),
        Some(TtsFrame::Started)
    ));
    assert!(matches!(
        tts_frame(&json!({"header": {"event": "task-finished"}}), &secrets),
        Some(TtsFrame::Finished)
    ));
    match tts_frame(
        &json!({"header": {"event": "task-failed", "error_message": "sk-test is not allowed"}}),
        &secrets,
    ) {
        Some(TtsFrame::Failed(error)) => {
            assert_eq!(provider_stream(error), "[redacted] is not allowed");
        }
        other => panic!("expected a failed task, got {other:?}"),
    }
    assert!(tts_frame(&json!({"header": {"event": "unknown"}}), &secrets).is_none());
}

#[test]
fn resampler_interpolates_16khz_to_24khz_across_chunk_boundaries() {
    let input: Vec<i16> = (0..1600)
        .map(|sample| i16::try_from(sample * 7).unwrap())
        .collect();
    let bytes: Vec<u8> = input
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    let whole = Resampler16To24::default().push(&bytes);
    // Output n reads input position 2n/3, so the last complete output reads
    // between the last two input samples.
    assert_eq!(whole.len(), 2399 * 2);
    let samples = i16_samples(&whole);
    assert_eq!(&samples[..6], &[0, 5, 9, 14, 19, 23]);
    assert_eq!(*samples.last().unwrap(), 11191);
    assert!(samples.windows(2).all(|pair| pair[0] <= pair[1]));

    // Any chunking of the same bytes yields the same samples, odd lengths
    // included.
    for size in [1_usize, 2, 3, 7, 640, 1333, 3200] {
        let mut resampler = Resampler16To24::default();
        let mut output = Vec::new();
        for chunk in bytes.chunks(size) {
            output.extend(resampler.push(chunk));
        }
        assert_eq!(output, whole, "chunk size {size}");
    }

    // The output stays within the sample range at both ends.
    let mut resampler = Resampler16To24::default();
    assert_eq!(
        resampler.push(&i16::MIN.to_le_bytes()),
        i16::MIN.to_le_bytes()
    );
    let mut resampler = Resampler16To24::default();
    assert_eq!(
        resampler.push(&i16::MAX.to_le_bytes()),
        i16::MAX.to_le_bytes()
    );
}

#[tokio::test]
async fn an_openai_session_finishes_on_the_transcript_of_its_last_utterance() {
    // With a commit already waiting, `finish` repeats nothing: the session
    // closes after that commit's transcript.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        read_until_commit(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "first"}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    session.send_pcm16(&ramp());
    session.commit();
    session.finish();
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    assert_eq!(
        final_(next_stt(events).await),
        ("first".to_owned(), Some(100))
    );
    assert!(matches!(next_stt(events).await, SttEvent::Closed));
    drop(session);
    {
        let seen = task.await.unwrap();
        let seen = seen.lock().unwrap();
        let commits = seen
            .frames
            .iter()
            .filter(|frame| frame["type"] == "input_audio_buffer.commit")
            .count();
        assert_eq!(commits, 1, "finish commits nothing after a pending commit");
        assert!(seen.closed);
    }

    // Without a commit, `finish` commits the audio sent so far.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        read_until_commit(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "only"}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client
        .connect_realtime_stt(stt_request(&base, SttDialect::OpenAi))
        .await
        .unwrap();
    session.send_pcm16(&ramp());
    session.finish();
    let events = session.events();
    assert!(matches!(next_stt(events).await, SttEvent::Ready));
    assert_eq!(
        final_(next_stt(events).await),
        ("only".to_owned(), Some(100))
    );
    assert!(matches!(next_stt(events).await, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.last().unwrap()["type"],
        "input_audio_buffer.commit"
    );
}

#[tokio::test]
async fn sub_millisecond_chunks_accumulate_duration_and_unmatched_vad_final_emits_none() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        next_json(&mut socket, &seen).await;
        // Signal speech start before any audio arrives.
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        // Drain until we receive 320 bytes (10 ms) sent in 16-byte chunks.
        let mut total = 0usize;
        while total < 320 {
            let frame = next_json(&mut socket, &seen).await;
            assert_eq!(frame["type"], "input_audio_buffer.append");
            total += STANDARD
                .decode(frame["audio"].as_str().unwrap())
                .unwrap()
                .len();
        }
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "tiny chunks",
            }),
        )
        .await;
        // A second Final with no matching speech_started must emit None.
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "stray final",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = stt_request(&base, SttDialect::DashScopeQwen);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    // Send 20 chunks of 16 bytes each (each < 32 bytes = 1 ms), yielding
    // between chunks so they are not coalesced into one big frame.
    for _ in 0..20 {
        session.send_pcm16(&[1_u8; 16]);
        tokio::task::yield_now().await;
    }
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("tiny chunks".to_owned(), Some(10)),
        "sub-32-byte chunks must accumulate bytes instead of truncating each chunk to 0 ms"
    );
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("stray final".to_owned(), None),
        "a VAD final with an empty speech_starts queue must emit None for fallback billing"
    );
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().closed);
}

#[tokio::test]
async fn deepgram_manual_session_accumulates_segments_until_from_finalize() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hel"}]},
                "is_final": false,
                "speech_final": false,
            }),
        )
        .await;
        let second = next_binary(&mut socket, &seen).await;
        assert_eq!(second, ramp());
        let finalize = next_json(&mut socket, &seen).await;
        assert_eq!(finalize, json!({"type": "Finalize"}));
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hello"}]},
                "is_final": true,
                "speech_final": false,
                "from_finalize": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "world"}]},
                "is_final": true,
                "speech_final": false,
                "from_finalize": true,
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(deepgram_request(&base))
        .await
        .unwrap();
    assert!(!session.is_closed());
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hel");
    session.send_pcm16(&ramp());
    session.commit();
    session.finish();
    assert_eq!(
        partial(next_stt(session.events()).await),
        "hello",
        "an is_final window only appends to the turn"
    );
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello world".to_owned(), Some(200)),
        "only from_finalize ends the manual turn, joining its segments"
    );
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    assert!(session.is_closed());
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&language=en-US&endpointing=false"
    );
    assert_eq!(seen.headers["authorization"], "Token sk-test");
    assert!(!seen.headers.contains_key("openai-beta"));
    assert_eq!(
        seen.binary,
        [ramp(), ramp()].concat(),
        "raw 16 kHz PCM reaches Deepgram as binary frames"
    );
    assert_eq!(
        seen.frames,
        vec![json!({"type": "Finalize"}), json!({"type": "CloseStream"})],
        "no session.update and no base64 browser events"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn deepgram_vad_session_accumulates_segments_until_speech_final() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({"type": "SpeechStarted", "channel": [0, 1], "timestamp": 1.0}),
        )
        .await;
        let rest = read_binary_at_least(&mut socket, &seen, ramp().len() * 2).await;
        assert_eq!(rest, [ramp(), ramp()].concat());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hel"}]},
                "is_final": false,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hello"}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "world"}]},
                "is_final": true,
                "speech_final": true,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
        )
        .await;
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = deepgram_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hel");
    assert_eq!(
        partial(next_stt(session.events()).await),
        "hello",
        "an is_final window appends to the turn without ending it"
    );
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello world".to_owned(), Some(200)),
        "speech_final ends the turn with all segments joined"
    );
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&language=en-US&vad_events=true&utterance_end_ms=1000&endpointing=300"
    );
    assert_eq!(seen.binary, [ramp(), ramp(), ramp()].concat());
    assert_eq!(seen.frames, vec![json!({"type": "CloseStream"})]);
    assert!(seen.closed);
}

#[tokio::test]
async fn deepgram_vad_empty_speech_final_emits_an_empty_final_immediately() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({"type": "SpeechStarted", "channel": [0, 1], "timestamp": 1.0}),
        )
        .await;
        let second = read_binary_at_least(&mut socket, &seen, ramp().len()).await;
        assert_eq!(second, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": ""}]},
                "is_final": true,
                "speech_final": true,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
        )
        .await;
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = deepgram_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    assert_eq!(
        final_(next_stt(session.events()).await),
        (String::new(), Some(100)),
        "an empty speech_final still releases the utterance"
    );
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn deepgram_manual_empty_audio_is_skipped_and_empty_finalize_finishes_immediately() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        // No binary frame may precede Finalize for an empty audio chunk.
        let finalize = next_json(&mut socket, &seen).await;
        assert_eq!(finalize, json!({"type": "Finalize"}));
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": ""}]},
                "is_final": true,
                "speech_final": false,
                "from_finalize": true,
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(deepgram_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&[]);
    session.commit();
    session.finish();
    let final_event = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("an empty from_finalize result finishes the turn immediately");
    assert_eq!(final_(final_event), (String::new(), Some(0)));
    let closed = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("the manual session closes after the empty from_finalize final");
    assert!(matches!(closed, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.binary.is_empty(), "empty audio is never sent");
    assert_eq!(
        seen.frames,
        vec![json!({"type": "Finalize"}), json!({"type": "CloseStream"})]
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn deepgram_provider_errors_are_scrubbed_and_close_once() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({
                "type": "Error",
                "description": "sk-test is not accepted here",
                "request_id": "req_1",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(deepgram_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    match next_stt(session.events()).await {
        SttEvent::Error(ModelError::ProviderStream { message, .. }) => {
            assert_eq!(message, "[redacted] is not accepted here");
        }
        other => panic!("expected a scrubbed provider error, got {other:?}"),
    }
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    assert!(session.is_closed());
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test(start_paused = true)]
async fn deepgram_keepalive_follows_three_idle_seconds() {
    let keepalive = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&keepalive);
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        let message = socket
            .next()
            .await
            .expect("a frame")
            .expect("a clean frame");
        let Message::Text(text) = message else {
            panic!("expected a KeepAlive text frame, got {message:?}");
        };
        let frame: Value = serde_json::from_str(text.as_str()).expect("a JSON frame");
        assert_eq!(frame, json!({"type": "KeepAlive"}));
        seen.lock().unwrap().frames.push(frame);
        notifier.notify_one();
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(deepgram_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    tokio::time::timeout(Duration::from_secs(20), keepalive.notified())
        .await
        .expect("a KeepAlive after 3 idle seconds");
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 2, "one KeepAlive and one CloseStream");
    assert_eq!(seen.frames[0], json!({"type": "KeepAlive"}));
    assert_eq!(seen.frames[1], json!({"type": "CloseStream"}));
    assert!(seen.closed);
}

#[test]
fn deepgram_endpoint_derives_listen_url_and_token_auth() {
    fn request(base_url: &str) -> RealtimeSttRequest<'_> {
        RealtimeSttRequest {
            base_url,
            api_key: "sk-test",
            model: "nova-3",
            provider: "deepgram",
            provider_scope: ProviderScope::Space,
            protocol: ProviderProtocol::ChatCompletions,
            dialect: SttDialect::DeepgramNova,
            language: None,
            turn_detection: None,
        }
    }
    let manual = stt_endpoint(&request("https://api.deepgram.com")).unwrap();
    assert_eq!(
        manual.url,
        "wss://api.deepgram.com/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&endpointing=false"
    );
    assert_eq!(
        manual.headers,
        vec![("authorization", "Token sk-test".to_owned())]
    );
    assert_eq!(
        manual.headers.len(),
        1,
        "only the Token authorization header"
    );

    let kept = stt_endpoint(&request("https://api.deepgram.com/v1")).unwrap();
    assert_eq!(
        kept.url,
        "wss://api.deepgram.com/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&endpointing=false"
    );
    assert_eq!(
        stt_endpoint(&request("https://api.deepgram.com/v1/listen"))
            .unwrap()
            .url,
        kept.url,
        "a base that already names /listen does not get the segment appended twice"
    );
    let prefixed = stt_endpoint(&request("https://gw.example.com/deepgram/v1/")).unwrap();
    assert_eq!(
        prefixed.url,
        "wss://gw.example.com/deepgram/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&endpointing=false"
    );
    let mut lang = request("https://api.deepgram.com");
    lang.language = Some("en-US");
    assert!(
        stt_endpoint(&lang)
            .unwrap()
            .url
            .ends_with("&smart_format=true&language=en-US&endpointing=false")
    );
    let mut vad = request("https://api.deepgram.com");
    vad.turn_detection = Some(SttTurnDetection::ServerVad);
    assert_eq!(
        stt_endpoint(&vad).unwrap().url,
        "wss://api.deepgram.com/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&vad_events=true&utterance_end_ms=1000&endpointing=300"
    );
    let mut semantic = request("https://api.deepgram.com");
    semantic.turn_detection = Some(SttTurnDetection::SemanticVad {
        eagerness: SttEagerness::Auto,
    });
    assert!(
        stt_endpoint(&semantic)
            .unwrap()
            .url
            .ends_with("&vad_events=true&utterance_end_ms=1000&endpointing=300")
    );
    let mut keyed = request("https://api.deepgram.com");
    keyed.api_key = " sk-test ";
    assert_eq!(
        stt_endpoint(&keyed).unwrap().headers[0],
        ("authorization", "Token sk-test".to_owned())
    );
    let mut keyless = request("https://api.deepgram.com");
    keyless.api_key = "";
    assert!(stt_endpoint(&keyless).unwrap().headers.is_empty());
    assert!(stt_endpoint(&request("ftp://api.deepgram.com")).is_err());
    assert_eq!(
        SttDialect::from(neha::model::StreamingTranscribeKind::DeepgramNova),
        SttDialect::DeepgramNova
    );
    // Deepgram configures VAD in the URL and never sends a session update.
    assert_eq!(
        turn_detection_settings(SttDialect::DeepgramNova, None),
        Value::Null
    );
    assert_eq!(
        turn_detection_settings(SttDialect::DeepgramNova, Some(SttTurnDetection::ServerVad)),
        Value::Null
    );
}

#[test]
fn deepgram_frames_map_results_speech_and_errors() {
    use super::{DeepgramResult, DeepgramTurn, SttFrame};

    let secrets = neha::redact::SecretSet::single("sk-test");
    let result = |value: Value| match stt_frame(&value, &secrets) {
        Some(SttFrame::Deepgram(result)) => result,
        other => panic!("expected a Deepgram result, got {other:?}"),
    };
    assert_eq!(
        result(json!({
            "type": "Results",
            "channel": {"alternatives": [{"transcript": "hel"}]},
            "is_final": false,
            "speech_final": false,
        })),
        DeepgramResult {
            text: "hel".to_owned(),
            is_final: false,
            speech_final: false,
            from_finalize: false,
        }
    );
    assert_eq!(
        result(json!({
            "type": "Results",
            "channel": {"alternatives": [{"transcript": "hello"}]},
            "is_final": true,
            "speech_final": false,
            "from_finalize": true,
        })),
        DeepgramResult {
            text: "hello".to_owned(),
            is_final: true,
            speech_final: false,
            from_finalize: true,
        }
    );
    // An empty transcript is still a result: its final flags release the
    // utterance instead of disappearing.
    assert_eq!(
        result(json!({
            "type": "Results",
            "channel": {"alternatives": [{"transcript": ""}]},
            "is_final": true,
            "speech_final": true,
        })),
        DeepgramResult {
            text: String::new(),
            is_final: true,
            speech_final: true,
            from_finalize: false,
        }
    );
    assert_eq!(
        result(json!({
            "type": "Results",
            "channel": {"alternatives": [{"transcript": "   "}]},
            "is_final": true,
            "speech_final": true,
        }))
        .text,
        "   ",
        "the task trims segments when it joins them"
    );
    assert!(
        stt_frame(
            &json!({"type": "Results", "channel": {"alternatives": []}}),
            &secrets
        )
        .is_none()
    );
    assert!(stt_frame(&json!({"type": "Results", "channel": {}}), &secrets).is_none());
    assert!(matches!(
        stt_frame(&json!({"type": "SpeechStarted"}), &secrets),
        Some(SttFrame::SpeechStarted)
    ));
    assert!(matches!(
        stt_frame(
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
            &secrets
        ),
        Some(SttFrame::DeepgramUtteranceEnd)
    ));
    assert!(
        stt_frame(
            &json!({"type": "Metadata", "request_id": "req_1"}),
            &secrets
        )
        .is_none()
    );
    assert!(matches!(
        stt_frame(&json!({"type": "CloseStream"}), &secrets),
        Some(SttFrame::Finished)
    ));
    for error in [
        json!({"type": "Error", "description": "sk-test is not accepted"}),
        json!({"type": "Error", "message": "sk-test is not accepted"}),
    ] {
        match stt_frame(&error, &secrets) {
            Some(SttFrame::Failed(ModelError::ProviderStream { message, .. })) => {
                assert_eq!(message, "[redacted] is not accepted");
            }
            other => panic!("expected a scrubbed provider error, got {other:?}"),
        }
    }

    // Finalized windows join with one space; interim windows extend the
    // accumulated turn without being committed to it.
    let mut turn = DeepgramTurn::default();
    assert_eq!(turn.partial("hel"), "hel");
    turn.append("hello");
    assert_eq!(turn.partial("wor"), "hello wor");
    assert_eq!(turn.partial(""), "hello");
    assert_eq!(turn.finish("world"), "hello world");
    assert_eq!(turn.finish(""), "");
    assert_eq!(turn.finish("again"), "again");
}

#[tokio::test]
async fn deepgram_utterance_end_flushes_accumulated_segments_and_skips_empty_silence() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        // Turn 1: finalized window without speech_final, then UtteranceEnd.
        send_json(&mut socket, &json!({"type": "SpeechStarted"})).await;
        let rest = read_binary_at_least(&mut socket, &seen, ramp().len()).await;
        assert_eq!(rest, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hello"}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "world"}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
        )
        .await;

        // Turn 2: empty finalized silence followed by UtteranceEnd must NOT emit Final.
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": ""}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 2.0}),
        )
        .await;

        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = deepgram_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hello");
    assert_eq!(partial(next_stt(session.events()).await), "hello world");
    // UtteranceEnd flushes the accumulated segments as Final, then SpeechStopped.
    let (text, duration_ms) = final_(next_stt(session.events()).await);
    assert_eq!(text, "hello world");
    assert!(duration_ms.is_some());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    // Empty silence + UtteranceEnd emits only SpeechStopped, never an empty Final.
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));

    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn flux_vad_session_maps_turn_info_without_finalizing_eager_turns() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "Connected", "request_id": "req_flux"}),
        )
        .await;
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "StartOfTurn",
                "turn_index": 0,
                "audio_window_start": 0.0,
                "audio_window_end": 1.0,
            }),
        )
        .await;
        let rest = read_binary_at_least(&mut socket, &seen, ramp().len() * 2).await;
        assert_eq!(rest, [ramp(), ramp()].concat());
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "Update",
                "transcript": "hel",
                "turn_index": 0,
            }),
        )
        .await;
        // A repeated Update with the same text must not reach the caller twice.
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "Update",
                "transcript": "hel",
                "turn_index": 0,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "EagerEndOfTurn",
                "transcript": "hello",
                "turn_index": 0,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "TurnResumed",
                "transcript": "hell",
                "turn_index": 0,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "EndOfTurn",
                "transcript": "hello world",
                "turn_index": 0,
                "trigger": "model",
            }),
        )
        .await;
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = flux_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hel");
    assert_eq!(
        partial(next_stt(session.events()).await),
        "hello",
        "EagerEndOfTurn is only a partial, never a Final"
    );
    assert_eq!(
        partial(next_stt(session.events()).await),
        "hell",
        "TurnResumed continues the same turn"
    );
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello world".to_owned(), Some(200)),
        "only EndOfTurn finishes the turn"
    );
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=0.7&eot_timeout_ms=5000"
    );
    assert_eq!(seen.headers["authorization"], "Token sk-test");
    assert!(!seen.headers.contains_key("openai-beta"));
    assert_eq!(seen.binary, [ramp(), ramp(), ramp()].concat());
    assert_eq!(
        seen.frames,
        vec![json!({"type": "CloseStream"})],
        "Flux sends no session.update, Finalize, or KeepAlive"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn flux_manual_session_uses_force_end_turn_and_close_stream() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "Connected", "request_id": "req_flux"}),
        )
        .await;
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "Update",
                "transcript": "hel",
                "turn_index": 0,
            }),
        )
        .await;
        let second = next_binary(&mut socket, &seen).await;
        assert_eq!(second, ramp());
        let force = next_json(&mut socket, &seen).await;
        assert_eq!(force, json!({"type": "ForceEndTurn"}));
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "EndOfTurn",
                "transcript": "hello world",
                "turn_index": 0,
                "trigger": "manual",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(flux_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hel");
    session.send_pcm16(&ramp());
    session.commit();
    session.finish();
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello world".to_owned(), Some(200))
    );
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000"
    );
    assert_eq!(seen.headers["authorization"], "Token sk-test");
    assert_eq!(seen.binary, [ramp(), ramp()].concat());
    assert_eq!(
        seen.frames,
        vec![
            json!({"type": "ForceEndTurn"}),
            json!({"type": "CloseStream"})
        ],
        "manual Flux uses ForceEndTurn and CloseStream, never Finalize or KeepAlive"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn flux_manual_empty_audio_is_skipped_and_empty_end_of_turn_emits_final() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "Connected", "request_id": "req_flux"}),
        )
        .await;
        // No binary frame may precede ForceEndTurn for an empty audio chunk.
        let force = next_json(&mut socket, &seen).await;
        assert_eq!(force, json!({"type": "ForceEndTurn"}));
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(
            &mut socket,
            &json!({
                "type": "TurnInfo",
                "event": "EndOfTurn",
                "transcript": "",
                "turn_index": 0,
                "trigger": "manual",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(flux_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&[]);
    session.commit();
    session.finish();
    let final_event = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("an empty EndOfTurn finishes the manual turn immediately");
    assert_eq!(final_(final_event), (String::new(), Some(0)));
    let closed = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("the manual Flux session closes after the empty final");
    assert!(matches!(closed, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.binary.is_empty(), "empty audio is never sent");
    assert_eq!(
        seen.frames,
        vec![
            json!({"type": "ForceEndTurn"}),
            json!({"type": "CloseStream"})
        ]
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn flux_provider_errors_are_scrubbed_and_close_once() {
    for fatal in [false, true] {
        let (base, task) = fake_socket(move |mut socket, seen| async move {
            send_json(
                &mut socket,
                &json!({"type": "Connected", "request_id": "req_flux"}),
            )
            .await;
            let error = if fatal {
                json!({
                    "type": "FatalError",
                    "error": {"code": "INTERNAL", "message": "sk-test is not available"},
                })
            } else {
                json!({
                    "type": "Error",
                    "code": "UNAUTHORIZED",
                    "description": "sk-test is not accepted here",
                })
            };
            send_json(&mut socket, &error).await;
            read_until_close(&mut socket, &seen).await;
        })
        .await;
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        let mut session = client
            .connect_realtime_stt(flux_request(&base))
            .await
            .unwrap();
        assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
        match next_stt(session.events()).await {
            SttEvent::Error(ModelError::ProviderStream { message, .. }) => {
                assert_eq!(
                    message,
                    if fatal {
                        "[redacted] is not available"
                    } else {
                        "[redacted] is not accepted here"
                    }
                );
            }
            other => panic!("expected a scrubbed provider error, got {other:?}"),
        }
        assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
        assert!(session.is_closed());
        drop(session);
        assert!(task.await.unwrap().lock().unwrap().closed);
    }
}

#[test]
fn flux_endpoint_derives_v2_listen_and_eot_controls() {
    fn request(base_url: &str) -> RealtimeSttRequest<'_> {
        RealtimeSttRequest {
            base_url,
            api_key: "sk-test",
            model: "flux-general-en",
            provider: "deepgram",
            provider_scope: ProviderScope::Space,
            protocol: ProviderProtocol::ChatCompletions,
            dialect: SttDialect::DeepgramFlux,
            language: None,
            turn_detection: None,
        }
    }
    let manual_url = "wss://api.deepgram.com/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000";
    let manual = stt_endpoint(&request("https://api.deepgram.com")).unwrap();
    assert_eq!(manual.url, manual_url);
    assert_eq!(
        manual.headers,
        vec![("authorization", "Token sk-test".to_owned())]
    );
    assert_eq!(
        stt_endpoint(&request("https://api.deepgram.com/v2"))
            .unwrap()
            .url,
        manual_url
    );
    assert_eq!(
        stt_endpoint(&request("https://api.deepgram.com/v1"))
            .unwrap()
            .url,
        manual_url,
        "a configured v1 base names the Flux v2 endpoint"
    );
    assert_eq!(
        stt_endpoint(&request("https://api.deepgram.com/v2/listen"))
            .unwrap()
            .url,
        manual_url,
        "a base that already names /listen is not appended twice"
    );
    assert_eq!(
        stt_endpoint(&request("https://gw.example.com/v1/deepgram"))
            .unwrap()
            .url,
        "wss://gw.example.com/v1/deepgram/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000",
        "only a trailing version segment is replaced; an earlier v1 prefix stays"
    );
    assert_eq!(
        stt_endpoint(&request("https://gw.example.com/v1/deepgram/v2"))
            .unwrap()
            .url,
        "wss://gw.example.com/v1/deepgram/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000",
        "the trailing v2 is kept while an earlier v1 prefix stays"
    );
    let prefixed = stt_endpoint(&request("https://gw.example.com/deepgram/v1/")).unwrap();
    assert_eq!(
        prefixed.url,
        "wss://gw.example.com/deepgram/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000"
    );
    let mut vad = request("https://api.deepgram.com");
    vad.turn_detection = Some(SttTurnDetection::ServerVad);
    assert_eq!(
        stt_endpoint(&vad).unwrap().url,
        "wss://api.deepgram.com/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=0.7&eot_timeout_ms=5000"
    );
    let mut semantic = request("https://api.deepgram.com");
    semantic.turn_detection = Some(SttTurnDetection::SemanticVad {
        eagerness: SttEagerness::Auto,
    });
    assert!(
        stt_endpoint(&semantic)
            .unwrap()
            .url
            .ends_with("&eot_threshold=0.7&eot_timeout_ms=5000")
    );
    let mut lang = request("https://api.deepgram.com");
    lang.language = Some("en-US");
    assert_eq!(
        stt_endpoint(&lang).unwrap().url,
        manual_url,
        "a Flux Model names its language in the model id, not the query"
    );
    let mut keyed = request("https://api.deepgram.com");
    keyed.api_key = " sk-test ";
    assert_eq!(
        stt_endpoint(&keyed).unwrap().headers[0],
        ("authorization", "Token sk-test".to_owned())
    );
    let mut keyless = request("https://api.deepgram.com");
    keyless.api_key = "";
    assert!(stt_endpoint(&keyless).unwrap().headers.is_empty());
    assert!(stt_endpoint(&request("ftp://api.deepgram.com")).is_err());
    assert_eq!(
        SttDialect::from(neha::model::StreamingTranscribeKind::DeepgramFlux),
        SttDialect::DeepgramFlux
    );
    assert_eq!(
        turn_detection_settings(SttDialect::DeepgramFlux, None),
        Value::Null
    );
    assert_eq!(
        turn_detection_settings(SttDialect::DeepgramFlux, Some(SttTurnDetection::ServerVad)),
        Value::Null
    );
}

#[test]
fn flux_turn_info_frames_map_turns_and_errors() {
    use super::SttFrame;

    let secrets = neha::redact::SecretSet::single("sk-test");
    assert!(
        stt_frame(
            &json!({"type": "Connected", "request_id": "req_flux"}),
            &secrets
        )
        .is_none()
    );
    assert!(matches!(
        stt_frame(
            &json!({"type": "TurnInfo", "event": "StartOfTurn", "transcript": ""}),
            &secrets
        ),
        Some(SttFrame::SpeechStarted)
    ));
    let partial = |value: Value| match stt_frame(&value, &secrets) {
        Some(SttFrame::Partial(text)) => text,
        other => panic!("expected a partial, got {other:?}"),
    };
    assert_eq!(
        partial(json!({"type": "TurnInfo", "event": "Update", "transcript": "hel"})),
        "hel"
    );
    assert_eq!(
        partial(json!({"type": "TurnInfo", "event": "EagerEndOfTurn", "transcript": "hello"})),
        "hello",
        "EagerEndOfTurn stays a partial"
    );
    assert_eq!(
        partial(json!({"type": "TurnInfo", "event": "TurnResumed", "transcript": "hell"})),
        "hell",
        "TurnResumed stays a partial"
    );
    assert!(
        stt_frame(
            &json!({"type": "TurnInfo", "event": "Update", "transcript": ""}),
            &secrets
        )
        .is_none()
    );
    assert!(
        stt_frame(
            &json!({"type": "TurnInfo", "event": "EagerEndOfTurn", "transcript": "   "}),
            &secrets
        )
        .is_none()
    );
    let final_text = |value: Value| match stt_frame(&value, &secrets) {
        Some(SttFrame::Final(text)) => text,
        other => panic!("expected a final, got {other:?}"),
    };
    assert_eq!(
        final_text(json!({
            "type": "TurnInfo",
            "event": "EndOfTurn",
            "transcript": "hello world",
            "trigger": "model",
        })),
        "hello world"
    );
    assert_eq!(
        final_text(json!({"type": "TurnInfo", "event": "EndOfTurn", "transcript": ""})),
        "",
        "an empty EndOfTurn is still a Final"
    );
    assert!(
        stt_frame(
            &json!({"type": "TurnInfo", "event": "Unknown", "transcript": "x"}),
            &secrets
        )
        .is_none()
    );
    assert!(
        matches!(
            stt_frame(
                &json!({
                    "type": "Warning",
                    "code": "FORCE_END_TURN_NO_ACTIVE_TURN",
                    "description": "ForceEndTurn was sent while no turn was active",
                }),
                &secrets
            ),
            Some(SttFrame::Final(text)) if text.is_empty()
        ),
        "a ForceEndTurn with no active turn releases the manual turn with an empty Final"
    );
    assert!(
        stt_frame(
            &json!({"type": "Warning", "code": "SOME_OTHER_WARNING"}),
            &secrets
        )
        .is_none(),
        "other Flux warnings carry no transcript event"
    );
    for (error, expected) in [
        (
            json!({"type": "Error", "code": "sk-test-code"}),
            "[redacted]-code",
        ),
        (
            json!({
                "type": "FatalError",
                "error": {"code": "INTERNAL", "message": "sk-test fatal"},
            }),
            "[redacted] fatal",
        ),
        (
            json!({"type": "Error", "description": "sk-test is not accepted"}),
            "[redacted] is not accepted",
        ),
    ] {
        match stt_frame(&error, &secrets) {
            Some(SttFrame::Failed(ModelError::ProviderStream { message, .. })) => {
                assert_eq!(message, expected);
            }
            other => panic!("expected a scrubbed provider error, got {other:?}"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn flux_idle_pings_the_provider_without_json_keepalive() {
    let pinged = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&pinged);
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "Connected", "request_id": "req_flux"}),
        )
        .await;
        let message = socket
            .next()
            .await
            .expect("a frame")
            .expect("a clean frame");
        let Message::Ping(payload) = message else {
            panic!("expected a Flux WebSocket Ping, not JSON KeepAlive: {message:?}");
        };
        assert!(payload.is_empty());
        seen.lock().unwrap().pings += 1;
        notifier.notify_one();
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(flux_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    tokio::time::timeout(Duration::from_secs(60), pinged.notified())
        .await
        .expect("a WebSocket Ping after 20 idle seconds");
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.pings, 1);
    assert_eq!(
        seen.frames,
        vec![json!({"type": "CloseStream"})],
        "Flux never receives the Nova JSON KeepAlive"
    );
    assert_eq!(
        seen.uri,
        "/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=1.0&eot_timeout_ms=30000"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn flux_force_end_turn_warning_without_active_turn_emits_empty_final_immediately() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "Connected", "request_id": "req_flux"}),
        )
        .await;
        let force = next_json(&mut socket, &seen).await;
        assert_eq!(force, json!({"type": "ForceEndTurn"}));
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(
            &mut socket,
            &json!({
                "type": "Warning",
                "code": "FORCE_END_TURN_NO_ACTIVE_TURN",
                "description": "ForceEndTurn was sent while no turn was active",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut session = client
        .connect_realtime_stt(flux_request(&base))
        .await
        .unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&[]);
    session.commit();
    session.finish();
    let final_event = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("the no-active-turn Warning releases the manual turn immediately");
    assert_eq!(final_(final_event), (String::new(), Some(0)));
    let closed = tokio::time::timeout(Duration::from_secs(1), next_stt(session.events()))
        .await
        .expect("the session closes after the empty final instead of waiting for the deadline");
    assert!(matches!(closed, SttEvent::Closed));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.binary.is_empty());
    assert_eq!(
        seen.frames,
        vec![
            json!({"type": "ForceEndTurn"}),
            json!({"type": "CloseStream"})
        ]
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn deepgram_nova_utterance_end_flushes_accumulated_segments() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({"type": "SpeechStarted", "channel": [0, 1], "timestamp": 1.0}),
        )
        .await;
        let rest = read_binary_at_least(&mut socket, &seen, ramp().len() * 2).await;
        assert_eq!(rest, [ramp(), ramp()].concat());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "hello"}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "world"}]},
                "is_final": true,
                "speech_final": false,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
        )
        .await;
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = deepgram_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    session.send_pcm16(&ramp());
    assert_eq!(partial(next_stt(session.events()).await), "hello");
    assert_eq!(partial(next_stt(session.events()).await), "hello world");
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("hello world".to_owned(), Some(200)),
        "UtteranceEnd flushes finalized segments when speech_final never arrived"
    );
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/v1/listen?model=nova-3&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&language=en-US&vad_events=true&utterance_end_ms=1000&endpointing=300"
    );
    assert_eq!(seen.binary, [ramp(), ramp(), ramp()].concat());
    assert_eq!(seen.frames, vec![json!({"type": "CloseStream"})]);
    assert!(seen.closed);
}

#[tokio::test]
async fn deepgram_nova_empty_utterance_end_drops_the_orphan_speech_start() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let first = next_binary(&mut socket, &seen).await;
        assert_eq!(first, ramp());
        send_json(
            &mut socket,
            &json!({"type": "SpeechStarted", "channel": [0, 1], "timestamp": 1.0}),
        )
        .await;
        let second = read_binary_at_least(&mut socket, &seen, ramp().len()).await;
        assert_eq!(second, ramp());
        // The first utterance ends with no transcript at all.
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 1.0}),
        )
        .await;
        let third = read_binary_at_least(&mut socket, &seen, ramp().len()).await;
        assert_eq!(third, ramp());
        send_json(
            &mut socket,
            &json!({"type": "SpeechStarted", "channel": [0, 1], "timestamp": 2.0}),
        )
        .await;
        let fourth = read_binary_at_least(&mut socket, &seen, ramp().len()).await;
        assert_eq!(fourth, ramp());
        send_json(
            &mut socket,
            &json!({
                "type": "Results",
                "channel": {"alternatives": [{"transcript": "tail"}]},
                "is_final": true,
                "speech_final": true,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "UtteranceEnd", "channel": [0, 1], "last_word_end": 2.0}),
        )
        .await;
        let close = next_json(&mut socket, &seen).await;
        assert_eq!(close, json!({"type": "CloseStream"}));
        send_json(&mut socket, &json!({"type": "CloseStream"})).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let mut request = deepgram_request(&base);
    request.turn_detection = Some(SttTurnDetection::ServerVad);
    let mut session = client.connect_realtime_stt(request).await.unwrap();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Ready));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    session.send_pcm16(&ramp());
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStarted
    ));
    session.send_pcm16(&ramp());
    assert_eq!(
        final_(next_stt(session.events()).await),
        ("tail".to_owned(), Some(100)),
        "the next Final is measured from its own speech start, not the empty one"
    );
    assert!(matches!(
        next_stt(session.events()).await,
        SttEvent::SpeechStopped
    ));
    session.finish();
    assert!(matches!(next_stt(session.events()).await, SttEvent::Closed));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.binary, [ramp(), ramp(), ramp(), ramp()].concat());
    assert_eq!(seen.frames, vec![json!({"type": "CloseStream"})]);
    assert!(seen.closed);
}

#[test]
fn stt_audio_queue_is_bounded_and_reserves_control_slots() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    let (commands, mut command_rx) = mpsc::channel(STT_AUDIO_QUEUE_CAPACITY + STT_CONTROL_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let uncommitted = Arc::new(AtomicU64::new(0));
    let session = RealtimeSttSession {
        commands,
        events,
        closed: Arc::clone(&closed),
        finished: AtomicBool::new(false),
        uncommitted: Arc::clone(&uncommitted),
    };

    for _ in 0..STT_AUDIO_QUEUE_CAPACITY {
        assert!(session.send_pcm16(&[0; 32]));
    }
    assert_eq!(
        uncommitted.load(Ordering::SeqCst),
        (STT_AUDIO_QUEUE_CAPACITY as u64) * 32
    );
    assert!(
        !session.send_pcm16(&[0; 32]),
        "overflow PCM16 frames must be rejected instead of buffering without bound"
    );
    assert_eq!(
        uncommitted.load(Ordering::SeqCst),
        (STT_AUDIO_QUEUE_CAPACITY as u64) * 32,
        "dropped overflow audio must not be counted in uncommitted duration"
    );

    // Commits fill up to the dedicated Finish reserve; a commit beyond that
    // drops without clearing uncommitted audio bytes, and single-shot finish()
    // still fits into its dedicated slot.
    let commit_slots = STT_CONTROL_RESERVE - STT_FINISH_RESERVE;
    for _ in 0..commit_slots {
        session.commit();
    }
    uncommitted.store(64, Ordering::SeqCst);
    session.commit();
    assert_eq!(
        uncommitted.load(Ordering::SeqCst),
        64,
        "a rejected commit must preserve uncommitted audio bytes"
    );
    session.finish();
    session.finish();

    for _ in 0..STT_AUDIO_QUEUE_CAPACITY {
        assert!(matches!(command_rx.try_recv(), Ok(SttCommand::Audio(_))));
    }
    assert!(matches!(
        command_rx.try_recv(),
        Ok(SttCommand::Commit { milliseconds }) if milliseconds == STT_AUDIO_QUEUE_CAPACITY as u64
    ));
    for _ in 1..commit_slots {
        assert!(matches!(
            command_rx.try_recv(),
            Ok(SttCommand::Commit { milliseconds: 0 })
        ));
    }
    assert!(matches!(command_rx.try_recv(), Ok(SttCommand::Finish)));
    assert!(
        command_rx.try_recv().is_err(),
        "second finish() must be a single-shot no-op"
    );

    assert!(session.send_pcm16(&[1, 2]));
    closed.store(true, Ordering::SeqCst);
    assert!(!session.send_pcm16(&[1, 2]));
}

#[test]
fn cosyvoice_command_queue_is_bounded_and_reserves_finish_slot() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let (commands, mut command_rx) = mpsc::channel(TTS_TEXT_QUEUE_CAPACITY + TTS_CONTROL_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let session = CosyVoiceSession {
        commands,
        events,
        closed: Arc::clone(&closed),
    };

    for _ in 0..TTS_TEXT_QUEUE_CAPACITY {
        assert!(session.send_text("hello"));
    }
    assert!(
        !session.send_text("overflow"),
        "overflow text chunks must be rejected once the bounded queue fills"
    );
    session.finish();

    for _ in 0..TTS_TEXT_QUEUE_CAPACITY {
        assert!(matches!(command_rx.try_recv(), Ok(TtsCommand::Text(_))));
    }
    assert!(matches!(command_rx.try_recv(), Ok(TtsCommand::Finish)));

    closed.store(true, Ordering::SeqCst);
    assert!(!session.send_text("after close"));
}
