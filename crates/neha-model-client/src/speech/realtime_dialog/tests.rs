use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::super::ws::Resampler16To24;
use super::{
    CONTROL_CLOSE_RESERVE, CONTROL_QUEUE_CAPACITY, DialogControl, DialogDialect, DialogState,
    EVENT_QUEUE_CAPACITY, INPUT_QUEUE_CAPACITY, MAX_SPEECHES, MAX_TOOL_OUTPUT_IMAGE_BYTES,
    PING_INTERVAL, PONG_TIMEOUT, RealtimeDialogConnection, RealtimeDialogEvent,
    RealtimeDialogRequest, RealtimeDialogSession, RealtimeToolDefinition, RealtimeToolOutputPart,
    RealtimeUsage, TranscriptSource, UNTRUSTED_TOOL_IMAGE_NOTICE, openai_realtime_endpoint,
    prepare_tool_output, qwen_omni_endpoint, qwen_session_is_pcm_rates, realtime_usage,
    session_update,
};
use crate::{ModelClient, ModelError, TransportKind};

type Socket = WebSocketStream<TcpStream>;
type Shared = Arc<Mutex<Seen>>;

/// What the fake Provider saw: its handshake, every frame, and its pings.
#[derive(Debug, Default)]
struct Seen {
    uri: String,
    headers: BTreeMap<String, String>,
    frames: Vec<Value>,
    closed: bool,
    pings: usize,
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

async fn send_json(socket: &mut Socket, frame: &Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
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
            Ok(Message::Binary(_)) => {}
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

/// The next dialog event; a session that stays silent fails the test.
async fn next_event(events: &mut mpsc::Receiver<RealtimeDialogEvent>) -> RealtimeDialogEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event in time")
        .expect("the session stays open")
}

/// Asserts the session sent no event after its last `Closed`.
async fn no_more_events(events: &mut mpsc::Receiver<RealtimeDialogEvent>) {
    let next = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("the event stream ends");
    assert!(next.is_none(), "no event follows Closed, got {next:?}");
}

/// The next event from the session, borrowing the event channel only for the
/// read so the session can still take audio or control calls in between.
async fn next_session_event(session: &mut Box<dyn RealtimeDialogSession>) -> RealtimeDialogEvent {
    next_event(session.events()).await
}

async fn no_more_session_events(session: &mut Box<dyn RealtimeDialogSession>) {
    no_more_events(session.events()).await;
}

fn request<'a>(base_url: &'a str) -> RealtimeDialogRequest<'a> {
    RealtimeDialogRequest {
        base_url,
        api_key: "sk-test",
        model: "gpt-realtime",
        provider: "openai",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        instructions: "You are Neha's live voice.",
        voice: None,
        tools: None,
    }
}

fn client() -> ModelClient {
    ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap()
}

/// Answers the session negotiation: sends `session.created`, reads the
/// client's `session.update`, and confirms 24 kHz PCM in `session.updated`.
async fn complete_handshake(socket: &mut Socket, seen: &Shared) -> Value {
    send_json(
        socket,
        &json!({
            "type": "session.created",
            "session": {"id": "sess_1", "object": "realtime.session", "type": "realtime"},
        }),
    )
    .await;
    let update = next_json(socket, seen).await;
    assert_eq!(update["type"], "session.update");
    send_json(
        socket,
        &json!({
            "type": "session.updated",
            "session": {
                "id": "sess_1",
                "object": "realtime.session",
                "type": "realtime",
                "model": "gpt-realtime",
                "audio": {
                    "input": {"format": {"type": "audio/pcm", "rate": 24000}},
                    "output": {"format": {"type": "audio/pcm", "rate": 24000}},
                },
            },
        }),
    )
    .await;
    update
}

fn qwen_request<'a>(base_url: &'a str) -> RealtimeDialogRequest<'a> {
    RealtimeDialogRequest {
        base_url,
        api_key: "sk-test",
        model: "qwen3.5-omni-flash-realtime",
        provider: "dashscope",
        provider_scope: ProviderScope::Space,
        protocol: ProviderProtocol::ChatCompletions,
        instructions: "You are Neha's live voice.",
        voice: None,
        tools: None,
    }
}

/// Strips the Qwen client-event envelope id so a frame's payload can be
/// compared exactly.
fn without_event_id(mut frame: Value) -> Value {
    if let Some(object) = frame.as_object_mut() {
        object.remove("event_id");
    }
    frame
}

/// Every Qwen-Omni client event carries a unique, non-empty `event_id`.
fn assert_qwen_event_ids(seen: &Seen) {
    let mut ids = BTreeSet::new();
    for (index, frame) in seen.frames.iter().enumerate() {
        let id = frame["event_id"]
            .as_str()
            .unwrap_or_else(|| panic!("Qwen client event {index} carries no event_id: {frame}"));
        assert!(!id.is_empty(), "event {index} has an empty event_id");
        assert!(
            ids.insert(id.to_owned()),
            "event {index} repeats event_id {id}"
        );
    }
}

/// Answers the Qwen-Omni negotiation: `session.created`, the client's
/// `session.update`, then a nested 16 kHz / 24 kHz `session.updated`.
async fn qwen_complete_handshake(socket: &mut Socket, seen: &Shared) -> Value {
    send_json(
        socket,
        &json!({
            "type": "session.created",
            "session": {"id": "sess_q", "type": "realtime"},
        }),
    )
    .await;
    let update = next_json(socket, seen).await;
    assert_eq!(update["type"], "session.update");
    assert!(
        update["event_id"].as_str().is_some_and(|id| !id.is_empty()),
        "the Qwen session.update carries an event_id"
    );
    send_json(
        socket,
        &json!({
            "type": "session.updated",
            "session": {
                "id": "sess_q",
                "type": "realtime",
                "audio": {
                    "input": {"format": {"type": "pcm", "sample_rate": 16000}},
                    "output": {"format": {"type": "pcm", "sample_rate": 24000}},
                },
            },
        }),
    )
    .await;
    update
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

fn resampled_ramp(repeats: usize) -> Vec<u8> {
    let mut input = Vec::new();
    for _ in 0..repeats {
        input.extend(ramp());
    }
    Resampler16To24::default().push(&input)
}

fn usage_json() -> Value {
    json!({
        "total_tokens": 160,
        "input_tokens": 140,
        "output_tokens": 20,
        "input_token_details": {
            "text_tokens": 30,
            "audio_tokens": 70,
            "image_tokens": 40,
            "cached_tokens": 10,
            "cached_tokens_details": {"text_tokens": 8, "audio_tokens": 2},
        },
        "output_token_details": {"text_tokens": 5, "audio_tokens": 15},
    })
}

#[tokio::test]
async fn openai_realtime_dialog_speaks_the_ga_protocol_and_maps_events() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let update = complete_handshake(&mut socket, &seen).await;
        assert_eq!(
            update,
            json!({
                "type": "session.update",
                "session": {
                    "type": "realtime",
                    "model": "gpt-realtime",
                    "instructions": "You are Neha's live voice.",
                    "audio": {
                        "input": {
                            "format": {"type": "audio/pcm", "rate": 24000},
                            "transcription": {"model": "gpt-4o-transcribe"},
                            "turn_detection": {
                                "type": "semantic_vad",
                                "eagerness": "auto",
                                "interrupt_response": true,
                            },
                        },
                        "output": {
                            "format": {"type": "audio/pcm", "rate": 24000},
                            "voice": "alloy",
                        },
                    },
                    "tools": [{
                        "type": "function",
                        "name": "delegate_to_bot",
                        "description": "Delegate a request that needs the Bot's tools, Memory, or Space data, and wait for the Bot's result before answering.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "instruction": {
                                    "type": "string",
                                    "description": "What the Bot should do or answer, in the user's words.",
                                },
                            },
                            "required": ["instruction"],
                            "additionalProperties": false,
                        },
                    }],
                    "tool_choice": "auto",
                },
            })
        );
        let append = next_json(&mut socket, &seen).await;
        assert_eq!(append["type"], "input_audio_buffer.append");
        send_json(
            &mut socket,
            &json!({
                "type": "input_audio_buffer.speech_started",
                "item_id": "item_u1",
                "audio_start_ms": 0,
            }),
        )
        .await;
        let append = next_json(&mut socket, &seen).await;
        assert_eq!(append["type"], "input_audio_buffer.append");
        send_json(
            &mut socket,
            &json!({
                "type": "input_audio_buffer.speech_stopped",
                "item_id": "item_u1",
                "audio_end_ms": 100,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.delta",
                "item_id": "item_u1",
                "content_index": 0,
                "delta": "hel",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "item_u1",
                "content_index": 0,
                "transcript": "hello",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_1", "object": "realtime.response", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "item_1",
                    "object": "realtime.item",
                    "type": "message",
                    "status": "in_progress",
                    "role": "assistant",
                    "content": [],
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_audio.delta",
                "response_id": "resp_1",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "delta": STANDARD.encode([1_u8, 2, 3, 4]),
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_audio_transcript.delta",
                "response_id": "resp_1",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "delta": "Hel",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_audio_transcript.done",
                "response_id": "resp_1",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "transcript": "Hello",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.done",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "item_1",
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [],
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {
                    "id": "resp_1",
                    "object": "realtime.response",
                    "status": "completed",
                    "output": [],
                    "usage": usage_json(),
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(!session.is_closed());
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));

    assert!(session.send_pcm16(&ramp()));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputStarted { item_id } => {
            assert_eq!(item_id.as_deref(), Some("item_u1"));
        }
        other => panic!("expected user speech to start, got {other:?}"),
    }
    assert!(session.send_pcm16(&ramp()));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputDelta { item_id, delta } => {
            assert_eq!(item_id, "item_u1");
            assert_eq!(delta, "hel");
        }
        other => panic!("expected an input transcript delta, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputFinished {
            item_id,
            text,
            duration_ms,
        } => {
            assert_eq!(item_id, "item_u1");
            assert_eq!(text, "hello");
            assert_eq!(
                duration_ms, 100,
                "the audio between speech_started and stopped"
            );
        }
        other => panic!("expected a finished input transcript, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputStarted {
            item_id,
            response_id,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected an output start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputAudio { item_id, bytes } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(bytes, vec![1, 2, 3, 4]);
        }
        other => panic!("expected output audio, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputTranscriptDelta { item_id, delta } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(delta, "Hel");
        }
        other => panic!("expected an output transcript delta, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputTranscriptDone {
            item_id,
            transcript,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(transcript, "Hello");
        }
        other => panic!("expected a finished output transcript, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputFinished {
            item_id,
            response_id,
            status,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "completed");
        }
        other => panic!("expected a finished output item, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Usage(usage) => assert_eq!(
            usage,
            RealtimeUsage {
                input_tokens: 140,
                output_tokens: 20,
                input_text_tokens: 30,
                input_audio_tokens: 70,
                image_input_tokens: 40,
                output_text_tokens: 5,
                output_audio_tokens: 15,
                cached_input_tokens: 10,
                cached_text_input_tokens: 8,
                cached_audio_input_tokens: 2,
                cached_image_input_tokens: 0,
            }
        ),
        other => panic!("expected usage before the response finishes, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "completed");
        }
        other => panic!("expected a finished response, got {other:?}"),
    }
    session.close();
    assert!(session.is_closed());
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    no_more_session_events(&mut session).await;
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.uri, "/v1/realtime?model=gpt-realtime");
    assert_eq!(seen.headers["authorization"], "Bearer sk-test");
    assert!(
        !seen.headers.contains_key("openai-beta"),
        "the GA protocol carries no beta header"
    );
    assert_eq!(
        appended_audio(&seen),
        resampled_ramp(2),
        "16 kHz input reaches the Provider as 24 kHz PCM"
    );
    assert_eq!(seen.frames.len(), 3, "the update and two audio frames");
    assert!(seen.closed);
}

#[tokio::test]
async fn ready_waits_for_session_created_update_and_updated() {
    // A Provider error before `session.updated` fails the connection; no
    // session is returned, so no Ready event is ever produced.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_1"}}),
        )
        .await;
        let update = next_json(&mut socket, &seen).await;
        assert_eq!(update["type"], "session.update");
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {"message": "session negotiation failed for sk-test"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let error = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .err()
        .expect("an error before session.updated fails");
    match error {
        ModelError::ProviderStream { message, .. } => {
            assert_eq!(message, "session negotiation failed for [redacted]");
        }
        other => panic!("expected a scrubbed provider error, got {other:?}"),
    }
    assert!(task.await.unwrap().lock().unwrap().closed);

    // An effective session that is not 24 kHz PCM on both legs is a protocol
    // error, before any event is produced.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_1"}}),
        )
        .await;
        next_json(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "session.updated",
                "session": {
                    "type": "realtime",
                    "audio": {
                        "input": {"format": {"type": "audio/pcm", "rate": 16000}},
                        "output": {"format": {"type": "audio/pcm", "rate": 24000}},
                    },
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let error = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .err()
        .expect("a 16 kHz session is not accepted");
    assert!(matches!(error, ModelError::Protocol { .. }), "{error:?}");
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn session_update_waits_for_created_and_ready_waits_for_updated() {
    let update_seen = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_update = Arc::clone(&update_seen);
    let handler_release = Arc::clone(&release);
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        let early = tokio::time::timeout(Duration::from_millis(100), socket.next()).await;
        assert!(
            early.is_err(),
            "the client waits for session.created before sending session.update"
        );
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_1"}}),
        )
        .await;
        let update = next_json(&mut socket, &seen).await;
        assert_eq!(update["type"], "session.update");
        handler_update.notify_one();
        handler_release.notified().await;
        send_json(
            &mut socket,
            &json!({
                "type": "session.updated",
                "session": {
                    "type": "realtime",
                    "audio": {
                        "input": {"format": {"type": "audio/pcm", "rate": 24000}},
                        "output": {"format": {"type": "audio/pcm", "rate": 24000}},
                    },
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let connect_base = base.clone();
    let mut connect = Box::pin(tokio::spawn(async move {
        let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
        client
            .connect_openai_realtime_dialog(request(&connect_base))
            .await
    }));
    tokio::time::timeout(Duration::from_secs(5), update_seen.notified())
        .await
        .expect("the client sends session.update after session.created");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut connect)
            .await
            .is_err(),
        "the connection waits for session.updated before returning"
    );
    release.notify_one();
    let mut session = tokio::time::timeout(Duration::from_secs(5), connect)
        .await
        .expect("the connection returns after session.updated")
        .unwrap()
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_never_becomes_ready_times_out() {
    let (base, task) = fake_socket(|socket, _seen| async move {
        // Accept the WebSocket but never send `session.created`.
        let _held = socket;
        std::future::pending::<()>().await;
    })
    .await;
    let error = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .err()
        .expect("an unanswered negotiation times out");
    assert!(
        matches!(
            error,
            ModelError::Transport {
                kind: TransportKind::Timeout,
                ref detail,
            } if detail == "the realtime dialog session did not become ready in time"
        ),
        "{error:?}"
    );
    task.abort();
}

#[tokio::test]
async fn resampling_carries_odd_chunks_across_input_frames() {
    let expected = resampled_ramp(1);
    let expected_len = expected.len();
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        let mut received = 0_usize;
        loop {
            let frame = next_json(&mut socket, &seen).await;
            assert_eq!(frame["type"], "input_audio_buffer.append");
            received += STANDARD
                .decode(frame["audio"].as_str().unwrap())
                .unwrap()
                .len();
            if received == expected_len {
                break;
            }
        }
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "item_u1",
                "content_index": 0,
                "transcript": "odd chunks",
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    let ramp = ramp();
    for chunk in [
        &ramp[..1],
        &ramp[1..4],
        &ramp[4..5],
        &ramp[5..1333],
        &ramp[1333..],
    ] {
        assert!(session.send_pcm16(chunk));
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputFinished {
            item_id,
            text,
            duration_ms,
        } => {
            assert_eq!(item_id, "item_u1");
            assert_eq!(text, "odd chunks");
            assert_eq!(duration_ms, 0, "no speech markers were reported");
        }
        other => panic!("expected a finished input transcript, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);

    let seen = task.await.unwrap();
    assert_eq!(appended_audio(&seen.lock().unwrap()), expected);
}

#[tokio::test]
async fn function_calls_return_output_and_wait_for_the_active_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "delegate_to_bot",
                    "arguments": "",
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.function_call_arguments.delta",
                "response_id": "resp_1",
                "item_id": "fc_1",
                "output_index": 0,
                "delta": "{\"instruction\":",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.function_call_arguments.done",
                "response_id": "resp_1",
                "item_id": "fc_1",
                "output_index": 0,
                "arguments": "{\"instruction\":\"summarize\"}",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.done",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "delegate_to_bot",
                    "arguments": "{\"instruction\":\"summarize\"}",
                },
            }),
        )
        .await;
        let output = next_json(&mut socket, &seen).await;
        assert_eq!(
            output,
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "{\"status\":\"ok\"}",
                },
            })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.next())
                .await
                .is_err(),
            "response.create waits for the active response to finish"
        );
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {
                    "id": "resp_1",
                    "status": "completed",
                    "usage": {"input_tokens": 10, "output_tokens": 2},
                },
            }),
        )
        .await;
        let create = next_json(&mut socket, &seen).await;
        assert_eq!(create, json!({"type": "response.create"}));
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_2"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_2", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(
                response_id, "resp_1",
                "the created response id reaches the caller"
            );
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ToolCall {
            call_id,
            item_id,
            response_id,
            name,
            arguments,
        } => {
            assert_eq!(call_id, "call_1");
            assert_eq!(item_id, "fc_1");
            assert_eq!(
                response_id.as_deref(),
                Some("resp_1"),
                "the tool call names the response it belongs to"
            );
            assert_eq!(name, "delegate_to_bot");
            assert_eq!(arguments, "{\"instruction\":\"summarize\"}");
        }
        other => panic!("expected one tool call, got {other:?}"),
    }
    session
        .send_tool_output("call_1", "{\"status\":\"ok\"}")
        .unwrap();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Usage(usage) => {
            assert_eq!(usage.input_tokens, 10);
            assert_eq!(usage.output_tokens, 2);
        }
        other => panic!("expected usage, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "completed");
        }
        other => panic!("expected a finished response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(
                response_id, "resp_2",
                "the tool result's response reports its own id"
            );
        }
        other => panic!("expected the tool response to start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_2");
            assert_eq!(status, "completed");
        }
        other => panic!("expected the tool response to finish, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 3, "update, tool output item, response");
    assert_eq!(seen.frames[1]["item"]["type"], "function_call_output");
    assert_eq!(seen.frames[2]["type"], "response.create");
    assert!(seen.closed);
}

#[test]
fn usage_maps_text_audio_and_cached_tokens() {
    let usage = realtime_usage(&usage_json());
    assert_eq!(
        usage,
        RealtimeUsage {
            input_tokens: 140,
            output_tokens: 20,
            input_text_tokens: 30,
            input_audio_tokens: 70,
            image_input_tokens: 40,
            output_text_tokens: 5,
            output_audio_tokens: 15,
            cached_input_tokens: 10,
            cached_text_input_tokens: 8,
            cached_audio_input_tokens: 2,
            cached_image_input_tokens: 0,
        }
    );
    let folded: Usage = usage.into();
    assert_eq!(
        folded,
        Usage {
            uncached_input: 130,
            cache_read: 10,
            cache_write: 0,
            output: 20,
            reasoning: 0,
            web_search_requests: 0,
        }
    );

    // A Provider that reports only the detailed counters still yields totals,
    // and cached details fill in when the flat cached count is absent.
    let usage = realtime_usage(&json!({
        "input_token_details": {
            "text_tokens": 12,
            "audio_tokens": 8,
            "image_tokens": 5,
            "cached_tokens_details": {"text_tokens": 3, "audio_tokens": 1},
        },
        "output_token_details": {"text_tokens": 2, "audio_tokens": 6},
    }));
    assert_eq!(
        usage,
        RealtimeUsage {
            input_tokens: 25,
            output_tokens: 8,
            input_text_tokens: 12,
            input_audio_tokens: 8,
            image_input_tokens: 5,
            output_text_tokens: 2,
            output_audio_tokens: 6,
            cached_input_tokens: 4,
            cached_text_input_tokens: 3,
            cached_audio_input_tokens: 1,
            cached_image_input_tokens: 0,
        }
    );

    // Image tokens count toward the input total, and cached image tokens fold
    // into the cached details fallback.
    let usage = realtime_usage(&json!({
        "input_tokens": 200,
        "output_tokens": 30,
        "input_token_details": {
            "text_tokens": 40,
            "audio_tokens": 80,
            "image_tokens": 80,
            "cached_tokens_details": {
                "text_tokens": 10,
                "audio_tokens": 5,
                "image_tokens": 5,
            },
        },
        "output_token_details": {"text_tokens": 10, "audio_tokens": 20},
    }));
    assert_eq!(
        usage,
        RealtimeUsage {
            input_tokens: 200,
            output_tokens: 30,
            input_text_tokens: 40,
            input_audio_tokens: 80,
            image_input_tokens: 80,
            output_text_tokens: 10,
            output_audio_tokens: 20,
            cached_input_tokens: 20,
            cached_text_input_tokens: 10,
            cached_audio_input_tokens: 5,
            cached_image_input_tokens: 5,
        }
    );
}

#[tokio::test]
async fn truncate_sends_exact_parameters_and_cancel_reaches_an_active_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {"id": "item_1", "type": "message", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_audio.delta",
                "response_id": "resp_1",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "delta": STANDARD.encode([9_u8, 9]),
            }),
        )
        .await;
        let truncate = next_json(&mut socket, &seen).await;
        assert_eq!(
            truncate,
            json!({
                "type": "conversation.item.truncate",
                "item_id": "item_1",
                "content_index": 0,
                "audio_end_ms": 1234,
            })
        );
        let cancel = next_json(&mut socket, &seen).await;
        assert_eq!(cancel, json!({"type": "response.cancel"}));
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_1", "status": "cancelled"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputStarted { .. }
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputAudio { bytes, .. } => assert_eq!(bytes, vec![9, 9]),
        other => panic!("expected output audio, got {other:?}"),
    }
    session.truncate("item_1", 0, 1234);
    session.cancel();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "cancelled");
        }
        other => panic!("expected a cancelled response, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);

    // Cancelling with no active response sends no frame, so an idle barge-in
    // never draws a Provider error.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.cancel();
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 1, "only the session update was written");
    assert!(seen.closed);
}

#[tokio::test]
async fn a_truncate_rejection_ends_the_session_with_an_error_and_one_closed() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {"id": "item_1", "type": "message", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_audio.delta",
                "response_id": "resp_1",
                "item_id": "item_1",
                "delta": STANDARD.encode([1_u8]),
            }),
        )
        .await;
        let truncate = next_json(&mut socket, &seen).await;
        assert_eq!(truncate["type"], "conversation.item.truncate");
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {"message": "truncate failed for sk-test"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputStarted { .. }
    ));
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputAudio { .. }
    ));
    session.truncate("item_1", 0, 0);
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(error) => match error {
            ModelError::ProviderStream { message, .. } => {
                assert_eq!(message, "truncate failed for [redacted]");
            }
            other => panic!("expected a provider error, got {other:?}"),
        },
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn provider_failures_are_scrubbed_and_end_with_one_closed() {
    // A Provider `error` event ends the session after one scrubbed error.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {"type": "invalid_request_error", "message": "sk-test is not accepted here"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(error) => match error {
            ModelError::ProviderStream { message, .. } => {
                assert_eq!(message, "[redacted] is not accepted here");
            }
            other => panic!("expected a provider error, got {other:?}"),
        },
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);

    // A failed input transcription cannot be recorded, so the session ends
    // the same way.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.failed",
                "error": {"message": "the utterance failed for sk-test"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(error) => match error {
            ModelError::ProviderStream { message, .. } => {
                assert_eq!(message, "the utterance failed for [redacted]");
            }
            other => panic!("expected a provider error, got {other:?}"),
        },
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);

    // A Provider-initiated close is a transport failure, not a clean end.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        close_from_server(&mut socket).await;
        seen.lock().unwrap().closed = true;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(error) => assert!(
            matches!(
                error,
                ModelError::Transport {
                    kind: TransportKind::Stream,
                    ..
                }
            ),
            "{error:?}"
        ),
        other => panic!("expected a transport error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn tenant_sessions_are_refused_under_an_outbound_proxy_and_deployments_are_trusted() {
    let proxied = neha_net::net::SecurityPolicy {
        outbound_proxy: Some("http://127.0.0.1:9".into()),
        ..neha_net::net::SecurityPolicy::default()
    };
    let error = ModelClient::new(proxied)
        .unwrap()
        .connect_openai_realtime_dialog(request("http://127.0.0.1:1/v1"))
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

    let strict = neha_net::net::SecurityPolicy {
        allow_private_endpoints: false,
        ..neha_net::net::SecurityPolicy::default()
    };
    let mut personal = request("http://127.0.0.1:1/v1");
    personal.provider_scope = ProviderScope::Personal;
    let error = ModelClient::new(strict)
        .unwrap()
        .connect_openai_realtime_dialog(personal)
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

    // A Deployment Provider is trusted even under the proxy.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let client = ModelClient::new(neha_net::net::SecurityPolicy {
        outbound_proxy: Some("http://127.0.0.1:9".into()),
        ..neha_net::net::SecurityPolicy::default()
    })
    .unwrap();
    let mut request = request(&base);
    request.provider_scope = ProviderScope::Deployment;
    let mut session = client
        .connect_openai_realtime_dialog(request)
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn context_injections_are_system_items_with_optional_voice_and_disabled_tools() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        let first = next_json(&mut socket, &seen).await;
        assert_eq!(
            first,
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{"type": "input_text", "text": "record event 1"}],
                },
            })
        );
        let second = next_json(&mut socket, &seen).await;
        assert_eq!(
            second,
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{"type": "input_text", "text": "record event 2"}],
                },
            })
        );
        let create = next_json(&mut socket, &seen).await;
        assert_eq!(
            create,
            json!({
                "type": "response.create",
                "response": {"tool_choice": "none"},
            }),
            "an injected context response never calls a tool"
        );
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_ctx"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_ctx", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session
        .inject_context("record event 1".to_owned(), false)
        .unwrap();
    session.inject_context("   ".to_owned(), true).unwrap();
    session
        .inject_context("record event 2".to_owned(), true)
        .unwrap();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(
                response_id, "resp_ctx",
                "the injected context response reports its real id"
            );
        }
        other => panic!("expected the injected response to start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_ctx");
            assert_eq!(status, "completed");
        }
        other => panic!("expected the injected response to finish, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames
            .iter()
            .filter(|frame| frame["type"] == "response.create")
            .count(),
        1,
        "a blank injection asks for no response"
    );
    assert!(seen.closed);
}

#[test]
fn the_input_queue_is_bounded_while_control_work_still_queues() {
    let (audio, mut audio_rx) = mpsc::channel::<Vec<u8>>(INPUT_QUEUE_CAPACITY);
    let (control, mut control_rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY + CONTROL_CLOSE_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let session = RealtimeDialogConnection {
        audio,
        control,
        events,
        closed: Arc::clone(&closed),
        dialect: DialogDialect::OpenAi,
    };
    for _ in 0..INPUT_QUEUE_CAPACITY {
        assert!(session.send_pcm16(&[0, 0]));
    }
    assert!(
        !session.send_pcm16(&[0, 0]),
        "a full input queue answers congestion with false"
    );
    assert!(
        session.inject_context("context".to_owned(), false).is_ok(),
        "control work is not dropped when input saturates"
    );
    assert!(matches!(
        control_rx.try_recv(),
        Ok(DialogControl::InjectContext { .. })
    ));
    assert_eq!(audio_rx.try_recv().unwrap(), vec![0, 0]);
    assert!(
        session.send_pcm16(&[0, 0]),
        "space in the queue admits audio"
    );

    closed.store(true, Ordering::SeqCst);
    assert!(!session.send_pcm16(&[0, 0]));
    assert!(session.inject_context("x".to_owned(), false).is_err());
    assert!(session.send_tool_output("call_1", "{}").is_err());
}

#[test]
fn the_control_queue_is_bounded_and_reserves_close_slot() {
    let (audio, _audio_rx) = mpsc::channel::<Vec<u8>>(1);
    let (control, mut control_rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY + CONTROL_CLOSE_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let session = RealtimeDialogConnection {
        audio,
        control,
        events,
        closed: Arc::clone(&closed),
        dialect: DialogDialect::OpenAi,
    };

    for _ in 0..CONTROL_QUEUE_CAPACITY {
        assert!(session.inject_context("ctx".to_owned(), false).is_ok());
    }
    let overflow = session.inject_context("overflow".to_owned(), false);
    assert!(
        matches!(
            overflow,
            Err(ModelError::Transport {
                kind: TransportKind::Stream,
                ..
            })
        ),
        "a full control queue must return a stream transport error, got {overflow:?}"
    );
    // Lossy controls drop cleanly without panicking or consuming the close reserve.
    session.cancel();
    // Close still fits in its reserved slot.
    session.close();
    assert!(session.is_closed());

    for _ in 0..CONTROL_QUEUE_CAPACITY {
        assert!(matches!(
            control_rx.try_recv(),
            Ok(DialogControl::InjectContext { .. })
        ));
    }
    assert!(matches!(control_rx.try_recv(), Ok(DialogControl::Close)));
}

#[tokio::test]
async fn closing_and_dropping_end_the_session_and_close_the_socket() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.close();
    assert!(session.is_closed());
    assert!(!session.send_pcm16(&[0, 0]));
    assert!(session.inject_context("x".to_owned(), false).is_err());
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);

    // Dropping the session without `close` still closes its socket.
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.closed, "dropping the session closes the socket");
}

#[tokio::test(start_paused = true)]
async fn the_session_pings_the_provider_every_twenty_seconds() {
    let pinged = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&pinged);
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        while let Some(frame) = socket.next().await {
            match frame {
                Ok(Message::Ping(payload)) => {
                    seen.lock().unwrap().pings += 1;
                    notifier.notify_one();
                    socket.send(Message::Pong(payload)).await.unwrap();
                }
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(Message::Text(text)) => seen
                    .lock()
                    .unwrap()
                    .frames
                    .push(serde_json::from_str(text.as_str()).unwrap()),
                Ok(Message::Binary(_) | Message::Pong(_) | Message::Frame(_)) => {}
            }
        }
        let _ = socket.close(None).await;
        seen.lock().unwrap().closed = true;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    tokio::time::timeout(Duration::from_secs(60), pinged.notified())
        .await
        .expect("the session pings the Provider every 20 seconds");
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    assert!(seen.lock().unwrap().pings >= 1);
}

#[tokio::test]
async fn custom_tool_definitions_enter_the_session_update_in_order() {
    let tools = vec![
        RealtimeToolDefinition {
            name: "delegate_to_bot".to_owned(),
            description: "Delegate to the Bot.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"instruction": {"type": "string"}},
                "required": ["instruction"],
                "additionalProperties": false,
            }),
        },
        RealtimeToolDefinition {
            name: "inspect_screen".to_owned(),
            description: "Look at the Bot's Screen.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "minLength": 1, "maxLength": 1000},
                },
                "required": ["question"],
                "additionalProperties": false,
            }),
        },
        RealtimeToolDefinition {
            name: "pause_or_stop_work".to_owned(),
            description: "Pause the Screen or stop the current Run.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["pause_screen", "resume_screen", "stop_run"],
                    },
                },
                "required": ["action"],
                "additionalProperties": false,
            }),
        },
    ];
    let expected: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name.clone(),
                "description": tool.description.clone(),
                "parameters": tool.parameters.clone(),
            })
        })
        .collect();
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        let update = complete_handshake(&mut socket, &seen).await;
        assert_eq!(
            update["session"]["tools"],
            Value::Array(expected),
            "the Talker's tools replace the default list verbatim"
        );
        assert_eq!(update["session"]["tool_choice"], "auto");
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut request = request(&base);
    request.tools = Some(&tools);
    let mut session = client()
        .connect_openai_realtime_dialog(request)
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn tool_output_parts_send_text_images_and_one_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let parts = vec![
        RealtimeToolOutputPart::Text("status: ok".to_owned()),
        RealtimeToolOutputPart::Text("code: ok".to_owned()),
        RealtimeToolOutputPart::Image {
            media_type: "image/jpeg".to_owned(),
            bytes: vec![1, 2, 3],
        },
        RealtimeToolOutputPart::Image {
            media_type: "image/png".to_owned(),
            bytes: vec![4, 5],
        },
    ];
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session
        .send_tool_output_parts("call_img", &parts, true)
        .unwrap();
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.len(),
        4,
        "update, function output, image message, response"
    );
    assert_eq!(
        seen.frames[1],
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call_output",
                "call_id": "call_img",
                "output": "status: ok\ncode: ok",
            },
        })
    );
    assert_eq!(
        seen.frames[2],
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [
                    {"type": "input_text", "text": UNTRUSTED_TOOL_IMAGE_NOTICE},
                    {
                        "type": "input_image",
                        "image_url": format!(
                            "data:image/jpeg;base64,{}",
                            STANDARD.encode([1_u8, 2, 3])
                        ),
                    },
                    {
                        "type": "input_image",
                        "image_url": format!(
                            "data:image/png;base64,{}",
                            STANDARD.encode([4_u8, 5])
                        ),
                    },
                ],
            },
        })
    );
    assert_eq!(seen.frames[3], json!({"type": "response.create"}));
    assert!(seen.closed);
}

#[tokio::test]
async fn a_late_tool_output_after_barge_sends_no_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "input_audio_buffer.speech_started",
                "item_id": "item_u1",
                "audio_start_ms": 0,
            }),
        )
        .await;
        let output = next_json(&mut socket, &seen).await;
        assert_eq!(
            output,
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": "call_late",
                    "output": "late result",
                },
            })
        );
        let image = next_json(&mut socket, &seen).await;
        assert_eq!(image["item"]["role"], "user");
        assert_eq!(image["item"]["content"].as_array().unwrap().len(), 2);
        assert_eq!(
            image["item"]["content"][0],
            json!({"type": "input_text", "text": UNTRUSTED_TOOL_IMAGE_NOTICE})
        );
        assert_eq!(
            image["item"]["content"][1],
            json!({
                "type": "input_image",
                "image_url": format!(
                    "data:image/webp;base64,{}",
                    STANDARD.encode([7_u8, 8])
                ),
            })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.next())
                .await
                .is_err(),
            "a late result queues no response while the cancelled response ends"
        );
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_1", "status": "cancelled"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputStarted { item_id } => {
            assert_eq!(item_id.as_deref(), Some("item_u1"));
        }
        other => panic!("expected user speech to start, got {other:?}"),
    }
    session
        .send_tool_output_parts(
            "call_late",
            &[
                RealtimeToolOutputPart::Text("late result".to_owned()),
                RealtimeToolOutputPart::Image {
                    media_type: "image/webp".to_owned(),
                    bytes: vec![7, 8],
                },
            ],
            false,
        )
        .unwrap();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "cancelled");
        }
        other => panic!("expected the cancelled response to finish, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 3, "update, output, image message");
    assert!(
        seen.frames
            .iter()
            .all(|frame| frame["type"] != "response.create"),
        "a late tool output never asks for a response"
    );
    assert!(seen.closed);
}

#[test]
fn tool_output_parts_validate_images_and_join_text() {
    let (output, images) = prepare_tool_output(&[
        RealtimeToolOutputPart::Text("first".to_owned()),
        RealtimeToolOutputPart::Text("second".to_owned()),
        RealtimeToolOutputPart::Image {
            media_type: "image/jpg".to_owned(),
            bytes: vec![1, 2],
        },
        RealtimeToolOutputPart::Image {
            media_type: " IMAGE/PNG ".to_owned(),
            bytes: vec![3],
        },
    ])
    .unwrap();
    assert_eq!(output, "first\nsecond");
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].media_type, "image/jpeg");
    assert_eq!(images[0].bytes, vec![1, 2]);
    assert_eq!(images[1].media_type, "image/png");
    assert_eq!(images[1].bytes, vec![3]);

    let image = |media_type: &str, bytes: usize| RealtimeToolOutputPart::Image {
        media_type: media_type.to_owned(),
        bytes: vec![0; bytes],
    };
    let too_many = prepare_tool_output(&[
        image("image/png", 1),
        image("image/png", 1),
        image("image/png", 1),
    ])
    .unwrap_err();
    assert!(
        matches!(
            too_many,
            ModelError::Request {
                status: 400,
                ref detail,
                ..
            } if detail.contains("at most 2 images")
        ),
        "{too_many:?}"
    );
    let too_big = prepare_tool_output(&[
        image("image/jpeg", MAX_TOOL_OUTPUT_IMAGE_BYTES / 2 + 1),
        image("image/jpeg", MAX_TOOL_OUTPUT_IMAGE_BYTES / 2 + 1),
    ])
    .unwrap_err();
    assert!(
        matches!(
            too_big,
            ModelError::Request {
                status: 400,
                ref detail,
                ..
            } if detail.contains("exceed")
        ),
        "{too_big:?}"
    );
    let unsupported = prepare_tool_output(&[image("image/gif", 1)]).unwrap_err();
    assert!(
        matches!(
            unsupported,
            ModelError::Request {
                status: 400,
                ref detail,
                ..
            } if detail.contains("image/jpeg")
        ),
        "{unsupported:?}"
    );
    let empty = prepare_tool_output(&[image("image/png", 0)]).unwrap_err();
    assert!(
        matches!(
            empty,
            ModelError::Request {
                status: 400,
                ref detail,
                ..
            } if detail.contains("empty")
        ),
        "{empty:?}"
    );

    let (audio, _audio_rx) = mpsc::channel(1);
    let (control, mut control_rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY + CONTROL_CLOSE_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let session = RealtimeDialogConnection {
        audio,
        control,
        events,
        closed: Arc::new(AtomicBool::new(false)),
        dialect: DialogDialect::OpenAi,
    };
    let error = session
        .send_tool_output_parts("call_1", &[image("image/gif", 1)], true)
        .unwrap_err();
    assert!(matches!(error, ModelError::Request { status: 400, .. }));
    assert!(
        control_rx.try_recv().is_err(),
        "an invalid tool output queues no frame"
    );
}

#[tokio::test]
async fn qwen_omni_realtime_dialog_speaks_the_dashscope_protocol_and_maps_events() {
    let tools = vec![
        RealtimeToolDefinition {
            name: "delegate_to_bot".to_owned(),
            description: "Delegate to the Bot.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"instruction": {"type": "string"}},
                "required": ["instruction"],
                "additionalProperties": false,
            }),
        },
        RealtimeToolDefinition {
            name: "pause_or_stop_work".to_owned(),
            description: "Pause or stop work.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["pause_screen", "resume_screen", "stop_run"],
                    },
                },
                "required": ["action"],
                "additionalProperties": false,
            }),
        },
    ];
    let expected_update = json!({
        "type": "session.update",
        "session": {
            "modalities": ["text", "audio"],
            "voice": "Tina",
            "instructions": "You are Neha's live voice.",
            "audio": {
                "input": {"format": {"type": "pcm", "sample_rate": 16000}},
                "output": {"format": {"type": "pcm", "sample_rate": 24000}},
            },
            "input_audio_transcription": {"model": "qwen3-asr-flash-realtime"},
            "turn_detection": {"type": "semantic_vad"},
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "delegate_to_bot",
                        "description": "Delegate to the Bot.",
                        "parameters": {
                            "type": "object",
                            "properties": {"instruction": {"type": "string"}},
                            "required": ["instruction"],
                            "additionalProperties": false,
                        },
                    },
                },
                {
                    "type": "function",
                    "function": {
                        "name": "pause_or_stop_work",
                        "description": "Pause or stop work.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "action": {
                                    "type": "string",
                                    "enum": ["pause_screen", "resume_screen", "stop_run"],
                                },
                            },
                            "required": ["action"],
                            "additionalProperties": false,
                        },
                    },
                },
            ],
        },
    });
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        let update = qwen_complete_handshake(&mut socket, &seen).await;
        assert_eq!(without_event_id(update), expected_update);
        let append = next_json(&mut socket, &seen).await;
        assert_eq!(append["type"], "input_audio_buffer.append");
        send_json(
            &mut socket,
            &json!({
                "type": "input_audio_buffer.speech_started",
                "item_id": "item_u1",
                "audio_start_ms": 0,
            }),
        )
        .await;
        let append = next_json(&mut socket, &seen).await;
        assert_eq!(append["type"], "input_audio_buffer.append");
        send_json(
            &mut socket,
            &json!({
                "type": "input_audio_buffer.speech_stopped",
                "item_id": "item_u1",
                "audio_end_ms": 100,
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.delta",
                "item_id": "item_u1",
                "text": "你",
                "stash": "好",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.delta",
                "item_id": "item_u1",
                "text": "你好",
                "stash": "",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "item_u1",
                "transcript": "你好",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_q", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_q",
                "output_index": 0,
                "item": {
                    "id": "item_1",
                    "type": "message",
                    "role": "assistant",
                    "status": "in_progress",
                    "content": [],
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.audio.delta",
                "response_id": "resp_q",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "delta": STANDARD.encode([1_u8, 2, 3, 4]),
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.audio_transcript.delta",
                "response_id": "resp_q",
                "item_id": "item_1",
                "delta": "Hel",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.audio_transcript.done",
                "response_id": "resp_q",
                "item_id": "item_1",
                "transcript": "Hello",
            }),
        )
        .await;
        // Qwen-Omni may repeat the same item's transcript on the text stream;
        // the adapter must not emit the item's transcript twice.
        send_json(
            &mut socket,
            &json!({
                "type": "response.text.delta",
                "response_id": "resp_q",
                "item_id": "item_1",
                "delta": "Hello",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.text.done",
                "response_id": "resp_q",
                "item_id": "item_1",
                "text": "Hello",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.done",
                "response_id": "resp_q",
                "output_index": 0,
                "item": {
                    "id": "item_1",
                    "type": "message",
                    "role": "assistant",
                    "status": "completed",
                    "content": [],
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {
                    "id": "resp_q",
                    "status": "completed",
                    "usage": {
                        "total_tokens": 160,
                        "input_tokens": 140,
                        "output_tokens": 20,
                        "input_tokens_details": {"text_tokens": 100, "audio_tokens": 40},
                        "output_tokens_details": {"text_tokens": 5, "audio_tokens": 15},
                    },
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut request = qwen_request(&base);
    request.tools = Some(&tools);
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(request)
        .await
        .unwrap();
    assert!(!session.is_closed());
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    assert!(session.send_pcm16(&ramp()));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputStarted { item_id } => {
            assert_eq!(item_id.as_deref(), Some("item_u1"));
        }
        other => panic!("expected user speech to start, got {other:?}"),
    }
    assert!(session.send_pcm16(&ramp()));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputDelta { item_id, delta } => {
            assert_eq!(item_id, "item_u1");
            assert_eq!(
                delta, "你好",
                "Qwen text+stash partial is normalized to the appended text"
            );
        }
        other => panic!("expected an input transcript delta, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputFinished {
            item_id,
            text,
            duration_ms,
        } => {
            assert_eq!(item_id, "item_u1");
            assert_eq!(text, "你好");
            assert_eq!(duration_ms, 100);
        }
        other => panic!("expected a finished input transcript, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_q");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputStarted {
            item_id,
            response_id,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(response_id, "resp_q");
        }
        other => panic!("expected an output start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputAudio { item_id, bytes } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(bytes, vec![1, 2, 3, 4]);
        }
        other => panic!("expected output audio, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputTranscriptDelta { item_id, delta } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(delta, "Hel");
        }
        other => panic!("expected an output transcript delta, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputTranscriptDone {
            item_id,
            transcript,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(transcript, "Hello");
        }
        other => panic!("expected a finished output transcript, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputFinished {
            item_id,
            response_id,
            status,
        } => {
            assert_eq!(item_id, "item_1");
            assert_eq!(response_id, "resp_q");
            assert_eq!(status, "completed");
        }
        other => panic!("expected a finished output item, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Usage(usage) => assert_eq!(
            usage,
            RealtimeUsage {
                input_tokens: 140,
                output_tokens: 20,
                input_text_tokens: 100,
                input_audio_tokens: 40,
                image_input_tokens: 0,
                output_text_tokens: 5,
                output_audio_tokens: 15,
                cached_input_tokens: 0,
                cached_text_input_tokens: 0,
                cached_audio_input_tokens: 0,
                cached_image_input_tokens: 0,
            }
        ),
        other => panic!("expected usage before the response finishes, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_q");
            assert_eq!(status, "completed");
        }
        other => panic!("expected a finished response, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    no_more_session_events(&mut session).await;
    drop(session);

    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.uri,
        "/api-ws/v1/realtime?model=qwen3.5-omni-flash-realtime"
    );
    assert_eq!(seen.headers["authorization"], "Bearer sk-test");
    assert!(!seen.headers.contains_key("openai-beta"));
    assert_eq!(seen.frames.len(), 3, "update and two raw 16 kHz appends");
    assert_eq!(
        appended_audio(&seen),
        [ramp(), ramp()].concat(),
        "Qwen-Omni input is sent as raw 16 kHz PCM"
    );
    assert_qwen_event_ids(&seen);
    assert!(seen.closed);
}

#[tokio::test]
async fn qwen_omni_tools_are_nested_and_tool_output_requests_a_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        let update = qwen_complete_handshake(&mut socket, &seen).await;
        let tools = update["session"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1, "the default Qwen tool set is delegate_to_bot");
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["function"]["name"], "delegate_to_bot");
        assert_eq!(
            tools[0]["function"]["description"],
            "Delegate a request that needs the Bot's tools, Memory, or Space data, and wait for the Bot's result before answering."
        );
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_q",
                    "name": "delegate_to_bot",
                    "arguments": "",
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.function_call_arguments.done",
                "response_id": "resp_1",
                "item_id": "fc_1",
                "output_index": 0,
                "arguments": "{\"instruction\":\"check\"}",
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.done",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_q",
                    "name": "delegate_to_bot",
                    "arguments": "{\"instruction\":\"check\"}",
                },
            }),
        )
        .await;
        let output = next_json(&mut socket, &seen).await;
        assert_eq!(
            without_event_id(output.clone()),
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": "call_q",
                    "output": "{\"status\":\"ok\"}",
                },
            })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.next())
                .await
                .is_err(),
            "response.create waits for the active response to finish"
        );
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_1", "status": "completed"},
            }),
        )
        .await;
        let create = next_json(&mut socket, &seen).await;
        assert_eq!(without_event_id(create), json!({"type": "response.create"}));
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_2"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_2", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_1");
        }
        other => panic!("expected a started response, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ToolCall {
            call_id,
            item_id,
            response_id,
            name,
            arguments,
        } => {
            assert_eq!(call_id, "call_q");
            assert_eq!(item_id, "fc_1");
            assert_eq!(
                response_id.as_deref(),
                Some("resp_1"),
                "the Qwen tool call names the response it belongs to"
            );
            assert_eq!(name, "delegate_to_bot");
            assert_eq!(arguments, "{\"instruction\":\"check\"}");
        }
        other => panic!("expected one tool call, got {other:?}"),
    }
    session
        .send_tool_output("call_q", "{\"status\":\"ok\"}")
        .unwrap();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "completed");
        }
        other => panic!("expected the first response to finish, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_2");
        }
        other => panic!("expected the tool response to start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_2");
            assert_eq!(status, "completed");
        }
        other => panic!("expected the tool response to finish, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 3, "update, function output, response");
    assert_eq!(seen.frames[1]["item"]["type"], "function_call_output");
    assert_eq!(
        without_event_id(seen.frames[2].clone()),
        json!({"type": "response.create"})
    );
    assert_qwen_event_ids(&seen);
    assert!(seen.closed);
}

#[tokio::test]
async fn qwen_omni_truncate_is_a_no_op_and_cancel_cancels_the_response() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_1"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_1",
                "output_index": 0,
                "item": {"id": "item_1", "type": "message", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.audio.delta",
                "response_id": "resp_1",
                "item_id": "item_1",
                "output_index": 0,
                "content_index": 0,
                "delta": STANDARD.encode([9_u8, 9]),
            }),
        )
        .await;
        let cancel = next_json(&mut socket, &seen).await;
        assert_eq!(cancel["type"], "response.cancel");
        assert!(
            cancel["event_id"].as_str().is_some_and(|id| !id.is_empty()),
            "the Qwen cancel carries an event_id"
        );
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_1", "status": "cancelled"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseStarted { .. }
    ));
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputStarted { .. }
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::OutputAudio { bytes, .. } => assert_eq!(bytes, vec![9, 9]),
        other => panic!("expected output audio, got {other:?}"),
    }
    session.truncate("item_1", 0, 1234);
    session.cancel();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_1");
            assert_eq!(status, "cancelled");
        }
        other => panic!("expected a cancelled response, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.len(),
        2,
        "update and cancel; truncate is a no-op"
    );
    assert!(
        seen.frames
            .iter()
            .all(|frame| frame["type"] != "conversation.item.truncate"),
        "Qwen sends no truncate event"
    );
    assert_qwen_event_ids(&seen);
    assert!(seen.closed);
}

#[tokio::test]
async fn qwen_omni_session_updated_accepts_legacy_pcm_names_and_requires_rates() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_q"}}),
        )
        .await;
        let update = next_json(&mut socket, &seen).await;
        assert_eq!(update["type"], "session.update");
        send_json(
            &mut socket,
            &json!({
                "type": "session.updated",
                "session": {
                    "id": "sess_q",
                    "input_audio_format": "pcm",
                    "output_audio_format": "pcm",
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);

    let (base, task) = fake_socket(|mut socket, seen| async move {
        send_json(
            &mut socket,
            &json!({"type": "session.created", "session": {"id": "sess_q"}}),
        )
        .await;
        next_json(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "session.updated",
                "session": {
                    "id": "sess_q",
                    "audio": {
                        "input": {"format": {"type": "pcm", "sample_rate": 24000}},
                        "output": {"format": {"type": "pcm", "sample_rate": 24000}},
                    },
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let error = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .err()
        .expect("a 24 kHz Qwen input is not accepted");
    assert!(matches!(error, ModelError::Protocol { .. }), "{error:?}");
    assert!(task.await.unwrap().lock().unwrap().closed);

    assert!(!qwen_session_is_pcm_rates(&json!({"session": {}})));
    assert!(qwen_session_is_pcm_rates(&json!({
        "session": {"input_audio_format": "pcm", "output_audio_format": "pcm"}
    })));
    assert!(!qwen_session_is_pcm_rates(&json!({
        "session": {"input_audio_format": "pcm", "output_audio_format": "mp3"}
    })));
}

#[tokio::test]
async fn qwen_omni_errors_are_scrubbed_and_end_with_one_closed() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {"type": "invalid_request_error", "message": "sk-test is not accepted here"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(error) => match error {
            ModelError::ProviderStream { message, .. } => {
                assert_eq!(message, "[redacted] is not accepted here");
            }
            other => panic!("expected a provider error, got {other:?}"),
        },
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn qwen_late_cancel_race_errors_keep_the_session_open() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "code": "invalid_value",
                    "message": "Cancellation failed: no active response found",
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_after_cancel_race"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_after_cancel_race", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_after_cancel_race");
        }
        other => panic!("expected the response after the late cancel error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseFinished { .. }
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn qwen_omni_context_injections_use_a_plain_response_create() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        let context = next_json(&mut socket, &seen).await;
        assert_eq!(
            without_event_id(context),
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{"type": "input_text", "text": "record event"}],
                },
            })
        );
        let create = next_json(&mut socket, &seen).await;
        assert_eq!(
            without_event_id(create),
            json!({"type": "response.create"}),
            "Qwen has no documented tool_choice, so the context response is plain"
        );
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_ctx"}}),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_ctx", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    session
        .inject_context("record event".to_owned(), true)
        .unwrap();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_ctx");
        }
        other => panic!("expected the context response to start, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_ctx");
            assert_eq!(status, "completed");
        }
        other => panic!("expected the context response to finish, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.frames.len(), 3, "update, context item, response");
    assert_qwen_event_ids(&seen);
    assert!(seen.closed);
}

#[tokio::test]
async fn qwen_omni_truncate_drops_deferred_response_without_wire_frame() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        // Start an active response so a spoken context injection is deferred.
        send_json(
            &mut socket,
            &json!({"type": "response.created", "response": {"id": "resp_active"}}),
        )
        .await;
        // Receive the injected context item (its response.create is deferred).
        let context = next_json(&mut socket, &seen).await;
        assert_eq!(
            without_event_id(context),
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{"type": "input_text", "text": "deferred context"}],
                },
            })
        );
        // Send an output item and audio delta so the client sees the response is
        // still live, then wait for the post-truncate marker before finishing.
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_active",
                "output_index": 0,
                "item": {"id": "item_active", "type": "message", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.audio.delta",
                "response_id": "resp_active",
                "item_id": "item_active",
                "output_index": 0,
                "content_index": 0,
                "delta": STANDARD.encode([1_u8, 2]),
            }),
        )
        .await;
        // Complete the active response after receiving the client's follow-up
        // context item (which orders after Truncate on the control channel).
        let marker = next_json(&mut socket, &seen).await;
        assert_eq!(marker["type"], "conversation.item.create");
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_active", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseStarted { .. }
    ));
    session
        .inject_context("deferred context".to_owned(), true)
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputStarted { .. }
    ));
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::OutputAudio { .. }
    ));
    // Truncate on Qwen-Omni must clear the deferred pending_response without
    // writing a conversation.item.truncate wire frame.
    session.truncate("item_active", 0, 100);
    // Queue a silent context item as a synchronization barrier after Truncate.
    session.inject_context("sync".to_owned(), false).unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseFinished { .. }
    ));
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    let frame_types: Vec<&str> = seen
        .frames
        .iter()
        .filter_map(|frame| frame.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(
        frame_types,
        vec![
            "session.update",
            "conversation.item.create",
            "conversation.item.create",
        ],
        "Qwen truncate drops the deferred response.create without sending conversation.item.truncate"
    );
    assert!(seen.closed);
}

#[test]
fn qwen_omni_rejects_image_tool_output_parts() {
    let (audio, _audio_rx) = mpsc::channel(1);
    let (control, mut control_rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY + CONTROL_CLOSE_RESERVE);
    let (_events_tx, events) = mpsc::channel(1);
    let session = RealtimeDialogConnection {
        audio,
        control,
        events,
        closed: Arc::new(AtomicBool::new(false)),
        dialect: DialogDialect::QwenOmni,
    };
    let error = session
        .send_tool_output_parts(
            "call_q",
            &[
                RealtimeToolOutputPart::Text("status: ok".to_owned()),
                RealtimeToolOutputPart::Image {
                    media_type: "image/jpeg".to_owned(),
                    bytes: vec![1, 2],
                },
            ],
            true,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            ModelError::Request {
                status: 400,
                ref detail,
                ..
            } if detail.contains("image")
        ),
        "{error:?}"
    );
    assert!(
        control_rx.try_recv().is_err(),
        "a rejected image queues no frame"
    );
    session
        .send_tool_output("call_q", "{\"status\":\"ok\"}")
        .unwrap();
    assert!(matches!(
        control_rx.try_recv(),
        Ok(DialogControl::ToolOutput { respond: true, .. })
    ));
}

#[test]
fn endpoint_and_session_update_follow_the_ga_realtime_protocol() {
    let endpoint = openai_realtime_endpoint(&request("https://api.openai.com/v1")).unwrap();
    assert_eq!(
        endpoint.url,
        "wss://api.openai.com/v1/realtime?model=gpt-realtime"
    );
    assert_eq!(
        endpoint.headers,
        vec![("authorization", "Bearer sk-test".to_owned())]
    );
    assert!(
        endpoint
            .headers
            .iter()
            .all(|(name, _)| *name != "openai-beta"),
        "GA carries no beta header"
    );

    let prefixed = openai_realtime_endpoint(&request("https://gw.example.com/openai/v1/")).unwrap();
    assert_eq!(
        prefixed.url,
        "wss://gw.example.com/openai/v1/realtime?model=gpt-realtime"
    );
    let bare = openai_realtime_endpoint(&request("http://127.0.0.1:1234")).unwrap();
    assert_eq!(bare.url, "ws://127.0.0.1:1234/realtime?model=gpt-realtime");

    let mut keyed = request("https://api.openai.com/v1");
    keyed.api_key = " sk-test ";
    assert_eq!(
        openai_realtime_endpoint(&keyed).unwrap().headers[0],
        ("authorization", "Bearer sk-test".to_owned())
    );
    let mut keyless = request("https://api.openai.com/v1");
    keyless.api_key = "";
    assert!(
        openai_realtime_endpoint(&keyless)
            .unwrap()
            .headers
            .is_empty()
    );
    assert!(openai_realtime_endpoint(&request("ftp://example.com/v1")).is_err());

    let update = session_update(
        &request("https://api.openai.com/v1"),
        "marin",
        DialogDialect::OpenAi,
    );
    assert_eq!(update["session"]["audio"]["output"]["voice"], "marin");
    assert_eq!(
        update["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
        true
    );

    let qwen = qwen_omni_endpoint(&qwen_request(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
    ))
    .unwrap();
    assert_eq!(
        qwen.url,
        "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen3.5-omni-flash-realtime"
    );
    assert_eq!(
        qwen.headers,
        vec![("authorization", "Bearer sk-test".to_owned())]
    );
    assert!(
        qwen.headers.iter().all(|(name, _)| *name != "openai-beta"),
        "Qwen-Omni carries no beta header"
    );

    let workspace = qwen_omni_endpoint(&qwen_request(
        "https://ws-1.ap-southeast-1.maas.aliyuncs.com",
    ))
    .unwrap();
    assert_eq!(
        workspace.url,
        "wss://ws-1.ap-southeast-1.maas.aliyuncs.com/api-ws/v1/realtime?model=qwen3.5-omni-flash-realtime"
    );
    let already = qwen_omni_endpoint(&qwen_request(
        "wss://dashscope-intl.aliyuncs.com/api-ws/v1/",
    ))
    .unwrap();
    assert_eq!(
        already.url,
        "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime?model=qwen3.5-omni-flash-realtime"
    );

    let qwen_update = session_update(
        &qwen_request("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "Tina",
        DialogDialect::QwenOmni,
    );
    assert_eq!(qwen_update["session"]["voice"], "Tina");
    assert_eq!(
        qwen_update["session"]["tools"][0]["function"]["name"],
        "delegate_to_bot"
    );
    let custom_voice = session_update(
        &qwen_request("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "Cherry",
        DialogDialect::QwenOmni,
    );
    assert_eq!(custom_voice["session"]["voice"], "Cherry");
}

#[tokio::test]
async fn benign_race_error_codes_keep_the_session_open_while_other_errors_remain_fatal() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "code": "response_cancel_not_active",
                    "message": "Cancellation failed: no active response found",
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "code": "conversation_already_has_active_response",
                    "message": "Conversation already has an active response",
                },
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_after_race"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_after_race", "status": "completed"},
            }),
        )
        .await;
        // Any other error code (or missing code) still fails the session.
        send_json(
            &mut socket,
            &json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "code": "invalid_value",
                    "message": "fatal failure for sk-test",
                },
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    // Both benign race errors are ignored; the next event is the real response.
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_after_race");
        }
        other => panic!("expected response after benign race errors, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseFinished {
            response_id,
            status,
        } => {
            assert_eq!(response_id, "resp_after_race");
            assert_eq!(status, "completed");
        }
        other => panic!("expected response finish, got {other:?}"),
    }
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::Error(ModelError::ProviderStream { message, .. }) => {
            assert_eq!(message, "fatal failure for [redacted]");
        }
        other => panic!("expected fatal provider error for unknown code, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    no_more_session_events(&mut session).await;
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[test]
fn realtime_usage_keeps_total_only_cached_tokens_without_a_modality_breakdown() {
    let usage = realtime_usage(&json!({
        "input_tokens": 100,
        "output_tokens": 5,
        "input_token_details": {
            "text_tokens": 60,
            "audio_tokens": 40,
            "cached_tokens": 30,
        },
        "output_token_details": {"text_tokens": 1, "audio_tokens": 4},
    }));
    assert_eq!(
        usage,
        RealtimeUsage {
            input_tokens: 100,
            output_tokens: 5,
            input_text_tokens: 60,
            input_audio_tokens: 40,
            image_input_tokens: 0,
            output_text_tokens: 1,
            output_audio_tokens: 4,
            cached_input_tokens: 30,
            cached_text_input_tokens: 0,
            cached_audio_input_tokens: 0,
            cached_image_input_tokens: 0,
        },
        "a flat cached_tokens total is kept; pricing must not attribute it to images"
    );

    // The legacy object form of cached_tokens still provides per-modality
    // details when cached_tokens_details is absent.
    let usage = realtime_usage(&json!({
        "input_tokens": 100,
        "input_token_details": {
            "text_tokens": 60,
            "audio_tokens": 40,
            "cached_tokens": {"text_tokens": 7, "audio_tokens": 3},
        },
    }));
    assert_eq!(usage.cached_input_tokens, 10);
    assert_eq!(usage.cached_text_input_tokens, 7);
    assert_eq!(usage.cached_audio_input_tokens, 3);
    assert_eq!(usage.cached_image_input_tokens, 0);
}

#[test]
fn dialog_speech_markers_are_bounded_and_evict_the_oldest() {
    let mut state = DialogState {
        dialect: DialogDialect::QwenOmni,
        ..DialogState::default()
    };
    for index in 0..(MAX_SPEECHES + 4) {
        let item = format!("item_{index}");
        state.start_speech(Some(&item));
    }
    assert_eq!(state.speeches.len(), MAX_SPEECHES);
    assert_eq!(
        state
            .speeches
            .front()
            .and_then(|speech| speech.item_id.as_deref()),
        Some("item_4"),
        "the oldest markers are evicted first"
    );
    assert_eq!(
        state
            .speeches
            .back()
            .and_then(|speech| speech.item_id.as_deref()),
        Some("item_35")
    );
}

#[tokio::test(start_paused = true)]
async fn the_session_ends_when_the_provider_stops_answering_pings() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        // Keep the socket open but never read or answer the Ping. Reading it
        // would let tungstenite queue its automatic Pong.
        let _held = socket;
        std::future::pending::<()>().await;
    })
    .await;
    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    let event = tokio::time::timeout(Duration::from_secs(60), session.events().recv())
        .await
        .expect("an unanswered Ping times out")
        .expect("the session reports an error instead of closing silently");
    match event {
        RealtimeDialogEvent::Error(ModelError::Transport {
            kind: TransportKind::Timeout,
            detail,
        }) => assert_eq!(
            detail,
            "the realtime dialog Provider stopped answering WebSocket pings"
        ),
        other => panic!("expected a Ping timeout error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    assert!(session.is_closed());
    drop(session);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn control_and_keepalive_stay_responsive_under_event_backpressure() {
    let audio_frames = EVENT_QUEUE_CAPACITY + 8;
    let flooded = Arc::new(tokio::sync::Notify::new());
    let cancel_received = Arc::new(tokio::sync::Notify::new());
    let flooded_srv = Arc::clone(&flooded);
    let cancel_srv = Arc::clone(&cancel_received);
    let (base, task) = fake_socket(move |mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_bp"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.output_item.added",
                "response_id": "resp_bp",
                "item": {"id": "item_bp", "type": "message"},
            }),
        )
        .await;
        let payload = STANDARD.encode([0_u8, 1]);
        for _ in 0..audio_frames {
            send_json(
                &mut socket,
                &json!({
                    "type": "response.output_audio.delta",
                    "response_id": "resp_bp",
                    "item_id": "item_bp",
                    "delta": payload,
                }),
            )
            .await;
        }
        flooded_srv.notify_one();
        while let Some(frame) = socket.next().await {
            match frame {
                Ok(Message::Text(text)) => {
                    let value: Value = serde_json::from_str(text.as_str()).unwrap();
                    let is_cancel =
                        value.get("type").and_then(Value::as_str) == Some("response.cancel");
                    seen.lock().unwrap().frames.push(value);
                    if is_cancel {
                        cancel_srv.notify_one();
                    }
                }
                Ok(Message::Ping(payload)) => {
                    seen.lock().unwrap().pings += 1;
                    socket.send(Message::Pong(payload)).await.unwrap();
                }
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(Message::Binary(_) | Message::Pong(_) | Message::Frame(_)) => {}
            }
        }
        let _ = socket.close(None).await;
        seen.lock().unwrap().closed = true;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        session.events().recv().await,
        Some(RealtimeDialogEvent::Ready)
    ));
    flooded.notified().await;
    // Let the session task saturate the bounded event queue and hold the next
    // frame in `pending_events` before issuing an out-of-band cancel.
    while session.events().len() < EVENT_QUEUE_CAPACITY {
        tokio::task::yield_now().await;
    }
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }

    // Control frames must flush immediately even while `events` is full.
    session.cancel();
    cancel_received.notified().await;

    // Keepalive must not falsely trip PONG_TIMEOUT while reader.next() is paused.
    tokio::time::advance(PING_INTERVAL + PONG_TIMEOUT + Duration::from_secs(5)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        !session.is_closed(),
        "event backpressure must not trip PONG_TIMEOUT"
    );

    // Draining events resumes the socket reader and delivers every buffered event.
    assert!(matches!(
        session.events().recv().await,
        Some(RealtimeDialogEvent::ResponseStarted { .. })
    ));
    assert!(matches!(
        session.events().recv().await,
        Some(RealtimeDialogEvent::OutputStarted { .. })
    ));
    for _ in 0..audio_frames {
        assert!(matches!(
            session.events().recv().await,
            Some(RealtimeDialogEvent::OutputAudio { .. })
        ));
    }

    session.close();
    assert!(matches!(
        session.events().recv().await,
        Some(RealtimeDialogEvent::Closed)
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test(start_paused = true)]
async fn pong_timeout_still_fires_when_non_pong_frames_flow_without_backpressure() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        let (mut writer, _held_reader) = socket.split();
        // Keep streaming non-Pong frames while never reading/answering Pings.
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let frame = json!({
                "type": "response.output_audio_transcript.delta",
                "item_id": "item_stream",
                "delta": ".",
            });
            if writer.send(Message::text(frame.to_string())).await.is_err() {
                break;
            }
        }
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));

    let outcome = tokio::time::timeout(
        PING_INTERVAL + PONG_TIMEOUT + Duration::from_secs(10),
        async {
            loop {
                match session.events().recv().await {
                    Some(RealtimeDialogEvent::OutputTranscriptDelta { .. }) => continue,
                    other => break other,
                }
            }
        },
    )
    .await
    .expect("unanswered ping must still time out while non-Pong frames flow")
    .expect("the session reports a timeout error");
    match outcome {
        RealtimeDialogEvent::Error(ModelError::Transport {
            kind: TransportKind::Timeout,
            detail,
        }) => assert_eq!(
            detail,
            "the realtime dialog Provider stopped answering WebSocket pings"
        ),
        other => panic!("expected Ping timeout error, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    task.abort();
}

#[tokio::test]
async fn qwen_input_started_takes_item_id_from_conversation_item_created() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.created",
                "item": {"id": "item_a", "type": "message", "role": "assistant"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "conversation.item.created",
                "item": {"id": "item_u2", "type": "message", "role": "user"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({"type": "input_audio_buffer.speech_started"}),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::InputStarted { item_id } => assert_eq!(
            item_id.as_deref(),
            Some("item_u2"),
            "the user item created before speech_started supplies the id"
        ),
        other => panic!("expected user speech to start, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    assert!(task.await.unwrap().lock().unwrap().closed);
}

#[tokio::test]
async fn qwen_odd_pcm_chunks_keep_whole_samples() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        qwen_complete_handshake(&mut socket, &seen).await;
        let first = next_json(&mut socket, &seen).await;
        assert_eq!(first["type"], "input_audio_buffer.append");
        assert_eq!(
            STANDARD.decode(first["audio"].as_str().unwrap()).unwrap(),
            vec![1, 2, 3, 4],
            "the held byte completes the next chunk's first sample"
        );
        let second = next_json(&mut socket, &seen).await;
        assert_eq!(second["type"], "input_audio_buffer.append");
        assert_eq!(
            STANDARD.decode(second["audio"].as_str().unwrap()).unwrap(),
            vec![5, 6]
        );
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_odd", "status": "in_progress"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;
    let mut session = client()
        .connect_qwen_omni_realtime_dialog(qwen_request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));
    assert!(session.send_pcm16(&[1]));
    assert!(session.send_pcm16(&[2, 3, 4]));
    assert!(session.send_pcm16(&[5, 6]));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted { response_id, .. } => {
            assert_eq!(response_id, "resp_odd");
        }
        other => panic!("expected the response after whole-sample appends, got {other:?}"),
    }
    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.frames.len(),
        3,
        "session.update and two whole-sample appends"
    );
    assert_eq!(appended_audio(&seen), vec![1, 2, 3, 4, 5, 6]);
    assert_qwen_event_ids(&seen);
    assert!(seen.closed);
}

#[test]
fn qwen_dual_transcript_streams_emit_only_the_first_source_per_item() {
    let mut qwen = DialogState {
        dialect: DialogDialect::QwenOmni,
        ..DialogState::default()
    };
    assert!(qwen.accept_transcript("item_a", TranscriptSource::AudioTranscript));
    assert!(qwen.accept_transcript("item_a", TranscriptSource::AudioTranscript));
    assert!(!qwen.accept_transcript("item_a", TranscriptSource::Text));
    assert!(qwen.accept_transcript("item_b", TranscriptSource::Text));
    assert!(!qwen.accept_transcript("item_b", TranscriptSource::AudioTranscript));

    // OpenAI keeps both transcript streams unchanged.
    let mut openai = DialogState {
        dialect: DialogDialect::OpenAi,
        ..DialogState::default()
    };
    assert!(openai.accept_transcript("item_a", TranscriptSource::AudioTranscript));
    assert!(openai.accept_transcript("item_a", TranscriptSource::Text));
}

#[test]
fn tool_call_response_id_prefers_the_item_then_the_active_response() {
    let mut state = DialogState {
        dialect: DialogDialect::OpenAi,
        active_response_id: Some("resp_active".to_owned()),
        ..DialogState::default()
    };

    // The item's own response id wins over the active response.
    state.record_tool_call(
        &json!({
            "id": "fc_item",
            "type": "function_call",
            "call_id": "call_item",
            "name": "delegate_to_bot",
            "arguments": "{}",
        }),
        Some("resp_item"),
    );
    state.tool_calls.get_mut("fc_item").unwrap().finalized = true;
    match state.take_tool_call("fc_item").expect("one tool call") {
        RealtimeDialogEvent::ToolCall {
            call_id,
            item_id,
            response_id,
            name,
            arguments,
        } => {
            assert_eq!(call_id, "call_item");
            assert_eq!(item_id, "fc_item");
            assert_eq!(response_id.as_deref(), Some("resp_item"));
            assert_eq!(name, "delegate_to_bot");
            assert_eq!(arguments, "{}");
        }
        other => panic!("expected a tool call, got {other:?}"),
    }

    // Without an item response id, the active `response.created` id is used.
    state.record_tool_call(
        &json!({
            "id": "fc_fallback",
            "type": "function_call",
            "call_id": "call_fallback",
            "name": "delegate_to_bot",
            "arguments": "{}",
        }),
        None,
    );
    state.tool_calls.get_mut("fc_fallback").unwrap().finalized = true;
    match state.take_tool_call("fc_fallback").expect("one tool call") {
        RealtimeDialogEvent::ToolCall {
            item_id,
            response_id,
            ..
        } => {
            assert_eq!(item_id, "fc_fallback");
            assert_eq!(response_id.as_deref(), Some("resp_active"));
        }
        other => panic!("expected a tool call, got {other:?}"),
    }

    // With no response id at all the event says None instead of guessing.
    state.active_response_id = None;
    state.record_tool_call(
        &json!({
            "id": "fc_unknown",
            "type": "function_call",
            "call_id": "call_unknown",
            "name": "delegate_to_bot",
            "arguments": "{}",
        }),
        None,
    );
    state.tool_calls.get_mut("fc_unknown").unwrap().finalized = true;
    match state.take_tool_call("fc_unknown").expect("one tool call") {
        RealtimeDialogEvent::ToolCall { response_id, .. } => assert_eq!(response_id, None),
        other => panic!("expected a tool call, got {other:?}"),
    }
}

#[tokio::test]
async fn response_started_tracks_tools_disabled_for_cancelled_in_flight_vs_deferred_injections() {
    let (base, task) = fake_socket(|mut socket, seen| async move {
        complete_handshake(&mut socket, &seen).await;
        // 1. Idle injection sends item + response.create(tool_choice: none);
        //    caller cancels before response.created arrives, yet the Provider
        //    already started resp_inj (without echoing tool_choice).
        let item = next_json(&mut socket, &seen).await;
        assert_eq!(item["type"], "conversation.item.create");
        let create = next_json(&mut socket, &seen).await;
        assert_eq!(create["type"], "response.create");
        assert_eq!(create["response"]["tool_choice"], "none");
        let cancel = next_json(&mut socket, &seen).await;
        assert_eq!(cancel["type"], "response.cancel");
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_inj", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_inj", "status": "cancelled"},
            }),
        )
        .await;

        // 2. Normal response starts; while it is active an injection is
        //    deferred, then cancelled before response.done. The deferred
        //    response.create is dropped and the next user response must have
        //    tools_disabled = false.
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_user_1", "status": "in_progress"},
            }),
        )
        .await;
        let item2 = next_json(&mut socket, &seen).await;
        assert_eq!(item2["type"], "conversation.item.create");
        let cancel2 = next_json(&mut socket, &seen).await;
        assert_eq!(cancel2["type"], "response.cancel");
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_user_1", "status": "cancelled"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.created",
                "response": {"id": "resp_user_2", "status": "in_progress"},
            }),
        )
        .await;
        send_json(
            &mut socket,
            &json!({
                "type": "response.done",
                "response": {"id": "resp_user_2", "status": "completed"},
            }),
        )
        .await;
        read_until_close(&mut socket, &seen).await;
    })
    .await;

    let mut session = client()
        .connect_openai_realtime_dialog(request(&base))
        .await
        .unwrap();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Ready
    ));

    // Case 1: in-flight injection cancelled before response.created.
    session
        .inject_context("announcement".to_owned(), true)
        .unwrap();
    session.cancel();
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted {
            response_id,
            tools_disabled,
        } => {
            assert_eq!(response_id, "resp_inj");
            assert!(
                tools_disabled,
                "an already-sent injection response stays marked tools_disabled even after cancel"
            );
        }
        other => panic!("expected resp_inj ResponseStarted, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseFinished { .. }
    ));

    // Case 2: normal response starts, injection deferred behind it, then cancelled.
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted {
            response_id,
            tools_disabled,
        } => {
            assert_eq!(response_id, "resp_user_1");
            assert!(!tools_disabled);
        }
        other => panic!("expected resp_user_1 ResponseStarted, got {other:?}"),
    }
    session
        .inject_context("deferred announcement".to_owned(), true)
        .unwrap();
    session.cancel();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseFinished { .. }
    ));
    match next_session_event(&mut session).await {
        RealtimeDialogEvent::ResponseStarted {
            response_id,
            tools_disabled,
        } => {
            assert_eq!(response_id, "resp_user_2");
            assert!(
                !tools_disabled,
                "a cancelled deferred injection must not taint the next normal response"
            );
        }
        other => panic!("expected resp_user_2 ResponseStarted, got {other:?}"),
    }
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::ResponseFinished { .. }
    ));

    session.close();
    assert!(matches!(
        next_session_event(&mut session).await,
        RealtimeDialogEvent::Closed
    ));
    drop(session);
    let seen = task.await.unwrap();
    let seen = seen.lock().unwrap();
    let creates = seen
        .frames
        .iter()
        .filter(|frame| frame["type"] == "response.create")
        .count();
    assert_eq!(
        creates, 1,
        "only the first injection sent response.create; the cancelled deferred one was dropped"
    );
    assert!(seen.closed);
}

#[tokio::test]
async fn response_started_reports_authoritative_tools_disabled_and_ignores_image_user_items() {
    use super::{
        DialogControl, DialogState, PendingResponse, SecretSet, handle_control, handle_event,
    };
    use futures_util::StreamExt;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, connect_async};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        while ws.next().await.is_some() {}
    });
    let (client, _) = connect_async(format!("ws://{addr}")).await.unwrap();
    let (mut writer, _reader) = client.split();
    let mut pending_events = std::collections::VecDeque::new();
    let secrets = SecretSet::default();
    let mut state = DialogState::default();

    // 1. A user response arriving while no ToolsDisabled was written reports tools_disabled = false,
    //    and a spoken injection queued during it defers rather than setting tools_disabled_in_flight.
    handle_event(
        &json!({ "type": "response.created", "response": { "id": "resp_user" } }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert!(matches!(
        pending_events.pop_front().unwrap(),
        RealtimeDialogEvent::ResponseStarted { ref response_id, tools_disabled: false }
            if response_id == "resp_user"
    ));

    handle_control(
        Some(DialogControl::InjectContext {
            text: "Bot finished.".to_owned(),
            speak: true,
        }),
        &mut writer,
        &mut state,
    )
    .await
    .unwrap();
    assert!(!state.tools_disabled_in_flight);
    assert!(matches!(
        state.pending_response,
        Some(PendingResponse::ToolsDisabled)
    ));

    // 2. When the user response finishes, flush_pending_response sends ToolsDisabled and arms
    //    tools_disabled_in_flight, which survives a barge-in Cancel until response.done.
    handle_event(
        &json!({ "type": "response.done", "response": { "id": "resp_user", "status": "completed" } }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert!(state.tools_disabled_in_flight);
    let _ = pending_events.pop_front(); // ResponseFinished for resp_user

    handle_control(Some(DialogControl::Cancel), &mut writer, &mut state)
        .await
        .unwrap();
    assert!(
        state.tools_disabled_in_flight,
        "Cancel must not strip tools_disabled_in_flight from an already-sent ToolsDisabled create"
    );

    handle_event(
        &json!({ "type": "response.created", "response": { "id": "resp_inj" } }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert!(matches!(
        pending_events.pop_front().unwrap(),
        RealtimeDialogEvent::ResponseStarted { ref response_id, tools_disabled: true }
            if response_id == "resp_inj"
    ));

    handle_event(
        &json!({ "type": "response.done", "response": { "id": "resp_inj", "status": "cancelled" } }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert!(!state.tools_disabled_in_flight);
    let _ = pending_events.pop_front(); // ResponseFinished for resp_inj

    // 3. A conversation_already_has_active_response race clears tools_disabled_in_flight.
    handle_control(
        Some(DialogControl::InjectContext {
            text: "Another update.".to_owned(),
            speak: true,
        }),
        &mut writer,
        &mut state,
    )
    .await
    .unwrap();
    assert!(state.tools_disabled_in_flight);
    handle_event(
        &json!({ "type": "error", "error": { "code": "conversation_already_has_active_response" } }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert!(!state.tools_disabled_in_flight);

    // 4. An inspect_screen role:"user" image item never poisons pending_input_item or speeches.
    handle_event(
        &json!({
            "type": "conversation.item.created",
            "item": {
                "id": "item_img_1",
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "screenshot" },
                    { "type": "input_image", "image_url": "data:image/jpeg;base64,AA==" }
                ]
            }
        }),
        &mut writer,
        &mut pending_events,
        &mut state,
        &secrets,
    )
    .await
    .unwrap();
    assert_eq!(state.pending_input_item, None);
    assert!(state.speeches.is_empty());

    drop(writer);
    drop(_reader);
    let _ = server.await;
}
