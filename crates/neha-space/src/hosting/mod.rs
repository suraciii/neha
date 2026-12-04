//! Multi-Space hosting: one deployment, one process, many Spaces.
//!
//! The hosting layer owns the root domain's Accounts, Sessions, and Space
//! directory. It opens each Space on demand and answers the hosting layer's
//! narrow authentication questions through its delegated-auth seam.
//!
//! A Space never reads this layer's database. A hosting layer never reads a
//! Space's record, Vault, or File bytes.

pub mod address;
mod routes;
mod store;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::HOST;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit as _, Mac as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::time::Timestamp;
use serde::Serialize;
use serde_json::json;
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tower::ServiceExt as _;

use crate::home::Home;
use crate::identity::MAX_DISPLAY_NAME_CHARS;
use crate::proxy::TrustedProxies;
use crate::server::{DelegatedAuth, DelegatedIdentity, DelegatedSignIn, ServerError, SpaceServer};

pub use store::{
    DATABASE_FILE as HOST_DATABASE_FILE, HostAccount, HostError, HostInvitation, HostSession,
    HostSpace, HostSpaceInvitation, HostSpaceMember, HostStore,
    SCHEMA_VERSION as HOST_SCHEMA_VERSION, SpaceLeave,
};

use address::validate;

/// Returns the `host[:port]` authority of one public origin.
fn public_authority(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Whether this process is a multi-Space deployment.
///
/// A hosting process never runs a tenant's local subprocess MCP server: only
/// remote HTTP servers are allowed.
static MULTI_SPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Returns whether this process hosts more than one Space.
#[must_use]
pub fn is_multi_space() -> bool {
    MULTI_SPACE.load(std::sync::atomic::Ordering::Relaxed)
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
/// How long one email verification or password-reset code lives.
const EMAIL_CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// The self-test mode's answer to a password-reset request.
const EMAIL_UNCONFIGURED: &str = "email delivery is not configured";
/// The file the first Operator's token waits in.
const OPERATOR_TOKEN_FILE: &str = "operator-token";

/// The deployment's hosting configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// The deployment's data root: `host/` and `spaces/` live here.
    pub root: PathBuf,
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
#[derive(Clone, Debug, Serialize)]
pub struct SpaceInvitationInfo {
    /// The Space's readable name.
    pub space_name: String,
    /// The Space's subdomain prefix.
    pub space_address: String,
    /// The inviting Owner's display name.
    pub inviter: String,
    /// The role the invitation grants.
    pub role: &'static str,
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
}

/// A running multi-Space deployment.
pub struct RunningHosting {
    /// The address the listener bound.
    pub addr: SocketAddr,
    hosting: Arc<Hosting>,
    task: JoinHandle<()>,
    maintenance: JoinHandle<()>,
}

/// The deployment's hosting state.
type MemberCleanupLock = Arc<tokio::sync::Mutex<()>>;
type MemberCleanupLocks =
    tokio::sync::Mutex<HashMap<(Id, Id), std::sync::Weak<tokio::sync::Mutex<()>>>>;
type RestoreLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;

pub struct Hosting {
    config: Config,
    store: HostStore,
    key: [u8; 32],
    spaces: tokio::sync::Mutex<HashMap<Id, Arc<SpaceRuntime>>>,
    opening: tokio::sync::Mutex<Opening>,
    shutdowns: tokio::sync::Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    member_cleanups: MemberCleanupLocks,
    member_cleanup_tasks: tokio::sync::Mutex<HashSet<Id>>,
    restores: RestoreLocks,
    login_failures: tokio::sync::Mutex<HashMap<String, Vec<Instant>>>,
    code_requests: tokio::sync::Mutex<HashMap<String, Vec<Instant>>>,
    trusted_proxies: Option<TrustedProxies>,
    password_work: Arc<tokio::sync::Semaphore>,
    mail_http: reqwest::Client,
    max_spaces: Option<u32>,
}

type OpeningCell = Arc<tokio::sync::OnceCell<Result<Arc<SpaceRuntime>, String>>>;
type Opening = HashMap<Id, OpeningCell>;

#[cfg(feature = "test-support")]
type OpenPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(feature = "test-support")]
static OPEN_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenPause>>> = std::sync::Mutex::new(None);

struct SpaceRuntime {
    server: Arc<SpaceServer>,
    router: Router,
    tasks: Vec<JoinHandle<()>>,
}

impl SpaceRuntime {
    fn router(&self) -> Router {
        self.router.clone()
    }
}

impl Drop for SpaceRuntime {
    fn drop(&mut self) {
        self.server.close();
        for task in &self.tasks {
            task.abort();
        }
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
    /// Returns the base domain the deployment serves.
    #[must_use]
    pub fn domain(&self) -> &str {
        self.hosting.domain()
    }

    /// Stops the listener and every Space this deployment opened.
    pub async fn shutdown(self) {
        self.task.abort();
        self.maintenance.abort();
        for (_, space) in self.hosting.spaces.lock().await.drain() {
            drop(space);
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
    /// Opens the hosting state and serves it on `listener`.
    pub async fn start(
        mut config: Config,
        listener: TcpListener,
    ) -> Result<RunningHosting, HostingError> {
        if config.multi_space {
            MULTI_SPACE.store(true, std::sync::atomic::Ordering::Relaxed);
        }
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
        if std::env::var_os("NEHA_MASTER_KEY").is_some() {
            return Err(HostingError::Message(
                "a multi-Space deployment keeps one master key per Space and refuses the shared NEHA_MASTER_KEY".to_owned(),
            ));
        }
        config.origin = origin.origin().ascii_serialization();
        let addr = listener.local_addr()?;
        let origin_host = origin.host_str().unwrap_or_default();
        if !origin_host.eq_ignore_ascii_case(&config.domain) {
            return Err(HostingError::Message(
                "the deployment origin's host must be the deployment domain".to_owned(),
            ));
        }
        if origin.scheme() == "http"
            && (!addr.ip().is_loopback()
                || !(origin_host.eq_ignore_ascii_case("localhost")
                    || origin_host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|address| address.is_loopback())))
        {
            return Err(HostingError::Message(
                "an http deployment origin is only for a loopback development listener".to_owned(),
            ));
        }
        let store = HostStore::open(&config.root).await?;
        let key = load_or_create_key(&config.root)?;
        let mail_http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let trusted_proxies = TrustedProxies::from_env().map_err(HostingError::Message)?;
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
        let hosting = Arc::new(Self {
            config,
            store,
            key,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            login_failures: tokio::sync::Mutex::new(HashMap::new()),
            code_requests: tokio::sync::Mutex::new(HashMap::new()),
            trusted_proxies,
            password_work: Arc::new(tokio::sync::Semaphore::new(4)),
            mail_http,
            max_spaces,
        });
        hosting.prepare_operator_token().await?;
        hosting.reconcile_spaces().await?;
        if let Err(error) = hosting.retry_pending_member_cleanups().await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.member_cleanup_retry_failed",
                error = %error,
                "pending Member cleanups will be retried"
            );
        }
        let router = hosting.deployment_router();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        let maintenance_hosting = Arc::downgrade(&hosting);
        let maintenance = tokio::spawn(async move {
            loop {
                let Some(hosting) = maintenance_hosting.upgrade() else {
                    break;
                };
                if let Err(error) = hosting.retry_pending_member_cleanups().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.member_cleanup_retry_failed",
                        error = %error,
                        "pending Member cleanups will be retried"
                    );
                }
                if let Err(error) = hosting.purge_expired_spaces().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.purge_failed",
                        error = %error,
                        "expired Spaces could not be purged"
                    );
                }
                drop(hosting);
                tokio::time::sleep(SPACE_PURGE_INTERVAL).await;
            }
        });

        Ok(RunningHosting {
            addr,
            hosting,
            task,
            maintenance,
        })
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

    /// Returns the Space's origin from its address.
    #[must_use]
    pub fn space_origin(&self, address: &str) -> String {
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
        self.store.has_accounts().await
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

    /// Creates one Space and its owner Membership.
    pub async fn create_space(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(HostingError::Message(
                "a Space name is 1 to 64 characters".to_owned(),
            ));
        }
        let address = match address {
            Some(address) => validate(address).map_err(HostingError::Message)?,
            None => {
                let known = self.store.addresses().await?;
                address::suggest(name, |candidate| {
                    known.iter().any(|address| address == candidate)
                })
            }
        };
        let id = Id::new();
        let space = self
            .store
            .reserve_space(
                id,
                &address,
                name,
                owner.id,
                owner.space_quota,
                self.max_spaces,
            )
            .await?;
        let path = self.space_path(id);
        let existed = path.exists();
        match self.open_space(&space).await {
            Ok(runtime) => {
                let mut spaces = self.spaces.lock().await;
                if let Err(error) = self.store.activate_space(id).await {
                    drop(spaces);
                    let _ = self.store.forget_space(id).await;
                    if !existed {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                    return Err(error.into());
                }
                spaces.insert(id, runtime);
                let mut space = space;
                space.status = "active".to_owned();
                Ok(space)
            }
            Err(error) => {
                let _ = self.store.forget_space(id).await;
                if !existed {
                    let _ = std::fs::remove_dir_all(&path);
                }
                Err(error)
            }
        }
    }

    /// Renames one Space the account owns.
    pub async fn rename_space(
        &self,
        account: &HostAccount,
        id: Id,
        name: &str,
    ) -> Result<(), HostingError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(HostingError::Message(
                "a Space name is 1 to 64 characters".to_owned(),
            ));
        }
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id {
            return Err(HostingError::Message("no such Space".to_owned()));
        }
        self.store.rename_space(id, name).await?;
        Ok(())
    }

    /// Deletes one Space its Owner owns, then stops its runtime and workers.
    pub async fn delete_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
        confirm_name: &str,
    ) -> Result<HostSpace, HostingError> {
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id {
            return Err(HostingError::NotFound("no such Space"));
        }
        if confirm_name.is_empty() {
            return Err(HostingError::ConfirmationMismatch);
        }
        let lifecycle = self.restore_lifecycle_lock(id).await;
        let _lifecycle = lifecycle.lock().await;

        let deleted = self
            .store
            .delete_space(id, confirm_name, Timestamp::now().as_microseconds())
            .await?;
        self.stop_space_runtime(id).await;
        if let Err(error) = self.stop_space_workers(id).await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.delete_workers_failed",
                space = %id,
                error = %error,
                "a deleted Space could not stop every worker; their cleanup will be retried"
            );
        }
        Ok(deleted)
    }

    /// Restores a retained deleted Space without starting its runtime.
    ///
    /// Serializing restores per Space prevents a late second cleanup from
    /// deleting credentials issued after the first restore. Old credentials
    /// are cleared before the row becomes active, so every cleanup failure
    /// leaves the Space deleted and safe to retry.
    pub async fn restore_deleted_space(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
    ) -> Result<HostSpace, HostingError> {
        Self::require_operator(operator, "only an Operator can restore Spaces")?;
        let restoring = self.restore_lifecycle_lock(id).await;
        let _restoring = restoring.lock().await;

        let now = Timestamp::now().as_microseconds();
        let retention = i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
        self.store
            .space(id)
            .await?
            .filter(|space| {
                space.status == "deleted"
                    && space
                        .deleted_at
                        .is_some_and(|at| at > now.saturating_sub(retention))
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        let path = self.space_path(id);
        let metadata = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| HostingError::NotFound("the deleted Space directory is unavailable"))?;
        if !metadata.file_type().is_dir() {
            return Err(HostingError::NotFound(
                "the deleted Space directory is unavailable",
            ));
        }
        let unavailable = || HostingError::NotFound("the deleted Space directory is unavailable");
        let root = tokio::fs::canonicalize(&self.config.root)
            .await
            .map_err(|_| unavailable())?;
        let spaces_root = tokio::fs::canonicalize(self.config.root.join("spaces"))
            .await
            .map_err(|_| unavailable())?;
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .map_err(|_| unavailable())?;
        if spaces_root.parent() != Some(root.as_path())
            || canonical != spaces_root.join(id.to_string())
        {
            return Err(unavailable());
        }

        self.stop_space_runtime(id).await;
        let cleanup = async {
            if self.stop_space_workers(id).await.is_err() {
                return Err(HostingError::RestoreIncomplete);
            }
            let current = path.join("db/neha.sqlite3");
            let legacy = path.join("db/neha-1.sqlite3");
            if !current.is_file() && !legacy.is_file() {
                return Err(HostingError::RestoreIncomplete);
            }
            crate::deployment::invalidate_restored_credentials(&path).await?;
            Self::remove_worker_tokens(&path).await?;
            Ok::<(), HostingError>(())
        }
        .await;
        if let Err(error) = cleanup {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.restore_credentials_failed",
                space = %id,
                error = %error,
                "the Space remains deleted; restoring can be retried"
            );
            return Err(HostingError::RestoreIncomplete);
        }
        let restored = self
            .store
            .restore_deleted_space(id)
            .await
            .map_err(|error| {
                if matches!(error, HostError::SpaceNotFound) {
                    HostingError::NotFound("no such Space")
                } else {
                    HostingError::RestoreIncomplete
                }
            })?;
        Ok(restored)
    }

    /// Releases a purged Space's address reservation for a new Space.
    pub async fn release_sealed_address(
        &self,
        operator: &HostAccount,
        address: &str,
    ) -> Result<(), HostingError> {
        Self::require_operator(operator, "only an Operator can release Space addresses")?;
        let address = validate(address).map_err(HostingError::Message)?;
        if self.store.release_sealed_address(&address).await? {
            Ok(())
        } else {
            Err(HostingError::NotFound("no such reserved Space address"))
        }
    }

    /// Lets a non-Owner Member leave one Space and disposes of that Space's
    /// copy of the Member's resources. The root Account and its other Spaces
    /// stay signed in.
    pub async fn leave_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
    ) -> Result<(), HostingError> {
        // Validate before taking or creating a per-Space cleanup lock, so
        // arbitrary Space identifiers cannot grow the lock table.
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id == account.id {
            return Err(HostingError::Host(HostError::SpaceOwnerCannotLeave));
        }
        if !self.store.space_membership_exists(id, account.id).await? {
            return Err(HostingError::NotFound("no such Space"));
        }
        self.depart_member(id, account.id, true).await
    }

    /// Removes one active Member from a Space its Owner owns. The root Account
    /// and its Memberships in every other Space stay signed in.
    pub async fn remove_space_member(
        self: &Arc<Self>,
        owner: &HostAccount,
        id: Id,
        target_id: Id,
    ) -> Result<(), HostingError> {
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != owner.id {
            return Err(HostingError::NotFound("no such Space"));
        }
        if target_id == space.owner_account_id {
            return Err(HostingError::Forbidden("the Space Owner cannot be removed"));
        }
        self.depart_member(id, target_id, false).await
    }

    /// Returns the active Members of a Space, but only to its Owner.
    pub async fn space_members(
        &self,
        owner: &HostAccount,
        id: Id,
    ) -> Result<Vec<HostSpaceMember>, HostingError> {
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != owner.id {
            return Err(HostingError::NotFound("no such Space"));
        }
        self.store.space_members(id).await.map_err(Into::into)
    }

    /// Returns the lifecycle lock for one Membership, dropping entries no
    /// caller holds so arbitrary identifiers cannot grow the table.
    async fn member_lifecycle_lock(&self, space_id: Id, account_id: Id) -> MemberCleanupLock {
        let mut locks = self.member_cleanups.lock().await;
        if let Some(lock) = locks
            .get(&(space_id, account_id))
            .and_then(std::sync::Weak::upgrade)
        {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert((space_id, account_id), Arc::downgrade(&lock));
        lock
    }

    /// Serializes restores of one Space without retaining arbitrary identifiers.
    async fn restore_lifecycle_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.restores.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    /// Commits one Membership departure, then disposes of its Space-local
    /// resources. Self-leave and Owner removal differ only in authorization and
    /// repeat semantics; both use the same lifecycle lock and cleanup retry.
    async fn depart_member(
        self: &Arc<Self>,
        space_id: Id,
        target_id: Id,
        self_leave: bool,
    ) -> Result<(), HostingError> {
        let cleanup_lock = self.member_lifecycle_lock(space_id, target_id).await;
        let _cleanup = cleanup_lock.lock().await;
        let leave = if self_leave {
            self.store.leave_space(space_id, target_id).await?
        } else {
            self.store.remove_space_member(space_id, target_id).await?
        };
        if leave.cleaned {
            return Ok(());
        }
        // A frozen Space must not start Workers, Standing Work, or Run
        // recovery just to dispose of a Member. Its host credentials are
        // already gone; the Space-side cleanup stays pending until restore.
        if leave.space.status == "disabled" {
            return Err(departure_cleanup_pending(self_leave));
        }
        let runtime = match self.open_runtime(&leave.space.address).await {
            Ok(runtime) => runtime,
            Err(error) => {
                let event = if self_leave {
                    "hosting.space.leave_cleanup_pending"
                } else {
                    "hosting.space.remove_cleanup_pending"
                };
                tracing::warn!(
                    target: "neha::hosting",
                    event,
                    space = %space_id,
                    account = %target_id,
                    error = %error,
                    "the Member departed; Space cleanup will be retried"
                );
                return Err(departure_cleanup_pending(self_leave));
            }
        };
        if let Err(error) = self
            .cleanup_space_member(space_id, target_id, leave.generation, &runtime)
            .await
        {
            let event = if self_leave {
                "hosting.space.leave_cleanup_pending"
            } else {
                "hosting.space.remove_cleanup_pending"
            };
            tracing::warn!(
                target: "neha::hosting",
                event,
                space = %space_id,
                account = %target_id,
                error = %error,
                "the Member left; Space cleanup will be retried"
            );
            return Err(departure_cleanup_pending(self_leave));
        }
        Ok(())
    }

    /// Disposes of one left Membership in an already-open Space.
    async fn cleanup_space_member(
        self: &Arc<Self>,
        space_id: Id,
        account_id: Id,
        generation: i64,
        runtime: &Arc<SpaceRuntime>,
    ) -> Result<(), HostingError> {
        // A delayed retry must never clean up a newer Membership created
        // after this generation finished or was replaced by a re-invitation.
        if self
            .store
            .pending_member_cleanup_generation(space_id, account_id)
            .await?
            != Some(generation)
        {
            return Ok(());
        }
        let subject = self.subject(space_id, account_id);
        let local = runtime
            .server
            .identity
            .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
            .await
            .map_err(HostingError::Identity)?;
        if let Some(local) = local {
            let push_pending = runtime
                .server
                .end_delegated_sessions(local.id)
                .await
                .map_err(|error| HostingError::Unavailable(error.to_string()))?;
            runtime
                .server
                .remove_delegated_member(&subject, generation)
                .await
                .map_err(|error| HostingError::Unavailable(error.to_string()))?;
            if push_pending {
                return Err(HostingError::CleanupPending);
            }
        }
        self.store
            .complete_space_member_cleanup(space_id, account_id)
            .await?;
        Ok(())
    }

    /// Finishes the self-leaves that committed while a Space was disabled.
    async fn cleanup_pending_members(
        self: &Arc<Self>,
        space_id: Id,
        runtime: &Arc<SpaceRuntime>,
    ) -> Result<(), HostingError> {
        for (account_id, generation) in self.store.pending_space_member_cleanups(space_id).await? {
            let cleanup_lock = self.member_lifecycle_lock(space_id, account_id).await;
            let _cleanup = cleanup_lock.lock().await;
            if let Err(error) = self
                .cleanup_space_member(space_id, account_id, generation, runtime)
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    account = %account_id,
                    error = %error,
                    "a Member cleanup is still pending; other cleanups continue"
                );
            }
        }
        Ok(())
    }

    /// Retries every Space-side Member cleanup that previously failed.
    pub(crate) async fn retry_pending_member_cleanups(
        self: &Arc<Self>,
    ) -> Result<(), HostingError> {
        for space_id in self.store.spaces_with_pending_member_cleanups().await? {
            let Some(space) = self.store.space(space_id).await? else {
                continue;
            };
            if space.status != "active" || space.deleted_at.is_some() {
                continue;
            }
            let runtime = match self.open_runtime(&space.address).await {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.member_cleanup_retry_failed",
                        space = %space_id,
                        error = %error,
                        "a Member cleanup is still pending"
                    );
                    continue;
                }
            };
            if let Err(error) = self.cleanup_pending_members(space_id, &runtime).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    error = %error,
                    "a Member cleanup is still pending"
                );
            }
        }
        Ok(())
    }

    /// Makes a one-time handoff URL for one Space.
    pub async fn enter_space(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
    ) -> Result<String, HostingError> {
        self.enter_space_named(account, session, id, None).await
    }

    /// Enters a Space, optionally with the local name the caller chose.
    pub async fn enter_space_named(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
        local_name: Option<&str>,
    ) -> Result<String, HostingError> {
        let space = self
            .store
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.deleted_at.is_some() || space.status != "active" {
            return Err(HostingError::NotFound("no such Space"));
        }
        let lifecycle_lock = self.member_lifecycle_lock(space.id, account.id).await;
        let _lifecycle = lifecycle_lock.lock().await;
        let Some(role) = self.store.space_membership(space.id, account.id).await? else {
            return Err(HostingError::NotFound("no such Space"));
        };
        let runtime = self.space(&space.address).await.map_err(|status| {
            if status == StatusCode::NOT_FOUND {
                HostingError::NotFound("no such Space")
            } else {
                HostingError::Unavailable("the Space could not be opened".to_owned())
            }
        })?;
        // Leave uses the same lifecycle lock. Recheck after the potentially
        // slow open so provisioning can never cross a committed leave.
        if self
            .store
            .space_membership(space.id, account.id)
            .await?
            .as_deref()
            != Some(role.as_str())
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        let display_name = local_name.unwrap_or(account.display_name.as_str());
        if role == "owner" {
            runtime
                .server
                .provision_delegated_owner(&self.subject(space.id, account.id), display_name)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
        } else {
            self.provision_space_member(&runtime, space.id, account.id, display_name)
                .await?;
        }
        let code = store::random_token();
        let hash = store::hash_token(&code);
        let expires = Timestamp::now().as_microseconds()
            + i64::try_from(HANDOFF_TTL.as_micros()).unwrap_or(120_000_000);
        self.store
            .create_handoff(&hash, id, account.id, session.id, expires)
            .await?;

        Ok(format!(
            "{}/__auth?code={code}",
            self.space_origin(&space.address)
        ))
    }

    /// Creates one invitation to join an owned Space.
    pub async fn create_space_invitation(
        &self,
        account: &HostAccount,
        space_id: Id,
    ) -> Result<(String, HostSpaceInvitation), HostingError> {
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id || space.status != "active" {
            return Err(HostingError::NotFound("no such Space"));
        }
        let (token, invitation) = self
            .store
            .create_space_invitation(account.id, space_id, SPACE_INVITATION_TTL)
            .await?;
        Ok((
            format!("{}/space-invite#{token}", self.config.origin),
            invitation,
        ))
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
            role: "member",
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
                return Err(HostingError::Message(
                    "a display name is 1 to 64 characters".to_owned(),
                ));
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
            let runtime = self.space(&space.address).await.map_err(|status| {
                if status == StatusCode::NOT_FOUND {
                    HostingError::NotFound("no such Space")
                } else {
                    HostingError::Unavailable("the Space could not be opened".to_owned())
                }
            })?;
            let _ = runtime;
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
        email: &str,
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
        let email = store::normalize_email(email)?;
        HostStore::validate_signup(&email, display_name)?;
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::Message(
                "a password is at least 8 characters".to_owned(),
            ));
        }
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Message(
                    "a display name is 1 to 64 characters".to_owned(),
                ));
            }
            name => name,
        };
        let now = Timestamp::now().as_microseconds();
        if invitation.expires_at <= now {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        let space = self
            .store
            .space(invitation.space_id)
            .await?
            .filter(|space| space.status == "active")
            .ok_or(HostError::Invitation("the Space is no longer available"))?;
        if invitation.used_at.is_some() {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        if self.store.account_by_email(&email).await?.is_some() {
            return Err(HostError::AccountExists.into());
        }
        let require_code = self.verification_required();
        let purpose = store::space_invitation_code_purpose(invitation.id);
        if require_code
            && !self
                .store
                .check_email_code(&purpose, &email, code.unwrap_or_default())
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
        let (account, session, space_id) = self
            .store
            .register_space_account(
                token,
                &email,
                display_name,
                &hash,
                &session_hash,
                code,
                require_code,
            )
            .await?;
        let result = async {
            let runtime = self.space(&space.address).await.map_err(|status| {
                if status == StatusCode::NOT_FOUND {
                    HostingError::NotFound("no such Space")
                } else {
                    HostingError::Unavailable("the Space could not be opened".to_owned())
                }
            })?;
            let _ = runtime;
            self.enter_space_named(&account, &session, space_id, local_name)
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
            Err(error) => Err(error),
        }
    }

    /// Creates the local Member for one host Account, translating the only
    /// expected conflict into an actionable name-taken refusal.
    async fn provision_space_member(
        &self,
        runtime: &SpaceRuntime,
        space_id: Id,
        account_id: Id,
        display_name: &str,
    ) -> Result<(), HostingError> {
        runtime
            .server
            .provision_delegated_member(&self.subject(space_id, account_id), display_name)
            .await
            .map(|_| ())
            .map_err(|error| {
                if error.code() == ErrorCode::Conflict {
                    HostingError::SpaceNameTaken
                } else {
                    HostingError::Unavailable(format!(
                        "the Space member could not be provisioned: {error}"
                    ))
                }
            })
    }

    /// Returns the local path of a Space.
    pub fn space_path(&self, id: Id) -> PathBuf {
        self.config.root.join("spaces").join(id.to_string())
    }

    /// Retries worker cleanup for deleted Spaces, then purges those whose
    /// cold-retention period ended. Address reservations deliberately survive
    /// the purge.
    pub async fn purge_expired_spaces(&self) -> Result<Vec<(Id, String)>, HostingError> {
        let now = Timestamp::now().as_microseconds();
        let before =
            now.saturating_sub(i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX));
        let mut failed_workers = HashSet::new();
        for space in self.store.spaces_by_status("deleted").await? {
            let lifecycle = self.restore_lifecycle_lock(space.id).await;
            let _lifecycle = lifecycle.lock().await;
            if self
                .store
                .space(space.id)
                .await?
                .is_none_or(|current| current.status != "deleted")
            {
                continue;
            }
            if let Err(error) = self.stop_space_workers(space.id).await {
                failed_workers.insert(space.id);
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_workers_failed",
                    space = %space.id,
                    error = %error,
                    "a deleted Space could not stop every worker; their cleanup will be retried"
                );
            }
        }
        let candidates = self.store.purge_deleted_spaces(before).await?;
        let mut purged = Vec::with_capacity(candidates.len());
        for (id, address) in candidates {
            if failed_workers.contains(&id) {
                continue;
            }
            let lifecycle = self.restore_lifecycle_lock(id).await;
            let _lifecycle = lifecycle.lock().await;
            if self
                .store
                .space(id)
                .await?
                .is_none_or(|current| current.status != "deleted")
            {
                continue;
            }
            if let Err(error) = self.remove_space_directory(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_directory_failed",
                    space = %id,
                    path = %self.space_path(id).display(),
                    error = %error,
                    "a purged Space directory could not be removed; its row was retained"
                );
                continue;
            }
            if let Err(error) = self.store.delete_space_row(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_row_failed",
                    space = %id,
                    error = %error,
                    "a purged Space row could not be deleted; it will be retried"
                );
                continue;
            }
            purged.push((id, address));
        }
        Ok(purged)
    }

    /// Removes Worker tokens only after their Space database credentials are
    /// gone. Missing Worker state is already in the requested state.
    async fn remove_worker_tokens(path: &Path) -> Result<(), HostingError> {
        let state = path.join("state");
        match tokio::fs::symlink_metadata(&state).await {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(HostingError::Message(
                    "the deleted Space Worker state is unavailable".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let directory = state.join("workers");
        let metadata = match tokio::fs::symlink_metadata(&directory).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if !metadata.file_type().is_dir() {
            return Err(HostingError::Message(
                "the deleted Space Worker state is unavailable".to_owned(),
            ));
        }
        let mut entries = tokio::fs::read_dir(&directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "token")
            {
                tokio::fs::remove_file(path).await?;
            }
        }
        Ok(())
    }

    /// Removes one cold Space directory without following a symlink outside the
    /// Spaces root. A missing directory is already in the requested state.
    async fn remove_space_directory(&self, id: Id) -> Result<(), HostingError> {
        let spaces_root = self.config.root.join("spaces");
        let path = self.space_path(id);
        if path.parent() != Some(spaces_root.as_path()) {
            return Err(HostingError::Message(
                "the Space directory is outside the Spaces root".to_owned(),
            ));
        }
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() {
            return Err(HostingError::Message(
                "the Space directory is a symlink".to_owned(),
            ));
        }
        let root = tokio::fs::canonicalize(&self.config.root).await?;
        let spaces_root = tokio::fs::canonicalize(&spaces_root).await?;
        let canonical = tokio::fs::canonicalize(&path).await?;
        if spaces_root.parent() != Some(root.as_path())
            || canonical != spaces_root.join(id.to_string())
        {
            return Err(HostingError::Message(
                "the Space directory resolves outside the Spaces root".to_owned(),
            ));
        }
        tokio::fs::remove_dir_all(&path).await?;
        Ok(())
    }

    /// Removes a Space from the serving maps and stops its runtime.
    async fn stop_space_runtime(&self, id: Id) {
        // Freeze and delete both stop one Space; the second waits for the
        // first, so neither can answer while the other still has an open in
        // flight.
        let stopping = {
            let mut shutdowns = self.shutdowns.lock().await;
            Arc::clone(
                shutdowns
                    .entry(id)
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        let _stopping = stopping.lock().await;
        // An open may already own the OnceCell. Waiting for it here means no
        // later initializer can start Runs after the delete answer.
        let opening = self.opening.lock().await.remove(&id);
        if let Some(cell) = opening
            && let Ok(runtime) = cell
                .get_or_init(|| async {
                    Err::<Arc<SpaceRuntime>, String>("the Space was deleted".to_owned())
                })
                .await
        {
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            let _ = Self::park_workers(runtime).await;
        }
        let runtime = self.spaces.lock().await.remove(&id);
        if let Some(runtime) = runtime {
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            let _ = Self::park_workers(&runtime).await;
        }
    }

    /// Stops every worker that belongs to one deleted Space.
    async fn stop_space_workers(&self, id: Id) -> Result<(), String> {
        let Some(config) = &self.config.worker_config else {
            return Ok(());
        };
        crate::workers::stop_space_workers(config, &id.to_string()).await
    }

    async fn open_space(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, HostingError> {
        let home = Home::resolve(self.space_path(space.id))?;
        let public_url = self.space_origin(&space.address);
        let public_host = public_authority(&public_url)
            .unwrap_or_else(|| format!("{}.{}", space.address, self.config.domain));
        let worker_config = self.config.worker_config.clone().map(|config| {
            config
                .with_space(space.id.to_string())
                .with_public_host(public_host)
        });
        let server = SpaceServer::open_delegated(
            home,
            self.config.ui.clone(),
            Some(public_url),
            worker_config,
            space.id.to_string(),
            Arc::clone(self) as Arc<dyn DelegatedAuth>,
        )
        .await?;
        let server = Arc::new(server);
        let owner = self
            .store
            .account(space.owner_account_id)
            .await?
            .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
        server
            .provision_delegated_owner(&self.subject(space.id, owner.id), &owner.display_name)
            .await?;
        server.catalog.clone().spawn_background();
        // Take the cursor before recovery: a Run this recovery fails must be
        // seen by the push follower too.
        let cursor = server.store.last_seq().await?;
        server.recover_interrupted_runs().await?;
        let mut tasks = Vec::new();
        tasks.push(crate::push::spawn(Arc::clone(&server), cursor));
        tasks.push(
            crate::expiry::spawn(Arc::clone(&server))
                .await
                .map_err(HostingError::Task)?,
        );
        tasks.push(
            crate::standing::spawn(Arc::clone(&server))
                .await
                .map_err(HostingError::Task)?,
        );
        if let Some(runtime) = server.worker_runtime.clone() {
            tasks.push(crate::workers::spawn(Arc::clone(&server), runtime));
        }
        server.runs.wake_all_deps(&server.run_deps());
        tasks.retain(|task| !task.is_finished());

        let router = server.router();
        Ok(Arc::new(SpaceRuntime {
            server,
            router,
            tasks,
        }))
    }

    /// Returns the running Space for one address and finishes any Member
    /// cleanup that committed while it was unavailable.
    async fn space(self: &Arc<Self>, address: &str) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let runtime = self.open_runtime(address).await?;
        let space = self
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Ok(pending) = self.store.pending_space_member_cleanups(space.id).await
            && !pending.is_empty()
        {
            self.start_pending_member_cleanup(space.id, Arc::clone(&runtime))
                .await;
        }
        Ok(runtime)
    }

    /// Starts one background cleanup pass without making a request wait for a
    /// Supervisor or another slow external resource.
    async fn start_pending_member_cleanup(
        self: &Arc<Self>,
        space_id: Id,
        runtime: Arc<SpaceRuntime>,
    ) {
        let mut tasks = self.member_cleanup_tasks.lock().await;
        if !tasks.insert(space_id) {
            return;
        }
        drop(tasks);
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = hosting.cleanup_pending_members(space_id, &runtime).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    error = %error,
                    "pending Member cleanup will be retried without blocking requests"
                );
            }
            hosting.member_cleanup_tasks.lock().await.remove(&space_id);
        });
    }

    /// Opens or returns a Space runtime without running pending Member cleanup.
    async fn open_runtime(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let space = self
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if space.deleted_at.is_some() || space.status != "active" {
            return Err(StatusCode::NOT_FOUND);
        }
        if let Some(runtime) = self.spaces.lock().await.get(&space.id).cloned() {
            return Ok(runtime);
        }
        let cell = self
            .opening
            .lock()
            .await
            .entry(space.id)
            .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
            .clone();
        let result = cell
            .get_or_init(|| async {
                #[cfg(feature = "test-support")]
                pause_open(space.id).await;
                let current = self.store.space(space.id).await.ok().flatten();
                if current.is_none_or(|current| {
                    current.deleted_at.is_some() || current.status != "active"
                }) {
                    return Err("the Space was deleted".to_owned());
                }
                self.open_space(&space)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await;
        match result {
            Ok(runtime) => {
                let mut spaces = self.spaces.lock().await;
                let current = self
                    .store
                    .space(space.id)
                    .await
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                if current.is_none_or(|current| {
                    current.deleted_at.is_some() || current.status != "active"
                }) {
                    drop(spaces);
                    self.opening.lock().await.remove(&space.id);
                    runtime.server.close();
                    runtime.server.runs.shutdown().await;
                    return Err(StatusCode::NOT_FOUND);
                }
                spaces.insert(space.id, Arc::clone(runtime));
                Ok(Arc::clone(runtime))
            }
            Err(error) => {
                // A failed open leaves no cached failure: the next request
                // tries again after a transient disk or lock problem.
                self.opening.lock().await.remove(&space.id);
                tracing::warn!(
                    target: "neha::hosting",
                    space = %space.id,
                    error = %error,
                    "a Space could not be opened"
                );
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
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

    async fn dispatch(
        State(hosting): State<Arc<Hosting>>,
        ConnectInfo(_peer): ConnectInfo<SocketAddr>,
        request: Request<Body>,
    ) -> Response {
        let Some(host) = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(|host| {
                host.split(':')
                    .next()
                    .unwrap_or(host)
                    .trim_end_matches('.')
                    .to_ascii_lowercase()
            })
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if host == hosting.config.domain {
            return match hosting.router().oneshot(request).await {
                Ok(response) => response,
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        let suffix = format!(".{}", hosting.config.domain);
        let Some(address) = host.strip_suffix(&suffix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let Ok(runtime) = hosting.space(address).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        match runtime.router().oneshot(request).await {
            Ok(response) => response,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    /// Returns the pairwise subject one Account has in one Space.
    fn subject(&self, space: Id, account: Id) -> String {
        use base64::Engine as _;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("an HMAC key");
        mac.update(space.to_string().as_bytes());
        mac.update(b"\0");
        mac.update(account.to_string().as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    async fn prepare_operator_token(&self) -> Result<(), HostingError> {
        if self.store.has_accounts().await? {
            return Ok(());
        }
        let token = match std::env::var("NEHA_OPERATOR_TOKEN") {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            _ => store::random_token(),
        };
        let hash = store::hash_token(&token);
        let expires = Timestamp::now().as_microseconds()
            + i64::try_from(OPERATOR_TOKEN_TTL.as_micros()).unwrap_or(86_400_000_000);
        self.store.create_operator_token(&hash, expires).await?;
        let path = self.config.root.join("host").join(OPERATOR_TOKEN_FILE);
        let _ = std::fs::remove_file(&path);
        write_private(&path, token.as_bytes())?;
        println!(
            "Operator setup: open {}/setup and use the one-time token in {}",
            self.public_origin(),
            path.display()
        );

        Ok(())
    }

    /// Retries a Space a previous start reserved but never opened.
    async fn reconcile_spaces(self: &Arc<Self>) -> Result<(), HostingError> {
        let creating = self.store.spaces_by_status("creating").await?;
        for space in creating {
            match self.open_space(&space).await {
                Ok(runtime) => {
                    self.store.activate_space(space.id).await?;
                    self.spaces.lock().await.insert(space.id, runtime);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.reconcile_failed",
                        space = %space.id,
                        error = %error,
                        "a reserved Space could not be opened"
                    );
                }
            }
        }
        Ok(())
    }

    /// Creates the first Operator account and signs it in.
    pub async fn setup_operator(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password: &str,
    ) -> Result<(HostAccount, String), HostingError> {
        HostStore::validate_signup(email, display_name)?;
        let token_hash = store::hash_token(token);
        self.store.setup_ready(&token_hash).await?;
        let _permit = self
            .password_work
            .acquire()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let hash = crate::identity::hash_password(password)?;
        let account = self
            .store
            .claim_operator(&token_hash, email, display_name, &hash, 3)
            .await?;
        let _ = std::fs::remove_file(self.config.root.join("host").join(OPERATOR_TOKEN_FILE));
        let token = self.issue_host_session(account.id, "browser", "").await?;
        Ok((account, token))
    }

    /// Creates one Account invitation and its root-domain join URL.
    pub async fn create_invitation(
        &self,
        operator: &HostAccount,
        quota: u32,
    ) -> Result<(String, HostInvitation), HostingError> {
        Self::require_operator(operator, "only an Operator can manage invitations")?;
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
        self.reserve_code_request(source, &account.email).await?;
        let code = self
            .store
            .create_email_code("account", &account.email, EMAIL_CODE_TTL)
            .await?;
        self.send_mail(
            &account.email,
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
        self.store
            .verify_account_email(account.id, &account.email, code)
            .await?
            .ok_or_else(Self::invalid_email_code)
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
        Self::require_operator(operator, "only an Operator can manage invitations")?;
        Ok(self.store.list_account_invitations().await?)
    }

    /// Revokes one unused Account invitation for an Operator.
    pub async fn revoke_invitation(
        &self,
        operator: &HostAccount,
        id: Id,
    ) -> Result<bool, HostingError> {
        Self::require_operator(operator, "only an Operator can manage invitations")?;
        Ok(self.store.revoke_account_invitation(id).await?)
    }

    /// Returns every Account for an Operator, oldest first.
    pub async fn admin_accounts(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<HostAccount>, HostingError> {
        Self::require_operator(operator, "only an Operator can administer Accounts")?;
        Ok(self.store.all_accounts().await?)
    }

    /// Disables or restores one non-Operator Account.
    pub async fn set_account_disabled(
        &self,
        operator: &HostAccount,
        target_id: Id,
        disabled: bool,
    ) -> Result<HostAccount, HostingError> {
        Self::require_operator(operator, "only an Operator can administer Accounts")?;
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
            let sessions = self.store.disable_account(account.id).await?;
            self.notify_revoked(&sessions).await;
            account.status = "disabled".to_owned();
        } else if self.store.set_account_status(account.id, "active").await? {
            account.status = "active".to_owned();
        } else {
            return Err(HostingError::NotFound("no such Account"));
        }
        Ok(account)
    }

    /// Returns every Space and its Owner's email for an Operator.
    pub async fn admin_spaces(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<(HostSpace, String)>, HostingError> {
        Self::require_operator(operator, "only an Operator can administer Spaces")?;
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
            spaces.push((space, owner.email));
        }
        Ok(spaces)
    }

    /// Stops every Hosted Computer worker before a Space stops serving.
    async fn park_workers(runtime: &SpaceRuntime) -> Result<(), HostingError> {
        runtime.server.close();
        let computers: Vec<Id> = runtime
            .server
            .state
            .lock()
            .map(|state| {
                state
                    .computers
                    .values()
                    .filter(|computer| computer.kind == "hosted")
                    .map(|computer| computer.id)
                    .collect()
            })
            .unwrap_or_default();
        let Some(workers) = runtime.server.worker_runtime.clone() else {
            return Ok(());
        };
        for computer in computers {
            workers.stop(computer).await.map_err(|error| {
                tracing::warn!(
                    target: "neha::hosting",
                    computer = %computer,
                    error = %error,
                    "a Hosted Computer worker did not stop for a frozen Space"
                );
                HostingError::Unavailable("a Hosted Computer worker could not stop".to_owned())
            })?;
        }
        Ok(())
    }

    /// Disables or restores one Space for an Operator.
    pub async fn set_space_disabled(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
        disabled: bool,
    ) -> Result<HostSpace, HostingError> {
        Self::require_operator(operator, "only an Operator can administer Spaces")?;
        let mut space = self
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !matches!(space.status.as_str(), "active" | "disabled") {
            return Err(HostingError::Message(
                "only an active or disabled Space can change status".to_owned(),
            ));
        }
        if disabled {
            if space.status == "active" {
                {
                    let _spaces = self.spaces.lock().await;
                    if !self.store.set_space_status(id, "disabled").await? {
                        return Err(HostingError::NotFound("no such Space"));
                    }
                }
                self.stop_space_runtime(id).await;
                space.status = "disabled".to_owned();
            }
        } else {
            if space.status == "disabled" {
                if !self.store.set_space_status(id, "active").await? {
                    return Err(HostingError::NotFound("no such Space"));
                }
                let runtime = match self.open_runtime(&space.address).await {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = self.store.set_space_status(id, "disabled").await;
                        return Err(match error {
                            StatusCode::NOT_FOUND => HostingError::NotFound("no such Space"),
                            _ => HostingError::Unavailable(
                                "the Space could not be opened".to_owned(),
                            ),
                        });
                    }
                };
                if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
                    let _ = self.store.set_space_status(id, "disabled").await;
                    self.stop_space_runtime(id).await;
                    return Err(HostingError::Unavailable(format!(
                        "the Space's pending Member cleanup could not finish: {error}"
                    )));
                }
                space.status = "active".to_owned();
            }
        }
        Ok(space)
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
        if !store::canonical_invitation_token(token)
            || self.store.live_invitation_quota(token).await?.is_none()
        {
            return Err(HostingError::Host(HostError::Invitation(
                "the invitation is not valid or has expired",
            )));
        }
        HostStore::validate_signup(email, display_name)?;
        if password.len() < crate::identity::MIN_PASSWORD_BYTES {
            return Err(HostingError::Message(
                "a password is at least 8 characters".to_owned(),
            ));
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
        let now = Instant::now();
        let mut requests = self.code_requests.lock().await;
        prune_failures(&mut requests);
        let email_key = format!("email:{email}");
        let source_key = format!("ip:{source}");
        if requests
            .get(&email_key)
            .is_some_and(|tries| tries.len() >= 3)
            || requests
                .get(&source_key)
                .is_some_and(|tries| tries.len() >= 10)
        {
            return Err(HostingError::RateLimited);
        }
        requests.entry(email_key).or_default().push(now);
        requests.entry(source_key).or_default().push(now);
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
            return Err(HostingError::Message(
                "a password is at least 8 characters".to_owned(),
            ));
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
        let revoked = self
            .store
            .reset_password(account.id, &email, code, &hash)
            .await?
            .ok_or_else(Self::invalid_email_code)?;
        self.notify_revoked(&revoked).await;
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

    /// Checks one email and password, signing the client in.
    pub async fn login(
        &self,
        source: IpAddr,
        email: &str,
        password: &str,
    ) -> Result<Option<(HostAccount, String)>, HostingError> {
        let email = store::normalize_email(email)?;
        let source_key = format!("ip:{source}");
        let now = Instant::now();
        // Reserve this attempt before the password work: two requests that
        // both read the same empty budget cannot both verify. A successful
        // attempt gives its own slot back, so only failures accumulate.
        {
            let mut failures = self.login_failures.lock().await;
            prune_failures(&mut failures);
            if failures.get(&email).is_some_and(|tries| tries.len() >= 5)
                || failures
                    .get(&source_key)
                    .is_some_and(|tries| tries.len() >= 20)
            {
                return Err(HostingError::RateLimited);
            }
            if (!failures.contains_key(&email) || !failures.contains_key(&source_key))
                && failures.len() >= 10_000
            {
                return Err(HostingError::RateLimited);
            }
            failures.entry(email.clone()).or_default().push(now);
            failures.entry(source_key.clone()).or_default().push(now);
        }
        let _permit = self
            .password_work
            .acquire()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let (account, password_hash) = match self.store.account_by_email(&email).await? {
            Some((account, hash)) => {
                if !crate::identity::password_matches(&hash, password) || account.status != "active"
                {
                    return Ok(None);
                }
                (account, hash)
            }
            None => {
                // Check a dummy hash so an unknown email costs the same work
                // as a wrong password.
                let _ = crate::identity::password_matches(dummy_hash(), password);
                return Ok(None);
            }
        };
        {
            let mut failures = self.login_failures.lock().await;
            failures.remove(&email);
            if let Some(tries) = failures.get_mut(&source_key)
                && let Some(index) = tries.iter().position(|at| *at == now)
            {
                tries.remove(index);
            }
        }
        let token = match self
            .issue_host_session_checked(account.id, &password_hash, "browser", "")
            .await
        {
            Ok(token) => token,
            Err(HostingError::Host(HostError::AccountDisabled)) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some((account, token)))
    }

    /// Returns the address a request came from, reading a trusted proxy's
    /// forwarded address when the peer is one.
    pub(crate) fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        crate::proxy::client_ip(peer, headers, self.trusted_proxies.as_ref())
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
        self.store.revoke_session(session).await?;
        self.notify_revoked(&[session]).await;
        Ok(())
    }

    /// Tells every open Space that these host sessions are gone.
    async fn notify_revoked(&self, sessions: &[Id]) {
        let spaces: Vec<Arc<SpaceRuntime>> = self.spaces.lock().await.values().cloned().collect();
        for space in spaces {
            for session in sessions {
                space.server.end_delegated_session(*session).await;
            }
        }
    }

    /// Returns the cookie attributes a host session uses.
    #[must_use]
    pub fn session_cookie(&self, token: &str) -> String {
        let secure = if self.public_origin().starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        format!(
            "{}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=34560000{secure}",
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
        format!(
            "{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure}",
            self.session_cookie_name()
        )
    }
}

impl DelegatedAuth for Hosting {
    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
        Box::pin(async move {
            let Ok(space) = space_id.parse::<Id>() else {
                return Ok(None);
            };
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

            Ok(Some(DelegatedIdentity {
                subject: self.subject(space.id, account.id),
                display_name: account.display_name,
                host_session_id: session.host_session_id,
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

            Ok(Some(DelegatedSignIn {
                token,
                identity: DelegatedIdentity {
                    subject: self.subject(space.id, account.id),
                    display_name: account.display_name.clone(),
                    host_session_id: handoff.host_session_id,
                },
            }))
        })
    }

    fn session_active<'a>(
        &'a self,
        session: Id,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.store
                .session_active(session)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(false);
            };
            let account = self
                .store
                .space_session_account(space_id, host_session_id)
                .await
                .map_err(|error| error.to_string())?;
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
            for account in self
                .store
                .space_member_accounts(space_id)
                .await
                .map_err(|error| error.to_string())?
            {
                if self.subject(space_id, account) == subject {
                    return self
                        .store
                        .space_member_active(space_id, account)
                        .await
                        .map_err(|error| error.to_string());
                }
            }
            Ok(false)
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

    fn revoke_session<'a>(
        &'a self,
        session: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            Hosting::revoke_session(self, session)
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
            // Find the Account whose pairwise subject matches. The host
            // transaction checks the caller and returns the rows it removed,
            // so a session that appeared after the read is never left out of
            // the broadcast.
            let spaces = self
                .store
                .all_spaces()
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|space| space.status == "active")
                .collect::<Vec<_>>();
            for space in spaces {
                for account in self
                    .store
                    .space_member_accounts(space.id)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    if self.subject(space.id, account) == subject {
                        let revoked = self
                            .store
                            .revoke_all_for_caller(account, caller)
                            .await
                            .map_err(|error| error.to_string())?;
                        if let Some(ids) = &revoked {
                            self.notify_revoked(ids).await;
                        }
                        return Ok(revoked);
                    }
                }
            }
            Ok(None)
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
    /// The Membership is already left; only idempotent Space cleanup remains.
    #[error("你已离开，清理将在后台完成")]
    CleanupPending,
    /// The Owner removed the Membership; only idempotent Space cleanup remains.
    #[error("成员已移除，清理将在后台完成")]
    MemberRemovalCleanupPending,
    /// Another Space Member already uses the requested display name.
    #[error("display name is taken")]
    SpaceNameTaken,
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
}

fn departure_cleanup_pending(self_leave: bool) -> HostingError {
    if self_leave {
        HostingError::CleanupPending
    } else {
        HostingError::MemberRemovalCleanupPending
    }
}

fn prune_failures(failures: &mut HashMap<String, Vec<Instant>>) {
    let now = Instant::now();
    failures.retain(|_, tries| {
        tries.retain(|at| now.duration_since(*at) < Duration::from_secs(15 * 60));
        !tries.is_empty()
    });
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

fn load_or_create_key(root: &Path) -> Result<[u8; 32], HostingError> {
    let path = root.join("host").join("host.key");
    if let Ok(bytes) = std::fs::read(&path) {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| HostingError::Message("the host key is not 32 bytes".to_owned()))?;
        return Ok(bytes);
    }
    let mut key = [0_u8; 32];
    use rand::RngExt as _;
    rand::rng().fill(&mut key);
    write_private(&path, &key)?;
    Ok(key)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    use std::io::Write as _;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn cookie_token<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    let cookies = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (cookie_name, value) = cookie.trim().split_once('=')?;
        (cookie_name == name).then_some(value)
    })
}

#[cfg(test)]
mod tests;
