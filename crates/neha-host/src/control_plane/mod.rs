//! The Control Plane: Accounts, Sessions, the offline Space directory,
//! Deployment Providers and credits, keys, and the root-domain HTTP surface.
//!
//! This half of `neha-host` never opens a Space and never names the server
//! runtime type, a command, a run, or the Space state. Its only contact with a live
//! Deployment is the narrow [`seam::SpaceControl`] it installs once the
//! deployment runtime exists; every adapter points Runtime → Control Plane.

#[cfg(any(test, feature = "test-support"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use neha::config::{AddressMode, AuthConfig, DeploymentPolicy, Storage};
use neha::id::Id;
use neha::identity::MAX_DISPLAY_NAME_CHARS;
use neha::seam::SessionClient;
use neha::seq::Seq;
use neha::space_backend::{SpaceBackend, SpaceBackendError};
use neha::time::Timestamp;
use neha_net::proxy::ProxyConfig;
#[cfg(any(test, feature = "test-support"))]
use neha_record::pause::PauseMap;

mod accounts;
pub mod address;
pub mod connect;
pub mod credits;
pub mod desktop;
pub mod direct;
pub mod directory;
pub mod external;
pub mod handoff;
pub mod identity;
pub mod key;
pub mod mail;
mod maintenance;
pub mod plugins;
pub mod providers;
pub mod push_relay;
pub mod recovery;
pub mod routes;
pub mod seam;
pub mod security;
mod sessions;
mod space_registry;
#[cfg(test)]
pub(crate) mod test_support;

pub use accounts::AccountDirectory;
pub use maintenance::{HostMaintenance, PushRelayListener};
pub use sessions::{
    HandoffExchange, HandoffSignIn, HostSessions, ResolvedSpaceCredential, SpaceCredentialKind,
    SubjectRevocation,
};
pub use space_registry::SpaceRegistry;

pub use crate::auth::state::{self as auth_state, AuthStateBackend};
pub use crate::store::{
    self, DeviceApproval, DeviceLoginPreview, DeviceLoginStart, DeviceLoginState,
    DevicePreviewSpace, HostAccount, HostError, HostInvitation, HostSession, HostSpace,
    HostSpaceInvitation, HostSpaceInvitationSummary, HostStore,
    SCHEMA_VERSION as HOST_SCHEMA_VERSION, SpaceStatus,
};
pub use crate::types::*;
#[allow(unused_imports)]
pub use address::validate;
#[allow(unused_imports)]
pub use credits::{
    AccountBillingOverview, AdminAccountCreditDetail, AdminBillingConfigPatch,
    AdminCreditAdjustmentResponse, AdminCreditsOverview,
};
#[allow(unused_imports)]
pub use providers::{
    AdminAddProviderRequest, AdminModelDeclaration, AdminPreviewProviderRequest,
    AdminProviderTestResponse, AdminTestProviderDraftRequest, AdminUpdateModelRequest,
    AdminUpdateProviderRequest, AdminWebSearchKeyRequest, AdminWebSearchTestResponse,
    AdminWebSearchUpdate,
};
use seam::SpaceControl;
#[allow(unused_imports)]
pub use security::HostLogin;

pub use external::{ExternalCallback, ExternalStart, ExternalStep};
use key::KeySealer;

/// Which deployment origin a Control Plane request addressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOriginKind {
    /// The deployment's canonical root or Local browser origin.
    Local,
    /// The external HTTPS origin a Local Space additionally serves.
    External,
}

/// One Control Plane request's resolved origin and cookie policy.
#[derive(Clone, Debug)]
pub struct HostOrigin {
    /// Which origin shape the request named.
    pub kind: HostOriginKind,
    /// The canonical origin, with no trailing slash.
    pub origin: String,
    /// Whether the origin is served over TLS.
    pub secure: bool,
    /// The Host Session cookie name this origin uses.
    pub cookie_name: String,
}

/// The business pool used for cluster ownership and cross-Pod coordination.
/// A local deployment has no such pool, even in a PostgreSQL-enabled build.
#[derive(Default)]
pub enum ClusterPool {
    /// No cross-process coordinator.
    #[default]
    Local,
    /// The deployment's business pool, distinct from the control pool.
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
}

impl ClusterPool {
    /// Whether the deployment needs cross-Pod ownership checks.
    pub fn is_configured(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

/// The host state a Deployment resolves before it hands authority to a
/// [`ControlPlane`].
///
/// Construction goes through this value so the Deployment key is sealed into
/// a [`KeySealer`] and the raw store is not exposed from the assembled
/// Control Plane.
pub struct ControlPlaneInit {
    /// The deployment root, origin, domain, mailer, and UI location.
    pub config: Config,
    /// The resolved deployment policy.
    pub policy: DeploymentPolicy,
    /// Where Space File bytes live.
    pub storage: Storage,
    /// The deployment database.
    pub store: HostStore,
    /// The schema version this build expects.
    pub host_schema_version: i64,
    /// Offline Space reads for the directory and lifecycle decisions.
    pub space_backend: Arc<dyn SpaceBackend>,
    /// The Deployment key that seals collection tokens and member subjects.
    pub key: [u8; 32],
    /// The Deployment plugin settings and OAuth clients this process started
    /// with, used whenever the Console has not overridden them.
    pub plugin_seed: neha::config::DeploymentPluginSeed,
    /// Sign-in budget, email-code, and WebAuthn state.
    pub auth_state: Arc<dyn AuthStateBackend>,
    /// Whether this process reads the direct-invitation capability a Host Pod
    /// publishes to shared auth state.
    pub reads_shared_direct_invitations: bool,
    /// The sign-in methods this deployment offers, from `[auth]`.
    pub auth: AuthConfig,
    /// The transport external sign-in uses, present only when `auth` names a
    /// provider.
    pub external: Option<crate::oauth::ExternalSignIn>,
    /// The deployment's Passkey configuration for its canonical origin.
    pub passkeys: Option<crate::auth::passkey::Passkeys>,
    /// The Passkey configuration for the external HTTPS origin a Local Space
    /// also serves.
    pub external_passkeys: Option<crate::auth::passkey::Passkeys>,
    /// Authenticator enrollment challenges.
    pub authenticators: crate::auth::authenticator::Challenges,
    /// The proxy policy every Space inherits.
    pub proxy: ProxyConfig,
    /// The bounded password-hashing pool.
    pub password_work: Arc<tokio::sync::Semaphore>,
    /// Argon2id cost parameters for password hashing.
    pub password_hash_params: crate::auth::password::PasswordHashParams,
    /// Per-instance dummy password hash used when an unknown account signs in.
    pub dummy_password_hash: Arc<std::sync::OnceLock<String>>,
    /// Serializes Account freeze and resume decisions.
    pub account_changes: tokio::sync::Mutex<()>,
    /// The HTTP client that delivers email.
    pub mail_http: reqwest::Client,
    /// Deployment Model catalog metadata.
    pub catalog: neha_model_client::CatalogStore,
    /// How open registration is gated.
    pub env_registration_mode: crate::RegistrationMode,
    /// The default Space quota per Account.
    pub env_default_space_quota: u32,
    /// The optional Operator contact link for asking for more Deployment
    /// credit.
    pub billing_support_url: Option<String>,
    /// In-process Account-level in-flight Deployment credit reservations shared
    /// across Spaces hosted by this process.
    pub account_reservations: Arc<neha::billing::QuotaReservations>,
    /// The client-installer distribution this Deployment offers.
    pub client_downloads: crate::client_downloads::ClientDownloads,
    /// The built-in Push Relay state.
    pub push_relay: std::sync::Arc<push_relay::PushRelay>,
    /// The Cluster business database pool for owner lookups and control queries.
    pub cluster_pool: ClusterPool,
    /// The deployment runtime installed behind the seam, once it exists.
    pub space_control: std::sync::Mutex<Option<Arc<dyn SpaceControl>>>,
    /// The running direct-access runtime, once `--direct` brought its P2P
    /// endpoint online.
    pub direct_access: std::sync::RwLock<Option<Arc<dyn direct::DirectAccess>>>,
    /// Where the deployment runtime wrote the current Desktop session ticket.
    pub desktop_ticket_path: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// Whether this deployment started shutting down its listener and Spaces.
    pub draining: std::sync::atomic::AtomicBool,
}

impl From<ControlPlaneInit> for ControlPlane {
    fn from(init: ControlPlaneInit) -> Self {
        Self::new(init)
    }
}

/// The deployment-wide data and identity state one Control Plane owns.
pub struct ControlPlane {
    /// The deployment root, origin, domain, mailer, and UI location.
    pub config: Config,
    /// The resolved deployment policy.
    pub policy: DeploymentPolicy,
    /// Where Space File bytes live.
    pub storage: Storage,
    /// The deployment database.
    store: HostStore,
    /// The schema version this build expects.
    pub host_schema_version: i64,
    /// Offline Space reads for the directory and lifecycle decisions.
    pub space_backend: Arc<dyn SpaceBackend>,
    /// The Deployment key that seals collection tokens and member subjects.
    key: KeySealer,
    /// The Deployment plugin settings and OAuth clients this process started
    /// with, used whenever the Console has not overridden them.
    pub plugin_seed: neha::config::DeploymentPluginSeed,
    /// Sign-in budget, email-code, and WebAuthn state.
    pub auth_state: Arc<dyn AuthStateBackend>,
    /// Whether this process reads the direct-invitation capability a Host Pod
    /// publishes to shared auth state.
    ///
    /// Only a Cluster `Role::Space` Pod, which never holds mail or
    /// identity-provider secrets, reads the shared value. A Host or All
    /// process owns the authoritative configuration and answers from its own
    /// answer, so a stale shared value can never turn its capability on.
    pub(crate) reads_shared_direct_invitations: bool,
    /// The sign-in methods this deployment offers, from `[auth]`.
    pub auth: AuthConfig,
    /// The transport external sign-in uses, present only when `auth` names a
    /// provider, so a deployment without one keeps no outbound client.
    pub external: Option<crate::oauth::ExternalSignIn>,
    /// The deployment's Passkey configuration for its canonical origin.
    pub passkeys: Option<crate::auth::passkey::Passkeys>,
    /// The Passkey configuration for the external HTTPS origin a Local Space
    /// also serves. Its RP ID is that host, so a credential registered there
    /// would not verify under the loopback RP ID, and vice versa.
    pub(crate) external_passkeys: Option<crate::auth::passkey::Passkeys>,
    /// Authenticator enrollment challenges.
    pub(crate) authenticators: crate::auth::authenticator::Challenges,
    /// The proxy policy every Space inherits.
    pub proxy: ProxyConfig,
    /// The bounded password-hashing pool.
    pub(crate) password_work: Arc<tokio::sync::Semaphore>,
    /// Argon2id cost parameters for password hashing.
    pub password_hash_params: crate::auth::password::PasswordHashParams,
    /// Per-instance dummy password hash used when an unknown account signs in.
    pub(crate) dummy_password_hash: Arc<std::sync::OnceLock<String>>,
    /// Serializes Account freeze and resume decisions.
    pub(crate) account_changes: tokio::sync::Mutex<()>,
    /// The HTTP client that delivers email.
    pub mail_http: reqwest::Client,
    /// Deployment Model catalog metadata.
    pub catalog: neha_model_client::CatalogStore,
    /// How open registration is gated.
    pub(crate) env_registration_mode: crate::RegistrationMode,
    /// The default Space quota per Account.
    pub(crate) env_default_space_quota: u32,
    /// The optional Operator contact link for asking for more Deployment
    /// credit, validated once at startup from `NEHA_BILLING_SUPPORT_URL`.
    pub billing_support_url: Option<String>,
    /// In-process Account-level in-flight Deployment credit reservations shared
    /// across Spaces hosted by this process.
    pub(crate) account_reservations: Arc<neha::billing::QuotaReservations>,
    /// The client-installer distribution this Deployment offers, resolved once
    /// at startup from `NEHA_CLIENT_DOWNLOADS_*`.
    pub client_downloads: crate::client_downloads::ClientDownloads,
    /// The built-in Push Relay state: whether this Deployment offers it,
    /// stream concurrency limits, per-channel rate limiting, and the
    /// in-process wake fanout.
    pub push_relay: std::sync::Arc<push_relay::PushRelay>,
    /// The Cluster business database pool for owner lookups and control queries.
    pub cluster_pool: ClusterPool,
    /// The deployment runtime installed behind the seam, once it exists.
    pub space_control: std::sync::Mutex<Option<Arc<dyn SpaceControl>>>,
    /// The running direct-access runtime, once `--direct` brought its P2P
    /// endpoint online.
    pub(crate) direct_access: std::sync::RwLock<Option<Arc<dyn direct::DirectAccess>>>,
    /// Where the deployment runtime wrote the current Desktop session ticket.
    ///
    /// The runtime derives the file from the configuration directory and
    /// reports it here, so the Control Plane can remove it when a password,
    /// passkey, confirmed Authenticator, second Member, or a redeemed ticket
    /// withdraws desktop auto-restore.
    pub(crate) desktop_ticket_path: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// Whether this deployment started shutting down its listener and Spaces.
    ///
    /// Readiness answers `503` from the first stop request on, so a Service
    /// removes this Pod before its Spaces release their leases.
    pub draining: std::sync::atomic::AtomicBool,
    /// Bearer token required by `GET /metrics`, defaulting to `NEHA_METRICS_TOKEN`.
    metrics_token: std::sync::RwLock<Option<String>>,
    /// Test-only pauses scoped to this Control Plane.
    #[cfg(any(test, feature = "test-support"))]
    barriers: Arc<ControlPlaneTestBarriers>,
}

/// The test-only pauses one Control Plane owns.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub(crate) struct ControlPlaneTestBarriers {
    connect_bind: PauseMap<String>,
    connect_status: PauseMap<String>,
    offline_directory: PauseMap<Id>,
}

impl ControlPlane {
    /// Assembles a Control Plane from the host state its deployment resolved.
    #[must_use]
    pub fn new(init: ControlPlaneInit) -> Self {
        Self {
            config: init.config,
            policy: init.policy,
            storage: init.storage,
            store: init.store,
            host_schema_version: init.host_schema_version,
            space_backend: init.space_backend,
            key: KeySealer::new(init.key),
            plugin_seed: init.plugin_seed,
            auth_state: init.auth_state,
            reads_shared_direct_invitations: init.reads_shared_direct_invitations,
            auth: init.auth,
            external: init.external,
            passkeys: init.passkeys,
            external_passkeys: init.external_passkeys,
            authenticators: init.authenticators,
            proxy: init.proxy,
            password_work: init.password_work,
            password_hash_params: init.password_hash_params,
            dummy_password_hash: init.dummy_password_hash,
            account_changes: init.account_changes,
            mail_http: init.mail_http,
            catalog: init.catalog,
            env_registration_mode: init.env_registration_mode,
            env_default_space_quota: init.env_default_space_quota,
            billing_support_url: init.billing_support_url,
            account_reservations: init.account_reservations,
            client_downloads: init.client_downloads,
            push_relay: init.push_relay,
            cluster_pool: init.cluster_pool,
            space_control: init.space_control,
            direct_access: init.direct_access,
            desktop_ticket_path: init.desktop_ticket_path,
            draining: init.draining,
            metrics_token: std::sync::RwLock::new(neha_telemetry::metrics::token()),
            #[cfg(any(test, feature = "test-support"))]
            barriers: Arc::new(ControlPlaneTestBarriers::default()),
        }
    }

    /// Returns the Bearer token required by `GET /metrics`, when enabled.
    #[must_use]
    pub fn metrics_token(&self) -> Option<String> {
        self.metrics_token
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Overrides the Bearer token required by `GET /metrics` for this Control
    /// Plane instance only (tests only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_metrics_token_for_test(&self, token: Option<&str>) {
        *self
            .metrics_token
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = token.map(str::to_owned);
    }

    /// Returns the sealer that performs this deployment's keyed operations.
    #[must_use]
    pub fn sealer(&self) -> KeySealer {
        self.key.clone()
    }

    /// Replaces the Deployment key in a test fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub fn replace_key_for_test(&mut self, key: [u8; 32]) {
        self.key = KeySealer::new(key);
    }

    /// Marks this deployment as shutting down.
    ///
    /// Idempotent, and deliberately separate from the listener stop: readiness
    /// must answer `503` for the whole drain, while the listener keeps serving
    /// the Spaces this Pod still holds until they are released.
    pub fn begin_shutdown(&self) {
        self.draining
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Open Push Relay streams watch shutdown directly, so the listener's
        // graceful stop does not wait for a keep-alive tick.
        self.notify_push_relay_shutdown();
    }

    /// Wakes every Push Relay stream and stops its maintenance loop.
    pub fn notify_push_relay_shutdown(&self) {
        self.push_relay.notify_shutdown();
    }

    /// Returns whether this deployment stopped taking new work.
    pub fn is_shutting_down(&self) -> bool {
        self.draining.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Installs the running Deployment behind the Control Plane seam.
    pub fn install_space_control(&self, control: Arc<dyn SpaceControl>) {
        *self
            .space_control
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(control);
    }

    /// Returns the installed deployment runtime seam.
    ///
    /// Every caller runs inside a started Deployment except a few state-only
    /// backend tests, which never reach these paths.
    pub fn space_control(&self) -> Result<Arc<dyn SpaceControl>, HostingError> {
        self.space_control
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| {
                HostingError::Unavailable("the deployment runtime is not available".to_owned())
            })
    }
}

impl ControlPlane {
    /// Returns the Account that must be the only Operator after reconciling a
    /// single-Space Owner. Multi-Space Deployments keep Operator authority
    /// independent of any one Space Owner.
    pub fn directory_operator_owner(&self, owner: Id) -> Option<Id> {
        matches!(
            self.policy.address_mode,
            neha::config::AddressMode::SingleOrigin { .. }
        )
        .then_some(owner)
    }

    /// Returns the deployment's data root.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.config.root
    }

    /// Returns the deployment database for test fixtures.
    ///
    /// Production code reads and writes Host state through [`Self::spaces`],
    /// [`Self::sessions`], [`Self::accounts`], and [`Self::maintenance`].
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn store(&self) -> &HostStore {
        &self.store
    }

    /// Returns the registry that owns Space directory, Membership, and status
    /// writes.
    #[must_use]
    pub fn spaces(&self) -> SpaceRegistry<'_> {
        SpaceRegistry::new(self)
    }

    /// Returns the authority that owns Host Sessions, Space credentials,
    /// handoffs, and Account-wide revocation.
    #[must_use]
    pub fn sessions(&self) -> HostSessions<'_> {
        HostSessions::new(self)
    }

    /// Returns the directory that owns Account reads, deployment account
    /// policy, and the initial setup token.
    #[must_use]
    pub fn accounts(&self) -> AccountDirectory<'_> {
        AccountDirectory::new(self)
    }

    /// Returns the handle that owns maintenance leases and background cleanup.
    #[must_use]
    pub fn maintenance(&self) -> HostMaintenance<'_> {
        HostMaintenance::new(self)
    }

    /// Returns the Host database backend name (`sqlite` or `postgres`), for
    /// operator diagnostics.
    #[must_use]
    pub fn database_backend(&self) -> &'static str {
        self.store.backend_name()
    }

    /// Closes the database pools exclusively owned by this Control Plane.
    pub async fn close(&self) {
        self.store.close().await;
    }

    /// Returns the PostgreSQL control pool, when this deployment has one.
    ///
    /// Delegates to the store so a test pool override keeps taking effect.
    #[cfg(feature = "postgres")]
    #[must_use]
    pub fn control_pool(&self) -> Option<sqlx::PgPool> {
        self.store.control_pool()
    }

    /// Returns the base domain.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.config.domain
    }

    /// Returns the built browser client directory.
    #[must_use]
    pub fn ui(&self) -> Option<&PathBuf> {
        self.config.ui.as_ref()
    }

    /// Returns the root domain's origin.
    #[must_use]
    pub fn public_origin(&self) -> String {
        self.config.origin.clone()
    }

    /// Returns the external HTTPS origin this deployment also serves.
    #[must_use]
    pub fn external_origin(&self) -> Option<&str> {
        self.config.external_origin.as_deref()
    }

    /// Returns the origin a link meant to be shared names.
    ///
    /// When the deployment serves an external origin, a link another device
    /// opens must use it; the loopback origin reaches only this machine.
    #[must_use]
    pub fn sharing_origin(&self) -> String {
        self.external_origin()
            .unwrap_or(&self.config.origin)
            .trim_end_matches('/')
            .to_owned()
    }

    /// Returns the origin a phone's `/connect` link names.
    ///
    /// A Local single-Space deployment uses its external origin. A Hosted
    /// single-Space deployment serves one public origin, and its `/connect`
    /// page lives there. A multi-Space deployment has no single page to name,
    /// so it offers no QR link.
    #[must_use]
    pub fn connect_origin(&self) -> Option<String> {
        if let Some(external) = self.external_origin() {
            return Some(external.to_owned());
        }
        let origin = self.public_origin();
        (self.single_origin() && origin.starts_with("https://")).then_some(origin)
    }

    /// Resolves the deployment origin one request's Host names.
    ///
    /// A Local Space with remote access answers on its loopback origin and one
    /// external HTTPS origin; every other deployment has exactly the configured
    /// root origin. A Host that names neither is a request for another site.
    #[must_use]
    pub fn request_origin(&self, headers: &axum::http::HeaderMap) -> Option<HostOrigin> {
        let host = headers
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())?;
        if let Some(external) = self.external_origin()
            && neha_net::authority::same_authority(external, host, "https")
        {
            return Some(HostOrigin {
                kind: HostOriginKind::External,
                origin: external.to_owned(),
                secure: true,
                cookie_name: "__Host-neha_host".to_owned(),
            });
        }
        let origin = self.config.origin.trim_end_matches('/');
        let scheme = if origin.starts_with("https://") {
            "https"
        } else {
            "http"
        };
        let ours = neha_net::authority::same_authority(origin, host, scheme)
            || neha_net::authority::same_host_name(origin, host);
        ours.then(|| HostOrigin {
            kind: HostOriginKind::Local,
            origin: origin.to_owned(),
            secure: scheme == "https",
            cookie_name: self.session_cookie_name(),
        })
    }

    /// Returns whether a request reached this process directly on loopback.
    ///
    /// The request must name this deployment's canonical Local origin (not its
    /// external HTTPS origin), come from a loopback peer (including an
    /// IPv4-mapped IPv6 address), and carry no header a proxy adds. A request
    /// relayed through a same-host proxy fails even when its TCP peer is
    /// loopback: such a proxy names the external origin or adds a forwarding
    /// marker.
    #[must_use]
    pub fn is_direct_loopback(
        &self,
        peer: std::net::IpAddr,
        headers: &axum::http::HeaderMap,
    ) -> bool {
        let local_origin = self
            .request_origin(headers)
            .is_some_and(|origin| origin.kind == HostOriginKind::Local);
        local_origin
            && neha::cluster::canonical_ip(peer).is_loopback()
            && !neha_net::proxy::has_forwarding_marker(headers)
    }

    /// Returns whether Account email verification and reset are enabled.
    #[must_use]
    pub fn verification_required(&self) -> bool {
        self.config.mailer.is_some()
    }

    /// Returns whether Accounts on this Deployment can sign in with an emailed
    /// one-time code.
    #[must_use]
    pub fn email_otp_enabled(&self) -> bool {
        self.policy.security.require_email && self.mailer().is_some()
    }

    /// Returns whether `account` may change its email address on this
    /// Deployment.
    ///
    /// Local deployments carry no email-change workflow. Hosted deployments
    /// allow changing an email whenever `require_email` is enabled or the
    /// Account already carries an email address.
    #[must_use]
    pub fn email_change_allowed(&self, account: &HostAccount) -> bool {
        self.proxy.deployment() != neha::deployment::DeploymentMode::Local
            && (self.policy.security.require_email || account.email.is_some())
    }

    /// Returns whether this process's own configuration offers direct
    /// (named-recipient) Space invitations.
    ///
    /// A Local deployment has no Console inbox, and a Hosted deployment without
    /// a way to verify an email address cannot finish an email-addressed
    /// invitation, so both rely on invitation links only. A Cluster Space Pod
    /// holds neither mail nor identity-provider secrets, so it publishes this
    /// local answer through [`Self::direct_space_invitations_enabled`] instead
    /// and reads the Host Pod's answer from shared auth state.
    #[must_use]
    pub fn local_direct_space_invitations_enabled(&self) -> bool {
        if self.proxy.deployment() == neha::deployment::DeploymentMode::Local {
            return false;
        }
        if !self.policy.security.require_email {
            return false;
        }
        self.mailer().is_some() || !self.external_providers().is_empty()
    }

    /// Returns whether this Deployment offers direct (named-recipient) Space
    /// invitations.
    ///
    /// A Local deployment or a deployment that verifies no email address relies
    /// on invitation links only. A process that holds a mailer or an external
    /// identity provider answers from its own configuration. A Host or All
    /// process without either answers `false` and never reads shared auth
    /// state. Only a Cluster Space Pod, which never receives mail or
    /// identity-provider secrets, reads the capability a Host Pod published to
    /// shared auth state, and fails closed when the row is absent, unreadable,
    /// or anything other than `1`.
    #[must_use]
    pub async fn direct_space_invitations_enabled(&self) -> bool {
        if self.proxy.deployment() == neha::deployment::DeploymentMode::Local
            || !self.policy.security.require_email
        {
            return false;
        }
        if self.local_direct_space_invitations_enabled() {
            return true;
        }
        if !self.reads_shared_direct_invitations {
            return false;
        }
        read_shared_direct_space_invitations(self.auth_state.as_ref()).await
    }

    /// Returns the configured Account email gateway, if any.
    #[must_use]
    pub fn mailer(&self) -> Option<&Mailer> {
        self.config.mailer.as_ref()
    }

    /// Returns the default Space named by a SingleOrigin policy, if it exists.
    pub async fn default_space_id(&self) -> Result<Option<Id>, HostError> {
        let AddressMode::SingleOrigin { default_address } = &self.policy.address_mode else {
            return Ok(None);
        };
        Ok(self
            .store
            .space_by_address(default_address)
            .await?
            .map(|space| space.id))
    }

    /// Returns the origin a Space link or listing names for one address.
    ///
    /// A Local single-Space deployment names its external origin when it
    /// serves one, because a shared link must reach another device; the
    /// Space's own canonical origin keeps naming the loopback listener.
    #[must_use]
    pub fn shared_space_origin(&self, address: &str) -> String {
        self.shared_space_origin_for(address, None)
    }

    /// Returns the shared origin for one Space row, honouring any Operator-set
    /// custom domain over the built-in subdomain.
    #[must_use]
    pub fn shared_space_origin_of(&self, space: &HostSpace) -> String {
        self.shared_space_origin_for(&space.address, space.custom_host.as_deref())
    }

    /// Returns the shared origin for a Space address and optional custom host.
    #[must_use]
    pub fn shared_space_origin_for(&self, address: &str, custom_host: Option<&str>) -> String {
        if self.single_origin() {
            return self.sharing_origin();
        }
        self.space_origin_for(address, custom_host)
    }

    /// Returns the Space's origin from its address.
    #[must_use]
    pub fn space_origin(&self, address: &str) -> String {
        self.space_origin_for(address, None)
    }

    /// Returns the Space's origin from its full directory row, preferring its
    /// configured custom domain over `{address}.{domain}`.
    #[must_use]
    pub fn space_origin_of(&self, space: &HostSpace) -> String {
        self.space_origin_for(&space.address, space.custom_host.as_deref())
    }

    /// Returns the Space's canonical origin from its address and optional
    /// custom hostname.
    #[must_use]
    pub fn space_origin_for(&self, address: &str, custom_host: Option<&str>) -> String {
        if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            return self.config.origin.clone();
        }
        let host = match custom_host {
            Some(custom) => custom.to_owned(),
            None => format!("{address}.{}", self.config.domain),
        };
        let Ok(mut url) = reqwest::Url::parse(&self.config.origin) else {
            return format!("https://{host}");
        };
        if url.set_host(Some(&host)).is_err() {
            return format!("https://{host}");
        }
        url.set_path("");
        url.to_string().trim_end_matches('/').to_owned()
    }

    /// Returns the canonical hostname (without scheme or port) a Space serves on.
    #[must_use]
    pub fn space_host_of(&self, space: &HostSpace) -> String {
        if self.single_origin() {
            return self.config.domain.clone();
        }
        space
            .custom_host
            .clone()
            .unwrap_or_else(|| format!("{}.{}", space.address, self.config.domain))
    }

    /// Validates an Operator-configured custom domain against the deployment
    /// policy, root domain, and optional public-pages origin.
    pub fn validate_custom_space_host(&self, raw: &str) -> Result<String, HostingError> {
        if self.single_origin() {
            return Err(HostingError::Message(
                "custom Space domains are only available in multi-Space deployments".to_owned(),
            ));
        }
        if !self.policy.allow_custom_space_domains {
            return Err(HostingError::Forbidden(
                "custom Space domains are disabled on this deployment; set NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1 to enable them",
            ));
        }
        let public_pages_host = std::env::var("NEHA_PUBLIC_PAGES_ORIGIN")
            .ok()
            .and_then(|value| reqwest::Url::parse(value.trim()).ok())
            .and_then(|url| url.host_str().map(str::to_owned));
        neha::routing::normalize_custom_space_host(
            raw,
            &self.config.domain,
            public_pages_host.as_deref(),
        )
        .map_err(|message| HostingError::Message(message.to_owned()))
    }

    /// Returns whether the deployment has no account yet.
    pub async fn initialized(&self) -> Result<bool, HostError> {
        if !self.store.has_accounts().await? {
            return Ok(false);
        }
        if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            return Ok(self.default_space_id().await?.is_some());
        }
        Ok(true)
    }

    /// Returns the account and session a browser cookie names.
    pub async fn session_from_cookie(
        &self,
        headers: &axum::http::HeaderMap,
    ) -> Option<(HostAccount, HostSession)> {
        let origin = self.request_origin(headers)?;
        let token = cookie_token(headers, &origin.cookie_name)?;
        let hash = store::hash_token(token);
        self.store.authenticate(&hash).await.ok().flatten()
    }

    /// Returns the cookie name the root domain uses.
    #[must_use]
    pub fn session_cookie_name(&self) -> String {
        if self.public_origin().starts_with("https://") {
            "__Host-neha_host".to_owned()
        } else {
            "neha_host".to_owned()
        }
    }

    /// Returns the pairwise subject one Account has in one Space.
    pub fn subject(&self, space: Id, account: Id) -> String {
        self.key.pairwise_subject(space, account)
    }

    /// The client-installer distribution this Deployment offers.
    pub fn client_downloads(&self) -> &crate::client_downloads::ClientDownloads {
        &self.client_downloads
    }

    /// Returns whether this deployment serves one default Space on its root origin.
    pub fn single_origin(&self) -> bool {
        matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. })
    }

    /// Refuses lifecycle mutations that would violate the one-default-Space
    /// layout. Bootstrap uses the internal creator instead.
    pub fn reject_single_origin_mutation(&self) -> Result<(), HostingError> {
        if self.single_origin() {
            return Err(HostingError::Message(
                "a single-Space deployment hosts its default Space only".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Reads the Host-published direct-invitation capability from shared auth
/// state, failing closed on a missing, unreadable, or unrecognized value.
pub async fn read_shared_direct_space_invitations(auth_state: &dyn AuthStateBackend) -> bool {
    matches!(
        auth_state
            .get("deployment_capability", "direct_space_invitations")
            .await,
        Ok(Some(value)) if value == b"1"
    )
}

/// A transaction-scoped cross-Pod lifecycle lock.
pub enum ChangeLock {
    /// The local backend has no second process to serialize with.
    Local,
    /// PostgreSQL holds the lock until this transaction drops.
    #[cfg(feature = "postgres")]
    Postgres {
        _transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

impl ControlPlane {
    /// Serializes Account freeze and resume across Host replicas.
    pub async fn account_change_lock(&self, account: Id) -> Result<ChangeLock, HostingError> {
        self.change_lock(
            neha_sql::advisory_locks::HOST_ACCOUNT_CHANGE_LOCK,
            &account.to_string(),
        )
        .await
    }

    /// Serializes one Space's lifecycle transitions across Host replicas.
    pub async fn space_change_lock(&self, space: Id) -> Result<ChangeLock, HostingError> {
        self.change_lock(
            neha_sql::advisory_locks::HOST_SPACE_CHANGE_LOCK,
            &space.to_string(),
        )
        .await
    }

    async fn change_lock(&self, namespace: i32, key: &str) -> Result<ChangeLock, HostingError> {
        #[cfg(not(feature = "postgres"))]
        let _ = (namespace, key);
        #[cfg(feature = "postgres")]
        if self.cluster_pool.is_configured() {
            // The lifecycle change lock lives on the dedicated directory lock
            // pool, never on the business pool: a holder's nested directory
            // queries must not compete with the transaction holding the lock.
            let transaction = self
                .store
                .lock_lifecycle_change(namespace, key)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Ok(ChangeLock::Postgres {
                _transaction: transaction,
            });
        }
        Ok(ChangeLock::Local)
    }

    pub async fn account_space_ids(&self, account: Id) -> Result<Vec<Id>, HostingError> {
        self.spaces()
            .account_space_ids(account)
            .await
            .map_err(|error| HostingError::AccountDirectoryUnavailable(error.to_string()))
    }
}

impl ControlPlane {
    pub async fn release_sealed_address(
        &self,
        operator: &HostAccount,
        address: &str,
    ) -> Result<(), HostingError> {
        self.require_fresh_operator(operator, "only an Operator can release Space addresses")
            .await?;
        self.reject_single_origin_mutation()?;
        let address = validate(address).map_err(HostingError::Message)?;
        if self.store.release_sealed_address(&address).await? {
            Ok(())
        } else {
            Err(HostingError::NotFound("no such reserved Space address"))
        }
    }
}
