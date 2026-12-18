//! Offline CDP tests against a local loopback mock server.

use futures_util::{SinkExt as _, StreamExt as _};
use neha::computer::{BrowserAction, ScreenCommand};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::{BrowserSession, cdp_version, perform};

type Handler = Arc<dyn Fn(&str, &Value) -> Result<Value, (i64, String)> + Send + Sync>;

struct MockCdp {
    port: u16,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    abort: tokio::task::AbortHandle,
}

impl Drop for MockCdp {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl MockCdp {
    /// Returns every recorded CDP method call (and HTTP request path).
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().expect("mock calls lock").clone()
    }

    /// Returns recorded calls after the snapshot taken at `mark`.
    fn calls_since(&self, mark: usize) -> Vec<(String, Value)> {
        self.calls().into_iter().skip(mark).collect()
    }

    fn mark(&self) -> usize {
        self.calls().len()
    }
}

async fn spawn_mock(targets: Value, handler: Handler) -> MockCdp {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback mock listener");
    let port = listener.local_addr().expect("the mock address").port();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_task = Arc::clone(&calls);
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let targets = targets.clone();
            let handler = Arc::clone(&handler);
            let calls = Arc::clone(&calls_for_task);
            tokio::spawn(async move {
                serve_connection(stream, targets, handler, calls).await;
            });
        }
    });
    MockCdp {
        port,
        calls,
        abort: task.abort_handle(),
    }
}

async fn serve_connection(
    stream: tokio::net::TcpStream,
    targets: Value,
    handler: Handler,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
) {
    let mut peek = [0u8; 8192];
    let n = stream.peek(&mut peek).await.unwrap_or(0);
    let head = String::from_utf8_lossy(&peek[..n]).to_ascii_lowercase();
    if head.contains("upgrade: websocket") {
        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (mut sink, mut source) = ws.split();
        while let Some(Ok(message)) = source.next().await {
            let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                continue;
            };
            let Ok(request) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            calls
                .lock()
                .expect("mock calls lock")
                .push((method.clone(), params.clone()));
            let reply = match handler(&method, &params) {
                Ok(result) => json!({"id": id, "result": result}),
                Err((code, message)) => {
                    json!({"id": id, "error": {"code": code, "message": message}})
                }
            };
            if sink
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    reply.to_string().into(),
                ))
                .await
                .is_err()
            {
                break;
            }
        }
        return;
    }
    let mut stream = stream;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                buf.extend_from_slice(&chunk[..read]);
                if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let request_head = String::from_utf8_lossy(&buf);
    let path = request_head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    calls
        .lock()
        .expect("mock calls lock")
        .push((format!("HTTP {path}"), Value::Null));
    let body = match path {
        "/json/list" => targets.to_string(),
        "/json/version" => json!({
            "Browser": "Chromium/123.0.0.0",
            "Protocol-Version": "1.3",
            "webSocketDebuggerUrl": "ws://127.0.0.1/devtools/browser/test"
        })
        .to_string(),
        _ => "{}".to_owned(),
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn one_page() -> Value {
    json!([{
        "id": "page-1",
        "type": "page",
        "title": "Start",
        "url": "about:blank"
    }])
}

fn evaluate_value(value: Value) -> Value {
    json!({"result": {"type": "object", "value": value}})
}

fn snapshot_value(origin: &str, url: &str, secret: bool) -> Value {
    evaluate_value(json!({
        "url": url,
        "title": "Login",
        "origin": origin,
        "elements": [
            {"ref": "@e1", "role": "button", "name": "Sign in", "disabled": false, "hidden": false, "secret": false, "checked": null},
            {"ref": "@e2", "role": "textbox", "name": "Email", "value": "ada@example.com", "placeholder": "you@example.com", "disabled": false, "hidden": false, "secret": false, "checked": null},
            {"ref": "@e3", "role": "textbox", "name": "Password", "disabled": false, "hidden": false, "secret": secret, "checked": null},
            {"ref": "@e4", "role": "button", "name": "Hidden admin", "disabled": false, "hidden": true, "secret": false, "checked": null}
        ],
        "total": 4,
        "hidden": 1,
        "visible": 3,
        "text": "Sign in to continue."
    }))
}

fn full_handler() -> Handler {
    Arc::new(|method, params| match method {
        "Page.getFrameTree" => Ok(json!({"frameTree": {"frame": {"id": "frame-1"}}})),
        "Page.createIsolatedWorld" => Ok(json!({"executionContextId": 7})),
        "Page.navigate" => Ok(json!({"frameId": "frame-1"})),
        "Page.bringToFront" => Ok(json!({})),
        "Runtime.evaluate" => {
            let expression = params
                .get("expression")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if expression.contains("document.readyState") {
                Ok(evaluate_value(json!({
                    "ready": "complete",
                    "url": "https://example.com/final",
                    "title": "Final title"
                })))
            } else if expression.contains("__nehaBrowser = state") {
                Ok(json!({"result": {"type": "boolean", "value": true}}))
            } else if expression.contains(".snapshot(") {
                Ok(snapshot_value(
                    "https://example.com",
                    "https://example.com/login",
                    true,
                ))
            } else if expression.contains("clickPoint") {
                Ok(evaluate_value(json!({"ok": true, "x": 12, "y": 34})))
            } else if expression.contains("fillSecret") {
                Ok(evaluate_value(json!({"ok": true})))
            } else {
                Err((-32601, format!("unexpected expression {expression}")))
            }
        }
        "Input.dispatchMouseEvent" => Ok(json!({})),
        other => Err((-32601, format!("unexpected method {other}"))),
    })
}

#[tokio::test]
async fn navigate_waits_for_load_and_reports_the_final_url_and_title() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(mock.port);
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned(),
        },
    )
    .await
    .expect("navigation succeeds");
    assert!(
        output.contains("URL: https://example.com/final"),
        "{output}"
    );
    assert!(output.contains("Title: Final title"), "{output}");
    assert!(output.contains("Status: loaded"), "{output}");
    assert!(output.contains("browser_snapshot"), "{output}");
    assert!(session.snapshot.is_none(), "a navigation invalidates refs");

    let navigate = mock
        .calls()
        .into_iter()
        .find(|(method, _)| method == "Page.navigate")
        .expect("Page.navigate was sent");
    assert_eq!(navigate.1["url"], "https://example.com");

    // The URL validator refuses non-http(s) schemes before CDP.
    let before = mock.mark();
    let refused = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserNavigate {
            url: "file:///etc/passwd".to_owned(),
        },
    )
    .await
    .expect_err("file URLs are refused");
    assert!(refused.contains("http:// and https://"), "{refused}");
    assert_eq!(mock.mark(), before, "a refused URL reaches no CDP call");
}

#[tokio::test]
async fn snapshot_filters_and_actions_use_refs_from_the_latest_snapshot() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(mock.port);
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a snapshot");
    assert!(
        output.contains("URL: https://example.com/login"),
        "{output}"
    );
    assert!(output.contains("@e1 button \"Sign in\""), "{output}");
    assert!(output.contains("@e2 textbox \"Email\""), "{output}");
    assert!(
        output.contains("@e3 textbox \"Password\" (secret)"),
        "{output}"
    );
    assert!(!output.contains("@e4"), "hidden controls are not shown");

    let mark = mock.mark();
    let clicked = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click {
                target: "@e1".to_owned(),
            },
        },
    )
    .await
    .expect("a click");
    assert_eq!(clicked, "clicked @e1");
    let mouse: Vec<_> = mock
        .calls_since(mark)
        .into_iter()
        .filter(|(method, _)| method == "Input.dispatchMouseEvent")
        .collect();
    assert_eq!(mouse.len(), 3, "move, press, release");
    assert_eq!(mouse[1].1["type"], "mousePressed");
    assert_eq!(mouse[1].1["x"], 12.0);
    assert_eq!(mouse[1].1["y"], 34.0);

    // A ref that was not shown is rejected without reaching the page.
    let mark = mock.mark();
    let stale = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click {
                target: "@e9".to_owned(),
            },
        },
    )
    .await
    .expect_err("a stale ref");
    assert!(stale.contains("STALE_SNAPSHOT"), "{stale}");
    assert!(stale.contains("browser_snapshot"), "{stale}");
    assert!(
        mock.calls_since(mark)
            .iter()
            .all(|(method, _)| method != "Runtime.evaluate"),
        "a stale ref runs no page script"
    );

    // A filtered snapshot keeps only matching visible refs valid.
    let filtered = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserSnapshot {
            query: Some("sign".to_owned()),
        },
    )
    .await
    .expect("a filtered snapshot");
    assert!(
        filtered.contains("Controls matching \"sign\" (1 of 3 visible):"),
        "{filtered}"
    );
    assert!(filtered.contains("@e1 button \"Sign in\""), "{filtered}");
    assert!(!filtered.contains("@e2 textbox"), "{filtered}");
    let stale = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Fill {
                target: "@e2".to_owned(),
                text: "x".to_owned(),
            },
        },
    )
    .await
    .expect_err("a ref hidden by the query filter");
    assert!(stale.contains("STALE_SNAPSHOT"), "{stale}");
}

#[tokio::test]
async fn actions_require_a_snapshot_first() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(mock.port);
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Back,
        },
    )
    .await
    .expect_err("no snapshot yet");
    assert!(
        error.contains("call browser_snapshot before browser_act"),
        "{error}"
    );
}

#[tokio::test]
async fn fill_secret_checks_https_and_never_echoes_the_secret() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(mock.port);
    perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a snapshot");
    let secret = "correct-horse-battery-staple";
    let mark = mock.mark();
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
            },
        },
    )
    .await
    .expect("the secret fill");
    assert_eq!(output, "done");
    assert!(!output.contains(secret) && !output.contains(&secret.len().to_string()));
    let expression = mock
        .calls_since(mark)
        .into_iter()
        .find(|(method, params)| {
            method == "Runtime.evaluate"
                && params["expression"]
                    .as_str()
                    .is_some_and(|text| text.contains("fillSecret"))
        })
        .expect("the fillSecret script ran");
    assert!(
        expression.1["expression"]
            .as_str()
            .unwrap()
            .contains(secret)
    );
    assert_eq!(expression.1["contextId"], 7);

    // A stale ref is refused before the secret reaches the page.
    let mark = mock.mark();
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e9".to_owned(),
                text: secret.to_owned().into(),
            },
        },
    )
    .await
    .expect_err("a stale secret fill target");
    assert!(error.contains("STALE_SNAPSHOT"), "{error}");
    assert!(
        !error.contains(secret),
        "the error must not echo the secret"
    );
    assert!(mock.calls_since(mark).iter().all(|(method, params)| {
        method != "Runtime.evaluate"
            || !params["expression"]
                .as_str()
                .is_some_and(|text| text.contains("fillSecret"))
    }));

    // A non-HTTPS page is refused before the secret reaches CDP.
    let http_mock = spawn_mock(
        one_page(),
        Arc::new(|method, params| match method {
            "Page.getFrameTree" => Ok(json!({"frameTree": {"frame": {"id": "frame-1"}}})),
            "Page.createIsolatedWorld" => Ok(json!({"executionContextId": 9})),
            "Runtime.evaluate" => {
                let expression = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if expression.contains("__nehaBrowser = state") {
                    Ok(json!({"result": {"type": "boolean", "value": true}}))
                } else if expression.contains(".snapshot(") {
                    Ok(snapshot_value(
                        "http://example.com",
                        "http://example.com/login",
                        true,
                    ))
                } else {
                    Ok(evaluate_value(json!({"ok": true})))
                }
            }
            other => Err((-32601, format!("unexpected method {other}"))),
        }),
    )
    .await;
    let mut http_session = BrowserSession::new(http_mock.port);
    perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
        http_mock.port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("an http snapshot is allowed");
    let mark = http_mock.mark();
    let refused = perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
        http_mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
            },
        },
    )
    .await
    .expect_err("plain HTTP is refused");
    assert!(refused.contains("HTTPS"), "{refused}");
    assert!(!refused.contains(secret), "{refused}");
    assert!(
        http_mock.calls_since(mark).iter().all(|(method, params)| {
            method != "Runtime.evaluate"
                || !params["expression"]
                    .as_str()
                    .is_some_and(|text| text.contains("fillSecret"))
        }),
        "the secret never reaches CDP on a plain HTTP page"
    );

    // A page script origin refusal maps to a readable error without the value.
    let origin_mock = spawn_mock(
        one_page(),
        Arc::new(|method, params| match method {
            "Page.getFrameTree" => Ok(json!({"frameTree": {"frame": {"id": "frame-1"}}})),
            "Page.createIsolatedWorld" => Ok(json!({"executionContextId": 11})),
            "Runtime.evaluate" => {
                let expression = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if expression.contains("__nehaBrowser = state") {
                    Ok(json!({"result": {"type": "boolean", "value": true}}))
                } else if expression.contains(".snapshot(") {
                    Ok(snapshot_value(
                        "https://example.com",
                        "https://example.com/login",
                        true,
                    ))
                } else if expression.contains("fillSecret") {
                    Ok(evaluate_value(
                        json!({"ok": false, "code": "ORIGIN_CHANGED"}),
                    ))
                } else {
                    Err((-32601, "unexpected expression".to_owned()))
                }
            }
            other => Err((-32601, format!("unexpected method {other}"))),
        }),
    )
    .await;
    let mut origin_session = BrowserSession::new(origin_mock.port);
    perform(
        &mut origin_session,
        "bot-1",
        None,
        root.path(),
        origin_mock.port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("an https snapshot");
    let error = perform(
        &mut origin_session,
        "bot-1",
        None,
        root.path(),
        origin_mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
            },
        },
    )
    .await
    .expect_err("the script refused the changed origin");
    assert!(error.contains("origin changed"), "{error}");
    assert!(!error.contains(secret), "{error}");
}

#[tokio::test]
async fn switching_tabs_invalidates_the_previous_snapshot() {
    let two_pages = json!([
        {"id": "page-1", "type": "page", "title": "First", "url": "https://example.com/one"},
        {"id": "page-2", "type": "page", "title": "Second", "url": "https://example.com/two"}
    ]);
    let mock = spawn_mock(two_pages, full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(mock.port);
    let snapshot = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a snapshot");
    assert!(snapshot.contains("Tabs: 2"), "{snapshot}");
    let switched = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::SwitchTab { index: 1 },
        },
    )
    .await
    .expect("a tab switch");
    assert!(switched.contains("Switched to tab 1"), "{switched}");
    assert!(switched.contains("Second"), "{switched}");
    assert!(session.snapshot.is_none(), "a tab switch invalidates refs");
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        mock.port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click {
                target: "@e1".to_owned(),
            },
        },
    )
    .await
    .expect_err("the old snapshot is gone");
    assert!(error.contains("call browser_snapshot"), "{error}");
}

#[tokio::test]
async fn unavailable_cdp_suggests_another_strategy() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    // Bind and drop a listener to find a port that refuses connections.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("the address").port();
    drop(listener);
    let mut session = BrowserSession::new(port);
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned(),
        },
    )
    .await
    .expect_err("no CDP listener");
    assert!(error.contains("browser tools are unavailable"), "{error}");
    assert!(error.contains("another available tool"), "{error}");
    assert!(
        !error.contains("screenshot or screen_act"),
        "the fallback does not assume tools a non-vision Model lacks: {error}"
    );
}

#[tokio::test]
async fn cdp_version_reads_the_loopback_version_endpoint() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let version = cdp_version(mock.port).await.expect("the version endpoint");
    assert_eq!(version["Browser"], "Chromium/123.0.0.0");
}

#[tokio::test]
async fn a_huge_discovery_answer_is_refused_before_its_body_is_read() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("the address").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("a request");
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request).await;
        let _ = stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 600000\r\nContent-Type: application/json\r\n\r\n",
            )
            .await;
        let _ = stream.flush().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    });
    let http = super::cdp::CdpHttp::new(port).expect("an HTTP client");
    let error = http
        .version()
        .await
        .expect_err("an oversized version answer");
    assert!(error.contains("too large"), "{error}");
    server.abort();
}

/// A real Chromium run is optional: the default gate never depends on a
/// browser, while a developer with the Worker image can point this test at a
/// live CDP endpoint to exercise the page scripts.
#[tokio::test]
#[ignore = "needs a live Chromium CDP endpoint (NEHA_CDP_LIVE_PORT and NEHA_CDP_LIVE_URL)"]
async fn live_chromium_navigate_snapshot_fill_and_click() {
    let Some(port) = std::env::var("NEHA_CDP_LIVE_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
    else {
        return;
    };
    let url = std::env::var("NEHA_CDP_LIVE_URL").expect("NEHA_CDP_LIVE_URL");
    let version = cdp_version(port).await.expect("a live CDP version");
    let browser = version["Browser"].as_str().unwrap_or_default();
    assert!(
        browser.contains("Chrome") || browser.contains("Chromium"),
        "{browser}"
    );
    let root = tempfile::tempdir().expect("a temporary workspace");
    let bot = root.path().join("bot-1");
    std::fs::create_dir_all(&bot).expect("the Bot folder");
    std::fs::write(bot.join("upload.txt"), b"hello").expect("an upload file");
    let mut session = BrowserSession::new(port);

    let navigated = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserNavigate { url },
    )
    .await
    .expect("the live page opens");
    assert!(navigated.contains("Neha Live Browser Test"), "{navigated}");
    assert!(navigated.contains("Status: loaded"), "{navigated}");

    let snapshot = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("the live page snapshots");
    assert!(snapshot.contains("Sign in"), "{snapshot}");
    assert!(snapshot.contains("Password"), "{snapshot}");
    assert!(
        !snapshot.contains("Hidden button"),
        "aria-hidden controls stay out of a plain snapshot: {snapshot}"
    );
    assert!(snapshot.contains("(secret)"), "{snapshot}");
    assert!(
        snapshot.contains("options=[us=United States, ca=Canada]"),
        "{snapshot}"
    );

    // A query narrows the snapshot to matching controls and refs.
    let filtered = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot {
            query: Some("country".to_owned()),
        },
    )
    .await
    .expect("a filtered snapshot");
    assert!(filtered.contains("Controls matching"), "{filtered}");
    assert!(filtered.contains("combobox \"Country\""), "{filtered}");
    assert!(!filtered.contains("textbox \"Email\""), "{filtered}");

    let fresh = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a fresh snapshot");
    assert!(fresh.contains("textbox \"Email\""), "{fresh}");
    let reference = |needle: &str| {
        fresh
            .lines()
            .find(|line| line.contains(needle))
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or_else(|| panic!("no control matching {needle:?}: {fresh}"))
            .to_owned()
    };
    let email = reference("textbox \"Email\"");
    let password = reference("textbox \"Password\"");
    let country = reference("combobox \"Country\"");
    let sign_in = reference("button \"Sign in\"");

    perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Fill {
                target: email,
                text: "ada@example.com".to_owned(),
            },
        },
    )
    .await
    .expect("fill writes the value");
    perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Select {
                target: country,
                value: "ca".to_owned(),
            },
        },
    )
    .await
    .expect("select chooses an option");
    let refusal = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: password,
                text: "live-secret-value".into(),
            },
        },
    )
    .await
    .expect_err("plain HTTP refuses a Vault fill");
    assert!(refusal.contains("HTTPS"), "{refusal}");
    assert!(!refusal.contains("live-secret-value"), "{refusal}");
    let after = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a snapshot after actions");
    assert!(after.contains("value=\"ada@example.com\""), "{after}");
    assert!(after.contains("value=\"ca: Canada\""), "{after}");

    // The newer snapshot replaced the previous refs; the old button ref is
    // refused as stale instead of clicking by a guessed selector.
    let stale = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click {
                target: sign_in.clone(),
            },
        },
    )
    .await
    .expect_err("a ref from an older snapshot");
    assert!(stale.contains("STALE_SNAPSHOT"), "{stale}");
    let reference_after = |needle: &str| {
        after
            .lines()
            .find(|line| line.contains(needle))
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or_else(|| panic!("no control matching {needle:?}: {after}"))
            .to_owned()
    };
    let sign_in = reference_after("button \"Sign in\"");
    let next = reference_after("link \"Next page\"");
    let clicked = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click { target: sign_in },
        },
    )
    .await
    .expect("the click runs");
    assert!(clicked.contains("clicked"), "{clicked}");
    // The page did not navigate, so the button click keeps the refs alive;
    // clicking a link that wraps across lines still hits a point on the link
    // and the next snapshot follows the new document.
    let next_click = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::Click { target: next },
        },
    )
    .await
    .expect("the link click runs");
    assert!(next_click.contains("clicked"), "{next_click}");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let next_page = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("the next page snapshots");
    assert!(next_page.contains("Next Page"), "{next_page}");
    assert!(next_page.contains("Back link"), "{next_page}");
}

/// Exercises the real `fillSecret` page script on an HTTPS origin. Run with
/// `NEHA_CDP_LIVE_PORT`, `NEHA_CDP_LIVE_HTTPS_URL`, and a Chromium launched
/// with a trusted or ignored local certificate.
#[tokio::test]
#[ignore = "needs a live Chromium CDP endpoint and an HTTPS page (NEHA_CDP_LIVE_HTTPS_URL)"]
async fn live_chromium_https_fill_secret_runs_the_page_script() {
    let Some(port) = std::env::var("NEHA_CDP_LIVE_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
    else {
        return;
    };
    let url = std::env::var("NEHA_CDP_LIVE_HTTPS_URL").expect("NEHA_CDP_LIVE_HTTPS_URL");
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = BrowserSession::new(port);
    let navigated = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserNavigate { url },
    )
    .await
    .expect("the HTTPS page opens");
    assert!(navigated.contains("https://"), "{navigated}");
    let snapshot = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("the HTTPS page snapshots");
    assert!(
        snapshot.contains("textbox \"Password\" (secret)"),
        "{snapshot}"
    );
    let password = snapshot
        .lines()
        .find(|line| line.contains("textbox \"Password\""))
        .and_then(|line| line.split_whitespace().next())
        .expect("a Password ref")
        .to_owned();
    let secret = "https-live-secret-value";
    let filled = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        port,
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: password,
                text: secret.into(),
            },
        },
    )
    .await
    .expect("the HTTPS secret fill runs");
    assert_eq!(filled, "done");
    assert!(!filled.contains(secret));
    // Read the field in the page's main world only to prove the fill script
    // really wrote it; the tool result above never carries the value.
    let client = session.client.as_mut().expect("the page connection");
    let observed = client
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "document.getElementById('password') ? document.getElementById('password').value : null",
                "returnByValue": true
            }),
            Duration::from_secs(5),
        )
        .await
        .expect("the test reads the field");
    assert_eq!(observed["result"]["value"], secret);
}
