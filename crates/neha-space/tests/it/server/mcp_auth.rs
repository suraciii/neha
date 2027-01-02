//! MCP browser and command-line OAuth sign-in through the real service.

use super::*;

/// The bearer token one server's stored credential would send for `account`.
async fn stored_bearer(running: &Running, server: Id, account: Id) -> Option<String> {
    running
        .test_fields()
        .secrets
        .stored_mcp_credential(server, Some(account))
        .await
        .unwrap()
        .map(|stored| stored.bearer().to_owned())
}

/// Asserts the start answered the first-party bind URL carrying a fresh
/// one-time ticket, and returns that ticket.
fn ticketed_bind_url(started: &serde_json::Value, origin: &str, sign_in: Id) -> String {
    let url = started["url"]
        .as_str()
        .expect("the start answers a bind URL");
    let prefix = format!("{origin}/api/mcp/signin/bind?sign_in={sign_in}&ticket=");
    let ticket = url
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("the bind URL names the sign-in and its ticket: {sign_in}"));
    assert_eq!(ticket.len(), 43, "the bind ticket carries 256 random bits");
    assert!(
        ticket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "the bind ticket is base64url text"
    );
    ticket.to_owned()
}

/// Sends one bind request with an optional ticket and session cookie.
async fn bind_request(
    client: &reqwest::Client,
    origin: &str,
    sign_in: Id,
    ticket: Option<&str>,
    cookie: Option<&str>,
) -> reqwest::Response {
    let mut query = vec![("sign_in", sign_in.to_string())];
    if let Some(ticket) = ticket {
        query.push(("ticket", ticket.to_owned()));
    }
    let mut request = client
        .get(format!("{origin}/api/mcp/signin/bind"))
        .query(&query);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    request.send().await.unwrap()
}

/// Finishes the sign-in a successful bind started and returns its finished
/// page body.
async fn finish_browser_sign_in(
    client: &reqwest::Client,
    running: &Running,
    authorization_server: &str,
    bind: reqwest::Response,
) -> String {
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    let cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the bind sets a cookie")
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind redirects");
    let state = query_parameter(location, "state").expect("the redirect carries a state");
    let finished = client
        .get(sign_in_callback(running, authorization_server))
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    finished.text().await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_sign_in_connects_a_new_mcp_server() {
    let (mcp_url, authorization_server, tokens, forms, calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    // The browser that starts a sign-in is signed in to this Space.
    let session_cookie = browser_session(&running, "Ada").await;
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);
    let scope_callback = format!(
        "{}/api/mcp/signin/{}/callback",
        test_support::browser_origin(&running),
        neha_space::oauth::issuer_key(&authorization_server)
    );

    // The Admin starts a sign-in for a new server; the default scope is the
    // Space's. The answer names a first-party bind URL, never the provider.
    let start = neha::surface::McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some(mcp_url.clone()),
        scope: None,
        redirect_uri: None,
    };
    let command_id = Id::new();
    let started = command(
        &mut socket,
        command_id,
        CommandCall::McpSignInStart(start.clone()),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let _ticket = ticketed_bind_url(&started, &test_support::browser_origin(&running), sign_in);

    // A redelivered command is answered once: one pending sign-in, the
    // same answer, no second discovery, and no event.
    let discovered = calls.load(std::sync::atomic::Ordering::SeqCst);
    let last = running.test_fields().store.last_seq().await.unwrap();
    let replayed = command(&mut socket, command_id, CommandCall::McpSignInStart(start)).await;
    assert_eq!(replayed, started, "a redelivered start repeats its answer");
    assert_eq!(
        test_support::sign_in_count(&running).await,
        1,
        "one pending sign-in, not a second flow"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        discovered,
        "a replay asks the MCP server nothing"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        last,
        "a replay appends no event"
    );

    // The bind route sets the browser's cookie and sends the browser to the
    // provider with a state the callback must return.
    let (cookie, nonce, authorize_url) =
        bind_sign_in(client, &running, sign_in, Some(&session_cookie)).await;
    assert!(
        authorize_url.starts_with(&format!("{authorization_server}/authorize")),
        "{authorize_url}"
    );
    assert_eq!(
        query_parameter(&authorize_url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(
        query_parameter(&authorize_url, "redirect_uri").as_deref(),
        Some(scope_callback.as_str()),
        "the browser flow comes back to the Space"
    );
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    assert!(!state.is_empty());

    // A callback without the cookie is refused and stores nothing, even
    // with the right state: the state token alone does not say who is here.
    let without = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(without.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = without.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );
    assert!(
        !running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .iter()
            .any(|event| event.kind == EventKind::McpServerAdded),
        "a callback without its cookie stores nothing"
    );
    let still_pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(still_pending["state"], json!("pending"));

    // A callback with another browser's cookie is refused the same way,
    // and leaves the flow usable. The flow's cookie name is exact: even its
    // own nonce under another flow's name is no binding at all.
    let wrong = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header(
            "cookie",
            format!(
                "{}=a-different-nonce",
                test_support::sign_in_cookie_name(sign_in)
            ),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), reqwest::StatusCode::BAD_REQUEST);
    let borrowed = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header(
            "cookie",
            format!("{}={nonce}", test_support::sign_in_cookie_name(Id::new())),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(borrowed.status(), reqwest::StatusCode::BAD_REQUEST);

    // A token endpoint's error never reaches the page or the poll: the
    // callback spends the flow, the exchange is refused, and both read one
    // fixed sentence.
    let failed = client
        .get(&callback)
        .query(&[
            ("code", "wrong-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        failed
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0"),
        "the callback clears the binding cookie"
    );
    let body = failed.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains("the-provider-secret-code")
            && !body.contains("invalid_grant")
            && !body.contains(&state)
            && !body.contains("wrong-code"),
        "no provider text, state, or code reaches the page: {body}"
    );
    let failed_status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(failed_status["state"], json!("failed"));
    assert_eq!(
        failed_status["reason"],
        json!("the sign-in could not be completed")
    );
    let text = failed_status.to_string();
    assert!(
        !text.contains("the-provider-secret-code") && !text.contains("invalid_grant"),
        "no provider text reaches the poll: {text}"
    );
    assert!(
        !running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .iter()
            .any(|event| event.kind == EventKind::McpServerAdded),
        "a refused exchange stores nothing"
    );

    // A refusal the person made reads one fixed sentence too: the
    // authority's own error text never reaches the page or the poll.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let cancelled: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, cancelled, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let refused = client
        .get(&callback)
        .query(&[
            ("error", "access_denied"),
            ("error_description", "provider-secret"),
            ("state", state.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = refused.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains("provider-secret")
            && !body.contains("access_denied")
            && !body.contains(&state),
        "no provider text or state reaches the page: {body}"
    );
    let cancelled_status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: cancelled },
    )
    .await;
    assert_eq!(cancelled_status["state"], json!("failed"));
    assert_eq!(
        cancelled_status["reason"],
        json!("the sign-in was cancelled or refused")
    );

    // An issuer another authorization server named is a mix-up: the
    // callback spends the flow and reads one fixed sentence.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let mixed_up: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, mixed_up, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    // The callback path names the issuer the plan was discovered from. A
    // callback under another issuer's key, a malformed key, and the old
    // unkeyed path are refused before any code is exchanged, and none of
    // them spends the flow.
    let wrong_key = format!(
        "{}/api/mcp/signin/{}/callback",
        running.url(),
        neha_space::oauth::issuer_key("https://another.example")
    );
    let malformed_key = format!("{}/api/mcp/signin/not-a-key/callback", running.url());
    let unkeyed = format!("{}/api/mcp/signin/callback", running.url());
    let exchanges_before = forms.lock().unwrap().len();
    for refused_path in [&wrong_key, &malformed_key] {
        let refused = client
            .get(refused_path)
            .query(&[("code", "fake-code"), ("state", state.as_str())])
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(
            refused.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{refused_path}"
        );
        let body = refused.text().await.unwrap();
        assert!(body.contains("failed"), "{body}");
        assert!(
            !body.contains(&state) && !body.contains("fake-code"),
            "the page echoes neither the state nor the code: {body}"
        );
    }
    let old_path = client
        .get(&unkeyed)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(
        old_path.status(),
        reqwest::StatusCode::NOT_FOUND,
        "the old unkeyed callback path no longer exists"
    );
    assert_eq!(
        forms.lock().unwrap().len(),
        exchanges_before,
        "a callback under the wrong key exchanges nothing"
    );
    let crossed = client
        .get(&callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", "https://another.example"),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(crossed.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = crossed.text().await.unwrap();
    assert!(
        !body.contains("another.example") && !body.contains(&state),
        "the page echoes no issuer or state: {body}"
    );
    let crossed_status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: mixed_up },
    )
    .await;
    assert_eq!(crossed_status["state"], json!("failed"));
    assert_eq!(
        crossed_status["reason"],
        json!("the sign-in could not be completed")
    );

    // The successful flow begins with a bind request and completes in the
    // browser that received the cookie.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, sign_in, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let page = client
        .get(&callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    assert_eq!(page.headers().get("cache-control").unwrap(), "no-store");
    assert!(
        page.headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0"),
        "the callback clears the binding cookie"
    );
    assert!(
        page.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );

    // The token exchange carried the PKCE verifier and the plan's binding.
    {
        let exchanged = forms.lock().unwrap();
        assert_eq!(
            exchanged.len(),
            2,
            "the refused exchange and the finished one"
        );
        let finished = &exchanged[1];
        assert_eq!(finished.get("code").map(String::as_str), Some("fake-code"));
        assert_eq!(
            finished.get("resource").map(String::as_str),
            Some(mcp_url.as_str()),
            "the token is bound to the resource"
        );
        assert_eq!(
            finished.get("redirect_uri").map(String::as_str),
            Some(scope_callback.as_str()),
            "the token is bound to the Space's callback"
        );
        assert!(
            finished
                .get("code_verifier")
                .is_some_and(|value| !value.is_empty()),
            "the exchange carries the PKCE verifier"
        );
    }

    // The record holds the new server and the Vault holds the Space's
    // credential, so the client that started the sign-in sees it connected.
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(status["state"], json!("finished"));
    let server: Id = serde_json::from_value(status["server"].clone()).unwrap();
    assert_eq!(status["connected"], json!(true));
    assert_eq!(status["reason"], json!(null));
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-1"),
        "an Admin's Space sign-in stores the Admin's personal credential"
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        None,
        "the retired Space credential slot stays empty"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let added = events
        .iter()
        .find(|event| {
            event.kind == EventKind::McpServerAdded && event.data["server"] == json!(server)
        })
        .expect("the record holds the connection");
    assert_eq!(added.data["name"], json!("docs"));
    assert_eq!(added.data["url"], json!(mcp_url));
    assert_eq!(added.data["scope"], json!("space"));
    assert_eq!(added.data["user"], json!(null));
    assert_eq!(added.data["by"], json!(account));
    assert_eq!(added.data["plugin"], json!(null));
    assert_eq!(added.data["headers"], json!({}));

    let listed = command(&mut socket, Id::new(), CommandCall::McpList).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["server"] == json!(server))
        .expect("the list holds the server");
    assert_eq!(row["connected"], json!(true));
    assert_eq!(row["credential"], json!("user"));
    assert_eq!(row["by_name"], json!("Ada"));
    assert!(
        tokens
            .lock()
            .unwrap()
            .iter()
            .any(|seen| seen == "Bearer token-1"),
        "the list's probe sent the stored token"
    );

    // The state is single use: the same callback is refused and the page
    // echoes neither it nor the code.
    let replay = client
        .get(&callback)
        .query(&[("code", "another-code"), ("state", state.as_str())])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = replay.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("another-code"),
        "the page echoes nothing: {body}"
    );

    // A state no sign-in made renders the same generic failure.
    for (code, state) in [("fake-code", "not-a-state"), ("", "")] {
        let unknown = client
            .get(&callback)
            .query(&[("code", code), ("state", state)])
            .send()
            .await
            .unwrap();
        assert_eq!(unknown.status(), reqwest::StatusCode::BAD_REQUEST);
        let body = unknown.text().await.unwrap();
        assert!(body.contains("failed"), "{body}");
    }

    // A bind for a sign-in no Space holds renders the same failure.
    let missing = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .query(&[("sign_in", Id::new().to_string())])
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(missing.headers().get("set-cookie").is_none());
    let body = missing.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");

    // The metadata does not advertise RFC 9207's parameter, so a response
    // that omits `iss` is admitted: the flow is not refused for a promise
    // this authorization server never made.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-omitted-iss".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, sign_in, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let page = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(status["state"], json!("finished"));

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

/// A browser reaching a Space through its external HTTPS origin runs its
/// MCP sign-in on that origin from the socket through the callback.
#[tokio::test(flavor = "multi_thread")]
async fn an_external_origin_sign_in_follows_the_socket_origin() {
    const EXTERNAL_HOST: &str = "remote.neha.test";
    const EXTERNAL_ORIGIN: &str = "https://remote.neha.test";
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let running =
        neha_space::test_support::server::start_with_external_origin(home, 0, EXTERNAL_ORIGIN)
            .await
            .unwrap();
    let signed_in = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = signed_in["token"].as_str().unwrap();

    // A browser on the external origin opens the Space's socket there.
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("host", EXTERNAL_HOST.parse().unwrap());
    request
        .headers_mut()
        .insert("origin", EXTERNAL_ORIGIN.parse().unwrap());
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _hello = next_frame(&mut socket, None).await;

    // The start answers the bind URL on the origin the socket reached.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, EXTERNAL_ORIGIN, sign_in);

    let client = no_redirect_http_client();
    let flow_cookie_name = test_support::sign_in_cookie_name(sign_in);
    // A ticket stays bound to the origin that started the flow: the local
    // origin refuses it without setting a cookie or spending the ticket.
    let local_ticket_bind = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .query(&[("sign_in", sign_in.to_string()), ("ticket", ticket.clone())])
        .send()
        .await
        .unwrap();
    assert_eq!(local_ticket_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        local_ticket_bind.headers().get("set-cookie").is_none(),
        "a wrong-origin ticket bind sets no cookie"
    );
    let body = local_ticket_bind.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&ticket) && !body.contains(&sign_in.to_string()),
        "the failure page names neither the ticket nor the sign-in: {body}"
    );
    // The external origin accepts the ticket without a Space session cookie
    // and sets the Secure binding cookie.
    let ticket_bind = client
        .get(format!("http://{}/api/mcp/signin/bind", running.addr))
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .query(&[("sign_in", sign_in.to_string()), ("ticket", ticket.clone())])
        .send()
        .await
        .unwrap();
    assert_eq!(ticket_bind.status(), reqwest::StatusCode::FOUND);
    let ticket_cookie = ticket_bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the external ticket bind sets the flow's nonce cookie");
    assert!(
        ticket_cookie.contains("Secure"),
        "an HTTPS ticket bind sets a Secure cookie: {ticket_cookie}"
    );
    assert_eq!(
        ticket_cookie
            .split(';')
            .next()
            .and_then(|pair| pair.split_once('=').map(|(name, _)| name)),
        Some(flow_cookie_name.as_str())
    );
    // The ticket is spent; a second external ticket bind fails while pending.
    let reused = client
        .get(format!("http://{}/api/mcp/signin/bind", running.addr))
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .query(&[("sign_in", sign_in.to_string()), ("ticket", ticket)])
        .send()
        .await
        .unwrap();
    assert_eq!(reused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(reused.headers().get("set-cookie").is_none());

    let bind = client
        .get(format!("http://{}/api/mcp/signin/bind", running.addr))
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .header("cookie", format!("__Host-neha_host={token}"))
        .query(&[("sign_in", sign_in.to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    let set_cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the external bind answer sets the flow's nonce cookie");
    assert!(
        set_cookie.contains("Secure"),
        "an HTTPS bind sets a Secure cookie: {set_cookie}"
    );
    let cookie = set_cookie
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let (name, nonce) = cookie.split_once('=').expect("a cookie name and value");
    assert_eq!(name, flow_cookie_name);
    assert_eq!(nonce.len(), 43);
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind answer redirects");
    assert!(
        location.starts_with(&format!("{authorization_server}/authorize")),
        "{location}"
    );
    assert_eq!(
        query_parameter(location, "redirect_uri"),
        Some(format!(
            "{EXTERNAL_ORIGIN}/api/mcp/signin/{}/callback",
            neha_space::oauth::issuer_key(&authorization_server)
        )),
        "the provider returns to the origin that started the flow"
    );
    let state = query_parameter(location, "state").expect("the redirect carries a state");

    // The callback on the same external origin finds the nonce bind stored
    // there and finishes the flow.
    let callback = client
        .get(format!(
            "http://{}/api/mcp/signin/{}/callback",
            running.addr,
            neha_space::oauth::issuer_key(&authorization_server)
        ))
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .header("cookie", &cookie)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), reqwest::StatusCode::OK);
    let page = callback.text().await.unwrap();
    assert!(page.contains("MCP sign-in finished"), "{page}");

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

/// A browser flow belongs to the origin that started it: another served origin
/// can neither bind it nor finish its callback, and a same-origin callback
/// carrying no nonce cookie is refused without consuming the flow.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_bind_and_callback_must_stay_on_the_origin_that_started_the_flow() {
    const EXTERNAL_HOST: &str = "remote.neha.test";
    const EXTERNAL_ORIGIN: &str = "https://remote.neha.test";
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let running =
        neha_space::test_support::server::start_with_external_origin(home, 0, EXTERNAL_ORIGIN)
            .await
            .unwrap();
    let signed_in = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = signed_in["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(signed_in["account"]["id"].clone()).unwrap();

    // The browser that starts the flow reached the external HTTPS origin, so
    // the flow records that origin.
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("host", EXTERNAL_HOST.parse().unwrap());
    request
        .headers_mut()
        .insert("origin", EXTERNAL_ORIGIN.parse().unwrap());
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _hello = next_frame(&mut socket, None).await;
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let _ticket = ticketed_bind_url(&started, EXTERNAL_ORIGIN, sign_in);

    let client = no_redirect_http_client();
    let bind_path = format!("http://{}/api/mcp/signin/bind", running.addr);
    let callback_path = format!(
        "/api/mcp/signin/{}/callback",
        neha_space::oauth::issuer_key(&authorization_server)
    );
    let local_callback = format!("{}{callback_path}", running.browser_url());
    let external_callback = format!("http://{}{callback_path}", running.addr);
    let local_session = browser_session(&running, "Ada").await;

    // Another served origin cannot bind the flow, even with the initiating
    // account's session cookie for that origin: it reads the generic failure,
    // receives no binding cookie, and is not redirected to the provider.
    let local_bind = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .header("cookie", &local_session)
        .query(&[("sign_in", sign_in.to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(local_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        local_bind.headers().get("set-cookie").is_none(),
        "a wrong-origin bind sets no binding cookie"
    );
    assert!(
        local_bind.headers().get("location").is_none(),
        "a wrong-origin bind is not redirected to the provider"
    );
    let body = local_bind.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&sign_in.to_string()),
        "the page echoes no sign-in id: {body}"
    );
    let pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(
        pending["state"],
        json!("pending"),
        "a wrong-origin bind leaves the flow pending"
    );

    // The external origin's bind sets the flow's binding cookie and redirects.
    let bind = client
        .get(&bind_path)
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .header("cookie", format!("__Host-neha_host={token}"))
        .query(&[("sign_in", sign_in.to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    let cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the external bind answer sets the flow's nonce cookie")
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind answer redirects");
    let state = query_parameter(location, "state").expect("the redirect carries a state");
    let cursor = running.test_fields().store.last_seq().await.unwrap();

    // A callback delivered to the local origin without the nonce cookie stays
    // bound to the origin that started the flow, so a missing cookie on either
    // side cannot exchange the code as if the browser had been bound.
    let cross = client
        .get(&local_callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        cross.headers().get("set-cookie").is_none(),
        "a cross-origin callback clears no binding"
    );
    let body = cross.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );

    // Even with the flow's valid cookie, the other origin cannot complete it.
    let cross_cookie = client
        .get(&local_callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cross_cookie.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(cross_cookie.headers().get("set-cookie").is_none());

    // A same-origin callback with no nonce cookie is refused, as is one with
    // another nonce: a missing binding is never a match.
    let no_nonce = client
        .get(&external_callback)
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(no_nonce.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        no_nonce.headers().get("set-cookie").is_none(),
        "a missing nonce clears no binding"
    );
    let body = no_nonce.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );
    let wrong_nonce = client
        .get(&external_callback)
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .header(
            "cookie",
            format!(
                "{}=a-different-nonce",
                test_support::sign_in_cookie_name(sign_in)
            ),
        )
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_nonce.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(wrong_nonce.headers().get("set-cookie").is_none());

    // None of the refused callbacks consumed the flow, exchanged its code, or
    // wrote the record.
    assert!(
        forms.lock().unwrap().is_empty(),
        "a refused callback exchanges no code"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "a refused callback appends no event"
    );
    let still_pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(still_pending["state"], json!("pending"));

    // The valid same-origin callback still finishes the flow and stores the
    // credential.
    let page = client
        .get(&external_callback)
        .header(reqwest::header::HOST, EXTERNAL_HOST)
        .header("cookie", &cookie)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    let finished = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(finished["state"], json!("finished"));
    let server: Id = serde_json::from_value(finished["server"].clone()).unwrap();
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-1"),
        "the finished flow stores the caller's personal credential"
    );
    assert_eq!(
        forms.lock().unwrap().len(),
        1,
        "only the valid callback exchanged its code"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_line_sign_in_finishes_with_the_loopback_code() {
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    // The browser that opens a command line flow's bind URL is a fresh
    // browser profile: it holds no Space session at all. The command line
    // is the authenticated initiator, and its finish is an authenticated
    // command.
    let client = no_redirect_http_client();
    let loopback = "http://127.0.0.1:4711";
    let loopback_callback = format!(
        "{loopback}/{}/callback",
        neha_space::oauth::issuer_key(&authorization_server)
    );
    // What the loopback receiver forwards as the callback's path.
    let cli_path = url_path(&loopback_callback);
    let start = neha::surface::McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some(mcp_url.clone()),
        scope: None,
        redirect_uri: Some(loopback.to_owned()),
    };

    // A remote or TLS redirect is no command line's receiver.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            redirect_uri: Some("https://example.com/api/mcp/signin/callback".to_owned()),
            ..start.clone()
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a non-loopback redirect is refused: {refused:?}"
    );

    // The command answers the same first-party bind URL the browser flow
    // does; the bind redirect names the command line's loopback receiver.
    let started = command(&mut socket, Id::new(), CommandCall::McpSignInStart(start)).await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    assert_eq!(
        started["url"],
        json!(format!(
            "{}/api/mcp/signin/bind?sign_in={sign_in}",
            test_support::browser_origin(&running)
        ))
    );
    // The browser has no cookie jar and needs none: a command line flow
    // binds without a session and without setting a browser cookie.
    let authorize_url = bind_command_line_sign_in(client, &running, sign_in).await;
    assert!(
        authorize_url.starts_with(&format!("{authorization_server}/authorize")),
        "{authorize_url}"
    );
    assert_eq!(
        query_parameter(&authorize_url, "redirect_uri").as_deref(),
        Some(loopback_callback.as_str()),
        "the command line's receiver is the redirect, keyed by the issuer"
    );
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");

    // The Space's keyed callback cannot finish a flow a command line owns.
    let callback = sign_in_callback(&running, &authorization_server);
    let crossed = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(crossed.status(), reqwest::StatusCode::BAD_REQUEST);
    let pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(pending["state"], json!("pending"));

    // An issuer that names another authorization server is a mix-up: the
    // flow is spent and the answer never repeats the named issuer.
    let probe_started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("other".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: Some(loopback.to_owned()),
        }),
    )
    .await;
    let probe: Id = serde_json::from_value(probe_started["sign_in"].clone()).unwrap();
    let authorize_url = bind_command_line_sign_in(client, &running, probe).await;
    let probe_state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let mixed_up = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInFinish {
            sign_in: probe,
            code: "fake-code".to_owned(),
            state: probe_state,
            path: Some(cli_path.clone()),
            iss: Some("https://another.example".to_owned()),
        },
    )
    .await;
    let mixed_up = match mixed_up {
        Err((ErrorCode::InvalidArgument, message)) => message,
        other => panic!("a mix-up must be refused: {other:?}"),
    };
    assert!(
        !mixed_up.contains("another.example"),
        "the refusal echoes no issuer: {mixed_up}"
    );
    let probe_status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: probe },
    )
    .await;
    assert_eq!(probe_status["state"], json!("failed"));
    assert_eq!(
        probe_status["reason"],
        json!("the sign-in could not be completed")
    );

    // The command line sends what its loopback receiver got. It received
    // no issuer, which an authorization server may omit.
    let finish_command = Id::new();
    let finished = command(
        &mut socket,
        finish_command,
        CommandCall::McpSignInFinish {
            sign_in,
            code: "fake-code".to_owned(),
            state: state.clone(),
            path: Some(cli_path.clone()),
            iss: None,
        },
    )
    .await;
    assert_eq!(finished["sign_in"], json!(sign_in));
    assert_eq!(finished["state"], json!("finished"));
    assert_eq!(finished["reason"], json!(null));
    let server: Id = serde_json::from_value(finished["server"].clone()).unwrap();
    assert_eq!(finished["connected"], json!(true));
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-1"),
        "the command line's sign-in stores the caller's personal credential"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let added: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::McpServerAdded && event.data["server"] == json!(server)
        })
        .collect();
    assert_eq!(added.len(), 1, "the flow records one connection");
    assert_eq!(added[0].data["scope"], json!("space"));
    assert_eq!(added[0].data["by"], json!(account));

    // The exchange carried the loopback redirect the browser was sent to,
    // keyed by the issuer the plan was discovered from.
    {
        let exchanged = forms.lock().unwrap();
        assert_eq!(exchanged.len(), 1);
        assert_eq!(
            exchanged[0].get("redirect_uri").map(String::as_str),
            Some(loopback_callback.as_str())
        );
        assert_eq!(
            exchanged[0].get("resource").map(String::as_str),
            Some(mcp_url.as_str())
        );
    }

    // A redelivered finish is idempotent: the finished status is answered
    // again, and neither the Vault nor the record changes. The same
    // command id and a fresh id that names the same sign-in read the same
    // answer.
    let cursor = running.test_fields().store.last_seq().await.unwrap();
    for (command_id, why) in [
        (finish_command, "a redelivered finish repeats its answer"),
        (Id::new(), "a fresh command id repeats the finished answer"),
    ] {
        let again = command(
            &mut socket,
            command_id,
            CommandCall::McpSignInFinish {
                sign_in,
                code: "fake-code".to_owned(),
                state: state.clone(),
                path: Some(cli_path.clone()),
                iss: None,
            },
        )
        .await;
        assert_eq!(again, finished, "{why}");
    }
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "a repeated finish appends no event"
    );
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-1"),
        "a repeated finish rewrites no credential"
    );
    let polled = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(polled["state"], json!("finished"));
    assert_eq!(polled["server"], json!(server));

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bind_url_belongs_to_the_account_that_started_the_sign_in() {
    let (
        mcp_url,
        _authorization_server,
        _tokens,
        _forms,
        _calls,
        _registrations,
        mcp_task,
        as_task,
    ) = fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    // The initiating browser's session; another account's browser on the
    // same Space has its own.
    let ada_cookie = browser_session(&running, "Ada").await;
    add_joined_account(&running, "Grace").await;
    let grace_cookie = browser_session(&running, "Grace").await;
    let client = no_redirect_http_client();

    // The bind URL is the only handle to a flow, but it is handed to a
    // browser: an unauthenticated browser cannot carry it off.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    for cookie in [None, Some("neha_session_not-a-token")] {
        let mut request = client
            .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
            .query(&[("sign_in", sign_in.to_string())]);
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(
            response.headers().get("set-cookie").is_none(),
            "an unauthenticated bind sets nothing"
        );
        let body = response.text().await.unwrap();
        assert!(body.contains("failed"), "{body}");
        assert!(
            !body.contains(&sign_in.to_string()),
            "the page echoes the sign-in id: {body}"
        );
    }

    // Another account's browser cannot bind the flow either; the failure
    // is the same generic page and the flow stays usable for its owner.
    let foreign = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .query(&[("sign_in", sign_in.to_string())])
        .header("cookie", &grace_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(foreign.headers().get("set-cookie").is_none());
    let body = foreign.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&sign_in.to_string()),
        "the page echoes the sign-in id: {body}"
    );
    let pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(pending["state"], json!("pending"));

    // The initiating browser binds normally: the session cookie arrives on
    // the first-party navigation and names the account that started it.
    let (_cookie, nonce, authorize_url) =
        bind_sign_in(client, &running, sign_in, Some(&ada_cookie)).await;
    assert_eq!(nonce.len(), 43);
    assert!(
        authorize_url.contains("state="),
        "the redirect names the flow's state: {authorize_url}"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_command_line_flow_cannot_exchange_its_code() {
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    let client = no_redirect_http_client();
    // A server the Space already holds, with a credential that a finished
    // sign-in would replace.
    let server = add_mcp_server(&mut socket, "docs", &mcp_url, Some("old-token")).await;
    let loopback = "http://127.0.0.1:4712/api/mcp/signin/callback";
    let cli_path = format!(
        "/{}/callback",
        neha_space::oauth::issuer_key(&authorization_server)
    );
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: Some(server),
            name: None,
            url: None,
            scope: Some(neha::record::McpScope::Space),
            redirect_uri: Some(loopback.to_owned()),
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let authorize_url = bind_command_line_sign_in(client, &running, sign_in).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");

    // Age the flow past its usable life while it is still pending: the
    // sweeper marks it failed on the next read and keeps its state token,
    // so only the status and the age can stop a late exchange.
    test_support::expire_sign_in(&running, sign_in).await;
    let cursor = running.test_fields().store.last_seq().await.unwrap();

    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInFinish {
            sign_in,
            code: "fake-code".to_owned(),
            state,
            path: Some(cli_path),
            iss: None,
        },
    )
    .await;
    match refused {
        Err((ErrorCode::InvalidArgument, message)) => {
            assert_eq!(message, test_support::SIGN_IN_EXPIRED)
        }
        other => panic!("an expired flow must refuse its code: {other:?}"),
    }
    assert!(
        forms.lock().unwrap().is_empty(),
        "an expired flow exchanges no code"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "an expired flow appends no event"
    );
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("old-token"),
        "an expired flow leaves the Vault unchanged"
    );
    assert_eq!(
        test_support::sign_in_failure(&running, sign_in)
            .await
            .as_deref(),
        Some(test_support::SIGN_IN_EXPIRED)
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_callback_must_name_the_issuer_the_advertised_metadata_promises() {
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape_with(true).await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let session_cookie = browser_session(&running, "Ada").await;
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);

    // The authorization server's metadata says every authorization
    // response carries `iss`, so a response that omits it is a mix-up
    // risk: the callback refuses it before the code is exchanged.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("omitted-iss".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let omitted: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, omitted, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let cursor = running.test_fields().store.last_seq().await.unwrap();
    let refused = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", state.as_str())])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let body = refused.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );
    assert!(
        forms.lock().unwrap().is_empty(),
        "a response promised an issuer exchanges nothing without it"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "a refused response appends no event"
    );
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: omitted },
    )
    .await;
    assert_eq!(status["state"], json!("failed"));
    assert_eq!(status["reason"], json!(test_support::SIGN_IN_INCOMPLETE));

    // A named issuer that is not the plan's is a mix-up whether or not the
    // metadata promised the parameter.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("crossed-iss".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let crossed: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, crossed, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let refused = client
        .get(&callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", "https://another.example"),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(forms.lock().unwrap().is_empty());

    // The issuer the metadata named completes the flow.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("named-iss".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let named: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (cookie, _nonce, authorize_url) =
        bind_sign_in(client, &running, named, Some(&session_cookie)).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let page = client
        .get(&callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: named },
    )
    .await;
    assert_eq!(status["state"], json!("finished"));
    assert_eq!(forms.lock().unwrap().len(), 1, "one code was exchanged");

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_line_finish_must_name_the_issuer_the_advertised_metadata_promises() {
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape_with(true).await;
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let client = no_redirect_http_client();
    let loopback = "http://127.0.0.1:4713/api/mcp/signin/callback";
    let cli_path = format!(
        "/{}/callback",
        neha_space::oauth::issuer_key(&authorization_server)
    );

    // The same requirement holds for the command line's finish: a response
    // that omits the issuer the metadata promises is refused before the
    // token exchange.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("cli-omitted".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: Some(loopback.to_owned()),
        }),
    )
    .await;
    let omitted: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let authorize_url = bind_command_line_sign_in(client, &running, omitted).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let cursor = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInFinish {
            sign_in: omitted,
            code: "fake-code".to_owned(),
            state,
            path: Some(cli_path.clone()),
            iss: None,
        },
    )
    .await;
    match refused {
        Err((ErrorCode::InvalidArgument, message)) => {
            assert_eq!(message, test_support::SIGN_IN_INCOMPLETE)
        }
        other => panic!("a missing issuer must be refused: {other:?}"),
    }
    assert!(forms.lock().unwrap().is_empty());
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor
    );

    // A crossed issuer is refused the same way.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("cli-crossed".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: Some(loopback.to_owned()),
        }),
    )
    .await;
    let crossed: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let authorize_url = bind_command_line_sign_in(client, &running, crossed).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInFinish {
            sign_in: crossed,
            code: "fake-code".to_owned(),
            state,
            path: Some(cli_path.clone()),
            iss: Some("https://another.example".to_owned()),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a crossed issuer must be refused: {refused:?}"
    );
    assert!(forms.lock().unwrap().is_empty());

    // The issuer the metadata named finishes the flow.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("cli-named".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: Some(loopback.to_owned()),
        }),
    )
    .await;
    let named: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let authorize_url = bind_command_line_sign_in(client, &running, named).await;
    let state = query_parameter(&authorize_url, "state").expect("the URL carries a state");
    let finished = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInFinish {
            sign_in: named,
            code: "fake-code".to_owned(),
            state,
            path: Some(cli_path),
            iss: Some(authorization_server),
        },
    )
    .await;
    assert_eq!(finished["state"], json!("finished"));
    assert_eq!(forms.lock().unwrap().len(), 1, "one code was exchanged");

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_start_deliveries_plan_one_sign_in() {
    let (mcp_url, _authorization_server, _tokens, _forms, calls, registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let (mut first, token) = admin(&running, &invite).await;
    let mut second = open_socket(&running, &token).await;
    let start = neha::surface::McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some(mcp_url),
        scope: None,
        redirect_uri: None,
    };
    let command_id = Id::new();
    let cursor = running.test_fields().store.last_seq().await.unwrap();

    // Both sockets deliver the same command before either answer: one
    // plans discovery and registration, the other waits and replays.
    let (one, two) = tokio::join!(
        command(
            &mut first,
            command_id,
            CommandCall::McpSignInStart(start.clone())
        ),
        command(
            &mut second,
            command_id,
            CommandCall::McpSignInStart(start.clone())
        ),
    );

    assert_eq!(one, two, "both deliveries read the same recorded answer");
    assert_eq!(
        test_support::sign_in_count(&running).await,
        1,
        "one pending sign-in, not two flows"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one discovery request"
    );
    assert_eq!(
        registrations.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one dynamic client registration"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "a start writes no event"
    );

    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_browser_flow_leaves_the_newer_flows_cookie_alone() {
    let (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let session_cookie = browser_session(&running, "Ada").await;
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);
    let bind_url = format!("{}/api/mcp/signin/bind", running.browser_url());

    // The account starts one browser flow and binds it, then a command
    // line flow (which owns no browser cookie and stays pending), then a
    // second browser flow. The Space keeps one pending browser flow per
    // account, so the second replaces the first; each flow's binding
    // cookie has its own name.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("first".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let first: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (first_cookie, _first_nonce, first_authorize) =
        bind_sign_in(client, &running, first, Some(&session_cookie)).await;
    let first_state = query_parameter(&first_authorize, "state").expect("the URL carries a state");

    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("command-line".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: Some("http://127.0.0.1:4714".to_owned()),
        }),
    )
    .await;
    let command_line: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("second".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let second: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();

    let replaced = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: first },
    )
    .await;
    assert_eq!(replaced["state"], json!("failed"));
    assert_eq!(
        replaced["reason"],
        json!(test_support::SIGN_IN_REPLACED),
        "the replaced flow reads the fixed sentence"
    );
    let untouched = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus {
            sign_in: command_line,
        },
    )
    .await;
    assert_eq!(
        untouched["state"],
        json!("pending"),
        "a command line flow is not replaced"
    );

    // A replaced flow cannot bind again: a terminal flow's bind reads the
    // fixed failure and writes no cookie, so it cannot overwrite the newer
    // flow's binding.
    let stale_bind = client
        .get(&bind_url)
        .query(&[("sign_in", first.to_string())])
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(stale_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale_bind.headers().get("set-cookie").is_none(),
        "a terminal flow's bind sets no cookie"
    );
    let body = stale_bind.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&first.to_string()),
        "the page echoes no sign-in id: {body}"
    );

    // The newer flow binds under its own cookie name, so both answers can
    // reach one browser without either overwriting the other's binding.
    let (second_cookie, _second_nonce, second_authorize) =
        bind_sign_in(client, &running, second, Some(&session_cookie)).await;
    assert_ne!(
        first_cookie.split('=').next(),
        second_cookie.split('=').next(),
        "each flow's binding has its own cookie name"
    );
    let second_state =
        query_parameter(&second_authorize, "state").expect("the URL carries a state");

    // The browser holds both binding cookies now. The older flow's
    // callback arrives after the newer bind; its state names no flow any
    // more, so the fixed failure must clear neither cookie.
    let stale = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", first_state.as_str())])
        .header("cookie", format!("{first_cookie}; {second_cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale.headers().get("set-cookie").is_none(),
        "a spent state's failure must not clear the newer flow's cookie"
    );
    let body = stale.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&first_state) && !body.contains("fake-code"),
        "the page echoes neither the state nor the code: {body}"
    );
    assert!(
        forms.lock().unwrap().is_empty(),
        "a spent state's callback exchanges no code"
    );

    // The newer flow still finishes with both cookies in the browser, and
    // its answer clears only its own binding.
    let page = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", second_state.as_str())])
        .header("cookie", format!("{first_cookie}; {second_cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    let cleared = page
        .headers()
        .get("set-cookie")
        .expect("the finished flow clears its binding")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        cleared.starts_with(&format!("{}=", test_support::sign_in_cookie_name(second))),
        "the flow that finished clears its own binding cookie: {cleared}"
    );
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(
        !cleared.contains(&test_support::sign_in_cookie_name(first)),
        "the answer clears no other flow's cookie: {cleared}"
    );
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    let finished = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: second },
    )
    .await;
    assert_eq!(finished["state"], json!("finished"));
    assert_eq!(forms.lock().unwrap().len(), 1, "one code was exchanged");

    // A finished flow cannot bind: it already has its browser.
    let finished_bind = client
        .get(&bind_url)
        .query(&[("sign_in", second.to_string())])
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(finished_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        finished_bind.headers().get("set-cookie").is_none(),
        "a finished flow's bind sets no cookie"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_browsers_bind_cannot_overwrite_the_newer_flows_cookie() {
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let session_cookie = browser_session(&running, "Ada").await;
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);
    let bind_url = format!("{}/api/mcp/signin/bind", running.browser_url());

    // Flow A starts and binds. Its bind answer is the one an in-progress
    // request would write; the browser receives it only after B's answer.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("first".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let first: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (first_cookie, _first_nonce, first_authorize) =
        bind_sign_in(client, &running, first, Some(&session_cookie)).await;
    let first_state = query_parameter(&first_authorize, "state").expect("the URL carries a state");

    // Flow B for the same account replaces A and binds. Both answers write
    // their own cookie names, so the older one cannot overwrite B's.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("second".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let second: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (second_cookie, _second_nonce, second_authorize) =
        bind_sign_in(client, &running, second, Some(&session_cookie)).await;
    let second_state =
        query_parameter(&second_authorize, "state").expect("the URL carries a state");
    assert_ne!(
        first_cookie.split('=').next(),
        second_cookie.split('=').next(),
        "each flow's binding has its own cookie name"
    );

    // A's bind request that was in flight when B replaced A completes: the
    // handler re-checks the replaced flow under the lock and refuses it,
    // setting no cookie, so B's binding is untouched.
    let stale_bind = client
        .get(&bind_url)
        .query(&[("sign_in", first.to_string())])
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(stale_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale_bind.headers().get("set-cookie").is_none(),
        "a replaced flow's bind sets no cookie"
    );

    // The callback reads the cookie its matched flow names: B's state with
    // only A's cookie is no binding, and its refusal clears nothing.
    let crossed = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", second_state.as_str())])
        .header("cookie", &first_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(crossed.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        crossed.headers().get("set-cookie").is_none(),
        "another flow's cookie completes nothing and clears nothing"
    );

    // The browser holds both binding cookies now. A's state names no flow
    // any more, so its callback clears neither.
    let both = format!("{first_cookie}; {second_cookie}");
    let stale = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", first_state.as_str())])
        .header("cookie", &both)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale.headers().get("set-cookie").is_none(),
        "a spent state's failure clears no binding"
    );

    // B's callback succeeds although A's cookie is in the browser too, and
    // it clears only its own binding.
    let page = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", second_state.as_str())])
        .header("cookie", &both)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    let cleared = page
        .headers()
        .get("set-cookie")
        .expect("the finished flow clears its binding")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        cleared.starts_with(&format!("{}=", test_support::sign_in_cookie_name(second))),
        "the flow that finished clears its own binding cookie: {cleared}"
    );
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(
        !cleared.contains(&test_support::sign_in_cookie_name(first)),
        "the answer clears no other flow's cookie: {cleared}"
    );
    let body = page.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    let finished = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: second },
    )
    .await;
    assert_eq!(finished["state"], json!("finished"));

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_flow_discards_the_token_its_exchange_returns() {
    let (
        (mcp_url, authorization_server, _tokens, forms, _calls, _registrations, mcp_task, as_task),
        delay,
    ) = fake_sign_in_landscape_delayed().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    let session_cookie = browser_session(&running, "Ada").await;
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);

    // Flow A starts and binds, then its callback claims the flow and its
    // token request stops inside the fake authorization server.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("first".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let first: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let (first_cookie, _first_nonce, first_authorize) =
        bind_sign_in(client, &running, first, Some(&session_cookie)).await;
    let first_state = query_parameter(&first_authorize, "state").expect("the URL carries a state");
    let first_callback = tokio::spawn({
        let client = client.clone();
        let callback = callback.clone();
        let state = first_state.clone();
        let cookie = first_cookie.clone();
        async move {
            client
                .get(&callback)
                .query(&[("code", "fake-code"), ("state", state.as_str())])
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
        }
    });
    // The exchange is in flight: the flow is admitted but not yet
    // committed, so a poll still reads pending.
    delay.arrived.notified().await;
    let during = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: first },
    )
    .await;
    assert_eq!(during["state"], json!("pending"));

    // Flow B for the same account replaces A. Its start finds A
    // executing and writes the terminal sentence A's delivery must not
    // overwrite.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("second".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let second: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let replaced = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: first },
    )
    .await;
    assert_eq!(replaced["state"], json!("failed"));
    assert_eq!(replaced["reason"], json!(test_support::SIGN_IN_REPLACED));

    // Flow B binds and finishes while A's token request is still held.
    let (second_cookie, _second_nonce, second_authorize) =
        bind_sign_in(client, &running, second, Some(&session_cookie)).await;
    let second_state =
        query_parameter(&second_authorize, "state").expect("the URL carries a state");
    let page = client
        .get(&callback)
        .query(&[("code", "fake-code"), ("state", second_state.as_str())])
        .header("cookie", &second_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    assert!(page.text().await.unwrap().contains("finished"));
    let finished = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: second },
    )
    .await;
    assert_eq!(finished["state"], json!("finished"));
    let server: Id = serde_json::from_value(finished["server"].clone()).unwrap();
    // B's exchange was the second one: its numbered token is the newer
    // credential, and the Vault holds it now.
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-2"),
        "the winning flow's credential is in the Vault"
    );
    let cursor = running.test_fields().store.last_seq().await.unwrap();

    // Release A's token. Its flow was replaced, so the token is discarded:
    // no Vault write, no event, and the terminal sentence stays.
    delay.release.notify_one();
    let stale = first_callback.await.unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale.headers().get("set-cookie").is_none(),
        "a replaced flow's answer clears no newer binding"
    );
    let body = stale.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor,
        "a replaced flow's late exchange appends no event"
    );
    assert_eq!(
        stored_bearer(&running, server, account).await.as_deref(),
        Some("token-2"),
        "a replaced flow's late token does not overwrite the newer credential"
    );
    let stale_status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in: first },
    )
    .await;
    assert_eq!(stale_status["state"], json!("failed"));
    assert_eq!(
        stale_status["reason"],
        json!(test_support::SIGN_IN_REPLACED),
        "the replacement's terminal sentence stays"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let added: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::McpServerAdded)
        .collect();
    assert_eq!(added.len(), 1, "only the winning flow records a connection");
    assert_eq!(added[0].data["server"], json!(server));
    assert_eq!(
        forms.lock().unwrap().len(),
        2,
        "both exchanges reached the authority"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticketed_sign_in_bind_lets_an_external_browser_connect() {
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();
    let callback = sign_in_callback(&running, &authorization_server);

    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);

    // The Desktop shell's external browser and Android's Custom Tabs hold no
    // Space session cookie. The ticket on the bind URL lets them bind the
    // flow on the origin that started it.
    let bind = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        bind.headers()
            .get("referrer-policy")
            .and_then(|value| value.to_str().ok()),
        Some("no-referrer"),
        "the redirect target must not learn the ticketed bind URL"
    );
    assert_eq!(
        bind.headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let set_cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the ticketed bind sets the flow's nonce cookie");
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/mcp/signin",
        "Max-Age=600",
    ] {
        assert!(
            set_cookie.contains(attribute),
            "{attribute} missing from {set_cookie}"
        );
    }
    let cookie = set_cookie
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    assert_eq!(
        cookie.split_once('=').map(|(name, _)| name),
        Some(test_support::sign_in_cookie_name(sign_in).as_str()),
        "the ticketed bind sets this flow's binding cookie"
    );
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the ticketed bind redirects to the provider");
    assert!(
        location.starts_with(&format!("{authorization_server}/authorize")),
        "{location}"
    );
    let state = query_parameter(location, "state").expect("the redirect carries a state");

    // The ticket is single use while the flow is still pending: a second
    // external bind reads the generic failure and sets nothing.
    let reused = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(reused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        reused.headers().get("set-cookie").is_none(),
        "a spent ticket sets no binding cookie"
    );
    let body = reused.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&ticket) && !body.contains(&sign_in.to_string()),
        "the failure page names neither the ticket nor the sign-in: {body}"
    );
    let pending = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(
        pending["state"],
        json!("pending"),
        "a refused ticket bind leaves the flow pending"
    );

    // The callback still needs the nonce cookie the bind set, and the flow
    // finishes without any Space session.
    let finished = client
        .get(&callback)
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    let body = finished.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    assert!(
        !body.contains(&ticket)
            && !body.contains(&sign_in.to_string())
            && !body.contains("neha://auth-done"),
        "the finished page names no ticket, sign-in, or app return: {body}"
    );
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(status["state"], json!("finished"));

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_bind_ticket_is_bound_to_its_flow_short_lived_and_single_use() {
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut ada_socket = open_socket(&running, token).await;
    let ada_cookie = browser_session(&running, "Ada").await;
    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    let started = command(
        &mut ada_socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-ada".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let ada_sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ada_ticket = ticketed_bind_url(&started, &origin, ada_sign_in);

    let started = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-grace".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let grace_sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let grace_ticket = ticketed_bind_url(&started, &origin, grace_sign_in);

    // A ticket only binds the sign-in it was issued for; another flow, a
    // wrong value, and no ticket all read the generic failure and set nothing.
    let wrong = "not-the-bind-ticket-000000000000000000000";
    for (sign_in, ticket) in [
        (grace_sign_in, Some(ada_ticket.as_str())),
        (ada_sign_in, Some(wrong)),
        (ada_sign_in, None),
    ] {
        let refused = bind_request(client, &origin, sign_in, ticket, None).await;
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(
            refused.headers().get("set-cookie").is_none(),
            "a mismatched ticket sets no binding cookie"
        );
        let body = refused.text().await.unwrap();
        assert!(body.contains("failed"), "{body}");
        assert!(
            !body.contains(&ada_ticket)
                && !body.contains(&grace_ticket)
                && !body.contains(&ada_sign_in.to_string())
                && !body.contains(&grace_sign_in.to_string()),
            "the failure page names no ticket or sign-in: {body}"
        );
    }
    let status = command(
        &mut ada_socket,
        Id::new(),
        CommandCall::McpSignInStatus {
            sign_in: ada_sign_in,
        },
    )
    .await;
    assert_eq!(status["state"], json!("pending"));
    let status = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::McpSignInStatus {
            sign_in: grace_sign_in,
        },
    )
    .await;
    assert_eq!(status["state"], json!("pending"));

    // An expired ticket cannot bind, but the initiating browser's session
    // cookie still binds the flow as before.
    test_support::expire_sign_in_ticket(&running, ada_sign_in).await;
    let expired = bind_request(client, &origin, ada_sign_in, Some(&ada_ticket), None).await;
    assert_eq!(expired.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(expired.headers().get("set-cookie").is_none());
    let bound = bind_request(
        client,
        &origin,
        ada_sign_in,
        Some(&ada_ticket),
        Some(&ada_cookie),
    )
    .await;
    assert_eq!(bound.status(), reqwest::StatusCode::FOUND);
    assert!(
        bound.headers().get("set-cookie").is_some(),
        "the session cookie still binds the flow"
    );

    // Grace's ticket binds once; a second use fails while the flow is still
    // pending.
    let bind = bind_request(client, &origin, grace_sign_in, Some(&grace_ticket), None).await;
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    let cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the ticketed bind sets a cookie")
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind redirects");
    let state = query_parameter(location, "state").expect("the redirect carries a state");
    let reused = bind_request(client, &origin, grace_sign_in, Some(&grace_ticket), None).await;
    assert_eq!(reused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(reused.headers().get("set-cookie").is_none());

    // A finished flow refuses a bind even with its session cookie.
    let finished = client
        .get(sign_in_callback(&running, &authorization_server))
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    let finished_bind = bind_request(
        client,
        &origin,
        grace_sign_in,
        Some(&grace_ticket),
        Some(&browser_session(&running, "Grace").await),
    )
    .await;
    assert_eq!(finished_bind.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        finished_bind.headers().get("set-cookie").is_none(),
        "a finished flow's bind sets no cookie"
    );

    ada_socket.close(None).await.unwrap();
    grace_socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_android_sign_in_bind_returns_to_the_app_on_the_finished_page() {
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);

    let bind = client
        .get(format!("{origin}/api/mcp/signin/bind"))
        .query(&[
            ("sign_in", sign_in.to_string()),
            ("ticket", ticket.clone()),
            ("app_return", "android".to_owned()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(bind.status(), reqwest::StatusCode::FOUND);
    let cookie = bind
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the ticketed bind sets a cookie")
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let location = bind
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind redirects");
    let state = query_parameter(location, "state").expect("the redirect carries a state");

    let finished = client
        .get(sign_in_callback(&running, &authorization_server))
        .query(&[
            ("code", "fake-code"),
            ("state", state.as_str()),
            ("iss", authorization_server.as_str()),
        ])
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    let csp = finished
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .expect("the Android return page states its script policy");
    assert_eq!(
        csp,
        "default-src 'none'; script-src 'sha256-cg9ECaeSiu6vOWH/X71rlNsUhmA2OHhfATF94/OQrq0='; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        "the Android return page allows only its fixed script hash"
    );
    let body = finished.text().await.unwrap();
    assert!(body.contains("finished"), "{body}");
    assert!(
        body.contains("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"),
        "the return page keeps the return link tappable on a phone: {body}"
    );
    assert!(
        body.contains("<script>window.location.assign(\"neha://auth-done\");</script>"),
        "the return script matches its CSP hash: {body}"
    );
    assert!(
        body.contains("neha://auth-done"),
        "the finished page returns to the app: {body}"
    );
    assert!(
        !body.contains(&ticket) && !body.contains(&sign_in.to_string()),
        "the finished page names neither the ticket nor the sign-in: {body}"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

/// Captures tracing events for the bind-ticket log assertion below.
mod bind_ticket_logs {
    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    pub(super) struct Captured(Arc<Mutex<Vec<Vec<String>>>>);

    struct Recorded(Vec<String>);

    impl Visit for Recorded {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_bool(&mut self, field: &Field, value: bool) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }

    impl<S: Subscriber> Layer<S> for Captured {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Recorded(vec![
                format!("level={}", event.metadata().level()),
                format!("target={}", event.metadata().target()),
            ]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }

        fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, _context: Context<'_, S>) {
            let mut record = Recorded(vec![format!("span={}", id.into_u64())]);
            attrs.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }

        fn on_record(&self, id: &Id, values: &Record<'_>, _context: Context<'_, S>) {
            let mut record = Recorded(vec![format!("span_record={}", id.into_u64())]);
            values.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    pub(super) fn capture() -> (Captured, tracing::subscriber::DefaultGuard) {
        let events = Captured::default();
        let subscriber = tracing_subscriber::registry().with(events.clone());
        let guard = tracing::subscriber::set_default(subscriber);
        (events, guard)
    }

    impl Captured {
        pub(super) fn is_empty(&self) -> bool {
            self.0.lock().unwrap().is_empty()
        }

        pub(super) fn rendered(&self) -> String {
            format!("{:?}", self.0.lock().unwrap())
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_sign_in_bind_ticket_never_reaches_the_logs() {
    let (logs, _guard) = bind_ticket_logs::capture();
    let (
        mcp_url,
        _authorization_server,
        _tokens,
        _forms,
        _calls,
        _registrations,
        mcp_task,
        as_task,
    ) = fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let wrong = "not-the-bind-ticket-000000000000000000000";

    let refused = bind_request(client, &origin, sign_in, Some(wrong), None).await;
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let accepted = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(accepted.status(), reqwest::StatusCode::FOUND);
    assert!(!logs.is_empty(), "the capture saw the request's log events");
    let rendered = logs.rendered();
    assert!(
        rendered.contains("/api/mcp/signin/bind"),
        "the capture saw the bind route's request log: {rendered}"
    );
    assert!(
        !rendered.contains(&ticket),
        "no log carries the bind ticket"
    );
    assert!(!rendered.contains(wrong), "no log carries a refused ticket");
    assert!(
        !rendered.contains(&sign_in.to_string()),
        "no log carries the sign-in id"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_cookie_and_ticket_sign_in_bind_boundaries() {
    let (
        mcp_url,
        _authorization_server,
        _tokens,
        _forms,
        _calls,
        _registrations,
        mcp_task,
        as_task,
    ) = fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let ada_cookie = browser_session(&running, "Ada").await;
    add_joined_account(&running, "Grace").await;
    let grace_cookie = browser_session(&running, "Grace").await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    // Another account's valid session cookie cannot bind Ada's flow even when
    // the request also carries Ada's valid ticket; the ticket stays unspent.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-foreign-session".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let foreign = bind_request(client, &origin, sign_in, Some(&ticket), Some(&grace_cookie)).await;
    assert_eq!(foreign.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(foreign.headers().get("set-cookie").is_none());
    let still_valid = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(
        still_valid.status(),
        reqwest::StatusCode::FOUND,
        "the refused foreign session did not spend the ticket"
    );
    assert!(still_valid.headers().get("set-cookie").is_some());

    // An invalid or expired Space session cookie does not block the ticket
    // path: the request has no valid session and binds with the ticket.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-invalid-session".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let fallback = bind_request(
        client,
        &origin,
        sign_in,
        Some(&ticket),
        Some("neha_session_not-a-token"),
    )
    .await;
    assert_eq!(fallback.status(), reqwest::StatusCode::FOUND);
    assert!(fallback.headers().get("set-cookie").is_some());

    // A session-cookie bind spends the same flow's unexpired ticket.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-session-spends".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let session_bind = bind_request(client, &origin, sign_in, None, Some(&ada_cookie)).await;
    assert_eq!(session_bind.status(), reqwest::StatusCode::FOUND);
    assert!(session_bind.headers().get("set-cookie").is_some());
    let after = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(after.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(after.headers().get("set-cookie").is_none());
    let body = after.text().await.unwrap();
    assert!(body.contains("failed"), "{body}");
    assert!(
        !body.contains(&ticket) && !body.contains(&sign_in.to_string()),
        "the failure page names neither the ticket nor the sign-in: {body}"
    );
    let status = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStatus { sign_in },
    )
    .await;
    assert_eq!(
        status["state"],
        json!("pending"),
        "a session bind alone leaves the flow pending"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_bind_ticket_requires_a_browser_origin() {
    let (
        mcp_url,
        _authorization_server,
        _tokens,
        _forms,
        _calls,
        _registrations,
        mcp_task,
        as_task,
    ) = fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-origin".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let port = running.addr.port();

    // A bare loopback alias owns no browser cookie and is refused before the
    // ticket is spent or any cookie is set.
    for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
        let refused = client
            .get(format!("http://{}/api/mcp/signin/bind", running.addr))
            .header(reqwest::header::HOST, &host)
            .query(&[("sign_in", sign_in.to_string()), ("ticket", ticket.clone())])
            .send()
            .await
            .unwrap();
        assert_eq!(
            refused.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "a loopback alias {host} is not a browser origin"
        );
        assert!(refused.headers().get("set-cookie").is_none());
        let body = refused.text().await.unwrap();
        assert!(body.contains("failed"), "{body}");
        assert!(
            !body.contains(&ticket) && !body.contains(&sign_in.to_string()),
            "the failure page names neither the ticket nor the sign-in: {body}"
        );
    }
    let accepted = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    assert_eq!(
        accepted.status(),
        reqwest::StatusCode::FOUND,
        "the alias refusals did not spend the ticket"
    );
    assert!(accepted.headers().get("set-cookie").is_some());

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_bind_app_return_is_reset_and_ignored_for_other_clients() {
    let (mcp_url, authorization_server, _tokens, _forms, _calls, _registrations, mcp_task, as_task) =
        fake_sign_in_landscape().await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    let ada_cookie = browser_session(&running, "Ada").await;
    let origin = test_support::browser_origin(&running);
    let client = no_redirect_http_client();

    // A non-android app_return value is ignored.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-web-return".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let bind = client
        .get(format!("{origin}/api/mcp/signin/bind"))
        .query(&[
            ("sign_in", sign_in.to_string()),
            ("ticket", ticket),
            ("app_return", "web".to_owned()),
        ])
        .send()
        .await
        .unwrap();
    let body = finish_browser_sign_in(client, &running, &authorization_server, bind).await;
    assert!(body.contains("finished"), "{body}");
    assert!(
        !body.contains("neha://auth-done"),
        "a non-android marker does not return to the app: {body}"
    );

    // A failed bind with app_return=android does not mark the flow.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-failed-return".to_owned()),
            url: Some(mcp_url.clone()),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let refused = client
        .get(format!("{origin}/api/mcp/signin/bind"))
        .query(&[
            ("sign_in", sign_in.to_string()),
            (
                "ticket",
                "not-the-bind-ticket-000000000000000000000".to_owned(),
            ),
            ("app_return", "android".to_owned()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(refused.headers().get("set-cookie").is_none());
    let bind = bind_request(client, &origin, sign_in, Some(&ticket), None).await;
    let body = finish_browser_sign_in(client, &running, &authorization_server, bind).await;
    assert!(body.contains("finished"), "{body}");
    assert!(
        !body.contains("neha://auth-done"),
        "a failed bind does not mark app_return: {body}"
    );

    // Re-binding the same pending flow without the marker resets app_return.
    let started = command(
        &mut socket,
        Id::new(),
        CommandCall::McpSignInStart(neha::surface::McpSignInStart {
            server: None,
            name: Some("docs-reset-return".to_owned()),
            url: Some(mcp_url),
            scope: None,
            redirect_uri: None,
        }),
    )
    .await;
    let sign_in: Id = serde_json::from_value(started["sign_in"].clone()).unwrap();
    let ticket = ticketed_bind_url(&started, &origin, sign_in);
    let first = client
        .get(format!("{origin}/api/mcp/signin/bind"))
        .query(&[
            ("sign_in", sign_in.to_string()),
            ("ticket", ticket),
            ("app_return", "android".to_owned()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), reqwest::StatusCode::FOUND);
    let rebound = bind_request(client, &origin, sign_in, None, Some(&ada_cookie)).await;
    assert_eq!(rebound.status(), reqwest::StatusCode::FOUND);
    let body = finish_browser_sign_in(client, &running, &authorization_server, rebound).await;
    assert!(body.contains("finished"), "{body}");
    assert!(
        !body.contains("neha://auth-done"),
        "a rebind without the marker resets app_return: {body}"
    );

    socket.close(None).await.unwrap();
    mcp_task.abort();
    as_task.abort();
    running.shutdown().await;
}
