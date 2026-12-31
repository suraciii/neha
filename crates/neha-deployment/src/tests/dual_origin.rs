//! A Local Space that serves its loopback origin and one external HTTPS
//! origin through a trusted proxy, and the browser-connect ceremony on it.

use std::net::IpAddr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;

/// The external origin every fixture's proxy presents.
const EXTERNAL: &str = "https://pc.example.test";
/// The Host authority a request through that proxy carries.
const EXTERNAL_AUTHORITY: &str = "pc.example.test";

/// One Local deployment with remote access enabled.
struct DualFixture {
    client: reqwest::Client,
    _running: RunningHosting,
    base: String,
    domain: String,
    local_authority: String,
    local_origin: String,
    _directory: TestTempDir,
}

impl DualFixture {
    async fn shutdown(self) {
        drop(self.client);
        self._running.shutdown().await;
        drop(self._directory);
    }

    async fn start() -> Self {
        let directory = TestTempDir::new();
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
        let domain = crate::local_domain(directory.path());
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
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");
        Self {
            _directory: directory,
            _running: running,
            base,
            domain,
            local_authority,
            local_origin,
            client,
        }
    }

    /// Starts the same Dual-Origin Local deployment, distributing installers.
    async fn start_with_downloads(downloads: neha_host::client_downloads::ClientDownloads) -> Self {
        let directory = TestTempDir::new();
        let ui = directory.path().join("ui");
        std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>")
            .expect("the client entry point");
        std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let base = format!("http://{address}");
        let domain = crate::local_domain(directory.path());
        let local_authority = format!("{domain}:{}", address.port());
        let local_origin = format!("http://{local_authority}");
        let running = Hosting::start_for_test_with_client_downloads(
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
            downloads,
        )
        .await
        .expect("the Local deployment starts with an external origin");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");
        Self {
            _running: running,
            base,
            domain,
            local_authority,
            local_origin,
            client,
            _directory: directory,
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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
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
    assert_eq!(preview["invitation"], json!(false));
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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
}

/// A Dual-Origin Local deployment that distributes installers must hand every
/// page an origin a reader can actually reach: the loopback listener reaches
/// only this machine, so both the Control Plane's answer and a Space page's
/// bootstrap name the external HTTPS origin.
#[tokio::test]
async fn a_dual_origin_deployment_hands_out_reachable_download_links() {
    let installers = tempfile::tempdir().expect("an installers directory");
    std::fs::write(installers.path().join("Neha-2026.12.1-release.apk"), b"apk").expect("an asset");
    let downloads = neha_host::client_downloads::ClientDownloads::from_plan(
        neha::client_downloads::ClientDownloadsPlan::Hosted {
            dir: installers.path().to_path_buf(),
        },
    );
    let fixture = DualFixture::start_with_downloads(downloads).await;
    // The bootstrap answers only once the deployment has an Account, as the
    // Control Plane's own config test does.
    let _cookie = fixture.set_up().await;

    // The Control Plane already resolves the request's own origin.
    let external_config = fixture
        .external(reqwest::Method::GET, "/api/host/config", None, None)
        .await;
    assert_eq!(external_config.status(), StatusCode::OK);
    let external_config: Value = external_config.json().await.expect("the config");
    assert_eq!(
        external_config["client_downloads"]["android_apk"],
        format!("{EXTERNAL}/downloads/Neha-2026.12.1-release.apk"),
        "a reader on the external origin is handed that origin"
    );

    // A Space page reads only its bootstrap, so that answer must agree.
    let bootstrap = fixture
        .external(reqwest::Method::GET, "/api/space/bootstrap", None, None)
        .await;
    assert_eq!(bootstrap.status(), StatusCode::OK);
    let bootstrap: Value = bootstrap.json().await.expect("the bootstrap");
    assert_eq!(
        bootstrap["client_downloads"]["android_apk"],
        format!("{EXTERNAL}/downloads/Neha-2026.12.1-release.apk"),
        "a Space page never names this machine's loopback listener"
    );
    assert!(
        !bootstrap["client_downloads"]
            .to_string()
            .contains("127.0.0.1"),
        "no download link may point at the loopback listener: {bootstrap}"
    );
    fixture.shutdown().await;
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
    assert_eq!(config["domain"], json!(fixture.domain));
    assert!(config.get("origin").is_none());
    assert!(config.get("mode").is_none());
    assert!(config.get("email_verification").is_none());

    // A remote client reads its own origin, never the loopback listener.
    let external_config = fixture
        .external(reqwest::Method::GET, "/api/host/config", None, None)
        .await;
    assert_eq!(external_config.status(), StatusCode::OK);
    let external_config: Value = external_config.json().await.expect("the config");
    assert_eq!(external_config["root_origin"], json!(EXTERNAL));
    assert_eq!(external_config["external_origin"], json!(EXTERNAL));
    assert_eq!(external_config["domain"], json!(EXTERNAL_AUTHORITY));
    assert!(external_config.get("origin").is_none());
    assert!(external_config.get("mode").is_none());
    assert!(external_config.get("email_verification").is_none());
    assert!(
        !external_config["domain"]
            .as_str()
            .expect("the external domain")
            .contains(".localhost"),
        "an external answer must not name this machine's loopback host: {external_config}"
    );
    let loopback_port = fixture.base.rsplit_once(':').expect("a port").1;
    assert!(
        !external_config
            .to_string()
            .contains(&format!(":{loopback_port}")),
        "an external answer must not name this machine's listener port: {external_config}"
    );

    // Unauthenticated Space bootstrap follows the request's resolved origin
    // and never leaks the loopback origin or tenant details externally.
    let local_bootstrap = fixture
        .local(reqwest::Method::GET, "/api/space/bootstrap", None, None)
        .await;
    assert_eq!(local_bootstrap.status(), StatusCode::OK);
    assert_eq!(
        local_bootstrap
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        local_bootstrap.json::<Value>().await.expect("bootstrap"),
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "local",
            "direct_invitations": false,
            "public_pages_enabled": false,
            "document_preview": neha_computer::document_preview_available(),
            // A test deployment resolves the same default a development build
            // does: the official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "root_origin": fixture.local_origin,
            // The Webhook capability describes the Space, not the request's
            // origin: the loopback page still learns the external ingress.
            "webhook_reachability": "relay",
            "webhook_base_origin": EXTERNAL,
        })
    );

    let external_bootstrap = fixture
        .external(reqwest::Method::GET, "/api/space/bootstrap", None, None)
        .await;
    assert_eq!(external_bootstrap.status(), StatusCode::OK);
    assert_eq!(
        external_bootstrap
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert!(
        external_bootstrap
            .headers()
            .contains_key(reqwest::header::STRICT_TRANSPORT_SECURITY)
    );
    let external_bootstrap: Value = external_bootstrap.json().await.expect("external bootstrap");
    assert_eq!(
        external_bootstrap,
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "local",
            "direct_invitations": false,
            "public_pages_enabled": false,
            "document_preview": neha_computer::document_preview_available(),
            // A test deployment resolves the same default a development build
            // does: the official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "root_origin": EXTERNAL,
            "webhook_reachability": "relay",
            "webhook_base_origin": EXTERNAL,
        })
    );
    assert!(
        !external_bootstrap.to_string().contains(".localhost")
            && !external_bootstrap
                .to_string()
                .contains(&format!(":{loopback_port}")),
        "an external bootstrap answer must not leak loopback details: {external_bootstrap}"
    );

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
    fixture.shutdown().await;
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
    fixture.shutdown().await;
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
    let (second_binding, second) = start(json!({"pair": nonce})).await;
    let second_device = second["device"].as_str().expect("a device").to_owned();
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
    // The second phone's stored nonce must not settle the first phone's
    // request: it may only exchange its own approval.
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{second_device}/poll"),
            Some(&second_binding),
            None,
        )
        .await;
    let polled = expect_ok(polled).await;
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("approved"));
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
    fixture.shutdown().await;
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
        .read()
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
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_device_login_answers_with_the_origin_the_request_reached() {
    let fixture = DualFixture::start().await;
    let _ = fixture.set_up().await;
    let started = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/devices/login",
            None,
            Some(json!({
                "client": "Remote CLI",
                "token_hash": URL_SAFE_NO_PAD.encode([51_u8; 32]),
                "poll_hash": URL_SAFE_NO_PAD.encode([52_u8; 32]),
            })),
        )
        .await;
    let started = expect_ok(started).await;
    let started: Value = started.json().await.expect("the device login");
    let verification = started["verification_url"]
        .as_str()
        .expect("a verification URL");
    assert!(
        verification.starts_with(&format!("{EXTERNAL}/device?code=")),
        "the remote command line must receive the origin its request reached: {verification}"
    );
    assert!(
        !verification.contains(".localhost"),
        "the loopback hostname leaked: {verification}"
    );
    let loopback_port = fixture.base.rsplit_once(':').expect("a port").1;
    assert!(
        !verification.contains(&format!(":{loopback_port}")),
        "the loopback listener port leaked: {verification}"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_loopback_external_origin_is_refused_at_startup() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let domain = crate::local_domain(directory.path());
    let candidates = [
        "https://localhost:7337".to_owned(),
        "https://localhost.:7337".to_owned(),
        "https://127.0.0.1:7337".to_owned(),
        "https://0.0.0.0:7337".to_owned(),
        "https://[::]:7337".to_owned(),
        "https://[::ffff:127.0.0.1]:7337".to_owned(),
        "https://a.b.localhost:7337".to_owned(),
        format!("https://{domain}:7337"),
        format!("https://{domain}.:7337"),
    ];
    for candidate in candidates {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let port = listener.local_addr().expect("an address").port();
        let result = Hosting::start_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: domain.clone(),
                origin: format!("http://{domain}:{port}"),
                external_origin: Some(candidate.clone()),
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            listener,
            neha_space::config::DeploymentMode::Local,
        )
        .await;
        let error = match result {
            Ok(_) => panic!("{candidate} must be refused as a loopback external origin"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(
            message.contains("external origin") && message.contains("public host"),
            "{candidate}: {message}"
        );
    }
}

#[tokio::test]
async fn an_unspecified_deployment_origin_is_refused_at_startup() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let port = listener.local_addr().expect("an address").port();
    let result = Hosting::start_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "0.0.0.0".to_owned(),
            origin: format!("http://0.0.0.0:{port}"),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_space::config::DeploymentMode::Local,
    )
    .await;
    let error = match result {
        Ok(_) => panic!("a wildcard deployment origin must be refused"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("loopback development listener"),
        "{error}"
    );
}

#[tokio::test]
async fn more_than_twenty_accounts_can_open_pairing_nonces() {
    let fixture = DualFixture::start().await;
    let _ = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;
    // The pairing budget is per Account; a deployment-wide key cap must not
    // turn the twenty-first different Account away.
    for index in 0..=20 {
        let account = cp
            .store()
            .create_local_account(&format!("pair{index}"), "Pair", "hash", false, 0)
            .await
            .expect("an account");
        cp.create_connect_pair(account.id, EXTERNAL)
            .await
            .unwrap_or_else(|error| panic!("account {index} was rate limited: {error}"));
    }
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_decided_browser_code_cannot_be_previewed() {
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
    let start = expect_ok(start).await;
    let started: Value = start.json().await.expect("the started request");
    let code = started["code"].as_str().expect("a code").to_owned();
    let preview = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/preview",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let denied = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/deny",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(denied.status(), StatusCode::NO_CONTENT);
    let denied_preview = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/preview",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(
        denied_preview.status(),
        StatusCode::NOT_FOUND,
        "a denied code is settled and cannot be previewed"
    );

    // An approved code that the phone has not polled yet is settled too.
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({})),
        )
        .await;
    let start = expect_ok(start).await;
    let second_binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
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
    let approved_preview = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/preview",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(
        approved_preview.status(),
        StatusCode::NOT_FOUND,
        "an approved code is settled and cannot be previewed"
    );
    // The phone still exchanges its binding after the preview refusal.
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!(
                "/api/host/connect/{}/poll",
                started["device"].as_str().expect("a device")
            ),
            Some(&second_binding),
            None,
        )
        .await;
    let polled = expect_ok(polled).await;
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("approved"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_approval_while_the_start_is_answering_never_expires_the_pair() {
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
    // The phone's start pauses after binding the nonce but before it answers,
    // which is the window a desktop approval can land in.
    let pause = fixture
        ._running
        .hosting
        .cp
        .pause_connect_bind_for_test(&nonce);
    let start = async {
        let response = fixture
            .external(
                reqwest::Method::POST,
                "/api/host/connect/start",
                None,
                Some(json!({"pair": nonce})),
            )
            .await;
        let response = expect_ok(response).await;
        let binding = session_cookie(&response, "__Secure-neha_connect");
        let started: Value = response.json().await.expect("the started request");
        (binding, started)
    };
    let desktop = async {
        pause.reached().await;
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
        let code = state["code"].as_str().expect("a code").to_owned();
        let approved = fixture
            .local(
                reqwest::Method::POST,
                "/api/host/devices/approve",
                Some(&local_cookie),
                Some(json!({"code": code})),
            )
            .await;
        assert_eq!(approved.status(), StatusCode::OK);
        pause.release();
    };
    let ((binding, started), ()) = tokio::join!(start, desktop);
    let device = started["device"].as_str().expect("a device").to_owned();
    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    let polled = expect_ok(polled).await;
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("approved"));
    // The desktop dialog reports the decision instead of reading its request
    // as expired.
    let done = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    let done = expect_ok(done).await;
    let done: Value = done.json().await.expect("the pairing state");
    assert_eq!(done["state"], json!("approved"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_decided_browser_code_spends_its_approval_budget() {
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
    let start = expect_ok(start).await;
    let started: Value = start.json().await.expect("the started request");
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
    // A settled code is a wrong guess: each approval attempt spends its slot
    // instead of earning a refund.
    for attempt in 0..neha_space::identity::MAX_PAIR_ATTEMPTS {
        let refused = fixture
            .local(
                reqwest::Method::POST,
                "/api/host/devices/approve",
                Some(&local_cookie),
                Some(json!({"code": code})),
            )
            .await;
        assert_eq!(
            refused.status(),
            StatusCode::NOT_FOUND,
            "attempt {attempt} of a decided code"
        );
    }
    let limited = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&local_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_disabled_account_clears_the_approved_connect_and_its_cookie() {
    let fixture = DualFixture::start().await;
    let _ = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;
    let member = cp
        .store()
        .create_local_account("member", "Member", "unused-password-hash", false, 0)
        .await
        .expect("a member Account");
    let token = cp
        .issue_host_session(member.id, "browser", "")
        .await
        .expect("a member Session");
    let member_cookie = cp.session_cookie(&host_headers(&fixture.local_authority), &token);
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({})),
        )
        .await;
    let start = expect_ok(start).await;
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();
    let approved = fixture
        .local(
            reqwest::Method::POST,
            "/api/host/devices/approve",
            Some(&member_cookie),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    cp.store()
        .disable_account(member.id)
        .await
        .expect("the Account is disabled");

    let polled = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(polled.status(), StatusCode::FORBIDDEN);
    assert!(
        polled
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(
                |value| value.starts_with("__Secure-neha_connect=;") && value.contains("Max-Age=0")
            ),
        "a terminal exchange refusal must clear the binding cookie"
    );
    // The settled request leaves no code index or pending reservation behind.
    let digest = URL_SAFE_NO_PAD.encode(neha_host::store::hash_token(
        &neha_space::identity::normalize_code(&code),
    ));
    assert!(
        cp.auth_state
            .get("hosting-connect-code", &digest)
            .await
            .expect("the auth state")
            .is_none(),
        "the disabled exchange must clear the code index"
    );
    assert!(
        cp.auth_state
            .get("hosting-connect-source", &digest)
            .await
            .expect("the auth state")
            .is_none(),
        "the disabled exchange must release the pending reservation"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_passkey_challenge_cannot_be_used_on_the_other_origin() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let loopback = cp
        .passkeys(&host_headers(&fixture.local_authority))
        .expect("loopback passkeys");
    let external = cp
        .passkeys(&host_headers(EXTERNAL_AUTHORITY))
        .expect("external passkeys");
    let account = neha_host::passkey::Principal {
        id: Id::new(),
        display_name: "Owner".to_owned(),
    };
    let client = neha_space::identity::SessionClient::new("browser", "Safari");
    let (challenge, _) = loopback
        .start_registration(&account, &client, &[])
        .await
        .expect("a loopback challenge");
    assert!(
        loopback.peek(&challenge).await.is_some(),
        "the origin that created the challenge reads it"
    );
    assert!(
        external.peek(&challenge).await.is_none(),
        "the external origin must not read a loopback challenge"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_host_session_cookie_follows_the_public_origin_without_a_host_header() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .expect("the host store");
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "pc.example.test".to_owned(),
            origin: "https://pc.example.test".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let cookie = hosting
        .cp
        .session_cookie(&axum::http::HeaderMap::new(), "token");
    assert!(
        cookie.starts_with("__Host-neha_host=token"),
        "the name follows the public origin: {cookie}"
    );
    assert!(cookie.contains("; Secure"), "{cookie}");
    let cleared = hosting
        .cp
        .clear_session_cookie(&axum::http::HeaderMap::new());
    assert!(cleared.starts_with("__Host-neha_host=;"), "{cleared}");
    assert!(cleared.contains("; Secure"), "{cleared}");
}

/// Asserts a failed start left no discoverable browser-connect record.
async fn assert_no_connect_records(cp: &neha_host::control_plane::ControlPlane) {
    for kind in [
        "hosting-connect-device",
        "hosting-connect-code",
        "hosting-connect-source",
    ] {
        let entries = cp
            .auth_state
            .entries(kind)
            .await
            .expect("the connect state");
        assert!(
            entries.is_empty(),
            "{kind} still holds {} record(s)",
            entries.len()
        );
    }
}

/// Returns the one Account the fixture set up.
async fn owner_id(cp: &neha_host::control_plane::ControlPlane) -> Id {
    cp.store()
        .all_accounts()
        .await
        .expect("the accounts")
        .first()
        .expect("the Owner")
        .id
}

/// Marks one pending browser request approved without recording a pair
/// decision, so a test can drive the exchange's own decision ordering.
async fn approve_device_directly(
    cp: &neha_host::control_plane::ControlPlane,
    device: &str,
    account: Id,
) {
    let stored = cp
        .auth_state
        .get("hosting-connect-device", device)
        .await
        .expect("the connect state")
        .expect("the pending request");
    let mut request: Value = serde_json::from_slice(&stored).expect("the request");
    request["state"] = json!({"approved": {"account_id": account.to_string()}});
    let expires_at = request["expires_at"].as_i64().expect("an expiry");
    let value = serde_json::to_vec(&request).expect("the request");
    cp.auth_state
        .put("hosting-connect-device", device, value, expires_at)
        .await
        .expect("the approved request");
}

#[tokio::test]
async fn a_pair_status_read_racing_the_exchange_reports_the_decision() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;
    let owner = owner_id(cp).await;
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
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({"pair": nonce})),
        )
        .await;
    let start = expect_ok(start).await;
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    approve_device_directly(cp, &device, owner).await;
    // Hold the desktop's read after it loaded the nonce but before it loaded
    // the phone's request, then let the whole exchange finish underneath it.
    let pause = cp.pause_connect_status_for_test(&nonce);
    let status = async {
        let response = fixture
            .local(
                reqwest::Method::GET,
                &format!("/api/host/connect/pair/{nonce}"),
                Some(&local_cookie),
                None,
            )
            .await;
        let response = expect_ok(response).await;
        response.json::<Value>().await.expect("the pairing state")
    };
    let exchange = async {
        pause.reached().await;
        let response = fixture
            .external(
                reqwest::Method::POST,
                &format!("/api/host/connect/{device}/poll"),
                Some(&binding),
                None,
            )
            .await;
        let response = expect_ok(response).await;
        let polled: Value = response.json().await.expect("the poll answer");
        pause.release();
        polled
    };
    let (state, polled) = tokio::join!(status, exchange);
    assert_eq!(polled["status"], json!("approved"));
    assert_eq!(
        state["state"],
        json!("approved"),
        "a status read racing the exchange must report the decision, not expired"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_global_reservation_refunds_the_pending_slot() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let pair = cp
        .create_connect_pair(Id::new(), EXTERNAL)
        .await
        .expect("a pairing");
    let source = IpAddr::from([127, 0, 0, 31]);
    neha_host::control_plane::connect::fail_next_connect_global_reservation_for_test(&pair.nonce);
    let error = match cp
        .start_browser_connect(source, "Browser", Some(&pair.nonce))
        .await
    {
        Ok(_) => panic!("the injected reservation error must fail the start"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("unavailable"), "{error}");
    assert_no_connect_records(cp).await;
    // The per-source pending slot came back: one source may hold two.
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the first pending slot");
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the refunded pending slot");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_device_write_leaves_no_connect_records_and_refunds() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let pair = cp
        .create_connect_pair(Id::new(), EXTERNAL)
        .await
        .expect("a pairing");
    let source = IpAddr::from([127, 0, 0, 32]);
    neha_host::control_plane::connect::fail_next_connect_write_for_test(
        &pair.nonce,
        "hosting-connect-device",
    );
    let error = match cp
        .start_browser_connect(source, "Browser", Some(&pair.nonce))
        .await
    {
        Ok(_) => panic!("the injected device write must fail the start"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("unavailable"), "{error}");
    assert_no_connect_records(cp).await;
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the first pending slot");
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the refunded pending slot");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_code_write_removes_the_device_record_and_refunds() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let pair = cp
        .create_connect_pair(Id::new(), EXTERNAL)
        .await
        .expect("a pairing");
    let source = IpAddr::from([127, 0, 0, 33]);
    neha_host::control_plane::connect::fail_next_connect_write_for_test(
        &pair.nonce,
        "hosting-connect-code",
    );
    match cp
        .start_browser_connect(source, "Browser", Some(&pair.nonce))
        .await
    {
        Ok(_) => panic!("the injected code write must fail the start"),
        Err(error) => assert!(error.to_string().contains("unavailable"), "{error}"),
    }
    assert_no_connect_records(cp).await;
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the first pending slot");
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the refunded pending slot");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_source_write_removes_the_device_and_code_records_and_refunds() {
    let fixture = DualFixture::start().await;
    let cp = &fixture._running.hosting.cp;
    let pair = cp
        .create_connect_pair(Id::new(), EXTERNAL)
        .await
        .expect("a pairing");
    let source = IpAddr::from([127, 0, 0, 34]);
    neha_host::control_plane::connect::fail_next_connect_write_for_test(
        &pair.nonce,
        "hosting-connect-source",
    );
    match cp
        .start_browser_connect(source, "Browser", Some(&pair.nonce))
        .await
    {
        Ok(_) => panic!("the injected source write must fail the start"),
        Err(error) => assert!(error.to_string().contains("unavailable"), "{error}"),
    }
    assert_no_connect_records(cp).await;
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the first pending slot");
    cp.start_browser_connect(source, "Browser", None)
        .await
        .expect("the refunded pending slot");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_transient_account_lookup_failure_leaves_the_approved_request_for_retry() {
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
    let start = expect_ok(start).await;
    let binding = session_cookie(&start, "__Secure-neha_connect");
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
    // A failed Account lookup happens before the request is consumed, so the
    // phone may poll again with the same binding.
    neha_host::control_plane::connect::fail_next_connect_account_lookup_for_test(&device);
    let failed = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !failed
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Secure-neha_connect=;")),
        "a transient lookup failure must keep the binding"
    );
    let retried = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    let retried = expect_ok(retried).await;
    let retried: Value = retried.json().await.expect("the poll answer");
    assert_eq!(retried["status"], json!("approved"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_session_write_cleans_up_and_keeps_the_pair_approved() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;
    let owner = owner_id(cp).await;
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
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({"pair": nonce})),
        )
        .await;
    let start = expect_ok(start).await;
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    approve_device_directly(cp, &device, owner).await;
    neha_host::control_plane::connect::fail_next_connect_session_create_for_test(&device);
    let failed = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(
        failed.status(),
        StatusCode::NOT_FOUND,
        "the consumed request answers terminally"
    );
    assert!(
        failed
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Secure-neha_connect=;")),
        "the failed exchange must clear the binding cookie"
    );
    assert_no_connect_records(cp).await;
    // The decision was recorded before consumption, so the desktop dialog
    // reports it rather than reading the request as expired.
    let done = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    let done = expect_ok(done).await;
    let done: Value = done.json().await.expect("the pairing state");
    assert_eq!(done["state"], json!("approved"));
    // A retried poll finds the request gone and drops the binding.
    let retried = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(retried.status(), StatusCode::NOT_FOUND);
    assert!(
        retried
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Secure-neha_connect=;"))
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_failed_pair_decision_write_leaves_the_request_for_a_retry() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let cp = &fixture._running.hosting.cp;
    let owner = owner_id(cp).await;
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
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({"pair": nonce})),
        )
        .await;
    let start = expect_ok(start).await;
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    approve_device_directly(cp, &device, owner).await;
    neha_host::control_plane::connect::fail_next_connect_pair_decision_for_test(&nonce);
    let failed = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !failed
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Secure-neha_connect=;")),
        "a failed decision write must keep the binding for the retry"
    );
    assert!(
        cp.auth_state
            .get("hosting-connect-device", &device)
            .await
            .expect("the connect state")
            .is_some(),
        "the request must not be consumed before its decision is durable"
    );
    let retried = fixture
        .external(
            reqwest::Method::POST,
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            None,
        )
        .await;
    let retried = expect_ok(retried).await;
    let retried: Value = retried.json().await.expect("the poll answer");
    assert_eq!(retried["status"], json!("approved"));
    let done = fixture
        .local(
            reqwest::Method::GET,
            &format!("/api/host/connect/pair/{nonce}"),
            Some(&local_cookie),
            None,
        )
        .await;
    let done = expect_ok(done).await;
    let done: Value = done.json().await.expect("the pairing state");
    assert_eq!(
        done["state"],
        json!("approved"),
        "the retry settles the dialog instead of reporting expired"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_malformed_or_oversized_pair_nonce_is_dropped_before_storage() {
    let fixture = DualFixture::start().await;
    let local_cookie = fixture.set_up().await;
    let oversized = "x".repeat(4096);
    let start = fixture
        .external(
            reqwest::Method::POST,
            "/api/host/connect/start",
            None,
            Some(json!({"pair": oversized})),
        )
        .await;
    let start = expect_ok(start).await;
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device");
    let raw = fixture
        ._running
        .hosting
        .cp
        .auth_state
        .get("hosting-connect-device", device)
        .await
        .expect("the connect state")
        .expect("a stored device");
    let stored: Value = serde_json::from_slice(&raw).expect("valid JSON");
    assert!(
        stored["pair_nonce"].is_null(),
        "malformed pair nonces must never be stored in transient state"
    );
    let bad_poll = fixture
        .local(
            reqwest::Method::GET,
            "/api/host/connect/pair/not-a-valid-nonce",
            Some(&local_cookie),
            None,
        )
        .await;
    assert_eq!(bad_poll.status(), StatusCode::NOT_FOUND);
    fixture.shutdown().await;
}

#[tokio::test]
async fn the_external_router_only_answers_its_external_origin() {
    let fixture = DualFixture::start().await;
    let router = fixture
        ._running
        .external_router()
        .expect("the Local deployment has an external router");
    let request = |host: &str, path: &str| {
        axum::http::Request::builder()
            .method("GET")
            .uri(path)
            .header(axum::http::header::HOST, host)
            .body(axum::body::Body::empty())
            .expect("a request")
    };
    let response = router
        .clone()
        .oneshot(request(EXTERNAL_AUTHORITY, "/healthz"))
        .await
        .expect("the router answers");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .expect("the body");
    assert_eq!(&body[..], b"ok");

    let refused = router
        .clone()
        .oneshot(request("other.example.test", "/healthz"))
        .await
        .expect("the router answers");
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let refused = router
        .clone()
        .oneshot(request("pc.example.test:444", "/healthz"))
        .await
        .expect("the router answers");
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    fixture.shutdown().await;
}
