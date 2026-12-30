//! The CLI client's integration tests: pairing, the command socket, and the
//! run wait.

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::surface::PROTOCOL_VERSION;
use tokio_tungstenite::tungstenite::Message;

use neha_app::client::test_support::{
    disposition_name, open_upload_body, pair_body, pair_url, pairing_code, read_page_for_upload,
    socket_url, ticket_url, wait_for_run_within,
};
use neha_app::client::{
    Credential, PairedComputer, PairingPoll, SignedIn, pair_with_ticket, poll_pairing,
    request_ticket, start_pairing,
};

#[test]
fn a_pairing_code_accepts_every_letter_the_space_issues() {
    // The Space's alphabet keeps 8 and 9; a validator that stopped at 7 would
    // reject about 40% of valid codes before showing them.
    for code in [
        "ABCDEFGH",
        "AB8D9FGH",
        "23456789",
        "ABCDEFGH".to_owned().as_str(),
    ] {
        assert_eq!(pairing_code(code).unwrap(), code);
    }
    for code in ["ABCDEFG1", "ABCDEFG0", "ABCDEFGI", "ABCDEFGO", "abcDEFGH"] {
        assert!(pairing_code(code).is_err(), "{code} must be refused");
    }
}

#[test]
fn a_public_origin_uses_wss() {
    assert_eq!(
        socket_url("https://space.example.com"),
        "wss://space.example.com"
    );
    assert_eq!(
        socket_url("https://space.example.com:8443"),
        "wss://space.example.com:8443"
    );
    assert_eq!(socket_url("http://127.0.0.1:7337"), "ws://127.0.0.1:7337");
}

/// The CLI's credential for a Space at this address.
fn credential_at(address: std::net::SocketAddr) -> Credential {
    Credential {
        url: format!("http://{address}"),
        token: "token".to_owned(),
        account: SignedIn {
            id: Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: false,
            role: Some(neha::role::Role::Member),
        },
        space_id: None,
        address: None,
    }
}

/// Waits for one run against a Space that never answers, and returns the
/// error the wait produced.
async fn timed_out_run_wait(credential: &Credential) -> anyhow::Error {
    tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_run_within(credential, Id::new(), Duration::from_millis(300), |_| {}),
    )
    .await
    .expect("the wait must end")
    .expect_err("a Space that never answers must end the wait")
}

/// Serves a Space that greets the CLI and then never answers a command.
async fn silent_space(listener: tokio::net::TcpListener) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    loop {
        let Some(Ok(message)) = socket.next().await else {
            break;
        };
        let Message::Text(text) = message else {
            continue;
        };
        let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
        if frame["type"] == "hello" {
            let greeting = serde_json::json!({"type": "hello", "version": PROTOCOL_VERSION});
            socket
                .send(Message::Text(greeting.to_string().into()))
                .await
                .unwrap();
        }
    }
}

/// Serves a Space that answers every command with a waiting run view.
async fn waiting_space(listener: tokio::net::TcpListener, run: Id, approval: Id) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    loop {
        let Some(Ok(message)) = socket.next().await else {
            break;
        };
        let Message::Text(text) = message else {
            continue;
        };
        let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
        match frame["type"].as_str() {
            Some("hello") => {
                let greeting = serde_json::json!({"type": "hello", "version": PROTOCOL_VERSION});
                socket
                    .send(Message::Text(greeting.to_string().into()))
                    .await
                    .unwrap();
            }
            Some("command") => {
                let result = serde_json::json!({
                    "id": run,
                    "chat": Id::new(),
                    "bot": Id::new(),
                    "acting": Id::new(),
                    "command": Id::new(),
                    "origin": "user",
                    "quiet": false,
                    "message": Id::new(),
                    "delivered": false,
                    "seq": "0",
                    "status": "waiting",
                    "reply": null,
                    "usage": null,
                    "usage_seq": "0",
                    "error": null,
                    "approval": approval,
                    "vault_request": null,
                    "question": null,
                    "cwd": null,
                    "once_grant": null,
                    "steps": [],
                    "actions": [],
                    "plan": [],
                    "waiting": null,
                });
                let reply = serde_json::json!({
                    "type": "confirmed",
                    "id": frame["id"].clone(),
                    "result": result,
                });
                socket
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_waiting_run_returns_before_the_deadline() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let run = Id::new();
    let approval = Id::new();
    let space = tokio::spawn(waiting_space(listener, run, approval));
    let started = std::time::Instant::now();

    let view = wait_for_run_within(&credential_at(address), run, Duration::from_secs(5), |_| {})
        .await
        .unwrap();

    assert_eq!(view.status, neha::record::RunStatus::Waiting);
    assert_eq!(view.approval, Some(approval));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a waiting run ends the wait immediately, not at the deadline"
    );
    space.abort();
}

#[test]
fn a_page_larger_than_the_limit_is_refused_before_upload() {
    let directory = tempfile::tempdir().unwrap();
    let big = directory.path().join("big.html");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(neha::record::MAX_PAGE_BYTES + 1)
        .unwrap();
    std::fs::write(directory.path().join("small.html"), "<p>hi</p>").unwrap();

    let error = read_page_for_upload(&big).unwrap_err().to_string();
    assert!(error.contains("at most 2 MiB"), "{error}");
    assert_eq!(
        read_page_for_upload(&directory.path().join("small.html")).unwrap(),
        b"<p>hi</p>"
    );
    assert!(read_page_for_upload(directory.path()).is_err());
}

#[tokio::test]
async fn streamed_upload_body_validates_size_and_file_type_before_streaming() {
    let directory = tempfile::tempdir().unwrap();
    let big = directory.path().join("big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    let small = directory.path().join("small.txt");
    std::fs::write(&small, "streamed").unwrap();

    let error = open_upload_body(&big).await.unwrap_err().to_string();
    assert!(error.contains("at most"), "{error}");
    assert!(open_upload_body(directory.path()).await.is_err());
    assert!(open_upload_body(&small).await.is_ok());
}

#[cfg(unix)]
#[test]
fn streamed_upload_body_refuses_a_fifo_before_opening_it() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo creates a FIFO");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), open_upload_body(&fifo)).await
    });
    // A regression leaves a blocking open waiting for a writer; bound the
    // runtime's wait so the failure ends instead of hanging.
    runtime.shutdown_timeout(Duration::from_millis(100));
    let error = result
        .expect("a FIFO upload must not wait for a writer")
        .unwrap_err()
        .to_string();
    assert!(error.contains("not a file"), "{error}");
}

#[test]
fn the_local_pairing_paths_and_body_are_the_pinned_ones() {
    assert_eq!(
        ticket_url("http://127.0.0.1:7337/"),
        "http://127.0.0.1:7337/api/computer/ticket"
    );
    assert_eq!(
        pair_url("http://127.0.0.1:7337/"),
        "http://127.0.0.1:7337/api/computer/pair"
    );
    assert_eq!(
        pair_body("ticket-a", "Ada's Laptop", "/home/ada/.neha/local"),
        serde_json::json!({
            "ticket": "ticket-a",
            "name": "Ada's Laptop",
            "workspace": "/home/ada/.neha/local",
        }),
        "the pairing body carries the ticket, the machine's name, and the Workspace"
    );
}

#[test]
fn a_disposition_names_the_file() {
    assert_eq!(
        disposition_name("attachment; filename*=UTF-8''report.pdf").as_deref(),
        Some("report.pdf")
    );
    assert_eq!(
        disposition_name("attachment; filename*=UTF-8''%E6%8A%A5%E5%91%8A%20v2.txt").as_deref(),
        Some("报告 v2.txt")
    );
    assert_eq!(disposition_name("attachment").as_deref(), None);
    assert_eq!(
        disposition_name("attachment; filename*=UTF-8''%zz").as_deref(),
        None
    );
}

#[tokio::test]
async fn a_space_that_never_answers_ends_the_run_wait() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let space = tokio::spawn(silent_space(listener));

    let started = std::time::Instant::now();
    let error = timed_out_run_wait(&credential_at(address)).await;

    assert!(error.to_string().contains("did not end"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the wait took {:?}",
        started.elapsed()
    );
    space.abort();
}

#[tokio::test]
async fn a_space_that_never_opens_ends_the_run_wait() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let space = tokio::spawn(async move {
        // Accept the connection and never answer the opening handshake.
        let (_stream, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;
    });

    let started = std::time::Instant::now();
    let error = timed_out_run_wait(&credential_at(address)).await;

    assert!(error.to_string().contains("did not end"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the wait took {:?}",
        started.elapsed()
    );
    space.abort();
}

/// Serves a 302 to `location` for every request.
async fn redirecting_space(
    location: String,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::http::header::LOCATION;
    use axum::response::IntoResponse;
    use axum::routing::any;

    let app = Router::new().fallback(any(move || {
        let location = location.clone();
        async move { (StatusCode::FOUND, [(LOCATION, location)]).into_response() }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (address, task)
}

const FAKE_DEVICE: &str = "AAAAAAAAAAAAAAAAAAAAAA";
const FAKE_COMPUTER: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

/// Serves one remote pairing: a start, then pending, approved, and gone polls.
async fn fake_remote_pairing() -> String {
    use std::sync::{Arc, Mutex};

    use axum::extract::{Path, State};
    use axum::response::{IntoResponse as _, Response};
    use axum::{Json, Router, routing::post};

    async fn start(Json(body): Json<serde_json::Value>) -> Json<serde_json::Value> {
        assert_eq!(body["machine"], "laptop");
        assert_eq!(body["workspace"], "/home/ada/neha");
        assert_eq!(body["token"], "machine-token");
        assert_eq!(body["poll_secret"], "poll-secret");
        Json(serde_json::json!({
            "device": FAKE_DEVICE,
            "code": "ABCDEFGH",
            "expires_in": 600,
            "interval": 1,
        }))
    }

    async fn poll(
        State(polls): State<Arc<Mutex<usize>>>,
        Path(device): Path<String>,
        Json(body): Json<serde_json::Value>,
    ) -> Response {
        assert_eq!(device, FAKE_DEVICE);
        assert_eq!(body["secret"], "poll-secret");
        let mut polls = polls.lock().unwrap();
        *polls += 1;
        match *polls {
            1 => Json(serde_json::json!({"state": "pending"})).into_response(),
            2 => Json(serde_json::json!({
                "state": "approved",
                "computer": FAKE_COMPUTER,
            }))
            .into_response(),
            _ => (
                axum::http::StatusCode::NOT_FOUND,
                Json(serde_json::json!({"code": "not_found"})),
            )
                .into_response(),
        }
    }

    let app = Router::new()
        .route("/api/computers/pair", post(start))
        .route("/api/computers/pair/{device}", post(poll))
        .with_state(Arc::new(Mutex::new(0_usize)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the fake Space listens");
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    base
}

#[tokio::test]
async fn a_remote_pairing_starts_polls_and_notices_when_it_is_gone() {
    let space = fake_remote_pairing().await;
    let started = start_pairing(
        &space,
        "laptop",
        "/home/ada/neha",
        "machine-token",
        "poll-secret",
    )
    .await
    .unwrap();
    assert_eq!(started.device, FAKE_DEVICE);
    assert_eq!(started.code, "ABCDEFGH");
    assert_eq!(started.expires_in, 600);
    assert_eq!(started.interval, 1);

    assert_eq!(
        poll_pairing(&space, &started.device, "poll-secret")
            .await
            .unwrap(),
        PairingPoll::Pending
    );
    assert_eq!(
        poll_pairing(&space, &started.device, "poll-secret")
            .await
            .unwrap(),
        PairingPoll::Approved {
            computer: FAKE_COMPUTER.to_owned()
        }
    );
    assert_eq!(
        poll_pairing(&space, &started.device, "poll-secret")
            .await
            .unwrap(),
        PairingPoll::Gone
    );
}

#[tokio::test]
async fn pairing_requests_do_not_follow_redirects() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // A redirect target that counts every connection it receives.
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_address = target.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let target_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = target.accept().await else {
                break;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let (address, space) = redirecting_space(format!("http://{target_address}")).await;
    let space_url = format!("http://{address}");

    let ticket = request_ticket(&space_url, "token").await;
    assert!(
        ticket.is_err(),
        "a redirecting ticket request must not be accepted"
    );
    let paired = pair_with_ticket(
        &space_url,
        "ticket-a",
        "test-machine",
        "/home/ada/.neha/local",
    )
    .await;
    assert!(
        paired.is_err(),
        "a redirecting pairing must not be accepted"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "pairing requests must not follow a redirect"
    );

    space.abort();
    target_task.abort();
}

/// Runs only as the child half of `pairing_requests_bypass_a_system_proxy`.
///
/// The parent starts a fake Space and points the proxy variables at a
/// listener it counts; this child then pairs through the real client. It
/// returns at once when the normal suite runs it.
#[tokio::test]
async fn a_local_pairing_client_child_pairs_around_the_proxy() {
    let Ok(space) = std::env::var("NEHA_PAIRING_CHILD_SPACE") else {
        return;
    };

    let ticket = request_ticket(&space, "token")
        .await
        .expect("the direct ticket request must succeed");
    assert_eq!(ticket, "ticket-from-space");
    assert_eq!(
        pair_with_ticket(
            &space,
            "ticket-from-space",
            "test-machine",
            "/home/ada/.neha/local",
        )
        .await
        .unwrap(),
        PairedComputer {
            computer: "computer-from-space".to_owned(),
            credential: "credential-from-space".to_owned(),
        }
    );
}

#[test]
fn pairing_requests_bypass_a_system_proxy() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Json;
    use axum::Router;
    use axum::routing::post;
    use serde_json::json;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // A proxy that counts every connection it receives.
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_address = proxy_listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        let proxy = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = proxy_listener.accept().await else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });

        // A fake Space on loopback that answers both local pairing routes.
        let app = Router::new()
            .route(
                "/api/computer/ticket",
                post(|| async { Json(json!({"ticket": "ticket-from-space"})) }),
            )
            .route(
                "/api/computer/pair",
                post(|| async {
                    Json(json!({
                        "computer": "computer-from-space",
                        "credential": "credential-from-space",
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let space_address = listener.local_addr().unwrap();
        let space = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let proxy_url = format!("http://{proxy_address}");
        let space_url = format!("http://{space_address}");
        let child = tokio::task::spawn_blocking(move || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("client::a_local_pairing_client_child_pairs_around_the_proxy")
                .arg("--nocapture")
                .env("HTTP_PROXY", &proxy_url)
                .env("HTTPS_PROXY", &proxy_url)
                .env("ALL_PROXY", &proxy_url)
                .env("NEHA_PAIRING_CHILD_SPACE", &space_url)
                .output()
                .expect("the child test process starts")
        })
        .await
        .unwrap();

        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "the child pairing failed: {stdout}\n{stderr}"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "the pairing client must not touch the system proxy"
        );
        space.abort();
        proxy.abort();
    });
}

#[tokio::test]
async fn cli_typed_commands_decode_additive_fields_from_a_newer_space() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let run = Id::new();
    let message = Id::new();
    let sender = Id::new();
    let file = Id::new();

    // A mock Space one release ahead: echoes the caller's protocol version and
    // widens both top-level command results and embedded wire structs with
    // additive fields an N-1 CLI does not know.
    let space = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(frame)) = socket.next().await {
                let Message::Text(text) = frame else {
                    continue;
                };
                let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                match frame["type"].as_str() {
                    Some("hello") => {
                        let greeting = serde_json::json!({
                            "type": "hello",
                            "version": frame["version"].clone(),
                            "future_hello_field": "vNext",
                        });
                        socket
                            .send(Message::Text(greeting.to_string().into()))
                            .await
                            .unwrap();
                    }
                    Some("command") => {
                        let result = match frame["command"]["name"].as_str() {
                            Some("message_send") => serde_json::json!({
                                "message": message,
                                "sender": sender,
                                "targets": [],
                                "future_receipt_field": "vNext",
                            }),
                            Some("automation_list") => serde_json::json!([{
                                "work": work,
                                "bot": bot,
                                "conversation": chat,
                                "creator": sender,
                                "name": "Daily check",
                                "trigger": {"kind": "schedule", "every_seconds": 3600},
                                "prompt": "Summarize status",
                                "time_zone": "UTC",
                                "paused": false,
                                "done": false,
                                "next_due": null,
                                "failures": 0,
                                "seq": "1",
                                "future_work_field": "vNext",
                            }]),
                            Some("automation_history") => serde_json::json!([{
                                "scheduled_at": "2026-01-01T00:00:00Z",
                                "fired_at": "2026-01-01T00:00:01Z",
                                "outcome": {
                                    "kind": "started",
                                    "run": run,
                                    "future_outcome_field": "vNext",
                                },
                                "run_status": "succeeded",
                                "future_fire_field": 42,
                            }]),
                            Some("chat_read") => serde_json::json!({
                                "messages": [{
                                    "id": message,
                                    "chat": chat,
                                    "author": {"kind": "bot", "id": bot},
                                    "acting": sender,
                                    "text": "Done",
                                    "file": null,
                                    "card": {
                                        "kind": "app",
                                        "file": file,
                                        "future_card_field": "vNext",
                                    },
                                    "at": "2026-01-01T00:00:02Z",
                                    "seq": "2",
                                    "run": run,
                                    "handoff": {
                                        "root": message,
                                        "hop": 1,
                                        "path": [bot, Id::new()],
                                        "command": Id::new(),
                                        "future_handoff_field": true,
                                    },
                                    "automation": {
                                        "id": work,
                                        "name": "Daily check",
                                        "future_automation_field": "vNext",
                                    },
                                    "future_message_field": 7,
                                }],
                                "has_more": false,
                                "future_page_field": "vNext",
                            }),
                            Some("run_show") => serde_json::json!({
                                "id": run,
                                "chat": chat,
                                "bot": bot,
                                "acting": sender,
                                "command": Id::new(),
                                "origin": "user",
                                "quiet": false,
                                "message": message,
                                "delivered": false,
                                "seq": "3",
                                "status": "succeeded",
                                "reply": message,
                                "usage": {
                                    "uncached_input": 10,
                                    "cache_read": 0,
                                    "cache_write": 0,
                                    "output": 5,
                                    "reasoning": 0,
                                    "future_usage_field": 99,
                                },
                                "usage_seq": "3",
                                "error": null,
                                "approval": null,
                                "vault_request": null,
                                "question": null,
                                "cwd": null,
                                "once_grant": null,
                                "steps": [],
                                "actions": [],
                                "plan": [{
                                    "title": "Check logs",
                                    "state": "done",
                                    "future_plan_field": "vNext",
                                }],
                                "future_run_field": "vNext",
                            }),
                            other => panic!("unexpected command {other:?}"),
                        };
                        let reply = serde_json::json!({
                            "type": "confirmed",
                            "id": frame["id"].clone(),
                            "result": result,
                        });
                        socket
                            .send(Message::Text(reply.to_string().into()))
                            .await
                            .unwrap();
                    }
                    _ => {}
                }
            }
        }
    });

    let credential = credential_at(address);
    let sent = neha_app::client::command_message_send(
        &credential,
        neha::surface::CommandCall::MessageSend(neha::surface::MessageSend {
            chat,
            text: "hi".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .expect("message_send decodes additive fields");
    assert_eq!(sent.message, message);
    assert_eq!(sent.sender, sender);
    assert!(sent.targets.is_empty());

    let works: Vec<neha_record::state::AutomationView> = neha_app::client::command_typed(
        &credential,
        neha::surface::CommandCall::AutomationList { bot: Some(bot) },
    )
    .await
    .expect("automation_list decodes additive fields");
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].work, work);

    let history: Vec<neha_record::state::AutomationFireView> = neha_app::client::command_typed(
        &credential,
        neha::surface::CommandCall::AutomationHistory { work, limit: None },
    )
    .await
    .expect("automation_history decodes additive fields on fire view and outcome");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].outcome,
        neha::record::AutomationOutcome::Started { run, check: None }
    );

    let page: neha_space_api::responses::MessagePage = neha_app::client::command_typed(
        &credential,
        neha::surface::CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await
    .expect("chat_read decodes additive fields on page, message, card, handoff, and automation");
    let messages = page.messages;
    assert!(!page.has_more);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, message);
    assert_eq!(messages[0].card.as_ref().unwrap().file, Some(file));
    assert_eq!(messages[0].handoff.as_ref().unwrap().hop, 1);
    assert_eq!(messages[0].automation.as_ref().unwrap().id, work);

    let shown: neha_space_api::responses::RunShowResult =
        neha_app::client::command_typed(&credential, neha::surface::CommandCall::RunShow { run })
            .await
            .expect("run_show decodes additive fields on run, usage, and plan entries");
    assert_eq!(shown.id, run);
    assert_eq!(shown.plan.len(), 1);
    assert_eq!(shown.plan[0].title, "Check logs");

    space.abort();
}

#[tokio::test]
async fn download_file_streams_response_to_disk_and_cleans_up_truncated_streams() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn serve_once(payload: Vec<u8>) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut req = Vec::new();
            let mut buf = [0_u8; 512];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let Ok(read) = socket.read(&mut buf).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..read]);
            }
            let _ = socket.write_all(&payload).await;
            let _ = socket.shutdown().await;
        });
        (addr, task)
    }

    let dir = tempfile::tempdir().unwrap();
    let file_id = Id::new();

    // Full download streams to the destination file using Content-Disposition filename.
    let body = b"hello streamed download";
    let ok_payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename*=UTF-8''sample.txt\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        std::str::from_utf8(body).unwrap()
    )
    .into_bytes();
    let (addr, server) = serve_once(ok_payload).await;
    let credential = credential_at(addr);
    let (name, response) = neha_app::client::download_file(&credential, file_id)
        .await
        .expect("download_file opens stream");
    assert_eq!(name.as_deref(), Some("sample.txt"));
    neha_computer_daemon::daemon::bot::write_response_stream(
        response,
        name.as_deref(),
        None,
        Some(dir.path().to_path_buf()),
    )
    .await
    .expect("write_response_stream writes streamed file");
    server.await.unwrap();
    assert_eq!(std::fs::read(dir.path().join("sample.txt")).unwrap(), body);

    // Truncated download cleans up the partial file on error.
    let truncated_payload = b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename*=UTF-8''cut.bin\r\nContent-Length: 2048\r\nConnection: close\r\n\r\nshort".to_vec();
    let (addr, server) = serve_once(truncated_payload).await;
    let credential = credential_at(addr);
    let (name, response) = neha_app::client::download_file(&credential, file_id)
        .await
        .expect("download_file opens stream");
    let partial = dir.path().join("cut.bin");
    let err = neha_computer_daemon::daemon::bot::write_response_stream(
        response,
        name.as_deref(),
        Some(&partial),
        None,
    )
    .await
    .expect_err("truncated stream must fail");
    server.await.unwrap();
    assert!(err.to_string().contains("cut short"), "{err}");
    assert!(!partial.exists(), "partial file must be removed on error");
}
