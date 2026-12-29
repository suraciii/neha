use std::time::Duration;

use neha::id::Id;
use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use neha_host::store::SpaceStatus;

use super::*;

pub(super) struct SingleFixture {
    pub(super) client: reqwest::Client,
    pub(super) _running: RunningHosting,
    pub(super) base: String,
    pub(super) authority: String,
    pub(super) origin: String,
    pub(super) _directory: TestTempDir,
}

impl SingleFixture {
    pub(super) async fn shutdown(self) {
        drop(self.client);
        self._running.shutdown().await;
        drop(self._directory);
    }

    pub(super) async fn start(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
    ) -> Self {
        Self::start_with_mailer(deployment, hosted, None).await
    }

    pub(super) async fn start_with_mailer(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
        mailer: Option<Mailer>,
    ) -> Self {
        Self::start_detailed(deployment, hosted, mailer, false, None, None, None).await
    }

    pub(super) async fn start_with_channels(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Self {
        Self::start_detailed(
            deployment,
            hosted,
            None,
            false,
            None,
            None,
            Some(channel_config),
        )
        .await
    }

    /// Starts a Local fixture with the Desktop-managed auth routes enabled.
    pub(super) async fn start_with_desktop(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
    ) -> Self {
        Self::start_detailed(deployment, hosted, None, true, None, None, None).await
    }

    /// Starts a Local fixture with Desktop auth and a remote-access external origin.
    pub(super) async fn start_with_desktop_and_external_origin(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
        external_origin: &str,
    ) -> Self {
        Self::start_detailed(
            deployment,
            hosted,
            None,
            true,
            Some(external_origin.to_owned()),
            None,
            None,
        )
        .await
    }

    /// Starts a fixture whose deployment was handed a Local default Space
    /// name, as `neha serve` is from the computer it runs on.
    pub(super) async fn start_with_local_space_name(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
        desktop_local_auth: bool,
        default_local_space_name: &str,
    ) -> Self {
        Self::start_detailed(
            deployment,
            hosted,
            None,
            desktop_local_auth,
            None,
            Some(default_local_space_name.to_owned()),
            None,
        )
        .await
    }

    async fn start_detailed(
        deployment: neha_space::config::DeploymentMode,
        hosted: bool,
        mailer: Option<Mailer>,
        desktop_local_auth: bool,
        external_origin: Option<String>,
        default_local_space_name: Option<String>,
        channel_config: Option<crate::channel::ChannelRuntimeConfig>,
    ) -> Self {
        let directory = TestTempDir::new();
        let ui = directory.path().join("ui");
        std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
        std::fs::write(
            ui.join("index.html"),
            format!(
                "<!doctype html><meta name=\"apple-mobile-web-app-title\" content=\"Neha\" /><title>Neha</title><meta name=\"neha-build\" content=\"{CLIENT_RELEASE}\">"
            ),
        )
        .expect("the client entry point");
        std::fs::write(
            ui.join("manifest.webmanifest"),
            r#"{"id":"/","name":"Neha","short_name":"Neha","start_url":"/","scope":"/","display":"standalone"}"#,
        )
        .expect("the client manifest");
        std::fs::write(
            ui.join("console.html"),
            "<!doctype html><html class=\"console-page\"><title>Neha Console</title>\
             <script type=\"module\" src=\"/assets/console.js\"></script></html>",
        )
        .expect("the console entry point");
        std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let base = format!("http://{address}");
        let (domain, authority, origin) = if hosted {
            (DOMAIN.to_owned(), DOMAIN.to_owned(), ORIGIN.to_owned())
        } else {
            let domain = crate::local_domain(directory.path());
            let authority = format!("{domain}:{}", address.port());
            let origin = format!("http://{authority}");
            (domain, authority, origin)
        };
        let config = Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: domain.clone(),
            origin: origin.clone(),
            external_origin,
            ui: Some(ui),
            multi_space: false,
            worker_config: None,
            mailer,
        };
        let running = match (default_local_space_name, channel_config) {
            (Some(name), _) => {
                Hosting::start_for_test_with_local_space_name(config, listener, deployment, &name)
                    .await
            }
            (None, Some(channels)) => {
                Hosting::start_for_test_with_channels(config, listener, deployment, channels).await
            }
            (None, None) => Hosting::start_for_test(config, listener, deployment).await,
        }
        .expect("the SingleOrigin deployment starts");
        running
            .hosting
            .set_desktop_local_auth_for_test(desktop_local_auth);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");
        Self {
            _directory: directory,
            _running: running,
            base,
            authority,
            origin,
            client,
        }
    }

    pub(super) async fn get(&self, path: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .get(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, &self.authority);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    pub(super) async fn post(
        &self,
        path: &str,
        cookie: Option<&str>,
        body: Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, &self.authority)
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&body);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    pub(super) async fn patch(&self, path: &str, cookie: &str, body: Value) -> reqwest::Response {
        self.client
            .patch(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, &self.authority)
            .header(reqwest::header::ORIGIN, &self.origin)
            .header(reqwest::header::COOKIE, cookie)
            .json(&body)
            .send()
            .await
            .expect("a response")
    }

    pub(super) async fn put(
        &self,
        path: &str,
        cookie: Option<&str>,
        body: Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .put(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, &self.authority)
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&body);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    pub(super) async fn delete(&self, path: &str, cookie: &str) -> reqwest::Response {
        self.client
            .delete(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, &self.authority)
            .header(reqwest::header::ORIGIN, &self.origin)
            .header(reqwest::header::COOKIE, cookie)
            .send()
            .await
            .expect("a response")
    }

    pub(super) async fn set_up(&self, hosted: bool) -> String {
        let setup_url = self._running.setup_url().expect("a one-time setup URL");
        let token = reqwest::Url::parse(setup_url)
            .expect("a setup URL")
            .fragment()
            .expect("a setup token")
            .to_owned();
        let body = if hosted {
            json!({
                "token": token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            })
        } else {
            json!({
                "token": token,
                "username": "Owner",
                "password": "correct horse battery",
            })
        };
        let setup = self.post("/api/host/setup", None, body).await;
        assert_eq!(setup.status(), StatusCode::OK);
        let name = if hosted {
            "__Host-neha_host"
        } else {
            "neha_host"
        };
        let cookie = session_cookie(&setup, name);
        assert!(
            setup
                .headers()
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .any(|value| value.contains("SameSite=Strict"))
        );
        cookie
    }

    async fn socket(&self, cookie: &str) -> super::SpaceSocket {
        let socket_url = self.base.replacen("http://", "ws://", 1) + "/api/socket";
        let mut request = socket_url
            .into_client_request()
            .expect("a Space socket request");
        request
            .headers_mut()
            .insert("host", self.authority.parse().expect("the Space host"));
        request
            .headers_mut()
            .insert("cookie", cookie.parse().expect("the Host Session"));
        let (mut socket, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("a Space socket");
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .expect("a hello frame")
                .into(),
            ))
            .await
            .expect("the hello");
        assert_eq!(
            super::next_space_frame(&mut socket).await,
            ServerFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: vec![
                    neha::surface::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                    neha::surface::MESSAGE_FILES_CAPABILITY.to_owned(),
                    neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                    neha::surface::AUTOMATION_WORKDAYS_CAPABILITY.to_owned(),
                    neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
                    neha::surface::LABS_CAPABILITY.to_owned(),
                    neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
                    neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
                    neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
                    neha::surface::READ_STATE_CAPABILITY.to_owned(),
                ],
                release: Some(CLIENT_RELEASE.to_owned()),
            }
        );
        socket
    }
}

#[tokio::test]
async fn single_origin_routes_pages_and_apis_and_shares_the_host_cookie_without_space_rows() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    assert!(
        !fixture
            ._directory
            .path()
            .join("host/operator-token")
            .exists()
    );
    assert!(
        fixture._directory.path().join("host/setup-token").is_file(),
        "SingleOrigin persists its active setup token privately for restart reuse and `neha deployment setup-url`"
    );
    assert_eq!(
        fixture._running.hosting.cp.space_origin("default"),
        fixture.origin
    );
    for path in [
        "/setup",
        "/login",
        "/invite",
        "/space-invite",
        "/device",
        "/reset",
    ] {
        let page = fixture.get(path, None).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        assert!(
            page.text()
                .await
                .expect("the client page")
                .contains("<title>Neha")
        );
    }
    assert_eq!(
        fixture.get("/api/x.js", None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.get("/readyz", None).await.status(), StatusCode::OK);
    assert_eq!(
        fixture.get("/metrics", None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let shell = fixture.get("/index.html", None).await;
    assert_eq!(shell.status(), StatusCode::OK);
    let bootstrap_csp = shell
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .expect("the bootstrap client CSP")
        .to_owned();
    assert!(bootstrap_csp.contains("worker-src 'self'"));
    assert!(bootstrap_csp.contains(&fixture.origin));
    assert_eq!(
        fixture
            .get("/assets/app.js", None)
            .await
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some(bootstrap_csp.as_str())
    );
    let api_me = fixture.get("/api/me", None).await;
    assert_eq!(api_me.status(), StatusCode::SERVICE_UNAVAILABLE);
    let setup_required_body: Value = api_me
        .json()
        .await
        .expect("pre-setup Space /api/* returns structured JSON");
    assert_eq!(setup_required_body["error"], json!("setup_required"));
    assert_eq!(setup_required_body["phase"], json!("awaiting_setup"));
    assert_eq!(setup_required_body["healthy"], json!(true));
    assert_eq!(setup_required_body["next_step"]["actor"], json!("human"));
    assert_eq!(
        setup_required_body["next_step"]["command"],
        json!("neha deployment setup-url")
    );
    assert_eq!(
        setup_required_body["next_step"]["status_endpoint"],
        json!("/api/host/config")
    );
    let raw_token = reqwest::Url::parse(fixture._running.setup_url().expect("setup URL"))
        .expect("setup URL")
        .fragment()
        .expect("token")
        .to_owned();
    assert!(
        !setup_required_body.to_string().contains(&raw_token),
        "pre-setup HTTP responses must never expose the one-time setup token"
    );
    assert_eq!(
        fixture.get("/assets/app.js", None).await.status(),
        StatusCode::OK
    );

    let cookie = fixture.set_up(false).await;
    assert!(
        !fixture._directory.path().join("host/setup-token").exists(),
        "setup completion removes host/setup-token"
    );
    let config = fixture
        .get("/api/host/config", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["initialized"], json!(true));
    assert_eq!(config["ux_mode"], json!("single"));
    assert_eq!(config["address_mode"], json!("single_origin"));
    assert_eq!(
        config["deployment_mode"],
        json!("local"),
        "the client hides Hosted Compute billing on a Local deployment"
    );
    assert!(config.get("mode").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("email_verification").is_none());
    let bootstrap = fixture.get("/api/space/bootstrap", None).await;
    assert_eq!(bootstrap.status(), StatusCode::OK);
    assert_eq!(
        bootstrap
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        bootstrap.json::<Value>().await.expect("bootstrap"),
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
            "root_origin": fixture.origin,
        })
    );
    let space_id: Id =
        serde_json::from_value(config["default_space_id"].clone()).expect("a Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the default Space")
        .expect("the default row");
    assert_eq!(space.address, "default");
    assert_eq!(space.status, SpaceStatus::Active);
    assert_eq!(space.name, "Owner");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_id, space.owner_account_id)
            .await
            .expect("the Owner Membership")
            .as_deref(),
        Some("owner")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("Accounts")
            .len(),
        1
    );

    let entered = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/enter"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    assert_eq!(
        entered.json::<Value>().await.expect("the Space URL")["url"],
        json!(fixture.origin)
    );
    let host_pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(
            fixture
                ._directory
                .path()
                .join("host/host.db")
                .to_str()
                .expect("the Host database path"),
        )
        .await
        .expect("the Host database");
    let handoffs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM handoffs")
        .fetch_one(&host_pool)
        .await
        .expect("the handoff count");
    assert_eq!(handoffs, 0, "SingleOrigin entry creates no dead handoff");
    host_pool.close().await;

    for (path, body) in [
        ("/api/host/spaces", json!({"name": "Second"})),
        (
            &format!("/api/host/spaces/{space_id}/delete"),
            json!({"name": "Owner"}),
        ),
        (
            &format!("/api/host/admin/spaces/{space_id}/restore"),
            json!({}),
        ),
        (
            "/api/host/admin/spaces/release-address",
            json!({"address": "default"}),
        ),
    ] {
        let response = fixture.post(path, Some(&cookie), body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            response.json::<Value>().await.expect("the refusal")["message"],
            json!("a single-Space deployment hosts its default Space only")
        );
    }
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        disabled.json::<Value>().await.expect("the disable refusal")["message"],
        json!("a single-Space deployment hosts its default Space only")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the default Space")
            .expect("the default row")
            .status,
        SpaceStatus::Active
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .expect("the Space layout")
            .len(),
        1
    );
    let internal = fixture
        .client
        .post(format!("{}/internal/spaces/default/wake", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .header("x-forwarded-for", "127.0.0.1")
        .json(&json!({}))
        .send()
        .await
        .expect("the proxy-style internal request");
    assert_eq!(internal.status(), StatusCode::NOT_FOUND);

    let active_shell = fixture.get("/index.html", Some(&cookie)).await;
    assert_eq!(active_shell.status(), StatusCode::OK);
    assert_eq!(
        active_shell
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some(bootstrap_csp.as_str())
    );

    let host_me = fixture.get("/api/host/me", Some(&cookie)).await;
    assert_eq!(host_me.status(), StatusCode::OK);
    let space_me = fixture.get("/api/me", Some(&cookie)).await;
    assert_eq!(space_me.status(), StatusCode::OK);
    assert_eq!(
        space_me.json::<Value>().await.expect("the Space Account")["display_name"],
        json!("Owner")
    );
    let no_handoff = fixture.get("/__auth?code=unused", Some(&cookie)).await;
    assert_eq!(no_handoff.status(), StatusCode::OK);
    assert!(
        no_handoff
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_none()
    );
    assert_eq!(
        fixture
            .post("/api/logout/space", Some(&cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let mut socket = fixture.socket(&cookie).await;
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(
            fixture
                ._running
                .hosting
                .space_path(space_id)
                .join("db/neha.sqlite3")
                .to_str()
                .expect("a Space database path"),
        )
        .await
        .expect("the Space database");
    let sessions_table: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'sessions'",
    )
    .fetch_one(&pool)
    .await
    .expect("check retired Space sessions table");
    assert_eq!(
        sessions_table, 0,
        "SingleOrigin authentication uses Host Sessions and schema 39 has no Space sessions table"
    );
    pool.close().await;

    let sessions = fixture
        .get("/api/host/sessions", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("Host Sessions");
    let session_id = sessions[0]["id"].as_str().expect("the current Session");
    assert_eq!(
        fixture
            .delete(&format!("/api/host/sessions/{session_id}"), &cookie)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    super::assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture.get("/api/me", Some(&cookie)).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let retry = fixture
        .post(
            "/api/host/setup",
            None,
            json!({
                "token": "already-used",
                "username": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    let retry_cookie = session_cookie(&retry, "neha_host");
    let retry_status = retry.status();
    let retry_body = retry.text().await.expect("the repeated setup answer");
    assert_eq!(
        retry_status,
        StatusCode::OK,
        "a repeated setup is a normal login: {retry_body}"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("Accounts")
            .len(),
        1
    );
    let logout = fixture
        .post("/api/logout", Some(&retry_cookie), json!({}))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    assert!(
        logout
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("neha_host=;") && value.contains("Max-Age=0"))
    );
    assert_eq!(
        fixture.get("/api/me", Some(&retry_cookie)).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let root = fixture._directory.path().to_path_buf();
    let ui = root.join("ui");
    let original_origin = fixture.origin.clone();
    fixture._running.shutdown().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the restart listener");
    let address = listener.local_addr().expect("the restart address");
    let domain = reqwest::Url::parse(&original_origin)
        .expect("the original origin")
        .host_str()
        .expect("the original Local host")
        .to_owned();
    let authority = format!("{domain}:{}", address.port());
    let restarted = Hosting::start_for_test(
        Config {
            root,
            storage: Storage::Local,
            domain,
            origin: format!("http://{authority}"),
            external_origin: None,
            ui: Some(ui),
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_space::config::DeploymentMode::Local,
    )
    .await
    .expect("the SingleOrigin deployment restarts after the refused disable");
    assert_eq!(
        restarted
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the restarted default Space")
            .expect("the default row")
            .status,
        SpaceStatus::Active
    );
    let config = reqwest::Client::builder()
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a loopback client")
        .get(format!("http://{address}/api/host/config"))
        .header(reqwest::header::HOST, authority)
        .send()
        .await
        .expect("the restarted config");
    assert_eq!(config.status(), StatusCode::OK);
    assert_eq!(
        config.json::<Value>().await.expect("the restarted config")["default_space_id"],
        json!(space_id.to_string())
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn a_cold_space_public_page_host_is_checked_before_the_space_wakes() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let _cookie = fixture.set_up(true).await;
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_by_address("default")
        .await
        .unwrap()
        .unwrap();
    let raw = [0x42_u8; 32];
    let token = URL_SAFE_NO_PAD.encode(raw);
    let hash = neha::blob::digest(&raw);
    let blobs = neha_blob::blobs::Blobs::open(
        &fixture._running.hosting.space_path(space.id).join("blobs"),
        &neha_space::config::Storage::Local,
    )
    .unwrap();
    blobs
        .put_public_page(
            &hash,
            bytes::Bytes::from_static(b"<h1>cold public Page</h1>"),
        )
        .await
        .unwrap();
    std::fs::write(
        fixture
            ._running
            .hosting
            .space_path(space.id)
            .join("config.toml"),
        "[public_pages]\norigin = \"https://pages.example.com\"\nallow_public_page_links = true\n",
    )
    .unwrap();
    fixture._running.hosting.stop_space_runtime(space.id).await;
    assert!(fixture._running.hosting.spaces.read().await.is_empty());

    let unknown = fixture
        .client
        .get(format!("{}/p/{token}", fixture.base))
        .header(reqwest::header::HOST, "unknown.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert!(
        fixture._running.hosting.spaces.read().await.is_empty(),
        "an unknown public Host must not wake or populate the cold Space"
    );

    let known = fixture
        .client
        .get(format!("{}/p/{token}", fixture.base))
        .header(reqwest::header::HOST, "pages.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(known.status(), StatusCode::OK);
    assert_eq!(known.text().await.unwrap(), "<h1>cold public Page</h1>");
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .contains_key(&space.id)
    );
    fixture.shutdown().await;
}

impl SingleFixture {
    async fn space_id(&self) -> Id {
        let config = self
            .get("/api/host/config", None)
            .await
            .json::<Value>()
            .await
            .expect("config");
        serde_json::from_value(config["default_space_id"].clone()).expect("the default Space id")
    }

    /// Creates one email Account and its Host Session without a Membership.
    async fn email_invitee_cookie(&self, email: &str) -> (neha_host::HostAccount, String) {
        let account = self
            ._running
            .hosting
            .cp
            .store()
            .create_account(email, email, "unused-password-hash", false, 1)
            .await
            .expect("the invitee Account");
        let token = Id::new().to_string();
        self._running
            .hosting
            .cp
            .store()
            .create_session(
                account.id,
                "browser",
                "",
                &neha_host::store::hash_token(&token),
            )
            .await
            .expect("the invitee Host Session");
        (account, format!("__Host-neha_host={token}"))
    }

    async fn add_member(&self, name: &str) -> (neha_host::HostAccount, String) {
        let space_id = self.space_id().await;
        let password = neha_host::password::PasswordHashParams::FAST_FOR_TEST
            .hash_password("correct horse battery")
            .expect("a password hash");
        let account = self
            ._running
            .hosting
            .cp
            .store()
            .create_local_account(name, name, &password, false, 1)
            .await
            .expect("the Member Account");
        self._running
            .hosting
            .cp
            .store()
            .ensure_space_member(space_id, account.id, "member")
            .await
            .expect("the Membership");
        let token = format!("single-member-{name}");
        let session = self
            ._running
            .hosting
            .cp
            .store()
            .create_session(
                account.id,
                "browser",
                "",
                &neha_host::store::hash_token(&token),
            )
            .await
            .expect("the Host Session");
        self._running
            .hosting
            .enter_space(&account, &session, space_id)
            .await
            .expect("provision the local Member");
        (account, format!("neha_host={token}"))
    }

    async fn local_account(&self, space_id: Id, account: Id) -> neha_space::identity::Account {
        let runtime = self
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_id)
            .cloned()
            .expect("the open default Space");
        let subject = self._running.hosting.cp.subject(space_id, account);
        runtime
            .server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .expect("the local mapping")
            .expect("the local Member")
    }
}

#[tokio::test]
async fn single_origin_role_and_transfer_sync_directory_and_move_operator() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .find(|account| account.is_operator)
        .expect("the Operator");
    let (member, _member_cookie) = fixture.add_member("Member").await;
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");

    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("the role change syncs immediately");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_id, member.id)
            .await
            .expect("the synced role"),
        Some("admin".to_owned())
    );
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserTransfer {
            user: member_local.id,
        },
    )
    .await
    .expect("the transfer syncs immediately");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the row")
            .owner_account_id,
        member.id
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner.id)
            .await
            .expect("the previous Owner")
            .expect("the Account")
            .is_operator
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member.id)
            .await
            .expect("the new Owner")
            .expect("the Account")
            .is_operator
    );
    let events = runtime
        .server
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .expect("the Record");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::UserUpdated)
            .count(),
        1
    );
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::UserTransferred)
            .count(),
        1
    );

    let members = fixture.get("/api/space/members", Some(&owner_cookie)).await;
    assert_eq!(members.status(), StatusCode::OK);
    let members = members
        .json::<Vec<Value>>()
        .await
        .expect("the Member array");
    assert_eq!(members.len(), 2);
    let member_row = members
        .iter()
        .find(|row| row["account_id"] == json!(member.id.to_string()))
        .expect("the transferred Owner");
    assert_eq!(
        member_row["local_user_id"],
        json!(member_local.id.to_string())
    );
    assert_eq!(member_row["role"], json!("owner"));
    assert_eq!(member_row["is_owner"], json!(true));
    assert_eq!(member_row["email"], Value::Null);
    assert_eq!(member_row["username"], json!("member"));
    for path in [
        "/api/login",
        "/api/join",
        "/api/passkey",
        "/api/passkey/register/start",
        "/api/devices/login",
    ] {
        assert_eq!(
            fixture.post(path, None, json!({})).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn local_space_invitation_registration_uses_the_username_path_and_is_idempotent() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let first = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"label": "Colleague", "request_id": "create-colleague"}),
        )
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = first.json::<Value>().await.expect("the first invitation");
    let retry = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"label": "Colleague", "request_id": "create-colleague"}),
        )
        .await;
    assert_eq!(retry.status(), StatusCode::OK);
    let retry = retry.json::<Value>().await.expect("the retried invitation");
    assert_eq!(retry["invitation"]["id"], first["invitation"]["id"]);
    assert_eq!(retry["url"], Value::Null);
    assert!(retry["invitation"].get("token").is_none());
    let token = reqwest::Url::parse(first["url"].as_str().expect("the invitation URL"))
        .expect("an invitation URL")
        .fragment()
        .expect("the token fragment")
        .to_owned();

    let registered = fixture
        .post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token,
                "username": "colleague",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "neha_host");
    let registered = registered.json::<Value>().await.expect("the registration");
    assert_eq!(registered["account"]["username"], json!("colleague"));
    assert_eq!(registered["account"]["display_name"], json!("colleague"));
    let me = fixture.get("/api/me", Some(&member_cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);
    assert_eq!(
        me.json::<Value>().await.expect("the signed-in Member")["display_name"],
        json!("colleague")
    );

    let next = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"label": "Colleague"}),
        )
        .await;
    assert_eq!(next.status(), StatusCode::OK);
    let next = next.json::<Value>().await.expect("the next invitation");
    assert_ne!(next["invitation"]["id"], first["invitation"]["id"]);
    assert_ne!(next["url"], first["url"]);
}

#[tokio::test]
async fn local_single_origin_direct_invitations_are_unavailable_and_links_still_work() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let config: Value = fixture
        .get("/api/host/config", Some(&owner_cookie))
        .await
        .json()
        .await
        .expect("the Local config");
    assert_eq!(config["direct_invitations"], json!(false));
    assert_eq!(config["console"], Value::Null);
    let bootstrap: Value = fixture
        .get("/api/space/bootstrap", Some(&owner_cookie))
        .await
        .json()
        .await
        .expect("the Local bootstrap");
    assert_eq!(bootstrap["direct_invitations"], json!(false));

    let refused = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"recipient": "colleague"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.expect("the direct refusal")["code"],
        json!("direct_invitations_unavailable")
    );

    // Link invitations remain the Local way to bring another Account in.
    let created = fixture
        .post("/api/space/invitations", Some(&owner_cookie), json!({}))
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the link invitation");
    assert!(created["url"].is_string());
    assert_eq!(created["invitation"]["kind"], json!("link"));
}

#[tokio::test]
async fn hosted_single_origin_direct_invitations_use_the_email_recipient() {
    let fixture = SingleFixture::start_with_mailer(
        neha_space::config::DeploymentMode::Standalone,
        true,
        Some(Mailer::http(
            "http://127.0.0.1:1/mail",
            None,
            "no-reply@neha.test",
        )),
    )
    .await;
    let owner_cookie = fixture.set_up(true).await;
    let space_id = fixture.space_id().await;
    let (recipient, recipient_cookie) =
        fixture.email_invitee_cookie("colleague@example.test").await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(recipient.id)
        .await
        .expect("verify the recipient");

    let created = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"recipient": " Colleague@Example.TEST "}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the direct invitation");
    assert_eq!(created["url"], Value::Null);
    assert_eq!(created["invitation"]["kind"], json!("direct"));
    assert_eq!(
        created["invitation"]["recipient"],
        json!("colleague@example.test")
    );
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .to_owned();

    // The Owner already belongs to the Space, so naming them is a conflict.
    let member_conflict = fixture
        .post(
            "/api/space/invitations",
            Some(&owner_cookie),
            json!({"recipient": "owner@example.com"}),
        )
        .await;
    assert_eq!(member_conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        member_conflict
            .json::<Value>()
            .await
            .expect("the Member conflict"),
        json!({
            "code": "already_member",
            "message": "that Account is already a Member of this Space",
        })
    );

    let inbox: Value = fixture
        .get(
            "/api/host/space-invitations/received",
            Some(&recipient_cookie),
        )
        .await
        .json()
        .await
        .expect("the received list");
    assert_eq!(
        inbox["invitations"].as_array().expect("invitations").len(),
        1
    );
    let config: Value = fixture
        .get("/api/host/config", Some(&recipient_cookie))
        .await
        .json()
        .await
        .expect("the recipient config");
    assert_eq!(
        config["console"]["invitations"],
        json!({"received": true, "can_join_by_link": false, "pending_count": 1})
    );
    let accepted = fixture
        .post(
            &format!("/api/host/space-invitations/received/{invitation_id}/accept"),
            Some(&recipient_cookie),
            json!({}),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the accepted invitation");
    assert_eq!(accepted["space"]["id"], json!(space_id.to_string()));
    assert_eq!(accepted["space"]["role"], json!("member"));
    let config: Value = fixture
        .get("/api/host/config", Some(&recipient_cookie))
        .await
        .json()
        .await
        .expect("the joined config");
    assert_eq!(config["console"]["invitations"]["pending_count"], json!(0));
    let members: Vec<Value> = fixture
        .get("/api/space/members", Some(&recipient_cookie))
        .await
        .json()
        .await
        .expect("the Space Members");
    assert!(
        members
            .iter()
            .any(|member| member["account_id"] == json!(recipient.id.to_string())),
        "{members:?}"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_id, recipient.id)
            .await
            .expect("the joined role")
            .as_deref(),
        Some("member")
    );
}

#[tokio::test]
async fn failed_single_origin_transfer_reconciles_the_only_operator_offline_and_on_replay() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .find(|account| account.is_operator)
        .expect("the Operator");
    let (member, _) = fixture.add_member("Member").await;
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .put_authenticator(member.id, b"transfer-target-seed", 1)
            .await
            .expect("store the target Authenticator")
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .confirm_authenticator(member.id, b"transfer-target-seed", 1, 2)
            .await
            .expect("confirm the target Authenticator")
    );
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");
    let server = Arc::clone(&runtime.server);
    let command_id = Id::new();
    let command = CommandCall::UserTransfer {
        user: member_local.id,
    };
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let failed = match neha_space::commands::execute(
        &neha_space::server::test_support::command_context(&server),
        &owner_local,
        &session,
        command_id,
        command.clone(),
    )
    .await
    {
        Ok(_) => panic!("the injected sync failure must refuse the transfer"),
        Err(error) => error,
    };
    assert_eq!(failed.test_code(), neha::error::ErrorCode::Unavailable);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the cached Space")
            .expect("the row")
            .owner_account_id,
        owner.id
    );
    let reset_path = format!("/api/host/admin/accounts/{}/reset-authenticator", member.id);
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let unavailable = fixture
        .post(&reset_path, Some(&owner_cookie), json!({}))
        .await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .has_authenticator(member.id)
            .await
            .expect("the Authenticator survives a failed reconciliation")
    );
    let refused = fixture
        .post(&reset_path, Some(&owner_cookie), json!({}))
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .has_authenticator(member.id)
            .await
            .expect("the previous Owner cannot reset the new Owner's Authenticator")
    );
    drop(server);
    drop(runtime);
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .write()
            .await
            .remove(&space_id),
    );
    fixture
        ._running
        .hosting
        .opening
        .lock()
        .await
        .remove(&space_id);

    fixture
        ._running
        .hosting
        .sync_space_id(space_id)
        .await
        .expect("offline reconciliation reads the committed Record");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the reconciled Space")
            .expect("the row")
            .owner_account_id,
        member.id
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner.id)
            .await
            .expect("the previous Owner")
            .expect("the Account")
            .is_operator
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member.id)
            .await
            .expect("the new Owner")
            .expect("the Account")
            .is_operator
    );

    let runtime = fixture
        ._running
        .hosting
        .open_runtime("default")
        .await
        .expect("reopen the default Space");
    neha_space::commands::execute(
        &neha_space::server::test_support::command_context(&runtime.server),
        &owner_local,
        &session,
        command_id,
        command,
    )
    .await
    .expect("replaying the recorded transfer is idempotent");
    let operators = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .filter(|account| account.is_operator)
        .map(|account| account.id)
        .collect::<Vec<_>>();
    assert_eq!(operators, [member.id]);
}

#[tokio::test]
async fn paused_offline_refresh_cannot_overwrite_a_newer_transfer_or_restore_operator_access() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .find(|account| account.is_operator)
        .expect("the Operator");
    let (member, _) = fixture.add_member("Member").await;
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");
    let server = Arc::clone(&runtime.server);
    drop(runtime);
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .write()
            .await
            .remove(&space_id),
    );
    fixture
        ._running
        .hosting
        .opening
        .lock()
        .await
        .remove(&space_id);

    let (reached, release) =
        crate::runtime::test_support::pause_offline_directory_for_test(space_id);
    let refreshing = Arc::clone(&fixture._running.hosting);
    let refresh = tokio::spawn(async move { refreshing.sync_space_id(space_id).await });
    tokio::time::timeout(Duration::from_secs(1), reached.notified())
        .await
        .expect("offline reconciliation reaches its ordered pause");

    let command_id = Id::new();
    let command = CommandCall::UserTransfer {
        user: member_local.id,
    };
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let transferring = Arc::clone(&server);
    let transfer = tokio::spawn(async move {
        neha_space::commands::execute(
            &neha_space::server::test_support::command_context(&transferring),
            &owner_local,
            &session,
            command_id,
            command,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let transferred = server
                .state
                .read()
                .expect("state")
                .users
                .get(&member_local.id)
                .is_some_and(|user| user.role.owns());
            if transferred {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the transfer commits while offline refresh is paused");
    release.notify_one();
    refresh
        .await
        .expect("offline refresh completes")
        .expect("offline refresh reconciles the latest Record");
    transfer
        .await
        .expect("transfer completes")
        .expect("transfer synchronizes the latest Record");
    drop(server);

    let runtime = fixture
        ._running
        .hosting
        .open_runtime("default")
        .await
        .expect("reopen the default Space");
    let operators = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .filter(|account| account.is_operator)
        .map(|account| account.id)
        .collect::<Vec<_>>();
    assert_eq!(operators, [member.id]);
    let refused = fixture
        .post(
            &format!("/api/host/admin/accounts/{}/reset-authenticator", member.id),
            Some(&owner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(
        refused.status(),
        StatusCode::FORBIDDEN,
        "the previous Owner cannot reset another Account's Authenticator"
    );
    assert_eq!(
        runtime.server.state.read().expect("state").users[&member_local.id].role,
        neha::role::Role::Owner
    );
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_offline_refresh_cannot_overwrite_a_cross_host_transfer() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL directory ordering test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::All,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "directory-ordering-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (_owner, _) = first
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let space_id = first.hosting.cp.default_space_id().await.unwrap().unwrap();
    let server = first.space_server_for_test(space_id).await.unwrap();
    let member = first
        .hosting
        .cp
        .store()
        .create_account(
            "member@example.com",
            "Member",
            "unused-password-hash",
            false,
            0,
        )
        .await
        .unwrap();
    first
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .unwrap();
    server
        .provision_delegated_member(&first.hosting.cp.subject(space_id, member.id), "Member")
        .await
        .unwrap();
    let owner_local = server.identity.owner_account().await.unwrap().unwrap();
    let member_local = server
        .identity
        .delegated_account(
            neha_space::server::DELEGATED_ISSUER,
            &first.hosting.cp.subject(space_id, member.id),
        )
        .await
        .unwrap()
        .unwrap();

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = Hosting::start_postgres_for_test(
        config(second_directory.path()),
        second_listener,
        neha_host::Role::All,
        (*pool).clone(),
        control,
        [1; 32],
        "directory-ordering-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();

    let (reached, release) =
        crate::runtime::test_support::pause_offline_directory_for_test(space_id);
    let refreshing = Arc::clone(&second.hosting);
    let refresh = tokio::spawn(async move { refreshing.sync_space_id(space_id).await });
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the second Host reads the old Record and reaches its write pause");

    let command = CommandCall::UserTransfer {
        user: member_local.id,
    };
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let transferring = Arc::clone(&server);
    let mut transfer = tokio::spawn(async move {
        neha_space::commands::execute(
            &neha_space::server::test_support::command_context(&transferring),
            &owner_local,
            &session,
            Id::new(),
            command,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if server
                .state
                .read()
                .unwrap()
                .users
                .get(&member_local.id)
                .is_some_and(|user| user.role.owns())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the transfer commits its Record Event");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut transfer)
            .await
            .is_err(),
        "the transfer must wait for the other Host's directory transaction"
    );
    release.notify_one();
    refresh
        .await
        .unwrap()
        .expect("the stale offline refresh completes");
    transfer
        .await
        .unwrap()
        .expect("the transfer reconciles after the stale refresh");

    let space = first
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(space.owner_account_id, member.id);
    let operators = first
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .unwrap()
        .into_iter()
        .filter(|account| account.is_operator)
        .map(|account| account.id)
        .collect::<Vec<_>>();
    assert_eq!(operators, [member.id]);

    drop(server);
    second.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_leave_reconciles_with_a_two_connection_business_pool() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL two-connection leave test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let pool = Arc::new(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap(),
    );
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::All,
        (*pool).clone(),
        control,
        [1; 32],
        "two-connection-leave-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = running.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    running
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let space_id = running
        .hosting
        .cp
        .default_space_id()
        .await
        .unwrap()
        .unwrap();
    let server = running.space_server_for_test(space_id).await.unwrap();
    let member = running
        .hosting
        .cp
        .store()
        .create_account(
            "member@example.com",
            "Member",
            "unused-password-hash",
            false,
            0,
        )
        .await
        .unwrap();
    running
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .unwrap();
    server
        .provision_delegated_member(&running.hosting.cp.subject(space_id, member.id), "Member")
        .await
        .unwrap();

    tokio::time::timeout(
        Duration::from_secs(5),
        running.hosting.leave_space(&member, space_id),
    )
    .await
    .expect("leave does not exhaust the two-connection PostgreSQL pool")
    .expect("leave reconciles and cleans up the Member");
    assert!(
        running
            .hosting
            .cp
            .store()
            .space_membership(space_id, member.id)
            .await
            .unwrap()
            .is_none()
    );
    drop(server);
    running.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_host_retry_finishes_a_reserved_default_without_opening_a_space() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Host recovery test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (reached, release) = first.hosting.pause_default_reservation_for_test();
    let setup_hosting = Arc::clone(&first.hosting);
    let setup = tokio::spawn(async move {
        setup_hosting
            .cp
            .setup_operator(
                &setup_token,
                Some("owner@example.com"),
                None,
                "Owner",
                "correct horse battery",
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the first Host committed the default-Space reservation");

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = Hosting::start_postgres_for_test(
        config(second_directory.path()),
        second_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control,
        [1; 32],
        "host-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("the second Host finishes cold bootstrap recovery");
    let space_id = second.hosting.cp.default_space_id().await.unwrap().unwrap();
    assert_eq!(
        second
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active
    );
    assert!(
        space.space_server_for_test(space_id).await.is_none(),
        "Host recovery must not open a Space runtime"
    );
    release.notify_one();
    setup
        .await
        .unwrap()
        .expect("the original Host setup retry is idempotent");
    second.shutdown().await;
    space.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_host_retry_after_the_cold_cursor_is_idempotent() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL cold-cursor recovery test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cold-cursor-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cold-cursor-recovery-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let (reserved, resume) = first.hosting.pause_default_reservation_for_test();
    // Concurrent PostgreSQL suites can spend several seconds provisioning a
    // cold schema. Keep a bounded headroom and surface a setup failure instead
    // of waiting for the full timeout.
    let setup_timeout = Duration::from_secs(20);
    let setup_hosting = Arc::clone(&first.hosting);
    let mut setup = tokio::spawn(async move {
        setup_hosting
            .cp
            .setup_operator(
                &setup_token,
                Some("owner@example.com"),
                None,
                "Owner",
                "correct horse battery",
            )
            .await
    });
    let reserved = tokio::time::timeout(setup_timeout, reserved.notified());
    tokio::pin!(reserved);
    tokio::select! {
        result = &mut reserved => {
            result.expect("the default Space reservation commits");
        }
        result = &mut setup => {
            panic!("the Host setup ended before the default Space reservation: {result:?}");
        }
    }
    let space_id = first.hosting.cp.store().all_space_rows().await.unwrap()[0].id;
    let (provisioned, activate) =
        crate::runtime::test_support::pause_cold_provision_for_test(space_id);
    resume.notify_one();
    let provisioned = tokio::time::timeout(setup_timeout, provisioned.notified());
    tokio::pin!(provisioned);
    tokio::select! {
        result = &mut provisioned => {
            result.expect("the cold Record is provisioned");
        }
        result = &mut setup => {
            panic!("the Host setup ended before the cold Record was provisioned: {result:?}");
        }
    }
    assert!(
        first
            .hosting
            .cp
            .space_backend
            .directory_available(space_id)
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating
    );

    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_pool = (*pool).clone();
    let second_control = control;
    let mut second = tokio::spawn(async move {
        Hosting::start_postgres_for_test(
            config(second_directory.path()),
            second_listener,
            neha_host::Role::Host,
            second_pool,
            second_control,
            [1; 32],
            "cold-cursor-recovery-secret",
            "127.0.0.1/32",
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut second)
            .await
            .is_err(),
        "the second Host waits for the cold provisioning lease"
    );
    activate.notify_one();
    setup
        .await
        .unwrap()
        .expect("the original Host activates its Record");
    let second = second
        .await
        .unwrap()
        .expect("the second Host retries idempotently");
    assert_eq!(
        second
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active
    );
    assert!(space.space_server_for_test(space_id).await.is_none());
    second.shutdown().await;
    space.shutdown().await;
    first.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_concurrent_cold_creates_keep_the_control_pool_available() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL concurrent cold-create test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control,
        [1; 32],
        "concurrent-cold-create-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup_token =
        std::fs::read_to_string(running.hosting.cp.root().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let (owner, _) = running
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();
    let first_hosting = Arc::clone(&running.hosting);
    let first_owner = owner.clone();
    let first = tokio::spawn(async move {
        first_hosting
            .create_space(&first_owner, "One", Some("one"))
            .await
    });
    let second_hosting = Arc::clone(&running.hosting);
    let second = tokio::spawn(async move {
        second_hosting
            .create_space(&owner, "Two", Some("two"))
            .await
    });
    let (one, two) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(first, second)
    })
    .await
    .expect("concurrent cold creates do not exhaust the control pool");
    let one = one.unwrap().expect("the first cold Space is created");
    let two = two.unwrap().expect("the second cold Space is created");
    assert_eq!(one.status, SpaceStatus::Active);
    assert_eq!(two.status, SpaceStatus::Active);
    assert!(
        running
            .hosting
            .cp
            .space_backend
            .directory_available(one.id)
            .await
            .unwrap()
    );
    assert!(
        running
            .hosting
            .cp
            .space_backend
            .directory_available(two.id)
            .await
            .unwrap()
    );
    running.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn hosted_single_origin_setup_uses_email_and_the_same_shared_cookie() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let config = fixture
        .get("/api/host/config", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("the config");
    assert_eq!(config["deployment_mode"], json!("standalone"));
    assert!(config.get("mode").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("email_verification").is_none());
    let bootstrap = fixture.get("/api/space/bootstrap", None).await;
    assert_eq!(bootstrap.status(), StatusCode::OK);
    assert_eq!(
        bootstrap
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        bootstrap.json::<Value>().await.expect("bootstrap"),
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "standalone",
            "direct_invitations": false,
            "public_pages_enabled": false,
            "document_preview": neha_computer::document_preview_available(),
            // A test deployment resolves the same default a development build
            // does: the official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "root_origin": fixture.origin,
        })
    );
    let me = fixture.get("/api/me", Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Space Account");
    assert_eq!(me["display_name"], json!("Owner"));
    let host_me = fixture.get("/api/host/me", Some(&cookie)).await;
    assert_eq!(host_me.status(), StatusCode::OK);
    assert_eq!(
        host_me.json::<Value>().await.expect("the Host Account")["email"],
        json!("owner@example.com")
    );
}

#[tokio::test]
async fn hosted_single_origin_enter_lands_on_the_space_root_or_its_settings_page() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space lookup")
        .expect("the default Space");
    let enter = format!("/api/host/spaces/{space_id}/enter");

    let entered = fixture.post(&enter, Some(&cookie), json!({})).await;
    assert_eq!(entered.status(), StatusCode::OK);
    assert_eq!(
        entered.json::<Value>().await.expect("the Space URL")["url"],
        json!(fixture.origin)
    );

    let entered = fixture
        .post(&enter, Some(&cookie), json!({"destination": "settings"}))
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    assert_eq!(
        entered.json::<Value>().await.expect("the settings URL")["url"],
        json!(format!(
            "{}/settings/general",
            fixture.origin.trim_end_matches('/')
        ))
    );
}

#[tokio::test]
async fn single_origin_push_liveness_includes_every_members_host_sessions() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let cookie = fixture.set_up(false).await;
    let config = fixture
        .get("/api/host/config", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("config");
    let space_id: Id =
        serde_json::from_value(config["default_space_id"].clone()).expect("a Space id");
    let store = fixture._running.hosting.cp.store();
    let owner = store
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .next()
        .expect("the Owner");
    let owner_session = store
        .sessions_for(owner.id)
        .await
        .expect("the Owner's Host Sessions")
        .into_iter()
        .next()
        .expect("the Owner's current Session");
    let password = neha_host::password::PasswordHashParams::FAST_FOR_TEST
        .hash_password("correct horse battery")
        .expect("a password hash");
    let member = store
        .create_local_account("member", "Member", &password, false, 1)
        .await
        .expect("the second Member");
    store
        .ensure_space_member(space_id, member.id, "member")
        .await
        .expect("the second Membership");
    let member_session = store
        .create_session(
            member.id,
            "browser",
            "",
            &neha_host::store::hash_token("member-session-token"),
        )
        .await
        .expect("the second Member's Host Session");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");
    let live = runtime
        .server
        .all_live_session_ids()
        .await
        .expect("all live Host Sessions");
    assert!(live.contains(&owner_session.id));
    assert!(live.contains(&member_session.id));
}

#[tokio::test]
async fn single_origin_credential_selection_is_shared_by_both_planes() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let config = fixture
        .get("/api/host/config", Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("config");
    let space_id: Id =
        serde_json::from_value(config["default_space_id"].clone()).expect("a Space id");
    let password = neha_host::password::PasswordHashParams::FAST_FOR_TEST
        .hash_password("correct horse battery")
        .expect("a password hash");
    let member = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_local_account("member", "Member", &password, false, 1)
        .await
        .expect("the second Member");
    fixture
        ._running
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .expect("the second Membership");
    let member_session = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_session(
            member.id,
            "browser",
            "",
            &neha_host::store::hash_token("member-session-token"),
        )
        .await
        .expect("the second Host Session");
    fixture
        ._running
        .hosting
        .enter_space(&member, &member_session, space_id)
        .await
        .expect("the second Member is provisioned");

    for path in ["/api/host/me", "/api/me"] {
        let response = fixture
            .client
            .get(format!("{}{path}", fixture.base))
            .header(reqwest::header::HOST, &fixture.authority)
            .header(reqwest::header::ORIGIN, &fixture.origin)
            .header(reqwest::header::COOKIE, &owner_cookie)
            .header(
                reqwest::header::AUTHORIZATION,
                "bEaReR member-session-token",
            )
            .send()
            .await
            .expect("the conflicting credential request");
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let account = response
            .json::<Value>()
            .await
            .expect("the selected Account");
        if path == "/api/host/me" {
            assert_eq!(account["username"], json!("member"));
        } else {
            assert_eq!(account["display_name"], json!("Member"));
        }
    }
    for authorization in ["Basic member-session-token", "Bearer", "Bearer "] {
        for path in ["/api/host/me", "/api/me"] {
            let response = fixture
                .client
                .get(format!("{}{path}", fixture.base))
                .header(reqwest::header::HOST, &fixture.authority)
                .header(reqwest::header::ORIGIN, &fixture.origin)
                .header(reqwest::header::COOKIE, &owner_cookie)
                .header(reqwest::header::AUTHORIZATION, authorization)
                .send()
                .await
                .expect("the malformed credential request");
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{path} with {authorization:?}"
            );
        }
    }
}

#[tokio::test]
async fn single_origin_authority_validation_is_strict_and_redirects_only_local_aliases() {
    let local = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let local_host = reqwest::Url::parse(&local.origin)
        .expect("the Local origin")
        .host_str()
        .expect("the Local host")
        .to_owned();
    for (host, expected) in [
        (format!("{local_host}:not-a-port"), StatusCode::NOT_FOUND),
        (format!("{local_host}:"), StatusCode::NOT_FOUND),
        (local_host.clone(), StatusCode::NOT_FOUND),
        ("foreign.localhost".to_owned(), StatusCode::NOT_FOUND),
        (local.authority.clone(), StatusCode::OK),
    ] {
        let response = local
            .client
            .get(format!("{}/api/host/config", local.base))
            .header(reqwest::header::HOST, &host)
            .send()
            .await
            .expect("the Local Host validation response");
        assert_eq!(response.status(), expected, "{host}");
    }
    let redirected = local
        .client
        .get(format!("{}/api/host/config", local.base))
        .header(reqwest::header::HOST, "localhost")
        .send()
        .await
        .expect("the Local alias redirect");
    assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        redirected
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{}/api/host/config", local.origin).as_str())
    );

    let hosted = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    for (host, expected) in [
        ("127.0.0.1".to_owned(), StatusCode::NOT_FOUND),
        ("localhost".to_owned(), StatusCode::NOT_FOUND),
        ("foreign.localhost".to_owned(), StatusCode::NOT_FOUND),
        (hosted.authority.clone(), StatusCode::OK),
    ] {
        let response = hosted
            .client
            .get(format!("{}/api/host/config", hosted.base))
            .header(reqwest::header::HOST, &host)
            .send()
            .await
            .expect("the Hosted Host validation response");
        assert_eq!(response.status(), expected, "{host}");
    }
}

#[tokio::test]
async fn single_origin_refuses_an_invalid_host_space_layout() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = HostStore::open(directory.path())
        .await
        .expect("the HostStore");
    let password = neha_host::password::PasswordHashParams::FAST_FOR_TEST
        .hash_password("correct horse battery")
        .expect("a password hash");
    let owner = store
        .create_local_account("owner", "Owner", &password, true, 10)
        .await
        .expect("the Operator");
    let default = store
        .reserve_space(Id::new(), "default", "Owner", owner.id, 10, Some(1))
        .await
        .expect("the default Space");
    store
        .activate_space(default.id)
        .await
        .expect("the active default");
    store
        .reserve_space(Id::new(), "other", "Other", owner.id, 10, None)
        .await
        .expect("the invalid second Space");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let address = listener.local_addr().expect("an address");
    let domain = crate::local_domain(directory.path());
    let error = Hosting::start_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: domain.clone(),
            origin: format!("http://{domain}:{}", address.port()),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_space::config::DeploymentMode::Local,
    )
    .await
    .expect_err("an invalid SingleOrigin layout must refuse startup");
    assert!(
        error.to_string().contains("invalid single-Space layout"),
        "{error}"
    );
}

#[tokio::test]
async fn single_origin_default_space_creation_is_serialized_across_retries() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let setup_url = fixture
        ._running
        .setup_url()
        .expect("a setup URL")
        .to_owned();
    let token = reqwest::Url::parse(&setup_url)
        .expect("a setup URL")
        .fragment()
        .expect("the setup token")
        .to_owned();
    let (reached, release) = fixture
        ._running
        .hosting
        .pause_default_reservation_for_test();
    let setup_hosting = Arc::clone(&fixture._running.hosting);
    let setup = tokio::spawn(async move {
        setup_hosting
            .cp
            .setup_operator(
                &token,
                None,
                Some("owner"),
                "Owner",
                "correct horse battery",
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the default-Space reservation pause was not reached");
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .next()
        .expect("the Operator");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .expect("the reserved layout")[0]
            .status,
        SpaceStatus::Creating
    );
    let retry_hosting = Arc::clone(&fixture._running.hosting);
    let mut retry = tokio::spawn(async move { retry_hosting.ensure_default_space(&owner).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(25), &mut retry)
            .await
            .is_err(),
        "the retry waits for the original provisioner"
    );
    release.notify_one();
    let (first, second) = tokio::join!(setup, retry);
    first
        .expect("the original setup")
        .expect("the original setup finishes");
    second.expect("the retry task").expect("the retry finishes");
    let rows = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_space_rows()
        .await
        .expect("the final layout");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, SpaceStatus::Active);
    assert!(fixture._running.hosting.space_path(rows[0].id).is_dir());
    assert_eq!(fixture._running.hosting.spaces.read().await.len(), 1);
}

#[tokio::test]
async fn single_origin_start_recovers_a_missing_or_creating_default_space() {
    for creating in [false, true] {
        let directory = TestTempDir::new();
        let store = HostStore::open(directory.path())
            .await
            .expect("the HostStore");
        let hash = neha_host::password::PasswordHashParams::FAST_FOR_TEST
            .hash_password("correct horse battery")
            .expect("a password hash");
        let owner = store
            .create_local_account("owner", "Owner", &hash, true, 1)
            .await
            .expect("the Operator");
        let space_id = Id::new();
        if creating {
            store
                .reserve_space(space_id, "default", "Owner", owner.id, 1, Some(1))
                .await
                .expect("the interrupted default Space");
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let domain = crate::local_domain(directory.path());
        let origin = format!("http://{domain}:{}", address.port());
        let running = Hosting::start_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain,
                origin,
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            listener,
            neha_space::config::DeploymentMode::Local,
        )
        .await
        .expect("the interrupted bootstrap recovers");
        let space = running
            .hosting
            .cp
            .store()
            .space_by_address("default")
            .await
            .expect("the default Space")
            .expect("the recovered row");
        if creating {
            assert_eq!(space.id, space_id);
        }
        assert_eq!(space.status, SpaceStatus::Active);
        assert_eq!(
            running
                .hosting
                .cp
                .store()
                .space_membership(space.id, owner.id)
                .await
                .expect("the Owner Membership")
                .as_deref(),
            Some("owner")
        );
        let runtime = running
            .hosting
            .spaces
            .read()
            .await
            .get(&space.id)
            .cloned()
            .expect("the recovered runtime");
        assert!(
            runtime
                .server
                .identity
                .owner_account()
                .await
                .expect("the local Owner")
                .is_some()
        );
        running.shutdown().await;
    }
}

#[tokio::test]
async fn single_origin_deposed_owner_cannot_escalate_admin_routes_after_failed_transfer_sync() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_a_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let owner_a = fixture
        ._running
        .hosting
        .cp
        .store()
        .operator_account()
        .await
        .expect("operator lookup")
        .expect("the Operator");
    let (member_b, member_b_cookie) = fixture.add_member("Member B").await;
    let owner_a_local = fixture.local_account(space_id, owner_a.id).await;
    let member_b_local = fixture.local_account(space_id, member_b.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");

    // Transfer ownership A -> B while failing the post-Record directory sync.
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let failed = super::execute_test_command(
        &runtime.server,
        &owner_a_local,
        CommandCall::UserTransfer {
            user: member_b_local.id,
        },
    )
    .await
    .expect_err("injected directory sync failure must return Unavailable");
    assert_eq!(failed.test_code(), neha::error::ErrorCode::Unavailable);

    // Host DB is still stale: A still appears to be Operator / Owner.
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner_a.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member_b.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );

    // While sync continues to fail, every admin route MUST fail closed with 503 (never 200).
    let disable_b_path = format!("/api/host/admin/accounts/{}", member_b.id);
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let disable_unavailable = fixture
        .patch(&disable_b_path, &owner_a_cookie, json!({"disabled": true}))
        .await;
    assert_eq!(
        disable_unavailable.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member_b.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "active"
    );

    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let quota_unavailable = fixture
        .patch(&disable_b_path, &owner_a_cookie, json!({"space_quota": 3}))
        .await;
    assert_eq!(quota_unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member_b.id)
            .await
            .unwrap()
            .unwrap()
            .space_quota,
        member_b.space_quota
    );

    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let admission_unavailable = fixture
        .patch(
            "/api/host/admin/admission",
            &owner_a_cookie,
            json!({"registration_mode": "open"}),
        )
        .await;
    assert_eq!(
        admission_unavailable.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .admission_settings()
            .await
            .unwrap()
            .registration_mode,
        neha_host::RegistrationMode::InviteOnly
    );

    // Once sync succeeds, deposed Owner A triggers fresh reconciliation and is rejected with 403.
    let disable_forbidden = fixture
        .patch(&disable_b_path, &owner_a_cookie, json!({"disabled": true}))
        .await;
    assert_eq!(disable_forbidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member_b.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "active"
    );

    let admission_forbidden = fixture
        .patch(
            "/api/host/admin/admission",
            &owner_a_cookie,
            json!({"registration_mode": "open"}),
        )
        .await;
    assert_eq!(admission_forbidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        fixture
            .get("/api/host/admin/admission", Some(&owner_a_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .get("/api/host/admin/accounts", Some(&owner_a_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .get("/api/host/admin/spaces", Some(&owner_a_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // New Owner B now holds Operator authority and succeeds on both admin routes.
    let admission_ok = fixture
        .patch(
            "/api/host/admin/admission",
            &member_b_cookie,
            json!({"registration_mode": "open"}),
        )
        .await;
    assert_eq!(admission_ok.status(), StatusCode::OK);
    let disable_a_ok = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", owner_a.id),
            &member_b_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disable_a_ok.status(), StatusCode::OK);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner_a.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "disabled"
    );
    let before = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(owner_a.id)
        .await
        .unwrap()
        .unwrap()
        .space_quota;
    let quota_forbidden = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", owner_a.id),
            &member_b_cookie,
            json!({"space_quota": 2}),
        )
        .await;
    assert_eq!(quota_forbidden.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner_a.id)
            .await
            .unwrap()
            .unwrap()
            .space_quota,
        before
    );
}

#[tokio::test]
async fn failed_record_directory_sync_converges_on_maintenance_round() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let _owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .operator_account()
        .await
        .unwrap()
        .unwrap();
    let (member, _) = fixture.add_member("Member").await;
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");

    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let err = super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserTransfer {
            user: member_local.id,
        },
    )
    .await
    .expect_err("sync failure surfaces as 503");
    assert_eq!(err.test_code(), neha::error::ErrorCode::Unavailable);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .owner_account_id,
        owner.id
    );

    // Background maintenance self-heals the failed post-Record sync without any client retry.
    assert!(
        fixture
            ._running
            .maintenance_round_for_test()
            .await
            .expect("maintenance round")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .owner_account_id,
        member.id
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );
}

#[tokio::test]
async fn steady_state_sync_directory_performs_zero_redundant_writes() {
    use sqlx::{Connection as _, SqliteConnection};

    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let (member, _) = fixture.add_member("Member").await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .operator_account()
        .await
        .unwrap()
        .unwrap();
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open default Space");

    // Ensure steady-state baseline is synchronized and watermark is persisted.
    fixture
        ._running
        .hosting
        .sync_space_id(space_id)
        .await
        .expect("initial sync");
    let baseline_seq = runtime.server.roster_seq();
    assert!(baseline_seq > neha::seq::Seq::ZERO);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(baseline_seq)
    );

    // Install write-counting triggers on BOTH Space DB (`accounts`) and Host DB
    // (`accounts`, `spaces`, `space_members`).
    let host_db = fixture
        ._running
        .hosting
        .cp
        .root()
        .join("host")
        .join(neha_host::store::DATABASE_FILE);
    let space_db = fixture
        ._running
        .hosting
        .space_path(space_id)
        .join("db")
        .join(neha_space::home::DATABASE_FILE);

    let mut host_conn = SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(&host_db),
    )
    .await
    .unwrap();
    for stmt in [
        "CREATE TABLE _sync_writes (tbl TEXT NOT NULL)",
        "CREATE TRIGGER _tr_host_accounts_u AFTER UPDATE ON host_accounts BEGIN INSERT INTO _sync_writes VALUES ('host_accounts'); END",
        "CREATE TRIGGER _tr_host_spaces_u AFTER UPDATE ON host_spaces BEGIN INSERT INTO _sync_writes VALUES ('host_spaces'); END",
        "CREATE TRIGGER _tr_host_members_i AFTER INSERT ON space_members BEGIN INSERT INTO _sync_writes VALUES ('space_members'); END",
        "CREATE TRIGGER _tr_host_members_u AFTER UPDATE ON space_members BEGIN INSERT INTO _sync_writes VALUES ('space_members'); END",
    ] {
        sqlx::query(stmt).execute(&mut host_conn).await.unwrap();
    }

    let mut space_conn = SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(&space_db),
    )
    .await
    .unwrap();
    for stmt in [
        "CREATE TABLE _sync_writes (tbl TEXT NOT NULL)",
        "CREATE TRIGGER _tr_space_accounts_u AFTER UPDATE ON accounts BEGIN INSERT INTO _sync_writes VALUES ('accounts'); END",
    ] {
        sqlx::query(stmt).execute(&mut space_conn).await.unwrap();
    }

    // 1. Steady-state sync + real `GET /api/space/members` hit the persisted
    //    `directory_synced_seq` watermark: 0 writes on Space & Host DB.
    fixture
        ._running
        .hosting
        .sync_space_id(space_id)
        .await
        .expect("watermark hit sync");
    let members_resp = fixture.get("/api/space/members", Some(&owner_cookie)).await;
    assert_eq!(members_resp.status(), reqwest::StatusCode::OK);
    let host_writes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sync_writes")
        .fetch_one(&mut host_conn)
        .await
        .unwrap();
    let space_writes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sync_writes")
        .fetch_one(&mut space_conn)
        .await
        .unwrap();
    assert_eq!(host_writes, 0, "watermark hit must do zero Host DB writes");
    assert_eq!(
        space_writes, 0,
        "watermark hit must do zero Space DB writes"
    );

    // 2. Cross-Pod persistent watermark verification: a brand-new Hosting
    //    instance with empty in-memory caches and no open runtime skips cold
    //    sync via `host_spaces.directory_synced_seq` with 0 writes and 0 syncs.
    let fresh_store = neha_host::HostStore::open(fixture._running.hosting.cp.root())
        .await
        .expect("fresh host store");
    let mut fresh_hosting =
        crate::Hosting::for_test(fixture._running.hosting.cp.config.clone(), fresh_store);
    let key = fixture._running.hosting.cp.sealer().key_bytes();
    let spaces = fixture._running.hosting.cp.root().join("spaces");
    crate::runtime::with_control_plane_mut(&mut fresh_hosting, |cp| {
        cp.replace_key_for_test(key);
        cp.store().set_subject_key(key);
        cp.space_backend = Arc::new(neha_space::space_backend::SqliteSpaceBackend::new(spaces));
    });
    let space_row = fresh_hosting
        .cp
        .store()
        .space(space_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !fresh_hosting
            .sync_space_checked(&space_row)
            .await
            .expect("cross-pod cold watermark skip"),
        "a fresh Hosting instance with empty in-memory state must skip via persisted directory_synced_seq"
    );
    let host_writes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sync_writes")
        .fetch_one(&mut host_conn)
        .await
        .unwrap();
    assert_eq!(
        host_writes, 0,
        "cross-pod cold watermark hit must perform zero Host DB writes"
    );

    // 3. Clearing `directory_synced_seq` (simulating an N-1 / pre-upgrade row)
    //    backfills ONLY `host_spaces.directory_synced_seq`, with zero writes to
    //    `host_accounts` or `space_members`.
    sqlx::query("UPDATE host_spaces SET directory_synced_seq = NULL WHERE id = ?")
        .bind(space_id.to_string())
        .execute(&mut host_conn)
        .await
        .unwrap();
    sqlx::query("DELETE FROM _sync_writes")
        .execute(&mut host_conn)
        .await
        .unwrap();
    fixture
        ._running
        .hosting
        .sync_space_id(space_id)
        .await
        .expect("watermark backfill diff-sync");
    let changed_tables: Vec<String> = sqlx::query_scalar("SELECT tbl FROM _sync_writes")
        .fetch_all(&mut host_conn)
        .await
        .unwrap();
    assert_eq!(
        changed_tables,
        vec!["host_spaces".to_owned()],
        "backfilling NULL directory_synced_seq must write only host_spaces, not host_accounts or space_members"
    );
    let space_writes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sync_writes")
        .fetch_one(&mut space_conn)
        .await
        .unwrap();
    assert_eq!(
        space_writes, 0,
        "steady-state diff-sync must do zero Space accounts writes"
    );
    sqlx::query("DELETE FROM _sync_writes")
        .execute(&mut host_conn)
        .await
        .unwrap();

    // 4. A real role change writes ONLY `host_spaces` (advancing `directory_synced_seq`)
    //    and the changed `space_members` row, never `host_accounts`.
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("role promotion");
    let changed_tables: Vec<String> = sqlx::query_scalar("SELECT tbl FROM _sync_writes")
        .fetch_all(&mut host_conn)
        .await
        .unwrap();
    assert_eq!(
        changed_tables,
        vec!["host_spaces".to_owned(), "space_members".to_owned()],
        "promoting one Member must update only host_spaces.directory_synced_seq and that space_members row"
    );
    let promoted_seq = runtime.server.roster_seq();
    assert!(promoted_seq > baseline_seq);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(promoted_seq)
    );

    // 5. Durable background drift recovery: if a Pod crashes between Record
    //    commit and Host sync (losing in-memory `pending_directory_syncs`),
    //    `maintenance_round` detects `directory_synced_seq < roster_seq` and
    //    converges the Host directory automatically.
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_id);
    let err = super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Member,
        },
    )
    .await
    .expect_err("simulated sync failure");
    assert_eq!(err.test_code(), neha::error::ErrorCode::Unavailable);
    // Simulate a Pod crash wiping in-memory pending retries.
    fixture
        ._running
        .hosting
        .clear_directory_sync_pending(space_id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_id, member.id)
            .await
            .unwrap()
            .as_deref(),
        Some("admin"),
        "Host DB still has the pre-crash role before drift recovery"
    );
    assert!(
        fixture
            ._running
            .maintenance_round_for_test()
            .await
            .expect("drift recovery maintenance round")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_id, member.id)
            .await
            .unwrap()
            .as_deref(),
        Some("member"),
        "durable watermark drift recovery must converge the demoted role without pending_directory_syncs"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(runtime.server.roster_seq())
    );
}

#[tokio::test]
async fn indexed_subject_lookup_resolves_directory_and_backfills_legacy_null_subjects() {
    use neha_space::server::SessionAuthority as _;
    use sqlx::{Connection as _, SqliteConnection};

    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let _owner_cookie = fixture.set_up(false).await;
    let space_id = fixture.space_id().await;
    let (member, _) = fixture.add_member("Member").await;
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .operator_account()
        .await
        .unwrap()
        .unwrap();
    let owner_local = fixture.local_account(space_id, owner.id).await;
    let member_local = fixture.local_account(space_id, member.id).await;
    let orphan_local = Id::new();

    let owner_subject = fixture._running.hosting.cp.subject(space_id, owner.id);
    let member_subject = fixture._running.hosting.cp.subject(space_id, member.id);

    // Clear `space_members.subject` to simulate pre-upgrade v12 rows.
    let host_db = fixture
        ._running
        .hosting
        .cp
        .root()
        .join("host")
        .join(neha_host::store::DATABASE_FILE);
    let mut host_conn = SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(&host_db),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE space_members SET subject = NULL WHERE space_id = ?")
        .bind(space_id.to_string())
        .execute(&mut host_conn)
        .await
        .unwrap();

    // 1. `resolve_space_directory` backfills NULL subjects, resolves known
    //    members via the subject index, and cleanly ignores orphaned subjects.
    let roles = vec![
        (owner_local.id, neha::role::Role::Owner),
        (member_local.id, neha::role::Role::Member),
        (orphan_local, neha::role::Role::Member),
    ];
    let delegated = std::collections::HashMap::from([
        (owner_subject.clone(), owner_local.id),
        (member_subject.clone(), member_local.id),
        ("orphaned-unresolvable-subject".to_owned(), orphan_local),
    ]);
    let (resolved_owner, mut resolved_roles) = fixture
        ._running
        .hosting
        .cp
        .resolve_space_directory(space_id, Some(owner.id), &roles, &delegated)
        .await
        .expect("indexed directory resolve");
    resolved_roles.sort_by_key(|(id, _)| *id);
    let mut expected_roles = vec![(owner.id, "owner"), (member.id, "member")];
    expected_roles.sort_by_key(|(id, _)| *id);
    assert_eq!(resolved_owner, Some(owner.id));
    assert_eq!(resolved_roles, expected_roles);
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .unbackfilled_space_member_accounts(space_id)
            .await
            .unwrap()
            .is_empty()
    );

    // 2. Clear `subject` again and verify `member_active`, `live_sessions`, and
    //    `revoke_all` each work via the subject index and lazily backfill NULL rows.
    sqlx::query("UPDATE space_members SET subject = NULL WHERE space_id = ?")
        .bind(space_id.to_string())
        .execute(&mut host_conn)
        .await
        .unwrap();
    let space_str = space_id.to_string();
    assert!(
        fixture
            ._running
            .hosting
            .member_active(&space_str, &member_subject)
            .await
            .expect("member_active backfill")
    );
    assert!(
        !fixture
            ._running
            .hosting
            .member_active(&space_str, "unknown-subject")
            .await
            .expect("unknown member_active")
    );
    let member_session = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_session(member.id, "web", "Browser", &[77; 32])
        .await
        .unwrap();
    let live = fixture
        ._running
        .hosting
        .live_sessions(&space_str, &member_subject)
        .await
        .expect("live_sessions");
    assert!(live.contains(&member_session.id));

    sqlx::query("UPDATE space_members SET subject = NULL WHERE space_id = ?")
        .bind(space_id.to_string())
        .execute(&mut host_conn)
        .await
        .unwrap();
    let revoked = fixture
        ._running
        .hosting
        .revoke_all(&member_subject, member_session.id)
        .await
        .expect("revoke_all backfill")
        .expect("revoked session list");
    assert!(revoked.contains(&member_session.id));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .unbackfilled_space_member_accounts(space_id)
            .await
            .unwrap()
            .is_empty()
    );

    // 3. Concurrent lazy backfill race: many simultaneous `member_active`,
    //    `live_sessions`, and `revoke_all` calls against `subject IS NULL`
    //    must ALL succeed even when only one caller's UPDATE affects rows and
    //    every concurrent loser receives `0` updated rows.
    let race_session = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_session(member.id, "web", "Race Browser", &[78; 32])
        .await
        .unwrap();
    for _ in 0..4 {
        sqlx::query("UPDATE space_members SET subject = NULL WHERE space_id = ?")
            .bind(space_id.to_string())
            .execute(&mut host_conn)
            .await
            .unwrap();
        let active_futs = (0..8).map(|_| {
            let hosting = Arc::clone(&fixture._running.hosting);
            let space_str = space_str.clone();
            let member_subject = member_subject.clone();
            async move { hosting.member_active(&space_str, &member_subject).await }
        });
        let session_futs = (0..4).map(|_| {
            let hosting = Arc::clone(&fixture._running.hosting);
            let space_str = space_str.clone();
            let member_subject = member_subject.clone();
            async move { hosting.live_sessions(&space_str, &member_subject).await }
        });
        let (actives, sessions) = tokio::join!(
            futures_util::future::join_all(active_futs),
            futures_util::future::join_all(session_futs),
        );
        for active in actives {
            assert!(
                active.expect("concurrent member_active"),
                "every concurrent member_active loser must retry and observe true"
            );
        }
        for live in sessions {
            assert!(
                live.expect("concurrent live_sessions")
                    .contains(&race_session.id),
                "every concurrent live_sessions loser must retry and observe the live session"
            );
        }
    }

    // Race `revoke_all` against a concurrent backfill winning the UPDATE first.
    sqlx::query("UPDATE space_members SET subject = NULL WHERE space_id = ?")
        .bind(space_id.to_string())
        .execute(&mut host_conn)
        .await
        .unwrap();
    let (backfill_res, revoke_res) = tokio::join!(
        fixture
            ._running
            .hosting
            .cp
            .ensure_space_member_subjects(space_id),
        fixture
            ._running
            .hosting
            .revoke_all(&member_subject, race_session.id),
    );
    backfill_res.expect("concurrent backfill");
    let revoked = revoke_res
        .expect("concurrent revoke_all")
        .expect("revoke_all must never falsely miss when another task wins backfill");
    assert!(revoked.contains(&race_session.id));
}

#[tokio::test]
async fn a_single_space_operator_prices_hosted_compute_but_cannot_edit_directory_billing() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    use neha_space::server::DelegatedModels as _;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space lookup")
        .expect("the default Space");

    // Hosted Compute prices the one Space its Operator already owns, so both
    // compute switches are accepted on a single-Space deployment.
    let priced = fixture
        .patch(
            "/api/host/admin/billing/config",
            &cookie,
            json!({
                "hosted_compute_rate_micro_usd_per_hour": 65_000,
                "hosted_compute_paused": true,
            }),
        )
        .await;
    assert_eq!(priced.status(), StatusCode::OK);
    let priced: Value = priced.json().await.expect("the priced config");
    assert_eq!(
        priced["config"]["hosted_compute_rate_micro_usd_per_hour"],
        json!(65_000)
    );
    assert_eq!(
        priced["config"]["hosted_compute_rate_configured"],
        json!(true)
    );
    assert_eq!(priced["config"]["hosted_compute_paused"], json!(true));
    assert!(
        fixture
            ._running
            .hosting
            .account_credit(space_id, None)
            .await
            .unwrap()
            .is_none(),
        "a priced single-Space deployment must not fabricate an exhausted credit pool"
    );

    // An explicit $0 is Free and stays authoritative over any environment
    // default, and the pause clears independently.
    let free = fixture
        .patch(
            "/api/host/admin/billing/config",
            &cookie,
            json!({
                "hosted_compute_rate_micro_usd_per_hour": 0,
                "hosted_compute_paused": false,
            }),
        )
        .await;
    assert_eq!(free.status(), StatusCode::OK);
    let free: Value = free.json().await.expect("the free config");
    assert_eq!(
        free["config"]["hosted_compute_rate_micro_usd_per_hour"],
        json!(0)
    );
    assert_eq!(
        free["config"]["hosted_compute_rate_configured"],
        json!(true)
    );
    assert_eq!(free["config"]["hosted_compute_paused"], json!(false));

    // Directory-wide billing still belongs to a multi-Space deployment.
    for payload in [
        json!({ "default_initial_credit_micro_usd": 5_000 }),
        json!({ "catalog_credits_per_usd": 720 }),
        json!({ "resync_catalog_prices": true }),
    ] {
        let rejected = fixture
            .patch("/api/host/admin/billing/config", &cookie, payload)
            .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            rejected.json::<Value>().await.expect("the refusal")["message"],
            json!("a single-Space deployment hosts its default Space only")
        );
    }
}

#[tokio::test]
async fn a_hosted_single_space_offers_the_browser_connect_ceremony_on_its_public_origin() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;

    let pair = fixture
        .post("/api/host/connect/pair", Some(&cookie), json!({}))
        .await;
    assert_eq!(
        pair.status(),
        StatusCode::OK,
        "{}",
        pair.text().await.unwrap()
    );
    let pair: Value = pair.json().await.expect("the pairing");
    let nonce = pair["nonce"].as_str().expect("a nonce").to_owned();
    assert_eq!(
        pair["connect_url"],
        json!(format!("{ORIGIN}/connect?pair={nonce}"))
    );

    let start = fixture
        .post("/api/host/connect/start", None, json!({"pair": nonce}))
        .await;
    assert_eq!(
        start.status(),
        StatusCode::OK,
        "{}",
        start.text().await.unwrap()
    );
    let binding = session_cookie(&start, "__Secure-neha_connect");
    let started: Value = start.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();

    let approved = fixture
        .post(
            "/api/host/devices/approve",
            Some(&cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(
        approved.status(),
        StatusCode::OK,
        "{}",
        approved.text().await.unwrap()
    );

    let polled = fixture
        .post(
            &format!("/api/host/connect/{device}/poll"),
            Some(&binding),
            json!({}),
        )
        .await;
    assert_eq!(
        polled.status(),
        StatusCode::OK,
        "{}",
        polled.text().await.unwrap()
    );
    let host_cookie = session_cookie(&polled, "__Host-neha_host");
    let polled: Value = polled.json().await.expect("the poll answer");
    assert_eq!(polled["status"], json!("approved"));

    let me = fixture.get("/api/host/me", Some(&host_cookie)).await;
    assert_eq!(me.status(), StatusCode::OK, "{}", me.text().await.unwrap());
}

#[tokio::test]
async fn standalone_console_serves_console_shell_and_system_config_while_local_serves_space_shell()
{
    let local = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let _local_cookie = local.set_up(false).await;
    let local_admin = local.get("/admin", None).await;
    assert_eq!(local_admin.status(), StatusCode::OK);
    assert!(
        local_admin
            .text()
            .await
            .expect("local /admin html")
            .contains("<title>Neha</title>"),
        "Local /admin must keep serving index.html"
    );
    let local_console = local.get("/console/account", None).await;
    assert_eq!(local_console.status(), StatusCode::OK);
    let local_console = local_console
        .text()
        .await
        .expect("local /console/account html");
    assert!(
        local_console.contains("<title>Neha</title>") && !local_console.contains("console-page"),
        "a Local deployment has no Console shell: {local_console}"
    );
    for path in [
        "/console.html",
        "/console.html/",
        "/host.html",
        "/host.html/",
    ] {
        let page = local.get(path, None).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        let body = page.text().await.expect("the local html");
        assert!(
            body.contains("<title>Neha</title>") && !body.contains("console-page"),
            "Local {path} must fall back to the Space shell: {body}"
        );
    }

    let hosted = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let owner_cookie = hosted.set_up(true).await;
    let hosted_admin = hosted.get("/admin", Some(&owner_cookie)).await;
    assert_eq!(hosted_admin.status(), StatusCode::OK);
    assert!(
        hosted_admin
            .text()
            .await
            .expect("standalone /admin html")
            .contains("console-page"),
        "Standalone /admin must serve console.html even after the default Space is active"
    );

    let system = hosted
        .get("/api/host/admin/system", Some(&owner_cookie))
        .await;
    assert_eq!(system.status(), StatusCode::OK);
    let system: Value = system.json().await.expect("admin system snapshot");
    assert_eq!(system["deployment_mode"], json!("standalone"));
    assert_eq!(system["address_mode"], json!("single_origin"));
    assert_eq!(system["ux_mode"], json!("single"));
    assert_eq!(system["database_backend"], json!("sqlite"));
    assert_eq!(system["storage_backend"], json!("local"));

    let billing = hosted
        .get("/api/host/admin/billing/config", Some(&owner_cookie))
        .await;
    assert_eq!(billing.status(), StatusCode::OK);
    let billing: Value = billing.json().await.expect("admin billing config");
    assert_eq!(billing["config"]["hosted_compute_paused"], json!(false));

    // Space Owner renames the Space via the Space-origin route and /api/me carries is_operator.
    let me = hosted.get("/api/me", Some(&owner_cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);
    let me: Value = me.json().await.expect("/api/me");
    assert_eq!(me["is_operator"], json!(true));

    let renamed = hosted
        .patch(
            "/api/space/name",
            &owner_cookie,
            json!({ "name": "  Ops Space  " }),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::OK);
    assert_eq!(
        renamed.json::<Value>().await.expect("rename answer")["name"],
        json!("Ops Space")
    );
    let config: Value = hosted
        .get("/api/host/config", Some(&owner_cookie))
        .await
        .json()
        .await
        .expect("config");
    assert_eq!(config["space_name"], json!("Ops Space"));
    // A SingleOrigin deployment opens the Console on the Account section and
    // offers no Space creation or invitation joining; its Operator still runs
    // the deployment but has no multi-Space billing surface.
    let console = &config["console"];
    assert_eq!(console["default_section"], json!("account"));
    assert_eq!(
        console["spaces"],
        json!({"visible": true, "can_create": false})
    );
    assert_eq!(
        console["invitations"],
        json!({"received": false, "can_join_by_link": false, "pending_count": 0})
    );
    assert_eq!(console["account"]["credentials"], json!(true));
    assert_eq!(console["account"]["email"], json!(true));
    assert_eq!(console["account"]["sessions"], json!(true));
    assert_eq!(console["account"]["devices"], json!(true));
    assert_eq!(
        console["administration"],
        json!({
            "accounts": true,
            "admission": true,
            "account_invitations": false,
            "spaces": false,
            "models": false,
            "plugins": true,
            "credits": false,
            "hosted_compute": false,
            "system": true,
        })
    );
    // A SingleOrigin Standalone Operator manages Deployment plugins: the
    // capability is offered and the admin route reaches the Control Plane.
    let plugins = hosted
        .get("/api/host/admin/plugins", Some(&owner_cookie))
        .await;
    assert_eq!(plugins.status(), StatusCode::OK);
    let plugins: Value = plugins.json().await.expect("admin plugin settings");
    assert_eq!(plugins["source"], json!("config"));
    let updated = hosted
        .patch(
            "/api/host/admin/plugins",
            &owner_cookie,
            json!({
                "builtin_index": true,
                "hidden_builtins": ["notion"],
                "indexes": [],
                "sources": [],
                "allow_custom_mcp_urls": true,
            }),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated: Value = updated.json().await.expect("updated plugin settings");
    assert_eq!(updated["source"], json!("console"));
    let reset = hosted
        .post(
            "/api/host/admin/plugins/reset",
            Some(&owner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::OK);
    let reset: Value = reset.json().await.expect("reset plugin settings");
    assert_eq!(reset["source"], json!("config"));

    // Invite a regular Member and confirm they are refused Operator endpoints and Space rename.
    let invite = hosted
        .post("/api/space/invitations", Some(&owner_cookie), json!({}))
        .await;
    assert_eq!(invite.status(), StatusCode::OK);
    let invite_body: Value = invite.json().await.expect("invite");
    let token = invite_body["url"]
        .as_str()
        .and_then(|url| url.split('#').nth(1))
        .expect("invite token");
    let joined = hosted
        .post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token,
                "email": "member@example.test",
                "display_name": "Member",
                "password": "member-password-123",
            }),
        )
        .await;
    assert_eq!(joined.status(), StatusCode::OK);
    let member_cookie = session_cookie(&joined, "__Host-neha_host");

    let member_me: Value = hosted
        .get("/api/me", Some(&member_cookie))
        .await
        .json()
        .await
        .expect("member /api/me");
    assert_eq!(member_me["is_operator"], json!(false));
    let member_config: Value = hosted
        .get("/api/host/config", Some(&member_cookie))
        .await
        .json()
        .await
        .expect("the member's config");
    assert!(
        member_config["console"].get("administration").is_none(),
        "a non-Operator is offered no administration: {member_config}"
    );

    assert_eq!(
        hosted
            .get("/api/host/admin/system", Some(&member_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        hosted
            .get("/api/host/admin/billing/config", Some(&member_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        hosted
            .patch("/api/space/name", &member_cookie, json!({ "name": "Nope" }))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
}

/// A hosted SingleOrigin deployment serves the Console shell for the Console's
/// own routes and the legacy pages it absorbed, at every trailing-slash
/// spelling, and the Space shell for everything else.
#[tokio::test]
async fn a_hosted_single_origin_serves_the_console_shell_on_every_console_path() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    for path in [
        "/console",
        "/console/",
        "/console/account",
        "/console/spaces",
        "/console/admin",
        "/account",
        "/your-spaces",
        "/admin",
        "/console.html",
        "/console.html/",
        "/host.html",
        "/host.html/",
    ] {
        let page = fixture.get(path, Some(&cookie)).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        let body = page.text().await.expect("the console html");
        assert!(
            body.contains("console-page") && body.contains("/assets/console.js"),
            "Standalone {path} must serve console.html: {body}"
        );
    }
    for path in [
        "/console-other",
        "/account-extra",
        "/your-spaces-extra",
        "/settings",
    ] {
        let page = fixture.get(path, Some(&cookie)).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        let body = page.text().await.expect("the space html");
        assert!(
            body.contains("<title>Owner</title>")
                && body.contains(r#"<meta name="apple-mobile-web-app-title" content="Owner" />"#)
                && !body.contains("console-page"),
            "{path} must stay a signed-in Space path: {body}"
        );
    }
}

#[tokio::test]
async fn a_hosted_single_origin_space_ignores_the_local_machine_name() {
    let hosted = SingleFixture::start_with_local_space_name(
        neha_space::config::DeploymentMode::Standalone,
        true,
        false,
        "Studio Mac",
    )
    .await;
    let cookie = hosted.set_up(true).await;
    let config: Value = hosted
        .get("/api/host/config", Some(&cookie))
        .await
        .json()
        .await
        .expect("the hosted deployment config");
    assert_eq!(
        config["space_name"],
        json!("Owner"),
        "a Hosted Space keeps the Owner's display name, never the machine name"
    );

    // A visitor with no session reads the static shell and manifest: both
    // keep the "Neha" fallback and neither carries the machine name.
    let page = hosted.get("/", None).await;
    assert_eq!(page.status(), StatusCode::OK);
    let body = page.text().await.expect("the anonymous shell");
    assert!(
        body.contains("<title>Neha</title>")
            && body.contains(r#"<meta name="apple-mobile-web-app-title" content="Neha" />"#),
        "{body}"
    );
    assert!(!body.contains("Studio Mac"), "{body}");
    let manifest = hosted.get("/manifest.webmanifest", None).await;
    assert_eq!(manifest.status(), StatusCode::OK);
    let manifest: Value = manifest.json().await.expect("the anonymous manifest");
    assert_eq!(manifest["name"], json!("Neha"));

    // The signed-in page names the Space after its Owner alone.
    let page = hosted.get("/", Some(&cookie)).await;
    assert_eq!(page.status(), StatusCode::OK);
    let body = page.text().await.expect("the signed-in shell");
    assert!(body.contains("<title>Owner</title>"), "{body}");
    assert!(!body.contains("Studio Mac"), "{body}");
}

#[tokio::test]
async fn a_signed_in_space_names_the_pwa_shell_and_manifest() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;

    // Before the first Space exists, the Local root still serves the guarded
    // fallback shell and manifest, so a shared cache can never mix readers.
    for path in ["/", "/manifest.webmanifest"] {
        let response = fixture.get(path, None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some("private, no-cache"),
            "{path}"
        );
        assert_eq!(
            response
                .headers()
                .get("vary")
                .and_then(|value| value.to_str().ok()),
            Some("Cookie"),
            "{path}"
        );
        let body = response.text().await.expect("the pre-setup answer");
        if path == "/manifest.webmanifest" {
            let manifest: Value = serde_json::from_str(&body).expect("the anonymous manifest");
            assert_eq!(manifest["name"], json!("Neha"), "{path}");
        } else {
            assert!(body.contains("<title>Neha</title>"), "{path}: {body}");
        }
    }

    // Sign in, then use a name whose characters must be escaped in HTML and
    // stay valid JSON.
    let cookie = fixture.set_up(false).await;
    let name = r#"A & B <"Test">'s Mac"#;
    let renamed = fixture
        .patch("/api/space/name", &cookie, json!({ "name": name }))
        .await;
    assert_eq!(renamed.status(), StatusCode::OK);

    // Without a session the shell, every SPA fallback, and the manifest keep
    // the static "Neha" answer and the shared-cache guards.
    for path in ["/", "/chats", "/manifest.webmanifest"] {
        let response = fixture.get(path, None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some("private, no-cache"),
            "{path}"
        );
        assert_eq!(
            response
                .headers()
                .get("vary")
                .and_then(|value| value.to_str().ok()),
            Some("Cookie"),
            "{path}"
        );
        let body = response.text().await.expect("the anonymous answer");
        if path == "/manifest.webmanifest" {
            let manifest: Value = serde_json::from_str(&body).expect("the anonymous manifest");
            assert_eq!(manifest["name"], json!("Neha"), "{path}");
            assert_eq!(manifest["short_name"], json!("Neha"), "{path}");
        } else {
            assert!(body.contains("<title>Neha</title>"), "{path}: {body}");
            assert!(
                body.contains(r#"<meta name="apple-mobile-web-app-title" content="Neha" />"#),
                "{path}: {body}"
            );
            assert!(
                !body.contains(name),
                "{path} must not leak the Space name: {body}"
            );
        }
    }

    // A stale or foreign cookie is not a session either.
    let rejected = fixture.get("/", Some("neha_host=not-a-live-session")).await;
    let rejected_body = rejected.text().await.expect("the rejected answer");
    assert!(rejected_body.contains("<title>Neha</title>"));
    assert!(!rejected_body.contains(name));
    let rejected_manifest = fixture
        .get(
            "/manifest.webmanifest",
            Some("neha_host=not-a-live-session"),
        )
        .await;
    let rejected_manifest: Value = rejected_manifest
        .json()
        .await
        .expect("the rejected manifest");
    assert_eq!(rejected_manifest["name"], json!("Neha"));

    let escaped = "A &amp; B &lt;&quot;Test&quot;&gt;&#39;s Mac";
    for path in ["/", "/chats"] {
        let page = fixture.get(path, Some(&cookie)).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        assert_eq!(
            page.headers()
                .get("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some("private, no-cache"),
            "{path}"
        );
        assert_eq!(
            page.headers()
                .get("vary")
                .and_then(|value| value.to_str().ok()),
            Some("Cookie"),
            "{path}"
        );
        let body = page.text().await.expect("the signed-in page");
        assert!(
            body.contains(&format!(
                r#"<meta name="apple-mobile-web-app-title" content="{escaped}" />"#
            )),
            "{path}: {body}"
        );
        assert!(
            body.contains(&format!("<title>{escaped}</title>")),
            "{path}: {body}"
        );
        assert!(
            body.contains(&format!(
                "<meta name=\"neha-build\" content=\"{CLIENT_RELEASE}\">"
            )),
            "{path} must keep the rest of the shell intact: {body}"
        );
        assert!(
            !body.contains("<title>Neha</title>"),
            "{path} must replace the static title: {body}"
        );
        assert!(
            !body.contains(name),
            "{path} must not carry the raw name: {body}"
        );
    }

    let manifest = fixture.get("/manifest.webmanifest", Some(&cookie)).await;
    assert_eq!(
        manifest
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/manifest+json")
    );
    assert_eq!(
        manifest
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("private, no-cache")
    );
    assert_eq!(
        manifest
            .headers()
            .get("vary")
            .and_then(|value| value.to_str().ok()),
        Some("Cookie")
    );
    let manifest: Value = manifest.json().await.expect("the signed-in manifest");
    assert_eq!(manifest["name"], json!(name));
    assert_eq!(manifest["short_name"], json!(name));
    assert_eq!(manifest["display"], json!("standalone"));
    assert_eq!(manifest["start_url"], json!("/"));

    // The recovery route shares the same signed-in title while staying
    // unstored, and an anonymous caller still gets the fallback.
    let shell = fixture.get("/api/shell", Some(&cookie)).await;
    assert_eq!(shell.status(), StatusCode::OK);
    assert_eq!(
        shell
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        shell
            .headers()
            .get("vary")
            .and_then(|value| value.to_str().ok()),
        Some("Cookie")
    );
    let shell_body = shell.text().await.expect("the recovery shell");
    assert!(
        shell_body.contains(&format!("<title>{escaped}</title>")),
        "{shell_body}"
    );

    let anonymous_shell = fixture.get("/api/shell", None).await;
    let anonymous_shell = anonymous_shell
        .text()
        .await
        .expect("the anonymous recovery shell");
    assert!(
        anonymous_shell.contains("<title>Neha</title>"),
        "{anonymous_shell}"
    );
}

#[tokio::test]
async fn host_shell_caches_fonts_and_icons_and_answers_304_on_matching_etag() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let ui = directory.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).expect("assets dir");
    std::fs::create_dir_all(ui.join("fonts")).expect("fonts dir");
    std::fs::create_dir_all(ui.join("icons")).expect("icons dir");
    std::fs::write(
        ui.join("console.html"),
        "<!doctype html><html class=\"console-page\"><title>Neha</title></html>",
    )
    .expect("console.html");
    std::fs::write(ui.join("fonts/Inter-latin.woff2"), b"woff2-bytes").expect("font");
    std::fs::write(ui.join("icons/neha-mark.png"), b"png-bytes").expect("icon");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("addr");
    let config = Config {
        root: directory.path().to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: Some(ui),
        multi_space: true,
        worker_config: None,
        mailer: None,
    };
    let running = Hosting::start_for_test(
        config,
        listener,
        neha_space::config::DeploymentMode::Standalone,
    )
    .await
    .expect("hosting");

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let font = client
        .get(format!("http://{address}/fonts/Inter-latin.woff2"))
        .header("host", DOMAIN)
        .send()
        .await
        .expect("font GET");
    assert_eq!(font.status(), StatusCode::OK);
    assert_eq!(
        font.headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=604800")
    );
    let font_etag = font
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .expect("font ETag")
        .to_owned();

    let font_304 = client
        .get(format!("http://{address}/fonts/Inter-latin.woff2"))
        .header("host", DOMAIN)
        .header("if-none-match", &font_etag)
        .send()
        .await
        .expect("font conditional GET");
    assert_eq!(font_304.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        font_304
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok()),
        Some(font_etag.as_str())
    );
    assert_eq!(
        font_304
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=604800")
    );
    assert!(
        font_304.headers().contains_key("content-security-policy"),
        "304 must retain Host security headers"
    );
    assert!(font_304.bytes().await.expect("304 body").is_empty());

    let icon = client
        .get(format!("http://{address}/icons/neha-mark.png"))
        .header("host", DOMAIN)
        .send()
        .await
        .expect("icon GET");
    assert_eq!(icon.status(), StatusCode::OK);
    assert_eq!(
        icon.headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=86400")
    );
    assert!(icon.headers().contains_key("etag"));

    running.shutdown().await;
}
