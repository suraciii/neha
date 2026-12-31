//! Offline CDP tests over an anonymous pipe mock.

use neha::computer::{BrowserAction, ScreenCommand};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::cdp::{BrowserPipes, CdpError};
use super::{BrowserSession, perform};

type Handler = Arc<dyn Fn(&str, &Value) -> Result<Value, (i64, String)> + Send + Sync>;
type SessionLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

struct MockCdp {
    pipes: Mutex<Option<BrowserPipes>>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    sessions: SessionLog,
    abort: tokio::task::AbortHandle,
}

impl Drop for MockCdp {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl MockCdp {
    /// Returns a session attached to this mock's pipe.
    fn session(&self) -> BrowserSession {
        let mut session = BrowserSession::new();
        session
            .attach(
                self.pipes
                    .lock()
                    .expect("mock pipes lock")
                    .take()
                    .expect("one mock pipe"),
            )
            .expect("the mock pipe attaches");
        session
    }

    /// Returns every recorded CDP method call.
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().expect("mock calls lock").clone()
    }

    /// Returns recorded calls after the snapshot taken at `mark`.
    fn calls_since(&self, mark: usize) -> Vec<(String, Value)> {
        self.calls().into_iter().skip(mark).collect()
    }

    /// Returns each recorded call's method and flattened session id.
    fn sessions(&self) -> Vec<(String, Option<String>)> {
        self.sessions.lock().expect("mock sessions lock").clone()
    }

    fn mark(&self) -> usize {
        self.calls().len()
    }
}

fn target_infos(targets: Value) -> Value {
    Value::Array(
        targets
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut target| {
                if let Some(object) = target.as_object_mut()
                    && let Some(id) = object.remove("id")
                {
                    object.insert("targetId".to_owned(), id);
                }
                target
            })
            .collect(),
    )
}

async fn spawn_mock(targets: Value, handler: Handler) -> MockCdp {
    spawn_mock_after(targets, 0, handler).await
}

async fn spawn_mock_after(targets: Value, empty_targets_first: usize, handler: Handler) -> MockCdp {
    let (parent_commands, server_commands) =
        std::os::unix::net::UnixStream::pair().expect("mock command pipe");
    let (parent_responses, server_responses) =
        std::os::unix::net::UnixStream::pair().expect("mock response pipe");
    server_commands
        .set_nonblocking(true)
        .expect("non-blocking mock pipe");
    server_responses
        .set_nonblocking(true)
        .expect("non-blocking mock pipe");
    let server_commands =
        tokio::net::UnixStream::from_std(server_commands).expect("mock pipe joins the runtime");
    let server_responses =
        tokio::net::UnixStream::from_std(server_responses).expect("mock pipe joins the runtime");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let targets = target_infos(targets);
    let task = tokio::spawn(serve_pipe(
        server_commands,
        server_responses,
        targets,
        empty_targets_first,
        handler,
        Arc::clone(&calls),
        Arc::clone(&sessions),
    ));
    MockCdp {
        pipes: Mutex::new(Some(BrowserPipes::from_std(
            parent_commands,
            parent_responses,
        ))),
        calls,
        sessions,
        abort: task.abort_handle(),
    }
}

async fn serve_pipe(
    mut commands: tokio::net::UnixStream,
    mut responses: tokio::net::UnixStream,
    targets: Value,
    empty_targets_first: usize,
    handler: Handler,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    sessions: SessionLog,
) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut navigated = false;
    let mut current_url = String::new();
    let mut target_attempts = 0;
    loop {
        while let Some(position) = buffer.iter().position(|byte| *byte == 0) {
            let frame: Vec<u8> = buffer.drain(..=position).collect();
            let Ok(request) =
                serde_json::from_str::<Value>(&String::from_utf8_lossy(&frame[..position]))
            else {
                continue;
            };
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            let session = request
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            calls
                .lock()
                .expect("mock calls lock")
                .push((method.clone(), params.clone()));
            sessions
                .lock()
                .expect("mock sessions lock")
                .push((method.clone(), session));
            let reply = if method == "Target.getTargets" {
                if target_attempts < empty_targets_first {
                    target_attempts += 1;
                    Some(json!({"id": id, "result": {"targetInfos": []}}))
                } else {
                    Some(json!({"id": id, "result": {"targetInfos": targets}}))
                }
            } else if method == "Target.attachToTarget" {
                Some(json!({"id": id, "result": {"sessionId": "session-1"}}))
            } else if method == "Target.detachFromTarget" {
                Some(json!({"id": id, "result": {}}))
            } else if method == "Page.getFrameTree" {
                let url = if navigated {
                    current_url.as_str()
                } else {
                    "about:blank"
                };
                let loader = if navigated { "loader-2" } else { "loader-1" };
                Some(json!({
                    "id": id,
                    "result": {"frameTree": {"frame": {"id": "frame-1", "loaderId": loader, "url": url}}}
                }))
            } else {
                if method == "Page.navigate" {
                    navigated = true;
                    current_url = params
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                } else if method == "Page.navigateToHistoryEntry" {
                    navigated = true;
                    current_url = "https://example.com/previous".to_owned();
                }
                match handler(&method, &params) {
                    Ok(result) => Some(json!({"id": id, "result": result})),
                    // A test handler uses code 0 to simulate a response that
                    // never arrives, so a timeout can be exercised.
                    Err((0, _)) => None,
                    Err((code, message)) => {
                        Some(json!({"id": id, "error": {"code": code, "message": message}}))
                    }
                }
            };
            let Some(reply) = reply else {
                continue;
            };
            let mut encoded = reply.to_string();
            encoded.push('\0');
            if responses.write_all(encoded.as_bytes()).await.is_err() {
                return;
            }
        }
        match commands.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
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
    let mut session = mock.session();
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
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
async fn target_discovery_retries_until_a_cold_browser_exposes_its_page() {
    let mock = spawn_mock_after(one_page(), 2, full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = mock.session();
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned(),
        },
    )
    .await
    .expect("navigation waits for the page target");
    assert!(output.contains("Status: loaded"), "{output}");
    let listings = mock
        .calls()
        .into_iter()
        .filter(|(method, _)| method == "Target.getTargets")
        .count();
    assert_eq!(
        listings, 3,
        "two empty target discoveries are retried with backoff before the page appears"
    );
}

#[tokio::test]
async fn a_timed_out_command_keeps_the_devtools_pipe_usable() {
    let ignored = Arc::new(AtomicBool::new(false));
    let skip = Arc::clone(&ignored);
    let base = full_handler();
    let handler: Handler = Arc::new(move |method, params| {
        let expression = params
            .get("expression")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if method == "Runtime.evaluate"
            && expression.contains("timeout-probe")
            && !skip.swap(true, Ordering::SeqCst)
        {
            // Code 0 tells the mock server to send no response at all.
            return Err((0, String::new()));
        }
        base(method, params)
    });
    let mock = spawn_mock(one_page(), handler).await;
    let mut session = mock.session();
    session
        .ensure_target()
        .await
        .expect("the page target attaches");
    let timed_out = session
        .command_raw_timeout(
            "Runtime.evaluate",
            json!({"expression": "timeout-probe"}),
            Duration::from_millis(50),
        )
        .await;
    assert!(
        matches!(timed_out, Err(CdpError::Timeout)),
        "the ignored command times out"
    );
    assert!(
        session.client.is_some(),
        "a timeout returns the pipe to the session"
    );
    assert!(
        !session.needs_restart(),
        "a timeout does not poison the pipe for a browser restart"
    );
    let next = session
        .command_raw(
            "Runtime.evaluate",
            json!({"expression": "document.readyState"}),
        )
        .await
        .expect("the same pipe still answers");
    assert_eq!(next["result"]["value"]["ready"], "complete");
}

#[tokio::test]
async fn snapshot_filters_and_actions_use_refs_from_the_latest_snapshot() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = mock.session();
    let output = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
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
    let mut session = mock.session();
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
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
    let mut session = mock.session();
    perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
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
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: false,
                expected_origin: None,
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
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e9".to_owned(),
                text: secret.to_owned().into(),
                allow_http: false,
                expected_origin: None,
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
    let mut http_session = http_mock.session();
    perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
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
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: false,
                expected_origin: None,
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
    let mut origin_session = origin_mock.session();
    perform(
        &mut origin_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("an https snapshot");
    let error = perform(
        &mut origin_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: false,
                expected_origin: None,
            },
        },
    )
    .await
    .expect_err("the script refused the changed origin");
    assert!(error.contains("origin changed"), "{error}");
    assert!(!error.contains(secret), "{error}");
}

#[tokio::test]
async fn approved_http_fill_checks_origin_and_refuses_non_web_pages() {
    let secret = "correct-horse-battery-staple";
    let root = tempfile::tempdir().expect("a temporary workspace");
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
                        "http://127.0.0.1:8080",
                        "http://127.0.0.1:8080/login",
                        true,
                    ))
                } else if expression.contains("fillSecret") {
                    Ok(evaluate_value(json!({"ok": true})))
                } else {
                    Err((-32601, "unexpected expression".to_owned()))
                }
            }
            other => Err((-32601, format!("unexpected method {other}"))),
        }),
    )
    .await;
    let mut http_session = http_mock.session();
    perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("an http snapshot");
    let mark = http_mock.mark();
    let output = perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: true,
                expected_origin: Some("http://127.0.0.1:8080".to_owned()),
            },
        },
    )
    .await
    .expect("the approved http fill");
    assert_eq!(output, "done");
    assert!(!output.contains(secret) && !output.contains(&secret.len().to_string()));
    let expression = http_mock
        .calls_since(mark)
        .into_iter()
        .find(|(method, params)| {
            method == "Runtime.evaluate"
                && params["expression"]
                    .as_str()
                    .is_some_and(|text| text.contains("fillSecret"))
        })
        .expect("the fillSecret script ran");
    let expression = expression.1["expression"].as_str().unwrap();
    assert!(expression.contains(secret), "{expression}");
    assert!(expression.contains(", true)"), "{expression}");

    // An HTTP allowance without a valid pinned `http://` origin is refused
    // before CDP: the daemon never trusts the Space to pair the fields, and a
    // bare `http://` origin is not a valid pin.
    for expected in [
        None,
        Some("http://".to_owned()),
        Some("https://127.0.0.1:8080".to_owned()),
    ] {
        let mark = http_mock.mark();
        let refused = perform(
            &mut http_session,
            "bot-1",
            None,
            root.path(),
            &ScreenCommand::BrowserAct {
                action: BrowserAction::FillSecret {
                    target: "@e3".to_owned(),
                    text: secret.to_owned().into(),
                    allow_http: true,
                    expected_origin: expected,
                },
            },
        )
        .await
        .expect_err("an unpinned HTTP fill is refused");
        assert!(refused.contains("HTTPS"), "{refused}");
        assert!(!refused.contains(secret), "{refused}");
        assert!(
            http_mock.calls_since(mark).iter().all(|(method, params)| {
                method != "Runtime.evaluate"
                    || !params["expression"]
                        .as_str()
                        .is_some_and(|text| text.contains("fillSecret"))
            }),
            "an unpinned HTTP fill never reaches the page script"
        );
    }

    // A pinned origin that no longer matches the snapshot is refused before CDP.
    let mark = http_mock.mark();
    let refused = perform(
        &mut http_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: true,
                expected_origin: Some("http://other.example".to_owned()),
            },
        },
    )
    .await
    .expect_err("the origin changed");
    assert!(refused.contains("origin changed"), "{refused}");
    assert!(!refused.contains(secret), "{refused}");
    assert!(
        http_mock.calls_since(mark).iter().all(|(method, params)| {
            method != "Runtime.evaluate"
                || !params["expression"]
                    .as_str()
                    .is_some_and(|text| text.contains("fillSecret"))
        }),
        "a mismatched pinned origin never reaches the page script"
    );

    // The page script itself refuses a navigation to another http origin.
    let drift_mock = spawn_mock(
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
                        "http://127.0.0.1:8080",
                        "http://127.0.0.1:8080/login",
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
    let mut drift_session = drift_mock.session();
    perform(
        &mut drift_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("an http snapshot");
    let error = perform(
        &mut drift_session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserAct {
            action: BrowserAction::FillSecret {
                target: "@e3".to_owned(),
                text: secret.to_owned().into(),
                allow_http: true,
                expected_origin: Some("http://127.0.0.1:8080".to_owned()),
            },
        },
    )
    .await
    .expect_err("the script refused the changed origin");
    assert!(error.contains("origin changed"), "{error}");
    assert!(!error.contains(secret), "{error}");

    // A non-web page is refused before the secret reaches CDP, even with an
    // HTTP allowance.
    for (origin, url) in [
        ("null", "about:blank"),
        ("null", "file:///tmp/secret.html"),
        ("null", "data:text/html,hi"),
        ("null", "blob:http://127.0.0.1:8080/id"),
        ("null", "javascript:alert(1)"),
    ] {
        let mock = spawn_mock(
            one_page(),
            Arc::new(move |method, params| match method {
                "Page.getFrameTree" => Ok(json!({"frameTree": {"frame": {"id": "frame-1"}}})),
                "Page.createIsolatedWorld" => Ok(json!({"executionContextId": 13})),
                "Runtime.evaluate" => {
                    let expression = params
                        .get("expression")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if expression.contains("__nehaBrowser = state") {
                        Ok(json!({"result": {"type": "boolean", "value": true}}))
                    } else if expression.contains(".snapshot(") {
                        Ok(snapshot_value(origin, url, true))
                    } else {
                        Ok(evaluate_value(json!({"ok": true})))
                    }
                }
                other => Err((-32601, format!("unexpected method {other}"))),
            }),
        )
        .await;
        let mut session = mock.session();
        perform(
            &mut session,
            "bot-1",
            None,
            root.path(),
            &ScreenCommand::BrowserSnapshot { query: None },
        )
        .await
        .expect("the snapshot is allowed");
        let mark = mock.mark();
        let refused = perform(
            &mut session,
            "bot-1",
            None,
            root.path(),
            &ScreenCommand::BrowserAct {
                action: BrowserAction::FillSecret {
                    target: "@e3".to_owned(),
                    text: secret.to_owned().into(),
                    allow_http: true,
                    expected_origin: Some("http://127.0.0.1:8080".to_owned()),
                },
            },
        )
        .await
        .expect_err("a non-web page is refused");
        assert!(refused.contains("HTTPS"), "{url}: {refused}");
        assert!(!refused.contains(secret), "{url}: {refused}");
        assert!(
            mock.calls_since(mark).iter().all(|(method, params)| {
                method != "Runtime.evaluate"
                    || !params["expression"]
                        .as_str()
                        .is_some_and(|text| text.contains("fillSecret"))
            }),
            "{url}: the secret never reaches CDP on a non-web page"
        );
    }
}

#[tokio::test]
async fn switching_tabs_invalidates_the_previous_snapshot() {
    let two_pages = json!([
        {"id": "page-1", "type": "page", "title": "First", "url": "https://example.com/one"},
        {"id": "page-2", "type": "page", "title": "Second", "url": "https://example.com/two"}
    ]);
    let mock = spawn_mock(two_pages, full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = mock.session();
    let snapshot = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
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
    // A session without its inherited pipe has no CDP endpoint at all.
    let mut session = BrowserSession::new();
    let error = perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned(),
        },
    )
    .await
    .expect_err("no CDP pipe");
    assert!(error.contains("browser tools are unavailable"), "{error}");
    assert!(error.contains("another available tool"), "{error}");
    assert!(
        !error.contains("screenshot or screen_act"),
        "the fallback does not assume tools a non-vision Model lacks: {error}"
    );
}

#[tokio::test]
async fn browser_commands_use_no_session_and_page_commands_use_the_attached_session() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = mock.session();
    perform(
        &mut session,
        "bot-1",
        None,
        root.path(),
        &ScreenCommand::BrowserSnapshot { query: None },
    )
    .await
    .expect("a snapshot");
    let sessions = mock.sessions();
    let session_for = |method: &str| {
        sessions
            .iter()
            .find(|(name, _)| name == method)
            .unwrap_or_else(|| panic!("{method} was sent"))
            .1
            .clone()
    };
    assert_eq!(
        session_for("Target.getTargets"),
        None,
        "browser-level target discovery carries no page session"
    );
    assert_eq!(
        session_for("Target.attachToTarget"),
        None,
        "attach is a browser-level command"
    );
    assert_eq!(
        session_for("Page.getFrameTree"),
        Some("session-1".to_owned()),
        "page commands route through the flattened session id"
    );
    assert_eq!(
        session_for("Runtime.evaluate"),
        Some("session-1".to_owned()),
        "page scripts use the flattened session id"
    );
}

#[tokio::test]
async fn a_second_page_command_reuses_the_attached_session_without_reattaching() {
    let mock = spawn_mock(one_page(), full_handler()).await;
    let root = tempfile::tempdir().expect("a temporary workspace");
    let mut session = mock.session();
    for _ in 0..2 {
        perform(
            &mut session,
            "bot-1",
            None,
            root.path(),
            &ScreenCommand::BrowserSnapshot { query: None },
        )
        .await
        .expect("a snapshot");
    }
    let attaches = mock
        .calls()
        .into_iter()
        .filter(|(method, _)| method == "Target.attachToTarget")
        .count();
    assert_eq!(attaches, 1, "one attachment serves repeated page commands");
}

#[tokio::test]
async fn a_cancelled_rpc_drops_the_pipe_so_the_daemon_can_restart_the_browser() {
    let root = tempfile::tempdir().expect("a temporary workspace");
    // A peer that reads but never answers: the RPC is cancelled while the
    // pipe is taken, so the session must know the browser needs a restart.
    let (parent_commands, _server_commands) =
        std::os::unix::net::UnixStream::pair().expect("hanging command pipe");
    let (parent_responses, _server_responses) =
        std::os::unix::net::UnixStream::pair().expect("hanging response pipe");
    let mut session = BrowserSession::new();
    session
        .attach(BrowserPipes::from_std(parent_commands, parent_responses))
        .expect("the hanging pipe attaches");
    let result = tokio::time::timeout(
        Duration::from_millis(20),
        perform(
            &mut session,
            "bot-1",
            None,
            root.path(),
            &ScreenCommand::BrowserSnapshot { query: None },
        ),
    )
    .await;
    assert!(result.is_err(), "the RPC is still waiting for its answer");
    assert!(
        session.needs_restart(),
        "a cancelled RPC drops the pipe so the daemon restarts the browser"
    );
}

#[tokio::test]
async fn a_write_timeout_poisons_the_pipe_so_the_browser_restarts() {
    // A peer that never reads: the command exceeds the pipe buffer and the
    // write future cannot finish before the deadline.
    let (parent_commands, _server_commands) =
        std::os::unix::net::UnixStream::pair().expect("blocked command pipe");
    let (parent_responses, _server_responses) =
        std::os::unix::net::UnixStream::pair().expect("blocked response pipe");
    let mut session = BrowserSession::new();
    session
        .attach(BrowserPipes::from_std(parent_commands, parent_responses))
        .expect("the blocked pipe attaches");
    let timed_out = session
        .command_raw_timeout(
            "Runtime.evaluate",
            // Larger than the socketpair buffer (~200 KiB), so the write
            // blocks partway instead of fitting and timing out on the read.
            json!({"expression": "x".repeat(1_500_000)}),
            Duration::from_millis(50),
        )
        .await;
    assert!(
        matches!(timed_out, Err(CdpError::SendTimeout)),
        "a blocked write is not a response timeout: {timed_out:?}"
    );
    assert!(
        session.client.is_none(),
        "a possibly partial write poisons the pipe"
    );
    assert!(
        session.needs_restart(),
        "the daemon restarts the browser after an incomplete send"
    );
}

#[tokio::test(start_paused = true)]
async fn a_transient_isolated_world_timeout_keeps_polling_until_the_page_loads() {
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&attempts);
    let mock = spawn_mock(
        one_page(),
        Arc::new(move |method, params| match method {
            "Page.createIsolatedWorld" => {
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    // No answer within the poll budget: a timeout while the
                    // page is still changing frame.
                    Err((0, "no reply".to_owned()))
                } else {
                    Ok(json!({"executionContextId": 7}))
                }
            }
            "Runtime.evaluate" => {
                let expression = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if expression.contains("document.readyState") {
                    Ok(json!({"result": {"value": {
                        "ready": "complete",
                        "url": "https://example.com/after-timeout",
                        "title": "Loaded"
                    }}}))
                } else {
                    Ok(json!({"result": {"value": true}}))
                }
            }
            _ => Ok(json!({})),
        }),
    )
    .await;
    let mut session = mock.session();
    let (url, title, loaded) = session
        .wait_for_load(None)
        .await
        .expect("a transient timeout is not browser unavailability");
    assert!(
        loaded,
        "the wait kept polling until the document was complete"
    );
    assert_eq!(url, "https://example.com/after-timeout");
    assert_eq!(title, "Loaded");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "the timed-out world creation was retried"
    );
}
