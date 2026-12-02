//! The Space's HTTP and WebSocket server.
//!
//! A client joins with the Space's invitation and password, then reaches
//! every capability through one WebSocket and sends and receives Files over
//! HTTP. The server listens on loopback until a remote Space is configured.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use neha::error::ErrorCode;
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, MAX_PAGE_BYTES};
use serde_json::Value;
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::blobs::{Blobs, BlobsError};
use crate::catalog::CatalogStore;
use crate::commands::PendingSignIn;
#[cfg(any(test, feature = "test-support"))]
use crate::commands::{SIGN_IN_EXPIRED, SIGN_IN_INCOMPLETE, SIGN_IN_TTL, SignInStatus};
use crate::computer_link::ComputerLinks;
use crate::config::{ConfigError, Storage};
use crate::diagnostics::storage_kind;
use crate::home::{Home, HomeLock};
use crate::identity::{Account, Identity, IdentityError};
use crate::model::{ModelClient, ModelError};
use crate::proxy::{self as proxy_config, TrustedProxies};

use crate::runs::RunQueue;
use crate::secrets::{Secrets, SecretsError};
use crate::state::State as SpaceState;
use crate::store::{Store, StoreError};
use crate::ticket::{PairLimiter, TicketError};
use card_sandbox::mcp_card_sandbox;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use card_sandbox::{CARD_SANDBOX_CSP, CARD_SANDBOX_PAGE};
pub use client::Authed;
use client::{
    bearer, browser_request, browser_session, client_file, cookie_token, invite_page,
    session_client, session_cookie_name,
};
#[cfg(test)]
use computer_socket::{allows_unsandboxed, hello_access};
use computer_socket::{computer_screen, computer_socket};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use computer_socket::{
    pause_attach_for_test, pause_claim_for_test, pause_inherit_for_test, pause_restate_for_test,
};
use files::{
    bot_file_download, bot_file_upload, bot_message, bot_page_create, bot_page_save, file_download,
    file_upload, page_content, run_action_image,
};
use guard::{guard, matched_route, trace_request};
#[cfg(any(test, feature = "test-support"))]
use pairing::MAX_PAIRING_FIELD_BYTES;
pub use pairing::PairingAttempts;
#[cfg(test)]
use pairing::is_absolute_path;
use pairing::{
    ANONYMOUS_PAIR_PERMITS, computer_is_recorded, computer_pair, computer_pair_poll,
    computer_pair_start, computer_ticket, device_login_poll, device_login_start,
};
use proxy::{
    browser_host, is_browser_authority, loopback_host, normalize_public_url, path_identity,
    public_url_from_env, refuse_unencrypted_listener, same_authority, split_authority,
};
use push::{push_status, push_subscribe, push_unsubscribe};
pub use sessions::LOGIN_ATTEMPTS;
use sessions::{
    Invite, LoginLimiter, join, login, logout, passkey_list, passkey_login_finish,
    passkey_login_start, passkey_register_finish, passkey_register_start, passkey_remove,
};
#[cfg(test)]
use sessions::{counter_moved, settle_passkey};
use sign_in::{mcp_sign_in_bind, mcp_sign_in_callback};
#[cfg(any(test, feature = "test-support"))]
use sign_in::{sign_in_cookie, sign_in_cookie_cleared, sign_in_cookie_name};
pub(crate) use socket::broadcast;
use socket::socket;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use socket::{StreamError, Visibility, catch_up};
#[cfg(test)]
pub(crate) use socket::{event_for_account, project_event, visible_to};
#[cfg(feature = "test-support")]
use startup::{migrate_legacy_hosted_workspaces, prepare_start_with, start_prepared_with_clock};
pub use startup::{
    prepare_start, start, start_with_tool_timeout, start_with_ui, start_with_ui_prepared,
    start_with_ui_public,
};
#[cfg(any(test, feature = "test-support"))]
pub use startup::{start_with_clock, start_with_worker_config};
pub(crate) use viewer::{
    control_change_draft, control_moved_draft, notify_control_change, notify_control_moved,
};
use viewer::{screen, screen_generation};

mod card_sandbox;
mod client;
mod computer_socket;
mod files;
mod guard;
mod pairing;
mod proxy;
mod push;
mod sessions;
mod sign_in;
mod socket;
mod startup;
mod viewer;

/// How long a browser session cookie lasts: 400 days.
const SESSION_MAX_AGE_SECONDS: u64 = 400 * 24 * 60 * 60;
/// How many pairing attempts one User may have in a window.
/// A Space ready to answer clients.
pub struct SpaceServer {
    pub(crate) home: Home,
    /// The exclusive lock on this home. It is held for the server's lifetime;
    /// dropping the server closes the handle and the OS releases the lock.
    _home_lock: HomeLock,
    pub(crate) store: Store,
    pub(crate) identity: Identity,
    pub(crate) blobs: Blobs,
    storage: Storage,
    invite: Mutex<Option<Invite>>,
    login: Mutex<LoginLimiter>,
    joins: Mutex<LoginLimiter>,
    /// The sign-in second steps waiting for an Authenticator code.
    authenticators: crate::authenticator::Challenges,
    /// The passkey ceremonies, when the Space answers on a public HTTPS
    /// origin a browser will perform one on.
    passkeys: Option<crate::passkey::Passkeys>,
    pub(crate) state: Mutex<SpaceState>,
    pub(crate) secrets: Secrets,
    /// The models.dev catalog and its cache.
    pub(crate) catalog: std::sync::Arc<CatalogStore>,
    pub(crate) model: ModelClient,
    pub(crate) events: broadcast::Sender<neha::record::Event>,
    /// The sessions a command or a sign-out just ended, so a socket holding one
    /// closes instead of acting on a dead session.
    pub(crate) revocations: broadcast::Sender<Id>,
    /// Tells every accepted socket that the Space is stopping, so its handler
    /// ends and the last handle to the server can drop.
    stopping: broadcast::Sender<()>,
    pub(crate) tool_timeout: Duration,
    /// The live channel of each connected real Computer.
    pub(crate) links: ComputerLinks,
    /// The screens clients are watching, by session.
    pub(crate) screens: crate::screens::Screens,
    /// Live desktop leases and session time zones.
    pub(crate) presence: crate::presence::Presence,
    /// Pairing attempts that are running or recently failed, per account.
    pub(crate) pairings: tokio::sync::Mutex<PairingAttempts>,
    /// Serializes approval answers, rule changes, and memory writes: each
    /// reads the projection and then appends, so two writes that read one
    /// state must not both land.
    pub(crate) approvals: tokio::sync::Mutex<()>,
    /// Serializes Group membership and sends.
    pub(crate) groups: crate::commands::GroupLocks,
    /// Serializes Computer creation and Bot assignment, so an exclusive
    /// Computer cannot take two Bots and a create cannot race a move.
    pub(crate) computer_assignments: tokio::sync::Mutex<()>,
    /// Serializes Provider writes, so a refresh and a default change cannot
    /// each build their Model list from a read the other replaced.
    pub(crate) provider_writes: tokio::sync::Mutex<()>,
    /// Serializes changes to the skills of both libraries.
    pub(crate) library: tokio::sync::Mutex<()>,
    /// Serializes role changes and the transfer (see the command context).
    pub(crate) roles: tokio::sync::Mutex<()>,
    /// Whether this Space treats skills as instructions only.
    pub(crate) instructions_only: bool,
    /// Where this Space may install a package from.
    pub(crate) plugins: crate::config::PluginsConfig,
    /// The package indexes this Space has read, with when.
    pub(crate) plugin_indexes: crate::plugin_index::PluginIndexCache,
    /// Local-ticket and device-code starts, counted per source address.
    pub(crate) pairs: Mutex<PairLimiter>,
    /// Device-code polls, counted per source address at polling pace.
    pub(crate) device_polls: Mutex<PairLimiter>,
    /// Bounds anonymous pairing database work so a flood cannot queue ahead
    /// of signed-in callers for the record's connections.
    pub(crate) pair_work: tokio::sync::Semaphore,
    /// The ticket file this start wrote for its Admin, with its digest.
    start_ticket: Mutex<Option<crate::ticket::StartTicket>>,
    /// Set once the Space stops: no command may then start new work.
    closed: AtomicBool,
    /// Connected browser WebSockets, for the metrics gauge.
    pub(crate) ws_clients: AtomicU64,
    /// Accepted sockets whose upgrade task has not finished, for the stop wait.
    ///
    /// It counts from the upgrade response until the handler task ends, not the
    /// clients the metrics gauge counts: the task axum spawns may not be polled
    /// yet, but it already owns a server handle, and the home lock lives as long
    /// as the last one, so `shutdown` waits for this count to reach zero instead
    /// of guessing from the reference count.
    live_sockets: AtomicU64,
    /// Provisioned worker containers, for the metrics gauge.
    pub(crate) workers_running: AtomicU64,
    /// Worker provisioning, when this Space runs Hosted Computers in containers.
    pub(crate) worker_runtime: Option<Arc<crate::workers::WorkerRuntime>>,
    pub(crate) runs: Arc<RunQueue>,
    /// The clock and limit for unattended waiting requests.
    pub(crate) expiry: crate::expiry::Expiry,
    uploads: Mutex<std::collections::HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    ui: Option<PathBuf>,
    session_cookie: String,
    browser_host: String,
    /// The authority the browser uses: the public origin or the local host and port.
    browser_authority: Mutex<Option<String>>,
    /// The public https origin a trusted TLS proxy forwards to this Space.
    public_url: Option<String>,
    /// The peers whose forwarded client address this Space reads.
    trusted_proxies: Option<TrustedProxies>,
    /// The installed browser clients' push subscriptions.
    pub(crate) push: std::sync::Arc<crate::push::Push>,
    /// The browser sign-ins the Space is waiting on, by sign-in.
    ///
    /// Lock order: a sign-in's token request runs outside every lock, but its
    /// commit holds this mutex across the admission re-check and the Vault and
    /// record writes, taking the library lock inside it. `mcp_sign_in_start`
    /// holds [`signin_start`](Self::signin_start) and then this mutex and never
    /// the library, and no path takes the library before this mutex.
    pub(crate) signins: tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    /// Serializes the start of one sign-in: a redelivered command waits for
    /// the delivery already planning, then reads the recorded answer instead
    /// of planning a second flow and a second external registration.
    pub(crate) signin_start: tokio::sync::Mutex<()>,
    /// The OAuth client that plans and finishes a browser sign-in.
    pub(crate) oauth: crate::oauth::OAuthClient,
}

/// Counts one accepted upgrade from its response until its task ends.
///
/// The stop waits for these tasks themselves: each one holds a server handle,
/// and the home lock lives as long as the last one. The guard is created before
/// `.on_upgrade` so the count exists before axum's task can start; it is dropped
/// by the handler when it returns, and by the failed-upgrade callback when the
/// handler never runs, so it cannot leak.
struct AcceptedSocket(Arc<SpaceServer>);

impl AcceptedSocket {
    /// Counts one handler in before it starts.
    fn enter(server: Arc<SpaceServer>) -> Self {
        server.live_sockets.fetch_add(1, Ordering::SeqCst);

        Self(server)
    }
}

impl Drop for AcceptedSocket {
    fn drop(&mut self) {
        self.0.live_sockets.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A server listening on a bound address.
pub struct Running {
    /// The address the server listens on.
    pub addr: std::net::SocketAddr,
    /// The invitation URL, when the Space has no Admin yet.
    pub invite: Option<String>,
    /// The local ticket `neha computer pair` reads, when the Space has an Admin.
    pub local_ticket: Option<PathBuf>,
    /// The per-Space hostname the browser client uses.
    pub browser_host: String,
    home: Home,
    storage: Storage,
    server: Arc<SpaceServer>,
    task: Option<JoinHandle<()>>,
    push_task: Option<JoinHandle<()>>,
    expiry_task: Option<JoinHandle<()>>,
    worker_task: Option<JoinHandle<()>>,
}

/// Starts a test Space with independently advanceable expiry and presence clocks.
#[cfg(feature = "test-support")]
pub async fn start_with_presence_clock(
    home: Home,
    port: u16,
    expiry_clock: Arc<dyn crate::expiry::Clock>,
    presence_clock: Box<dyn crate::presence::Clock>,
) -> Result<Running, ServerError> {
    let startup = prepare_start_with(port, None, None).await?;
    start_prepared_with_clock(
        home,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        startup,
        expiry_clock,
        presence_clock,
    )
    .await
}

/// A validated start with its listener already bound.
///
/// Prepare it before opening a home: an invalid public origin, proxy list, or
/// plaintext listener must fail without clearing a home or touching a record.
/// The prepared listener is the one the start uses, so the address that was
/// checked is the address that serves.
pub struct Startup {
    listener: TcpListener,
    addr: SocketAddr,
    public_url: Option<String>,
    trusted_proxies: Option<TrustedProxies>,
    worker_config: Option<crate::workers::WorkerConfig>,
}

impl SpaceServer {
    /// The authority one command reads and writes through.
    fn command_context(&self) -> crate::commands::CommandContext<'_> {
        self.command_context_for_connection(Id::new())
    }

    /// The authority one command reads and writes through for one connection.
    fn command_context_for_connection(
        &self,
        connection: Id,
    ) -> crate::commands::CommandContext<'_> {
        crate::commands::CommandContext {
            store: &self.store,
            state: &self.state,
            home: &self.home,
            blobs: &self.blobs,
            secrets: &self.secrets,
            identity: &self.identity,
            authenticators: &self.authenticators,
            links: &self.links,
            screens: &self.screens,
            presence: &self.presence,
            connection,
            pairings: &self.pairings,
            approvals: &self.approvals,
            groups: &self.groups,
            computer_assignments: &self.computer_assignments,
            provider_writes: &self.provider_writes,
            workers: self.worker_runtime.is_some(),
            worker: self.worker_runtime.as_deref(),
            library: &self.library,
            roles: &self.roles,
            runs: &self.runs,
            expiry: self.expiry.clone(),
            events: &self.events,
            revocations: &self.revocations,
            catalog: &self.catalog,
            plugins: &self.plugins,
            plugin_indexes: &self.plugin_indexes,
            signins: &self.signins,
            signin_start: &self.signin_start,
            oauth: &self.oauth,
            browser_origin: self.browser_origin(),
        }
    }

    /// Returns the authority the browser uses for this Space.
    fn browser_authority(&self) -> Option<String> {
        self.browser_authority
            .lock()
            .ok()
            .and_then(|authority| authority.clone())
    }

    fn browser_scheme(&self) -> &'static str {
        if self.public_url.is_some() {
            "https"
        } else {
            "http"
        }
    }

    fn clear_session_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let secure = if self.public_url.is_some() {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}",
            self.session_cookie
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
            headers.insert(SET_COOKIE, value);
        }
        headers
    }

    fn session_headers(&self, token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let secure = if self.public_url.is_some() {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={SESSION_MAX_AGE_SECONDS}{secure}",
            self.session_cookie
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
            headers.insert(SET_COOKIE, value);
        }
        headers
    }
}

async fn me(Authed { account, .. }: Authed) -> Json<Account> {
    Json(account)
}

/// How long a viewer waits for its Computer's screen before the Space calls
/// it failed, including the time a sleeping worker takes to wake.
const SCREEN_ATTACH_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long one write to a viewer may take before the viewer is gone.
const SCREEN_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The matched route template, put on the response by [`matched_route`].
#[derive(Clone)]
struct MatchedRoute(String);

/// The failing component of a 5xx response, for the one error event.
#[derive(Clone)]
struct ErrorCause(&'static str);

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: ErrorCode,
    message: String,
    cause: &'static str,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            cause: "internal",
        }
    }

    /// Names the failing component for the one correlated 5xx error line.
    pub(crate) fn with_cause(mut self, cause: &'static str) -> Self {
        self.cause = cause;
        self
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
    }

    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorCode::InvalidArgument, message)
    }

    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
    }

    pub(crate) fn idempotency_conflict(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::IdempotencyConflict,
            message,
        )
    }

    pub(crate) fn unsupported_version(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, ErrorCode::UnsupportedVersion, message)
    }

    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Unavailable,
            message,
        )
        .with_cause("unavailable")
    }

    pub(crate) fn quota(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, ErrorCode::Quota, message)
    }

    pub(crate) fn internal(_message: impl Into<String>) -> Self {
        // The message can carry a remote response body or a path; the request
        // middleware records the one 5xx event instead.
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the Space hit an internal error",
        )
    }

    pub(crate) fn code(&self) -> ErrorCode {
        self.code
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({
            "code": self.code,
            "message": self.message,
        });

        let mut response = (self.status, Json(body)).into_response();
        response.extensions_mut().insert(ErrorCause(self.cause));
        response
    }
}

impl From<BlobsError> for ApiError {
    fn from(error: BlobsError) -> Self {
        crate::metrics::install().blob_error(error.kind());
        tracing::debug!(
            target: "neha::blob",
            event = "blob.fail",
            operation = if error.is_unavailable() { "unavailable" } else { "internal" },
            error_kind = error.kind(),
            "a File store operation failed"
        );
        if error.is_unavailable() {
            // The store is down, not broken: a caller may retry.
            return ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "the File store is unavailable",
            )
            .with_cause(error.kind());
        }

        ApiError::internal("").with_cause(error.kind())
    }
}

pub(crate) fn identity_error(error: IdentityError) -> ApiError {
    match error {
        IdentityError::InvalidName | IdentityError::WeakPassword => ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidArgument,
            error.to_string(),
        ),
        IdentityError::NameTaken | IdentityError::AlreadyInitialized => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, error.to_string())
        }
        IdentityError::Forbidden => {
            ApiError::forbidden("only the Space Owner or an Admin changes an invitation")
        }
        IdentityError::CommandConflict => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "the command was used for a different request",
        ),
        IdentityError::InvalidCredentials => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "invalid credentials",
        ),
        IdentityError::InvalidDeviceCode => {
            ApiError::invalid_argument("the device code is not usable")
        }
        IdentityError::InvalidLabel => {
            ApiError::invalid_argument("the invitation label is not usable")
        }
        IdentityError::WrongPassword => ApiError::invalid_argument("the current password is wrong"),
        IdentityError::SessionNotFound => ApiError::not_found("no such session"),
        IdentityError::SessionEnded => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "this session was removed",
        ),
        IdentityError::TooManyPending => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairings are waiting; try again later",
        ),
        other => ApiError::internal(other.to_string()),
    }
}

/// The server cannot start.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Another Space already serves this home.
    #[error("home lock error: {0}")]
    HomeLock(#[from] crate::home::HomeLockError),
    /// The home cannot be opened.
    #[error("home error: {0}")]
    Home(#[from] crate::home::HomeError),
    /// The record failed.
    #[error("record error: {0}")]
    Store(#[from] StoreError),
    /// Identity failed.
    #[error("identity error: {0}")]
    Identity(#[from] IdentityError),
    /// The record and the accounts disagree about who joined.
    #[error("the record and the accounts disagree: {0}")]
    IdentityOutOfStep(String),
    /// The listener failed.
    #[error("listener error: {0}")]
    Io(#[from] std::io::Error),
    /// The secrets cannot be loaded.
    #[error("secrets error: {0}")]
    Secrets(#[from] SecretsError),
    /// The Space's configuration cannot be used.
    #[error("configuration error: {0}")]
    Config(#[from] ConfigError),
    /// The File bytes cannot be stored.
    #[error("blobs error: {0}")]
    Blobs(#[from] BlobsError),
    /// The configured File store cannot be used.
    #[error("the File store {storage} cannot be used: {source}")]
    FileStore {
        /// Where the Space was told to store the bytes.
        storage: Box<Storage>,
        /// Why the store cannot be used.
        #[source]
        source: Box<BlobsError>,
    },
    /// The model client cannot be built.
    #[error("model error: {0}")]
    Model(#[from] ModelError),
    /// The browser client has no entry point.
    #[error("the browser client at {} has no index.html", .0.display())]
    Ui(PathBuf),
    /// The browser client directory overlaps the Space home.
    #[error("the browser client at {} overlaps the Space home", .0.display())]
    UiOverlapsHome(PathBuf),
    /// The browser client directory overlaps the machine's configuration and
    /// credential directory, where the local pairing ticket is written.
    #[error(
        "the browser client at {} overlaps the Neha configuration and credential directories, \
         including the machine configuration directory",
        .0.display()
    )]
    UiOverlapsConfiguration(PathBuf),
    /// The local pairing ticket cannot be issued or cleared.
    #[error("local ticket error: {0}")]
    Ticket(#[from] TicketError),
    /// The public URL for a Space behind a trusted TLS proxy is invalid.
    #[error("public URL error: {0}")]
    PublicUrl(String),
    /// The worker runtime cannot be built.
    #[error("worker runtime error: {0}")]
    Worker(String),
    /// The trusted proxy list cannot be used.
    #[error("trusted proxy error: {0}")]
    TrustedProxies(String),
    /// The startup expiry scan cannot complete.
    #[error("expiry error: {0}")]
    Expiry(String),
    /// A listener beyond this machine has no TLS proxy in front.
    #[error("listener error: {0}")]
    UnencryptedListener(String),
}

/// What the integration tests need from inside this module.
///
/// Integration tests live in `tests/` and see only the crate's public
/// interface. The fixtures and accessors for the internals the tests inspect
/// live here, behind the `test-support` feature, so a production build keeps
/// them out.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use std::path::PathBuf;
    use std::sync::Arc;

    use tokio::sync::Notify;

    use super::{ApiError, PairingAttempts, Running, ServerError, StreamError};
    use crate::catalog::CatalogStore;
    use crate::computer_link::ComputerLinks;
    use crate::home::{Home, HomeError};
    use crate::identity::Identity;
    use crate::runs::RunQueue;
    use crate::secrets::Secrets;
    use crate::state::State;
    use crate::store::{Store, StoreReader};

    pub use super::{start_with_clock, start_with_presence_clock};

    /// The longest machine name or workspace a pairing request may carry.
    pub const MAX_PAIRING_FIELD_BYTES: usize = super::MAX_PAIRING_FIELD_BYTES;

    /// Stops accepting new work while the listener still answers `/readyz`.
    pub fn close(running: &Running) {
        running.server.close();
    }

    /// Why sending a reader's recorded pages stopped, as the socket reports it.
    #[derive(Debug)]
    pub enum CatchUpError {
        /// The record could not be read.
        Store,
        /// The page did not fit one frame.
        Oversized(neha::seq::Seq),
        /// The socket closed.
        Closed,
    }

    /// The private state of a running Space, for tests that inspect it.
    pub struct Fields<'a> {
        /// The Space's home directory.
        pub home: &'a Home,
        /// The record.
        pub store: &'a Store,
        /// The in-process projection.
        pub state: &'a std::sync::Mutex<State>,
        /// The Provider keys.
        pub secrets: &'a Secrets,
        /// Accounts, device tokens, and pairings.
        pub identity: &'a Identity,
        /// The live Computer channels.
        pub links: &'a ComputerLinks,
        /// The Space's pairing attempts.
        pub pairings: &'a tokio::sync::Mutex<PairingAttempts>,
        /// Serializes approval answers and rule changes.
        pub approvals: &'a tokio::sync::Mutex<()>,
        /// Serializes Computer creation and Bot assignment.
        pub computer_assignments: &'a tokio::sync::Mutex<()>,
        /// Serializes Provider writes.
        pub provider_writes: &'a tokio::sync::Mutex<()>,
        /// Whether Hosted Computers run in worker containers.
        pub workers: bool,
        /// The run queue.
        pub runs: &'a RunQueue,
        /// The live event stream.
        pub events: &'a tokio::sync::broadcast::Sender<neha::record::Event>,
        /// The models.dev catalog and its cache.
        pub catalog: &'a Arc<CatalogStore>,
        /// The File store.
        pub blobs: &'a crate::blobs::Blobs,
        /// The screens clients are watching.
        pub screens: &'a crate::screens::Screens,
        pub presence: &'a crate::presence::Presence,
    }

    impl Running {
        /// Returns the running-worker gauge a test asserts without the endpoint.
        pub fn workers_running(&self) -> u64 {
            self.server
                .workers_running
                .load(std::sync::atomic::Ordering::Relaxed)
        }

        /// Returns the private state a test inspects without moving the Space.
        pub fn test_fields(&self) -> Fields<'_> {
            let server = &self.server;

            Fields {
                home: &server.home,
                store: &server.store,
                state: &server.state,
                secrets: &server.secrets,
                identity: &server.identity,
                links: &server.links,
                pairings: &server.pairings,
                approvals: &server.approvals,
                computer_assignments: &server.computer_assignments,
                provider_writes: &server.provider_writes,
                workers: server.worker_runtime.is_some(),
                runs: &server.runs,
                events: &server.events,
                catalog: &server.catalog,
                blobs: &server.blobs,
                screens: &server.screens,
                presence: &server.presence,
            }
        }
    }

    impl ApiError {
        /// The error code the API answered with.
        pub fn test_code(&self) -> neha::error::ErrorCode {
            self.code
        }

        /// The message the API answered with.
        pub fn test_message(&self) -> &str {
            &self.message
        }
    }

    /// Sends every recorded page that fits a frame, as the socket would.
    pub async fn catch_up(
        reader: &StoreReader,
        out: &tokio::sync::mpsc::Sender<neha::surface::ServerFrame>,
        cursor: neha::seq::Seq,
        limit: Option<usize>,
        account: neha::id::Id,
        capabilities: &std::collections::HashSet<String>,
        administers: bool,
    ) -> Result<neha::seq::Seq, CatchUpError> {
        // The test hook filters by role alone; a test that needs shared Bots
        // builds its own visibility.
        let allows = || crate::server::Visibility {
            administers,
            usable_bots: std::collections::HashSet::new(),
            readable_chats: std::collections::HashSet::new(),
            readable_runs: std::collections::HashSet::new(),
            readable_pages: std::collections::HashSet::new(),
            readable_chats_known: false,
            ..Default::default()
        };
        super::catch_up(reader, out, cursor, limit, account, capabilities, &allows)
            .await
            .map_err(|error| match error {
                StreamError::Store => CatchUpError::Store,
                StreamError::Oversized(cursor) => CatchUpError::Oversized(cursor),
                StreamError::Closed => CatchUpError::Closed,
            })
    }

    /// Migrates the old one-workspace-per-Hosted-Computer layout, as startup
    /// does, so a test can inspect the result.
    pub fn migrate_legacy_hosted_workspaces(
        home: &Home,
        state: &mut State,
    ) -> Result<(), ServerError> {
        super::migrate_legacy_hosted_workspaces(home, state)
    }

    /// Stores or updates one browser push subscription.
    pub fn subscribe_push(
        running: &Running,
        account: neha::id::Id,
        session: neha::id::Id,
        endpoint: String,
        p256dh: String,
        auth: String,
    ) -> Result<(), String> {
        running
            .server
            .push
            .subscribe(account, session, endpoint, p256dh, auth, None)
            .map_err(|error| error.message().to_owned())
    }

    /// Waits until push delivery has considered every event through a cursor.
    pub async fn wait_push_processed(running: &Running, seq: neha::seq::Seq) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if running
                    .server
                    .push
                    .processed
                    .load(std::sync::atomic::Ordering::SeqCst)
                    >= seq.as_i64() as u64
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("push delivery catches up");
    }

    /// Opens a Home whose ticket file stays inside the test's own directory.
    pub fn open_home_with_ticket_directory(
        root: impl Into<PathBuf>,
        directory: impl Into<PathBuf>,
    ) -> Result<Home, HomeError> {
        Home::open_with_ticket_directory(root, directory)
    }

    /// Installs a pause for one Bot's next run start; returns (reached, release).
    pub fn pause_start_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::runs::pause_start_for_test(bot)
    }

    /// Installs a pause for one Bot's pump before it takes the Bot's admit
    /// lock; returns (reached, release). Commands that take the same lock still
    /// run while the pump waits.
    pub fn pause_work_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::runs::pause_work_for_test(bot)
    }

    /// Wakes one Bot's pump so an installed test pause can reach its barrier.
    pub fn wake_for_test(running: &Running, bot: neha::id::Id) {
        running.server.runs.enqueue(&running.server, bot);
    }

    /// Installs a pause before the Computer's next Action is written.
    pub fn pause_writer_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::computer_link::pause_writer_for_test(computer)
    }

    /// Installs a pause after the sink buffers an Action but before its flush.
    pub fn pause_writer_after_feed_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::computer_link::pause_writer_after_feed_for_test(computer)
    }

    /// Blocks the writer after it buffers an Action, until the duration ends.
    pub fn stall_writer_after_feed_for_test(computer: neha::id::Id, duration: std::time::Duration) {
        crate::computer_link::stall_writer_after_feed_for_test(computer, duration);
    }

    /// Installs a pause after a viewer reconnection inherits a screen's
    /// control and before the Computer is told; returns (reached, release).
    pub fn pause_inherit_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::pause_inherit_for_test(computer)
    }

    /// Installs a pause right before a watch waits for its Computer's
    /// channel; returns (reached, release).
    pub fn pause_attach_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::pause_attach_for_test(bot)
    }

    /// Installs a pause after a claim took one screen and before it records
    /// what the claim binds; returns (reached, release).
    pub fn pause_claim_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::pause_claim_for_test(computer)
    }

    /// Installs a pause after a withdrawal read the accepted takeover it
    /// answers and before it records the answer; returns (reached, release).
    pub fn pause_withdraw_before_answer_for_test(
        computer: neha::id::Id,
    ) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_withdraw_before_answer_for_test(computer)
    }

    /// Installs a pause after a release read the waits its screen held and
    /// before it records them; returns (reached, release).
    pub fn pause_release_before_resume_for_test(
        computer: neha::id::Id,
    ) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_release_before_resume_for_test(computer)
    }

    /// Installs a pause before a free screen resumes the runs that waited for
    /// it; returns (reached, release).
    pub fn pause_resume_control_if_free_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::screens::pause_resume_free_for_test(bot)
    }

    /// The server one test Space runs, for a task that outlives the borrow.
    pub fn server_for_test(running: &super::Running) -> Arc<super::SpaceServer> {
        Arc::clone(&running.server)
    }

    /// Installs a pause after a run stood aside and before its wait is
    /// recorded; returns (reached, release).
    pub fn pause_wait_before_record_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_wait_before_record_for_test(bot)
    }

    /// Installs a pause after a run's next screen generation check; returns
    /// (reached, release).
    pub fn pause_after_screen_check_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_after_screen_check_for_test(bot)
    }

    /// Returns how many callers wait for one Bot's admit lock.
    pub fn admit_waiters(bot: neha::id::Id) -> usize {
        crate::runs::admit_waiters(bot)
    }

    /// The fixed page a Card's sandbox proxy answers with.
    pub const CARD_SANDBOX_PAGE: &str = super::CARD_SANDBOX_PAGE;

    /// The fixed policy a Card's sandbox proxy answers with.
    pub const CARD_SANDBOX_CSP: &str = super::CARD_SANDBOX_CSP;

    /// The fixed explanation an expired sign-in reports.
    pub const SIGN_IN_EXPIRED: &str = super::SIGN_IN_EXPIRED;

    /// The fixed explanation a sign-in that did not finish reports.
    pub const SIGN_IN_INCOMPLETE: &str = super::SIGN_IN_INCOMPLETE;

    /// The fixed explanation a replaced sign-in reports.
    pub const SIGN_IN_REPLACED: &str = crate::commands::SIGN_IN_REPLACED;

    /// The largest answer one MCP call may read.
    pub const MAX_ANSWER_BYTES: usize = crate::mcp::MAX_ANSWER_BYTES;

    /// The most frame sources one Card's sandbox policy keeps.
    pub const MAX_FRAME_SOURCES: usize = crate::mcp::MAX_FRAME_SOURCES;

    /// Whether this machine's sandbox can start a stdio server.
    pub fn sandbox_smoke() -> bool {
        crate::stdio::sandbox_smoke()
    }

    /// The cookie name one browser sign-in's binding uses.
    pub fn sign_in_cookie_name(sign_in: neha::id::Id) -> String {
        super::sign_in_cookie_name(sign_in)
    }

    /// The cookie one browser sign-in's binding sets.
    pub fn sign_in_cookie(sign_in: neha::id::Id, nonce: &str, secure: bool) -> String {
        super::sign_in_cookie(sign_in, nonce, secure)
    }

    /// The header that clears one browser sign-in's binding.
    pub fn sign_in_cookie_cleared(sign_in: neha::id::Id, secure: bool) -> String {
        super::sign_in_cookie_cleared(sign_in, secure)
    }

    /// Sends recorded events on the Space's live stream, as an append would.
    pub fn broadcast(running: &Running, events: &[neha::record::Event]) {
        super::broadcast(&running.server, events);
    }

    /// Shortens the grace one running Space keeps a screen's control through.
    ///
    /// A test cannot wait two minutes for a real grace; this sets the length
    /// the state machine reads when a controlling viewer leaves.
    pub fn set_control_grace(running: &Running, grace: std::time::Duration) {
        running.server.screens.set_grace(grace);
    }

    /// Changes the interval between forwarded pointer moves, so a test can
    /// observe a coalesced move and its invalidation without waiting for the
    /// production interval.
    pub fn set_pointer_interval(running: &Running, interval: std::time::Duration) {
        running.server.screens.set_pointer_interval(interval);
    }

    /// Pauses a Bot's next move before it orders the screens it ends; returns
    /// (reached, release).
    pub fn pause_move_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::screens::pause_move_for_test(bot)
    }

    /// Pauses a reconnection before it restates one Computer's screens;
    /// returns (reached, release).
    pub fn pause_restate_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::pause_restate_for_test(computer)
    }

    /// The home directory behind one running Space.
    pub fn server_home(running: &Running) -> PathBuf {
        running.server_home()
    }

    /// The origin the browser client uses to reach one running Space.
    pub fn browser_origin(running: &Running) -> String {
        running.server.browser_origin()
    }

    /// The browser sign-ins one running Space holds.
    pub async fn sign_in_count(running: &Running) -> usize {
        running.server.signins.lock().await.len()
    }

    /// Ages one pending browser sign-in past its usable life.
    pub async fn expire_sign_in(running: &Running, sign_in: neha::id::Id) {
        let mut signins = running.server.signins.lock().await;
        let pending = signins.get_mut(&sign_in).expect("the flow is pending");
        pending.created_at =
            std::time::Instant::now() - (super::SIGN_IN_TTL + std::time::Duration::from_secs(1));
    }

    /// The fixed explanation one failed browser sign-in reports, if it failed.
    pub async fn sign_in_failure(running: &Running, sign_in: neha::id::Id) -> Option<String> {
        let signins = running.server.signins.lock().await;
        match &signins.get(&sign_in)?.status {
            super::SignInStatus::Failed { reason } => Some(reason.clone()),
            _ => None,
        }
    }
}

/// The command context an integration test executes commands through.
///
/// It is not part of the Space's API: only a test build or the integration
/// tests' `test-support` feature sees it.
#[cfg(any(test, feature = "test-support"))]
impl Running {
    /// Returns the command context a test executes commands through.
    pub fn command_context(&self) -> crate::commands::CommandContext<'_> {
        self.server.command_context()
    }
}

#[cfg(test)]
mod tests {
    use super::{counter_moved, settle_passkey};
    use crate::identity::IdentityError;
    use webauthn_authenticator_rs::AuthenticatorBackend;
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;
    use webauthn_rs::prelude::{AuthenticationResult, Passkey, Url, Uuid, WebauthnBuilder};

    #[test]
    fn only_a_counter_that_can_settle_the_record_is_accepted() {
        // A synced passkey reports zero for its whole life.
        assert!(counter_moved(0, 0));
        // The first assertion that moves a counter is a jump from zero.
        assert!(counter_moved(0, 1));
        assert!(counter_moved(4, 5));
        // An equal or lower counter is a replay or a clone.
        assert!(!counter_moved(4, 4));
        assert!(!counter_moved(4, 3));
        assert!(!counter_moved(4, 0));
    }

    /// Registers one credential with a software authenticator and answers the
    /// passkey the record would hold.
    fn registered() -> Passkey {
        let origin = Url::parse("https://chat.example.org").unwrap();
        let webauthn = WebauthnBuilder::new("chat.example.org", &origin)
            .unwrap()
            .build()
            .unwrap();
        let (options, state) = webauthn
            .start_passkey_registration(Uuid::new_v4(), "Ada", "Ada", None)
            .unwrap();
        let mut authenticator = SoftPasskey::new(true);
        let credential = authenticator
            .perform_register(origin, options.public_key, 60_000)
            .unwrap();

        webauthn
            .finish_passkey_registration(&credential, &state)
            .unwrap()
    }

    /// A verified assertion, spelled the way the library reports one.
    fn assertion(passkey: &Passkey, counter: u32, backup_state: bool) -> AuthenticationResult {
        use base64::Engine as _;

        serde_json::from_value(serde_json::json!({
            "cred_id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id()),
            "needs_update": true,
            "user_verified": true,
            "backup_state": backup_state,
            // A credential cannot be backed up without being eligible; a
            // synced passkey reports both.
            "backup_eligible": backup_state,
            "counter": counter,
            "extensions": {},
        }))
        .unwrap()
    }

    #[test]
    fn a_zero_counter_sign_in_keeps_the_backup_state_it_reports() {
        let passkey = registered();
        let stored = serde_json::to_string(&passkey).unwrap();

        // A synced passkey reports no counter, and this assertion says the
        // credential is now backed up: the record has to change even though
        // the counter never will.
        let settled = settle_passkey(&stored, &assertion(&passkey, 0, true))
            .unwrap()
            .expect("a backup-state change is stored");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&settled).unwrap()["cred"]["backup_state"],
            true
        );

        // The same assertion against an unchanged record keeps what it holds.
        assert!(
            settle_passkey(&stored, &assertion(&passkey, 0, false))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_counter_that_moved_is_kept_and_a_replay_is_refused() {
        let passkey = registered();
        let stored = serde_json::to_string(&passkey).unwrap();
        let advanced = settle_passkey(&stored, &assertion(&passkey, 3, false))
            .unwrap()
            .expect("a counter that moved is stored");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&advanced).unwrap()["cred"]["counter"],
            3
        );
        // The same assertion cannot settle the record twice.
        assert!(matches!(
            settle_passkey(&advanced, &assertion(&passkey, 3, false)),
            Err(IdentityError::PasskeyReplayed)
        ));
        // Another credential's id admits nothing.
        let other = registered();
        assert!(matches!(
            settle_passkey(&stored, &assertion(&other, 4, false)),
            Err(IdentityError::PasskeyMissing)
        ));
    }

    use neha::id::Id;
    use neha::surface::{ClientFrame, CommandCall};

    use crate::computer_link::AccessCapabilities;

    /// An event as the record would hold it.
    fn event(
        kind: neha::record::EventKind,
        author: neha::record::Author,
        acting: Option<Id>,
        data: serde_json::Value,
    ) -> neha::record::Event {
        neha::record::Event {
            seq: neha::seq::Seq::ZERO,
            kind,
            version: 1,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author,
            acting,
            command: None,
            data,
        }
    }

    /// The stream a reader sees follows the access the projection holds now:
    /// a revoked Chat and the owner's machine access leave it, while a sharing
    /// change stays every User's.
    #[test]
    fn a_revoked_reader_reads_no_chat_or_run_access() {
        use neha::record::{Author, EventKind};
        use std::collections::HashSet;

        let account = Id::new();
        let owner = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            Some(account),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "hi"}),
        );
        let allowed = super::Visibility {
            administers: false,
            usable_bots: HashSet::from([bot]),
            readable_chats: HashSet::from([chat]),
            readable_runs: HashSet::new(),
            readable_pages: HashSet::new(),
            readable_chats_known: true,
            ..Default::default()
        };
        assert!(super::visible_to(account, &message, &allowed));

        let revoked = super::Visibility {
            administers: false,
            usable_bots: HashSet::new(),
            readable_chats: HashSet::new(),
            readable_runs: HashSet::new(),
            readable_pages: HashSet::new(),
            readable_chats_known: true,
            ..Default::default()
        };
        assert!(
            !super::visible_to(account, &message, &revoked),
            "a revoked Chat's messages leave the reader's stream"
        );

        // A Run's reply names work in a Chat; the reader follows it only while
        // that Chat is readable, even though the event names the Run and it
        // acts for the reader.
        let run = Id::new();
        let reply = event(
            EventKind::RunReply,
            Author::Bot(bot),
            Some(account),
            serde_json::json!({"run": run, "content": "the owner's private file says hi", "calls": []}),
        );
        let mut run_readable = super::Visibility {
            administers: false,
            usable_bots: HashSet::from([bot]),
            readable_chats: HashSet::from([chat]),
            readable_runs: HashSet::from([run]),
            readable_pages: HashSet::new(),
            readable_chats_known: true,
            ..Default::default()
        };
        assert!(super::visible_to(account, &reply, &run_readable));
        run_readable.readable_runs.clear();
        assert!(!super::visible_to(account, &reply, &run_readable));

        // The file access a run pinned is the Computer's, not a User's, event.
        let access = event(
            EventKind::RunAccess,
            Author::Bot(bot),
            Some(account),
            serde_json::json!({"run": Id::new(), "full_access": true, "grants": ["/data"], "cwd_writable": false}),
        );
        assert!(!super::visible_to(account, &access, &allowed));

        // A sharing change is every User's, so a revoked User drops the Bot.
        let changed = event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            None,
            serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
        );
        assert!(super::visible_to(account, &changed, &revoked));
    }

    #[test]
    fn a_group_spectator_reads_question_results_but_not_run_details() {
        use neha::record::{Author, EventKind};
        use std::collections::{HashMap, HashSet};

        let account = Id::new();
        let owner = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let run = Id::new();
        let view = super::Visibility {
            readable_groups: HashSet::from([group]),
            known_groups: HashSet::from([group]),
            run_conversations: HashMap::from([(run, group)]),
            readable_chats_known: true,
            ..Default::default()
        };
        for kind in [EventKind::QuestionDecided, EventKind::QuestionExpired] {
            let event = event(
                kind,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({"question": Id::new(), "run": run}),
            );
            assert!(super::visible_to(account, &event, &view), "{kind:?}");
        }
        let decided = event(
            EventKind::QuestionDecided,
            Author::Bot(bot),
            Some(owner),
            serde_json::json!({"question": Id::new(), "run": run}),
        );
        assert!(
            !super::visible_to(
                account,
                &decided,
                &super::Visibility {
                    readable_chats_known: true,
                    ..Default::default()
                },
            ),
            "a missing conversation mapping never exposes a Question answer"
        );
        assert!(
            !super::visible_to(
                account,
                &decided,
                &super::Visibility {
                    run_conversations: HashMap::from([(run, group)]),
                    known_groups: HashSet::from([group]),
                    readable_chats_known: true,
                    ..Default::default()
                },
            ),
            "a non-member never exposes a Question answer"
        );
        let reply = event(
            EventKind::RunReply,
            Author::Bot(bot),
            Some(owner),
            serde_json::json!({"run": run, "content": "private", "calls": []}),
        );
        assert!(!super::visible_to(account, &reply, &view));
    }

    #[test]
    fn a_group_approval_projection_keeps_identity_and_hides_action_details() {
        use neha::record::{Author, EventKind};
        use serde_json::json;
        use std::collections::{HashMap, HashSet};

        let actor = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let approval = Id::new();
        let requested = event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            Some(actor),
            serde_json::json!({
                "approval": approval,
                "run": Id::new(),
                "bot": bot,
                "chat": group,
                "acting": actor,
                "tool": "shell",
                "arguments": {"command": "printf private-token"},
                "summary": "shell: printf private-token",
                "cwd": "/private",
                "cautions": [],
            }),
        );
        let view = super::Visibility {
            readable_groups: HashSet::from([group]),
            known_groups: HashSet::from([group]),
            approval_conversations: HashMap::from([(approval, group)]),
            run_conversations: HashMap::from([(Id::new(), group)]),
            readable_chats_known: true,
            ..Default::default()
        };
        let capabilities = HashSet::new();
        let audience = super::event_for_account(member, requested.clone(), &view, &capabilities)
            .expect("a Group member reads the Approval projection");
        assert_eq!(audience.data["approval"], json!(approval));
        assert_eq!(audience.data["conversation"], json!(group));
        assert_eq!(audience.data["waiting_on"], json!(actor));
        assert_eq!(audience.data["can_answer"], false);
        for field in ["arguments", "summary", "cwd", "computer", "action"] {
            assert!(
                audience.data.get(field).is_none(),
                "the audience reads {field}"
            );
        }
        assert!(!audience.data.to_string().contains("private-token"));

        let actor_view = super::event_for_account(actor, requested, &view, &capabilities)
            .expect("the Acting User reads the complete Approval");
        assert_eq!(
            actor_view.data["arguments"]["command"],
            "printf private-token"
        );

        let decided = event(
            EventKind::ApprovalDecided,
            Author::User(actor),
            Some(actor),
            serde_json::json!({"approval": approval, "run": Id::new(), "allow": true, "lasting": false, "user": actor}),
        );
        let audience = super::event_for_account(member, decided, &view, &capabilities)
            .expect("a Group member reads the decision projection");
        assert_eq!(audience.data["approval"], json!(approval));
        assert_eq!(audience.data["decided"], true);
        assert!(audience.data.get("run").is_none());

        let run = Id::new();
        let finished = event(
            EventKind::RunFinished,
            Author::Bot(bot),
            Some(actor),
            serde_json::json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
        );
        let mut run_view = view.clone();
        run_view.run_conversations.insert(run, group);
        let changed = super::event_for_account(member, finished.clone(), &run_view, &capabilities)
            .expect("a Group member receives an aggregate state change");
        assert_eq!(changed.kind, EventKind::GroupStateChanged);
        assert_eq!(changed.data, serde_json::json!({"group": group}));
        assert!(!changed.data.to_string().contains(&run.to_string()));
        let mut actor_view = run_view.clone();
        actor_view.readable_runs.insert(run);
        let own = super::event_for_account(actor, finished.clone(), &actor_view, &capabilities)
            .expect("the Acting User keeps the real Run event");
        assert_eq!(own.kind, EventKind::RunFinished);
        assert_eq!(own.data["run"], json!(run));
        let mut outsider_view = actor_view;
        outsider_view.readable_groups.clear();
        outsider_view.known_groups.clear();
        outsider_view.readable_runs.clear();
        assert!(
            super::event_for_account(Id::new(), finished, &outsider_view, &capabilities).is_none()
        );
    }

    #[test]
    fn a_page_event_follows_page_access_not_the_chat() {
        use neha::record::{Author, EventKind};
        use std::collections::HashSet;

        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let page = Id::new();
        let created = event(
            EventKind::PageCreated,
            Author::Bot(bot),
            Some(owner),
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Q3 report",
            }),
        );
        let view = super::Visibility {
            administers: false,
            usable_bots: HashSet::new(),
            readable_chats: HashSet::new(),
            readable_runs: HashSet::new(),
            readable_pages: HashSet::from([page]),
            readable_chats_known: true,
            ..Default::default()
        };
        assert!(
            super::visible_to(owner, &created, &view),
            "the Page's owner reads it without the source Chat"
        );
        let member_view = super::Visibility {
            administers: false,
            usable_bots: HashSet::new(),
            readable_chats: HashSet::new(),
            readable_runs: HashSet::new(),
            readable_pages: HashSet::new(),
            readable_chats_known: true,
            ..Default::default()
        };
        assert!(
            !super::visible_to(member, &created, &member_view),
            "the source Chat and the Bot's access grant no Page access"
        );

        let shared = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            None,
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "space"},
            }),
        );
        assert!(
            super::visible_to(member, &shared, &member_view),
            "a newly shared reader learns about the change"
        );
        let revoked = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            None,
            serde_json::json!({
                "page": page,
                "previous": {"kind": "space"},
                "access": {"kind": "owner_only"},
            }),
        );
        assert!(
            super::visible_to(member, &revoked, &member_view),
            "a revoked reader learns to drop the Page"
        );
        let private_change = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            None,
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "owner_only"},
            }),
        );
        assert!(
            !super::visible_to(member, &private_change, &member_view),
            "an unrelated member learns nothing from a private Page"
        );
        let deleted = event(
            EventKind::PageDeleted,
            Author::User(owner),
            None,
            serde_json::json!({"page": page, "access": {"kind": "space"}}),
        );
        assert!(super::visible_to(member, &deleted, &member_view));
        let private_deleted = event(
            EventKind::PageDeleted,
            Author::User(owner),
            None,
            serde_json::json!({"page": page, "access": {"kind": "owner_only"}}),
        );
        assert!(
            !super::visible_to(member, &private_deleted, &member_view),
            "a private Page's deletion stays with its owner"
        );
    }

    /// A demotion between two catch-up pages hides the later invitation
    /// changes, because each page asks for the account's current role.
    #[tokio::test]
    async fn a_demotion_between_catch_up_pages_hides_later_invitation_changes() {
        use std::collections::HashSet;
        use std::sync::atomic::{AtomicBool, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let user = Id::new();
        let other = Id::new();
        let invitation = || {
            neha::record::EventDraft::new(
                neha::record::EventKind::InvitationChanged,
                neha::record::Author::User(user),
                serde_json::json!({}),
            )
        };
        store
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "seed",
                vec![
                    invitation(),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::UserUpdated,
                        neha::record::Author::User(user),
                        serde_json::json!({"user": other, "role": "member"}),
                    ),
                    invitation(),
                ],
            ))
            .await
            .unwrap();
        let reader = store.reader();
        let (out, mut frames) = tokio::sync::mpsc::channel(8);
        let admin = AtomicBool::new(true);
        let allows = || crate::server::Visibility {
            administers: admin.swap(false, Ordering::SeqCst),
            usable_bots: std::collections::HashSet::new(),
            readable_chats: std::collections::HashSet::new(),
            readable_runs: std::collections::HashSet::new(),
            readable_pages: std::collections::HashSet::new(),
            readable_chats_known: false,
            ..Default::default()
        };
        super::catch_up(
            &reader,
            &out,
            neha::seq::Seq::ZERO,
            Some(1),
            user,
            &HashSet::new(),
            &allows,
        )
        .await
        .unwrap();
        drop(out);
        let mut changes = 0;
        while let Ok(neha::surface::ServerFrame::Snapshot { events, .. }) = frames.try_recv() {
            changes += events
                .iter()
                .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
                .count();
        }
        assert_eq!(
            changes, 1,
            "only the page read while the account administered"
        );
        store.close().await.unwrap();
    }

    #[test]
    fn a_greeting_written_before_access_fields_derives_them_from_sandbox() {
        assert_eq!(
            super::hello_access(false, None, None),
            AccessCapabilities {
                grants: false,
                full_access: false,
                sandboxed: false,
            }
        );
        assert_eq!(
            super::hello_access(true, None, None),
            AccessCapabilities::SUPPORTED
        );
        // A newer greeting declares each capability itself.
        assert_eq!(
            super::hello_access(true, Some(false), Some(true)),
            AccessCapabilities {
                grants: false,
                full_access: true,
                sandboxed: true,
            }
        );
        // An unsandboxed greeting says so, whatever its capabilities claim.
        assert_eq!(
            super::hello_access(false, Some(false), Some(false)),
            AccessCapabilities {
                grants: false,
                full_access: false,
                sandboxed: false,
            }
        );
    }

    #[test]
    fn unsandboxed_local_computers_need_an_explicit_opt_in() {
        assert!(!super::allows_unsandboxed(None));
        assert!(!super::allows_unsandboxed(Some("0")));
        assert!(!super::allows_unsandboxed(Some("yes")));
        assert!(super::allows_unsandboxed(Some("1")));
        assert!(super::allows_unsandboxed(Some("TRUE")));
    }

    #[test]
    fn a_public_origin_keeps_an_explicit_port() {
        assert_eq!(
            super::normalize_public_url(Some("https://space.example.com:443/".to_owned()))
                .unwrap()
                .unwrap(),
            "https://space.example.com"
        );
        assert_eq!(
            super::normalize_public_url(Some("https://space.example.com:8443".to_owned()))
                .unwrap()
                .unwrap(),
            "https://space.example.com:8443"
        );
        assert!(super::normalize_public_url(Some("http://space.example.com".to_owned())).is_err());
        assert!(
            super::normalize_public_url(Some("https://space.example.com/path".to_owned())).is_err()
        );
        assert!(
            super::normalize_public_url(Some("https://user@space.example.com".to_owned())).is_err()
        );
        assert!(super::normalize_public_url(None).unwrap().is_none());
    }

    #[test]
    fn an_authority_omits_only_its_default_port() {
        assert!(super::same_authority(
            "https://space.example.com",
            "space.example.com:443",
            "https"
        ));
        assert!(super::same_authority(
            "https://space.example.com:8443",
            "space.example.com:8443",
            "https"
        ));
        assert!(super::same_authority(
            "https://space.example.com",
            "SPACE.EXAMPLE.COM",
            "https"
        ));
        assert!(super::same_authority(
            "http://neha-abc.localhost:7337",
            "neha-abc.localhost:7337",
            "http"
        ));
        assert!(!super::same_authority(
            "https://space.example.com",
            "space.example.com:8443",
            "https"
        ));
        assert!(!super::same_authority(
            "https://space.example.com",
            "space.example.com",
            "http"
        ));
        assert!(!super::same_authority(
            "https://space.example.com:notaport",
            "space.example.com",
            "https"
        ));
        assert!(!super::same_authority(
            "https://space.example.com",
            "127.0.0.1:443",
            "https"
        ));
    }

    #[test]
    fn a_listener_beyond_the_machine_needs_a_public_origin() {
        let loopback: std::net::SocketAddr = "127.0.0.1:7337".parse().unwrap();
        let ipv6_loopback: std::net::SocketAddr = "[::1]:7337".parse().unwrap();
        let beyond: std::net::SocketAddr = "0.0.0.0:7337".parse().unwrap();
        let public = "https://space.example.com";

        assert!(super::refuse_unencrypted_listener(loopback, None).is_ok());
        assert!(super::refuse_unencrypted_listener(ipv6_loopback, None).is_ok());
        assert!(super::refuse_unencrypted_listener(beyond, Some(public)).is_ok());
        let error = super::refuse_unencrypted_listener(beyond, None).unwrap_err();
        assert!(error.to_string().contains("TLS proxy"));
    }

    #[test]
    fn pairing_attempts_are_reserved_atomically_and_settled_by_outcome() {
        let mut attempts = super::PairingAttempts::default();
        let ada = Id::new();
        let grace = Id::new();

        // A successful attempt frees its place at once: ten bursts of ten may
        // all start, one at a time.
        for _ in 0..10 {
            for _ in 0..10 {
                assert!(attempts.reserve(ada));
            }
            for _ in 0..10 {
                attempts.settle(ada, false);
            }
        }
        // A failed one stays counted: after ten failures the window is full.
        for _ in 0..10 {
            assert!(attempts.reserve(ada));
            attempts.settle(ada, true);
        }
        assert!(
            !attempts.reserve(ada),
            "a full window admits no more attempts"
        );
        // Another account has its own window.
        assert!(
            attempts.reserve(grace),
            "accounts are counted apart from each other"
        );
        assert!(!attempts.reserve(ada));
    }

    /// Decodes one command frame exactly where the socket decodes it.
    ///
    /// The browser builds the command object as JSON text; this test anchors
    /// the shapes it sends to the production `ClientFrame` decoder instead of
    /// a mock.
    fn decode_command_frame(command: &str) -> Result<ClientFrame, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{"type":"command","id":"{}","command":{command}}}"#,
            Id::new()
        ))
    }

    #[test]
    fn browser_command_frames_decode_exactly_where_the_socket_decodes_them() {
        // A command with no parameters is sent without `args`: an empty object
        // is not the unit variant's shape.
        assert!(matches!(
            decode_command_frame(r#"{"name":"provider_list"}"#),
            Ok(ClientFrame::Command {
                command: CommandCall::ProviderList,
                ..
            })
        ));
        assert!(
            decode_command_frame(r#"{"name":"provider_list","args":{}}"#).is_err(),
            "a unit command that carries args is not a frame this Space takes"
        );
        // A command whose parameters are all optional takes an empty object,
        // the shape the browser sends for a parameterless struct argument.
        assert!(matches!(
            decode_command_frame(r#"{"name":"skill_list","args":{}}"#),
            Ok(ClientFrame::Command {
                command: CommandCall::SkillList { bot: None },
                ..
            })
        ));
    }

    #[test]
    fn a_sign_in_cookie_is_scoped_to_the_flow() {
        let sign_in = Id::new();
        let name = super::sign_in_cookie_name(sign_in);
        // The name carries the sign-in, and a UUID's text is a cookie-name
        // token: letters, digits, and hyphens.
        assert_eq!(name, format!("neha_signin_{sign_in}"));
        assert!(
            sign_in
                .to_string()
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-'),
            "a UUID's text is a cookie-name token"
        );
        let cookie = super::sign_in_cookie(sign_in, "a-nonce", false);
        assert!(
            cookie.starts_with(&format!("{name}=a-nonce;")),
            "the cookie's name is the flow's and carries its nonce: {cookie}"
        );
        for attribute in [
            "HttpOnly",
            "SameSite=Lax",
            "Path=/api/mcp/signin",
            "Max-Age=600",
        ] {
            assert!(
                cookie.contains(attribute),
                "{attribute} missing from {cookie}"
            );
        }
        assert!(
            !cookie.contains("Secure"),
            "a plain-HTTP Space sets no Secure cookie: {cookie}"
        );
        assert!(super::sign_in_cookie(sign_in, "a-nonce", true).contains("; Secure"));
        let cleared = super::sign_in_cookie_cleared(sign_in, true);
        assert!(
            cleared.starts_with(&format!("{name}=;")),
            "the clearing header names the flow's cookie: {cleared}"
        );
        assert!(cleared.contains("Max-Age=0"), "{cleared}");
        assert!(cleared.contains("; Secure"), "{cleared}");
        // Two flows never share a name, so one flow's binding is another's
        // never to write or clear.
        assert_ne!(name, super::sign_in_cookie_name(Id::new()));
    }
    #[test]
    fn a_workspace_path_may_come_from_another_platform() {
        assert!(super::is_absolute_path("/home/ada/.neha/workspace"));
        assert!(super::is_absolute_path(r"C:\Users\ada\neha\workspace"));
        assert!(super::is_absolute_path(r"\\server\share\workspace"));
        assert!(!super::is_absolute_path("relative/workspace"));
        assert!(!super::is_absolute_path("C:relative"));
    }

    #[tokio::test]
    async fn each_5xx_logs_one_correlated_error_with_its_cause() {
        use std::sync::{Arc, Mutex};

        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt as _;
        use tracing::Subscriber;
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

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
                let mut record = Record(vec![format!("level={}", event.metadata().level())]);
                event.record(&mut record);
                self.0.lock().unwrap().push(record.0);
            }
        }

        let fields = Fields::default();
        let subscriber = tracing_subscriber::registry().with(fields.clone());
        let _guard = tracing::subscriber::set_default(subscriber);

        async fn send(path: &str) -> (StatusCode, String) {
            let app = axum::Router::new()
                .route(
                    "/plain",
                    axum::routing::get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
                )
                .route(
                    "/classified",
                    axum::routing::get(|| async { super::ApiError::unavailable("push is off") }),
                )
                .layer(axum::middleware::from_fn(super::trace_request));
            let response = app
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let request_id = response
                .headers()
                .get("x-request-id")
                .expect("the response names its request")
                .to_str()
                .unwrap()
                .to_owned();
            (status, request_id)
        }

        let (plain_status, plain_id) = send("/plain").await;
        assert_eq!(plain_status, StatusCode::INTERNAL_SERVER_ERROR);
        let (classified_status, classified_id) = send("/classified").await;
        assert_eq!(classified_status, StatusCode::SERVICE_UNAVAILABLE);

        let events = fields.0.lock().unwrap();
        let errors: Vec<&Vec<String>> = events
            .iter()
            .filter(|record| record.iter().any(|field| field == "level=ERROR"))
            .collect();
        assert_eq!(
            errors.len(),
            2,
            "each 5xx logs exactly one error: {events:?}"
        );
        let find = |request_id: &str| {
            errors
                .iter()
                .find(|record| {
                    record
                        .iter()
                        .any(|field| field == &format!("request_id={request_id}"))
                })
                .unwrap_or_else(|| panic!("no error names {request_id}: {errors:?}"))
        };
        let plain = find(&plain_id);
        assert!(plain.iter().any(|field| field == "event=http.failed"));
        assert!(plain.iter().any(|field| field == "status=500"));
        assert!(plain.iter().any(|field| field == "error_kind=internal"));
        let classified = find(&classified_id);
        assert!(classified.iter().any(|field| field == "event=http.failed"));
        assert!(classified.iter().any(|field| field == "status=503"));
        assert!(
            classified
                .iter()
                .any(|field| field == "error_kind=unavailable")
        );
    }

    /// The `VaultSaved` shape a client published before `sealed` existed. Its
    /// decoder rejects any field it does not name, so projecting the generated
    /// reference away is what keeps the event readable for that client.
    ///
    /// The fields exist so the published decoder can accept the projected
    /// event; decoding is the assertion, so none is read afterwards.
    #[allow(dead_code)]
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct BaselineVaultSaved {
        entry: Id,
        owner: Id,
        kind: neha::vault::VaultKind,
        name: String,
        label: String,
        hint: String,
        bots: neha::vault::VaultBots,
        #[serde(default)]
        request: Option<Id>,
        #[serde(default)]
        replaced: Option<Id>,
    }

    #[tokio::test]
    async fn a_baseline_vault_reader_never_sees_the_generation_reference() {
        use std::collections::HashSet;

        use neha::record::{Author, EventDraft, EventKind};
        use neha::seq::Seq;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let user = Id::new();
        let entry = Id::new();
        let generation = Id::new();
        store
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(user),
                        serde_json::json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(user),
                        serde_json::json!({
                            "entry": entry,
                            "owner": user,
                            "kind": "secret",
                            "name": "site-api-key",
                            "label": "Site API key",
                            "hint": "Call the site.",
                            "bots": "all",
                            "sealed": generation,
                        }),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        let page = store.events_from(Seq::ZERO, 10).await.unwrap();
        let saved = page
            .events
            .into_iter()
            .find(|event| event.kind == EventKind::VaultSaved)
            .expect("the saved event");

        // A subscriber that declared only the original vault capability reads
        // the published shape: no generation key, and its strict decoder is
        // satisfied.
        let baseline: HashSet<String> = [neha::surface::VAULT_CAPABILITY.to_owned()]
            .into_iter()
            .collect();
        let projected = super::project_event(saved.clone(), &baseline);
        assert!(
            projected.data.get("sealed").is_none(),
            "a baseline reader never sees the generation: {}",
            projected.data
        );
        let decoded: BaselineVaultSaved =
            serde_json::from_value(projected.data).expect("a baseline shape decodes");
        assert_eq!(decoded.entry, entry);
        assert_eq!(decoded.owner, user);

        // A caller that named `vault_update` reads the generation the record
        // keeps, and the record itself still holds it.
        let capable: HashSet<String> = [
            neha::surface::VAULT_CAPABILITY.to_owned(),
            neha::surface::VAULT_UPDATE_CAPABILITY.to_owned(),
        ]
        .into_iter()
        .collect();
        let projected = super::project_event(saved, &capable);
        assert_eq!(projected.data["sealed"], serde_json::json!(generation));
        assert_eq!(
            serde_json::from_value::<neha::record::VaultSaved>(projected.data)
                .expect("the recorded shape decodes")
                .sealed,
            Some(generation)
        );
    }

    #[tokio::test]
    async fn a_start_warns_about_legacy_vault_files_and_leaves_them() {
        use std::sync::{Arc, Mutex};

        use tracing::Subscriber;
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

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
                let mut record = Record(vec![format!("level={}", event.metadata().level())]);
                event.record(&mut record);
                self.0.lock().unwrap().push(record.0);
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let legacy = home
            .root()
            .join("secrets")
            .join(format!("vault-{}.key", Id::new()));
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, b"old sealed value").unwrap();
        let fields = Fields::default();
        let subscriber = tracing_subscriber::registry().with(fields.clone());
        let _guard = tracing::subscriber::set_default(subscriber);

        let server = super::SpaceServer::open(home)
            .await
            .expect("old Vault files do not fail the start");
        drop(server);

        assert!(legacy.exists(), "the old value is never deleted");
        let events = fields.0.lock().unwrap();
        assert!(events.iter().any(|record| {
            record
                .iter()
                .any(|field| field == "event=vault.legacy_files")
        }));
        assert!(
            events
                .iter()
                .any(|record| record.iter().any(|field| field == "level=WARN"))
        );
    }

    #[tokio::test]
    async fn a_stop_waits_for_a_live_socket_before_it_returns() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
        let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
        let mut wait = Box::pin(server.wait_for_accepted_sockets());

        // One poll and no sleep: the wait must be pending while a socket is
        // live, not complete on a guess.
        let polled = futures_util::future::poll_immediate(wait.as_mut()).await;
        assert!(
            polled.is_none(),
            "the wait completed while a socket was live"
        );
        assert_eq!(
            server
                .live_sockets
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        drop(live);
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .expect("the wait completes once the socket ends");
        assert_eq!(
            server
                .live_sockets
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the wait leaves no live socket behind"
        );
        drop(server);
    }

    #[tokio::test]
    async fn an_accepted_socket_is_counted_until_its_handler_returns() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
        assert_eq!(
            server
                .live_sockets
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a new server has no accepted socket"
        );

        let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
        assert_eq!(
            server
                .live_sockets
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "an accepted socket is counted while its handler runs"
        );
        drop(live);
        assert_eq!(
            server
                .live_sockets
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the count returns to zero when the handler ends"
        );
        drop(server);
    }

    #[tokio::test]
    async fn a_second_space_on_one_home_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let record = home.db_path();
        let server = super::SpaceServer::open(home.clone()).await.unwrap();
        let before = std::fs::read(&record).unwrap_or_default();

        // A second server on the same home stops at the home lock: it opens no
        // record, so a stale replay cannot undo what the first Space appends.
        let error = super::SpaceServer::open(home.clone())
            .await
            .err()
            .expect("a second Space on the same home must be refused");
        assert!(
            matches!(
                error,
                super::ServerError::HomeLock(crate::home::HomeLockError::Busy)
            ),
            "the refusal is the occupied-home error: {error:?}"
        );
        assert_eq!(
            std::fs::read(&record).unwrap_or_default(),
            before,
            "the refused start leaves the record untouched"
        );

        // The first Space keeps the home while it lives; once it drops, the OS
        // releases the lock and the same home opens again.
        drop(server);
        super::SpaceServer::open(home).await.unwrap();
    }
}
