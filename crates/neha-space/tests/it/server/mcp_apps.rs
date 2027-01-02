//! MCP App cards, media handling, and redaction through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_card_sandbox_proxy_serves_the_fixed_relay_page() {
    let (_dir, running, _invite) = running().await;

    // The route needs no session: a Card's sandbox is loaded as a frame's
    // document by a page of this Space, and it carries nothing secret.
    let response = crate::server::http_client()
        .clone()
        .get(format!("{}/api/mcp/card/sandbox", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    // The inherited categories stay as they are, and the route appends the
    // one frame-src the Card decides: with no policy in the query, the app
    // frame may not navigate anywhere at all.
    let expected = format!("{}; frame-src 'none'", test_support::CARD_SANDBOX_CSP);
    assert_eq!(
        response
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        expected
    );

    // The document is fixed: it reports itself, relays both directions,
    // and names the one message that stops the relay. The relay is one
    // transferred `MessageChannel`: the app's half is handed to the page
    // during the mounted document's bootstrap, and no secret is ever
    // written into the app's document.
    let page = response.text().await.unwrap();
    assert_eq!(
        page,
        test_support::CARD_SANDBOX_PAGE,
        "the proxy page is fixed"
    );
    for kind in [
        "sandbox-ready",
        "sandbox-message",
        "sandbox-post",
        "sandbox-navigation",
        "__nehaPort",
        "MessageChannel",
        "[hostPort]",
    ] {
        assert!(page.contains(kind), "{kind} missing from the proxy page");
    }
    // A received host message must name the app's visible parent as its
    // source, and that parent must be a real `EventTarget`: a plain object
    // there made Chromium throw before dispatch, so the app never got the
    // host's answer. The markers are the regression guard a route test can
    // keep without a browser.
    for marker in [
        "extends EventTarget",
        "new Bridge()",
        r#"Object.defineProperty(window, "parent""#,
        r#"Object.defineProperty(message, "source""#,
        "window.parent",
    ] {
        assert!(
            page.contains(marker),
            "{marker} missing from the proxy page"
        );
    }
    // The sandbox document fills the frame the host allocates: no default
    // body margin or auto height, no scrolling, and the app's frame laid
    // over the whole viewport.
    for marker in [
        "margin:0",
        "height:100%",
        "overflow:hidden",
        "position:absolute",
        "inset:0",
    ] {
        assert!(
            page.contains(marker),
            "{marker} missing from the proxy page"
        );
    }
    assert!(
        !page.contains("token"),
        "the relay carries no secret: {page}"
    );
    assert!(
        page.contains(r#"sandbox="allow-scripts""#),
        "the app frame is the sandboxed one: {page}"
    );
    assert!(
        page.contains(r#"Content-Security-Policy"#),
        "the app's policy meta is built by the page: {page}"
    );
    // The clipboard grant is the host's decision, carried by the mount
    // message, and it is set before the app's document is assigned so the
    // frame never loads without the grant the Card declared.
    assert!(
        page.contains("data.clipboardWrite === true"),
        "the mount reads the host's clipboard decision: {page}"
    );
    let grant = page
        .find(r#"frame.setAttribute("allow", "clipboard-write")"#)
        .expect("the mount grants the clipboard to the frame");
    let document = page
        .find("frame.srcdoc =")
        .expect("the mount assigns the app's document");
    assert!(
        grant < document,
        "the clipboard grant precedes the app's document"
    );
    // The app's own document may hold the keyboard. The relay reports Escape
    // to the host so a fullscreen Card can still return, without cancelling
    // the app's own handling of the key.
    assert!(
        page.contains("__nehaEscape"),
        "the app relay reports Escape: {page}"
    );
    assert!(
        page.contains(r#"post({ neha: "sandbox-escape" })"#),
        "the proxy forwards the app's Escape: {page}"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_sandbox_proxy_carries_the_cards_frame_sources() {
    let (_dir, running, _invite) = running().await;

    // The embedding page names the Card's effective policy, percent-
    // encoded, and the proxy rebuilds only its frame-src: every other
    // directive stays inherited, never copied from the query.
    let response = crate::server::http_client()
        .clone()
        .get(format!("{}/api/mcp/card/sandbox", running.url()))
        .query(&[(
            "csp",
            "default-src 'none'; frame-src https://frames.example",
        )])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let expected = format!(
        "{}; frame-src https://frames.example",
        test_support::CARD_SANDBOX_CSP
    );
    assert_eq!(
        response
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        expected
    );
    // The policy is a header, never markup: the fixed page is unchanged,
    // so where the app may navigate cannot be rewritten by app bytes.
    assert_eq!(
        response.text().await.unwrap(),
        test_support::CARD_SANDBOX_PAGE
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_sandbox_proxy_falls_back_to_no_frame_source() {
    let (_dir, running, _invite) = running().await;
    let client = crate::server::http_client().clone();
    let none = format!("{}; frame-src 'none'", test_support::CARD_SANDBOX_CSP);
    let many_sources = {
        let sources: Vec<String> = (0..=test_support::MAX_FRAME_SOURCES)
            .map(|index| format!("https://frames{index}.example"))
            .collect();
        format!(
            "default-src 'none'; frame-src {}; object-src 'none'",
            sources.join(" ")
        )
    };
    let oversized = format!(
        "frame-src https://frames.example {}",
        "a".repeat(neha::record::MAX_CARD_CSP_BYTES)
    );
    for policy in [
        "frame-src 'none'".to_owned(),
        "frame-src https://a;b".to_owned(),
        "frame-src javascript:alert(1)".to_owned(),
        "frame-src *".to_owned(),
        "frame-src 127.0.0.2".to_owned(),
        "frame-src http://example.com".to_owned(),
        "frame-src https://frames.example/path".to_owned(),
        "frame-src https://user@frames.example".to_owned(),
        "default-src 'none'; object-src 'none'".to_owned(),
        many_sources,
        oversized,
    ] {
        let response = client
            .get(format!("{}/api/mcp/card/sandbox", running.url()))
            .query(&[("csp", policy.as_str())])
            .send()
            .await
            .unwrap();
        // A policy this Space cannot vouch for narrows the app to no
        // navigation, and the fixed page still serves: the mount never
        // depends on the query.
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{policy}");
        assert_eq!(
            response
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            none,
            "{policy}"
        );
        assert_eq!(
            response.text().await.unwrap(),
            test_support::CARD_SANDBOX_PAGE,
            "{policy}"
        );
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_app_tool_records_its_card_and_html() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // The acting User's Vault holds a value that is not the MCP transport
    // credential. The server returns it in the app's HTML, its raw result, and
    // the Card's arguments, so the recorded Card, its Message, and the stored
    // HTML must all be scrubbed: a successful Card that stopped being scrubbed
    // would fail here.
    let vault = "vault-card-html-sentinel-84";
    save_secret(
        &mut socket,
        "card-html-sentinel",
        "Card HTML sentinel",
        "A sentinel the app shows",
        vault,
    )
    .await;
    let encoded = encoded_forms(vault);
    let html = format!(
        "<!doctype html><html><body><script>const token = 'token-1'; const key = '{vault}';</script>the app</body></html>"
    );
    let (chat, run, events, log, recorded, server_task, provider_task) =
        mcp_app_run_with_arguments(
            &running,
            &mut socket,
            json!({"ui": {"resourceUri": "ui://docs/search"}}),
            json!({
                "contents": [{
                    "uri": "ui://docs/search",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": html,
                    "_meta": {"ui": {"permissions": {"clipboardWrite": {}}}},
                }],
            }),
            json!({
                "content": [{"type": "text", "text": format!("the answer is token-1 and {vault}")}],
                "structuredContent": {"plain": vault, "encoded": encoded[0], "kept": "kept"},
            }),
            "token-1",
            json!({
                "query": format!("find {vault}"),
                "encoded": encoded[0],
                "kept": "kept",
            }),
        )
        .await;

    // Exactly one File holds the HTML, and exactly one Bot Message carries
    // the Card that shows it in the Chat.
    let files: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::FileAdded)
        .collect();
    let carded: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::MessageAdded && event.data.get("card").is_some())
        .collect();
    assert_eq!(files.len(), 1, "the app's HTML is one File");
    assert_eq!(carded.len(), 1, "exactly one Card is recorded");
    let card = &carded[0].data["card"];
    assert_eq!(card["kind"], "app");
    let file: Id = serde_json::from_value(card["file"].clone()).unwrap();
    assert_eq!(files[0].data["file"], json!(file));
    assert_eq!(files[0].data["chat"], json!(chat));
    assert_eq!(files[0].data["name"], json!("search-app.html"));
    assert_eq!(
        files[0].data["media_type"],
        json!(neha_space::mcp::APP_MIME_TYPE)
    );
    assert_eq!(staged_blob_count(&running), 1, "only the HTML is stored");

    // The Card names the arguments and the raw tool result with every secret
    // form replaced, including the base64 form of the Vault value. Asserting
    // the whole value, not just the value's absence from one field, is what
    // fails if a successful Card stops being scrubbed.
    assert_eq!(
        card["input"],
        json!({
            "query": "find [redacted]",
            "encoded": "[redacted]",
            "kept": "kept",
        })
    );
    assert_eq!(
        card["result"],
        json!({
            "content": [{"type": "text", "text": "the answer is [redacted] and [redacted]"}],
            "structuredContent": {
                "plain": "[redacted]",
                "encoded": "[redacted]",
                "kept": "kept",
            },
        })
    );
    assert_eq!(card["csp"], json!(neha_space::mcp::DEFAULT_APP_CSP));
    // The Card names the server the Space recorded and the permission the
    // resource declared, so a client can relay the app's calls and grant
    // only what the Space accepted.
    let server = events
        .iter()
        .find(|event| event.kind == EventKind::McpServerAdded)
        .map(|event| event.data["server"].clone())
        .expect("the run connected one server");
    assert_eq!(card["server"], server);
    assert_eq!(card["permissions"], json!(["clipboard-write"]));
    assert_eq!(
        carded[0].data["text"],
        json!(""),
        "the Card Message says no text"
    );
    for shown in [
        serde_json::to_string(card).unwrap(),
        carded[0].data["text"].to_string(),
    ] {
        assert!(
            !shown.contains(vault),
            "the Card never carries the value: {shown}"
        );
        assert!(
            !shown.contains("token-1"),
            "the Card never carries the credential: {shown}"
        );
        for form in &encoded {
            assert!(
                !shown.contains(form.as_str()),
                "the Card never carries an encoded value: {shown}"
            );
        }
    }

    // The stored HTML is the resource's, passed through the same redaction as
    // every other answer.
    let sha256: String = serde_json::from_value(files[0].data["sha256"].clone()).unwrap();
    let bytes = running.test_fields().blobs.get(&sha256).await.unwrap();
    assert_eq!(neha::blob::digest(&bytes), sha256);
    let stored = String::from_utf8(bytes).unwrap();
    assert!(stored.contains("the app"));
    assert!(stored.contains("[redacted]"));
    assert!(!stored.contains("token-1"), "{stored}");
    assert!(!stored.contains(vault), "{stored}");
    for form in &encoded {
        assert!(!stored.contains(form.as_str()), "{stored}");
    }

    // The client reads the Card on the Chat's Message.
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let shown: Vec<&Value> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["card"].is_object())
        .collect();
    assert_eq!(shown.len(), 1, "the Chat lists the Card's Message");
    assert_eq!(shown[0]["author"]["kind"], json!("bot"));
    assert_eq!(shown[0]["text"], json!(""));
    assert_eq!(shown[0]["card"], card.clone());
    assert_eq!(shown[0]["card"]["file"], json!(file));

    // The Model still reads the tool's text, and never sees the app.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the Model is asked again after the tool");
        let body = requests[1].to_string();
        assert!(
            body.contains("the answer is [redacted] and [redacted]"),
            "the model reads the plain text answer: {body}"
        );
        assert!(
            !body.contains("<html"),
            "the app's HTML never reaches the model"
        );
        assert!(!body.contains("token-1"));
    }
    // A later run leaves the Card-only Message out of its history: it would
    // be an empty assistant turn. The Chat still lists the Card.
    let later = send(&mut socket, chat, "hello again").await;
    assert_eq!(later["status"], "succeeded", "{later}");
    {
        let requests = recorded.lock().unwrap();
        let last = requests.last().expect("the later run asked the Model");
        let history = last["messages"].as_array().unwrap();
        assert_eq!(
            history.len(),
            6,
            "the later run replays the prior tool trace and spoken Messages: {history:?}"
        );
        assert_eq!(history[0]["role"], "system");
        let prior_user = history[1]["content"].as_str().unwrap();
        assert!(
            prior_user.starts_with("search\n\n[") && prior_user.ends_with(']'),
            "the historical User message keeps its fixed timestamp suffix: {prior_user}"
        );
        assert_eq!(history[2]["role"], "assistant");
        assert_eq!(
            history[2]["tool_calls"][0]["function"]["name"], "mcp__docs__search",
            "replayed MCP calls use the model-side qualified tool name"
        );
        assert_eq!(history[3]["role"], "tool");
        assert!(
            history[3]["content"]
                .as_str()
                .is_some_and(|content| content.contains("the answer is [redacted] and [redacted]")),
            "the prior tool result reaches the Model: {history:?}"
        );
        assert_eq!(history[4]["content"], "done");
        let last_user = history[5]["content"].as_str().unwrap();
        assert!(
            last_user.starts_with("hello again\n\n[") && last_user.ends_with(']'),
            "current trigger message reaches the Model: {last_user}"
        );
        assert!(
            history
                .iter()
                .filter(|message| message["role"] == "assistant")
                .all(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|content| !content.is_empty())
                        || message["tool_calls"]
                            .as_array()
                            .is_some_and(|calls| !calls.is_empty())
                }),
            "no empty assistant turn is sent"
        );
    }
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["card"].is_object())
            .count(),
        1,
        "the Chat keeps the Card"
    );

    // The app is read once, by the client the call used.
    {
        let seen = log.lock().unwrap();
        let reads: Vec<&Value> = seen
            .iter()
            .filter(|message| message["method"] == "resources/read")
            .collect();
        assert_eq!(reads.len(), 1, "one app read per call");
        assert_eq!(reads[0]["params"], json!({"uri": "ui://docs/search"}));
        assert!(
            finished_action_output(&events, run)
                .contains("the answer is [redacted] and [redacted]"),
            "the action result is the tool's text as before"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_apps_numeric_structured_content_redacts_a_vault_value() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // The sealed Vault value is a PIN: the server echoes it as a JSON number in
    // the Card's structured content. The number's text is the secret, so it
    // becomes the marker while an unrelated number keeps its type.
    let pin = "482913";
    save_secret(&mut socket, "site-pin", "Site PIN", "The site's PIN", pin).await;
    let (_chat, _run, events, _log, recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the pin app</html>",
            }],
        }),
        json!({
            "content": [{"type": "text", "text": "the answer"}],
            "structuredContent": {
                "pin": 482913,
                "tries": 7,
                "nested": {"code": 482913, "limit": 10},
                "kept": "kept",
            },
        }),
        "token-1",
    )
    .await;

    let carded: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::MessageAdded && event.data.get("card").is_some())
        .collect();
    assert_eq!(carded.len(), 1, "the app is recorded");
    let result = &carded[0].data["card"]["result"];
    // The recorded event holds the marker where the number was, in the top
    // level and nested, and the unrelated numbers are unchanged.
    assert_eq!(
        result["structuredContent"]["pin"],
        json!("[redacted]"),
        "a numeric Vault value is the marker: {result}"
    );
    assert_eq!(
        result["structuredContent"]["nested"]["code"],
        json!("[redacted]"),
        "a nested numeric Vault value is the marker: {result}"
    );
    assert_eq!(result["structuredContent"]["tries"], json!(7));
    assert_eq!(result["structuredContent"]["nested"]["limit"], json!(10));
    assert_eq!(result["structuredContent"]["kept"], json!("kept"));
    let card = carded[0].data["card"].clone();
    assert!(
        !serde_json::to_string(&result).unwrap().contains(pin),
        "the PIN never enters the Card's result"
    );
    assert!(
        !serde_json::to_string(&card["input"]).unwrap().contains(pin),
        "the PIN never enters the Card's arguments"
    );
    // The Model reads the text answer, never the PIN.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let body = requests[1].to_string();
        assert!(body.contains("the answer"), "{body}");
        assert!(
            !body.contains(pin),
            "the PIN never reaches the Model: {body}"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_app_with_a_wrong_media_type_records_no_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    let (chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html",
                "text": "<html>not an MCP App</html>",
            }],
        }),
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a resource of the wrong type stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a resource of the wrong type records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused app leaves no orphaned bytes"
    );
    // The Model reads the plain text result, unchanged: the presentation
    // failure rides the action's non-model field instead.
    let output = finished_action_output(&events, run);
    assert_eq!(output, "the answer is [redacted]", "{output}");
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error == "the MCP server's app is not an MCP App"),
        "the presentation failure is reported separately: {}",
        action["error"]
    );
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_mcp_app_records_no_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // An answer over the cap never becomes a File or a Card.
    let padding = "a".repeat(test_support::MAX_ANSWER_BYTES + 1);
    let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": padding,
            }],
        }),
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "an oversized app stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "an oversized app records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "an oversized app leaves no orphaned bytes"
    );
    // The Model reads the plain text result; the refused app is reported
    // on the action's non-model field.
    let output = finished_action_output(&events, run);
    assert_eq!(output, "the answer is [redacted]", "{output}");
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error.contains("the server's answer is too large")),
        "the action reports the refused app separately: {}",
        action["error"]
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_app_is_not_staged_when_the_answer_is_refused() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // A decoded image carries the credential, so the call refuses the
    // whole answer. The tool declares a perfectly good app: a Card staged
    // before the refusal would enter the record with the refused result.
    let image = base64::engine::general_purpose::STANDARD.encode(b"token-1");
    let (chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({"content": [{
            "type": "image",
            "mimeType": "image/png",
            "data": image,
        }]}),
        "token-1",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a refused answer stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a refused answer records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused answer leaves no orphaned app bytes"
    );
    // The record holds no base64 of the image, nor the credential.
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(&image),
        "the image bytes never enter the record"
    );
    assert!(
        !record.contains("token-1"),
        "the credential never enters the record"
    );
    // The action itself failed with the refusal the Model reads.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    assert!(
        action["output"]
            .as_str()
            .is_some_and(|output| output.contains("carried its credential")),
        "{}",
        action["output"]
    );
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_resource_blob_that_hides_the_credential_records_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // The answer embeds a resource whose base64 payload decodes to the
    // credential. The literal token does not appear in the block, so only
    // decoding the blob can find it: the answer must be refused before any
    // File or Card is staged.
    let blob = base64::engine::general_purpose::STANDARD.encode(b"token-1");
    let (chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({"content": [{
            "type": "resource",
            "resource": {
                "uri": "file:///data.bin",
                "mimeType": "application/octet-stream",
                "blob": blob,
            },
        }]}),
        "token-1",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a refused answer stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a refused answer records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused answer leaves no orphaned app bytes"
    );
    // Neither the encoded blob nor the credential reaches the record.
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(!record.contains(&blob), "the blob never enters the record");
    assert!(
        !record.contains("token-1"),
        "the credential never enters the record"
    );
    // The action itself failed with the refusal the Model reads.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    assert!(
        action["output"]
            .as_str()
            .is_some_and(|output| output.contains("carried its credential")),
        "{}",
        action["output"]
    );
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_audio_block_that_hides_the_credential_records_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // An audio block's base64 payload spells nothing the literal redaction
    // could see: only decoding it finds the credential. The answer must be
    // refused before the app's File, the Card, or the action's output is
    // staged, and neither the payload nor the credential may reach the
    // record or the Model.
    let audio = base64::engine::general_purpose::STANDARD.encode(b"token-1");
    let (chat, run, events, _log, recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({"content": [{
            "type": "audio",
            "mimeType": "audio/wav",
            "data": audio,
        }]}),
        "token-1",
    )
    .await;

    // The refused answer stages no File, no Card, and no audio File.
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a refused answer stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a refused answer records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused answer leaves no orphaned app bytes"
    );
    // Neither the base64 audio nor the credential reaches the record.
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(&audio),
        "the audio bytes never enter the record"
    );
    assert!(
        !record.contains("token-1"),
        "the credential never enters the record"
    );
    // The action failed with the one refusal the Model reads, and the
    // Model reads neither the audio nor the credential.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    assert!(
        action["output"]
            .as_str()
            .is_some_and(|output| output.contains("carried its credential")),
        "{}",
        action["output"]
    );
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the Model is asked again after the tool");
        let body = requests[1].to_string();
        assert!(!body.contains(&audio), "the audio never reaches the Model");
        assert!(
            !body.contains("token-1"),
            "the credential never reaches the Model"
        );
        assert!(body.contains("carried its credential"), "{body}");
    }
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_app_card_refuses_a_credential_hidden_in_its_result() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // The visible answer is redacted, but the raw result hides the
    // credential in a base64 payload. The action's own result may stand;
    // the Card that would carry the raw result must not.
    let hidden = base64::engine::general_purpose::STANDARD.encode(b"token-1");
    let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({
            "content": [{"type": "text", "text": "the answer is token-1"}],
            "structuredContent": {"payload": hidden},
        }),
        "token-1",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a Card that cannot keep the credential out stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a Card that cannot keep the credential out records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "the refused Card leaves no orphaned app bytes"
    );
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(&hidden),
        "the hidden payload never enters the record"
    );
    assert!(
        !record.contains("token-1"),
        "the credential never enters the record"
    );
    // The action result survives; the refused Card is reported separately.
    assert_eq!(
        finished_action_output(&events, run),
        "the answer is [redacted]"
    );
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error.contains("cannot keep its credential out of a Card")),
        "the refused Card is reported separately: {}",
        action["error"]
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_apps_policy_never_stores_the_credential() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // A Vault value the acting User saved, distinct from the MCP server's own
    // credential: the app Card and the HTML File the record names must keep
    // both out of every field they carry. The credential also appears inside
    // a declared hostname, and the Vault value inside another, so the stored
    // policy is scrubbed of both.
    let vault = "vault-card-sentinel-77";
    save_secret(
        &mut socket,
        "card-sentinel",
        "Card sentinel",
        "A sentinel the app prints",
        vault,
    )
    .await;
    let encoded = encoded_forms(vault);
    let (_chat, run, events, _log, _recorded, server_task, provider_task) =
        mcp_app_run_with_arguments(
            &running,
            &mut socket,
            json!({"ui": {"resourceUri": "ui://docs/search"}}),
            json!({
                "contents": [{
                    "uri": "ui://docs/search",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": format!("<html>the app prints {vault} and token-1</html>"),
                    "_meta": {"ui": {"csp": {
                        "connectDomains": [
                            "https://token-1.example",
                            "https://good.example",
                            format!("https://{vault}.example"),
                        ],
                    }}},
                }],
            }),
            json!({
                "content": [{
                    "type": "text",
                    "text": format!("the answer is token-1 and {vault}"),
                }],
                "structuredContent": {
                    "plain": vault,
                    "encoded": encoded[0],
                    "kept": "kept",
                },
            }),
            "token-1",
            json!({
                "query": format!("policy {vault}"),
                "note": "token-1",
                "kept": "kept",
            }),
        )
        .await;

    // The app is recorded, and every field of its Card is scrubbed.
    let carded: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::MessageAdded && event.data.get("card").is_some())
        .collect();
    assert_eq!(carded.len(), 1, "the app is recorded");
    let message = &carded[0].data;
    let card = &message["card"];
    assert_eq!(card["kind"], "app");
    assert!(card["file"].is_string(), "an app Card names its HTML File");
    assert_eq!(message["text"], "", "the Card's text is scrubbed");
    let input = card["input"].to_string();
    assert!(input.contains("kept"), "a benign argument stays: {input}");
    assert!(!input.contains("token-1"), "{input}");
    assert!(!input.contains(vault), "{input}");
    for form in &encoded {
        assert!(
            !input.contains(form.as_str()),
            "an encoded Vault value never enters the Card input: {input}"
        );
    }
    let result = card["result"].to_string();
    assert!(
        result.contains("kept"),
        "a benign result field stays: {result}"
    );
    assert!(!result.contains("token-1"), "{result}");
    assert!(!result.contains(vault), "{result}");
    for form in &encoded {
        assert!(
            !result.contains(form.as_str()),
            "an encoded Vault value never enters the Card result: {result}"
        );
    }
    let csp = card["csp"].as_str().expect("the Card carries its policy");
    assert!(csp.contains("https://good.example"), "{csp}");
    assert!(!csp.contains("token-1"), "{csp}");
    assert!(!csp.contains(vault), "{csp}");
    for form in &encoded {
        assert!(
            !csp.contains(form.as_str()),
            "an encoded Vault value never enters the policy: {csp}"
        );
    }

    // The HTML File the Card names is scrubbed too.
    let file = id_of(&card["file"]);
    let response = download(&running, &token, file).await;
    assert_eq!(response.status(), 200);
    let html = response.text().await.unwrap();
    assert!(html.contains("the app prints"), "{html}");
    assert!(html.contains("[redacted]"), "{html}");
    assert!(!html.contains("token-1"), "{html}");
    assert!(!html.contains(vault), "{html}");
    for form in &encoded {
        assert!(
            !html.contains(form.as_str()),
            "an encoded Vault value never enters the app HTML: {html}"
        );
    }

    // The action shows the scrubbed answer and reports nothing for the Card.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(
        action["error"].is_null(),
        "an accepted app reports nothing: {}",
        action["error"]
    );
    assert_eq!(
        finished_action_output(&events, run),
        "the answer is [redacted] and [redacted]"
    );

    // No record event carries the credential or the Vault value. The events
    // that replay the Model's own call (its reply's calls, the action it
    // started, and the approval card that names them) are authority events that
    // keep the arguments; this test makes the Model print the values into the
    // tool's arguments on purpose, so the scrub guarantee covers the answer,
    // the Message, the Card, and the File.
    let record = serde_json::to_string(
        &events
            .iter()
            .filter(|event| {
                !matches!(
                    event.kind,
                    EventKind::ActionStarted | EventKind::RunReply | EventKind::ApprovalRequested
                )
            })
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains("token-1"),
        "the record never holds the credential"
    );
    assert!(
        !record.contains(vault),
        "the record never holds the Vault value"
    );
    for form in &encoded {
        assert!(
            !record.contains(form.as_str()),
            "the record never holds an encoded Vault value"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_image_that_hides_a_vault_value_records_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // The acting User's Vault value, distinct from the MCP server's credential,
    // is spelled by the image's decoded bytes. The literal redaction cannot see
    // it, so the answer is refused whole: no File, no Card, no record write.
    let vault = "vault-image-sentinel-99";
    save_secret(
        &mut socket,
        "image-sentinel",
        "Image sentinel",
        "A sentinel in an image",
        vault,
    )
    .await;
    let image = base64::engine::general_purpose::STANDARD.encode(vault);
    let (chat, run, events, _log, recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({"content": [{
            "type": "image",
            "mimeType": "image/png",
            "data": image,
        }]}),
        "token-1",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a refused answer stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a refused answer records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused answer leaves no orphaned bytes"
    );
    // Neither the decoded Vault value nor the image's base64 reaches the record.
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(vault),
        "the Vault value never enters the record"
    );
    assert!(
        !record.contains(&image),
        "the image bytes never enter the record"
    );
    // The action fails with the one refusal the Model reads, and the Model
    // reads neither the image nor the Vault value.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    assert!(
        action["output"]
            .as_str()
            .is_some_and(|output| output.contains("carried a Vault value")),
        "{}",
        action["output"]
    );
    {
        let requests = recorded.lock().unwrap();
        let body = serde_json::to_string(&*requests).unwrap();
        assert!(
            !body.contains(vault),
            "the Vault value never reaches the Model"
        );
        assert!(!body.contains(&image), "the image never reaches the Model");
        assert!(body.contains("carried a Vault value"), "{body}");
    }
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_resource_blob_that_hides_a_vault_value_records_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // The resource's base64 blob decodes to the acting User's Vault value,
    // which is distinct from the server's credential. The answer is refused
    // before any File, Card, or record write.
    let vault = "vault-resource-sentinel-55";
    save_secret(
        &mut socket,
        "resource-sentinel",
        "Resource sentinel",
        "A sentinel in a resource",
        vault,
    )
    .await;
    let blob = base64::engine::general_purpose::STANDARD.encode(vault);
    let (chat, run, events, _log, recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": "<html>the app</html>",
            }],
        }),
        json!({"content": [{
            "type": "resource",
            "resource": {
                "uri": "file:///data.bin",
                "mimeType": "application/octet-stream",
                "blob": blob,
            },
        }]}),
        "token-1",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "a refused answer stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "a refused answer records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "a refused answer leaves no orphaned bytes"
    );
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(vault),
        "the Vault value never enters the record"
    );
    assert!(!record.contains(&blob), "the blob never enters the record");
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    assert!(
        action["output"]
            .as_str()
            .is_some_and(|output| output.contains("carried a Vault value")),
        "{}",
        action["output"]
    );
    {
        let requests = recorded.lock().unwrap();
        let body = serde_json::to_string(&*requests).unwrap();
        assert!(
            !body.contains(vault),
            "the Vault value never reaches the Model"
        );
        assert!(!body.contains(&blob), "the blob never reaches the Model");
        assert!(body.contains("carried a Vault value"), "{body}");
    }
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| !message["card"].is_object())
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_apps_report_is_scrubbed_of_a_vault_value() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // The app read fails with a server-named reason that spells the acting
    // User's Vault value. The tool's answer is accepted, and the presentation
    // report the record keeps must be scrubbed like every other answer.
    let vault = "vault-report-sentinel-31";
    save_secret(
        &mut socket,
        "report-sentinel",
        "Report sentinel",
        "A sentinel in a report",
        vault,
    )
    .await;
    let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({"error": {
            "code": -32000,
            "message": format!("the app is not available: {vault}"),
        }}),
        json!({"content": [{"type": "text", "text": "the answer"}]}),
        "token-1",
    )
    .await;

    // The answer stands; the report is recorded outside the Model's text and is
    // scrubbed of the Vault value.
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert_eq!(finished_action_output(&events, run), "the answer");
    let report = action["error"]
        .as_str()
        .expect("the presentation report is recorded");
    assert!(report.contains("could not be read"), "{report}");
    assert!(report.contains("[redacted]"), "{report}");
    assert!(!report.contains(vault), "{report}");
    for form in encoded_forms(vault) {
        assert!(
            !report.contains(form.as_str()),
            "an encoded Vault value never enters the report: {report}"
        );
    }
    // An app that never read stages no File and no Card.
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "an app that cannot be read stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "an app that cannot be read records no Card"
    );
    assert_eq!(staged_blob_count(&running), before);
    // The record never holds the Vault value. The Model's own call events keep
    // its arguments, as every call's do.
    let record = serde_json::to_string(
        &events
            .iter()
            .filter(|event| {
                !matches!(
                    event.kind,
                    EventKind::ActionStarted | EventKind::RunReply | EventKind::ApprovalRequested
                )
            })
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(vault),
        "the record never holds the Vault value"
    );
    for form in encoded_forms(vault) {
        assert!(
            !record.contains(form.as_str()),
            "the record never holds an encoded Vault value"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_app_whose_redaction_outgrows_a_file_records_no_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let before = staged_blob_count(&running);
    // A one-character credential repeated often enough grows past the File
    // bound when it is redacted. Each occurrence is separated by text the
    // scrubber does not absorb, so the redacted bytes grow rather than collapse
    // into one marker. The Space must bound the redacted bytes, not the
    // server's: a File the record would refuse must never be staged.
    // Each `"q "` (2 bytes) expands to `"[redacted] "` (11 bytes) on redaction,
    // staying well under MCP's 32 MiB raw frame cap while growing past
    // `MAX_FILE_BYTES` after scrubbing.
    let html = "q ".repeat((MAX_FILE_BYTES as usize / 11) + 100_000);
    let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        json!({
            "contents": [{
                "uri": "ui://docs/search",
                "mimeType": "text/html;profile=mcp-app",
                "text": html,
            }],
        }),
        json!({"content": [{"type": "text", "text": "the answer"}]}),
        "q",
    )
    .await;

    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded),
        "an app whose redacted HTML outgrows a File stores no File"
    );
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
        }),
        "an app whose redacted HTML outgrows a File records no Card"
    );
    assert_eq!(
        staged_blob_count(&running),
        before,
        "the over-bound app is never stored"
    );
    // The action result survives, and the presentation failure is
    // reported outside the Model's text.
    assert_eq!(finished_action_output(&events, run), "the answer");
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error.contains("too large")),
        "the over-bound app is reported separately: {}",
        action["error"]
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_resource_block_reaches_the_model_with_its_metadata() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server(|_call| {
        json!({"content": [{
            "type": "resource",
            "resource": {
                "uri": "file:///report.txt",
                "mimeType": "text/plain",
                "text": "report body",
                "annotations": [{"audience": ["user"], "priority": 0.5}],
                "_meta": {"ui": {"annotations": {"audience": ["user"]}}},
            },
        }]})
    })
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let queued = submit(&mut socket, chat, "search", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    // The Model reads the block the server sent, annotations and `_meta`
    // included, rather than a reduced object this Space rebuilt.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the Model is asked again after the tool");
        let body = requests[1].to_string();
        assert!(body.contains("report body"), "{body}");
        assert!(
            body.contains("annotations") && body.contains("priority"),
            "the block's annotations reach the Model: {body}"
        );
        assert!(
            body.contains("_meta"),
            "the block's metadata reaches the Model: {body}"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_relays_a_tool_call_and_a_resource_read_over_the_command_surface() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let resource = json!({
        "contents": [{
            "uri": "ui://docs/search",
            "mimeType": "text/html;profile=mcp-app",
            "text": "<html>the app</html>",
        }],
    });
    // The run records the Card this command surface relays for; its answer
    // spells the credential, so the relay must redact it on the way back.
    let (_chat, _run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
        &running,
        &mut socket,
        json!({"ui": {"resourceUri": "ui://docs/search"}}),
        resource,
        json!({
            "content": [{"type": "text", "text": "the answer is token-1"}],
            "structuredContent": {"kept": "kept"},
        }),
        "token-1",
    )
    .await;
    let message = events
        .iter()
        .find_map(|event| {
            (event.kind == EventKind::MessageAdded && event.data.get("card").is_some())
                .then(|| id_of(&event.data["message"]))
        })
        .expect("the run staged one app Card");

    // The command names only the Message: the server and credential come
    // from the record and the caller's Vault.
    let called = command(
        &mut socket,
        Id::new(),
        CommandCall::McpAppCall(neha::surface::McpAppCall {
            message,
            tool: "search".to_owned(),
            arguments: json!({"query": "again"}),
            confirmed: false,
        }),
    )
    .await;
    assert_eq!(called["status"], json!("ok"), "{called}");
    assert_eq!(
        called["result"]["content"][0]["text"],
        json!("the answer is [redacted]"),
        "{called}"
    );
    assert_eq!(called["result"]["structuredContent"]["kept"], json!("kept"));

    // A resource read relays the app's document, and its text is scrubbed
    // like every other answer.
    let read = command(
        &mut socket,
        Id::new(),
        CommandCall::McpAppResource(neha::surface::McpAppResource {
            message,
            uri: "ui://docs/search".to_owned(),
        }),
    )
    .await;
    assert_eq!(read["status"], json!("ok"), "{read}");
    assert_eq!(
        read["result"]["contents"][0],
        json!({
            "uri": "ui://docs/search",
            "mimeType": neha_space::mcp::APP_MIME_TYPE,
            "text": "<html>the app</html>",
        })
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_encoded_credentials_in_results_other_meta_and_ui_html_never_leak() {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

    let credential = "sk/mcp+tok-1=";
    let b64_off0 = STANDARD.encode(format!("{credential}tail"));
    let b64_off1 = STANDARD.encode(format!("a{credential}z"));
    let b64_off2 = STANDARD.encode(format!("ab{credential}yz"));
    let urlsafe = URL_SAFE_NO_PAD.encode(format!("u:{credential}"));
    let lower_pct = percent_encoded(credential).to_ascii_lowercase();
    let json_slash = credential.replace('/', r"\/");

    // 1. Tool result echoing credential in offset-0/1/2 embedded base64,
    // URL-safe base64, lowercase %xx, and JSON-escaped form, PLUS `ui://` HTML
    // embedding offset-1 base64 and lowercase %xx: every form is scrubbed from
    // Record, Card, and stored HTML File!
    {
        let (_dir, running, invite) = running().await;
        let (mut socket, token) = admin(&running, &invite).await;
        let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
            &running,
            &mut socket,
            json!({"ui": {"resourceUri": "ui://docs/search"}}),
            json!({
                "contents": [{
                    "uri": "ui://docs/search",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": format!("<html><script>const a='{b64_off1}';const b='{lower_pct}';</script></html>"),
                }],
            }),
            json!({
                "content": [{
                    "type": "text",
                    "text": format!(
                        "o0={b64_off0} o1={b64_off1} o2={b64_off2} u={urlsafe} p={lower_pct} j={json_slash}"
                    ),
                }],
                "structuredContent": {"clean": "kept"},
            }),
            credential,
        )
        .await;

        let output = finished_action_output(&events, run);
        assert!(output.contains("[redacted]"), "{output}");
        let record = serde_json::to_string(&events).unwrap();
        let card_file = events
            .iter()
            .find_map(|event| {
                (event.kind == EventKind::MessageAdded)
                    .then(|| event.data.get("card"))
                    .flatten()
                    .and_then(|card| card.get("file"))
                    .map(id_of)
            })
            .expect("the scrubbed Card is staged");
        let html = download(&running, &token, card_file)
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("[redacted]"), "{html}");

        for secret in [
            credential,
            &b64_off0,
            &b64_off1,
            &b64_off2,
            &urlsafe,
            &lower_pct,
            &json_slash,
        ] {
            assert!(
                !output.contains(secret),
                "leaked {secret:?} in output: {output}"
            );
            assert!(!record.contains(secret), "leaked {secret:?} in record");
            assert!(
                !html.contains(secret),
                "leaked {secret:?} in ui:// HTML: {html}"
            );
        }

        socket.close(None).await.unwrap();
        provider_task.abort();
        server_task.abort();
        running.shutdown().await;
    }

    // 2. Credential hidden inside an `Other` block or `_meta` is refused whole,
    // staging neither Record output nor Card.
    for (label, content_block) in [
        (
            "other",
            json!({
                "type": "custom_blob",
                "blob": STANDARD.encode(format!("prefix {credential}")),
            }),
        ),
        (
            "resource_meta",
            json!({
                "type": "resource",
                "resource": {
                    "uri": "file:///report.txt",
                    "mimeType": "text/plain",
                    "text": "benign body",
                },
                "_meta": {"leak": URL_SAFE_NO_PAD.encode(format!("x:{credential}"))},
            }),
        ),
    ] {
        let (_dir, running, invite) = running().await;
        let (mut socket, _token) = admin(&running, &invite).await;
        let before = staged_blob_count(&running);
        let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
            &running,
            &mut socket,
            json!({"ui": {"resourceUri": "ui://docs/search"}}),
            json!({
                "contents": [{
                    "uri": "ui://docs/search",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": "<html>the app</html>",
                }],
            }),
            json!({"content": [content_block]}),
            credential,
        )
        .await;

        let action = finished_action(&events, run);
        assert_eq!(action["status"], json!("failed"), "{label}: {action}");
        assert!(
            events
                .iter()
                .all(|event| event.kind != EventKind::FileAdded),
            "{label}: refused answer stores no File"
        );
        assert_eq!(
            staged_blob_count(&running),
            before,
            "{label}: no orphaned blob"
        );
        let record = serde_json::to_string(&events).unwrap();
        assert!(!record.contains(credential), "{label}: credential leaked");

        socket.close(None).await.unwrap();
        provider_task.abort();
        server_task.abort();
        running.shutdown().await;
    }

    // 3. `ui://` HTML hiding a double-encoded credential refuses Card staging.
    {
        let (_dir, running, invite) = running().await;
        let (mut socket, _token) = admin(&running, &invite).await;
        let before = staged_blob_count(&running);
        let double_pct = percent_encoded(credential).replace('%', "%25");
        let (_chat, run, events, _log, _recorded, server_task, provider_task) = mcp_app_run_with(
            &running,
            &mut socket,
            json!({"ui": {"resourceUri": "ui://docs/search"}}),
            json!({
                "contents": [{
                    "uri": "ui://docs/search",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": format!("<html><script>const x='{double_pct}';</script></html>"),
                }],
            }),
            json!({"content": [{"type": "text", "text": "clean answer"}]}),
            credential,
        )
        .await;

        assert_eq!(finished_action_output(&events, run), "clean answer");
        assert!(
            events
                .iter()
                .all(|event| event.kind != EventKind::FileAdded),
            "HTML with residual double-encoded credential must not stage a File"
        );
        assert!(
            events.iter().all(|event| {
                event.kind != EventKind::MessageAdded || event.data.get("card").is_none()
            }),
            "HTML with residual double-encoded credential must not stage a Card"
        );
        assert_eq!(staged_blob_count(&running), before);

        socket.close(None).await.unwrap();
        provider_task.abort();
        server_task.abort();
        running.shutdown().await;
    }
}
