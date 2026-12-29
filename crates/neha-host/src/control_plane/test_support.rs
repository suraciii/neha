//! A lightweight, in-process Control Plane for pure-Host HTTP tests.
//!
//! The fixture owns a temporary root, a SQLite Host store, a router over the
//! real `/api/host/*` surface, and a [`FakeSpaceControl`] seam. Pure Host rules
//! can exercise their HTTP behavior without starting a Deployment runtime, and
//! later migrated `security.rs` cases can record the seam calls they expect.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, COOKIE, HOST, ORIGIN};
use axum::http::{Method, Request, Response, StatusCode};
use futures_util::future::BoxFuture;
use neha::config::{AuthConfig, DeploymentPluginSeed, DeploymentPolicy, Storage};
use neha::deployment::DeploymentMode;
use neha::id::Id;
use neha::space_backend::{DepartureImpact, OfflineDirectory, SpaceBackend, SpaceBackendError};
use neha_net::proxy::ProxyConfig;
use serde_json::Value;

use super::seam::{BoxFuture as SeamFuture, SpaceControl};
use super::{ControlPlane, ControlPlaneInit, HostAccount, HostSpace, HostingError};
use crate::store::{HostStore, SessionRevocation};

/// One recorded Session-revocation broadcast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRevocation {
    /// The Spaces that were told about the revocation.
    pub space_ids: Vec<Id>,
    /// The revoked Sessions and Space credentials.
    pub revoked: SessionRevocation,
    /// Whether the Spaces were also told to stop work.
    pub stop_work: bool,
}

/// A protocol-owning fake for the Control Plane's live-Space seam.
///
/// Every notification is recorded so a pure Host test can assert the seam it
/// crossed, while the default answers succeed without a running Deployment.
#[derive(Default)]
pub struct FakeSpaceControl {
    default_space: Mutex<Option<HostSpace>>,
    frozen_accounts: Mutex<Vec<Id>>,
    revocations: Mutex<Vec<RecordedRevocation>>,
    invitation_changes: Mutex<Vec<(Id, Id, String)>>,
    compute_policy_changes: Mutex<Vec<Vec<Id>>>,
    directory_locks: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    cleared_directory_syncs: Mutex<Vec<Id>>,
    fail_revocations: AtomicBool,
}

impl FakeSpaceControl {
    /// Installs the Space a [`SpaceControl::ensure_default_space`] call returns.
    pub fn set_default_space(&self, space: HostSpace) {
        *self
            .default_space
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(space);
    }

    /// Makes Session-revocation broadcasts fail as a pending notice.
    pub fn set_fail_revocations(&self, fail: bool) {
        self.fail_revocations.store(fail, Ordering::SeqCst);
    }

    /// Returns the Accounts a freeze broadcast named, in order.
    pub fn frozen_accounts(&self) -> Vec<Id> {
        self.frozen_accounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the Session-revocation broadcasts, in order.
    pub fn revocations(&self) -> Vec<RecordedRevocation> {
        self.revocations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the recorded invitation-change notices.
    pub fn invitation_changes(&self) -> Vec<(Id, Id, String)> {
        self.invitation_changes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the recorded compute-policy wake batches.
    pub fn compute_policy_changes(&self) -> Vec<Vec<Id>> {
        self.compute_policy_changes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the Spaces whose pending directory sync mark was cleared.
    pub fn cleared_directory_syncs(&self) -> Vec<Id> {
        self.cleared_directory_syncs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl SpaceControl for FakeSpaceControl {
    fn sync_space_id(&self, _space_id: Id) -> SeamFuture<'_, Result<(), HostingError>> {
        Box::pin(async { Ok(()) })
    }

    fn ensure_default_space<'a>(
        &'a self,
        _account: &'a HostAccount,
    ) -> SeamFuture<'a, Result<HostSpace, HostingError>> {
        let space = self
            .default_space
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Box::pin(async move {
            space.ok_or_else(|| {
                HostingError::Unavailable("the fake Space control has no default Space".to_owned())
            })
        })
    }

    fn ensure_default_space_named<'a>(
        &'a self,
        account: &'a HostAccount,
        _requested_name: Option<&'a str>,
    ) -> SeamFuture<'a, Result<HostSpace, HostingError>> {
        self.ensure_default_space(account)
    }

    fn complete_open_onboarding<'a>(
        &'a self,
        _account: &'a HostAccount,
        _session: &'a crate::HostSession,
    ) -> SeamFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn enter_space_named<'a>(
        &'a self,
        _account: &'a HostAccount,
        _session: &'a crate::HostSession,
        space_id: Id,
        _display_name: Option<&'a str>,
    ) -> SeamFuture<'a, Result<String, HostingError>> {
        Box::pin(async move { Ok(format!("http://fake.invalid/space/{space_id}")) })
    }

    fn ensure_space_open<'a>(
        &'a self,
        _address: &'a str,
    ) -> SeamFuture<'a, Result<(), HostingError>> {
        Box::pin(async { Ok(()) })
    }

    fn notify_account_frozen(&self, account: Id) -> SeamFuture<'_, Result<(), HostingError>> {
        self.frozen_accounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(account);
        Box::pin(async { Ok(()) })
    }

    fn notify_revoked_sessions<'a>(
        &'a self,
        space_ids: &'a [Id],
        revoked: &'a SessionRevocation,
        stop_work: bool,
    ) -> SeamFuture<'a, Result<(), HostingError>> {
        self.revocations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(RecordedRevocation {
                space_ids: space_ids.to_vec(),
                revoked: revoked.clone(),
                stop_work,
            });
        let fail = self.fail_revocations.load(Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                Err(HostingError::NotificationPending)
            } else {
                Ok(())
            }
        })
    }

    fn record_invitation_changed<'a>(
        &'a self,
        space_id: Id,
        caller: Id,
        command: &'a str,
    ) -> SeamFuture<'a, ()> {
        self.invitation_changes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((space_id, caller, command.to_owned()));
        Box::pin(async {})
    }

    fn directory_sync_lock(&self, space_id: Id) -> SeamFuture<'_, Arc<tokio::sync::Mutex<()>>> {
        let lock = {
            let mut locks = self
                .directory_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            locks
                .entry(space_id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        Box::pin(async move { lock })
    }

    fn clear_directory_sync_pending(&self, space_id: Id) {
        self.cleared_directory_syncs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(space_id);
    }

    fn notify_compute_policy_changed<'a>(&'a self, space_ids: &'a [Id]) -> SeamFuture<'a, ()> {
        self.compute_policy_changes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(space_ids.to_vec());
        Box::pin(async {})
    }
}

/// A Control Plane that answers Host requests without opening any Space.
pub struct ControlPlaneFixture {
    _root: FixtureRoot,
    /// The assembled Control Plane.
    pub control: Arc<ControlPlane>,
    /// The fake installed behind the Control Plane seam.
    pub space_control: Arc<FakeSpaceControl>,
    router: Router,
}

struct FixtureRoot {
    path: PathBuf,
}

impl FixtureRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("neha-host-fixture-{}", Id::new()));
        std::fs::create_dir_all(&path).expect("the fixture root directory");
        Self { path }
    }
}

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl ControlPlaneFixture {
    /// Builds a Local single-Origin Control Plane.
    pub async fn local() -> Self {
        Self::build(DeploymentMode::Local, false).await
    }

    /// Builds a Hosted single-Origin Control Plane that verifies email.
    pub async fn hosted() -> Self {
        Self::build(DeploymentMode::Standalone, false).await
    }

    /// Builds a Hosted Subdomain Control Plane that can host many Spaces.
    pub async fn hosted_multi_space() -> Self {
        Self::build(DeploymentMode::Standalone, true).await
    }

    async fn build(deployment: DeploymentMode, multi_space: bool) -> Self {
        let root = FixtureRoot::new();
        let store = HostStore::open(&root.path)
            .await
            .expect("the fixture Host store");
        let key = [7_u8; 32];
        store.set_subject_key(key);
        let policy = DeploymentPolicy::resolve(
            deployment,
            multi_space,
            Some("neha.test"),
            false,
            false,
            None,
        )
        .expect("the fixture deployment policy");
        let config = crate::Config {
            root: root.path.clone(),
            storage: Storage::Local,
            domain: "neha.test".to_owned(),
            origin: "http://neha.test".to_owned(),
            external_origin: None,
            ui: None,
            multi_space,
            worker_config: None,
            mailer: None,
        };
        let security = policy.security.clone();
        let auth_state = crate::auth::state::local();
        let passkeys = super::security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let authenticators =
            crate::auth::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let auth = AuthConfig::default();
        let external = crate::oauth::ExternalSignIn::new(&auth, policy.security.clone())
            .expect("an empty provider list builds no client");
        let proxy = ProxyConfig::from_env_lookup(DeploymentMode::Local, |_| None)
            .expect("the fixture proxy policy");
        let space_control = Arc::new(FakeSpaceControl::default());
        let control = Arc::new(ControlPlane::new(ControlPlaneInit {
            config,
            policy,
            storage: Storage::Local,
            host_schema_version: store.schema_version(),
            store,
            space_backend: Arc::new(NoSpaceBackend),
            key,
            plugin_seed: DeploymentPluginSeed::default(),
            auth_state,
            reads_shared_direct_invitations: false,
            auth,
            external,
            passkeys,
            external_passkeys: None,
            authenticators,
            proxy,
            password_work: Arc::new(tokio::sync::Semaphore::new(4)),
            password_hash_params: crate::password::PasswordHashParams::FAST_FOR_TEST,
            dummy_password_hash: Arc::new(std::sync::OnceLock::new()),
            account_changes: tokio::sync::Mutex::new(()),
            mail_http: super::mail::build_http_client().expect("the fixture mail client"),
            catalog: neha_model_client::CatalogStore::with_cache(
                &neha::catalog::CatalogConfig::default(),
                neha_model_client::CatalogCache::Memory,
                security,
            ),
            env_registration_mode: crate::RegistrationMode::InviteOnly,
            env_default_space_quota: if multi_space { 1 } else { 0 },
            billing_support_url: None,
            account_reservations: Arc::new(neha::billing::QuotaReservations::default()),
            client_downloads: crate::client_downloads::ClientDownloads::default(),
            push_relay: Arc::new(super::push_relay::PushRelay::for_test()),
            #[cfg(feature = "postgres")]
            cluster_pool: None,
            space_control: Mutex::new(None),
            direct_access: std::sync::RwLock::new(None),
            desktop_ticket_path: Mutex::new(None),
            draining: std::sync::atomic::AtomicBool::new(false),
        }));
        control.install_space_control(Arc::clone(&space_control) as Arc<dyn SpaceControl>);
        let router = super::routes::router(Arc::clone(&control));
        Self {
            _root: root,
            control,
            space_control,
            router,
        }
    }

    /// Returns the HTTP router over the fixture's Control Plane.
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Creates one Account, optionally an Operator.
    pub async fn create_account(
        &self,
        email: &str,
        display_name: &str,
        operator: bool,
    ) -> HostAccount {
        self.control
            .store()
            .create_account(email, display_name, "unused", operator, 10)
            .await
            .expect("the fixture Account")
    }

    /// Creates one browser Session for `account` and returns its Cookie header.
    pub async fn sign_in(&self, account: &HostAccount) -> String {
        let token = crate::store::random_token();
        let hash = crate::store::hash_token(&token);
        self.control
            .store()
            .create_session(account.id, "browser", "fixture", &hash)
            .await
            .expect("the fixture Session");
        format!("{}={token}", self.control.session_cookie_name())
    }

    /// Builds one request against the fixture with its canonical Host and
    /// Origin headers.
    pub fn request(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, "neha.test")
            .header(ORIGIN, "http://neha.test");
        if let Some(cookie) = cookie {
            builder = builder.header(COOKIE, cookie);
        }
        match body {
            Some(body) => builder
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("the fixture request"),
            None => builder.body(Body::empty()).expect("the fixture request"),
        }
    }

    /// Sends one request through the fixture's HTTP router.
    pub async fn send(&self, request: Request<Body>) -> Response<Body> {
        use tower::ServiceExt as _;
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("the fixture router answers")
    }
}

/// A Space backend that has no directories; pure Host rules never read one.
struct NoSpaceBackend;

impl SpaceBackend for NoSpaceBackend {
    fn directory_available(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        Box::pin(async { Ok(false) })
    }

    fn read_directory(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        Box::pin(async { Err(SpaceBackendError::DirectoryUnavailable) })
    }

    fn departure_impact(
        &self,
        _space_id: Id,
        _subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>> {
        Box::pin(async { Ok(DepartureImpact::default()) })
    }

    fn prepare_restore(&self, _space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        Box::pin(async { Ok(0) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_fixture_serves_authenticated_http_and_records_seam_calls() {
        let fixture = ControlPlaneFixture::local().await;
        let account = fixture
            .create_account("owner@example.com", "Owner", true)
            .await;
        let cookie = fixture.sign_in(&account).await;

        let response = fixture
            .send(fixture.request(Method::GET, "/api/host/me", Some(&cookie), None))
            .await;
        assert_eq!(response.status(), StatusCode::OK);

        let ready = fixture
            .send(fixture.request(Method::GET, "/readyz", None, None))
            .await;
        assert_eq!(ready.status(), StatusCode::OK);
        fixture.control.begin_shutdown();
        let ready = fixture
            .send(fixture.request(Method::GET, "/readyz", None, None))
            .await;
        assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);

        fixture
            .space_control
            .notify_account_frozen(account.id)
            .await
            .expect("the fake accepts a freeze notice");
        assert_eq!(fixture.space_control.frozen_accounts(), vec![account.id]);
    }
}
