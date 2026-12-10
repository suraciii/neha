//! Multi-Space hosting: one deployment, one process, many Spaces.
//!
//! The hosting layer owns the root domain's Accounts, Sessions, and Space
//! directory. It opens each Space on demand and answers the hosting layer's
//! narrow authentication questions through its delegated-auth seam.
//!
//! A Space never reads this layer's database. Hosting reconciles a cold Space's
//! directory through `SpaceBackend` and never reads its Vault or File bytes.

pub mod address;
mod control;
mod credits;
mod directory;
mod key;
mod membership;
mod providers;
mod recovery;
mod routes;
mod runtime;
mod security;
pub(crate) mod store;
mod transport;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::HOST;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tower::ServiceExt as _;
use ts_rs::TS;

use crate::auth_state::{self, AuthStateBackend};
use crate::blobs::Blobs;
use crate::config::{AddressMode, DeploymentPolicy, Storage};
use crate::home::Home;
use crate::identity::{MAX_DISPLAY_NAME_CHARS, SessionClient};
use crate::proxy::ProxyConfig;
use crate::server::{
    DelegatedIdentity, DelegatedSignIn, ServerError, SessionAuthority, SpaceServer,
};
use crate::space_backend::{SpaceBackend, SpaceBackendError, SqliteSpaceBackend};

pub(crate) use transport::SharedTransport;

pub use credits::{
    AdminBillingConfigPatch, AdminComputerUsageRow, AdminCreditsOverview, AdminDailyUsage,
    AdminModelUsageRow, AdminSpaceCreditDetail, AdminSpaceCreditRow, AdminSpaceUsageRow,
    AdminUsageSummary,
};
pub use providers::{
    AdminAddProviderRequest, AdminCatalogVendor, AdminModelDeclaration, AdminModelView,
    AdminPreviewModelView, AdminPreviewProviderRequest, AdminProviderView, AdminUpdateModelRequest,
};
pub use recovery::{RecoveredAccount, RecoveryError, recover_authenticator, recover_password};
#[cfg(feature = "postgres")]
pub use recovery::{recover_authenticator_postgres, recover_password_postgres};
pub use routes::{
    AcceptInvitationResponse, AdminAccountView, AdminAccountsResponse, AdminCatalogResponse,
    AdminModelUpdatedResponse, AdminModelsResponse, AdminPreviewModelsResponse,
    AdminProviderCreatedResponse, AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse,
    AuthenticatorSetup, BillingConfigResponse, CreatedInvitation, CreatedSpaceInvitation,
    CreatedSpaceResponse, DeploymentConfig, DeviceApprovalResponse, HostMe, HostSpaceMemberView,
    HostSpaceMembersResponse, InvitationsResponse, SessionView, SpaceInvitationComplete,
    SpaceInvitationsResponse, SpaceView, SpacesResponse, UrlResponse,
};
pub use store::{
    DATABASE_FILE as HOST_DATABASE_FILE, DEFAULT_SPACE_INVITATION_MAX_USES, DeviceApproval,
    DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAccount, HostDeploymentConfig,
    HostError, HostInvitation, HostModelRecord, HostProviderRecord, HostSession, HostSpace,
    HostSpaceCreditGrant, HostSpaceCreditRecord, HostSpaceInvitation, HostSpaceInvitationSummary,
    HostSpaceMember, HostStore, MAX_SPACE_INVITATION_MAX_USES,
    SCHEMA_VERSION as HOST_SCHEMA_VERSION, SessionRevocation, SpaceInvitationStatus, SpaceLeave,
    invalidate_restored_host_credentials,
};

use address::validate;
use control::ControlRequest;
pub use security::HostLogin;

/// Returns the `host[:port]` authority of one public origin.
fn public_authority(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Returns the stable loopback hostname a Local deployment derives from its
/// canonical home path.
#[must_use]
pub fn local_domain(root: &Path) -> String {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    crate::server::local_browser_host(&root)
}

/// Refuses the pre-unification flat Space layout without changing its files.
///
/// The Deployment layout owns `host/` and `spaces/`; a root that still holds
/// the old Space database or auxiliary directories belongs to an alpha build.
/// Migration is deliberately unsupported, so the Operator archives it first.
pub fn reject_legacy_home(root: &Path) -> Result<(), HostingError> {
    const LEGACY_ENTRIES: [&str; 9] = [
        "db/neha.sqlite3",
        "db/neha-1.sqlite3",
        "db.sqlite",
        "home.json",
        "attachments",
        "pages",
        "space.json",
        "identity.db",
        "db",
    ];
    let mut markers = LEGACY_ENTRIES
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    if !root.join("host").exists() && !root.join("spaces").exists() {
        if root.join("secrets/master.key").exists() {
            markers.push("secrets/master.key".to_owned());
        }
        let directories = [
            "secrets",
            "state",
            "blobs",
            "workspaces",
            "computers",
            "plugin-data",
            "plugins",
        ];
        let present = directories
            .into_iter()
            .filter(|name| root.join(name).exists())
            .collect::<Vec<_>>();
        if present.len() >= 2 {
            markers.push(present[0].to_owned());
        }
    }
    for name in markers {
        let path = root.join(&name);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                return Err(HostingError::Message(format!(
                    "the old flat Space layout at {} contains {name}; archive that directory and start with an empty NEHA_HOME (the unified layout uses host/ and spaces/<space_id>/)",
                    root.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(HostingError::Message(format!(
                    "cannot inspect the old Space layout at {}: {error}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Returns whether an HTTP origin names this loopback listener safely.
fn local_http_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host
            .strip_suffix(".localhost")
            .is_some_and(|name| !name.is_empty() && !name.contains('.'))
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Returns whether a Host authority names the SingleOrigin listener's origin.
fn single_origin_host(host: &str, origin: &reqwest::Url) -> bool {
    let Some((scheme, _)) = origin.as_str().split_once("://") else {
        return false;
    };
    let Some(origin_host) = origin.host_str() else {
        return false;
    };
    let authority = match origin.port() {
        Some(port) => format!("{origin_host}:{port}"),
        None => origin_host.to_owned(),
    };
    crate::server::canonical_authority(&authority, scheme)
        .zip(crate::server::canonical_authority(host, scheme))
        .is_some_and(|(expected, actual)| expected == actual)
}

/// Refuses the Local-only origin shapes from a Cluster SingleOrigin listener.
fn validate_cluster_single_origin_origin(
    deployment: crate::config::DeploymentMode,
    multi_space: bool,
    origin: &reqwest::Url,
) -> Result<(), HostingError> {
    if !deployment.is_cluster() || multi_space {
        return Ok(());
    }
    let host = origin.host_str().unwrap_or_default();
    let local = host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if origin.scheme() != "https" || host.is_empty() || local {
        return Err(HostingError::Message(
            "a Cluster SingleOrigin deployment needs a public domain and HTTPS, not a Local origin"
                .to_owned(),
        ));
    }
    Ok(())
}

/// How long one handoff code lives.
const HANDOFF_TTL: Duration = Duration::from_secs(120);
/// How long the first Operator's initialization token lives.
const OPERATOR_TOKEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one Account invitation lives.
const INVITATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long one Space invitation lives.
const SPACE_INVITATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub use store::DELETED_SPACE_RETENTION as SPACE_RETENTION;
/// How often a long-running deployment checks for expired deleted Spaces.
const SPACE_PURGE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Minimum interval between Cluster directory drift sweeps on the wakeup loop.
#[cfg(feature = "postgres")]
const DIRECTORY_DRIFT_CLUSTER_INTERVAL: Duration = Duration::from_secs(60);
/// Maximum active Spaces scanned per directory drift recovery round.
const DIRECTORY_DRIFT_SCAN_LIMIT: usize = 128;
/// Maximum drifted Spaces reconciled per directory drift recovery round.
const DIRECTORY_DRIFT_SYNC_LIMIT: usize = 16;

#[derive(Default)]
struct DirectoryDriftState {
    next_cursor: Option<Id>,
    #[cfg(feature = "postgres")]
    last_cluster_run: Option<std::time::Instant>,
}

/// How long one email verification or password-reset code lives.
const EMAIL_CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// The shared `email_codes` purpose for passwordless sign-in and open sign-up codes.
const EMAIL_OTP_PURPOSE: &str = "email_otp";
/// The self-test mode's answer to a password-reset request.
const EMAIL_UNCONFIGURED: &str = "email delivery is not configured";
/// The fixed refusal for email-only invitation registration on a Local deployment.
const EMAIL_INVITATIONS_UNAVAILABLE: &str =
    "email invitation registration is unavailable for this deployment";
/// The file the first Operator's token waits in.
const OPERATOR_TOKEN_FILE: &str = "operator-token";

/// The request planes one Hosting listener serves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Serves the root domain, Space subdomains, and internal routes.
    #[default]
    All,
    /// Serves only the stateless root-domain control plane.
    Host,
    /// Serves only Space subdomains and internal Owner routes.
    Space,
}

/// The deployment's hosting configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// The deployment's data root: `host/` and `spaces/` live here.
    pub root: PathBuf,
    /// The deployment-level base File store resolved by the caller.
    pub storage: Storage,
    /// The base domain, such as `neha.surac.cloud`.
    pub domain: String,
    /// The root domain's origin, such as `https://neha.surac.cloud`.
    pub origin: String,
    /// The built browser client directory.
    pub ui: Option<PathBuf>,
    /// Whether this process serves a multi-Space deployment.
    pub multi_space: bool,
    /// The worker Supervisor settings, when Hosted Computers run in workers.
    pub worker_config: Option<crate::workers::WorkerConfig>,
    /// The optional HTTP gateway that delivers Account email.
    pub mailer: Option<Mailer>,
}

/// The HTTP gateway that delivers Account email.
#[derive(Clone, Debug)]
pub struct Mailer {
    /// The gateway URL that accepts a JSON POST.
    pub url: String,
    /// The optional Bearer token for the gateway.
    pub token: Option<String>,
    /// The From address the gateway uses.
    pub from: String,
}

/// The public facts a Space invitation reveals before it is accepted.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceInvitationInfo {
    /// The Space's readable name.
    pub space_name: String,
    /// The Space's subdomain prefix.
    pub space_address: String,
    /// The inviting Owner's display name.
    pub inviter: String,
    /// The role the invitation grants.
    pub role: String,
}

/// The result of registering and joining through a Space invitation.
#[derive(Clone, Debug)]
pub enum SpaceInvitationRegistration {
    /// The Account joined the Space and received a handoff URL.
    Complete {
        /// The newly created Account.
        account: HostAccount,
        /// The one-time Space handoff URL.
        url: String,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
    /// The Account and root Session committed, but the requested Space display
    /// name was taken. The caller can sign in and retry acceptance with another
    /// name.
    NameTaken {
        /// The newly created, already signed-in Account.
        account: HostAccount,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
    /// The Account and Membership committed, but the Owner must open before
    /// the requested Space name can be applied. Retry acceptance with the same
    /// name after the Owner is reachable.
    Pending {
        /// The newly created, already signed-in Account.
        account: HostAccount,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
}

/// Resolved Deployment admission settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdmissionSettings {
    /// Whether new Accounts require an invitation (`invite_only`) or may self-register (`open`).
    pub registration_mode: crate::config::RegistrationMode,
    /// Space quota granted to self-registered Accounts (`0` in single-Space Deployments).
    pub default_space_quota: u32,
}

/// The outcome of completing a one-time Email code sign-in or open sign-up.
#[derive(Clone, Debug)]
pub enum EmailOtpOutcome {
    /// The Account signed in (or was created in `open` mode) with a fresh Host Session.
    Session {
        /// The signed-in Account.
        account: HostAccount,
        /// The raw Host Session token to store in the browser cookie.
        token: String,
        /// Whether this call created a brand-new Account.
        created: bool,
        /// Optional immediate Space URL (or handoff URL) to open.
        space_url: Option<String>,
    },
    /// The existing Account has a confirmed Authenticator; a TOTP code finishes sign-in.
    Authenticator {
        /// The one-time challenge identifier.
        challenge: String,
    },
}

/// The outcome of open self-registration with a password.
#[derive(Clone, Debug)]
pub struct OpenRegistration {
    /// The newly created Account.
    pub account: HostAccount,
    /// The raw Host Session token.
    pub token: String,
    /// Optional immediate Space URL (or handoff URL) to open.
    pub space_url: Option<String>,
}

/// A running multi-Space deployment.
pub struct RunningHosting {
    /// The address the listener bound.
    pub addr: SocketAddr,
    hosting: Arc<Hosting>,
    task: JoinHandle<()>,
    maintenance: JoinHandle<()>,
    /// The one-time setup URL, before the first Account exists.
    setup_url: Option<String>,
    #[cfg(feature = "postgres")]
    cluster_task: Option<JoinHandle<()>>,
}

/// The deployment's hosting state.
type MemberCleanupLock = Arc<tokio::sync::Mutex<()>>;
type MemberCleanupLocks =
    tokio::sync::Mutex<HashMap<(Id, Id), std::sync::Weak<tokio::sync::Mutex<()>>>>;
type RestoreLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;
type SpaceLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;

pub struct Hosting {
    config: Config,
    /// Credential directories outside the deployment root that a `stdio`
    /// sandbox must deny, resolved by the caller that knows them.
    private_roots: crate::config::PrivateRoots,
    policy: DeploymentPolicy,
    storage: Storage,
    role: Role,
    store: HostStore,
    host_schema_version: i64,
    space_backend: Arc<dyn SpaceBackend>,
    key: [u8; 32],
    spaces: tokio::sync::Mutex<HashMap<Id, Arc<SpaceRuntime>>>,
    opening: tokio::sync::Mutex<Opening>,
    shutdowns: tokio::sync::Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    member_cleanups: MemberCleanupLocks,
    member_cleanup_tasks: tokio::sync::Mutex<HashSet<Id>>,
    restores: RestoreLocks,
    auth_state: Arc<dyn AuthStateBackend>,
    passkeys: Option<crate::passkey::Passkeys>,
    authenticators: crate::authenticator::Challenges,
    control_retries: tokio::sync::Mutex<std::collections::VecDeque<control::PendingControl>>,
    proxy: ProxyConfig,
    password_work: Arc<tokio::sync::Semaphore>,
    account_changes: tokio::sync::Mutex<()>,
    directory_syncs: SpaceLocks,
    transfer_locks: SpaceLocks,
    pending_directory_syncs: std::sync::Mutex<BTreeSet<Id>>,
    directory_drift: std::sync::Mutex<DirectoryDriftState>,
    invitation_refreshes: std::sync::Mutex<HashSet<Id>>,
    default_space_lock: tokio::sync::Mutex<()>,
    mail_http: reqwest::Client,
    shared_transport: Arc<SharedTransport>,
    catalog: crate::model::catalog::CatalogStore,
    workers_disabled: bool,
    unfreeze_timeout: Duration,
    max_spaces: Option<u32>,
    env_registration_mode: crate::config::RegistrationMode,
    env_default_space_quota: u32,
    gateway_url: std::sync::OnceLock<String>,
    #[cfg(feature = "postgres")]
    cluster_node: Option<Arc<crate::postgres::cluster::ClusterNode>>,
    #[cfg(feature = "postgres")]
    cluster_pool: Option<sqlx::PgPool>,
    #[cfg(feature = "test-support")]
    cluster_test_pool: Option<(sqlx::PgPool, sqlx::PgPool)>,
    #[cfg(feature = "test-support")]
    default_reservation_pause: std::sync::Mutex<Option<OpenPause>>,
}

type OpeningCell = Arc<tokio::sync::OnceCell<Result<Arc<SpaceRuntime>, String>>>;
type Opening = HashMap<Id, OpeningCell>;

#[cfg(feature = "test-support")]
type OpenPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(feature = "test-support")]
static OPEN_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> = std::sync::Mutex::new(None);
#[cfg(feature = "test-support")]
static DIRECTORY_SYNC_FAILURES: std::sync::Mutex<Option<HashSet<Id>>> = std::sync::Mutex::new(None);
#[cfg(feature = "test-support")]
static OFFLINE_DIRECTORY_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> =
    std::sync::Mutex::new(None);
#[cfg(feature = "test-support")]
static COLD_PROVISION_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> =
    std::sync::Mutex::new(None);
#[cfg(feature = "test-support")]
type UnfreezePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(feature = "test-support")]
static UNFREEZE_PAUSES: std::sync::Mutex<Option<HashMap<Id, UnfreezePause>>> =
    std::sync::Mutex::new(None);
#[cfg(feature = "test-support")]
static UNFREEZE_DONE: std::sync::Mutex<Option<HashMap<Id, Arc<tokio::sync::Notify>>>> =
    std::sync::Mutex::new(None);

struct SpaceRuntime {
    server: Arc<SpaceServer>,
    router: Router,
    tasks: crate::space_tasks::SpaceTasks,
}

impl SpaceRuntime {
    fn router(&self) -> Router {
        self.router.clone()
    }
}

impl Drop for SpaceRuntime {
    fn drop(&mut self) {
        self.server.close();
        self.tasks.abort_all();
    }
}

#[cfg(feature = "test-support")]
#[allow(dead_code)]
fn pause_open_for_test(id: Id) -> OpenPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let mut pauses = OPEN_PAUSES.lock().expect("open pause lock");
    pauses
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
fn pause_cold_provision_for_test(id: Id) -> OpenPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let mut pauses = COLD_PROVISION_PAUSES
        .lock()
        .expect("cold provision pause lock");
    pauses
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
async fn pause_cold_provision(id: Id) {
    let pause = COLD_PROVISION_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses the next synchronous unfreeze cleanup for integration assertions.
#[cfg(feature = "test-support")]
pub fn pause_unfreeze_cleanup_for_test(id: Id) -> UnfreezePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let mut pauses = UNFREEZE_PAUSES.lock().expect("unfreeze pause lock");
    pauses
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
async fn pause_unfreeze_cleanup(id: Id) {
    let pause = UNFREEZE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(feature = "test-support")]
fn take_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .is_some_and(|mut failures| failures.get_or_insert_with(HashSet::new).remove(&id))
}

#[cfg(feature = "test-support")]
fn has_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .and_then(|failures| failures.as_ref().map(|failures| failures.contains(&id)))
        .unwrap_or(false)
}

#[cfg(feature = "test-support")]
fn has_offline_directory_pause(id: Id) -> bool {
    OFFLINE_DIRECTORY_PAUSES
        .lock()
        .ok()
        .and_then(|pauses| pauses.as_ref().map(|pauses| pauses.contains_key(&id)))
        .unwrap_or(false)
}

#[cfg(feature = "test-support")]
async fn pause_offline_directory(id: Id) {
    let pause = OFFLINE_DIRECTORY_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Returns a notification fired when one unfreeze handler leaves.
#[cfg(feature = "test-support")]
pub fn unfreeze_done_for_test(id: Id) -> Arc<tokio::sync::Notify> {
    let done = Arc::new(tokio::sync::Notify::new());
    let mut completions = UNFREEZE_DONE.lock().expect("unfreeze completion lock");
    completions
        .get_or_insert_with(HashMap::new)
        .insert(id, Arc::clone(&done));
    done
}

#[cfg(feature = "test-support")]
fn take_unfreeze_done(id: Id) -> Option<Arc<tokio::sync::Notify>> {
    UNFREEZE_DONE.lock().ok().and_then(|mut completions| {
        completions
            .as_mut()
            .and_then(|completions| completions.remove(&id))
    })
}

#[cfg(feature = "test-support")]
struct UnfreezeDoneGuard(Option<Arc<tokio::sync::Notify>>);

#[cfg(feature = "test-support")]
impl Drop for UnfreezeDoneGuard {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            done.notify_one();
        }
    }
}

#[cfg(feature = "test-support")]
async fn pause_open(id: Id) {
    let pause = OPEN_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

impl RunningHosting {
    /// Returns the one-time setup URL for an uninitialized SingleOrigin deployment.
    #[must_use]
    pub fn setup_url(&self) -> Option<&str> {
        self.setup_url.as_deref()
    }

    /// Returns the File store configuration shared by this deployment's Spaces.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.hosting.storage
    }

    /// Returns the base domain the deployment serves.
    #[must_use]
    pub fn domain(&self) -> &str {
        self.hosting.domain()
    }

    /// Returns one open Space runtime for integration assertions.
    #[cfg(feature = "test-support")]
    pub fn space_server_for_test(&self, space_id: Id) -> Option<Arc<SpaceServer>> {
        self.hosting.spaces.try_lock().ok().and_then(|spaces| {
            spaces
                .get(&space_id)
                .map(|runtime| Arc::clone(&runtime.server))
        })
    }

    /// Opens one Space through the Hosting claim path for failover tests.
    #[cfg(feature = "test-support")]
    pub async fn open_runtime_for_test(
        &self,
        address: &str,
    ) -> Result<Arc<SpaceServer>, StatusCode> {
        self.hosting
            .open_runtime(address)
            .await
            .map(|runtime| runtime.server.clone())
    }

    /// Sets the Gateway used by wake and retry paths in integration tests.
    #[cfg(feature = "test-support")]
    pub fn set_gateway_url_for_test(&self, url: String) {
        let _ = self.hosting.gateway_url.set(url);
    }

    /// Stops one local runtime so a failover test can reacquire its lease.
    #[cfg(feature = "test-support")]
    pub async fn stop_runtime_for_test(&self, space_id: Id) {
        self.hosting.stop_space_runtime(space_id).await;
    }

    /// Runs one expired-Space purge round for integration assertions.
    #[cfg(feature = "test-support")]
    pub async fn purge_expired_spaces_for_test(&self) -> Result<Vec<(Id, String)>, HostingError> {
        self.hosting.purge_expired_spaces().await
    }

    /// Runs one maintenance round for durable-cleanup integration assertions.
    /// Returns `true` when this Pod acquired the maintenance lock and ran the round.
    #[cfg(feature = "test-support")]
    pub async fn maintenance_round_for_test(&self) -> Result<bool, HostingError> {
        self.hosting.maintenance_round().await
    }

    /// Stops the listener and every Space this deployment opened.
    pub async fn shutdown(self) {
        #[cfg(feature = "postgres")]
        if let Some(node) = &self.hosting.cluster_node
            && let Err(error) = node.drain().await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_failed",
                error = %error,
                "the Pod could not persist its draining marker"
            );
        }
        self.task.abort();
        self.maintenance.abort();
        #[cfg(feature = "postgres")]
        if let Some(task) = self.cluster_task {
            task.abort();
            let _ = task.await;
        }
        let policy = if self.hosting.proxy.deployment().is_cluster() {
            runtime::DrainPolicy::from_env()
        } else {
            runtime::DrainPolicy::immediate()
        };
        let mut spaces = self
            .hosting
            .spaces
            .lock()
            .await
            .keys()
            .copied()
            .collect::<Vec<_>>();
        spaces.extend(self.hosting.opening.lock().await.keys().copied());
        spaces.sort_unstable();
        for id in spaces {
            self.hosting.drain_space(id).await;
            policy.wait().await;
        }
    }
}

impl std::fmt::Debug for RunningHosting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunningHosting")
            .field("addr", &self.addr)
            .finish()
    }
}

impl Hosting {
    /// Builds hosting state without a listener for backend-boundary tests.
    #[cfg(test)]
    pub(crate) fn for_test(config: Config, store: HostStore) -> Arc<Self> {
        let policy = DeploymentPolicy::resolve(
            crate::config::DeploymentMode::Local,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            crate::config::containerized_space(),
            None,
        )
        .expect("a test deployment policy");
        let proxy = ProxyConfig::from_env(crate::config::DeploymentMode::Local)
            .expect("the local proxy policy");
        let mail_http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a mail client");
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).expect("the shared HTTP pools"));
        let auth_state = auth_state::local();
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state));
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let env_default_space_quota = if matches!(policy.ux_mode, crate::config::UxMode::Multi) {
            1
        } else {
            0
        };
        let key = [7; 32];
        store.set_subject_key(key);
        Arc::new(Self {
            policy,
            storage: config.storage.clone(),
            config,
            private_roots: crate::config::PrivateRoots::default(),
            role: Role::All,
            host_schema_version: store.schema_version(),
            store,
            space_backend: Arc::new(SqliteSpaceBackend::new(PathBuf::new())),
            key,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            auth_state,
            passkeys,
            authenticators,
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            proxy,
            password_work: Arc::new(tokio::sync::Semaphore::new(4)),
            account_changes: tokio::sync::Mutex::new(()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            mail_http,
            shared_transport,
            catalog: crate::model::catalog::CatalogStore::with_cache(
                &crate::config::CatalogConfig::default(),
                crate::model::catalog::CatalogCache::Memory,
                security,
            ),
            workers_disabled: false,
            unfreeze_timeout: Duration::from_secs(10),
            max_spaces: None,
            env_registration_mode: crate::config::RegistrationMode::InviteOnly,
            env_default_space_quota,
            gateway_url: std::sync::OnceLock::new(),
            #[cfg(feature = "postgres")]
            cluster_node: None,
            #[cfg(feature = "postgres")]
            cluster_pool: None,
            #[cfg(feature = "test-support")]
            cluster_test_pool: None,
            #[cfg(feature = "test-support")]
            default_reservation_pause: std::sync::Mutex::new(None),
        })
    }

    /// Opens the hosting state and serves it on `listener`.
    pub async fn start(
        config: Config,
        listener: TcpListener,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role(config, listener, Role::All).await
    }

    /// Opens hosting state for one request plane.
    pub async fn start_with_role(
        config: Config,
        listener: TcpListener,
        role: Role,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_and_private_roots(
            config,
            listener,
            role,
            crate::config::PrivateRoots::default(),
        )
        .await
    }

    /// Opens hosting state for one request plane and adds the credential
    /// directories a local `stdio` sandbox must deny.
    ///
    /// The deployment root is always denied. A caller that knows where this
    /// machine's Computer and CLI credentials live adds those roots here, so a
    /// host-native `stdio` server in a Standalone Space cannot read them.
    pub async fn start_with_role_and_private_roots(
        config: Config,
        listener: TcpListener,
        role: Role,
        private_roots: crate::config::PrivateRoots,
    ) -> Result<RunningHosting, HostingError> {
        let deployment = crate::config::DeploymentMode::from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Self::start_with_role_for_deployment(
            config,
            listener,
            role,
            deployment,
            private_roots,
            None,
        )
        .await
    }

    /// Starts a real Hosting listener with an explicit policy for tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test(
        config: Config,
        listener: TcpListener,
        deployment: crate::config::DeploymentMode,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_for_deployment(
            config,
            listener,
            Role::All,
            deployment,
            crate::config::PrivateRoots::default(),
            None,
        )
        .await
    }

    /// Starts a real Hosting listener for tests that need to reach a loopback
    /// endpoint despite the multi-Space egress policy.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_private_endpoints(
        config: Config,
        listener: TcpListener,
        deployment: crate::config::DeploymentMode,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_for_deployment(
            config,
            listener,
            Role::All,
            deployment,
            crate::config::PrivateRoots::default(),
            Some(true),
        )
        .await
    }

    async fn start_with_role_for_deployment(
        mut config: Config,
        listener: TcpListener,
        role: Role,
        deployment: crate::config::DeploymentMode,
        private_roots: crate::config::PrivateRoots,
        private_endpoints: Option<bool>,
    ) -> Result<RunningHosting, HostingError> {
        reject_legacy_home(&config.root)?;
        let origin = reqwest::Url::parse(config.origin.trim_end_matches('/'))
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err(HostingError::Message(
                "the deployment origin is one http or https origin with no path".to_owned(),
            ));
        }
        if config.domain.is_empty()
            || config.domain.contains('/')
            || config.domain.contains(':')
            || config.domain.contains(' ')
        {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        config.domain = config.domain.trim_end_matches('.').to_ascii_lowercase();
        if config.domain.is_empty() {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        if let Some(mailer) = &mut config.mailer {
            let url = reqwest::Url::parse(mailer.url.trim()).map_err(|error| {
                HostingError::Message(format!("the email gateway URL: {error}"))
            })?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err(HostingError::Message(
                    "the email gateway URL must be an http or https URL".to_owned(),
                ));
            }
            mailer.url = url.to_string();
            mailer.from = mailer.from.trim().to_owned();
            if mailer.from.is_empty()
                || mailer
                    .from
                    .chars()
                    .any(|character| matches!(character, '\r' | '\n'))
            {
                return Err(HostingError::Message(
                    "the email From address is not valid".to_owned(),
                ));
            }
            if let Some(token) = &mut mailer.token {
                *token = token.trim().to_owned();
            }
        }
        config.origin = origin.origin().ascii_serialization();
        let addr = listener.local_addr()?;
        let origin_host = origin.host_str().unwrap_or_default();
        if !origin_host.eq_ignore_ascii_case(&config.domain) {
            return Err(HostingError::Message(
                "the deployment origin's host must be the deployment domain".to_owned(),
            ));
        }
        if origin.scheme() == "http" && (!addr.ip().is_loopback() || !local_http_host(origin_host))
        {
            return Err(HostingError::Message(
                "an http deployment origin is only for a loopback development listener".to_owned(),
            ));
        }
        let max_spaces = match std::env::var("NEHA_MAX_SPACES") {
            Ok(value) if !value.trim().is_empty() => {
                let parsed = value.trim().parse::<u32>().map_err(|_| {
                    HostingError::Message(
                        "NEHA_MAX_SPACES must be a whole number of Spaces".to_owned(),
                    )
                })?;
                (parsed > 0).then_some(parsed)
            }
            _ => None,
        };
        let private_endpoints_override = match private_endpoints {
            Some(allowed) => Some(allowed),
            None => crate::config::private_endpoints_override_from_env()
                .map_err(|error| HostingError::Message(error.to_string()))?,
        };
        let env_registration_mode = crate::config::RegistrationMode::from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let env_default_space_quota = crate::config::default_space_quota_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?
            .unwrap_or(if config.multi_space { 1 } else { 0 });
        let policy = DeploymentPolicy::resolve(
            deployment,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            crate::config::containerized_space(),
            max_spaces,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?
        .with_private_endpoints(private_endpoints_override);
        validate_cluster_single_origin_origin(deployment, config.multi_space, &origin)?;
        let max_spaces = if config.multi_space {
            max_spaces
        } else {
            Some(1)
        };
        let storage = config.storage.clone();
        crate::config::validate_startup_config_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        let proxy = ProxyConfig::from_env(deployment).map_err(HostingError::Message)?;
        if role != Role::Host {
            Self::check_deployment_storage(&storage).await?;
        }
        #[cfg(feature = "postgres")]
        let database = crate::postgres::startup_database_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .await
        .map_err(|error| HostingError::Message(error.to_string()))?;
        #[cfg(not(feature = "postgres"))]
        if deployment.is_cluster()
            || std::env::var("NEHA_DATABASE_URL").is_ok_and(|value| value.starts_with("postgres"))
        {
            return Err(HostingError::Message(
                "this build has no PostgreSQL backend; rebuild with the postgres feature"
                    .to_owned(),
            ));
        }
        let key = key::HostKeyStore::from_env(&config.root, deployment)?.load_or_create()?;
        #[cfg(feature = "postgres")]
        let mut cluster_node = None;
        #[cfg(feature = "postgres")]
        let mut cluster_pool = None;
        #[cfg(feature = "postgres")]
        let (store, space_backend): (HostStore, Arc<dyn SpaceBackend>) = match database {
            crate::postgres::Database::Postgres(pools) => {
                if role != Role::Host {
                    cluster_node = Some(
                        crate::postgres::cluster::ClusterNode::start(
                            (*pools.control).clone(),
                            addr.to_string(),
                        )
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?,
                    );
                }
                cluster_pool = Some((*pools.business).clone());
                let store = HostStore::open_postgres_with_control(
                    (*pools.business).clone(),
                    (*pools.control).clone(),
                )
                .await?;
                let space_backend: Arc<dyn SpaceBackend> =
                    Arc::new(crate::space_backend::postgres::PgSpaceBackend::new(
                        (*pools.business).clone(),
                        (*pools.control).clone(),
                    ));
                (store, space_backend)
            }
            crate::postgres::Database::Sqlite => {
                let store = HostStore::open(&config.root).await?;
                let space_backend: Arc<dyn SpaceBackend> =
                    Arc::new(SqliteSpaceBackend::new(config.root.join("spaces")));
                (store, space_backend)
            }
        };
        #[cfg(not(feature = "postgres"))]
        let (store, space_backend): (HostStore, Arc<dyn SpaceBackend>) = {
            let store = HostStore::open(&config.root).await?;
            let space_backend: Arc<dyn SpaceBackend> =
                Arc::new(SqliteSpaceBackend::new(config.root.join("spaces")));
            (store, space_backend)
        };
        store.set_subject_key(key);
        #[cfg(feature = "postgres")]
        let auth_state = match &cluster_pool {
            Some(pool) if deployment.is_cluster() => auth_state::postgres(pool.clone()),
            _ => auth_state::local(),
        };
        #[cfg(not(feature = "postgres"))]
        let auth_state = auth_state::local();
        let mail_http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).map_err(|error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            })?);
        let workers_disabled = crate::workers::workers_disabled_from_env();
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state));
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let hosting = Arc::new(Self {
            policy,
            storage,
            config,
            private_roots,
            role,
            host_schema_version: store.schema_version(),
            store,
            space_backend,
            key,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            auth_state,
            passkeys,
            authenticators,
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            proxy,
            password_work: Arc::new(tokio::sync::Semaphore::new(4)),
            account_changes: tokio::sync::Mutex::new(()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            mail_http,
            shared_transport,
            catalog: crate::model::catalog::CatalogStore::with_cache(
                &crate::config::CatalogConfig::default(),
                crate::model::catalog::CatalogCache::Memory,
                security,
            ),
            workers_disabled,
            unfreeze_timeout: Duration::from_secs(10),
            max_spaces,
            env_registration_mode,
            env_default_space_quota,
            gateway_url: std::sync::OnceLock::new(),
            #[cfg(feature = "postgres")]
            cluster_node,
            #[cfg(feature = "postgres")]
            cluster_pool,
            #[cfg(feature = "test-support")]
            cluster_test_pool: None,
            #[cfg(feature = "test-support")]
            default_reservation_pause: std::sync::Mutex::new(None),
        });
        hosting.serve(listener, addr).await
    }

    /// Refuses a permanent File store failure but tolerates a temporary outage.
    async fn check_deployment_storage(storage: &Storage) -> Result<(), HostingError> {
        if matches!(storage, Storage::Local) {
            return Ok(());
        }
        match Blobs::check_storage(storage).await {
            Ok(()) => Ok(()),
            Err(error) if error.is_unavailable() => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.storage.unavailable",
                    storage_kind = crate::diagnostics::storage_kind(storage),
                    error_kind = error.kind(),
                    "the File store is temporarily unavailable; the deployment will start"
                );
                Ok(())
            }
            Err(source) => Err(ServerError::FileStore {
                storage: Box::new(storage.clone()),
                kind: source.kind(),
            }
            .into()),
        }
    }

    /// Starts the listener and maintenance tasks for prepared hosting state.
    async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        addr: SocketAddr,
    ) -> Result<RunningHosting, HostingError> {
        self.validate_single_origin_layout(false).await?;
        let setup_url = if self.role != Role::Space {
            self.prepare_operator_token().await?
        } else {
            None
        };
        self.recover_single_origin_space().await?;
        if self.role != Role::Host {
            self.reconcile_spaces().await?;
        }
        let initialized = self.store.has_accounts().await?;
        self.validate_single_origin_layout(initialized).await?;
        if let Err(error) = self.maintenance_round().await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.maintenance_failed",
                error = %error,
                "Hosting maintenance will be retried"
            );
        }
        let router = self.deployment_router();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        let maintenance_hosting = Arc::downgrade(&self);
        let maintenance = tokio::spawn(async move {
            loop {
                tokio::time::sleep(SPACE_PURGE_INTERVAL).await;
                let Some(hosting) = maintenance_hosting.upgrade() else {
                    break;
                };
                if let Err(error) = hosting.maintenance_round().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.maintenance_failed",
                        error = %error,
                        "Hosting maintenance will be retried"
                    );
                }
            }
        });
        #[cfg(feature = "postgres")]
        let cluster_task = {
            let cluster_hosting = Arc::downgrade(&self);
            Some(tokio::spawn(async move {
                let mut ticks = 0_u8;
                loop {
                    let Some(hosting) = cluster_hosting.upgrade() else {
                        break;
                    };
                    if let Err(error) = hosting.cluster_round(ticks.is_multiple_of(5)).await {
                        tracing::warn!(
                            target: "neha::cluster",
                            event = "cluster.maintenance_failed",
                            error = %error,
                            "Cluster maintenance will be retried"
                        );
                    }
                    drop(hosting);
                    ticks = ticks.wrapping_add(1);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }))
        };

        Ok(RunningHosting {
            addr,
            hosting: Arc::clone(&self),
            task,
            maintenance,
            setup_url,
            #[cfg(feature = "postgres")]
            cluster_task,
        })
    }

    /// Starts a real PostgreSQL Cluster Hosting listener for integration tests.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_postgres_for_test(
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        gateway_secret: &str,
        trusted_proxies: &str,
    ) -> Result<RunningHosting, HostingError> {
        let policy = DeploymentPolicy::resolve(
            crate::config::DeploymentMode::Cluster,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            crate::config::containerized_space(),
            None,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        let origin = reqwest::Url::parse(&config.origin)
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        validate_cluster_single_origin_origin(
            crate::config::DeploymentMode::Cluster,
            config.multi_space,
            &origin,
        )?;
        let addr = listener.local_addr()?;
        if role != Role::Host {
            Self::check_deployment_storage(&config.storage).await?;
        }
        let proxy = ProxyConfig::cluster_for_test(gateway_secret, trusted_proxies)
            .map_err(HostingError::Message)?;
        let node = if role == Role::Host {
            None
        } else {
            Some(
                crate::postgres::cluster::ClusterNode::start(control.clone(), addr.to_string())
                    .await?,
            )
        };
        let store = HostStore::open_postgres_with_control(pool.clone(), control.clone()).await?;
        store.set_subject_key(host_key);
        let space_backend: Arc<dyn SpaceBackend> = Arc::new(
            crate::space_backend::postgres::PgSpaceBackend::new(pool.clone(), control.clone()),
        );
        let mail_http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).map_err(|error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            })?);
        let workers_disabled = crate::workers::workers_disabled_from_env();
        let auth_state = auth_state::postgres(pool.clone());
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state));
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let env_default_space_quota = if matches!(policy.ux_mode, crate::config::UxMode::Multi) {
            1
        } else {
            0
        };
        let hosting = Arc::new(Self {
            policy,
            storage: config.storage.clone(),
            config,
            private_roots: crate::config::PrivateRoots::default(),
            role,
            host_schema_version: store.schema_version(),
            store,
            space_backend,
            key: host_key,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            auth_state,
            passkeys,
            authenticators,
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            proxy,
            password_work: Arc::new(tokio::sync::Semaphore::new(4)),
            account_changes: tokio::sync::Mutex::new(()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            mail_http,
            shared_transport,
            catalog: crate::model::catalog::CatalogStore::with_cache(
                &crate::config::CatalogConfig::default(),
                crate::model::catalog::CatalogCache::Memory,
                security,
            ),
            workers_disabled,
            unfreeze_timeout: Duration::from_secs(2),
            max_spaces: None,
            env_registration_mode: crate::config::RegistrationMode::InviteOnly,
            env_default_space_quota,
            gateway_url: std::sync::OnceLock::new(),
            cluster_node: node,
            cluster_pool: Some(pool.clone()),
            #[cfg(feature = "test-support")]
            cluster_test_pool: Some((pool, control)),
            #[cfg(feature = "test-support")]
            default_reservation_pause: std::sync::Mutex::new(None),
        });
        hosting.serve(listener, addr).await
    }

    /// Returns the Account that must be the only Operator after reconciling a
    /// single-Space Owner. Multi-Space Deployments keep Operator authority
    /// independent of any one Space Owner.
    fn directory_operator_owner(&self, owner: Id) -> Option<Id> {
        matches!(
            self.policy.address_mode,
            crate::config::AddressMode::SingleOrigin { .. }
        )
        .then_some(owner)
    }

    /// Returns the per-Space in-process directory sync lock, pruning released
    /// entries so arbitrary Space identifiers cannot grow the table.
    pub(super) async fn directory_sync_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.directory_syncs.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    /// Returns the per-Space in-process ownership-transfer / departure lock.
    pub(super) async fn transfer_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.transfer_locks.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    pub(super) fn mark_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.insert(space_id);
        }
    }

    pub(super) fn clear_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.remove(&space_id);
        }
    }

    /// Lazily populates `space_members.subject` for any pre-upgrade rows in
    /// one Space whose `subject` is still `NULL`.
    async fn ensure_space_member_subjects(&self, space_id: Id) -> Result<usize, HostError> {
        let missing = self
            .store
            .unbackfilled_space_member_accounts(space_id)
            .await?;
        if missing.is_empty() {
            return Ok(0);
        }
        let pairs: Vec<(Id, String)> = missing
            .into_iter()
            .map(|account_id| (account_id, self.subject(space_id, account_id)))
            .collect();
        self.store.set_space_member_subjects(space_id, &pairs).await
    }

    /// Resolves an active Member's Host Account id by indexed `(space_id, subject)`,
    /// backfilling pre-upgrade `NULL` subjects for that Space on a miss.
    async fn resolve_active_member_account(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<Id>, HostError> {
        if let Some(account_id) = self
            .store
            .account_by_space_subject(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        // Always retry the indexed lookup after backfill even if this call
        // updated 0 rows: a concurrent task or Pod may have populated `subject`
        // between our first miss and our `UPDATE ... WHERE subject IS NULL`.
        let _ = self.ensure_space_member_subjects(space_id).await?;
        if let Some(account_id) = self
            .store
            .account_by_space_subject(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        if let Some(space) = self.store.space(space_id).await?
            && self.subject(space_id, space.owner_account_id) == subject
        {
            return Ok(Some(space.owner_account_id));
        }
        Ok(None)
    }

    pub(super) fn cluster_fenced_or_draining(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.cluster_node
                .as_ref()
                .is_some_and(|node| node.is_fenced() || node.is_draining())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    #[cfg(feature = "postgres")]
    pub(super) fn cluster_drift_reconcile_due(&self) -> bool {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run
            .is_none_or(|last| last.elapsed() >= DIRECTORY_DRIFT_CLUSTER_INTERVAL)
    }

    #[cfg(feature = "postgres")]
    pub(super) fn mark_cluster_drift_reconcile_ran(&self) {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run = Some(std::time::Instant::now());
    }

    /// Retries Space directory syncs that previously failed after a Record
    /// commit (`UserSetRole` / `UserTransfer`), so failed syncs converge
    /// automatically in the background without requiring client retry.
    pub(super) async fn retry_pending_directory_syncs(&self) {
        let pending = match self.pending_directory_syncs.lock() {
            Ok(mut set) => std::mem::take(&mut *set),
            Err(_) => return,
        };
        for space_id in pending {
            match self.sync_space_id(space_id).await {
                Ok(()) | Err(HostingError::NotFound(_)) => {}
                Err(error) => {
                    self.mark_directory_sync_pending(space_id);
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_sync_retry_failed",
                        space = %space_id,
                        error = %error,
                        "a pending Space directory sync will be retried"
                    );
                }
            }
        }
    }

    /// Detects active Spaces whose persisted `directory_synced_seq` lags their
    /// Space Record roster watermark (for example after a Pod crashed between
    /// Record commit and Host sync) and reconciles a bounded slice per round so
    /// large Clusters converge smoothly without stalling the watchdog loop.
    pub(super) async fn reconcile_drifted_space_directories(&self) {
        if self.cluster_fenced_or_draining() {
            return;
        }
        let spaces = match self.store.spaces_by_status("active").await {
            Ok(spaces) => spaces,
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_scan_failed",
                    error = %error,
                    "could not list active Spaces for directory drift recovery"
                );
                return;
            }
        };
        let mut active: Vec<HostSpace> = spaces
            .into_iter()
            .filter(|space| space.deleted_at.is_none())
            .collect();
        if active.is_empty() {
            self.directory_drift
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .next_cursor = None;
            return;
        }
        active.sort_by_key(|space| space.id);
        let cursor = self
            .directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .next_cursor;
        let start_idx = match cursor {
            Some(after) => {
                let idx = active.partition_point(|space| space.id <= after);
                if idx >= active.len() { 0 } else { idx }
            }
            None => 0,
        };
        let scan_len = active.len().min(DIRECTORY_DRIFT_SCAN_LIMIT);
        let window: Vec<HostSpace> = (0..scan_len)
            .map(|offset| active[(start_idx + offset) % active.len()].clone())
            .collect();

        let open_seqs: HashMap<Id, Seq> = self
            .spaces
            .try_lock()
            .ok()
            .map(|spaces| {
                spaces
                    .iter()
                    .filter(|(_, runtime)| runtime.server.ownership.assert_live().is_ok())
                    .map(|(id, runtime)| (*id, runtime.server.roster_seq()))
                    .collect()
            })
            .unwrap_or_default();

        let mut cold_ids = Vec::new();
        for space in &window {
            #[cfg(feature = "test-support")]
            if has_offline_directory_pause(space.id) {
                continue;
            }
            if !open_seqs.contains_key(&space.id) {
                cold_ids.push(space.id);
            }
        }
        let cold_watermarks = if cold_ids.is_empty() {
            HashMap::new()
        } else {
            match self.space_backend.roster_watermarks(&cold_ids).await {
                Ok(watermarks) => watermarks,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_drift_watermark_failed",
                        error = %error,
                        "could not read Space roster watermarks for drift recovery"
                    );
                    HashMap::new()
                }
            }
        };

        let mut drifted = Vec::new();
        for space in &window {
            #[cfg(feature = "test-support")]
            if has_offline_directory_pause(space.id) {
                continue;
            }
            if let Some(&roster_seq) = open_seqs.get(&space.id) {
                if roster_seq > Seq::ZERO
                    && space
                        .directory_synced_seq
                        .is_none_or(|synced| synced < roster_seq)
                {
                    drifted.push(space.clone());
                }
            } else if let Some(&watermark) = cold_watermarks.get(&space.id)
                && watermark > Seq::ZERO
                && space.directory_synced_seq != Some(watermark)
            {
                drifted.push(space.clone());
            }
        }

        let mut stopped_before: Option<Id> = None;
        for (synced_count, space) in drifted.into_iter().enumerate() {
            if self.cluster_fenced_or_draining() || synced_count >= DIRECTORY_DRIFT_SYNC_LIMIT {
                stopped_before = Some(space.id);
                break;
            }
            if let Err(error) = self.sync_space(&space).await
                && !matches!(error, HostingError::NotFound(_))
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_reconcile_failed",
                    space = %space.id,
                    error = %error,
                    "a drifted Space directory will be retried"
                );
            }
        }

        let next_cursor = if let Some(resume_id) = stopped_before {
            let pos = active.partition_point(|space| space.id < resume_id);
            pos.checked_sub(1).map(|idx| active[idx].id)
        } else if active.len() > DIRECTORY_DRIFT_SCAN_LIMIT {
            window.last().map(|space| space.id)
        } else {
            None
        };
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .next_cursor = next_cursor;
    }

    /// Matches Space-local roles against delegated host Account subjects using
    /// the indexed `space_members.subject` column (after lazily backfilling any
    /// `NULL` subjects for this Space). Never scans deployment-wide Accounts.
    async fn resolve_space_directory(
        &self,
        space: Id,
        space_owner: Option<Id>,
        roles: &[(Id, neha::role::Role)],
        delegated: &HashMap<String, Id>,
    ) -> Result<(Option<Id>, Vec<(Id, &'static str)>), HostingError> {
        let role_by_local: HashMap<Id, neha::role::Role> = roles.iter().copied().collect();
        let expected_subjects: Vec<&str> = delegated
            .iter()
            .filter(|(_, local_id)| role_by_local.contains_key(local_id))
            .map(|(subject, _)| subject.as_str())
            .collect();
        if expected_subjects.is_empty() {
            return Ok((None, Vec::new()));
        }

        self.ensure_space_member_subjects(space).await?;
        let by_subject = self
            .store
            .accounts_by_space_subjects(space, &expected_subjects)
            .await?;

        let mut matched_locals = HashSet::with_capacity(expected_subjects.len());
        let mut directory = Vec::with_capacity(expected_subjects.len());
        let mut owner = None;

        for (subject, account_id) in by_subject {
            let Some(local_id) = delegated.get(&subject) else {
                continue;
            };
            let Some(role) = role_by_local.get(local_id) else {
                continue;
            };
            if !matched_locals.insert(*local_id) {
                continue;
            }
            if role.owns() {
                owner = Some(account_id);
            }
            directory.push((account_id, role.as_str()));
        }

        if let Some(space_owner) = space_owner {
            let owner_subject = self.subject(space, space_owner);
            if let Some(local_id) = delegated.get(&owner_subject)
                && let Some(role) = role_by_local.get(local_id)
                && matched_locals.insert(*local_id)
            {
                if role.owns() {
                    owner = Some(space_owner);
                }
                directory.push((space_owner, role.as_str()));
            }
        }

        Ok((owner, directory))
    }

    /// Repairs mismatched local `accounts.role` rows against the authoritative
    /// Space Record without performing any writes when already in sync.
    pub(super) async fn repair_local_identity_roles(
        &self,
        server: &Arc<crate::server::SpaceServer>,
    ) -> Result<(), HostingError> {
        let roles = {
            let state = server
                .state
                .read()
                .map_err(|_| HostingError::Message("the Space state is unavailable".to_owned()))?;
            state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect::<Vec<_>>()
        };
        Self::repair_local_identity_roles_for(server, &roles).await
    }

    async fn repair_local_identity_roles_for(
        server: &Arc<crate::server::SpaceServer>,
        roles: &[(Id, neha::role::Role)],
    ) -> Result<(), HostingError> {
        let stored_roles = server
            .identity
            .account_roles()
            .await
            .map_err(HostingError::Identity)?;
        for (account, role) in roles {
            if stored_roles.get(account) != Some(role) {
                server
                    .identity
                    .set_role(*account, *role)
                    .await
                    .map_err(HostingError::Identity)?;
            }
        }
        Ok(())
    }

    /// Writes one Space's current Owner and roles from its Record into the
    /// host database. The delegated subject is the only local-to-host key.
    async fn sync_directory(
        &self,
        space: &HostSpace,
        server: &Arc<crate::server::SpaceServer>,
    ) -> Result<(), HostingError> {
        let _ = self.sync_directory_inner(space, server, None).await?;
        Ok(())
    }

    async fn sync_directory_inner(
        &self,
        space: &HostSpace,
        server: &Arc<crate::server::SpaceServer>,
        transfer_lock: Option<store::HostSpaceTransferLock>,
    ) -> Result<bool, HostingError> {
        #[cfg(feature = "test-support")]
        if take_directory_sync_failure(space.id) {
            return Err(HostingError::Unavailable(
                "the Space directory sync failed; retry the command".to_owned(),
            ));
        }
        server.ownership.assert_live().map_err(|_| {
            HostingError::Unavailable("this process no longer owns this Space".to_owned())
        })?;
        let current_roster_seq = server.roster_seq();
        if transfer_lock.is_none()
            && current_roster_seq > Seq::ZERO
            && space
                .directory_synced_seq
                .is_some_and(|synced| synced >= current_roster_seq)
        {
            self.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        // A slow older snapshot must not overwrite a newer role or Owner.
        let serial = self.directory_sync_lock(space.id).await;
        let _serial = serial.lock().await;
        server.ownership.assert_live().map_err(|_| {
            HostingError::Unavailable("this process no longer owns this Space".to_owned())
        })?;
        let has_transfer_lock = transfer_lock.is_some();
        let directory_lock = match transfer_lock {
            Some(lock) => {
                self.store
                    .upgrade_transfer_to_directory_lock(lock, space.id)
                    .await?
            }
            None => self.store.lock_space_directory(space.id).await?,
        };
        let fresh_space = self
            .store
            .space(space.id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let (roles, roster_seq) = {
            let state = server
                .state
                .read()
                .map_err(|_| HostingError::Message("the Space state is unavailable".to_owned()))?;
            let roles = state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect::<Vec<_>>();
            (roles, state.roster_seq.unwrap_or(Seq::ZERO))
        };
        if !has_transfer_lock
            && roster_seq > Seq::ZERO
            && fresh_space
                .directory_synced_seq
                .is_some_and(|synced| synced >= roster_seq)
        {
            self.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        // The Record is authoritative. A role append could have committed
        // while the identity write failed; repair only mismatched local roles
        // before the host directory is built from them.
        Self::repair_local_identity_roles_for(server, &roles).await?;
        let delegated = server
            .identity
            .delegated_accounts(crate::server::DELEGATED_ISSUER)
            .await?;
        let (owner, directory) = self
            .resolve_space_directory(
                space.id,
                Some(fresh_space.owner_account_id),
                &roles,
                &delegated,
            )
            .await?;
        let Some(owner) = owner else {
            return Err(HostingError::Message(
                "the Space Record has no Owner".to_owned(),
            ));
        };
        self.store
            .apply_space_directory_locked(
                directory_lock,
                space.id,
                owner,
                &directory,
                self.directory_operator_owner(owner),
                (roster_seq > Seq::ZERO).then_some(roster_seq),
            )
            .await?;
        self.clear_directory_sync_pending(space.id);
        Ok(true)
    }

    /// Reads and resolves one cold Space's offline directory while the caller
    /// already holds its per-Space ordering lock.
    pub(super) async fn read_and_resolve_offline_directory(
        &self,
        space: &HostSpace,
    ) -> Result<Option<(Id, Vec<(Id, &'static str)>, Option<Seq>)>, HostingError> {
        let offline = match self.space_backend.read_directory(space.id).await {
            Ok(offline) => offline,
            // Only a Space still being created has no Record yet. An active or
            // frozen Space that lost its home must not fall back to a stale
            // host Owner.
            Err(SpaceBackendError::DirectoryUnavailable) if space.status == "creating" => {
                return Ok(None);
            }
            Err(SpaceBackendError::DirectoryUnavailable) => {
                return Err(HostingError::DirectoryUnavailable);
            }
            Err(error) => return Err(error.into()),
        };
        let roles = offline.roles;
        let (owner, mut directory) = self
            .resolve_space_directory(
                space.id,
                Some(space.owner_account_id),
                &roles,
                &offline.accounts,
            )
            .await?;
        let Some(owner) = owner.or_else(|| {
            // A Space created and owned by the deployment root may not have a
            // delegated local Account yet. Only when no Member mapped at all
            // may its host row stand in; a partially mapped Record must not
            // fall back to a stale Owner.
            (directory.is_empty() && roles.iter().any(|(_, role)| role.owns()))
                .then_some(space.owner_account_id)
        }) else {
            return Err(HostingError::Message(
                "the Space Record has no Owner".to_owned(),
            ));
        };
        if !directory.iter().any(|(account, _)| *account == owner) {
            directory.push((owner, "owner"));
        }
        Ok(Some((owner, directory, offline.roster_seq)))
    }

    /// Rebuilds one Space's directory from its durable Record without opening
    /// the Space. This covers a cold or disabled Space after a role change or
    /// transfer, where no runtime is available to reconcile from.
    async fn sync_directory_offline_inner(
        &self,
        space: &HostSpace,
        transfer_lock: Option<store::HostSpaceTransferLock>,
    ) -> Result<bool, HostingError> {
        #[cfg(feature = "test-support")]
        if take_directory_sync_failure(space.id) {
            return Err(HostingError::Unavailable(
                "the Space directory sync failed; retry the command".to_owned(),
            ));
        }
        let pause_pending = {
            #[cfg(feature = "test-support")]
            {
                has_offline_directory_pause(space.id)
            }
            #[cfg(not(feature = "test-support"))]
            {
                false
            }
        };
        let has_transfer_lock = transfer_lock.is_some();
        if !pause_pending
            && !has_transfer_lock
            && let Some(synced_seq) = space.directory_synced_seq
        {
            match self.space_backend.roster_watermark(space.id).await {
                Ok(Some(watermark)) if watermark > Seq::ZERO && watermark == synced_seq => {
                    self.clear_directory_sync_pending(space.id);
                    return Ok(false);
                }
                Ok(_) => {}
                Err(SpaceBackendError::DirectoryUnavailable) if space.status == "creating" => {
                    return Ok(false);
                }
                Err(SpaceBackendError::DirectoryUnavailable) => {
                    return Err(HostingError::DirectoryUnavailable);
                }
                Err(error) => return Err(error.into()),
            }
        }
        // The offline reader must serialize with in-process role and transfer
        // commits, then read the Record only after acquiring that ordering.
        let serial = self.directory_sync_lock(space.id).await;
        let _serial = serial.lock().await;
        let directory_lock = match transfer_lock {
            Some(lock) => {
                self.store
                    .upgrade_transfer_to_directory_lock(lock, space.id)
                    .await?
            }
            None => self.store.lock_space_directory(space.id).await?,
        };
        let space = self
            .store
            .space(space.id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !pause_pending
            && !has_transfer_lock
            && let Some(synced_seq) = space.directory_synced_seq
            && let Ok(Some(watermark)) = self.space_backend.roster_watermark(space.id).await
            && watermark > Seq::ZERO
            && watermark == synced_seq
        {
            self.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        let Some((owner, directory, roster_seq)) =
            self.read_and_resolve_offline_directory(&space).await?
        else {
            return Ok(false);
        };
        #[cfg(feature = "test-support")]
        pause_offline_directory(space.id).await;
        self.store
            .apply_space_directory_locked(
                directory_lock,
                space.id,
                owner,
                &directory,
                self.directory_operator_owner(owner),
                roster_seq,
            )
            .await?;
        self.clear_directory_sync_pending(space.id);
        Ok(true)
    }

    /// Reconciles one Space from its runtime when open and uncontended, or
    /// from its durable Record otherwise, returning whether a directory sync
    /// write was executed.
    ///
    /// Uses `try_lock` on `self.spaces` so management actions (such as delete
    /// during a concurrent open) never stall waiting for `self.spaces` when
    /// the offline backend can read the durable Record directly.
    pub(crate) async fn sync_space_checked(&self, space: &HostSpace) -> Result<bool, HostingError> {
        let runtime = self
            .spaces
            .try_lock()
            .ok()
            .and_then(|spaces| spaces.get(&space.id).cloned());
        match runtime {
            Some(runtime) => {
                self.sync_directory_inner(space, &runtime.server, None)
                    .await
            }
            None => self.sync_directory_offline_inner(space, None).await,
        }
    }

    /// Reconciles a batch of Spaces using local open runtimes and one batched
    /// cold watermark read so only stale Spaces take locks or perform writes.
    pub(crate) async fn sync_spaces_batch(
        &self,
        spaces: &mut [HostSpace],
    ) -> Result<(), HostingError> {
        if spaces.is_empty() {
            return Ok(());
        }
        let open_runtimes: HashMap<Id, Arc<SpaceRuntime>> = self
            .spaces
            .try_lock()
            .ok()
            .map(|guard| {
                spaces
                    .iter()
                    .filter_map(|space| {
                        guard
                            .get(&space.id)
                            .map(|runtime| (space.id, Arc::clone(runtime)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut needs_sync = Vec::new();
        let mut cold_candidates = Vec::new();

        for (idx, space) in spaces.iter().enumerate() {
            #[cfg(feature = "test-support")]
            if has_directory_sync_failure(space.id) || has_offline_directory_pause(space.id) {
                needs_sync.push(idx);
                continue;
            }
            if let Some(runtime) = open_runtimes.get(&space.id) {
                let current_roster_seq = runtime.server.roster_seq();
                if runtime.server.ownership.assert_live().is_ok()
                    && current_roster_seq > Seq::ZERO
                    && space
                        .directory_synced_seq
                        .is_some_and(|synced| synced >= current_roster_seq)
                {
                    self.clear_directory_sync_pending(space.id);
                } else {
                    needs_sync.push(idx);
                }
            } else if let Some(synced_seq) = space.directory_synced_seq {
                cold_candidates.push((idx, space.id, synced_seq));
            } else {
                needs_sync.push(idx);
            }
        }

        if !cold_candidates.is_empty() {
            let cold_ids: Vec<Id> = cold_candidates.iter().map(|(_, id, _)| *id).collect();
            let watermarks = self.space_backend.roster_watermarks(&cold_ids).await?;
            for (idx, space_id, synced_seq) in cold_candidates {
                if watermarks
                    .get(&space_id)
                    .is_some_and(|&watermark| watermark > Seq::ZERO && watermark == synced_seq)
                {
                    self.clear_directory_sync_pending(space_id);
                } else {
                    needs_sync.push(idx);
                }
            }
        }

        for idx in needs_sync {
            let synced = self.sync_space_checked(&spaces[idx]).await?;
            if synced && let Some(fresh) = self.store.space(spaces[idx].id).await? {
                spaces[idx] = fresh;
            }
        }
        Ok(())
    }

    /// Reconciles one Space from its runtime when open, or from its Record
    /// when cold. Owner-sensitive host requests call this before authorizing.
    pub(crate) async fn sync_space(&self, space: &HostSpace) -> Result<(), HostingError> {
        let _ = self.sync_space_checked(space).await?;
        Ok(())
    }

    /// Reconciles one Space by id.
    pub(crate) async fn sync_space_id(&self, space_id: Id) -> Result<(), HostingError> {
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.sync_space(&space).await
    }

    /// Reconciles one Space by id, upgrading a caller's held transfer lock into
    /// the directory lock on the same database transaction.
    pub(super) async fn sync_space_id_with_transfer_lock(
        &self,
        space_id: Id,
        transfer_lock: store::HostSpaceTransferLock,
    ) -> Result<(), HostingError> {
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let runtime = self.spaces.lock().await.get(&space_id).cloned();
        match runtime {
            Some(runtime) => {
                let _ = self
                    .sync_directory_inner(&space, &runtime.server, Some(transfer_lock))
                    .await?;
                Ok(())
            }
            None => {
                let _ = self
                    .sync_directory_offline_inner(&space, Some(transfer_lock))
                    .await?;
                Ok(())
            }
        }
    }

    /// Returns the deployment's data root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.config.root
    }

    /// Returns the deployment database.
    #[must_use]
    pub fn store(&self) -> &HostStore {
        &self.store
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

    /// Returns whether Account email verification and reset are enabled.
    #[must_use]
    pub fn verification_required(&self) -> bool {
        self.config.mailer.is_some()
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

    /// Returns the Space's origin from its address.
    #[must_use]
    pub fn space_origin(&self, address: &str) -> String {
        if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            return self.config.origin.clone();
        }
        let host = format!("{address}.{}", self.config.domain);
        let Ok(mut url) = reqwest::Url::parse(&self.config.origin) else {
            return format!("https://{host}");
        };
        if url.set_host(Some(&host)).is_err() {
            return format!("https://{host}");
        }
        url.set_path("");
        url.to_string().trim_end_matches('/').to_owned()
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
        let token = cookie_token(headers, &self.session_cookie_name())?;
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

    /// Creates one invitation to join an owned Space.
    pub async fn create_space_invitation(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        max_uses: u32,
    ) -> Result<(String, HostSpaceInvitation), HostingError> {
        let (url, invitation) = self
            .create_space_invitation_with(account, space_id, label, max_uses, None, None)
            .await?;
        Ok((
            url.ok_or(HostingError::Message(
                "the invitation was not created".to_owned(),
            ))?,
            invitation,
        ))
    }

    /// Creates an invitation for a Settings request id. A replay returns no URL.
    pub(super) async fn create_space_invitation_idempotent(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        max_uses: u32,
        request_id: Option<&str>,
    ) -> Result<(Option<String>, HostSpaceInvitation), HostingError> {
        let requested_id = request_id.map(|request_id| {
            Id::from_deterministic(
                0,
                &[
                    b"neha-space-invitation-request-v1".as_slice(),
                    space_id.as_uuid().as_bytes(),
                    request_id.as_bytes(),
                ],
            )
        });
        self.create_space_invitation_with(
            account,
            space_id,
            label,
            max_uses,
            Some(&self.key),
            requested_id,
        )
        .await
    }

    async fn create_space_invitation_with(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        max_uses: u32,
        token_key: Option<&[u8; 32]>,
        requested_id: Option<Id>,
    ) -> Result<(Option<String>, HostSpaceInvitation), HostingError> {
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.status != "active"
            || !matches!(
                self.store
                    .space_role(space_id, account.id)
                    .await?
                    .as_deref(),
                Some("owner" | "admin")
            )
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        let (token, invitation) = match token_key {
            Some(token_key) => {
                self.store
                    .create_space_invitation_idempotent(
                        account.id,
                        space_id,
                        SPACE_INVITATION_TTL,
                        label,
                        max_uses,
                        requested_id,
                        token_key,
                    )
                    .await?
            }
            None => self
                .store
                .create_space_invitation(
                    account.id,
                    space_id,
                    SPACE_INVITATION_TTL,
                    label,
                    max_uses,
                )
                .await
                .map(|(token, invitation)| (Some(token), invitation))?,
        };
        self.record_invitation_changed(
            space_id,
            account.id,
            &format!("space-invitation:{}", invitation.id),
        )
        .await;
        Ok((
            token.map(|token| format!("{}/space-invite#{token}", self.config.origin)),
            invitation,
        ))
    }

    /// Returns one Space's invitation metadata to its Owner or Admin.
    pub async fn list_space_invitations(
        &self,
        account: &HostAccount,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostingError> {
        if !matches!(
            self.store
                .space_role(space_id, account.id)
                .await?
                .as_deref(),
            Some("owner" | "admin")
        ) {
            return Err(HostingError::NotFound("no such Space"));
        }
        Ok(self.store.list_space_invitations(space_id).await?)
    }

    /// Revokes one unused Space invitation for its Owner.
    pub async fn revoke_space_invitation(
        &self,
        account: &HostAccount,
        space_id: Id,
        invitation_id: Id,
    ) -> Result<(), HostingError> {
        if !matches!(
            self.store
                .space_role(space_id, account.id)
                .await?
                .as_deref(),
            Some("owner" | "admin")
        ) {
            return Err(HostingError::NotFound("no such Space"));
        }
        if self
            .store
            .revoke_space_invitation(space_id, invitation_id)
            .await?
        {
            self.record_invitation_changed(
                space_id,
                account.id,
                &format!("space-invitation-revoke:{invitation_id}"),
            )
            .await;
            Ok(())
        } else {
            Err(HostingError::NotFound("no such invitation"))
        }
    }

    /// Returns the public facts a live Space invitation reveals.
    pub async fn lookup_space_invitation(
        &self,
        token: &str,
        viewer: Option<Id>,
    ) -> Result<SpaceInvitationInfo, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let (space_id, created_by, expires_at, used) = self
            .store
            .space_invitation_info(token)
            .await?
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        if expires_at <= Timestamp::now().as_microseconds()
            || (used && viewer != self.store.space_invitation_used_by(token).await?)
        {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let space = self
            .store
            .space(space_id)
            .await?
            .filter(|space| space.status == "active")
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let inviter = self
            .store
            .account(created_by)
            .await?
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        Ok(SpaceInvitationInfo {
            space_name: space.name,
            space_address: space.address,
            inviter: inviter.display_name,
            role: "member".to_owned(),
        })
    }

    /// Accepts a Space invitation and finishes the delegated handoff.
    ///
    /// Membership and consumption commit before the Space opens. If opening or
    /// provisioning then fails, the same Account can retry the consumed token:
    /// the store recognizes its existing Membership and the handoff remains
    /// idempotent.
    pub async fn accept_space_invitation(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        token: &str,
        local_name: Option<&str>,
    ) -> Result<String, HostingError> {
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let space_id = self
            .store
            .space_invitation_info(token)
            .await?
            .map(|(space_id, _, _, _)| space_id)
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let space = self
            .store
            .space(space_id)
            .await?
            .filter(|space| space.status == "active")
            .ok_or(HostingError::NotFound("no such Space"))?;
        let (invitation, _) = self
            .store
            .accept_space_invitation(token, account.id)
            .await?;
        let result = async {
            if !self.proxy.deployment().is_cluster() {
                let runtime = self.space(&space.address).await.map_err(|status| {
                    if status == StatusCode::NOT_FOUND {
                        HostingError::NotFound("no such Space")
                    } else {
                        HostingError::Unavailable("the Space could not be opened".to_owned())
                    }
                })?;
                let _ = runtime;
            }
            self.enter_space_named(account, session, invitation.space_id, local_name)
                .await
        }
        .await;
        if let Err(error) = &result {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space_invitation.accept_incomplete",
                space = %invitation.space_id,
                account = %account.id,
                error = %error,
                "Membership was saved; retrying the invitation is safe"
            );
        }
        result
    }

    /// Creates and signs in a new Account from a Space invitation, then
    /// finishes the delegated handoff. The Account, Membership, invitation
    /// consumption, email code, and root Session commit together. If opening or
    /// provisioning fails afterwards, the person can sign in and open the Space
    /// from Your Spaces to repair the local Membership. A display-name conflict
    /// returns the committed Account and root Session so the caller can keep the
    /// person signed in and retry acceptance with another name.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_space_invitation(
        self: &Arc<Self>,
        token: &str,
        email: Option<&str>,
        display_name: &str,
        password: &str,
        code: Option<&str>,
        local_name: Option<&str>,
    ) -> Result<SpaceInvitationRegistration, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        let invitation = self
            .store
            .space_invitation(token)
            .await?
            .ok_or(HostError::Invitation(
                "the invitation is not valid or has expired",
            ))?;
        let email = if self.policy.security.require_email {
            let email = store::normalize_email(
                email.ok_or_else(|| HostingError::Message("an email is required".to_owned()))?,
            )?;
            HostStore::validate_signup(&email, display_name)?;
            Some(email)
        } else {
            None
        };
        let username = if self.policy.security.require_email {
            None
        } else {
            let username =
                store::normalize_username(local_name.ok_or_else(|| {
                    HostingError::Message(EMAIL_INVITATIONS_UNAVAILABLE.to_owned())
                })?)?;
            HostStore::validate_local_signup(&username, display_name)?;
            Some(username)
        };
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        let now = Timestamp::now().as_microseconds();
        if invitation.revoked_at.is_some() {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        if invitation.expires_at <= now {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        let space = self
            .store
            .space(invitation.space_id)
            .await?
            .filter(|space| space.status == "active")
            .ok_or(HostError::Invitation("the Space is no longer available"))?;
        if invitation.is_exhausted() {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        if let Some(email) = &email
            && self.store.account_by_email(email).await?.is_some()
        {
            return Err(HostError::AccountExists.into());
        }
        if let Some(username) = &username
            && self.store.account_by_username(username).await?.is_some()
        {
            return Err(HostError::AccountExists.into());
        }
        let require_code = self.verification_required();
        let purpose = store::space_invitation_code_purpose(invitation.id);
        if let Some(email) = &email
            && require_code
            && !self
                .store
                .check_email_code(&purpose, email, code.unwrap_or_default())
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = password.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::identity::hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let membership_name = if self.policy.security.require_email {
            local_name
        } else {
            None
        };
        let (account, session, space_id) = match (email, username) {
            (Some(email), None) => {
                self.store
                    .register_space_account(
                        token,
                        &email,
                        display_name,
                        &hash,
                        &session_hash,
                        code,
                        require_code,
                    )
                    .await?
            }
            (None, Some(username)) => {
                self.store
                    .register_local_space_account(
                        token,
                        &username,
                        display_name,
                        &hash,
                        &session_hash,
                    )
                    .await?
            }
            _ => {
                return Err(HostingError::Message(
                    "the invitation registration is inconsistent".to_owned(),
                ));
            }
        };
        let result = async {
            if !self.proxy.deployment().is_cluster() {
                let runtime = self.space(&space.address).await.map_err(|status| {
                    if status == StatusCode::NOT_FOUND {
                        HostingError::NotFound("no such Space")
                    } else {
                        HostingError::Unavailable("the Space could not be opened".to_owned())
                    }
                })?;
                let _ = runtime;
            }
            self.enter_space_named(&account, &session, space_id, membership_name)
                .await
        }
        .await;
        if let Err(error) = &result {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space_invitation.register_incomplete",
                space = %space_id,
                account = %account.id,
                error = %error,
                "The Account and Membership were saved; signing in and opening the Space is safe"
            );
        }
        match result {
            Ok(url) => Ok(SpaceInvitationRegistration::Complete {
                account,
                url,
                session_token,
            }),
            Err(HostingError::SpaceNameTaken) => Ok(SpaceInvitationRegistration::NameTaken {
                account,
                session_token,
            }),
            Err(HostingError::MemberProvisionPending) => Ok(SpaceInvitationRegistration::Pending {
                account,
                session_token,
            }),
            Err(error) => Err(error),
        }
    }

    /// Returns the local path of a Space.
    pub fn space_path(&self, id: Id) -> PathBuf {
        self.config.root.join("spaces").join(id.to_string())
    }

    /// The deployment-level roots a host-native `stdio` server must not read.
    ///
    /// Every Hosted Space home lives below the deployment root, and the
    /// Control Plane's host key and databases live beside it under
    /// `<root>/host`. A `stdio` server that may run in a non-containerized
    /// Standalone Space is therefore fenced from the deployment root as well
    /// as from its own Space home.
    fn stdio_private_roots(&self) -> crate::config::PrivateRoots {
        let mut roots = vec![self.config.root.clone()];
        roots.extend(self.private_roots.roots().iter().cloned());
        crate::config::PrivateRoots::resolved(roots, self.private_roots.is_complete())
    }

    /// Returns the root domain's router.
    fn router(self: &Arc<Self>) -> Router {
        routes::router(Arc::clone(self))
    }

    /// Returns the router that dispatches the root domain and its Spaces.
    fn deployment_router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(Self::dispatch)
            .with_state(Arc::clone(self))
    }

    /// The explicit readiness answer before the default Space exists.
    fn setup_required_response() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            )],
            "setup required",
        )
            .into_response()
    }

    async fn dispatch(
        State(hosting): State<Arc<Hosting>>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        request: Request<Body>,
    ) -> Response {
        let path = request.uri().path();
        if path == "/internal" || path.starts_with("/internal/") {
            // The internal control surface exists only on Cluster Space Pods,
            // behind the signed Gateway. A Local or Standalone deployment has
            // no Gateway in front of it and applies its owner's control
            // in-process, so the routes are absent rather than reachable by
            // any loopback request.
            if hosting.role == Role::Host || !hosting.proxy.deployment().is_cluster() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let allowed = hosting.proxy.internal_allowed(
                peer.ip(),
                request.method(),
                request.uri(),
                request.headers(),
            );
            if !allowed {
                return StatusCode::FORBIDDEN.into_response();
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/wake"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                tracing::info!(
                    target: "neha::cluster",
                    event = "cluster.wake.received",
                    space = %id,
                    "a Space Pod received an internal wake request"
                );
                return match hosting.wake_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/unfreeze"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                return match hosting.unfreeze_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(HostingError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            return hosting.handle_control_request(request).await;
        }
        let Some(host) = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let host_name = host.split(':').next().unwrap_or(&host);
        if let AddressMode::SingleOrigin { default_address } = &hosting.policy.address_mode {
            let Ok(origin) = reqwest::Url::parse(&hosting.config.origin) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            if !single_origin_host(&host, &origin) {
                let local_redirect = !hosting.policy.security.require_email
                    && origin.scheme() == "http"
                    && origin.host_str() == Some(local_domain(&hosting.config.root).as_str())
                    && crate::server::loopback_host(&host);
                if local_redirect {
                    let path = request
                        .uri()
                        .path_and_query()
                        .map_or_else(|| "/".to_owned(), |value| value.as_str().to_owned());
                    let location =
                        format!("{}{}", hosting.config.origin.trim_end_matches('/'), path);
                    return (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, location)],
                    )
                        .into_response();
                }
                return StatusCode::NOT_FOUND.into_response();
            }
            let path = request.uri().path();
            let space_metrics = path == "/metrics"
                && (hosting.role == Role::Space || !hosting.proxy.deployment().is_cluster());
            let host_plane = path == "/api/host"
                || path.starts_with("/api/host/")
                || matches!(path, "/healthz" | "/readyz")
                || (path == "/metrics" && !space_metrics);
            if host_plane {
                if hosting.role == Role::Space {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let is_api = path == "/api" || path.starts_with("/api/");
            if hosting.role == Role::Host {
                if is_api {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let default = match hosting.store.space_by_address(default_address).await {
                Ok(Some(space)) => space,
                Ok(None) => {
                    if matches!(path, "/readyz" | "/metrics") {
                        return Self::setup_required_response();
                    }
                    if path == "/api" || path.starts_with("/api/") {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return match hosting.router().oneshot(request).await {
                        Ok(response) => response,
                        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    };
                }
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            let active = default.deleted_at.is_none() && default.status == "active";
            if !active && matches!(path, "/readyz" | "/metrics") {
                return Self::setup_required_response();
            }
            if !active && is_api {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if !active {
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let runtime = match hosting.space(default_address).await {
                Ok(runtime) => runtime,
                Err(status) => {
                    if status == StatusCode::MISDIRECTED_REQUEST {
                        return hosting.owner_moved_response(default.id).await;
                    }
                    return status.into_response();
                }
            };
            return match runtime.router().oneshot(request).await {
                Ok(response) => response,
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        if host_name == hosting.config.domain {
            if hosting.role == Role::Space {
                return StatusCode::NOT_FOUND.into_response();
            }
            return match hosting.router().oneshot(request).await {
                Ok(response) => response,
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        let suffix = format!(".{}", hosting.config.domain);
        let Some(address) = host_name.strip_suffix(&suffix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if hosting.role == Role::Host {
            #[cfg(feature = "postgres")]
            {
                let space = match hosting.store.space_by_address(address).await {
                    Ok(space) => space,
                    Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                let owner = if let Some(space) = space.as_ref() {
                    hosting.owner_address(space.id).await
                } else {
                    None
                };
                if let Some(owner) = owner {
                    return (
                        StatusCode::MISDIRECTED_REQUEST,
                        [(
                            "x-neha-owner-addr",
                            axum::http::HeaderValue::from_str(&owner)
                                .unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
                        )],
                    )
                        .into_response();
                }
                return if space.is_some() {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            }
            #[cfg(not(feature = "postgres"))]
            return StatusCode::NOT_FOUND.into_response();
        }
        let runtime = match hosting.space(address).await {
            Ok(runtime) => runtime,
            Err(status) => {
                #[cfg(feature = "postgres")]
                if status == StatusCode::MISDIRECTED_REQUEST {
                    let space = match hosting.store.space_by_address(address).await {
                        Ok(space) => space,
                        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    };
                    let owner = if let Some(space) = space.as_ref() {
                        hosting.owner_address(space.id).await
                    } else {
                        None
                    };
                    if let Some(owner) = owner {
                        return (
                            status,
                            [(
                                "x-neha-owner-addr",
                                axum::http::HeaderValue::from_str(&owner)
                                    .unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
                            )],
                        )
                            .into_response();
                    }
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                return status.into_response();
            }
        };
        match runtime.router().oneshot(request).await {
            Ok(response) => response,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    /// Builds the canonical 421 answer for an internal activation request.
    async fn owner_moved_response(&self, space_id: Id) -> Response {
        #[cfg(feature = "postgres")]
        match self.owner_address(space_id).await {
            Some(address) => (
                StatusCode::MISDIRECTED_REQUEST,
                [(
                    "x-neha-owner-addr",
                    axum::http::HeaderValue::from_str(&address)
                        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
                )],
            )
                .into_response(),
            None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = space_id;
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }

    /// Returns the pairwise subject one Account has in one Space.
    fn subject(&self, space: Id, account: Id) -> String {
        store::pairwise_subject(&self.key, space, account)
    }

    async fn prepare_operator_token(&self) -> Result<Option<String>, HostingError> {
        if self.store.has_accounts().await? {
            return Ok(None);
        }
        let token = match std::env::var("NEHA_OPERATOR_TOKEN") {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            _ => store::random_token(),
        };
        let hash = store::hash_token(&token);
        let expires = Timestamp::now().as_microseconds()
            + i64::try_from(OPERATOR_TOKEN_TTL.as_micros()).unwrap_or(86_400_000_000);
        self.store.create_operator_token(&hash, expires).await?;
        if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            return Ok(Some(format!("{}/setup#{token}", self.config.origin)));
        }
        let path = self.config.root.join("host").join(OPERATOR_TOKEN_FILE);
        let _ = std::fs::remove_file(&path);
        key::write_private(&path, token.as_bytes())?;
        println!(
            "Operator setup: open {}/setup and use the one-time token in {}",
            self.public_origin(),
            path.display()
        );

        Ok(None)
    }

    /// Returns whether this deployment serves one default Space on its root origin.
    fn single_origin(&self) -> bool {
        matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. })
    }

    /// Refuses lifecycle mutations that would violate the one-default-Space
    /// layout. Bootstrap uses the internal creator instead.
    fn reject_single_origin_mutation(&self) -> Result<(), HostingError> {
        if self.single_origin() {
            return Err(HostingError::Message(
                "a single-Space deployment hosts its default Space only".to_owned(),
            ));
        }
        Ok(())
    }

    /// Pauses this instance's next default-Space reservation after its row commits.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    fn pause_default_reservation_for_test(&self) -> OpenPause {
        let pause = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        *self
            .default_reservation_pause
            .lock()
            .expect("default reservation pause lock") = Some(pause.clone());
        pause
    }

    #[cfg(feature = "test-support")]
    async fn pause_default_reservation(&self) {
        let pause = self
            .default_reservation_pause
            .lock()
            .ok()
            .and_then(|mut pause| pause.take());
        if let Some((reached, release)) = pause {
            reached.notify_one();
            tokio::time::timeout(Duration::from_secs(10), release.notified())
                .await
                .expect("the default-Space reservation pause was not released");
        }
    }

    /// Creates or finishes the default Space for an Operator Account.
    async fn ensure_default_space(
        self: &Arc<Self>,
        owner: &HostAccount,
    ) -> Result<HostSpace, HostingError> {
        let _default = self.default_space_lock.lock().await;
        let AddressMode::SingleOrigin { default_address } = &self.policy.address_mode else {
            return Err(HostingError::Message(
                "this deployment has no default Space".to_owned(),
            ));
        };
        if let Some(space) = self.store.space_by_address(default_address).await? {
            if space.status == "creating" {
                if self.role == Role::Host && self.proxy.deployment().is_cluster() {
                    self.finish_cold_space(&space, owner).await?;
                    return self
                        .store
                        .space(space.id)
                        .await?
                        .ok_or(HostingError::NotFound("no such Space"));
                }
                let runtime = self.open_space(&space).await?;
                if let Err(error) = self.store.activate_space(space.id).await {
                    Self::abort_runtime(&runtime).await;
                    return Err(error.into());
                }
                self.spaces.lock().await.insert(space.id, runtime);
                return self
                    .store
                    .space(space.id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Space"));
            }
            return Ok(space);
        }
        let name = if owner.display_name.trim().is_empty() {
            "Neha".to_owned()
        } else {
            owner.display_name.trim().to_owned()
        };
        self.create_space_inner(owner, &name, Some(default_address), true)
            .await
    }

    /// Repairs a crash between Operator creation and default-Space activation.
    async fn recover_single_origin_space(self: &Arc<Self>) -> Result<(), HostingError> {
        if !self.single_origin() || !self.store.has_accounts().await? {
            return Ok(());
        }
        let owner = self.store.operator_account().await?.ok_or_else(|| {
            HostingError::Message("the deployment has no Operator Account".to_owned())
        })?;
        let space = self.ensure_default_space(&owner).await?;
        if self.proxy.deployment() == crate::config::DeploymentMode::Local {
            self.open_runtime(&space.address).await.map_err(|status| {
                HostingError::Unavailable(format!("the default Space returned {status}"))
            })?;
        }
        Ok(())
    }

    /// Refuses a SingleOrigin Host directory that does not describe its one
    /// default Space, while allowing the empty and reserved bootstrap states.
    async fn validate_single_origin_layout(&self, initialized: bool) -> Result<(), HostingError> {
        if !self.single_origin() {
            return Ok(());
        }
        let rows = self.store.all_space_rows().await?;
        if rows.is_empty() && !initialized {
            return Ok(());
        }
        let valid = rows.len() == 1
            && rows[0].address == crate::config::DEFAULT_SPACE_ADDRESS
            && rows[0].deleted_at.is_none()
            && (rows[0].status == "active" || (!initialized && rows[0].status == "creating"));
        if valid {
            return Ok(());
        }
        let found = rows
            .iter()
            .map(|space| format!("{} ({})", space.address, space.status))
            .collect::<Vec<_>>()
            .join(", ");
        Err(HostingError::Message(format!(
            "invalid single-Space layout: expected exactly one active default Space; found {found}"
        )))
    }

    /// Creates the first Operator account and signs it in.
    pub async fn setup_operator(
        self: &Arc<Self>,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password: &str,
    ) -> Result<(HostAccount, String), HostingError> {
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let token_hash = store::hash_token(token);
        self.store.setup_ready(&token_hash).await?;
        let _permit = self
            .password_work
            .acquire()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let hash = crate::identity::hash_password(password)?;
        let quota = if self.single_origin() { 1 } else { 3 };
        let account = if self.policy.security.require_email {
            let email = email.ok_or_else(|| HostError::InvalidEmail)?;
            HostStore::validate_signup(email, display_name)?;
            self.store
                .claim_operator(&token_hash, email, display_name, &hash, quota)
                .await?
        } else {
            let username = username.ok_or_else(|| {
                HostError::InvalidUsername("a username is 1 to 64 printable characters")
            })?;
            let display_name = if display_name.trim().is_empty() {
                username
            } else {
                display_name
            };
            HostStore::validate_local_signup(username, display_name)?;
            self.store
                .claim_local_operator(&token_hash, username, display_name, &hash, quota)
                .await?
        };
        let _ = std::fs::remove_file(self.config.root.join("host").join(OPERATOR_TOKEN_FILE));
        if self.single_origin() {
            self.ensure_default_space(&account).await?;
        }
        let token = self.issue_host_session(account.id, "browser", "").await?;
        Ok((account, token))
    }

    /// Creates one Account invitation and its root-domain join URL.
    pub async fn create_invitation(
        &self,
        operator: &HostAccount,
        quota: u32,
    ) -> Result<(String, HostInvitation), HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        let (token, invitation) = self
            .store
            .create_account_invitation(operator.id, quota, INVITATION_TTL)
            .await?;
        Ok((
            format!("{}/invite#{}", self.config.origin, token),
            invitation,
        ))
    }

    /// Sends a one-time code that binds an invitation to an email address.
    pub async fn send_invitation_code(
        &self,
        source: IpAddr,
        token: &str,
        email: &str,
    ) -> Result<(), HostingError> {
        if !store::canonical_invitation_token(token)
            || self.store.live_invitation_quota(token).await?.is_none()
        {
            return Err(HostingError::Host(HostError::Invitation(
                "the invitation is not valid or has expired",
            )));
        }
        let email = store::normalize_email(email)?;
        if !self.verification_required() {
            return Ok(());
        }
        self.reserve_code_request(source, &email).await?;
        let code = self
            .store
            .create_email_code("invite", &email, EMAIL_CODE_TTL)
            .await?;
        self.send_mail(
            &email,
            "Your Neha invitation code",
            &format!(
                "Use this code to verify your email address for your Neha invitation:\n\n{code}\n\nThe code expires in 5 minutes."
            ),
        )
        .await
    }

    /// Sends a one-time code that binds a Space invitation to a new email.
    /// Returns whether the deployment requires the code before registration.
    pub async fn request_space_invitation_code(
        &self,
        source: IpAddr,
        token: &str,
        email: &str,
    ) -> Result<bool, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let invitation =
            self.store
                .live_space_invitation(token)
                .await?
                .ok_or(HostingError::NotFound(
                    "the invitation is not valid or has expired",
                ))?;
        let email = store::normalize_email(email)?;
        if self.verification_required() {
            self.reserve_code_request(source, &email).await?;
        }
        if self.store.account_by_email(&email).await?.is_some() {
            return Err(HostError::AccountExists.into());
        }
        if !self.verification_required() {
            return Ok(false);
        }
        let code = self
            .store
            .create_email_code(
                &store::space_invitation_code_purpose(invitation.id),
                &email,
                EMAIL_CODE_TTL,
            )
            .await?;
        self.send_mail(
            &email,
            "Space invitation code",
            &format!(
                "Use this code to join this Neha Space with your email address:\n\n{code}\n\nThe code expires in 5 minutes."
            ),
        )
        .await?;
        Ok(true)
    }

    /// Sends a one-time code that verifies an existing Account's email.
    pub async fn send_account_email_code(
        &self,
        source: IpAddr,
        account: &HostAccount,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = account
            .email
            .as_deref()
            .ok_or_else(|| HostingError::Message(EMAIL_UNCONFIGURED.to_owned()))?;
        self.reserve_code_request(source, email).await?;
        let code = self
            .store
            .create_email_code("account", email, EMAIL_CODE_TTL)
            .await?;
        self.send_mail(
            email,
            "Your Neha email verification code",
            &format!(
                "Use this code to verify your Neha Account email address:\n\n{code}\n\nThe code expires in 5 minutes."
            ),
        )
        .await
    }

    /// Verifies an existing Account's email with a one-time code.
    pub async fn verify_account_email(
        &self,
        account: &HostAccount,
        code: &str,
    ) -> Result<HostAccount, HostingError> {
        let email = account
            .email
            .as_deref()
            .ok_or_else(Self::invalid_email_code)?;
        let verified = self
            .store
            .verify_account_email(account.id, email, code)
            .await?
            .ok_or_else(Self::invalid_email_code)?;
        self.grant_initial_credit_if_eligible(&verified).await;
        Ok(verified)
    }

    /// Grants the one-time initial Deployment credit to the first active owned
    /// Space of a verified multi-Space Account if not yet granted.
    async fn grant_initial_credit_if_eligible(&self, account: &HostAccount) {
        if !self.config.multi_space || (self.verification_required() && !account.email_verified) {
            return;
        }
        let Ok(spaces) = self.store.spaces_for_owner(account.id).await else {
            return;
        };
        if let Some(first_owned) = spaces.into_iter().find(|space| space.status == "active") {
            let _ = self
                .store
                .grant_initial_credit_once(account.id, first_owned.id)
                .await;
        }
    }

    /// Returns the resolved admission settings for this Deployment.
    pub async fn admission_settings(&self) -> Result<AdmissionSettings, HostingError> {
        let stored = self.store.deployment_config().await?;
        let registration_mode = stored
            .registration_mode
            .unwrap_or(self.env_registration_mode);
        let default_space_quota = if self.single_origin() {
            0
        } else {
            stored
                .default_space_quota
                .unwrap_or(self.env_default_space_quota)
        };
        Ok(AdmissionSettings {
            registration_mode,
            default_space_quota,
        })
    }

    /// Updates Deployment admission settings under Operator authority.
    pub async fn update_admission_settings(
        &self,
        operator: &HostAccount,
        registration_mode: Option<crate::config::RegistrationMode>,
        default_space_quota: Option<u32>,
    ) -> Result<AdmissionSettings, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can change admission settings")
            .await?;
        if let Some(quota) = default_space_quota
            && quota > 100
        {
            return Err(HostingError::Message(
                "default_space_quota must be at most 100".to_owned(),
            ));
        }
        let mut config = self.store.deployment_config().await?;
        if let Some(mode) = registration_mode {
            config.registration_mode = Some(mode);
        }
        if let Some(quota) = default_space_quota
            && !self.single_origin()
        {
            config.default_space_quota = Some(quota);
        }
        config.updated_at = Timestamp::now().as_microseconds();
        self.store.set_deployment_config(&config).await?;
        self.admission_settings().await
    }

    /// Returns whether an Account currently has a non-empty password hash.
    pub async fn has_password(&self, account: Id) -> Result<bool, HostingError> {
        Ok(self
            .store
            .account_password_hash(account)
            .await?
            .is_some_and(|hash| !hash.is_empty()))
    }

    /// Sends a one-time sign-in / open-registration Email code.
    ///
    /// Always succeeds cleanly after rate-limit checks and delivers asynchronously
    /// so neither status nor response timing reveals whether an email exists in
    /// `invite_only` mode.
    pub async fn request_email_otp(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
    ) -> Result<(), HostingError> {
        if !self.policy.security.require_email {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if self.config.mailer.is_none() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        self.reserve_code_request(source, &email).await?;
        let existing = self.store.account_by_email(&email).await?;
        let should_send = match existing {
            Some((account, _)) => account.status == "active",
            None => {
                self.admission_settings().await?.registration_mode
                    == crate::config::RegistrationMode::Open
            }
        };
        if !should_send {
            return Ok(());
        }
        let code = self
            .store
            .create_email_code(EMAIL_OTP_PURPOSE, &email, EMAIL_CODE_TTL)
            .await?;
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            let delivery = hosting
                .send_mail(
                    &email,
                    "Your Neha sign-in code",
                    &format!(
                        "Use this code to sign in to Neha:\n\n{code}\n\nThe code expires in 5 minutes."
                    ),
                )
                .await;
            if let Err(error) = delivery {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.email.failed",
                    purpose = EMAIL_OTP_PURPOSE,
                    error = %error,
                    "failed to deliver Email code"
                );
            }
        });
        Ok(())
    }

    /// Completes one-time Email code sign-in, or creates a passwordless verified
    /// Account when `registration_mode` is `open`.
    pub async fn verify_email_otp(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
        code: &str,
        display_name: Option<&str>,
        client: SessionClient,
    ) -> Result<EmailOtpOutcome, HostingError> {
        if !self.policy.security.require_email {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if self.config.mailer.is_none() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        let client = Self::normalize_login_client(client)?;
        let budget = self.reserve_login_attempt(source, &email).await?;
        if let Some((mut account, password_hash)) = self.store.account_by_email(&email).await? {
            if account.status != "active" {
                return Err(Self::invalid_email_code());
            }
            if !self
                .store
                .consume_email_code(EMAIL_OTP_PURPOSE, &email, code)
                .await?
            {
                return Err(Self::invalid_email_code());
            }
            if !account.email_verified {
                self.store.mark_email_verified(account.id).await?;
                account.email_verified = true;
                self.grant_initial_credit_if_eligible(&account).await;
            }
            let token = match self
                .issue_host_session_checked(account.id, &password_hash, &client.kind, &client.name)
                .await
            {
                Ok(token) => {
                    self.settle_login_success(&budget).await?;
                    token
                }
                Err(HostingError::Host(HostError::AuthenticatorRequired)) => {
                    self.refund_login_attempt(&budget).await?;
                    let stored = self
                        .store
                        .authenticator(account.id)
                        .await?
                        .filter(|stored| stored.confirmed)
                        .ok_or(HostingError::Host(HostError::SignInChanged))?;
                    let challenge = self
                        .authenticators
                        .issue(
                            crate::passkey::Principal {
                                id: account.id,
                                display_name: account.display_name,
                            },
                            client,
                            password_hash,
                            stored.sealed_seed,
                        )
                        .await;
                    return Ok(EmailOtpOutcome::Authenticator { challenge });
                }
                Err(HostingError::Host(HostError::AccountDisabled)) => {
                    self.refund_login_attempt(&budget).await?;
                    return Err(Self::invalid_email_code());
                }
                Err(error) => return Err(error),
            };
            return Ok(EmailOtpOutcome::Session {
                account,
                token,
                created: false,
                space_url: None,
            });
        }

        let admission = self.admission_settings().await?;
        if admission.registration_mode != crate::config::RegistrationMode::Open {
            return Err(Self::invalid_email_code());
        }
        if !self
            .store
            .check_email_code(EMAIL_OTP_PURPOSE, &email, code)
            .await?
        {
            return Err(Self::invalid_email_code());
        }
        self.reserve_open_register(source).await?;
        let display_name = derive_display_name(display_name, &email);
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let (account, session) = self
            .store
            .create_open_account(
                Some(&email),
                None,
                &display_name,
                "",
                admission.default_space_quota,
                true,
                &session_hash,
                &client.kind,
                &client.name,
                Some((EMAIL_OTP_PURPOSE, code)),
            )
            .await
            .map_err(|error| match error {
                HostError::Invalid(message)
                    if message.starts_with("the email code is not valid") =>
                {
                    Self::invalid_email_code()
                }
                other => other.into(),
            })?;
        self.settle_login_success(&budget).await?;
        let space_url = self.complete_open_onboarding(&account, &session).await;
        Ok(EmailOtpOutcome::Session {
            account,
            token: session_token,
            created: true,
            space_url,
        })
    }

    /// Registers a new Account directly when `registration_mode` is `open`.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_open(
        self: &Arc<Self>,
        source: IpAddr,
        email: Option<&str>,
        username: Option<&str>,
        display_name: Option<&str>,
        password: &str,
        code: Option<&str>,
        client: SessionClient,
    ) -> Result<OpenRegistration, HostingError> {
        let admission = self.admission_settings().await?;
        if admission.registration_mode != crate::config::RegistrationMode::Open {
            return Err(HostingError::RegistrationClosed);
        }
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let client = Self::normalize_login_client(client)?;
        let (email, username, resolved_name) = if self.policy.security.require_email {
            let email = store::normalize_email(
                email.ok_or_else(|| HostingError::Message("an email is required".to_owned()))?,
            )?;
            let name = derive_display_name(display_name, &email);
            HostStore::validate_signup(&email, &name)?;
            (Some(email), None, name)
        } else {
            let username = store::normalize_username(username.ok_or_else(|| {
                HostingError::Host(HostError::InvalidUsername(
                    "a username is 1 to 64 printable characters",
                ))
            })?)?;
            let name = match display_name.map(str::trim) {
                Some(name) if !name.is_empty() => name.to_owned(),
                _ => username.clone(),
            };
            HostStore::validate_local_signup(&username, &name)?;
            (None, Some(username), name)
        };
        self.reserve_open_register(source).await?;
        let require_code = self.policy.security.require_email && self.verification_required();
        if let Some(email) = &email
            && require_code
            && !self
                .store
                .check_email_code(EMAIL_OTP_PURPOSE, email, code.unwrap_or_default())
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password_owned = password.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::identity::hash_password(&password_owned)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let email_otp = if require_code {
            Some((EMAIL_OTP_PURPOSE, code.unwrap_or_default()))
        } else {
            None
        };
        let (account, session) = self
            .store
            .create_open_account(
                email.as_deref(),
                username.as_deref(),
                &resolved_name,
                &hash,
                admission.default_space_quota,
                require_code,
                &session_hash,
                &client.kind,
                &client.name,
                email_otp,
            )
            .await
            .map_err(|error| match error {
                HostError::Invalid(message)
                    if message.starts_with("the email code is not valid") =>
                {
                    Self::invalid_email_code()
                }
                other => other.into(),
            })?;
        let space_url = self.complete_open_onboarding(&account, &session).await;
        Ok(OpenRegistration {
            account,
            token: session_token,
            space_url,
        })
    }

    /// Joins the default Space in `SingleOrigin`, or creates a personal Space
    /// when `space_quota >= 1` in `Subdomain`, returning the URL to open.
    async fn complete_open_onboarding(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
    ) -> Option<String> {
        if self.single_origin() {
            let Ok(Some(space_id)) = self.default_space_id().await else {
                return None;
            };
            if self
                .store
                .add_space_member(space_id, account.id)
                .await
                .is_err()
            {
                return None;
            }
            // Retry with a disambiguated suffix if another Member already holds
            // the same display name so open sign-up never stalls on a collision.
            let mut candidate: Option<String> = None;
            for attempt in 0..8 {
                match self
                    .enter_space_named(account, session, space_id, candidate.as_deref())
                    .await
                {
                    Ok(url) => return Some(url),
                    Err(HostingError::SpaceNameTaken) => {
                        candidate = Some(disambiguate_name(&account.display_name, attempt + 2));
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.open_signup.space_join_failed",
                            account = %account.id,
                            space = %space_id,
                            error = %error,
                            "could not enter default Space after open registration"
                        );
                        return None;
                    }
                }
            }
            return None;
        }
        if account.space_quota == 0 {
            return None;
        }
        let space_name = personal_space_name(&account.display_name);
        match self.create_space(account, &space_name, None).await {
            Ok(space) => self.enter_space(account, session, space.id).await.ok(),
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.open_signup.space_create_failed",
                    account = %account.id,
                    error = %error,
                    "could not create default personal Space after open registration"
                );
                None
            }
        }
    }

    /// Delivers one message through the configured HTTP gateway.
    async fn send_mail(&self, to: &str, subject: &str, text: &str) -> Result<(), HostingError> {
        let mailer = self
            .config
            .mailer
            .as_ref()
            .ok_or_else(|| HostingError::Message(EMAIL_UNCONFIGURED.to_owned()))?;
        let mut request = self.mail_http.post(&mailer.url).json(&json!({
            "from": mailer.from,
            "to": to,
            "subject": subject,
            "text": text,
        }));
        if let Some(token) = mailer.token.as_deref().filter(|token| !token.is_empty()) {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        if !response.status().is_success() {
            return Err(HostingError::Message(
                "the email could not be sent".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns every Account invitation for an Operator.
    pub async fn list_invitations(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<HostInvitation>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        Ok(self.store.list_account_invitations().await?)
    }

    /// Revokes one unused Account invitation for an Operator.
    pub async fn revoke_invitation(
        &self,
        operator: &HostAccount,
        id: Id,
    ) -> Result<bool, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        Ok(self.store.revoke_account_invitation(id).await?)
    }

    /// Returns every Account for an Operator, oldest first.
    pub async fn admin_accounts(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<HostAccount>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can administer Accounts")
            .await?;
        Ok(self.store.all_accounts().await?)
    }

    /// Disables or restores one non-Operator Account.
    pub async fn set_account_disabled(
        &self,
        operator: &HostAccount,
        target_id: Id,
        disabled: bool,
    ) -> Result<HostAccount, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator can administer Accounts")
            .await?;
        // Freeze and Resume for an Account must not interleave: an older
        // freeze traversal must not cancel Runs created after Resume won.
        let _serial = self.account_changes.lock().await;
        let _account = self.account_change_lock(target_id).await?;
        let mut account = self
            .store
            .account(target_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        if account.id == operator.id {
            return Err(HostingError::Forbidden(
                "an Operator cannot disable their own Account",
            ));
        }
        if account.is_operator {
            return Err(HostingError::Forbidden(
                "Operator Accounts cannot be disabled",
            ));
        }
        if disabled {
            self.store.disable_account(account.id).await?;
            account.status = "disabled".to_owned();
            // A frozen Account must stop consuming Providers now, not only
            // lose its sessions. Each open Space cancels its Runs and its
            // scheduler gates future Firing on the Account status.
            if let Err(error) = self.notify_account_frozen(account.id).await {
                return Err(HostingError::FreezeIncomplete(format!(
                    "the Account is disabled, but its Spaces could not cancel their Runs; retry the disable request: {error}"
                )));
            }
        } else if self.store.set_account_status(account.id, "active").await? {
            account.status = "active".to_owned();
        } else {
            return Err(HostingError::NotFound("no such Account"));
        }
        Ok(account)
    }

    /// Returns every Space and its Owner's sign-in identifier for an Operator.
    pub async fn admin_spaces(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<(HostSpace, String)>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can administer Spaces")
            .await?;
        let mut spaces = Vec::new();
        let mut directory = self.store.all_spaces().await?;
        directory.extend(self.store.deleted_spaces().await?);
        directory.sort_by_key(|space| (space.created_at, space.id.to_string()));
        for space in directory {
            let owner = self
                .store
                .account(space.owner_account_id)
                .await?
                .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
            spaces.push((
                space,
                owner
                    .email
                    .or_else(|| owner.username.clone())
                    .unwrap_or_default(),
            ));
        }
        Ok(spaces)
    }

    /// Creates and signs in one Account from a public invitation.
    pub async fn redeem_invitation(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<(HostAccount, String), HostingError> {
        if !self.policy.security.require_email {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if !store::canonical_invitation_token(token)
            || self.store.live_invitation_quota(token).await?.is_none()
        {
            return Err(HostingError::Host(HostError::Invitation(
                "the invitation is not valid or has expired",
            )));
        }
        HostStore::validate_signup(email, display_name)?;
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let email = store::normalize_email(email)?;
        let require_code = self.verification_required();
        if require_code
            && !self
                .store
                .check_email_code("invite", &email, code.unwrap_or_default())
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = password.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::identity::hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let account = self
            .store
            .redeem_account_invitation(
                token,
                &email,
                display_name,
                &hash,
                &session_hash,
                code,
                require_code,
            )
            .await?;
        Ok((account, session_token))
    }

    /// Bounds code sends per email and source.
    async fn reserve_code_request(&self, source: IpAddr, email: &str) -> Result<(), HostingError> {
        let email_key = format!("email:{email}");
        let source_key = format!("ip:{source}");
        let email = self
            .auth_state
            .reserve_rate(
                "hosting-code",
                &email_key,
                15 * 60,
                3,
                usize::MAX,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !email.allowed {
            return Err(HostingError::RateLimited);
        }
        let source = self
            .auth_state
            .reserve_rate(
                "hosting-code",
                &source_key,
                15 * 60,
                10,
                usize::MAX,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !source.allowed {
            self.auth_state
                .refund_rate("hosting-code", &email_key, email.window_start)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Err(HostingError::RateLimited);
        }
        Ok(())
    }

    /// Requests a password-reset code without revealing whether the Account
    /// exists.
    pub async fn request_password_reset(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        self.reserve_code_request(source, &email).await?;
        let Some((account, _)) = self.store.account_by_email(&email).await? else {
            return Ok(());
        };
        if !account.email_verified {
            return Ok(());
        }
        let code = self
            .store
            .create_email_code("reset", &email, EMAIL_CODE_TTL)
            .await?;
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = hosting
                .send_mail(
                    &email,
                    "Your Neha password reset code",
                    &format!(
                        "Use this code to reset your Neha password:\n\n{code}\n\nThe code expires in 5 minutes."
                    ),
                )
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.email.failed",
                    error = %error,
                    "a password reset email could not be sent"
                );
            }
        });
        Ok(())
    }

    /// Resets a password with a one-time code and revokes every existing
    /// root and Space Session of the Account.
    pub async fn reset_password(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        if new_password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let account = self
            .store
            .account_by_email(&email)
            .await?
            .map(|(account, _)| account)
            .ok_or_else(Self::invalid_email_code)?;
        if !account.email_verified || !self.store.check_email_code("reset", &email, code).await? {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = new_password.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::identity::hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let space_ids = self.account_space_ids(account.id).await?;
        let revoked = self
            .store
            .reset_password(account.id, &email, code, &hash)
            .await?
            .ok_or_else(Self::invalid_email_code)?;
        self.notify_revoked_sessions(&space_ids, &revoked, true)
            .await?;
        Ok(())
    }

    /// Returns one invitation's quota without consuming it.
    pub async fn invitation_quota(&self, token: &str) -> Result<Option<u32>, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Ok(None);
        }
        Ok(self.store.live_invitation_quota(token).await?)
    }

    /// Applies one public invitation to an already signed-in Account.
    pub async fn accept_invitation(
        &self,
        account: &HostAccount,
        token: &str,
    ) -> Result<(HostAccount, bool), HostingError> {
        Ok(self
            .store
            .accept_account_invitation(token, account.id)
            .await?)
    }

    /// Reconciles SingleOrigin Operator authority from the default Space Record
    /// before verifying that `operator` is still an active Deployment Operator.
    ///
    /// Fails closed with [`HostingError::DirectoryUnavailable`] (HTTP 503) when
    /// the default Space directory cannot be synced, preventing a deposed
    /// SingleOrigin Owner from acting on stale cached `is_operator` state.
    pub(super) async fn require_fresh_operator(
        &self,
        operator: &HostAccount,
        message: &'static str,
    ) -> Result<HostAccount, HostingError> {
        let current = if self.single_origin() {
            if let Some(space_id) = self.default_space_id().await? {
                self.sync_space_id(space_id).await.map_err(|error| {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.operator.sync_failed",
                        space = %space_id,
                        error = %error,
                        "an Operator request was refused before directory authorization"
                    );
                    HostingError::DirectoryUnavailable
                })?;
            }
            self.store
                .account(operator.id)
                .await?
                .filter(|fresh| fresh.status == "active")
                .ok_or(HostingError::Unauthorized(
                    "sign in to the deployment first",
                ))?
        } else {
            operator.clone()
        };
        Self::require_operator(&current, message)?;
        Ok(current)
    }

    fn require_operator(operator: &HostAccount, message: &'static str) -> Result<(), HostingError> {
        if operator.is_operator {
            Ok(())
        } else {
            Err(HostingError::Forbidden(message))
        }
    }

    fn invalid_email_code() -> HostingError {
        HostingError::Message("the email code is not valid or has expired".to_owned())
    }

    /// Checks one policy-selected identifier and password, signing the client in.
    pub async fn login(
        &self,
        source: IpAddr,
        identifier: &str,
        password: &str,
        client: SessionClient,
    ) -> Result<Option<HostLogin>, HostingError> {
        let identifier = self.normalize_identifier(identifier)?;
        let client = Self::normalize_login_client(client)?;
        let budget = self.reserve_login_attempt(source, &identifier).await?;
        let _permit = self
            .password_work
            .acquire()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let found = if self.policy.security.require_email {
            self.store.account_by_email(&identifier).await?
        } else {
            self.store.account_by_username(&identifier).await?
        };
        let (account, password_hash) = match found {
            Some((account, hash)) => {
                if hash.is_empty() {
                    // Spend the same Argon2 work for passwordless Accounts as
                    // unknown identifiers or wrong passwords.
                    let _ = crate::identity::password_matches(dummy_hash(), password);
                    return Ok(None);
                }
                if !crate::identity::password_matches(&hash, password) || account.status != "active"
                {
                    return Ok(None);
                }
                (account, hash)
            }
            None => {
                // Check a dummy hash so an unknown identifier costs the same work
                // as a wrong password.
                let _ = crate::identity::password_matches(dummy_hash(), password);
                return Ok(None);
            }
        };
        let token = match self
            .issue_host_session_checked(account.id, &password_hash, &client.kind, &client.name)
            .await
        {
            Ok(token) => {
                self.settle_login_success(&budget).await?;
                token
            }
            Err(HostingError::Host(HostError::AuthenticatorRequired)) => {
                self.refund_login_attempt(&budget).await?;
                let stored = self
                    .store
                    .authenticator(account.id)
                    .await?
                    .filter(|stored| stored.confirmed)
                    .ok_or(HostingError::Host(HostError::SignInChanged))?;
                let challenge = self
                    .authenticators
                    .issue(
                        crate::passkey::Principal {
                            id: account.id,
                            display_name: account.display_name,
                        },
                        client,
                        password_hash,
                        stored.sealed_seed,
                    )
                    .await;
                return Ok(Some(HostLogin::Authenticator { challenge }));
            }
            Err(HostingError::Host(HostError::AccountDisabled)) => {
                self.refund_login_attempt(&budget).await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        Ok(Some(HostLogin::Session { account, token }))
    }

    fn normalize_login_client(client: SessionClient) -> Result<SessionClient, HostingError> {
        let kind = client.kind.trim().to_owned();
        let name = client.name.trim().to_owned();
        if kind.is_empty()
            || kind.chars().count() > 64
            || name.chars().count() > 64
            || kind.chars().any(char::is_control)
            || name.chars().any(char::is_control)
        {
            return Err(HostError::Invalid(
                "a client kind and name are at most 64 printable characters".to_owned(),
            )
            .into());
        }
        Ok(SessionClient { kind, name })
    }

    /// Returns the address a request came from, reading a trusted proxy's
    /// forwarded address when the peer is one.
    pub(crate) fn client_ip(
        &self,
        peer: IpAddr,
        method: &axum::http::Method,
        uri: &axum::http::Uri,
        headers: &HeaderMap,
    ) -> IpAddr {
        self.proxy.client_ip(peer, method, uri, headers)
    }

    async fn issue_host_session_checked(
        &self,
        account: Id,
        password_hash: &str,
        kind: &str,
        name: &str,
    ) -> Result<String, HostingError> {
        let token = store::random_token();
        let hash = store::hash_token(&token);
        self.store
            .create_session_checked(account, password_hash, kind, name, &hash)
            .await?;
        Ok(token)
    }

    async fn issue_host_session(
        &self,
        account: Id,
        kind: &str,
        name: &str,
    ) -> Result<String, HostingError> {
        let token = store::random_token();
        let hash = store::hash_token(&token);
        self.store
            .create_session(account, kind, name, &hash)
            .await?;
        Ok(token)
    }

    /// Ends one host session by its identifier.
    pub async fn revoke_session(&self, session: Id) -> Result<(), HostingError> {
        if let Some(revoked) = self.store.revoke_session(session).await? {
            self.notify_revoked_sessions(&[], &revoked, false).await?;
        }
        Ok(())
    }

    /// Revokes one Session owned by an Account and closes its Space sockets.
    pub async fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .revoke_session_for_account(account, session)
            .await?
            .ok_or(HostingError::NotFound("no such session"))?;
        self.notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Revokes every Session of an Account while its caller still holds one.
    pub async fn revoke_all_sessions(&self, account: Id, caller: Id) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .revoke_all_for_caller(account, caller)
            .await?
            .ok_or(HostingError::NotFound("no such session"))?;
        self.notify_revoked_sessions(&space_ids, &revoked, true)
            .await?;
        Ok(())
    }

    /// Changes an Account password, keeping the caller and revoking its other
    /// Sessions and derived Space credentials.
    pub async fn change_password(
        &self,
        account: Id,
        caller: Id,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), HostingError> {
        if new_password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let old_hash = self
            .store
            .account_password_hash(account)
            .await?
            .ok_or(HostingError::InvalidCurrentPassword)?;
        let expected_old_hash = old_hash.clone();
        let current_password = current_password.to_owned();
        let new_password = new_password.to_owned();
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let new_hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if !old_hash.is_empty()
                && !crate::identity::password_matches(&old_hash, &current_password)
            {
                return Ok(None);
            }
            crate::identity::hash_password(&new_password).map(Some)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let Some(new_hash) = new_hash else {
            return Err(HostingError::InvalidCurrentPassword);
        };
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .set_password_and_revoke(account, caller, &expected_old_hash, &new_hash)
            .await?
            .ok_or_else(|| {
                HostingError::Message("the password changed concurrently; try again".to_owned())
            })?;
        self.notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Broadcasts one committed Session revocation to its Account's Spaces.
    async fn notify_revoked_sessions(
        &self,
        space_ids: &[Id],
        revoked: &SessionRevocation,
        stop_work: bool,
    ) -> Result<(), HostingError> {
        let mut space_ids = space_ids.to_vec();
        space_ids.sort_unstable();
        space_ids.dedup();
        let account_spaces: HashSet<Id> = space_ids.iter().copied().collect();
        let mut failure = None;
        for space_id in space_ids {
            for session_id in &revoked.sessions {
                if let Err(error) = self
                    .deliver_control(ControlRequest::SessionRevoke {
                        space_id,
                        account_id: revoked.account_id,
                        session_id: *session_id,
                        stop_work,
                    })
                    .await
                {
                    failure.get_or_insert(error);
                }
            }
        }
        for (space_id, session_id) in &revoked.credentials {
            if account_spaces.contains(space_id) {
                continue;
            }
            if let Err(error) = self
                .deliver_control(ControlRequest::SessionRevoke {
                    space_id: *space_id,
                    account_id: revoked.account_id,
                    session_id: *session_id,
                    stop_work: false,
                })
                .await
            {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), |error| Err(Self::notification_pending(error)))
    }

    fn notification_pending(error: HostingError) -> HostingError {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.session_revocation.notification_pending",
            error = %error,
            "the Session change committed; Space notification will be retried"
        );
        HostingError::NotificationPending
    }

    /// Returns the cookie attributes a host session uses.
    #[must_use]
    pub fn session_cookie(&self, token: &str) -> String {
        let secure = if self.public_origin().starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        let same_site = if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            "Strict"
        } else {
            "Lax"
        };
        format!(
            "{}={token}; Path=/; HttpOnly; SameSite={same_site}; Max-Age=34560000{secure}",
            self.session_cookie_name()
        )
    }

    /// Returns the cookie that clears the root session.
    #[must_use]
    pub fn clear_session_cookie(&self) -> String {
        let secure = if self.public_origin().starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        let same_site = if matches!(self.policy.address_mode, AddressMode::SingleOrigin { .. }) {
            "Strict"
        } else {
            "Lax"
        };
        format!(
            "{}=; Path=/; HttpOnly; SameSite={same_site}; Max-Age=0{secure}",
            self.session_cookie_name()
        )
    }
}

impl SessionAuthority for Hosting {
    fn session_cookie_name(&self, space_id: &str) -> String {
        if self.single_origin() {
            return self.session_cookie_name();
        }
        if self.public_origin().starts_with("https://") {
            format!("__Host-neha_space_{space_id}")
        } else {
            format!("neha_space_{space_id}")
        }
    }

    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
        Box::pin(async move {
            let Ok(space) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            // Native clients keep one Host Session and send it to both planes.
            // Browsers on Space subdomains still use the one-use /__auth
            // handoff below, so their Origin and cookie isolation is unchanged.
            if let Some((account, session)) = self
                .store
                .authenticate(&store::hash_token(token))
                .await
                .map_err(|error| error.to_string())?
            {
                let Some(space) = self
                    .store
                    .space(space)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(None);
                };
                if space.status != "active"
                    || space.deleted_at.is_some()
                    || self
                        .store
                        .space_membership(space.id, account.id)
                        .await
                        .map_err(|error| error.to_string())?
                        .is_none()
                {
                    return Ok(None);
                }
                if self.proxy.deployment().is_cluster() {
                    self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                return Ok(Some(DelegatedIdentity {
                    host_account_id: account.id,
                    subject: self.subject(space.id, account.id),
                    display_name: account.display_name,
                    host_session_id: session.id,
                    kind: session.kind,
                    name: session.name,
                    created_at: session.created_at,
                    last_seen: session.last_seen,
                    credential_source: crate::identity::DelegatedCredentialSource::HostSession,
                }));
            }
            if self.single_origin() {
                return Ok(None);
            }
            let Some(session) = self
                .store
                .resolve_space_session(space, token)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !self
                .store
                .session_active(session.host_session_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(None);
            }
            let Some(space) = self
                .store
                .space(space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if space.status != "active"
                || self
                    .store
                    .space_membership(space.id, session.account_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .is_none()
            {
                return Ok(None);
            }
            let Some(account) = self
                .store
                .account(session.account_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if self.proxy.deployment().is_cluster() {
                self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            let host_session = self
                .store
                .sessions_for(account.id)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|host_session| host_session.id == session.host_session_id)
                .ok_or_else(|| "the host Session is no longer live".to_owned())?;

            Ok(Some(DelegatedIdentity {
                host_account_id: account.id,
                subject: self.subject(space.id, account.id),
                display_name: account.display_name,
                host_session_id: host_session.id,
                kind: host_session.kind,
                name: host_session.name,
                created_at: host_session.created_at,
                last_seen: host_session.last_seen,
                credential_source: crate::identity::DelegatedCredentialSource::SpaceSession,
            }))
        })
    }

    fn exchange_handoff<'a>(
        &'a self,
        space_id: &'a str,
        code: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<DelegatedSignIn>, String>> {
        Box::pin(async move {
            let Ok(space) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            let hash = store::hash_token(code);
            let Some(handoff) = self
                .store
                .consume_handoff(&hash, space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !self
                .store
                .session_active(handoff.host_session_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(None);
            }
            let Some(space) = self
                .store
                .space(space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if space.status != "active"
                || self
                    .store
                    .space_membership(space.id, handoff.account_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .is_none()
            {
                return Ok(None);
            }
            let Some(account) = self
                .store
                .account(handoff.account_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if self.proxy.deployment().is_cluster() {
                self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            let token = self
                .store
                .issue_space_session_from_handoff(
                    space.id,
                    account.id,
                    handoff.host_session_id,
                    &hash,
                )
                .await
                .map_err(|error| error.to_string())?;
            let session = self
                .store
                .sessions_for(account.id)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|session| session.id == handoff.host_session_id)
                .ok_or_else(|| "the host Session is no longer live".to_owned())?;

            Ok(Some(DelegatedSignIn {
                token,
                identity: DelegatedIdentity {
                    host_account_id: account.id,
                    subject: self.subject(space.id, account.id),
                    display_name: account.display_name.clone(),
                    host_session_id: session.id,
                    kind: session.kind,
                    name: session.name,
                    created_at: session.created_at,
                    last_seen: session.last_seen,
                    credential_source: crate::identity::DelegatedCredentialSource::SpaceSession,
                },
            }))
        })
    }

    fn live_sessions<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(Vec::new());
            };
            let Some(account_id) = self
                .resolve_active_member_account(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(Vec::new());
            };
            if !self.single_origin() {
                return self
                    .store
                    .live_space_sessions_for_account(space_id, account_id)
                    .await
                    .map_err(|error| error.to_string());
            }
            let sessions = self
                .store
                .sessions_for(account_id)
                .await
                .map_err(|error| error.to_string())?;
            Ok(sessions.into_iter().map(|session| session.id).collect())
        })
    }

    fn all_live_sessions<'a>(
        &'a self,
        space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(Vec::new());
            };
            if !self.single_origin() {
                return Ok(self
                    .store
                    .live_space_sessions(space_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(|(_, session)| session)
                    .collect());
            }
            let mut sessions = Vec::new();
            for account in self
                .store
                .space_member_accounts(space_id)
                .await
                .map_err(|error| error.to_string())?
            {
                sessions.extend(
                    self.store
                        .sessions_for(account)
                        .await
                        .map_err(|error| error.to_string())?
                        .into_iter()
                        .map(|session| session.id),
                );
            }
            Ok(sessions)
        })
    }

    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
        source: crate::identity::DelegatedCredentialSource,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(false);
            };
            let account = match source {
                crate::identity::DelegatedCredentialSource::HostSession => self
                    .store
                    .host_session_account(space_id, host_session_id)
                    .await
                    .map_err(|error| error.to_string())?,
                crate::identity::DelegatedCredentialSource::SpaceSession => self
                    .store
                    .space_session_account(space_id, host_session_id)
                    .await
                    .map_err(|error| error.to_string())?,
            };
            Ok(account.is_some_and(|account| self.subject(space_id, account) == subject))
        })
    }

    fn member_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(false);
            };
            if let Some(active) = self
                .store
                .member_active_by_subject(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(active);
            }
            // Always retry the indexed lookup after backfill even if this call
            // updated 0 rows: another concurrent task or Pod may have won the
            // backfill race between our miss and our `UPDATE ... WHERE subject IS NULL`.
            let _ = self
                .ensure_space_member_subjects(space_id)
                .await
                .map_err(|error| error.to_string())?;
            Ok(self
                .store
                .member_active_by_subject(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
                .unwrap_or(false))
        })
    }

    fn touch_session<'a>(
        &'a self,
        session: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.store
                .touch_session(session)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move { Ok(Some(self.public_origin())) })
    }

    fn space_name<'a>(
        &'a self,
        space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            let Some(space) = self
                .store
                .space(space_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            Ok(Some(space.name))
        })
    }

    fn revoke_session<'a>(
        &'a self,
        session: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            match Hosting::revoke_session(self, session).await {
                Ok(()) | Err(HostingError::NotificationPending) => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn revoke_space_session<'a>(
        &'a self,
        space_id: &'a str,
        host_session_id: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let space_id = space_id
                .parse::<Id>()
                .map_err(|_| "invalid Space id".to_owned())?;
            self.store
                .revoke_space_session(space_id, host_session_id)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn revoke_all<'a>(
        &'a self,
        subject: &'a str,
        caller: Id,
    ) -> crate::server::BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async move {
            // Look up the Account via the indexed `space_members.subject`
            // column, lazily backfilling pre-upgrade Spaces only on a miss.
            // The host transaction checks the caller and returns the rows it
            // removed, so a session that appeared after the read is never left
            // out of the broadcast.
            let mut account = self
                .store
                .spaces_by_subject(subject)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|(space_id, account_id)| self.subject(*space_id, *account_id) == subject)
                .map(|(_, account_id)| account_id);
            if account.is_none() {
                let unbackfilled = self
                    .store
                    .spaces_with_unbackfilled_subjects()
                    .await
                    .map_err(|error| error.to_string())?;
                for space_id in unbackfilled {
                    let _ = self
                        .ensure_space_member_subjects(space_id)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                // Unconditionally retry the indexed lookup once after checking
                // for unbackfilled rows so a concurrent backfill on another
                // task or Pod between our initial miss and the backfill step
                // cannot cause a false miss.
                account = self
                    .store
                    .spaces_by_subject(subject)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|(space_id, account_id)| self.subject(*space_id, *account_id) == subject)
                    .map(|(_, account_id)| account_id);
            }
            let Some(account) = account else {
                return Ok(None);
            };
            let space_ids = self
                .account_space_ids(account)
                .await
                .map_err(|error| error.to_string())?;
            let revoked = self
                .store
                .revoke_all_for_caller(account, caller)
                .await
                .map_err(|error| error.to_string())?;
            if let Some(revoked) = &revoked
                && let Err(error) = self
                    .notify_revoked_sessions(&space_ids, revoked, true)
                    .await
                && !matches!(error, HostingError::NotificationPending)
            {
                return Err(error.to_string());
            }
            Ok(revoked.map(|revoked| revoked.sessions))
        })
    }
}

/// What can go wrong starting or running the deployment.
#[derive(Debug, thiserror::Error)]
pub enum HostingError {
    /// The deployment database or files failed.
    #[error("{0}")]
    Host(#[from] HostError),
    /// A Space could not open.
    #[error("{0}")]
    Server(#[from] ServerError),
    /// Identity helpers failed.
    #[error("{0}")]
    Identity(#[from] crate::identity::IdentityError),
    /// A file operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The Space home could not be opened.
    #[error("{0}")]
    Home(#[from] crate::home::HomeError),
    /// The Space record could not be read.
    #[error("{0}")]
    Store(#[from] crate::store::StoreError),
    /// A background task could not start.
    #[error("{0}")]
    Task(String),
    /// A Space could not be opened.
    #[error("{0}")]
    Unavailable(String),
    /// The captured Owner no longer owns the Space.
    #[error("the Space Owner moved")]
    OwnerMoved,
    /// A cold Space directory could not be verified before a privileged act.
    #[error("the Space directory is unavailable")]
    DirectoryUnavailable,
    /// The Account's Space directory could not be read before a Session change.
    #[error("the Account Space directory is unavailable: {0}")]
    AccountDirectoryUnavailable(String),
    /// The Account is disabled, but one or more open Spaces could not cancel
    /// its Runs; the disable request can be retried.
    #[error("{0}")]
    FreezeIncomplete(String),
    /// The Host restored the row, but no Space Pod could finish activation.
    #[error("{0}")]
    UnfreezeIncomplete(String),
    /// The Membership is already left; only idempotent Space cleanup remains.
    #[error("你已离开，清理将在后台完成")]
    CleanupPending,
    /// The Owner removed the Membership; only idempotent Space cleanup remains.
    #[error("成员已移除，清理将在后台完成")]
    MemberRemovalCleanupPending,
    /// Another Space Member already uses the requested display name.
    #[error("display name is taken")]
    SpaceNameTaken,
    /// Open self-registration is disabled on this Deployment.
    #[error("open registration is closed; join with an invitation")]
    RegistrationClosed,
    /// The Space Owner must open before the requested Member name can be applied.
    #[error("the Space Owner is not ready; retry joining with the same Space name")]
    MemberProvisionPending,
    /// A new password is shorter than the Control Plane accepts.
    #[error("a password is at least 8 characters")]
    PasswordTooShort,
    /// The current password offered for a credential change does not match.
    #[error("the current password is not correct")]
    InvalidCurrentPassword,
    /// The configuration or request is unusable.
    #[error("{0}")]
    Message(String),
    /// The signed-in Account may not perform this operation.
    #[error("{0}")]
    Forbidden(&'static str),
    /// The requested Account, Space, or invitation does not exist.
    #[error("{0}")]
    NotFound(&'static str),
    /// The confirmation did not name the Space exactly.
    #[error("the Space name does not match")]
    ConfirmationMismatch,
    /// Old credentials could not be cleared; the deleted Space can be retried.
    #[error("the Space could not be restored; it is still deleted and can be retried")]
    RestoreIncomplete,
    /// Too many sign-in attempts.
    #[error("too many sign-in attempts")]
    RateLimited,
    /// Authenticator enrollment must wait for the physical Host schema contract.
    #[error("Authenticator enrollment requires the completed Host schema upgrade")]
    SchemaUpgradeRequired,
    /// The committed Session change is waiting for Space notification retry.
    #[error("the Space notification is pending")]
    NotificationPending,
    /// An authentication answer did not verify.
    #[error("{0}")]
    Unauthorized(&'static str),
}

/// A hash an unknown email is checked against, so the answer takes the same
/// work as a wrong password.
fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        crate::identity::hash_password("neha deployment dummy password")
            .expect("a dummy password hash")
    })
}

impl From<crate::error::ApiError> for HostingError {
    fn from(error: crate::error::ApiError) -> Self {
        Self::Message(error.to_string())
    }
}

impl From<SpaceBackendError> for HostingError {
    fn from(error: SpaceBackendError) -> Self {
        match error {
            SpaceBackendError::DirectoryUnavailable => Self::DirectoryUnavailable,
            SpaceBackendError::Home(error) => Self::Home(error),
            SpaceBackendError::Store(error) => Self::Store(error),
            SpaceBackendError::Identity(error) => Self::Identity(error),
            SpaceBackendError::Database(error) => {
                Self::Store(crate::store::StoreError::Database(error))
            }
            SpaceBackendError::Io(error) => Self::Io(error),
        }
    }
}

fn cookie_token<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    let cookies = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (cookie_name, value) = cookie.trim().split_once('=')?;
        (cookie_name == name).then_some(value)
    })
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use std::collections::HashMap;
    use std::sync::Arc;

    use std::collections::HashSet;

    use neha::id::Id;

    /// Pauses the next MemberProvision control before the Owner rechecks its
    /// lease. The first notification is reached; the second releases it.
    pub fn pause_member_provision_for_test(
        space_id: Id,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        super::control::pause_member_provision_for_test(space_id)
    }

    /// Pauses cold bootstrap after its Record is provisioned and before the
    /// Host row is activated.
    pub fn pause_cold_provision_for_test(space_id: Id) -> super::OpenPause {
        super::pause_cold_provision_for_test(space_id)
    }

    /// Fails the next directory reconciliation for one Space.
    pub fn fail_next_directory_sync_for_test(space_id: Id) {
        if let Ok(mut failures) = super::DIRECTORY_SYNC_FAILURES.lock() {
            failures.get_or_insert_with(HashSet::new).insert(space_id);
        }
    }

    /// Pauses the next offline directory reconciliation after it takes the
    /// in-process ordering lock. The first notification is reached; the second
    /// releases it.
    pub fn pause_offline_directory_for_test(space_id: Id) -> super::OpenPause {
        let pause = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        if let Ok(mut pauses) = super::OFFLINE_DIRECTORY_PAUSES.lock() {
            pauses
                .get_or_insert_with(HashMap::new)
                .insert(space_id, pause.clone());
        }
        pause
    }

    /// Seals a test Authenticator seed with the production Host-key format.
    pub fn seal_authenticator_seed(key: &[u8; 32], account: Id, seed: &[u8]) -> Vec<u8> {
        crate::crypto::seal(key, seed, &super::security::authenticator_aad(account))
            .expect("a test Authenticator seed seals")
    }
}

/// Picks a clean display name from an explicit value or falls back to the email local part.
fn derive_display_name(explicit: Option<&str>, email: &str) -> String {
    if let Some(name) = explicit.map(str::trim).filter(|name| !name.is_empty()) {
        return name.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
    }
    let local = email
        .split('@')
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_DISPLAY_NAME_CHARS)
        .collect::<String>();
    if local.is_empty() {
        "User".to_owned()
    } else {
        local
    }
}

/// Appends a short numeric suffix while keeping the display name within `MAX_DISPLAY_NAME_CHARS`.
fn disambiguate_name(base: &str, suffix: usize) -> String {
    let tag = format!(" {suffix}");
    let max_base = MAX_DISPLAY_NAME_CHARS.saturating_sub(tag.chars().count());
    let prefix: String = base.trim().chars().take(max_base).collect();
    format!("{prefix}{tag}")
}

/// Derives a default personal Space name for a newly self-registered Account.
fn personal_space_name(display_name: &str) -> String {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return "Personal".to_owned();
    }
    let suffix = "'s Space";
    let max_base = 64usize.saturating_sub(suffix.chars().count());
    let prefix: String = trimmed.chars().take(max_base).collect();
    format!("{prefix}{suffix}")
}

#[cfg(test)]
mod tests;
