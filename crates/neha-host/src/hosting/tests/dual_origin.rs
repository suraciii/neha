//! A Local Space that serves its loopback origin and one external HTTPS
//! origin through a trusted proxy, and the browser-connect ceremony on it.

use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

/// The external origin every fixture's proxy presents.
const EXTERNAL: &str = "https://pc.example.test";
/// The Host authority a request through that proxy carries.
const EXTERNAL_AUTHORITY: &str = "pc.example.test";

/// One Local deployment with remote access enabled.
struct DualFixture {
    _directory: TempDir,
    _running: RunningHosting,
    base: String,
    local_authority: String,
    local_origin: String,
    client: reqwest::Client,
}

impl DualFixture {
    async fn start() -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let ui = directory.path().join("ui");
        std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
        std::fs::write(
            ui.join("index.html"),
            format!(
                "<!doctype html><title>Neha</title><meta name=\"neha-build\" content=\"{CLIENT_RELEASE}\">"
            ),
        )
        .expect("the client entry point");
        std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let base = format!("http://{address}");
        let domain = crate::hosting::local_domain(directory.path());
        let local_authority = format!("{domain}:{}", address.port());
        let local_origin = format!("http://{local_authority}");
        let running = Hosting::start_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: domain.clone(),
                origin: local_origin.clone(),
                external_origin: Some(EXTERNAL.to_owned()),
                ui: Some(ui),
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            listener,
            neha_space::config::DeploymentMode::Local,
        )
        .await
        .expect("the Local deployment starts with an external origin");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a client");
        Self {
            _directory: directory,
            _running: running,
            base,
            local_authority,
            local_origin,
            client,
        }
    }

    /// Sends one request on the Local loopback origin.
    async fn local(
        &self,
        method: reqwest::Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> reqwest::Response {
        self.request(
            method,
            path,
            &self.local_authority,
            &self.local_origin,
            cookie,
            body,
        )
        .await
    }

    /// Sends one request through the external TLS proxy.
    async fn external(
        &self,
        method: reqwest::Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> reqwest::Response {
        self.request(method, path, EXTERNAL_AUTHORITY, EXTERNAL, cookie, body)
            .await
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        host: &str,
        origin: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .header(reqwest::header::ORIGIN, origin);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        request.send().await.expect("a response")
    }

    /// Sets up the Owner Account on the Local origin and returns its cookie.
    async fn set_up(&self) -> String {
        let setup_url = self._running.setup_url().expect("a one-time setup URL");
        let token = reqwest::Url::parse(setup_url)
            .expect("a setup URL")
            .fragment()
            .expect("a setup token")
            .to_owned();
        let setup = self
            .local(
                reqwest::Method::POST,
                "/api/host/setup",
                None,
                Some(json!({
                    "token": token,
                    "username": "Owner",
                    "password": "correct horse battery",
                })),
            )
            .await;
        let setup = expect_ok(setup).await;
        session_cookie(&setup, "neha_host")
    }
}

/// Returns the response when it succeeded, or panics with its body.
async fn expect_ok(response: reqwest::Response) -> reqwest::Response {
    let status = response.status();
    if status.is_success() {
        return response;
    }
    let body = response.text().await.unwrap_or_default();
    panic!("expected success, got {status}: {body}");
}

fn cookie_value(cookie: &str) -> &str {
    cookie.split_once('=').map_or(cookie, |(_, value)| value)
}

#[tokio::test]
async fn dual_origin_serves_both_origins_with_their_own_cookies_and_headers() {
    let fixture = DualFixture::start().await;
    let local = fixture.local(reqwest::Method::GET, "/", None, None).await;
    assert_eq!(local.status(), StatusCode::OK);
    assert!(
        local.headers().get("strict-transport-security").is_none(),
        "the loopback origin must not pin HSTS"
    );
    let policy = local
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .expect("the loopback CSP")
        .to_owned();
    assert!(policy.contains(&fixture.local_origin), "{policy}");

    let external = fixture
        .external(reqwest::Method::GET, "/", None, None)
        .await;
    assert_eq!(
        external.status(),
        StatusCode::OK,
        "the external page serves"
    );
    assert_eq!(
        external
            .headers()
            .get("strict-transport-security")
            .and_then(|value| value.to_str().ok()),
        Some("max-age=31536000")
    );
    let policy = external
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .expect("the external CSP")
        .to_owned();
    assert!(policy.contains(EXTERNAL), "{policy}");
    assert!(policy.contains("wss://pc.example.test"), "{policy}");

    // A bare loopback alias is sent to the stable browser origin, port and all.
    let address = fixture.base.trim_start_matches("http://").to_owned();
    let redirected = fixture
        .client
        .get(format!("{}/", fixture.base))
        .header(reqwest::header::HOST, &address)
        .send()
        .await
        .expect("a response");
    assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        redirected
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{}/", fixture.local_origin).as_str())
    );

    // A Host that names neither origin is refused by the deployment router.
    let foreign = fixture
        .client
        .get(format!("{}/", fixture.base))
        .header(reqwest::header::HOST, "evil.example")
        .send()
        .await
        .expect("a response");
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dual_origin_keeps_sessions_apart_and_revocation_crosses_origins() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let local_me = fixture
        .local(reqwest::Method::GET, "/api/me", Some(&local_cookie), None)
        .await;
    assert_eq!(local_me.status(), StatusCode::OK);

    // The local cookie is not a credential on the external origin: the
    // external request only ever reads `__Host-neha_host`.
    let borrowed = fixture
        .external(reqwest::Method::GET, "/api/me", Some(&local_cookie), None)
        .await;
    assert_eq!(borrowed.status(), StatusCode::UNAUTHORIZED);

    let login = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/login",
            None,
            Some(json!({"identifier": "owner", "password": "correct horse battery"})),
        )
        .await;
    let login = expect_ok(login).await;
    let cookie = login
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("__Host-neha_host="))
        .expect("the external session cookie")
        .to_owned();
    assert!(cookie.contains("; Secure"), "{cookie}");
    let external_cookie = format!("__Host-neha_host={}", cookie_value(&cookie));

    let external_me = fixture
        .external(
            reqwest::Method::GET,
            "/api/me",
            Some(&external_cookie),
            None,
        )
        .await;
    assert_eq!(external_me.status(), StatusCode::OK);
    let account: Value = external_me.json().await.expect("the account");
    assert_eq!(account["display_name"], json!("Owner"));

    // The local session lists the browser Session and ends it; the external
    // origin then refuses it at once.
    let sessions = fixture
        .local(
            reqwest::Method::GET,
            "/api/host/sessions",
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(sessions.status(), StatusCode::OK);
    let body: Value = sessions.json().await.expect("the sessions");
    let sessions = body.as_array().expect("a session list");
    assert!(
        sessions
            .iter()
            .any(|session| session["kind"] == json!("browser")),
        "{body}"
    );
    // The cookie whose request produced this listing is the current one; the
    // browser Session to revoke is the other live Session.
    let external_session = sessions
        .iter()
        .find(|session| session["kind"] == json!("browser") && session["current"] == json!(false))
        .and_then(|session| session["id"].as_str())
        .expect("the other browser Session id");
    let revoked = fixture
        .local(
            reqwest::Method::DELETE,
            &format!("/api/host/sessions/{external_session}"),
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let after = fixture
        .external(
            reqwest::Method::GET,
            "/api/me",
            Some(&external_cookie),
            None,
        )
        .await;
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn browser_connect_ceremony_delivers_one_browser_session() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;

    let pair = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/connect/pair",
            Some(&local_cookie),
            Some(json!({})),
        )
        .await;
    let pair = expect_ok(pair).await;
    let pair: Value = pair.json().await.expect("the pairing");
    let nonce = pair["nonce"].as_str().expect("a nonce").to_owned();
    let connect_url = pair["connect_url"].as_str().expect("a URL").to_owned();
    assert!(
        connect_url.starts_with(&format!("{EXTERNAL}/connect?pair=")),
        "{connect_url}"
    );

    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({"pair": nonce})),
        )
        .await;
    let start = expect_ok(start).await;
    let raw_binding = start
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("__Secure-neha_connect="))
        .expect("the binding cookie")
        .to_owned();
    assert!(raw_binding.contains("HttpOnly"), "{raw_binding}");
    assert!(raw_binding.contains("; Secure"), "{raw_binding}");
    assert!(
        raw_binding.contains("Path=/api/host/connect"),
        "{raw_binding}"
    );
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();
    assert_eq!(started["interval"], json!(2));

    let waiting = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(waiting.status(), StatusCode::OK);
    let waiting: Value = waiting.json().await.expect("the pairing state");
    assert_eq!(waiting["state"], json!("waiting"));
    assert_eq!(waiting["client"], json!("Browser"));
    assert_eq!(
        waiting["code"],
        json!(format!("{}-{}", &code[..4], &code[4..]))
    );

    let approved = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    let _approved = expect_ok(approved).await;

    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    let polled = expect_ok(polled).await;
    let host_cookie = session_cookie(&polled, "__Host-neha_host");
    assert!(
        polled
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Secure-neha_connect=;")),
        "the binding cookie is cleared once the Session is delivered"
    );
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("approved"));
    assert_eq!(polled["account"]["display_name"], json!("Owner"));

    // The delivered cookie is the Session: it reaches the Space API on the
    // external origin, and the binding cookie is single use.
    let me = fixture
        .external(reqwest::Method::GET, "/api/me", Some(&host_cookie), None)
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let replay = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(replay.status(), StatusCode::NOT_FOUND);

    // The desktop dialog ends with the request approved.
    let done = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(done.status(), StatusCode::OK);
    let done: Value = done.json().await.expect("the pairing state");
    assert_eq!(done["state"], json!("approved"));
}

#[tokio::test]
async fn browser_connect_denies_expires_and_keeps_unpaired_requests_out_of_the_dialog() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;

    // A phone that started without a computer's nonce never appears in any
    // dialog: the desktop only observes the nonce it created.
    let pair = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/connect/pair",
            Some(&local_cookie),
            Some(json!({})),
        )
        .await;
    assert_eq!(pair.status(), StatusCode::OK);
    let pair: Value = pair.json().await.expect("the pairing");
    let nonce = pair["nonce"].as_str().expect("a nonce").to_owned();
    let unrelated = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({})),
        )
        .await;
    let unrelated = expect_ok(unrelated).await;
    let unrelated: Value = unrelated.json().await.expect("the started request");
    let unrelated_code = unrelated["code"].as_str().expect("a code").to_owned();
    let idle = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(idle.status(), StatusCode::OK);
    let idle: Value = idle.json().await.expect("the pairing state");
    assert_eq!(idle["state"], json!("idle"));

    // The unpaired request is still approvable by its typed code.
    let preview = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/preview",
            Some(&local_cookie),
            Some(json!({"code": unrelated_code})),
        )
        .await;
    let preview = expect_ok(preview).await;
    let preview: Value = preview.json().await.expect("the preview");
    assert_eq!(preview["client"], json!("Browser"));
    let denied = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/deny",
            Some(&local_cookie),
            Some(json!({"code": unrelated_code})),
        )
        .await;
    assert_eq!(denied.status(), StatusCode::NO_CONTENT);

    // A denied request's phone learns the decision from its own binding.
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({})),
        )
        .await;
    assert_eq!(start.status(), StatusCode::OK);
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();
    let denied = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/deny",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(denied.status(), StatusCode::NO_CONTENT);
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(polled.status(), StatusCode::OK);
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("denied"));
}

#[tokio::test]
async fn a_wrong_binding_secret_cannot_poll_a_browser_connect() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({})),
        )
        .await;
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();
    let approved = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let forged = format!("__Secure-neha_connect={device}.{}", "A".repeat(43));
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&forged),
            None,
        )
        .await;
    assert_eq!(polled.status(), StatusCode::NOT_FOUND);
    // Another device's binding cannot poll this one either.
    let other = format!(
        "__Secure-neha_connect={}.{}",
        "A".repeat(22),
        "B".repeat(43)
    );
    let polled_device = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&other),
            None,
        )
        .await;
    assert_eq!(polled_device.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_external_origin_cannot_reach_the_local_computer_ticket() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let login = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/login",
            None,
            Some(json!({"identifier": "owner", "password": "correct horse battery"})),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let external_cookie = session_cookie(&login, "__Host-neha_host");

    let refused = fixture
        .external(
            reqwest::Method::POST,
            "/api/computer/ticket",
            Some(&external_cookie),
            None,
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let body: Value = refused.json().await.expect("the refusal");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("Space's machine")),
        "{body}"
    );

    // The loopback origin on this machine still gets its ticket.
    let allowed = fixture
        .local(
            reqwest::Method::POST,
            "/api/computer/ticket",
            Some(&local_cookie),
            None,
        )
        .await;
    let _allowed = expect_ok(allowed).await;
}

#[tokio::test]
async fn a_cross_site_origin_is_refused_on_either_origin() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let local_host = fixture.local_authority.clone();
    let crossed = fixture
        .client
        .post(format!("{}/api/host/connect/pair", fixture.base))
        .header(reqwest::header::HOST, &local_host)
        .header(reqwest::header::ORIGIN, "https://attacker.example")
        .header(reqwest::header::COOKIE, &local_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(crossed.status(), StatusCode::FORBIDDEN);

    // On the external origin the request needs that origin's own cookie; with
    // it, a cross-site Origin is still refused.
    let login = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/login",
            None,
            Some(json!({"identifier": "owner", "password": "correct horse battery"})),
        )
        .await;
    let login = expect_ok(login).await;
    let external_cookie = session_cookie(&login, "__Host-neha_host");
    let crossed = fixture
        .client
        .post(format!("{}/api/host/connect/pair", fixture.base))
        .header(reqwest::header::HOST, EXTERNAL_AUTHORITY)
        .header(reqwest::header::ORIGIN, "https://attacker.example")
        .header(reqwest::header::COOKIE, &external_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(crossed.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn config_reports_the_external_origin_and_deployment_mode() {
    let fixture = DualFixture::start().await;
    let _local_cookie = fixture.set_up().await;
    let config = fixture
        .local(reqwest::Method::GET, "/api/host/config", None, None)
        .await;
    assert_eq!(config.status(), StatusCode::OK);
    let config: Value = config.json().await.expect("the config");
    assert_eq!(config["external_origin"], json!(EXTERNAL));
    assert_eq!(config["deployment_mode"], json!("local"));
    assert_eq!(config["connect_enabled"], json!(true));
    assert_eq!(config["root_origin"], json!(fixture.local_origin));

    // A remote client reads its own origin, never the loopback listener.
    let external_config = fixture
        .external(reqwest::Method::GET, "/api/host/config", None, None)
        .await;
    assert_eq!(external_config.status(), StatusCode::OK);
    let external_config: Value = external_config.json().await.expect("the config");
    assert_eq!(external_config["root_origin"], json!(EXTERNAL));
    assert_eq!(external_config["origin"], json!(EXTERNAL));
    assert_eq!(external_config["external_origin"], json!(EXTERNAL));

    // A link meant to be shared names the origin another device can reach.
    let login = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/login",
            None,
            Some(json!({"identifier": "owner", "password": "correct horse battery"})),
        )
        .await;
    let login = expect_ok(login).await;
    let external_cookie = session_cookie(&login, "__Host-neha_host");
    let invitation = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/invitations",
            Some(&external_cookie),
            Some(json!({"quota": 1})),
        )
        .await;
    assert_eq!(
        invitation.status(),
        StatusCode::OK,
        "{}",
        invitation.text().await.unwrap()
    );
    let invitation: Value = invitation.json().await.expect("the invitation");
    assert!(
        invitation["url"]
            .as_str()
            .is_some_and(|url| url.starts_with(&format!("{EXTERNAL}/invite#"))),
        "{invitation}"
    );
}

#[tokio::test]
async fn a_passkey_ceremony_uses_the_origin_the_browser_reached() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let loopback = cp
        .passkeys(&host_headers(&fixture.local_authority))
        .expect("loopback passkeys");
    let external = cp
        .passkeys(&host_headers(EXTERNAL_AUTHORITY))
        .expect("external passkeys");
    assert!(
        !std::ptr::eq(loopback, external),
        "each origin runs under its own RP ID"
    );
    assert!(std::ptr::eq(
        cp.passkeys(&host_headers(&fixture.local_authority))
            .expect("loopback passkeys"),
        loopback
    ));
}

fn host_headers(host: &str) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        axum::http::HeaderValue::from_str(host).expect("a host header"),
    );
    headers
}

#[tokio::test]
async fn a_spent_nonce_and_a_denied_request_cannot_settle_another_pair() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let pair = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/connect/pair",
            Some(&local_cookie),
            Some(json!({})),
        )
        .await;
    let pair = expect_ok(pair).await;
    let pair: Value = pair.json().await.expect("the pairing");
    let nonce = pair["nonce"].as_str().expect("a nonce").to_owned();

    let start = |pair: Value| {
        let fixture = &fixture;
        async move {
            let response = fixture
                .external(
                    reqwest::Method::POST,
                    "/api/host/connect/start",
                    None,
                    Some(pair),
                )
                .await;
            let response = expect_ok(response).await;
            let binding = session_cookie(&response, "__Secure-neha_connect");
            let started: Value = response.json().await.expect("the started request");
            (binding, started)
        }
    };
    let (first_binding, first) = start(json!({"pair": nonce})).await;
    let first_device = first["device"].as_str().expect("a device").to_owned();
    let first_code = first["code"].as_str().expect("a code").to_owned();
    // A second phone reuses the spent nonce: it gets its own code, but the
    // dialog keeps naming the first phone.
    let (_second_binding, second) = start(json!({"pair": nonce})).await;
    let second_code = second["code"].as_str().expect("a code").to_owned();
    let state = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    let state = expect_ok(state).await;
    let state: Value = state.json().await.expect("the pairing state");
    assert_eq!(state["state"], json!("waiting"));
    assert_eq!(
        state["code"],
        json!(format!("{}-{}", &first_code[..4], &first_code[4..]))
    );

    // Approving the second phone by code does not settle the first dialog.
    let approved = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&local_cookie),
            Some(json!({"code": second_code})),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let state = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    let state = expect_ok(state).await;
    let state: Value = state.json().await.expect("the pairing state");
    assert_eq!(state["state"], json!("waiting"));

    // Denying the first phone settles it; a later approval cannot revive it.
    let denied = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/deny",
            Some(&local_cookie),
            Some(json!({"code": first_code})),
        )
        .await;
    assert_eq!(denied.status(), StatusCode::NO_CONTENT);
    let revived = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&local_cookie),
            Some(json!({"code": first_code})),
        )
        .await;
    assert_eq!(revived.status(), StatusCode::NOT_FOUND);
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{first_device}/poll"),
            Some(&first_binding),
            None,
        )
        .await;
    let polled = expect_ok(polled).await;
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("denied"));
}

#[tokio::test]
async fn a_single_origin_space_settings_answer_names_no_loopback_url() {
    let fixture = DualFixture::start().await;
    let _ = fixture.set_up().await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space")
        .expect("an open default Space");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open Space");
    let server = &runtime.server;
    let owner = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let settings =
        super::execute_test_command(server, &owner, neha::surface::CommandCall::SpaceSettings)
            .await
            .expect("the Space settings");
    assert_eq!(
        settings["your_spaces_url"],
        serde_json::Value::Null,
        "a SingleOrigin Space has no separate root to name"
    );
    assert!(
        settings["space_name"]
            .as_str()
            .is_some_and(|name| !name.is_empty()),
        "{settings}"
    );
}
