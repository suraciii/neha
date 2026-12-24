//! The deployment's root domain and one Space, through the real listener.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::{delete, get, post};
use futures_util::{SinkExt as _, StreamExt as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventKind};
use neha::seq::Seq;
use neha::surface::{ClientFrame, CommandCall, PROTOCOL_VERSION, ServerFrame};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use neha_space::config::Storage;
use neha_space::transport::SharedTransport;

use neha_host::{Config, HostAccount, HostStore, Mailer};

use super::{Hosting, RunningHosting};

mod admin;
mod admission;
#[cfg(feature = "postgres")]
mod auth_state;
mod billing;
mod channel;
mod custom_domains;
mod desktop_local;
mod downloads;
mod dual_origin;
mod email_change;
mod external;
mod identity;
mod import_export;
mod invitations;
mod landing;
mod mail_smtp;
mod mail_test;
mod membership;
mod plugins;
#[cfg(feature = "postgres")]
mod postgres_tests;
mod security;
mod settings;
mod single_origin;
mod spaces;
mod web_search;

#[test]
fn each_deployment_policy_states_its_own_sign_in_and_egress_rules() {
    use neha_space::config::{
        AddressMode, DeploymentMode, DeploymentPolicy, SecurityPolicy, UxMode,
    };

    let local = DeploymentPolicy::resolve(DeploymentMode::Local, false, None, false, false, None)
        .expect("a Local policy");
    assert_eq!(local.ux_mode, UxMode::Single);
    assert_eq!(
        local.address_mode,
        AddressMode::SingleOrigin {
            default_address: "default".to_owned()
        }
    );
    assert_eq!(
        local.security,
        SecurityPolicy {
            require_email: false,
            allow_private_endpoints: true,
            ..SecurityPolicy::default()
        }
    );

    let hosted_single =
        DeploymentPolicy::resolve(DeploymentMode::Standalone, false, None, false, false, None)
            .expect("a Hosted single-Space policy");
    assert_eq!(hosted_single.ux_mode, UxMode::Single);
    assert!(hosted_single.security.require_email);
    assert_eq!(hosted_single.max_spaces, Some(1));

    let cluster_single = DeploymentPolicy::resolve(
        DeploymentMode::Cluster,
        false,
        Some(DOMAIN),
        false,
        false,
        None,
    )
    .expect("a Cluster single-Space policy");
    assert!(cluster_single.security.require_email);
    assert_eq!(cluster_single.max_spaces, Some(1));

    let hosted_multi = DeploymentPolicy::resolve(
        DeploymentMode::Standalone,
        true,
        Some("neha.test"),
        false,
        false,
        Some(5),
    )
    .expect("a multi-Space policy");
    assert_eq!(hosted_multi.ux_mode, UxMode::Multi);
    assert_eq!(
        hosted_multi.address_mode,
        AddressMode::Subdomain {
            domain: "neha.test".to_owned()
        }
    );
    assert!(hosted_multi.security.require_email);
    assert!(!hosted_multi.security.allow_private_endpoints);
    assert_eq!(hosted_multi.max_spaces, Some(5));

    let no_domain =
        DeploymentPolicy::resolve(DeploymentMode::Standalone, true, None, false, false, None);
    assert!(
        no_domain.is_err(),
        "a multi-Space deployment needs a domain"
    );

    // Explicit private-endpoint overrides apply cleanly without forking deployment policy.
    assert!(
        hosted_multi
            .clone()
            .with_private_endpoints(Some(true))
            .security
            .allow_private_endpoints
    );
    assert!(
        !local
            .clone()
            .with_private_endpoints(Some(false))
            .security
            .allow_private_endpoints
    );
    assert_eq!(
        neha_host::RegistrationMode::parse("open").unwrap(),
        neha_host::RegistrationMode::Open
    );
    assert_eq!(
        neha_host::RegistrationMode::parse("invite-only").unwrap(),
        neha_host::RegistrationMode::InviteOnly
    );
    assert!(neha_host::RegistrationMode::parse("bogus").is_err());
}

#[tokio::test]
async fn a_temporarily_unavailable_store_logs_no_response_body() {
    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    if std::env::var_os("NEHA_TEST_S3").is_none() {
        return;
    }
    #[derive(Clone, Default)]
    struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
    struct Record(Vec<String>);
    impl Visit for Record {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }
    impl<S: Subscriber> Layer<S> for Fields {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Record(Vec::new());
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    let body = "<?xml version=\"1.0\"?><Error><Code>ServiceUnavailable</Code>\
                <Message>REVIEW_PRIVATE_RESPONSE_SENTINEL</Message></Error>";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let address = listener.local_addr().expect("an address");
    let app = axum::Router::new()
        .fallback(move || async move { (StatusCode::SERVICE_UNAVAILABLE, body) });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let storage = Storage::S3(neha_space::config::S3Storage {
        bucket: "neha".to_owned(),
        region: "us-east-1".to_owned(),
        prefix: "logs".to_owned(),
        endpoint: format!("http://{address}"),
        profile: None,
        virtual_host: false,
        sse_kms_key_id: None,
    });
    Hosting::check_deployment_storage(&storage)
        .await
        .expect("a temporary outage lets the deployment start");

    task.abort();
    let records = fields.0.lock().unwrap().clone();
    let flat: Vec<&String> = records.iter().flatten().collect();
    assert!(
        flat.iter()
            .any(|field| field.as_str() == "event=hosting.storage.unavailable"),
        "{records:?}"
    );
    assert!(
        flat.iter().any(|field| field.as_str() == "storage_kind=s3"),
        "{records:?}"
    );
    assert!(
        flat.iter().any(|field| field.starts_with("error_kind=")),
        "{records:?}"
    );
    assert!(
        !flat
            .iter()
            .any(|field| field.contains("REVIEW_PRIVATE_RESPONSE_SENTINEL")),
        "the store's response body leaked: {records:?}"
    );
}

#[tokio::test]
async fn two_hostings_keep_their_own_deployment_policy() {
    use neha_space::config::{AddressMode, UxMode};

    let single_directory = tempfile::tempdir().expect("a temporary directory");
    let single_store = HostStore::open(single_directory.path())
        .await
        .expect("the host store");
    let single = Hosting::for_test(
        Config {
            root: single_directory.path().to_path_buf(),
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            storage: Storage::Local,
            worker_config: None,
            mailer: None,
        },
        single_store,
    );

    let multi_directory = tempfile::tempdir().expect("a temporary directory");
    let multi_store = HostStore::open(multi_directory.path())
        .await
        .expect("the host store");
    let multi = Hosting::for_test(
        Config {
            root: multi_directory.path().to_path_buf(),
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            storage: Storage::Local,
            worker_config: None,
            mailer: None,
        },
        multi_store,
    );

    assert_eq!(single.cp.policy.ux_mode, UxMode::Single);
    assert!(matches!(
        single.cp.policy.address_mode,
        AddressMode::SingleOrigin { .. }
    ));
    assert!(single.cp.policy.security.allow_private_endpoints);
    assert_eq!(multi.cp.policy.ux_mode, UxMode::Multi);
    assert!(matches!(
        multi.cp.policy.address_mode,
        AddressMode::Subdomain { .. }
    ));
    assert!(!multi.cp.policy.security.allow_private_endpoints);

    // Both run in this process, and building the strict one must not change
    // the permissive one built before it.
    assert!(
        neha_space::test_support::transport::model_post(
            &single.shared_transport,
            "http://127.0.0.1:1/v1/chat",
        )
        .is_ok()
    );
    assert!(matches!(
        neha_space::test_support::transport::model_post(
            &multi.shared_transport,
            "http://127.0.0.1:1/v1/chat",
        ),
        Err(neha_model_client::ModelError::Transport { .. })
    ));
}

#[tokio::test]
async fn a_multi_space_pool_refuses_a_loopback_destination() {
    use neha_space::config::{DeploymentMode, DeploymentPolicy};

    let policy = DeploymentPolicy::resolve(
        DeploymentMode::Standalone,
        true,
        Some(DOMAIN),
        false,
        false,
        None,
    )
    .expect("a multi-Space policy");
    let transport = SharedTransport::new(policy.security).expect("the shared HTTP pools");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback listener");
    let port = listener.local_addr().expect("a loopback address").port();
    let app = Router::new().route("/", get(|| async { "reachable" }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let url = format!("http://localhost:{port}/");
    let control = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("a permissive control client");
    assert_eq!(
        control
            .get(&url)
            .send()
            .await
            .expect("the loopback fixture is reachable")
            .status(),
        StatusCode::OK
    );
    assert!(
        neha_space::test_support::transport::model_http(&transport)
            .get(&url)
            .send()
            .await
            .is_err(),
        "the Model pool must refuse a loopback destination in a multi-Space deployment"
    );
    assert!(
        neha_space::test_support::transport::catalog_http(&transport)
            .get(&url)
            .send()
            .await
            .is_err(),
        "the catalog pool must refuse a loopback destination in a multi-Space deployment"
    );
    server.abort();
}

/// A multi-Space Standalone deployment runs its Owner's control in-process.
/// The internal routes exist only on Cluster Space Pods, behind the signed
/// Gateway, so a loopback request from a Bot's sandbox cannot revoke sessions
/// or stop another Space's Workers.
#[tokio::test]
async fn a_multi_space_standalone_refuses_the_internal_control_routes() {
    let fixture = Fixture::start_multi().await;
    let space = "01890a5d-ac96-774b-bcce-b302099a8057";
    for action in ["session-revoke", "stop-workers", "unfreeze", "wake"] {
        let response = fixture
            .post(
                &format!("/internal/spaces/{space}/{action}"),
                DOMAIN,
                None,
                json!({"keep_data": true, "epoch": 1}),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{action} must be absent on a multi-Space Standalone deployment"
        );
    }
}

const DOMAIN: &str = "neha.test";
const ORIGIN: &str = "https://neha.test";
const CLIENT_RELEASE: &str = "hosting-test";

struct Fixture {
    _running: RunningHosting,
    base: String,
    client: reqwest::Client,
    _directory: TempDir,
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with(None).await
    }

    async fn start_with(worker_config: Option<neha_supervisor_client::WorkerConfig>) -> Self {
        Self::start_with_options(worker_config, None, Storage::Local).await
    }

    /// Starts a SingleOrigin Hosted deployment distributing explicit installers.
    async fn start_with_downloads(downloads: neha_host::client_downloads::ClientDownloads) -> Self {
        Self::start_with_options_and_multi_for_deployment_and_downloads(
            None,
            None,
            Storage::Local,
            false,
            neha_space::config::DeploymentMode::Standalone,
            None,
            Some(downloads),
        )
        .await
    }

    /// Starts a Multi-Space Hosted deployment distributing explicit installers.
    async fn start_multi_with_downloads(
        downloads: neha_host::client_downloads::ClientDownloads,
    ) -> Self {
        Self::start_with_options_and_multi_for_deployment_and_downloads(
            None,
            None,
            Storage::Local,
            true,
            neha_space::config::DeploymentMode::Standalone,
            None,
            Some(downloads),
        )
        .await
    }

    async fn start_with_deployment(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        deployment: neha_space::config::DeploymentMode,
    ) -> Self {
        Self::start_with_options_and_multi_for_deployment(
            worker_config,
            None,
            Storage::Local,
            false,
            deployment,
        )
        .await
    }

    async fn start_with_mailer(mailer: Mailer) -> Self {
        Self::start_with_options(None, Some(mailer), Storage::Local).await
    }

    async fn start_with_options(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
    ) -> Self {
        Self::start_with_options_and_multi(worker_config, mailer, storage, true).await
    }

    async fn start_multi() -> Self {
        Self::start_with_options_and_multi(None, None, Storage::Local, true).await
    }

    async fn start_multi_with_auth(auth: neha_space::config::AuthConfig) -> Self {
        Self::start_with_options_and_multi_for_deployment_and_auth(
            None,
            None,
            Storage::Local,
            true,
            neha_space::config::DeploymentMode::Standalone,
            Some(auth),
        )
        .await
    }

    async fn start_with_options_and_multi(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
        multi_space: bool,
    ) -> Self {
        Self::start_with_options_and_multi_for_deployment(
            worker_config,
            mailer,
            storage,
            multi_space,
            neha_space::config::DeploymentMode::Standalone,
        )
        .await
    }

    async fn start_with_options_and_multi_for_deployment(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
        multi_space: bool,
        deployment: neha_space::config::DeploymentMode,
    ) -> Self {
        Self::start_with_options_and_multi_for_deployment_and_auth(
            worker_config,
            mailer,
            storage,
            multi_space,
            deployment,
            None,
        )
        .await
    }

    async fn start_with_options_and_multi_for_deployment_and_auth(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
        multi_space: bool,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
    ) -> Self {
        Self::start_with_options_and_multi_for_deployment_and_downloads(
            worker_config,
            mailer,
            storage,
            multi_space,
            deployment,
            auth,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_with_options_and_multi_for_deployment_and_downloads(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
        multi_space: bool,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
        client_downloads: Option<neha_host::client_downloads::ClientDownloads>,
    ) -> Self {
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
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let config = Config {
            root: directory.path().to_path_buf(),
            storage,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: Some(ui),
            multi_space,
            worker_config,
            mailer,
        };
        let running = match (auth, client_downloads) {
            (Some(auth), None) => {
                Hosting::start_for_test_with_auth(config, listener, deployment, auth)
                    .await
                    .expect("the deployment starts")
            }
            (None, Some(downloads)) => Hosting::start_for_test_with_client_downloads(
                config, listener, deployment, downloads,
            )
            .await
            .expect("the deployment starts"),
            (None, None) => Hosting::start_for_test(config, listener, deployment)
                .await
                .expect("the deployment starts"),
            (Some(_), Some(_)) => {
                panic!("no fixture starts with both an injected auth and a distribution")
            }
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");

        Self {
            _directory: directory,
            _running: running,
            base,
            client,
        }
    }

    async fn get(&self, path: &str, host: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .get(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host);
        if path.starts_with("/__auth") {
            request = request.header(reqwest::header::REFERER, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn post(
        &self,
        path: &str,
        host: &str,
        cookie: Option<&str>,
        body: serde_json::Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .json(&body);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn put(
        &self,
        path: &str,
        host: &str,
        cookie: Option<&str>,
        body: serde_json::Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .put(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .json(&body);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    /// Sends one request as a desktop main process does: without `Origin`.
    async fn post_without_origin(
        &self,
        path: &str,
        host: &str,
        body: serde_json::Value,
    ) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .json(&body)
            .send()
            .await
            .expect("a response")
    }

    async fn delete(&self, path: &str, host: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .delete(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn patch(
        &self,
        path: &str,
        host: &str,
        cookie: Option<&str>,
        body: serde_json::Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .patch(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .json(&body);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn create_invitation(&self, cookie: &str, quota: u32) -> Value {
        let created = self
            .post(
                "/api/host/invitations",
                DOMAIN,
                Some(cookie),
                json!({"quota": quota}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        created.json::<Value>().await.expect("an invitation")
    }

    async fn list_invitations(&self, cookie: &str) -> Value {
        let listed = self
            .get("/api/host/invitations", DOMAIN, Some(cookie))
            .await;
        assert_eq!(listed.status(), StatusCode::OK);
        listed.json::<Value>().await.expect("invitations")
    }

    async fn account_cookie(&self, email: &str, quota: u32) -> (HostAccount, String) {
        self.account_cookie_named(email, "Member", quota).await
    }

    async fn account_cookie_named(
        &self,
        email: &str,
        display_name: &str,
        quota: u32,
    ) -> (HostAccount, String) {
        let account = self
            ._running
            .hosting
            .cp
            .store
            .create_account(email, display_name, "unused-password-hash", false, quota)
            .await
            .expect("an account");
        let token = self
            ._running
            .hosting
            .cp
            .issue_host_session(account.id, "browser", "")
            .await
            .expect("a session");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static(DOMAIN),
        );
        let cookie = self._running.hosting.cp.session_cookie(&headers, &token);
        (account, cookie)
    }

    async fn redeem_account(&self, root_cookie: &str, email: &str, quota: u32) -> (Value, String) {
        let created = self.create_invitation(root_cookie, quota).await;
        let redeemed = self
            .post(
                "/api/host/invitations/redeem",
                DOMAIN,
                None,
                json!({
                    "token": invitation_token(&created),
                    "email": email,
                    "display_name": "Member",
                    "password": "correct horse battery",
                }),
            )
            .await;
        assert_eq!(redeemed.status(), StatusCode::OK);
        let cookie = session_cookie(&redeemed, "__Host-neha_host");
        let account = redeemed.json::<Value>().await.expect("an Account");
        (account, cookie)
    }

    fn token(&self) -> String {
        std::fs::read_to_string(self._directory.path().join("host/operator-token"))
            .expect("the operator token file")
            .trim()
            .to_owned()
    }
}

impl Fixture {
    async fn set_up(&self) -> String {
        let setup = self
            .post(
                "/api/host/setup",
                DOMAIN,
                None,
                json!({
                    "token": self.token(),
                    "email": "owner@example.com",
                    "display_name": "Owner",
                    "password": "correct horse battery",
                }),
            )
            .await;
        let status = setup.status();
        let cookie = (status == StatusCode::OK).then(|| session_cookie(&setup, "__Host-neha_host"));
        let body = setup.text().await.expect("the setup response");
        assert_eq!(status, StatusCode::OK, "{body}");
        cookie.expect("the session cookie")
    }

    async fn open_space(&self, root_cookie: &str, name: &str) -> (String, String) {
        let space = self.create_space(root_cookie, name).await;
        let id = space["id"].as_str().expect("an id");
        let address = space["address"].as_str().expect("an address");
        self.enter_space(root_cookie, id, address).await
    }

    async fn create_space(&self, root_cookie: &str, name: &str) -> Value {
        let created = self
            .post(
                "/api/host/spaces",
                DOMAIN,
                Some(root_cookie),
                json!({"name": name}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        let created = created.json::<serde_json::Value>().await.expect("a Space");
        created["space"].clone()
    }

    async fn create_space_with_address(
        &self,
        root_cookie: &str,
        name: &str,
        address: &str,
    ) -> reqwest::Response {
        self.post(
            "/api/host/spaces",
            DOMAIN,
            Some(root_cookie),
            json!({"name": name, "address": address}),
        )
        .await
    }

    async fn delete_space(&self, root_cookie: &str, id: &str, name: &str) -> reqwest::Response {
        self.post(
            &format!("/api/host/spaces/{id}/delete"),
            DOMAIN,
            Some(root_cookie),
            json!({"name": name}),
        )
        .await
    }

    async fn set_space_deleted_at(&self, id: &str, deleted_at: i64) {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self._directory.path().join("host/host.db"));
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the host database");
        sqlx::query("UPDATE host_spaces SET deleted_at = ? WHERE id = ?")
            .bind(deleted_at)
            .bind(id)
            .execute(&pool)
            .await
            .expect("the aged deletion");
        pool.close().await;
    }

    async fn enter_space(&self, root_cookie: &str, id: &str, address: &str) -> (String, String) {
        let entered = self
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(root_cookie),
                json!({}),
            )
            .await;
        if entered.status() != StatusCode::OK {
            let body = entered.text().await.unwrap_or_default();
            panic!("enter Space failed: {body}");
        }
        let entered = entered
            .json::<serde_json::Value>()
            .await
            .expect("a handoff");
        let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
        self.exchange_handoff(&handoff, address).await
    }

    async fn exchange_handoff(&self, handoff: &reqwest::Url, address: &str) -> (String, String) {
        let code = handoff
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .expect("a code");
        let host = format!("{address}.{DOMAIN}");
        let auth = self.get(&format!("/__auth?code={code}"), &host, None).await;
        assert!(
            auth.status().is_redirection(),
            "the handoff did not redirect: {} {:?}",
            auth.status(),
            auth.headers()
        );
        let cookie_name = auth
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|cookie| {
                let (name, _) = cookie.split_once('=')?;
                name.starts_with("__Host-neha_space_")
                    .then_some(name.to_owned())
            })
            .unwrap_or_else(|| {
                panic!(
                    "a Space cookie; location={:?}",
                    auth.headers().get(reqwest::header::LOCATION)
                )
            });
        let cookie = session_cookie(&auth, &cookie_name);
        (host, cookie)
    }

    async fn create_space_invitation(&self, cookie: &str, space_id: &str) -> Value {
        let (account, _) = self
            .root_account(cookie)
            .await
            .expect("the invitation caller");
        let space_id: Id = space_id.parse().expect("a Space id");
        let (url, invitation) = Box::pin(
            self._running
                .hosting
                .cp
                .create_space_invitation_idempotent(&account, space_id, None, 1, None, None, None),
        )
        .await
        .expect("a Space invitation");
        json!({"url": url, "invitation": invitation})
    }

    async fn root_account(
        &self,
        cookie: &str,
    ) -> Option<(HostAccount, neha_host::store::HostSession)> {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static(DOMAIN),
        );
        headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(cookie).expect("a cookie header"),
        );
        self._running.hosting.cp.session_from_cookie(&headers).await
    }

    async fn list_space_invitations(&self, cookie: Option<&str>, space_id: &str) -> TestAnswer {
        let Some(cookie) = cookie else {
            return error_answer(neha_host::types::HostingError::Unauthorized(
                "a session is required",
            ));
        };
        let Some((account, _)) = self.root_account(cookie).await else {
            return error_answer(neha_host::types::HostingError::Unauthorized(
                "a session is required",
            ));
        };
        let Ok(space_id) = space_id.parse::<Id>() else {
            return error_answer(neha_host::types::HostingError::NotFound("no such Space"));
        };
        if let Err(error) = Box::pin(self._running.hosting.sync_space_id(space_id)).await {
            return error_answer(error);
        }
        match Box::pin(
            self._running
                .hosting
                .cp
                .list_space_invitations(&account, space_id),
        )
        .await
        {
            Ok(invitations) => TestAnswer::ok(json!({"invitations": invitations})),
            Err(error) => error_answer(error),
        }
    }

    async fn revoke_space_invitation(
        &self,
        cookie: &str,
        space_id: &str,
        invitation_id: &str,
    ) -> TestAnswer {
        let Some((account, _)) = self.root_account(cookie).await else {
            return error_answer(neha_host::types::HostingError::Unauthorized(
                "a session is required",
            ));
        };
        let Ok(space_id) = space_id.parse::<Id>() else {
            return error_answer(neha_host::types::HostingError::NotFound("no such Space"));
        };
        let Ok(invitation_id) = invitation_id.parse::<Id>() else {
            return error_answer(neha_host::types::HostingError::NotFound(
                "no such invitation",
            ));
        };
        if let Err(error) = Box::pin(self._running.hosting.sync_space_id(space_id)).await {
            return error_answer(error);
        }
        match Box::pin(self._running.hosting.cp.revoke_space_invitation(
            &account,
            space_id,
            invitation_id,
        ))
        .await
        {
            Ok(()) => TestAnswer {
                status: StatusCode::NO_CONTENT,
                body: String::new(),
            },
            Err(error) => error_answer(error),
        }
    }

    async fn lookup_space_invitation(&self, token: &str) -> reqwest::Response {
        self.post(
            "/api/host/space-invitations/lookup",
            DOMAIN,
            None,
            json!({"token": token}),
        )
        .await
    }

    async fn verify_space_invitation(&self, token: &str, email: &str) -> reqwest::Response {
        self.post(
            "/api/host/space-invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": email}),
        )
        .await
    }

    async fn register_space_invitation(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password: &str,
        code: Option<&str>,
        local_name: Option<&str>,
    ) -> reqwest::Response {
        let mut body = json!({
            "token": token,
            "email": email,
            "display_name": display_name,
            "password": password,
        });
        if let Some(code) = code {
            body["code"] = json!(code);
        }
        if let Some(local_name) = local_name {
            body["local_name"] = json!(local_name);
        }
        self.post("/api/host/space-invitations/register", DOMAIN, None, body)
            .await
    }

    async fn accept_space_invitation(&self, cookie: &str, token: &str) -> reqwest::Response {
        self.accept_space_invitation_named(cookie, token, None)
            .await
    }

    async fn accept_space_invitation_named(
        &self,
        cookie: &str,
        token: &str,
        display_name: Option<&str>,
    ) -> reqwest::Response {
        let mut body = json!({"token": token});
        if let Some(display_name) = display_name {
            body["display_name"] = json!(display_name);
        }
        self.post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            Some(cookie),
            body,
        )
        .await
    }

    async fn list_space_members(&self, cookie: &str, space_id: &str) -> TestAnswer {
        let Some((account, _)) = self.root_account(cookie).await else {
            return error_answer(neha_host::types::HostingError::Unauthorized(
                "a session is required",
            ));
        };
        let Ok(space_id) = space_id.parse::<Id>() else {
            return error_answer(neha_host::types::HostingError::NotFound("no such Space"));
        };
        match Box::pin(self._running.hosting.space_members(&account, space_id)).await {
            Ok(members) => {
                let members: Vec<Value> = members
                    .into_iter()
                    .map(|member| {
                        json!({
                            "account_id": member.account_id,
                            "email": member.email,
                            "username": member.username,
                            "display_name": member.display_name,
                            "role": member.role,
                            "joined_at": member.joined_at,
                            "has_authenticator": member.has_authenticator,
                        })
                    })
                    .collect();
                TestAnswer::ok(json!({"members": members}))
            }
            Err(error) => error_answer(error),
        }
    }

    async fn remove_space_member(
        &self,
        cookie: &str,
        space_id: &str,
        account_id: Id,
    ) -> TestAnswer {
        let Some((account, _)) = self.root_account(cookie).await else {
            return error_answer(neha_host::types::HostingError::Unauthorized(
                "a session is required",
            ));
        };
        let Ok(space_id) = space_id.parse::<Id>() else {
            return error_answer(neha_host::types::HostingError::NotFound("no such Space"));
        };
        match Box::pin(
            self._running
                .hosting
                .remove_space_member(&account, space_id, account_id),
        )
        .await
        {
            Ok(()) => TestAnswer {
                status: StatusCode::NO_CONTENT,
                body: String::new(),
            },
            Err(error) => error_answer(error),
        }
    }
}

/// One helper answer with the subset of `reqwest::Response` the helpers need.
struct TestAnswer {
    status: StatusCode,
    body: String,
}

impl TestAnswer {
    fn ok(body: Value) -> Self {
        Self {
            status: StatusCode::OK,
            body: body.to_string(),
        }
    }

    fn status(&self) -> StatusCode {
        self.status
    }

    async fn json<T: serde::de::DeserializeOwned>(self) -> Result<T, serde_json::Error> {
        serde_json::from_str(&self.body)
    }

    async fn from_response(response: reqwest::Response) -> Self {
        let status = response.status();
        let body = response.text().await.expect("a response body");
        Self { status, body }
    }
}

fn error_answer(error: neha_host::types::HostingError) -> TestAnswer {
    let (status, body) =
        neha_host::control_plane::routes::HostApiError::from(error).into_test_body();
    TestAnswer {
        status,
        body: body.to_string(),
    }
}

/// Returns the session token a root cookie header carries.
fn cookie_token(cookie: &str) -> &str {
    cookie
        .split_once('=')
        .map_or(cookie, |(_, token)| token.trim())
}

type SpaceSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_space_frame(socket: &mut SpaceSocket) -> ServerFrame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a Space frame within ten seconds")
            .expect("the Space socket stays open")
            .expect("a WebSocket frame");
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).expect("a Space frame");
    }
}

async fn authenticated_space_socket(fixture: &Fixture, host: &str, cookie: &str) -> SpaceSocket {
    let socket_url = format!(
        "{}/api/socket",
        fixture.base.replacen("http://", "ws://", 1)
    );
    let mut request = socket_url
        .into_client_request()
        .expect("a Space socket request");
    request
        .headers_mut()
        .insert("host", host.parse().expect("the Space host"));
    request
        .headers_mut()
        .insert("cookie", cookie.parse().expect("the Space session"));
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
        next_space_frame(&mut socket).await,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: vec![
                neha::surface::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                neha::surface::MESSAGE_FILES_CAPABILITY.to_owned(),
                neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                neha::surface::STANDING_WORK_WORKDAYS_CAPABILITY.to_owned(),
                neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
                neha::surface::LABS_CAPABILITY.to_owned(),
                neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
                neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
                neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
            ],
            release: Some(CLIENT_RELEASE.to_owned()),
        }
    );
    socket
}

async fn assert_space_session_revoked(socket: &mut SpaceSocket) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Ok(frame)) = socket.next().await else {
                return;
            };
            let Message::Text(text) = frame else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<ServerFrame>(text.as_str()) else {
                continue;
            };
            if matches!(
                frame,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Unauthorized,
                    ..
                }
            ) {
                return;
            }
        }
    })
    .await
    .expect("the leave closes the Member's socket");
}

fn running_run(bot: Id, run_id: Id) -> neha_record::state::RunView {
    neha_record::state::RunView {
        cwd_configured: false,
        result: None,
        delivered: false,
        tainted: None,
        external_taint: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        id: run_id,
        chat: Id::new(),
        bot,
        acting: Id::new(),
        command: Id::new(),
        settles_command: false,
        allow_silent: false,
        origin: neha::record::RunOrigin::User,
        origin_attended: false,
        origin_standing_work: None,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        message: Id::new(),
        thread_id: None,
        seq: Seq::from_i64(1).expect("a run cursor"),
        started: Some(Seq::from_i64(2).expect("a start cursor")),
        started_at: Some(neha::time::Timestamp::now()),
        finished_at: None,
        status: neha_record::state::RunStatus::Running,
        reply: None,
        usage: None,
        usage_seq: Seq::ZERO,
        error: None,
        error_code: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        once_read_grant: None,
        computer: None,
        access: None,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
        locale: None,
    }
}

#[derive(Clone, Debug)]
struct RecordedMail {
    body: Value,
    authorization: Option<String>,
    user_agent: Option<String>,
}

struct MailServer {
    calls: Arc<Mutex<Vec<RecordedMail>>>,
    task: tokio::task::JoinHandle<()>,
    url: String,
}

impl MailServer {
    async fn start() -> Self {
        Self::start_with(vec![StatusCode::NO_CONTENT]).await
    }

    /// Starts a gateway that answers the queued statuses in order, repeating
    /// the last one, and records every request it receives.
    async fn start_with(statuses: Vec<StatusCode>) -> Self {
        let mut statuses = std::collections::VecDeque::from(statuses);
        if statuses.is_empty() {
            statuses.push_back(StatusCode::NO_CONTENT);
        }
        let statuses = Arc::new(Mutex::new(statuses));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let router = Router::new().route(
            "/mail",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let recorded = Arc::clone(&recorded);
                    let statuses = Arc::clone(&statuses);
                    async move {
                        recorded.lock().unwrap().push(RecordedMail {
                            body,
                            authorization: headers
                                .get(reqwest::header::AUTHORIZATION)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_owned),
                            user_agent: headers
                                .get(reqwest::header::USER_AGENT)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_owned),
                        });
                        let mut statuses = statuses.lock().unwrap();
                        if statuses.len() > 1 {
                            statuses.pop_front().expect("a scripted gateway answer")
                        } else {
                            statuses
                                .front()
                                .copied()
                                .expect("a scripted gateway answer")
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a mail gateway listener");
        let address = listener.local_addr().expect("a mail gateway address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            calls,
            task,
            url: format!("http://{address}/mail"),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn messages(&self) -> Vec<RecordedMail> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for MailServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The envelope and DATA one fake SMTP relay received.
#[derive(Clone, Debug, Default)]
struct RecordedSmtp {
    from: String,
    recipients: Vec<String>,
    data: String,
}

/// How the fake SMTP relay answers `RCPT TO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SmtpReply {
    /// Accept the recipient and the message.
    Accept,
    /// Refuse every recipient with a permanent 550 whose text echoes fake
    /// secrets: a diagnostic must keep none of them.
    RejectRecipient,
    /// Refuse every recipient with a transient 451.
    DeferRecipient,
    /// Reset each connection before the greeting, as an unreachable relay does.
    Disconnect,
}

/// A fake ESMTP relay over a loopback listener.
///
/// It greets a client, answers `EHLO`, accepts any `AUTH` command, records the
/// envelope, reads one DATA block up to `\r\n.\r\n`, and acknowledges it. No
/// TLS: the delivery tests use the loopback-plaintext form of `smtp://`.
struct SmtpServer {
    deliveries: Arc<Mutex<Vec<RecordedSmtp>>>,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
    port: u16,
}

impl SmtpServer {
    async fn start() -> Self {
        Self::start_with(SmtpReply::Accept).await
    }

    async fn start_with(reply: SmtpReply) -> Self {
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&deliveries);
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted = Arc::clone(&attempts);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a mail relay listener");
        let port = listener.local_addr().expect("a mail relay address").port();
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                accepted.fetch_add(1, Ordering::SeqCst);
                if reply == SmtpReply::Disconnect {
                    // A zero linger makes the close a reset, so the client
                    // fails before any greeting instead of reading an EOF.
                    let _ = socket.set_zero_linger();
                    continue;
                }
                serve_smtp(socket, reply, Arc::clone(&recorded)).await;
            }
        });
        Self {
            deliveries,
            attempts,
            task,
            port,
        }
    }

    /// The loopback endpoint a deployment configures.
    fn url(&self) -> String {
        format!("smtp://127.0.0.1:{}", self.port)
    }

    fn deliveries(&self) -> Vec<RecordedSmtp> {
        self.deliveries.lock().unwrap().clone()
    }

    /// How many connections the relay accepted, retries included.
    fn attempts(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }
}

impl Drop for SmtpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Answers one ESMTP conversation for the fake relay.
async fn serve_smtp(
    socket: tokio::net::TcpStream,
    reply: SmtpReply,
    deliveries: Arc<Mutex<Vec<RecordedSmtp>>>,
) {
    let mut socket = tokio::io::BufReader::new(socket);
    if smtp_answer(&mut socket, "220 neha.test ESMTP\r\n")
        .await
        .is_err()
    {
        return;
    }
    let mut delivery = RecordedSmtp::default();
    while let Some(line) = smtp_line(&mut socket).await {
        let command = line.trim_end_matches(['\r', '\n']);
        let upper = command.to_ascii_uppercase();
        if upper.starts_with("EHLO") || upper.starts_with("HELO") {
            // The last line of a multiline answer separates the code with a space.
            if smtp_answer(
                &mut socket,
                "250-neha.test\r\n250-8BITMIME\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n",
            )
            .await
            .is_err()
            {
                return;
            }
        } else if upper.starts_with("AUTH ") {
            if smtp_answer(&mut socket, "235 2.7.0 Authentication successful\r\n")
                .await
                .is_err()
            {
                return;
            }
        } else if upper.starts_with("MAIL FROM:") {
            delivery.from = smtp_path(command);
            if smtp_answer(&mut socket, "250 2.1.0 Ok\r\n").await.is_err() {
                return;
            }
        } else if upper.starts_with("RCPT TO:") {
            if reply == SmtpReply::RejectRecipient {
                // The reply echoes a recipient, a code, and the relay password
                // on purpose: a diagnostic must keep none of them.
                if smtp_answer(
                    &mut socket,
                    "550 5.1.1 recipient owner@example.test rejected with code 123456 password relay-secret\r\n",
                )
                .await
                .is_err()
                {
                    return;
                }
                continue;
            }
            if reply == SmtpReply::DeferRecipient {
                if smtp_answer(&mut socket, "451 4.3.0 mailbox temporarily unavailable\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
            delivery.recipients.push(smtp_path(command));
            if smtp_answer(&mut socket, "250 2.1.5 Ok\r\n").await.is_err() {
                return;
            }
        } else if upper == "DATA" {
            if smtp_answer(&mut socket, "354 End data with <CR><LF>.<CR><LF>\r\n")
                .await
                .is_err()
            {
                return;
            }
            while let Some(line) = smtp_line(&mut socket).await {
                if line == ".\r\n" || line == ".\n" {
                    break;
                }
                delivery.data.push_str(&line);
            }
            deliveries.lock().unwrap().push(delivery.clone());
            delivery = RecordedSmtp::default();
            if smtp_answer(&mut socket, "250 2.0.0 Ok: queued\r\n")
                .await
                .is_err()
            {
                return;
            }
        } else if upper == "RSET" {
            delivery = RecordedSmtp::default();
            if smtp_answer(&mut socket, "250 OK\r\n").await.is_err() {
                return;
            }
        } else if upper == "QUIT" {
            let _ = smtp_answer(&mut socket, "221 2.0.0 Bye\r\n").await;
            return;
        } else if upper == "NOOP" {
            if smtp_answer(&mut socket, "250 OK\r\n").await.is_err() {
                return;
            }
        } else if smtp_answer(&mut socket, "500 5.5.1 Unrecognized\r\n")
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Reads one SMTP line, including its terminator, as UTF-8.
async fn smtp_line(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Option<String> {
    let mut line = Vec::new();
    match tokio::io::AsyncBufReadExt::read_until(reader, b'\n', &mut line).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(String::from_utf8_lossy(&line).into_owned()),
    }
}

/// Writes one SMTP answer.
async fn smtp_answer(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    answer: &str,
) -> std::io::Result<()> {
    tokio::io::AsyncWriteExt::write_all(stream, answer.as_bytes()).await?;
    tokio::io::AsyncWriteExt::flush(stream).await
}

/// The address between `<` and `>`, as `MAIL FROM` and `RCPT TO` carry it.
fn smtp_path(command: &str) -> String {
    command
        .split_once('<')
        .and_then(|(_, rest)| rest.split_once('>'))
        .map(|(path, _)| path.to_owned())
        .unwrap_or_default()
}

fn session_cookie(response: &reqwest::Response, name: &str) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (cookie_name, value) = cookie.split_once('=')?;
            (cookie_name == name).then(|| {
                let value = value.split(';').next().unwrap_or("");
                format!("{cookie_name}={value}")
            })
        })
        .expect("a session cookie")
}

fn invitation_token(created: &Value) -> String {
    let url = reqwest::Url::parse(created["url"].as_str().expect("an invitation URL"))
        .expect("an invitation URL");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some(DOMAIN));
    assert_eq!(url.path(), "/invite");
    let token = url.fragment().expect("a token fragment").to_owned();
    assert_eq!(token.len(), 43, "32 random bytes encode without padding");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "the token is URL-safe and has no padding"
    );
    token
}

fn space_invitation_token(created: &Value) -> String {
    let url = reqwest::Url::parse(created["url"].as_str().expect("an invitation URL"))
        .expect("an invitation URL");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some(DOMAIN));
    assert_eq!(url.path(), "/space-invite");
    let token = url.fragment().expect("a token fragment").to_owned();
    assert_eq!(token.len(), 43, "32 random bytes encode without padding");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "the token is URL-safe and has no padding"
    );
    token
}

fn email_code(mail: &RecordedMail) -> String {
    email_code_text(mail.body["text"].as_str().expect("the message text"))
}

fn email_code_text(text: &str) -> String {
    text.split_whitespace()
        .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
        .expect("a six-digit code")
        .to_owned()
}

fn different_email_code(code: &str) -> String {
    let number: u32 = code.parse().expect("a numeric code");
    format!("{:06}", (number + 1) % 1_000_000)
}

async fn wait_for_recorded<T: Clone>(count: usize, read: impl Fn() -> Vec<T>) -> Vec<T> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let records = read();
            if records.len() >= count {
                return records;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the asynchronous mail request completed")
}

async fn wait_for_messages(mail: &MailServer, count: usize) -> Vec<RecordedMail> {
    wait_for_recorded(count, || mail.messages()).await
}

async fn join_count(server: &neha_space::server::SpaceServer, account: Id) -> usize {
    server
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Space record")
        .events
        .iter()
        .filter(|event| {
            event.kind == EventKind::UserJoined
                && matches!(event.author, Author::User(author) if author == account)
        })
        .count()
}

async fn execute_test_command(
    server: &neha_space::server::SpaceServer,
    account: &neha_space::identity::Account,
    command: CommandCall,
) -> Result<Value, neha_space::server::ApiError> {
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    neha_space::commands::execute(
        &neha_space::server::test_support::command_context(server),
        account,
        &session,
        Id::new(),
        command,
    )
    .await
    .map(|outcome| outcome.result)
}

async fn append_test_page(
    server: &neha_space::server::SpaceServer,
    bot: Id,
    chat: Id,
    owner: Id,
    page: Id,
    title: &str,
) {
    let created = neha::record::EventDraft::new(
        EventKind::PageCreated,
        Author::Bot(bot),
        json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": title,
        }),
    )
    .acting(owner);
    neha_space::commands::test_support::commit_append_for_test(
        &server.store,
        Id::new(),
        "test-page-created".to_owned(),
        vec![created],
        None,
        None,
    )
    .await
    .expect("the Page creation");
    let saved = neha::record::EventDraft::new(
        EventKind::PageSaved,
        Author::Bot(bot),
        json!({
            "page": page,
            "version": 1,
            "sha256": "a".repeat(64),
            "size": 3,
            "media_type": neha::record::PAGE_MEDIA_TYPE,
        }),
    )
    .acting(owner);
    neha_space::commands::test_support::commit_append_for_test(
        &server.store,
        Id::new(),
        "test-page-saved".to_owned(),
        vec![saved],
        None,
        None,
    )
    .await
    .expect("the Page save");
}

async fn member_departure_disposes_resources_and_replays_the_same_state(owner_removes: bool) {
    let deleted_workers = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&deleted_workers);
    let supervisor = Router::new()
        .route("/v1/workers", post(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/v1/workers/{computer}",
            delete(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().unwrap().push(computer);
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let supervisor_address = listener.local_addr().expect("a Supervisor address");
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let config = neha_supervisor_client::WorkerConfig::for_test(
        format!("http://{supervisor_address}"),
        "supervisor-token",
        false,
        Duration::from_secs(600),
    );
    let fixture = Fixture::start_with(Some(config)).await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Resource Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (owner_host, owner_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;

    let (member, member_cookie) = fixture.account_cookie("resources@example.com", 1).await;
    let (other, other_root_cookie) = fixture
        .account_cookie_named("successor@example.com", "Successor", 1)
        .await;
    let member_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&member_invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let other_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(
            &other_root_cookie,
            &space_invitation_token(&other_invitation),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted
        .json::<Value>()
        .await
        .expect("the successor handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (other_host, other_space_cookie) = fixture.exchange_handoff(&handoff, address).await;

    let (
        member_local_id,
        shared_page,
        private_page,
        shared_bot_page,
        shared_bot_private_page,
        transferred_group,
        empty_group,
        other_group,
        history,
        space_computer,
    ) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let member_subject = fixture._running.hosting.cp.subject(space_key, member.id);
        let other_subject = fixture._running.hosting.cp.subject(space_key, other.id);
        let member_local = server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &member_subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let other_local = server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &other_subject)
            .await
            .expect("the successor identity")
            .expect("the local successor");
        let owner_local = server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");

        let pairing = server
            .identity
            .begin_pairing(
                "Laptop",
                "/tmp/neha-leave-laptop",
                "local-computer-token",
                "poll-secret",
            )
            .await
            .expect("the pairing");
        let local = execute_test_command(
            server,
            &member_local,
            CommandCall::ComputerAdd {
                code: pairing.code,
                grant_primary: None,
            },
        )
        .await
        .expect("the Local Computer");
        let local_id: Id = local["id"]
            .as_str()
            .expect("the Local Computer id")
            .parse()
            .expect("a Local Computer identifier");
        assert_eq!(
            server
                .identity
                .authenticate_computer("local-computer-token")
                .await
                .expect("the Local credential"),
            Some(local_id)
        );

        let hosted = execute_test_command(
            server,
            &member_local,
            CommandCall::ComputerCreate(neha::surface::ComputerCreate {
                name: "Desktop".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
            }),
        )
        .await
        .expect("the Hosted Computer");
        let hosted_id: Id = hosted["id"]
            .as_str()
            .expect("the Hosted Computer id")
            .parse()
            .expect("a Hosted Computer identifier");
        let hosted_workspace = fixture
            ._running
            .hosting
            .cp
            .root()
            .join(hosted["workspace"].as_str().expect("the Workspace"));
        std::fs::create_dir_all(&hosted_workspace).expect("the local Workspace sentinel");
        std::fs::write(
            hosted_workspace.join("sentinel.txt"),
            "Space must not touch this",
        )
        .expect("the local Workspace sentinel");
        let space_computer = Id::new();
        let space_workspace = fixture._running.hosting.cp.root().join(
            neha_space::server::test_support::workspace_path_for_test(
                Some(&space_key.to_string()),
                space_computer,
            ),
        );
        std::fs::create_dir_all(&space_workspace).expect("the Space Computer Workspace");
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            Id::new(),
            "test-space-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member_local.id),
                json!({
                    "computer": space_computer,
                    "owner": member_local.id,
                    "kind": "hosted",
                    "workspace": space_workspace,
                    "name": "Space Computer",
                    "sharing": "shared",
                    "space": true,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Space Computer");

        let bot = execute_test_command(
            server,
            &member_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Worker".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(local_id)),
                thinking: None,
                model: None,
                picture: None,

                instructions: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot_id: Id = bot["bot"]["id"]
            .as_str()
            .expect("the Bot id")
            .parse()
            .expect("a Bot identifier");
        let chat_id: Id = bot["chat"]["id"]
            .as_str()
            .expect("the Chat id")
            .parse()
            .expect("a Chat identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot: bot_id,
                access: neha::record::BotAccess::Named {
                    users: vec![other_local.id],
                },
            }),
        )
        .await
        .expect("the shared Bot");
        let other_chat =
            execute_test_command(server, &other_local, CommandCall::ChatOpen { bot: bot_id })
                .await
                .expect("the other User's Chat");
        let other_chat_id: Id = other_chat["chat"]["id"]
            .as_str()
            .expect("the other Chat id")
            .parse()
            .expect("a Chat identifier");
        let shared_bot_page = Id::new();
        append_test_page(
            server,
            bot_id,
            other_chat_id,
            other_local.id,
            shared_bot_page,
            "Belongs to the other User",
        )
        .await;
        execute_test_command(
            server,
            &other_local,
            CommandCall::PageSharing {
                page: shared_bot_page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the other User's shared Page");
        let shared_bot_private_page = Id::new();
        append_test_page(
            server,
            bot_id,
            other_chat_id,
            other_local.id,
            shared_bot_private_page,
            "Private archived Page",
        )
        .await;

        let vault = execute_test_command(
            server,
            &member_local,
            CommandCall::VaultSet(neha::surface::VaultSet {
                kind: neha::vault::VaultKind::Secret,
                name: "resource-key".to_owned(),
                label: "Resource key".to_owned(),
                hint: "for the resource test".to_owned(),
                value: Some("resource-secret".to_owned().into()),
                template: None,
                schema: None,
                values: None,
                secrets: None,
                bots: None,
            }),
        )
        .await
        .expect("the Vault entry");
        let vault_entry: Id = vault["entry"]
            .as_str()
            .expect("the Vault entry id")
            .parse()
            .expect("a Vault entry identifier");
        assert_eq!(
            server
                .store
                .vault_values_for(&[vault_entry])
                .await
                .expect("the sealed Vault value")
                .len(),
            1
        );

        let space_mcp = execute_test_command(
            server,
            &owner_local,
            CommandCall::McpAdd(neha::surface::McpAdd {
                name: "space-mcp".to_owned(),
                url: "https://example.com/space".to_owned(),
                scope: neha::record::McpScope::Space,
                credential: None,
                probe_only: false,
            }),
        )
        .await
        .expect("the Space MCP server");
        let space_mcp_id: Id = space_mcp["server"]
            .as_str()
            .expect("the Space MCP id")
            .parse()
            .expect("an MCP identifier");
        neha_space::server::test_support::secrets_for_test(server)
            .store_mcp_credential(space_mcp_id, None, "space-secret")
            .await
            .expect("the Space credential");
        neha_space::server::test_support::secrets_for_test(server)
            .store_mcp_credential(space_mcp_id, Some(member_local.id), "member-secret")
            .await
            .expect("the Member credential");
        let personal_mcp = execute_test_command(
            server,
            &member_local,
            CommandCall::McpAdd(neha::surface::McpAdd {
                name: "member-mcp".to_owned(),
                url: "https://example.com/personal".to_owned(),
                scope: neha::record::McpScope::User,
                credential: None,
                probe_only: false,
            }),
        )
        .await
        .expect("the personal MCP server");
        let personal_mcp_id: Id = personal_mcp["server"]
            .as_str()
            .expect("the personal MCP id")
            .parse()
            .expect("an MCP identifier");
        neha_space::server::test_support::secrets_for_test(server)
            .store_mcp_credential(personal_mcp_id, Some(member_local.id), "personal-secret")
            .await
            .expect("the personal credential");

        let standing = neha_space::server::test_support::create_standing_work_for_test(
            server,
            Id::new(),
            "test-standing-create".to_owned(),
            bot_id,
            chat_id,
            member_local.id,
            "Daily".to_owned(),
            neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                every_seconds: Some(3600),
                ..Default::default()
            }),
            "do the daily work".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .expect("the Standing Work");

        let shared_page = Id::new();
        append_test_page(
            server,
            bot_id,
            chat_id,
            member_local.id,
            shared_page,
            "Shared",
        )
        .await;
        execute_test_command(
            server,
            &member_local,
            CommandCall::PageSharing {
                page: shared_page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the shared Page");
        let private_page = Id::new();
        append_test_page(
            server,
            bot_id,
            chat_id,
            member_local.id,
            private_page,
            "Private",
        )
        .await;

        let transferred_group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Transferred".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the transferred Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::GroupMemberAdd {
                group: transferred_group,
                member: neha::record::GroupMemberRef::User { id: other_local.id },
            },
        )
        .await
        .expect("the Group successor");
        let history = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            Id::new(),
            "test-group-history".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::MessageAdded,
                Author::User(member_local.id),
                json!({"message": history, "chat": transferred_group, "text": "keep this history"}),
            )],
            None,
            None,
        )
        .await
        .expect("the Group history");
        let empty_group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Empty".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the empty Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        let other_group = execute_test_command(
            server,
            &other_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Other Owner".to_owned(),
                users: vec![member_local.id],
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the other Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");

        assert!(
            server
                .state
                .read()
                .unwrap()
                .standing_work
                .contains_key(&standing)
        );
        assert!(server.state.read().unwrap().bots.contains_key(&bot_id));
        assert!(
            server
                .store
                .reader()
                .page_by_id(private_page)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            server
                .store
                .reader()
                .page_by_id(shared_page)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            neha_space::server::test_support::secrets_for_test(server)
                .mcp_credential(personal_mcp_id, Some(member_local.id))
                .await
                .expect("the personal credential before leaving"),
            Some("personal-secret".to_owned())
        );
        neha_space::server::test_support::subscribe_push_for_server(
            server,
            member_local.id,
            Id::new(),
            "https://push.example.com/leaving-member".to_owned(),
            "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY".to_owned(),
            "_ordMnz7uTCmrpBTeUV4Bw".to_owned(),
            None,
        )
        .await
        .expect("the old push subscription");
        assert!(
            neha_space::server::test_support::has_push_subscription_for_test(
                server,
                member_local.id
            )
            .await
        );
        neha_space::server::test_support::fail_push_account_cleanup_for_test(server);
        let run = neha_space::server::test_support::record_active_run_for_test(
            server,
            bot_id,
            chat_id,
            member_local.id,
        )
        .await;
        let bot_token = neha_space::server::test_support::issue_bot_token_for_server(
            server,
            neha_record::state::BotToken {
                subagent: None,
                bot: bot_id,
                chat: chat_id,
                run,
                acting: member_local.id,
                expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        assert!(
            neha_space::server::test_support::has_bot_token_for_run(server, run),
            "the active Run token exists before departure cleanup"
        );
        let bot_request = || {
            fixture
                .client
                .post(format!("{}/api/bot/messages", fixture.base))
                .header(reqwest::header::HOST, &space_host)
                .header(reqwest::header::ORIGIN, format!("https://{space_host}"))
                .header(
                    reqwest::header::AUTHORIZATION,
                    format!("Bearer {bot_token}"),
                )
                .json(&json!({"chat": chat_id, "text": "must not send"}))
        };
        let authenticated = bot_request()
            .send()
            .await
            .expect("the active Bot token before cleanup");
        assert_ne!(
            authenticated.status(),
            StatusCode::UNAUTHORIZED,
            "the token authenticates before the Run and Bot are removed"
        );
        let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

        let left = if owner_removes {
            fixture
                .remove_space_member(&root_cookie, space_id, member.id)
                .await
        } else {
            TestAnswer::from_response(
                fixture
                    .post(
                        &format!("/api/host/spaces/{space_id}/leave"),
                        DOMAIN,
                        Some(&member_cookie),
                        json!({}),
                    )
                    .await,
            )
            .await
        };
        assert_eq!(left.status(), StatusCode::SERVICE_UNAVAILABLE);
        let pending_message = if owner_removes {
            "成员已移除，清理将在后台完成"
        } else {
            "你已离开，清理将在后台完成"
        };
        assert_eq!(
            left.json::<Value>().await.expect("the pending cleanup"),
            json!({"code": "cleanup_pending", "message": pending_message})
        );
        assert_space_session_revoked(&mut socket).await;
        assert!(
            neha_space::server::test_support::has_push_subscription_for_test(
                server,
                member_local.id
            )
            .await
        );
        assert_eq!(
            fixture
                .get("/api/me", &owner_host, Some(&owner_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            fixture
                .get("/api/me", &other_host, Some(&other_space_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        fixture
            ._running
            .hosting
            .retry_pending_member_cleanups()
            .await
            .expect("the still-failing background retry");
        assert_eq!(
            fixture
                .get("/api/me", &owner_host, Some(&owner_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        neha_space::server::test_support::clear_push_account_cleanup_failure_for_test(server);
        fixture
            ._running
            .hosting
            .retry_pending_member_cleanups()
            .await
            .expect("the successful background retry");
        assert!(
            !neha_space::server::test_support::has_push_subscription_for_test(
                server,
                member_local.id
            )
            .await
        );
        assert!(
            !neha_space::server::test_support::has_bot_token_for_run(server, run),
            "the commit observer purges the departed Run token"
        );
        let refused_bot = bot_request()
            .send()
            .await
            .expect("the departed Member's Bot token");
        assert_eq!(refused_bot.status(), StatusCode::UNAUTHORIZED);

        assert!(
            server
                .store
                .reader()
                .page_by_id(private_page)
                .await
                .unwrap()
                .is_none()
        );
        let page = server
            .store
            .reader()
            .page_by_id(shared_page)
            .await
            .unwrap()
            .expect("the transferred Page");
        assert_eq!(page.owner, owner_local.id);
        assert!(page.read_only);
        assert_eq!(page.access, neha::record::PageAccess::Space);
        let other_page = server
            .store
            .reader()
            .page_by_id(shared_bot_page)
            .await
            .unwrap()
            .expect("the other User's Page survives the Bot");
        assert_eq!(other_page.owner, other_local.id);
        assert!(other_page.read_only);
        assert_eq!(other_page.access, neha::record::PageAccess::Space);
        let other_private = server
            .store
            .reader()
            .page_by_id(shared_bot_private_page)
            .await
            .unwrap()
            .expect("the other User's private Page survives the Bot");
        assert!(other_private.read_only);
        assert_eq!(other_private.access, neha::record::PageAccess::OwnerOnly);
        assert!(
            server
                .store
                .reader()
                .page_by_id(private_page)
                .await
                .unwrap()
                .is_none()
        );
        let shared_acl = server
            .store
            .reader()
            .page_by_id(shared_page)
            .await
            .unwrap()
            .expect("the transferred Page ACL");
        let shared_bot_acl = server
            .store
            .reader()
            .page_by_id(shared_bot_page)
            .await
            .unwrap()
            .expect("the shared Bot Page");
        {
            let state = server.state.read().unwrap();
            assert!(!state.users.contains_key(&member_local.id));
            assert!(!state.bots.contains_key(&bot_id));
            assert!(!state.computers.contains_key(&local_id));
            assert!(!state.computers.contains_key(&hosted_id));
            assert!(!state.computers.contains_key(&space_computer));
            assert!(!state.standing_work.contains_key(&standing));
            assert_eq!(shared_acl.owner, owner_local.id);
            assert!(shared_acl.read_only);
            assert_eq!(shared_acl.access, neha::record::PageAccess::Space);
            assert!(state.can_read_page(
                &shared_bot_acl.access,
                shared_bot_acl.owner,
                shared_bot_acl.chat,
                other_local.id,
            ));
            assert_eq!(
                state
                    .groups
                    .get(&transferred_group)
                    .expect("the Group")
                    .owner,
                other_local.id
            );
            assert!(!state.groups.contains_key(&empty_group));
            assert_eq!(
                state
                    .groups
                    .get(&other_group)
                    .expect("the other Group")
                    .owner,
                other_local.id
            );
            assert!(
                !state
                    .groups
                    .values()
                    .any(|group| group.members.iter().any(|member| member.member
                        == neha::record::GroupMemberRef::User {
                            id: member_local.id
                        }))
            );
            assert!(
                state
                    .mcps
                    .iter()
                    .all(|server| server.server != personal_mcp_id)
            );
            assert!(
                state
                    .mcps
                    .iter()
                    .any(|server| server.server == space_mcp_id)
            );
        }
        assert!(
            neha_space::server::test_support::message_by_id_for_test(server, history)
                .await
                .unwrap()
                .is_some()
        );

        assert_eq!(
            server
                .identity
                .authenticate_computer("local-computer-token")
                .await
                .expect("the revoked Local credential"),
            None
        );
        assert!(
            server
                .store
                .vault_values_for(&[vault_entry])
                .await
                .expect("the removed Vault values")
                .is_empty()
        );
        assert_eq!(
            neha_space::server::test_support::secrets_for_test(server)
                .mcp_credential(personal_mcp_id, Some(member_local.id))
                .await
                .expect("the removed personal credential"),
            None
        );
        assert_eq!(
            neha_space::server::test_support::secrets_for_test(server)
                .mcp_credential(space_mcp_id, Some(member_local.id))
                .await
                .expect("the removed Member slot"),
            None
        );
        assert_eq!(
            neha_space::server::test_support::secrets_for_test(server)
                .mcp_credential(space_mcp_id, None)
                .await
                .expect("the retained Space credential"),
            Some("space-secret".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(hosted_workspace.join("sentinel.txt")).unwrap(),
            "Space must not touch this"
        );
        assert!(space_workspace.is_dir());
        assert!(
            deleted_workers
                .lock()
                .unwrap()
                .contains(&hosted_id.to_string())
        );
        assert!(
            deleted_workers
                .lock()
                .unwrap()
                .contains(&space_computer.to_string())
        );
        assert!(
            execute_test_command(
                server,
                &owner_local,
                CommandCall::PageRename {
                    page: shared_page,
                    title: "Changed".to_owned(),
                },
            )
            .await
            .is_ok()
        );

        (
            member_local.id,
            shared_page,
            private_page,
            shared_bot_page,
            shared_bot_private_page,
            transferred_group,
            empty_group,
            other_group,
            history,
            space_computer,
        )
    };

    let old_runtime = fixture
        ._running
        .hosting
        .spaces
        .write()
        .await
        .remove(&space_key);
    drop(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .remove(&space_key),
    );
    drop(old_runtime);
    fixture.enter_space(&root_cookie, space_id, address).await;
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the replayed Space");
        let shared = runtime
            .server
            .store
            .reader()
            .page_by_id(shared_page)
            .await
            .unwrap()
            .expect("the replayed transferred Page");
        assert!(shared.read_only);
        assert!(
            runtime
                .server
                .store
                .reader()
                .page_by_id(private_page)
                .await
                .unwrap()
                .is_none()
        );
        let shared_bot = runtime
            .server
            .store
            .reader()
            .page_by_id(shared_bot_page)
            .await
            .unwrap()
            .expect("the replayed shared Bot Page");
        assert!(shared_bot.read_only);
        assert_eq!(shared_bot.access, neha::record::PageAccess::Space);
        assert!(
            neha_space::server::test_support::message_by_id_for_test(&runtime.server, history)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            runtime
                .server
                .store
                .reader()
                .page_by_id(shared_page)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            runtime
                .server
                .store
                .reader()
                .page_by_id(private_page)
                .await
                .unwrap()
                .is_none()
        );
        let state = runtime.server.state.read().unwrap();
        assert!(!state.computers.contains_key(&space_computer));
        assert_eq!(
            state.groups[&transferred_group].owner,
            state
                .users
                .values()
                .find(|user| user.display_name == "Successor")
                .expect("the successor User")
                .id
        );
        assert!(!state.groups.contains_key(&empty_group));
        assert!(state.groups.contains_key(&other_group));
    }
    let other_left = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&other_root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(other_left.status(), StatusCode::NO_CONTENT);
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the Space after the second leave");
        assert!(
            runtime
                .server
                .store
                .reader()
                .page_by_id(shared_bot_private_page)
                .await
                .unwrap()
                .is_none()
        );
    }
    let reinvitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_cookie) = fixture.exchange_handoff(&handoff, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the re-invited Space");
    assert!(
        !neha_space::server::test_support::has_push_subscription_for_test(
            &runtime.server,
            member_local_id
        )
        .await
    );
    supervisor_task.abort();
}

/// A Pod drain keeps the Space it still serves answering, releases it with a
/// bare `421`, and moves its sockets with the standard `1012`.
#[tokio::test]
async fn a_drained_space_serves_until_release_then_answers_421_and_closes_sockets_with_1012() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode as WsCloseCode;

    let fixture = Fixture::start_multi().await;
    let root_cookie = fixture.set_up().await;
    let (space_host, space_cookie) = fixture.open_space(&root_cookie, "Drain Handoff").await;
    let address = space_host
        .strip_suffix(&format!(".{DOMAIN}"))
        .expect("a Space host")
        .to_owned();
    let space = fixture
        ._running
        .hosting
        .cp
        .store
        .space_by_address(&address)
        .await
        .expect("the directory lookup")
        .expect("the Space row");
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

    // The Pod begins its drain. A Space it still holds keeps serving, so the
    // client's next request sees no error at all, while readiness drains.
    fixture._running.hosting.cp.begin_shutdown();
    assert_eq!(
        fixture.get("/healthz", &space_host, None).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture.get("/readyz", DOMAIN, None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // Releasing the Space is the last client-visible step: a bare 421 (no new
    // Owner is known yet) and a standard 1012 on the socket.
    fixture
        ._running
        .hosting
        .drain_space(
            space.id,
            Some(super::runtime::SpaceDrain::restart(Duration::from_millis(
                50,
            ))),
        )
        .await;
    let released = fixture.get("/healthz", &space_host, None).await;
    assert_eq!(released.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(released.headers().get("x-neha-owner-addr").is_none());
    let close = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(Some(frame)))) => break frame,
                Some(Ok(_)) => {}
                other => panic!("the Space socket ended without a close frame: {other:?}"),
            }
        }
    })
    .await
    .expect("a close frame within ten seconds");
    assert_eq!(close.code, WsCloseCode::Restart);
    // Liveness still reports the process; only readiness drains.
    assert_eq!(
        fixture.get("/healthz", DOMAIN, None).await.status(),
        StatusCode::OK
    );
}

/// A stop drains in-flight HTTP: the listener waits for a request it already
/// accepted instead of aborting it.
#[tokio::test]
async fn a_shutdown_finishes_an_in_flight_http_request() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let Fixture {
        _directory,
        _running,
        base,
        client,
    } = Fixture::start().await;
    let address = base
        .strip_prefix("http://")
        .expect("the fixture serves HTTP")
        .to_owned();
    // A request whose body is still on its way holds the handler: with
    // `Expect: 100-continue`, Hyper writes `100 Continue` only after the
    // listener accepted the connection and the JSON extractor began polling
    // the request body, proving the request is genuinely in flight before
    // shutdown starts.
    let body = r#"{"email":"owner@example.com","password":"wrong horse"}"#;
    let mut stream = tokio::net::TcpStream::connect(&address)
        .await
        .expect("a loopback connection");
    let headers = format!(
        "POST /api/host/login HTTP/1.1\r\nHost: {DOMAIN}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Expect: 100-continue\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .await
        .expect("the request headers");
    let mut interim = Vec::new();
    let mut byte = [0_u8; 1];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !interim.ends_with(b"\r\n\r\n") {
            let n = stream.read(&mut byte).await.expect("100 Continue read");
            assert!(n > 0, "the server closed before sending 100 Continue");
            interim.push(byte[0]);
        }
    })
    .await
    .expect("100 Continue proves the handler accepted the request");
    assert!(
        interim.starts_with(b"HTTP/1.1 100"),
        "expected HTTP/1.1 100 Continue, got: {}",
        String::from_utf8_lossy(&interim)
    );

    let shutdown = tokio::spawn(async move { _running.shutdown().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !shutdown.is_finished(),
        "the stop aborted the request it had already accepted"
    );
    stream
        .write_all(body.as_bytes())
        .await
        .expect("the request body");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("the in-flight request finishes")
        .expect("the response");
    assert!(
        response.starts_with(b"HTTP/1.1"),
        "the accepted request got an HTTP answer: {}",
        String::from_utf8_lossy(&response)
    );
    tokio::time::timeout(Duration::from_secs(6), shutdown)
        .await
        .expect("the listener stops after the request finished")
        .expect("the stop task");
    drop(_directory);
    let _ = client;
}

/// A Space creation that races a stop must not publish its runtime after
/// shutdown snapshotted the serving map.
#[tokio::test]
async fn a_stop_refuses_a_late_space_creation() {
    let fixture = Fixture::start_multi().await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let owner = hosting
        .cp
        .store
        .create_account("creator@example.com", "Creator", "unused", false, 10)
        .await
        .expect("an account");
    hosting.cp.begin_shutdown();
    assert!(
        hosting
            .create_space(&owner, "Late Creation", None)
            .await
            .is_err()
    );
    assert!(hosting.spaces.read().await.is_empty());
    assert!(hosting.opening.lock().await.is_empty());
}

/// A WebSocket command arriving after `store.drain()` during a Pod drain must
/// NOT receive `ServerFrame::Error(Unavailable)`: the socket holds off until
/// the drain closes with `1012` so `ws.ts` replays it transparently on the new
/// Owner with the same `command_id`.
#[tokio::test]
async fn a_draining_space_closes_with_1012_without_sending_unavailable_to_a_command_after_store_drain()
 {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode as WsCloseCode;

    let fixture = Fixture::start_multi().await;
    let root_cookie = fixture.set_up().await;
    let (space_host, space_cookie) = fixture.open_space(&root_cookie, "Drain Cmd").await;
    let address = space_host
        .strip_suffix(&format!(".{DOMAIN}"))
        .expect("a Space host")
        .to_owned();
    let space = fixture
        ._running
        .hosting
        .cp
        .store
        .space_by_address(&address)
        .await
        .expect("the directory lookup")
        .expect("the Space row");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space.id)
        .cloned()
        .expect("the serving runtime");
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

    // Enter the drain checkpoint window: pod_draining() is true and the store
    // has closed admission, while `server.close()` has not run yet.
    runtime.enter_draining_store_closed_for_test().await;

    let command_id = Id::new();
    let frame = serde_json::to_string(&ClientFrame::Command {
        id: command_id,
        command: CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            standing_work_paused: Some(false),
            allow_personal_providers: None,
        },
    })
    .expect("command frame JSON");
    socket
        .send(Message::Text(frame.into()))
        .await
        .expect("send command during drain window");

    // Simulate the end of `checkpoint_for_drain`: release and close the Space.
    tokio::time::sleep(Duration::from_millis(20)).await;
    runtime.close();

    let close = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(frame) = serde_json::from_str::<ServerFrame>(text.as_str()) {
                        assert!(
                            !matches!(frame, ServerFrame::Error { id: Some(_), .. }),
                            "a draining Space must never reject an in-window command with Error: {frame:?}"
                        );
                    }
                }
                Some(Ok(Message::Close(Some(frame)))) => break frame,
                other => panic!("expected 1012 close frame, got: {other:?}"),
            }
        }
    })
    .await
    .expect("a 1012 close frame within five seconds");
    assert_eq!(close.code, WsCloseCode::Restart);
}

/// `RunningHosting::shutdown()` flushes `1012` to accepted WebSockets before
/// returning, so exiting the process never drops the close frame before TCP.
#[tokio::test]
async fn a_shutdown_flushes_1012_to_accepted_sockets_before_returning() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode as WsCloseCode;

    let fixture = Fixture::start_multi().await;
    let root_cookie = fixture.set_up().await;
    let (space_host, space_cookie) = fixture.open_space(&root_cookie, "Flush 1012").await;
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

    let Fixture {
        _directory,
        _running,
        ..
    } = fixture;
    _running.shutdown().await;

    let close = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(Some(frame)))) => break frame,
                Some(Ok(_)) => {}
                other => panic!("expected flushed 1012 close frame after shutdown, got: {other:?}"),
            }
        }
    })
    .await
    .expect("1012 close frame was already flushed before shutdown returned");
    assert_eq!(close.code, WsCloseCode::Restart);
    drop(_directory);
}

/// A Subdomain deployment serves the Console shell from its root domain for
/// every Console route, including the legacy top-level pages it absorbed.
#[tokio::test]
async fn a_subdomain_root_serves_the_console_shell_on_console_paths() {
    let fixture = Fixture::start_multi().await;
    for path in ["/", "/console", "/console/spaces", "/account", "/admin"] {
        let page = fixture.get(path, DOMAIN, None).await;
        assert_eq!(page.status(), StatusCode::OK, "{path}");
        let body = page.text().await.expect("the console html");
        assert!(
            body.contains("console-page") && body.contains("/assets/console.js"),
            "the Subdomain root {path} must serve console.html: {body}"
        );
    }
}
