//! Multi-Space hosting: one deployment, one process, many Spaces.
//!
//! The layer splits into two cooperating halves. `ControlPlane` owns the
//! deployment-wide data and root-domain surface: Accounts, Sessions, the
//! offline Space directory, Deployment Providers and credits, and the keys and
//! security state they use. [`DeploymentRuntime`] owns the live Spaces: their
//! opening and shutdown, relayed ownership, directory syncs, drift recovery,
//! and the adapters a Space calls.
//!
//! Every adapter points Runtime → Control Plane: the Session, Space directory,
//! and delegated-Models seams are implemented on the runtime side and read
//! Control Plane data. The few identity decisions whose authority comes from a
//! Space Record go the other way through `seam::SpaceControl`, which the
//! runtime installs once it exists.
//!
//! A Space never reads this layer's database. Hosting reconciles a cold Space's
//! directory through `SpaceBackend` and never reads its Vault or File bytes.

pub mod address;
pub(crate) mod channel;
mod connect;
mod control;
mod control_plane;
mod credits;
mod delegated_models;
mod directory;
mod key;
pub(crate) mod mail;
mod membership;
mod providers;
mod recovery;
mod routes;
mod runtime;
pub(crate) mod seam;
mod security;
mod space_routes;
pub(crate) mod store;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::Request;
use axum::http::header::HOST;
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tower::ServiceExt as _;

use crate::auth_state::{self, AuthStateBackend};
use neha_space::blobs::Blobs;
use neha_space::config::{AddressMode, DeploymentPolicy, Storage};
use neha_space::home::Home;
use neha_space::identity::{MAX_DISPLAY_NAME_CHARS, SessionClient};
use neha_space::proxy::ProxyConfig;
use neha_space::server::ServerError;
use neha_space::space_backend::{SpaceBackend, SpaceBackendError, SqliteSpaceBackend};

pub(crate) use control_plane::{ControlPlane, HostOriginKind};
pub(crate) use neha_space::transport::SharedTransport;
pub(crate) use runtime::SpaceRuntime;
pub use runtime::local_domain;

pub use credits::{
    AdminBillingConfigPatch, AdminComputerUsageRow, AdminCreditAdjustmentResponse,
    AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage, AdminModelUsageRow,
    AdminSpaceCreditDetail, AdminSpaceCreditRow, AdminSpaceUsageRow, AdminUsageSummary,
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
    AuthenticatorSetup, BillingConfigResponse, BrowserConnectPolled, BrowserConnectStart,
    BrowserConnectStarted, ConnectPairResponse, ConnectPairState, CreatedInvitation,
    CreatedSpaceInvitation, CreatedSpaceResponse, DeploymentConfig, DeviceApprovalResponse,
    EmailChangeResponse, HostMe, HostSpaceMemberView, HostSpaceMembersResponse,
    InvitationsResponse, MailTestResponse, SessionView, SpaceInvitationComplete,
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
    /// The external HTTPS origin a Local Space also serves, when its operator
    /// put a trusted TLS proxy in front of it. Always `None` for Hosted
    /// deployments, whose `origin` already is their public origin.
    pub external_origin: Option<String>,
    /// The built browser client directory.
    pub ui: Option<PathBuf>,
    /// Whether this process serves a multi-Space deployment.
    pub multi_space: bool,
    /// The worker Supervisor settings, when Hosted Computers run in workers.
    pub worker_config: Option<neha_space::workers::WorkerConfig>,
    /// The optional transport that delivers Account email.
    pub mailer: Option<Mailer>,
}

/// How one deployment delivers Account email.
#[derive(Clone, Debug)]
pub enum MailTransport {
    /// One HTTPS endpoint that accepts the JSON message body.
    Http {
        /// The gateway URL that accepts a JSON POST.
        url: String,
        /// The optional Bearer token for the gateway.
        token: Option<String>,
    },
    /// One standard SMTP relay.
    Smtp(SmtpUrl),
}

/// The HTTP gateway or SMTP relay that delivers Account email.
#[derive(Clone, Debug)]
pub struct Mailer {
    /// Where the rendered message goes.
    pub transport: MailTransport,
    /// The From address every message carries.
    pub from: String,
}

pub use neha_host_api::{AdmissionSettings, SpaceInvitationInfo};

impl Mailer {
    /// Builds one mailer from its transport and From address.
    pub fn new(transport: MailTransport, from: impl Into<String>) -> Self {
        Self {
            transport,
            from: from.into(),
        }
    }

    /// Builds one HTTP-gateway mailer.
    pub fn http(url: impl Into<String>, token: Option<String>, from: impl Into<String>) -> Self {
        Self::new(
            MailTransport::Http {
                url: url.into(),
                token,
            },
            from,
        )
    }

    /// Checks the From address this transport will actually send with.
    ///
    /// Startup calls this before the listener binds, so a misconfigured From
    /// is reported as a configuration error rather than a bind failure.
    pub fn validate(&self) -> Result<(), String> {
        let invalid = || "the email From address is not valid".to_owned();
        match &self.transport {
            MailTransport::Http { .. } => {
                if self.from.is_empty()
                    || self
                        .from
                        .chars()
                        .any(|character| matches!(character, '\r' | '\n'))
                {
                    return Err(invalid());
                }
                Ok(())
            }
            MailTransport::Smtp(_) => mail::smtp_from(&self.from)
                .map(|_| ())
                .map_err(|_| invalid()),
        }
    }

    /// The secret no log line or Operator answer may carry: the HTTP gateway
    /// Bearer token, or the SMTP relay password.
    pub(crate) fn secret(&self) -> Option<&str> {
        match &self.transport {
            MailTransport::Http { token, .. } => token.as_deref(),
            MailTransport::Smtp(relay) => relay.password.as_deref(),
        }
    }
}

/// One parsed `smtp://` or `smtps://` relay.
#[derive(Clone)]
pub struct SmtpUrl {
    /// How the connection is secured.
    pub scheme: SmtpScheme,
    /// The relay host, lowercased.
    pub host: String,
    /// The relay port.
    pub port: u16,
    /// The username from the URL userinfo, percent-decoded.
    pub username: Option<String>,
    /// The password from the URL userinfo, percent-decoded.
    pub password: Option<String>,
}

/// How an SMTP relay connection is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpScheme {
    /// TLS from the first byte, as `smtps://` and port 465 speak.
    ImplicitTls,
    /// Plaintext first, then a required STARTTLS upgrade, as `smtp://` and
    /// port 587 speak.
    StartTls,
    /// No TLS at all, accepted only for a loopback relay.
    Plaintext,
}

/// The default port of an implicit-TLS relay.
const SMTP_IMPLICIT_TLS_PORT: u16 = 465;
/// The default port of a STARTTLS relay.
const SMTP_STARTTLS_PORT: u16 = 587;

impl SmtpUrl {
    /// Parses one `smtp://` or `smtps://` relay URL.
    ///
    /// `smtps://` is implicit TLS; `smtp://` requires STARTTLS, except on a
    /// loopback host where plaintext is allowed for local testing.
    /// Credentials are percent-decoded from the URL userinfo. The returned
    /// error names no part of the URL: its userinfo may carry a password.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let url = reqwest::Url::parse(raw)
            .map_err(|error| format!("the SMTP URL is not a URL: {error}"))?;
        let scheme = match url.scheme() {
            "smtps" => SmtpScheme::ImplicitTls,
            "smtp" => SmtpScheme::StartTls,
            _ => return Err("the SMTP URL must be an smtp or smtps URL".to_owned()),
        };
        let host = url
            .host_str()
            .ok_or_else(|| "the SMTP URL has no host".to_owned())?
            .to_ascii_lowercase();
        // A bracketed IPv6 literal is stored bare so the relay client can use
        // it as a connect target.
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .map(str::to_owned)
            .unwrap_or(host);
        let port = url.port().unwrap_or(match scheme {
            SmtpScheme::ImplicitTls => SMTP_IMPLICIT_TLS_PORT,
            _ => SMTP_STARTTLS_PORT,
        });
        // A loopback relay may keep a plaintext SMTP connection for local
        // testing; every other host must upgrade before it sees anything.
        let scheme = match scheme {
            SmtpScheme::StartTls if loopback_relay_host(&host) => SmtpScheme::Plaintext,
            scheme => scheme,
        };
        Ok(Self {
            scheme,
            host,
            port,
            username: decoded_userinfo(Some(url.username())),
            password: decoded_userinfo(url.password()),
        })
    }
}

impl std::fmt::Debug for SmtpUrl {
    /// Hides the URL and the password: a relay URL may be a credential.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SmtpUrl")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username.as_ref().map(|_| "[set]"))
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// Whether a relay host is this machine, the only place a plaintext SMTP
/// connection is accepted.
fn loopback_relay_host(host: &str) -> bool {
    if host == "localhost" {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Decodes the percent-encoded userinfo the URL parser keeps encoded.
fn decoded_userinfo(value: Option<&str>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(percent_decode)
}

/// Decodes `%XX` escapes, leaving every byte it cannot decode as it is.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).copied().and_then(hex_value),
                bytes.get(index + 2).copied().and_then(hex_value),
            )
        {
            decoded.push(high * 16 + low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// One hex digit's value, if the byte is one.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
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

/// The outcome of requesting an Account email change.
#[derive(Clone, Debug)]
pub(crate) enum EmailChangeOutcome {
    /// The Deployment sent a six-digit code to the new address and changed
    /// nothing yet.
    CodeSent,
    /// The Deployment cannot deliver email, so it changed the address at once.
    Changed(HostAccount),
}

/// A running multi-Space deployment.
pub struct RunningHosting {
    /// The address the listener bound.
    pub addr: SocketAddr,
    hosting: Arc<DeploymentRuntime>,
    task: JoinHandle<()>,
    maintenance: JoinHandle<()>,
    /// The one-time setup URL, before the first Account exists.
    setup_url: Option<String>,
    #[cfg(feature = "postgres")]
    cluster_task: Option<JoinHandle<()>>,
}

/// One Deployment's live Space runtime state.
///
/// The runtime owns the Spaces it opens, their lifecycle and coordination
/// locks, and the adapters that point into the Control Plane. The Control
/// Plane owns every Account and directory fact; the runtime asks it through
/// `self.cp` and never writes its tables directly.
pub struct DeploymentRuntime {
    /// The Control Plane this runtime serves.
    cp: Arc<ControlPlane>,
    /// Credential directories outside the deployment root that a `stdio`
    /// sandbox must deny, resolved by the caller that knows them.
    private_roots: neha_space::config::PrivateRoots,
    /// The request plane this deployment serves.
    role: Role,
    spaces: tokio::sync::Mutex<HashMap<Id, Arc<runtime::SpaceRuntime>>>,
    opening: tokio::sync::Mutex<Opening>,
    shutdowns: tokio::sync::Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    member_cleanups: MemberCleanupLocks,
    member_cleanup_tasks: tokio::sync::Mutex<HashSet<Id>>,
    restores: RestoreLocks,
    control_retries: tokio::sync::Mutex<std::collections::VecDeque<control::PendingControl>>,
    directory_syncs: SpaceLocks,
    transfer_locks: SpaceLocks,
    pending_directory_syncs: std::sync::Mutex<BTreeSet<Id>>,
    directory_drift: std::sync::Mutex<DirectoryDriftState>,
    invitation_refreshes: std::sync::Mutex<HashSet<Id>>,
    default_space_lock: tokio::sync::Mutex<()>,
    shared_transport: Arc<SharedTransport>,
    workers_disabled: bool,
    unfreeze_timeout: Duration,
    max_spaces: Option<u32>,
    gateway_url: std::sync::OnceLock<String>,
    #[cfg(feature = "postgres")]
    cluster_node: Option<Arc<neha_space::postgres::cluster::ClusterNode>>,
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    cluster_test_pool: Option<(sqlx::PgPool, sqlx::PgPool)>,
    #[cfg(any(test, feature = "test-support"))]
    default_reservation_pause: std::sync::Mutex<Option<OpenPause>>,
}

/// The historical name of the Deployment runtime.
pub type Hosting = DeploymentRuntime;

/// Runs `f` with unique access to a test Deployment's runtime fields.
///
/// The installed SpaceControl seam holds a `Weak` to the runtime, and
/// `Arc::get_mut` refuses to hand out a mutable reference while any weak
/// reference exists. Detach the seam for the closure and reinstall it after.
#[cfg(test)]
fn with_runtime_mut<R>(
    hosting: &mut Arc<DeploymentRuntime>,
    f: impl FnOnce(&mut DeploymentRuntime) -> R,
) -> R {
    let had_seam = hosting
        .cp
        .space_control
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .is_some();
    let result = f(Arc::get_mut(hosting).expect("the test Deployment is not shared yet"));
    if had_seam {
        hosting.install_space_control();
    }
    result
}

/// Runs `f` with unique access to a test Deployment's Control Plane fields.
#[cfg(test)]
fn with_control_plane_mut<R>(
    hosting: &mut Arc<DeploymentRuntime>,
    f: impl FnOnce(&mut ControlPlane) -> R,
) -> R {
    let had_seam = hosting
        .cp
        .space_control
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .is_some();
    let runtime = Arc::get_mut(hosting).expect("the test Deployment is not shared yet");
    let cp = Arc::get_mut(&mut runtime.cp).expect("the test Control Plane is not shared yet");
    let result = f(cp);
    if had_seam {
        hosting.install_space_control();
    }
    result
}

type OpeningCell = Arc<tokio::sync::OnceCell<Result<Arc<runtime::SpaceRuntime>, String>>>;
type Opening = HashMap<Id, OpeningCell>;

/// The deployment's hosting state.
type MemberCleanupLock = Arc<tokio::sync::Mutex<()>>;
type MemberCleanupLocks =
    tokio::sync::Mutex<HashMap<(Id, Id), std::sync::Weak<tokio::sync::Mutex<()>>>>;
type RestoreLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;
type SpaceLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;

#[cfg(any(test, feature = "test-support"))]
type OpenPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(any(test, feature = "test-support"))]
static OPEN_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> = std::sync::Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static DIRECTORY_SYNC_FAILURES: std::sync::Mutex<Option<HashSet<Id>>> = std::sync::Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static OFFLINE_DIRECTORY_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> =
    std::sync::Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static COLD_PROVISION_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> =
    std::sync::Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
type UnfreezePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(any(test, feature = "test-support"))]
static UNFREEZE_PAUSES: std::sync::Mutex<Option<HashMap<Id, UnfreezePause>>> =
    std::sync::Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static UNFREEZE_DONE: std::sync::Mutex<Option<HashMap<Id, Arc<tokio::sync::Notify>>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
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
#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
fn take_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .is_some_and(|mut failures| failures.get_or_insert_with(HashSet::new).remove(&id))
}

#[cfg(any(test, feature = "test-support"))]
fn has_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .and_then(|failures| failures.as_ref().map(|failures| failures.contains(&id)))
        .unwrap_or(false)
}

#[cfg(any(test, feature = "test-support"))]
fn has_offline_directory_pause(id: Id) -> bool {
    OFFLINE_DIRECTORY_PAUSES
        .lock()
        .ok()
        .and_then(|pauses| pauses.as_ref().map(|pauses| pauses.contains_key(&id)))
        .unwrap_or(false)
}

#[cfg(any(test, feature = "test-support"))]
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
#[cfg(any(test, feature = "test-support"))]
pub fn unfreeze_done_for_test(id: Id) -> Arc<tokio::sync::Notify> {
    let done = Arc::new(tokio::sync::Notify::new());
    let mut completions = UNFREEZE_DONE.lock().expect("unfreeze completion lock");
    completions
        .get_or_insert_with(HashMap::new)
        .insert(id, Arc::clone(&done));
    done
}

#[cfg(any(test, feature = "test-support"))]
fn take_unfreeze_done(id: Id) -> Option<Arc<tokio::sync::Notify>> {
    UNFREEZE_DONE.lock().ok().and_then(|mut completions| {
        completions
            .as_mut()
            .and_then(|completions| completions.remove(&id))
    })
}

#[cfg(any(test, feature = "test-support"))]
struct UnfreezeDoneGuard(Option<Arc<tokio::sync::Notify>>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for UnfreezeDoneGuard {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            done.notify_one();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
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
    Identity(#[from] neha_space::identity::IdentityError),
    /// Password hashing failed.
    #[error("{0}")]
    PasswordHash(#[from] crate::password::PasswordHashError),
    /// A file operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The Space home could not be opened.
    #[error("{0}")]
    Home(#[from] neha_space::home::HomeError),
    /// The Space record could not be read.
    #[error("{0}")]
    Store(#[from] neha_space::store::StoreError),
    /// A background task could not start.
    #[error("{0}")]
    Task(String),
    /// A Space could not be opened.
    #[error("{0}")]
    Unavailable(String),
    /// The captured Owner no longer owns the Space.
    #[error("the Space Owner moved")]
    OwnerMoved,
    /// A channel request reached the Owner but its commit outcome is unknown.
    #[error("the channel delivery outcome is unknown")]
    ChannelUnknown,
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
    /// The Authenticator code offered for an Account change is missing, wrong, or already used.
    #[error("the authenticator code is not correct")]
    InvalidAuthenticatorCode,
    /// The requested email address belongs to another Account.
    #[error("that email is already registered")]
    EmailTaken,
    /// The requested email address is already the Account's address.
    #[error("that is already your email")]
    EmailUnchanged,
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
        crate::password::hash_password("neha deployment dummy password")
            .expect("a dummy password hash")
    })
}

impl From<neha_space::error::ApiError> for HostingError {
    fn from(error: neha_space::error::ApiError) -> Self {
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
                Self::Store(neha_space::store::StoreError::Database(error))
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

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use std::collections::HashMap;
    use std::sync::Arc;

    use std::collections::HashSet;

    use neha::id::Id;

    /// Pauses the next runtime open for one Space before it activates.
    /// The first notification is reached; the second releases it.
    pub fn pause_open_for_test(
        space_id: Id,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        super::pause_open_for_test(space_id)
    }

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
        neha_space::crypto::seal(key, seed, &super::security::authenticator_aad(account))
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
