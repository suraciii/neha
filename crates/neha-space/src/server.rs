//! The Space's HTTP and WebSocket server.
//!
//! A client joins with the Space's invitation and password, then reaches
//! every capability through one WebSocket and sends and receives Files over
//! HTTP. The server listens on loopback until a remote Space is configured.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::rand_core::RngCore as _;
use axum::body::Bytes;
use axum::extract::Path as PathParams;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Query, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, COOKIE, HOST, ORIGIN,
    SET_COOKIE, USER_AGENT,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use neha::error::ErrorCode;
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, MAX_PAGE_BYTES};
use neha::surface::{
    BOT_PICTURE_CAPABILITY, BOT_RESPONSE_CAPABILITY, ClientFrame, CommandCall, MAX_FRAME_BYTES,
    PROTOCOL_VERSION, ServerFrame, THINKING_CAPABILITY, VAULT_UPDATE_CAPABILITY,
};
use neha_computer::channel::{
    CHANNEL_VERSION, DeviceFrame, HostFrame, MAX_CHANNEL_FRAME_BYTES, MAX_SCREEN_FRAME_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Component, Path};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::blobs::{Blobs, BlobsError};
use crate::catalog::CatalogStore;
use crate::commands;
use crate::commands::{
    PendingSignIn, SIGN_IN_CANCELLED, SIGN_IN_EXPIRED, SIGN_IN_INCOMPLETE, SIGN_IN_TTL,
    SignInStatus,
};
use crate::computer_link::{self, AccessCapabilities, ComputerLinks};
use crate::config::{Config, ConfigError, Storage};
use crate::diagnostics::{sanitize_value, scrub_error, storage_kind};
use crate::home::{Home, HomeLock};
use crate::identity::{Account, Identity, IdentityError, Login, PairingState, SessionClient};
use crate::model::{ModelClient, ModelError};
use crate::proxy::{self, TrustedProxies};

/// How many anonymous pairing requests may wait on the record at once.
///
/// Starts are rare and polls are cheap; the bound protects the record's
/// connections from an unauthenticated queue while allowing normal polling.
const ANONYMOUS_PAIR_PERMITS: usize = 8;
use crate::runs::RunQueue;
use crate::secrets::{Secrets, SecretsError};
use crate::state::RunStatus;
use crate::state::State as SpaceState;
use crate::store::{AppendRequest, Projection, Store, StoreError, StoreReader};
use crate::ticket::{self, PairLimiter, TicketError};

pub const LOGIN_ATTEMPTS: usize = 5;
const SOURCE_ATTEMPTS: usize = 20;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_NAMES: usize = 1024;
const HEARTBEAT: Duration = Duration::from_secs(30);
/// How long a browser session cookie lasts: 400 days.
const SESSION_MAX_AGE_SECONDS: u64 = 400 * 24 * 60 * 60;
/// How many pairing attempts one User may have in a window.
const PAIRING_ATTEMPTS: usize = 10;
/// The window pairing attempts are counted over.
const PAIRING_WINDOW: Duration = Duration::from_secs(60);
/// The longest machine name or workspace a pairing start accepts, in bytes.
const MAX_PAIRING_FIELD_BYTES: usize = 256;
/// How long a Computer may take to send its Hello.
///
/// Ten seconds in a release build; the test build uses a short limit so the
/// timeout is asserted without slowing the suite.
const COMPUTER_HELLO: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(10)
};
/// How often the Space pings a Computer's channel.
const COMPUTER_PING: Duration = Duration::from_secs(15);
/// How long a Computer may stay silent before the channel is dropped.
const COMPUTER_IDLE: Duration = Duration::from_secs(60);

/// The prefix of the cookie that binds a browser flow to its browser.
///
/// The sign-in's id is appended to the name (see [`sign_in_cookie_name`]), so
/// one flow's binding is only ever written or cleared by that flow's own
/// steps.
const SIGN_IN_COOKIE_PREFIX: &str = "neha_signin";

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

/// Moves a Hosted Workspace written before one root per Computer into the
/// current layout.
///
/// An old record names `<home>/computers/<computer>/workspace`; its Hosted
/// Computer held one Bot. The new layout is
/// `<home>/workspaces/<computer>/<bot>`. The move is idempotent: the old path
/// is absent after the first start, and an existing new directory is never
/// overwritten. Hosted views always name the derived root, even when no old
/// directory exists.
fn migrate_legacy_hosted_workspaces(
    home: &Home,
    state: &mut SpaceState,
) -> Result<(), ServerError> {
    for computer in state.computers.values_mut() {
        if computer.kind != "hosted" {
            continue;
        }
        computer.workspace = home
            .workspace_dir(computer.id)
            .to_string_lossy()
            .into_owned();
    }

    let home_root = std::fs::canonicalize(home.root())?;
    let legacy_root = home_root.join("computers");
    let workspaces_root = home_root.join("workspaces");
    // The migration only touches the exact directories the old layout names.
    // A symlink anywhere on the path would make that name resolve elsewhere,
    // so every existing level must be a real directory under the home.
    if !is_real_directory(&legacy_root) || !is_real_directory(&workspaces_root) {
        return Ok(());
    }
    let computers: Vec<Id> = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| computer.id)
        .collect();
    for computer in computers {
        let source = legacy_root.join(computer.to_string());
        if !is_real_directory(&source) {
            continue;
        }
        let legacy = source.join("workspace");
        if !is_real_directory(&legacy) {
            continue;
        }
        let bots: Vec<Id> = state
            .bots
            .values()
            .filter(|bot| bot.computer == computer)
            .map(|bot| bot.id)
            .collect();
        // The old layout held one Bot per Hosted Computer. Anything else is
        // not ours to guess at; leave the files where they are.
        if bots.len() != 1 {
            continue;
        }
        let target_root = workspaces_root.join(computer.to_string());
        match std::fs::symlink_metadata(&target_root) {
            Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // The parent is a verified real directory, so this creates the
                // exact Computer root, not an alias to another one.
                std::fs::create_dir(&target_root)?;
            }
            Err(error) => return Err(ServerError::Io(error)),
        }
        let target = target_root.join(bots[0].to_string());
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        std::fs::rename(&legacy, &target)?;
        let _ = std::fs::remove_dir(&source);
    }

    if is_real_directory(&legacy_root)
        && std::fs::read_dir(&legacy_root)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false)
    {
        let _ = std::fs::remove_dir(&legacy_root);
    }

    Ok(())
}

/// Returns whether `path` is a directory and not a symlink.
fn is_real_directory(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
        .unwrap_or(false)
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

impl SpaceServer {
    /// Opens a home and prepares its invitation when it has no account.
    pub async fn open(home: Home) -> Result<Self, ServerError> {
        Self::open_with(home, neha_computer::local::DEFAULT_TIMEOUT).await
    }

    async fn open_with(home: Home, tool_timeout: Duration) -> Result<Self, ServerError> {
        Self::open_with_ui(home, None, tool_timeout, None).await
    }

    /// Opens a home and serves the browser client from `ui`.
    async fn open_with_ui(
        home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
    ) -> Result<Self, ServerError> {
        Self::open_with_ui_workers(
            home,
            ui,
            tool_timeout,
            public_url,
            crate::workers::WorkerConfig::from_env(),
        )
        .await
    }

    async fn open_with_ui_workers(
        mut home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
    ) -> Result<Self, ServerError> {
        // One Space per home. Take the lock before anything under the home is
        // touched: a second server that replayed a stale projection would undo
        // changes the first one appends, and it must not clear the running
        // Space's scratch or rename its database while it is refused.
        let home_lock = HomeLock::acquire(&home)?;
        home.prepare_after_lock()?;
        let session_cookie = session_cookie_name(home.root());
        let browser_host = public_url
            .as_deref()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| browser_host(home.root()));
        let config = Config::load(&home)?;
        let storage = config.storage.clone();
        let instructions_only = config.skills.instructions_only;
        let plugins = config.plugins.clone();
        let catalog = std::sync::Arc::new(CatalogStore::open(&home, &config.catalog));
        let store = Store::open(&home).await?;
        let identity = Identity::open(&home).await?;
        let blobs = Blobs::open(&home, &storage)?;
        match blobs.check().await {
            Ok(()) => {}
            // A store that is temporarily unreachable does not refuse the
            // start: File operations answer 503 until it returns.
            Err(error) if error.is_unavailable() => {}
            Err(source) => {
                return Err(ServerError::FileStore {
                    storage: Box::new(storage.clone()),
                    source: Box::new(source),
                });
            }
        }
        let mut state = SpaceState::default();
        store.replay(&mut state).await?;
        reconcile_identity(&identity, &state).await?;
        flush_invitation_notices(&store, &identity).await?;
        migrate_legacy_hosted_workspaces(&home, &mut state)?;
        let invite = if identity.has_accounts().await? {
            None
        } else {
            Some(Invite::generate())
        };
        let secrets = Secrets::load(&home)?;
        warn_legacy_vault_files(&home);
        let push_contact = public_url
            .clone()
            .unwrap_or_else(|| "mailto:neha@localhost".to_owned());
        let push = crate::push::Push::open(&home, &secrets, push_contact);
        let model = ModelClient::new()?;
        let (events, _) = broadcast::channel(256);
        let (revocations, _) = broadcast::channel(64);
        let (stopping, _) = broadcast::channel(1);
        let worker_runtime = match worker_config {
            Some(config) => {
                Some(crate::workers::WorkerRuntime::new(config).map_err(ServerError::Worker)?)
            }
            None => None,
        };

        Ok(Self {
            home,
            _home_lock: home_lock,
            store,
            identity,
            blobs,
            storage,
            invite: Mutex::new(invite),
            login: Mutex::new(LoginLimiter::default()),
            joins: Mutex::new(LoginLimiter::default()),
            authenticators: crate::authenticator::Challenges::default(),
            passkeys: None,
            state: Mutex::new(state),
            secrets,
            catalog,
            model,
            events,
            revocations,
            stopping,
            tool_timeout,
            links: if worker_runtime.is_some() {
                ComputerLinks::with_hosted_workers()
            } else {
                ComputerLinks::new()
            },
            screens: crate::screens::Screens::default(),
            pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
            approvals: tokio::sync::Mutex::new(()),
            groups: crate::commands::GroupLocks::default(),
            computer_assignments: tokio::sync::Mutex::new(()),
            provider_writes: tokio::sync::Mutex::new(()),
            library: tokio::sync::Mutex::new(()),
            roles: tokio::sync::Mutex::new(()),
            instructions_only,
            plugins,
            plugin_indexes: crate::plugin_index::PluginIndexCache::default(),
            pairs: Mutex::new(PairLimiter::default()),
            device_polls: Mutex::new(PairLimiter::default()),
            pair_work: tokio::sync::Semaphore::new(ANONYMOUS_PAIR_PERMITS),
            start_ticket: Mutex::new(None),
            closed: AtomicBool::new(false),
            ws_clients: AtomicU64::new(0),
            live_sockets: AtomicU64::new(0),
            workers_running: AtomicU64::new(0),
            worker_runtime,
            runs: Arc::new(RunQueue::new()),
            uploads: Mutex::new(std::collections::HashMap::new()),
            ui,
            session_cookie,
            browser_host,
            browser_authority: Mutex::new(None),
            public_url,
            trusted_proxies: None,
            push,
            signins: tokio::sync::Mutex::new(HashMap::new()),
            signin_start: tokio::sync::Mutex::new(()),
            oauth: crate::oauth::OAuthClient::new(),
        })
    }

    /// Returns the origin the browser client uses for this Space.
    ///
    /// A trusted TLS proxy's origin when configured, otherwise the Space's
    /// stable browser hostname on the loopback port it bound. An authorization
    /// server sends the browser to exactly this origin, so it must be the one
    /// the Host guard and the session cookie name.
    pub(crate) fn browser_origin(&self) -> String {
        if let Some(public_url) = &self.public_url {
            return public_url.clone();
        }
        let port = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.url.clone())
            .and_then(|url| reqwest::Url::parse(&url).ok())
            .and_then(|url| url.port());
        match port {
            Some(port) => format!("http://{}:{port}", self.browser_host),
            None => format!("http://{}", self.browser_host),
        }
    }

    /// Returns the lock that serializes uploads in one Chat.
    ///
    /// Two uploads of the same bytes must not both record a File; a Bot's run
    /// holds its own lock and never waits on this one.
    fn upload_lock(&self, chat: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.uploads.lock().expect("upload lock");
        Arc::clone(
            locks
                .entry(chat)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Returns whether the Space has stopped accepting work.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Waits for every accepted upgrade handler to end, bounded.
    ///
    /// Each handler owns a server handle and the home lock lives as long as the
    /// last one, so a stop must wait for the handlers themselves: a fixed
    /// reference-count deadline could return while a starved handler still owned
    /// the lock. The count starts at the upgrade response, before axum spawns
    /// the task, so a handler the runtime has not polled yet is still counted.
    /// A handler stuck past the bound is reported and the stop continues: it
    /// must never hang, and the OS releases the lock at process exit anyway.
    async fn wait_for_accepted_sockets(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.live_sockets.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let sockets_left = self.live_sockets.load(Ordering::SeqCst);
        if sockets_left > 0 {
            tracing::warn!(
                target: "neha::space",
                event = "space.shutdown.sockets",
                remaining = sockets_left,
                "accepted sockets are still running after the stop deadline"
            );
        }
    }

    /// Refuses new work, then lets the queue drain.
    ///
    /// Accepted sockets are told to end: their handlers hold a server handle,
    /// and the home lock lives as long as the last one.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.stopping.send(());
    }

    /// Returns the home.
    #[must_use]
    pub fn home(&self) -> &Home {
        &self.home
    }

    /// Returns the router a listener serves.
    pub fn router(self: &Arc<Self>) -> Router {
        let router = Router::new()
            .route("/healthz", get(health))
            .route("/readyz", get(ready))
            .route("/metrics", any(metrics))
            .route("/api/join", post(join))
            .route("/api/login", post(login))
            .route("/api/passkey", get(passkey_list))
            .route("/api/passkey/{id}", delete(passkey_remove))
            .route("/api/passkey/register/start", post(passkey_register_start))
            .route(
                "/api/passkey/register/finish",
                post(passkey_register_finish),
            )
            .route("/api/passkey/login/start", post(passkey_login_start))
            .route("/api/passkey/login/finish", post(passkey_login_finish))
            .route("/api/me", get(me))
            .route("/api/diagnostics", get(diagnostics))
            .route("/api/logout", post(logout))
            .route("/api/push", get(push_status))
            .route(
                "/api/push/subscriptions",
                post(push_subscribe).delete(push_unsubscribe),
            )
            .route("/api/push/mute", post(push_mute))
            .route("/api/push/unmute", post(push_unmute))
            .route("/api/socket", get(socket))
            .route("/api/computer/socket", get(computer_socket))
            .route("/api/computer/screen", get(computer_screen))
            .route("/api/screens/{bot}", get(screen))
            .route("/api/computer/ticket", post(computer_ticket))
            .route("/api/computer/pair", post(computer_pair))
            .route("/api/computers/pair", post(computer_pair_start))
            .route("/api/computers/pair/{device}", post(computer_pair_poll))
            .route("/api/devices/login", post(device_login_start))
            .route("/api/devices/login/{device}", post(device_login_poll))
            .route(
                "/api/chats/{chat}/files",
                post(file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route("/api/files/{id}", get(file_download))
            .route(
                "/api/runs/{run}/actions/{action}/image",
                get(run_action_image),
            )
            .route("/api/bot/messages", post(bot_message))
            .route(
                "/api/bot/files",
                post(bot_file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route("/api/bot/files/{id}", get(bot_file_download))
            .route(
                "/api/bot/pages",
                post(bot_page_create).layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route(
                "/api/bot/pages/{page}",
                post(bot_page_save).layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route("/api/pages/{page}/content", get(page_content))
            .route("/api/mcp/signin/bind", get(mcp_sign_in_bind))
            .route("/api/mcp/signin/{key}/callback", get(mcp_sign_in_callback))
            .route("/api/mcp/card/sandbox", get(mcp_card_sandbox))
            .route("/api", any(api_not_found))
            .route("/api/", any(api_not_found))
            .route("/api/{*rest}", any(api_not_found));
        let router = if self.ui.is_some() {
            router.fallback(get(client_file))
        } else {
            router.route("/invite", get(invite_page))
        };
        router
            .route_layer(middleware::from_fn(matched_route))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .layer(middleware::from_fn_with_state(Arc::clone(self), guard))
            .layer(middleware::from_fn(trace_request))
            .with_state(Arc::clone(self))
    }

    /// Returns the invitation secret while the Space has no account.
    pub fn invite_secret(&self) -> Option<String> {
        self.invite
            .lock()
            .expect("invite lock")
            .as_ref()
            .map(|invite| invite.secret.clone())
    }

    fn consume_invite(&self) {
        *self.invite.lock().expect("invite lock") = None;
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
    worker_task: Option<JoinHandle<()>>,
}

impl Running {
    /// Returns the base URL.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns the URL the browser client uses.
    #[must_use]
    pub fn browser_url(&self) -> String {
        self.server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}:{}", self.browser_host, self.addr.port()))
    }

    /// Returns the public HTTPS origin, when the Space serves one.
    #[must_use]
    pub fn public_url(&self) -> Option<String> {
        self.server.public_url.clone()
    }

    /// Returns the browser invitation, when the Space has no Admin yet.
    #[must_use]
    pub fn browser_invite(&self) -> Option<String> {
        self.invite
            .as_ref()
            .map(|_| format!("{}/invite#{}", self.browser_url(), self.invite_secret()))
    }

    fn invite_secret(&self) -> String {
        self.invite
            .as_deref()
            .and_then(|invite| invite.split_once('#').map(|(_, secret)| secret.to_owned()))
            .unwrap_or_default()
    }

    /// Returns the Space's home.
    #[must_use]
    pub fn server_home(&self) -> std::path::PathBuf {
        self.home.root().to_path_buf()
    }

    /// Returns where the bytes of Files are stored.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Stops the server.
    ///
    /// It refuses new work first, then stops the queues, so a command that
    /// arrives during the stop cannot start a run. A run still working is
    /// abandoned the way it was before a stop. Accepted sockets are told to
    /// end; the stop waits for their handlers to return (bounded), then briefly
    /// for other in-flight requests, so the home becomes available again
    /// without racing the previous Space's teardown. A handler that is still
    /// running after the deadline is logged and the stop returns anyway: the OS
    /// releases the lock when the process exits.
    pub async fn shutdown(mut self) {
        self.server.close();
        self.server.runs.shutdown().await;
        if let Some(push) = self.push_task.take() {
            push.abort();
            let _ = push.await;
        }
        if let Some(worker) = self.worker_task.take() {
            worker.abort();
            let _ = worker.await;
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        self.server.wait_for_accepted_sockets().await;
        // Other request handlers (a streaming response, an HTTP call in flight)
        // hold a server handle without being counted above: give them the old
        // budget once the sockets are gone.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&self.server) > 1 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A dropped Running stops its work even when the caller did not wait
        // for `shutdown`. The push task holds the server, so leaving it alive
        // would also keep the record's event sender open.
        self.server.close();
        if let Some(task) = &self.task {
            task.abort();
        }
        if let Some(push) = &self.push_task {
            push.abort();
        }
        if let Some(worker) = &self.worker_task {
            worker.abort();
        }
    }
}

/// Notes old Vault files without importing or deleting them.
///
/// SQLite is authoritative after the upgrade. Old files may be the only copy of
/// a pre-upgrade value, so the start leaves them in place and tells the operator
/// that affected entries need to be filled again.
fn warn_legacy_vault_files(home: &Home) {
    let directory = home.root().join("secrets");
    let listing = match std::fs::read_dir(&directory) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.legacy_files.unreadable",
                error = %error,
                "cannot check for old Vault files; the start continues"
            );
            return;
        }
    };
    let mut found = 0usize;
    for file in listing.flatten() {
        if file
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("vault-") && name.ends_with(".key"))
        {
            found += 1;
        }
    }
    if found > 0 {
        tracing::warn!(
            target: "neha::vault",
            event = "vault.legacy_files",
            files = found,
            "old Vault files are ignored; affected entries need to be filled again"
        );
    }
}

/// Binds a home on loopback and starts serving it.
pub async fn start(home: Home, port: u16) -> Result<Running, ServerError> {
    start_with(
        home,
        port,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        public_url_from_env()?,
    )
    .await
}

/// Binds a home on loopback and starts serving it with a browser client.
pub async fn start_with_ui(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
) -> Result<Running, ServerError> {
    start_with_ui_public(home, port, ui, public_url_from_env()?).await
}

/// Starts a UI-serving Space with an explicit public origin.
///
/// The origin is a full `https://` origin. `--domain` builds one from a host;
/// tests pass an origin directly.
pub async fn start_with_ui_public(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    public_url: Option<String>,
) -> Result<Running, ServerError> {
    start_with(
        home,
        port,
        ui,
        neha_computer::local::DEFAULT_TIMEOUT,
        normalize_public_url(public_url)?,
    )
    .await
}

/// Binds a home on loopback and starts serving it with a tool time limit.
pub async fn start_with_tool_timeout(
    home: Home,
    port: u16,
    tool_timeout: Duration,
) -> Result<Running, ServerError> {
    start_with(home, port, None, tool_timeout, public_url_from_env()?).await
}

async fn start_with(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    public_url: Option<String>,
) -> Result<Running, ServerError> {
    start_with_workers(
        home,
        port,
        ui,
        tool_timeout,
        public_url,
        crate::workers::WorkerConfig::from_env(),
    )
    .await
}

/// Starts a Space with an explicit worker configuration, for tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_worker_config(
    home: Home,
    port: u16,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Running, ServerError> {
    start_with_workers(
        home,
        port,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        public_url_from_env()?,
        worker_config,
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

/// Validates the startup configuration and binds its listener.
///
/// Resolve the configuration in one place before the caller opens its home.
/// A hostname is resolved once here and every address is checked; the bound
/// address is checked again so a wildcard listener cannot pass by name. This
/// is the production entry, so it also reads the deployment's worker
/// configuration.
pub async fn prepare_start(port: u16, public_url: Option<String>) -> Result<Startup, ServerError> {
    prepare_start_with(port, public_url, crate::workers::WorkerConfig::from_env()).await
}

async fn prepare_start_with(
    port: u16,
    public_url: Option<String>,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Startup, ServerError> {
    let public_url = normalize_public_url(public_url)?;
    let trusted_proxies = TrustedProxies::from_env().map_err(ServerError::TrustedProxies)?;
    // A containerized Space listens on its private network so Caddy and its
    // workers can reach it; a Local Space keeps the loopback default. A
    // listener beyond this machine needs the TLS proxy its public origin names.
    let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let addresses = (bind.as_str(), port)
        .to_socket_addrs()
        .map_err(ServerError::Io)?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(ServerError::Io(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("{bind}:{port} resolves to no address"),
        )));
    }
    for address in &addresses {
        refuse_unencrypted_listener(*address, public_url.as_deref())?;
    }
    let mut last_error = None;
    let mut listener = None;
    for address in addresses {
        match TcpListener::bind(address).await {
            Ok(bound) => {
                listener = Some(bound);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let listener = listener.ok_or_else(|| {
        ServerError::Io(last_error.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no address to bind")
        }))
    })?;
    let addr = listener.local_addr()?;
    refuse_unencrypted_listener(addr, public_url.as_deref())?;

    Ok(Startup {
        listener,
        addr,
        public_url,
        trusted_proxies,
        worker_config,
    })
}

/// Starts a UI-serving Space from a prepared start.
pub async fn start_with_ui_prepared(
    home: Home,
    ui: Option<PathBuf>,
    startup: Startup,
) -> Result<Running, ServerError> {
    start_prepared(home, ui, neha_computer::local::DEFAULT_TIMEOUT, startup).await
}

async fn start_with_workers(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    public_url: Option<String>,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Running, ServerError> {
    let startup = prepare_start_with(port, public_url, worker_config).await?;
    start_prepared(home, ui, tool_timeout, startup).await
}

async fn start_prepared(
    home: Home,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    startup: Startup,
) -> Result<Running, ServerError> {
    crate::diagnostics::install_propagator();
    let _ = crate::metrics::install();
    if let Some(reason) = crate::metrics::token_problem() {
        tracing::warn!(
            target: "neha::metrics",
            event = "metrics.disabled",
            reason,
            "NEHA_METRICS_TOKEN is invalid, so the metrics endpoint stays closed"
        );
    }
    let ui_enabled = ui.is_some();
    if let Some(dir) = &ui
        && !dir.join("index.html").is_file()
    {
        return Err(ServerError::Ui(dir.clone()));
    }
    let Startup {
        listener,
        addr,
        public_url,
        trusted_proxies,
        worker_config,
    } = startup;
    let mut server =
        SpaceServer::open_with_ui_workers(home, ui, tool_timeout, public_url, worker_config)
            .await?;
    server.trusted_proxies = trusted_proxies;
    // A ceremony names the origin the browser loaded, which includes the
    // port a Space on port zero learns only after its listener is bound.
    let browser_origin = match &server.public_url {
        Some(public) => public.clone(),
        None => format!("http://{}:{}", server.browser_host, addr.port()),
    };
    server.passkeys = browser_origin
        .parse::<crate::passkey::Origin>()
        .ok()
        .and_then(|origin| crate::passkey::Passkeys::new(&origin).ok());
    let server = Arc::new(server);
    validate_client_directory(&server).await?;
    let browser_authority = match &server.public_url {
        Some(public) => public.strip_prefix("https://").unwrap_or(public).to_owned(),
        None => format!("{}:{}", server.browser_host, addr.port()),
    };
    *server
        .browser_authority
        .lock()
        .expect("browser authority lock") = Some(browser_authority);
    if let Ok(mut state) = server.state.lock() {
        state.url = Some(format!("http://{addr}"));
    }
    // Capture the cursor before recovery. A run that recovery fails during
    // startup is a RunFinished and belongs to this start's notification stream.
    let push_cursor = server.store.last_seq().await.map_err(ServerError::Store)?;
    recover_interrupted(&server.store, &server.state).await?;
    server.catalog.clone().spawn_background();
    reconcile_pairings(&server).await?;
    // The record is the truth about Computers: a token whose Computer the
    // replay does not hold is an orphan from a crash between a pairing's token
    // write and its append, and must not authenticate anything.
    let recorded: Vec<Id> = server
        .state
        .lock()
        .map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?
        .computers
        .keys()
        .copied()
        .collect();
    server
        .identity
        .forget_unrecorded_computer_tokens(&recorded)
        .await?;
    // A local ticket binds one start of the Space: the previous start's
    // tickets are void before this one issues its own for the Admin.
    ticket::clear(&server.identity).await?;
    // The standard configuration directory is the only place the file lives.
    // A Space clears and writes only its own `spaces/<home-key>` folder, so
    // starting one Space never removes another Space's waiting ticket. When
    // neither XDG_CONFIG_HOME nor HOME names a directory no file ticket is
    // issued; a pairing takes its ticket from the signed-in CLI instead.
    let ticket_path = ticket::path(&server.home);
    if let Some(path) = &ticket_path {
        ticket::remove_file(path).await?;
    }
    let start_ticket = match (server.identity.owner_account().await?, ticket_path) {
        (Some(admin), Some(path)) => {
            let url = format!("http://{addr}");
            let start = ticket::issue_for_start(&server.identity, &path, admin.id, &url).await?;
            *server.start_ticket.lock().expect("start ticket lock") = Some(start.clone());
            Some(start)
        }
        (Some(_), None) | (None, _) => None,
    };
    // Start after recovery so the follower catches up through the ordered store
    // and can notify the runs recovery just failed. `wake_all` runs after this
    // spawn, and the task's catch-up covers the window before its subscription.
    let push_task = crate::push::spawn(Arc::clone(&server), push_cursor);
    let worker_task = server
        .worker_runtime
        .clone()
        .map(|runtime| crate::workers::spawn(Arc::clone(&server), runtime));
    server.runs.wake_all(&server);
    let invite_base = server
        .public_url
        .clone()
        .unwrap_or_else(|| format!("http://{addr}"));
    let invite = server
        .invite_secret()
        .map(|secret| format!("{invite_base}/invite#{secret}"));
    let router = server.router();
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    tracing::info!(
        target: "neha::space",
        event = "space.start",
        version = env!("CARGO_PKG_VERSION"),
        schema_version = crate::schema::SCHEMA_VERSION,
        protocol_version = neha::surface::PROTOCOL_VERSION,
        addr = %addr,
        public_origin = server.public_url.as_deref().unwrap_or(""),
        storage_kind = storage_kind(&server.storage),
        worker_mode = server.worker_runtime.is_some(),
        ui = ui_enabled,
        "the Space is serving"
    );

    Ok(Running {
        addr,
        invite,
        local_ticket: start_ticket.map(|start| start.path),
        browser_host: server.browser_host.clone(),
        home: server.home().clone(),
        storage: server.storage.clone(),
        server,
        task: Some(task),
        push_task: Some(push_task),
        worker_task,
    })
}

/// Records the matched route template on the response.
///
/// The raw path is client-controlled and can name a file; only the router's
/// template (`/api/chats/{chat}/files`) may reach a diagnostic.
async fn matched_route(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|matched| matched.as_str().to_owned());
    let mut response = next.run(request).await;
    if let Some(route) = route {
        response.extensions_mut().insert(MatchedRoute(route));
    }
    response
}

/// The label for the request method; an unusual method gets `OTHER`, so a
/// client cannot put arbitrary text into the field.
fn method_label(method: &axum::http::Method) -> &'static str {
    match *method {
        axum::http::Method::GET => "GET",
        axum::http::Method::POST => "POST",
        axum::http::Method::PUT => "PUT",
        axum::http::Method::DELETE => "DELETE",
        axum::http::Method::PATCH => "PATCH",
        axum::http::Method::HEAD => "HEAD",
        axum::http::Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

/// Names every request, joins its W3C trace, and records its outcome.
async fn trace_request(request: Request, next: Next) -> Response {
    use tracing::Instrument as _;

    let method = method_label(request.method());
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
                })
        })
        .map(str::to_owned)
        .unwrap_or_else(crate::diagnostics::request_id);
    let parent = crate::diagnostics::inbound_parent(request.headers());
    let span = tracing::info_span!(
        target: "neha::http",
        "http.request",
        request_id = %request_id,
        "http.request.method" = method,
        route = tracing::field::Empty,
        otel.kind = "server",
    );
    crate::diagnostics::set_parent(&span, parent.clone());

    let started = Instant::now();
    let response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    let route = response
        .extensions()
        .get::<MatchedRoute>()
        .map_or("unmatched", |route| route.0.as_str());
    let cause = response
        .extensions()
        .get::<ErrorCause>()
        .map_or("internal", |cause| cause.0);
    span.record("route", route);
    let elapsed = started.elapsed();
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let instruments = crate::metrics::install();
    instruments.http_request(route, method, status.as_u16(), elapsed.as_secs_f64());
    if status.is_server_error() {
        instruments.internal_error("http");
    }
    span.in_scope(|| {
        tracing::debug!(
            target: "neha::http",
            event = "http.request",
            request_id = %request_id,
            method,
            route,
            status = status.as_u16(),
            duration_ms,
            "request finished"
        );
        if status.is_server_error() {
            tracing::error!(
                target: "neha::http",
                event = "http.failed",
                request_id = %request_id,
                status = status.as_u16(),
                error_kind = cause,
                "the request answered with a server error"
            );
        }
    });

    let mut response = response;
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }
    let traceparent = crate::diagnostics::response_traceparent(&span, &parent);
    if let Ok(value) = HeaderValue::from_str(&traceparent) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("traceparent"), value);
    }

    response
}

async fn guard(State(server): State<Arc<SpaceServer>>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let host = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let Some(host) = host.as_deref() else {
        tracing::warn!(target: "neha::security", event = "security.reject", reason = "host", "a request named no valid Host");
        return ApiError::forbidden("the Host header must name this Space").into_response();
    };
    let browser_host = is_browser_authority(&server, host);
    if !loopback_host(host) && !browser_host {
        tracing::warn!(target: "neha::security", event = "security.reject", reason = "host", "a request named no valid Host");
        return ApiError::forbidden("the Host header must name this Space").into_response();
    }
    let origin = request
        .headers()
        .get(ORIGIN)
        .and_then(|value| value.to_str().ok());
    let bearer = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("Bearer "));
    if let Some(origin) = origin {
        let same_site = same_authority(origin, host, server.browser_scheme());
        if (!same_site || !browser_host) && !bearer {
            tracing::warn!(target: "neha::security", event = "security.reject", reason = "origin", "a browser Origin did not name this Space");
            return ApiError::forbidden("a browser Origin must name this Space").into_response();
        }
    }

    let mut response = next.run(request).await;
    add_security_headers(&mut response, &server, host);
    if path == "/healthz" || path == "/api" || path.starts_with("/api/") {
        response
            .headers_mut()
            .insert("cache-control", HeaderValue::from_static("no-store"));
    }
    response
}

/// Adds the headers every response uses, and HSTS on a public origin.
fn add_security_headers(response: &mut Response, server: &SpaceServer, host: &str) {
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    // A route that answers documents of its own states the frame policy it
    // needs; the Space-wide DENY stays for everything else.
    if !headers.contains_key("x-frame-options") {
        headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    }
    // A route may bring its own policy (the Card sandbox proxy does); it is
    // the narrower one, so it wins over the Space-wide policy.
    if !headers.contains_key("content-security-policy")
        && let Ok(value) = HeaderValue::from_str(&content_security_policy(server, host))
    {
        headers.insert("content-security-policy", value);
    }
    if server.public_url.is_some() {
        headers.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
}

/// Names the origin the client may load from and talk to.
fn content_security_policy(server: &SpaceServer, host: &str) -> String {
    let (http, ws) = match &server.public_url {
        Some(public) => (public.clone(), public.replacen("https://", "wss://", 1)),
        None => (format!("http://{host}"), format!("ws://{host}")),
    };
    format!(
        "default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; \
         form-action 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
         font-src 'self'; manifest-src 'self'; worker-src 'self'; \
         connect-src 'self' {http} {ws}"
    )
}

fn same_authority(origin: &str, host: &str, scheme: &str) -> bool {
    let Some((origin_scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    // A local Space serves plain HTTP; a trusted TLS proxy presents https.
    // Accepting the other scheme would either claim transport security the
    // listener does not provide or break a real https page.
    if origin_scheme != scheme {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or(rest);
    canonical_authority(authority, scheme)
        .zip(canonical_authority(host, scheme))
        .is_some_and(|(origin, host)| origin == host)
}

/// Returns the host and non-default port of an authority, lowercased.
fn canonical_authority(value: &str, scheme: &str) -> Option<String> {
    let (host, port) = split_authority(value)?;
    let default = if scheme == "https" { 443 } else { 80 };
    let port = match port {
        None => None,
        Some(port) => {
            let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
            (port != default).then_some(port)
        }
    };
    let host = host.to_ascii_lowercase();
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host
    };
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// Returns whether `host` is the authority the browser uses for this Space.
fn is_browser_authority(server: &SpaceServer, host: &str) -> bool {
    let scheme = server.browser_scheme();
    match server.browser_authority() {
        Some(expected) => canonical_authority(&expected, scheme)
            .zip(canonical_authority(host, scheme))
            .is_some_and(|(expected, host)| expected == host),
        None => split_authority(host)
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(&server.browser_host)),
    }
}

fn public_url_from_env() -> Result<Option<String>, ServerError> {
    let Some(value) = std::env::var_os("NEHA_PUBLIC_URL") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .ok_or_else(|| ServerError::PublicUrl("the public URL is not UTF-8".to_owned()))?;
    normalize_public_url(Some(value.to_owned()))
}

/// Validates a public HTTPS origin and returns its canonical form.
///
/// `--domain` builds `https://<domain>`; `NEHA_PUBLIC_URL` supplies a full
/// origin. Both end here, so the Space stores one canonical origin.
fn normalize_public_url(public_url: Option<String>) -> Result<Option<String>, ServerError> {
    let Some(value) = public_url else {
        return Ok(None);
    };
    let url = reqwest::Url::parse(&value)
        .map_err(|error| ServerError::PublicUrl(format!("{value}: {error}")))?;
    if url.scheme() != "https" {
        return Err(ServerError::PublicUrl(
            "the public URL must use https".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ServerError::PublicUrl(
            "the public URL must not carry credentials".to_owned(),
        ));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(ServerError::PublicUrl(
            "the public URL must be an origin with no path, query, or fragment".to_owned(),
        ));
    }
    Ok(Some(url.origin().ascii_serialization()))
}

fn loopback_host(value: &str) -> bool {
    let Some((host, port)) = split_authority(value) else {
        return false;
    };
    if let Some(port) = port
        && !port.parse::<u16>().is_ok_and(|port| port != 0)
    {
        return false;
    }

    host == "localhost"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Refuses a listener beyond this machine without a public origin.
///
/// A TLS proxy terminates the public connection and forwards to a Space that
/// listens on a private address. Without a configured public origin there is
/// no such proxy, so serving the private address would offer the Space in
/// plaintext to everything that can reach it.
fn refuse_unencrypted_listener(
    addr: SocketAddr,
    public_url: Option<&str>,
) -> Result<(), ServerError> {
    if addr.ip().is_loopback() || public_url.is_some() {
        return Ok(());
    }

    Err(ServerError::UnencryptedListener(format!(
        "a Space that listens beyond this machine needs a TLS proxy: pass --domain or set \
         NEHA_PUBLIC_URL, or keep NEHA_BIND on loopback (it names {addr})"
    )))
}

fn split_authority(value: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = value.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?)
        };
        return Some((host, port));
    }
    match value.split_once(':') {
        Some((host, port)) if !port.contains(':') => Some((host, Some(port))),
        Some(_) => None,
        None => Some((value, None)),
    }
}

fn path_identity(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// Returns the stable browser hostname for a Space.
///
/// A cookie is scoped to a host but not a port. A dedicated `*.localhost`
/// hostname keeps the browser session off shared loopback aliases and other
/// local services.
fn browser_host(home: &Path) -> String {
    let digest = Sha256::digest(path_identity(home));
    let suffix: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("neha-{suffix}.localhost")
}

async fn validate_client_directory(server: &SpaceServer) -> Result<(), ServerError> {
    let Some(dir) = &server.ui else {
        return Ok(());
    };
    let root = tokio::fs::canonicalize(dir)
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    let index = tokio::fs::canonicalize(root.join("index.html"))
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    if !index.starts_with(&root) || !index.is_file() {
        return Err(ServerError::Ui(dir.clone()));
    }
    let home = tokio::fs::canonicalize(server.home.root())
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    if root.starts_with(&home) || home.starts_with(&root) {
        return Err(ServerError::UiOverlapsHome(dir.clone()));
    }
    // The standard configuration directory holds the plaintext local ticket
    // (and the saved Computer credential). A static root that can reach it
    // would serve the secret as a File, and the file's 0600 mode would not
    // stop the Space itself from reading it. The check is by path, so it also
    // covers a ticket folder the current start has not created yet.
    if let Some(config) = crate::ticket::configuration_directory(&server.home) {
        let config = resolve_path(&config)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        if root.starts_with(&config) || config.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }
    // A credential file named in the environment is hidden from Bots like the
    // saved pairing; a static root that can reach it (or its folder) would
    // hand the secret to a caller that has not signed in.
    if let Some(credential) = std::env::var_os("NEHA_CREDENTIAL").map(PathBuf::from) {
        let credential = resolve_path(&credential)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        let parent = credential
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| credential.clone());
        if root.starts_with(&parent)
            || parent.starts_with(&root)
            || credential.starts_with(&root)
            || root == credential
        {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }
    // The daemon's machine configuration directory holds `computer.json`,
    // which carries a Computer's credential; a static root that reaches it
    // would serve that bearer to a caller that has not signed in.
    if let Some(computer_home) = std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from) {
        let directory = resolve_path(&computer_home)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        if root.starts_with(&directory) || directory.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }

    Ok(())
}

/// Resolves `path` to an absolute path even when it does not exist yet.
///
/// The deepest existing ancestor is canonicalized and the missing names are
/// appended, so the result follows symlinks of the part that exists while the
/// rest is compared by name.
async fn resolve_path(path: &Path) -> Result<PathBuf, std::io::Error> {
    let mut path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match tokio::fs::canonicalize(&path).await {
            Ok(mut resolved) => {
                for name in missing.iter().rev() {
                    resolved.push(name);
                }

                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = path.file_name().map(|name| name.to_os_string()) else {
                    return Err(error);
                };
                path.pop();
                missing.push(name);
                if path.as_os_str().is_empty() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn ready(State(server): State<Arc<SpaceServer>>) -> Response {
    if server.is_closed() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "shutting_down"})),
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(serde_json::json!({"status": "ready"}))).into_response()
    }
}

async fn metrics(
    State(server): State<Arc<SpaceServer>>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Response {
    let Some(expected) = crate::metrics::token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method != axum::http::Method::GET {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(axum::http::header::ALLOW, "GET")],
        )
            .into_response();
    }
    let supplied = bearer(&headers).unwrap_or("");
    let authorized = supplied.len() == expected.len()
        && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let instruments = crate::metrics::install();
    instruments.scrape();
    let (queued, running, waiting) = server.state.lock().ok().map_or((0, 0, 0), |state| {
        let mut queued = 0_u64;
        let mut running = 0_u64;
        let mut waiting = 0_u64;
        for run in state.runs.values() {
            match run.status {
                crate::state::RunStatus::Queued => queued += 1,
                crate::state::RunStatus::Running => running += 1,
                crate::state::RunStatus::Waiting => waiting += 1,
                crate::state::RunStatus::Succeeded
                | crate::state::RunStatus::Failed
                | crate::state::RunStatus::Cancelled => {}
            }
        }
        (queued, running, waiting)
    });
    instruments.runs_queued.record(queued, &[]);
    instruments.runs_running.record(running, &[]);
    instruments.runs_waiting.record(waiting, &[]);
    instruments
        .ws_clients
        .record(server.ws_clients.load(Ordering::Relaxed), &[]);
    instruments
        .computers_connected
        .record(server.links.connected() as u64, &[]);
    instruments
        .workers_running
        .record(server.workers_running.load(Ordering::Relaxed), &[]);
    let seq = server
        .store
        .last_seq()
        .await
        .map_or(0, |seq| u64::try_from(seq.as_i64()).unwrap_or(0));
    instruments.record_seq.record(seq, &[]);
    let bytes = std::fs::metadata(server.home.db_path())
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    instruments.record_bytes.record(bytes, &[]);

    match instruments.render() {
        Ok(body) => (
            [
                (CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"),
                (CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn api_not_found() -> Response {
    ApiError::not_found("no such API route").into_response()
}

/// The query the bind route carries.
#[derive(Deserialize)]
struct SignInBindQuery {
    /// The sign-in the start answered with.
    sign_in: Id,
}

/// The query an authorization server returns the browser with.
#[derive(Deserialize)]
struct SignInCallbackQuery {
    /// The authorization code, when the person approved.
    #[serde(default)]
    code: Option<String>,
    /// The state token the plan named.
    #[serde(default)]
    state: Option<String>,
    /// The authorization server's error, when it refused or failed. It is
    /// never rendered or polled.
    #[serde(default)]
    error: Option<String>,
    /// The issuer the authorization server named, when it names one here
    /// (RFC 9207): the plan's issuer checked byte for byte.
    #[serde(default)]
    iss: Option<String>,
}

/// The page a finished sign-in shows.
///
/// The pages are fixed: the browser's history must not keep the state token,
/// the code, or a token endpoint's error, so none of them is ever rendered.
const SIGN_IN_FINISHED_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>MCP sign-in finished</title></head><body><h1>MCP sign-in finished</h1>\
<p>The Space stored the credential. You can close this window and return to Neha.</p></body></html>";

/// The page a sign-in that did not finish shows.
const SIGN_IN_FAILED_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>MCP sign-in failed</title></head><body><h1>MCP sign-in failed</h1>\
<p>The sign-in did not finish. You can close this window and try again from Neha.</p></body></html>";

fn sign_in_page(status: StatusCode, page: &'static str) -> Response {
    (
        status,
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        page,
    )
        .into_response()
}

/// The fixed page one Card's sandbox is mounted in.
///
/// The page is same-origin with the Space but shows nothing of it: its one job
/// is to put the untrusted app document in a frame that shares no origin with
/// the Space and to relay messages between that frame and the page that
/// mounted it. The app's bytes never pass through this page's markup, so the
/// host parses no remote HTML; a `mount` message hands them to a frame's
/// `srcdoc` behind the app's own Content Security Policy.
///
/// The relay is bound to the mounted document, not to the frame's window: a
/// WindowProxy survives the untrusted document navigating itself, so a
/// replacement document would otherwise inherit the relay. The page injects a
/// trusted script ahead of the app's markup; that script opens one
/// `MessageChannel`, keeps one half in the app's realm, and transfers the
/// other half to this page. From then on app→host data crosses only through
/// the port, and a document that replaces the mounted one never held it, so it
/// can neither receive host data nor speak as the app. The injected script
/// stands an `EventTarget` in for the app's replaceable `parent` property, so
/// the app's ordinary `window.parent.postMessage` calls leave over the port and
/// the source of a message it receives compares equal to `window.parent`. The
/// load watch still reports a navigation, so the host revokes the relay even
/// when the frame leaves the document the host mounted.
///
/// The page fills the frame that the host allocates: a zero-margin document
/// with no scrolling, and the app's frame absolutely positioned over it, so
/// the app's viewport is the space the host gave the sandbox rather than the
/// default body box.
const CARD_SANDBOX_PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Neha app sandbox</title>
<style>
html,body{margin:0;padding:0;height:100%;overflow:hidden}
</style>
</head>
<body>
<template id="neha-card-frame"><iframe sandbox="allow-scripts" style="position:absolute;inset:0;width:100%;height:100%;border:0"></iframe></template>
<script>
(function () {
  "use strict";
  var parentWindow = window.parent;
  var inner = null;
  var mounted = false;
  var inert = false;
  var port = null;

  function post(message) {
    try {
      parentWindow.postMessage(message, "*");
    } catch (_) {
      // A relay never throws into the page.
    }
  }

  function escapeAttribute(value) {
    return String(value)
      .replace(/&/g, "&amp;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  // The trusted script the page injects into the app's document ahead of the
  // app's markup. It runs in the app's realm, so it can stand between the app
  // and the one host window that realm may speak to. It carries no secret: the
  // channel it opens is the only line either direction.
  function appRelay() {
    "use strict";
    var hostWindow = window.parent;
    // Capture the one window message path the app's realm has before the app's
    // own `parent` is replaced: the channel's other half leaves through it.
    var sendToHost = hostWindow.postMessage.bind(hostWindow);
    var channel = new MessageChannel();
    var appPort = channel.port1;
    var hostPort = channel.port2;
    // The object the app sees as `window.parent`. An app says
    // `window.parent.postMessage(message)`; the stand-in sends it over the
    // app's half of the channel, whose other half only this page holds. It is
    // an `EventTarget`, so a listener can compare a received message's source
    // with `window.parent` and find the parent it trusts.
    class Bridge extends EventTarget {
      postMessage(message, _targetOrigin, transfer) {
        appPort.postMessage(message, Array.isArray(transfer) ? transfer : []);
      }
    }
    var appParent = new Bridge();
    // Host payloads arrive on the same channel and leave as ordinary window
    // messages from the app's own parent, which is where an app's listener
    // expects them. The port is the only way in: a document that replaces this
    // one never held it. A browser admits only a Window or a MessagePort as a
    // message event's source, so the event is created with the channel's port
    // as the source and then names the visible parent as its source: what the
    // app reads is `window.parent`, just as if the host window had sent it.
    appPort.onmessage = function (event) {
      var message = new MessageEvent("message", {
        data: event.data,
        source: appPort,
      });
      Object.defineProperty(message, "source", { value: appParent });
      window.dispatchEvent(message);
    };
    // `parent` is a replaceable property of the app's own window: the relay
    // stands in for it, so every message the app sends leaves over the
    // channel. A document that replaces this one never ran the relay, so it
    // has no channel at all.
    try {
      Object.defineProperty(window, "parent", {
        value: appParent,
        configurable: true,
      });
    } catch (_) {
      window.parent = appParent;
    }
    // Hand the other half of the channel to the page that mounted this
    // document. The transfer is one-time, and the page keeps only the first
    // one it receives.
    sendToHost({ __nehaPort: true }, "*", [hostPort]);
  }

  function closePort() {
    if (!port) return;
    try {
      port.close();
    } catch (_) {}
    port = null;
  }

  function navigated() {
    if (inert) return;
    inert = true;
    closePort();
    post({ neha: "sandbox-navigation" });
    if (inner) {
      // Blank the navigated document: the frame is inert from here, and the
      // blank page loads once more under the guard above.
      try {
        inner.setAttribute("srcdoc", "");
      } catch (_) {}
    }
  }

  function mount(data) {
    if (mounted) return;
    if (typeof data.html !== "string" || typeof data.csp !== "string") return;
    mounted = true;
    var template = document.getElementById("neha-card-frame");
    var frame = template.content.firstElementChild.cloneNode(true);
    // The app's policy is the first thing in the document, so the browser
    // applies it before it parses the app's own bytes, which are never parsed
    // here.
    // The relay script follows the policy, before the app's markup, and it
    // takes no argument: nothing secret is ever written into the app document.
    frame.srcdoc =
      '<meta http-equiv="Content-Security-Policy" content="' +
      escapeAttribute(data.csp) +
      '">' +
      "<scr" +
      "ipt>(" +
      appRelay.toString() +
      ")();</scr" +
      "ipt>" +
      data.html;
    var firstLoad = true;
    frame.addEventListener("load", function () {
      // The mount's own load is the app document; a later one means the
      // untrusted document navigated itself.
      if (firstLoad) {
        firstLoad = false;
        return;
      }
      navigated();
    });
    inner = frame;
    document.body.appendChild(frame);
  }

  window.addEventListener("message", function (event) {
    var data = event.data;
    if (event.source === parentWindow) {
      if (!data || typeof data !== "object") return;
      if (data.neha === "mount") {
        mount(data);
        return;
      }
      if (inert) return;
      if (data.neha === "sandbox-post" && port) {
        try {
          port.postMessage(data.payload);
        } catch (_) {
          // A payload the frame cannot take is dropped, not thrown.
        }
      }
      return;
    }
    if (!inner || event.source !== inner.contentWindow) return;
    if (inert) return;
    // The mounted document hands over one half of its channel exactly once,
    // during its bootstrap. That window message is the only one this page ever
    // takes from the frame: app data arrives over the port, and a document
    // that replaces the mounted one holds no port, so its window messages are
    // dropped.
    if (data && typeof data === "object" && data.__nehaPort === true && !port) {
      if (!event.ports || event.ports.length !== 1) return;
      port = event.ports[0];
      port.onmessage = function (message) {
        if (inert) return;
        post({ neha: "sandbox-message", payload: message.data });
      };
    }
  });

  post({ neha: "sandbox-ready" });
})();
</script>
</body>
</html>
"##;

/// The policy the page that mounts a Card's sandbox runs under.
///
/// The page needs its own inline relay script and the one frame it builds; it
/// needs no image, style, connection, or object. The app's frame is a
/// `srcdoc` document, which inherits this policy: creating it is not a fetch,
/// so `frame-src` does not gate the initial mount, but it does gate every
/// navigation the app's frame starts afterwards.
// The proxy only runs its own inline relay script and the untrusted app
// document carries its own policy. A `srcdoc` frame inherits its embedder's
// policy, so this header must not block a resource the card's policy names:
// it allows the categories an app may use (HTTPS or the loopback origins a
// card's policy can name) and the card's meta policy narrows the intersection.
// `base-uri` is one of those categories: a card's `baseUriDomains` are stored
// as origins the proxy's own policy must also admit, so it names the same
// origins rather than locking the base down. It names no default-src and no
// frame-src: the route appends exactly one frame-src, built from the Card's
// policy ([`card_sandbox_policy`]), because the first occurrence of a
// directive is the one a browser applies.
const CARD_SANDBOX_CSP: &str = "script-src 'unsafe-inline' https: http://127.0.0.1:* http://localhost:*; style-src 'unsafe-inline' https: http://127.0.0.1:* http://localhost:*; img-src data: https: http://127.0.0.1:* http://localhost:*; font-src data: https: http://127.0.0.1:* http://localhost:*; media-src data: https: http://127.0.0.1:* http://localhost:*; connect-src https: http://127.0.0.1:* http://localhost:*; base-uri https: http://127.0.0.1:* http://localhost:*; object-src 'none'";

/// The query the sandbox proxy page carries.
#[derive(Deserialize)]
struct CardSandboxQuery {
    /// The Card's effective policy, percent-encoded by the page that mounts
    /// it. Only its `frame-src` source list is read.
    #[serde(default)]
    csp: Option<String>,
}

/// The policy the fixed sandbox page is served under, with the Card's frame
/// sources appended.
///
/// The inherited categories are [`CARD_SANDBOX_CSP`] unchanged; `frame-src` is
/// the one directive the mounting page decides, because it governs where the
/// app's frame itself may navigate. The sources are validated origins (see
/// [`crate::mcp::sandbox_frame_sources`]), so no attacker text can reach the
/// header, and a Card that names none gets `'none'`: a fallback only ever
/// narrows the navigation this header admits.
fn card_sandbox_policy(frame_sources: &[String]) -> String {
    let frame = if frame_sources.is_empty() {
        "'none'".to_owned()
    } else {
        frame_sources.join(" ")
    };
    let inherited = CARD_SANDBOX_CSP;
    format!("{inherited}; frame-src {frame}")
}

/// Answers the fixed page one Card's sandbox is mounted in.
///
/// The route needs no session: the page carries no record data and no
/// credential, and the only app it hosts is a frame the client mounts from a
/// Card the Space already gave it. It is served under its own policy, so a
/// page that loads it cannot use it to reach anything the Space offers. The
/// Card's policy arrives as a query parameter, because only the page that
/// embeds the sandbox knows which Card it mounts; its `frame-src` list is what
/// stops the app's frame navigating to an origin the Card did not declare.
async fn mcp_card_sandbox(query: Result<Query<CardSandboxQuery>, QueryRejection>) -> Response {
    let policy = query.ok().and_then(|Query(query)| query.csp);
    let header = card_sandbox_policy(&crate::mcp::sandbox_frame_sources(policy.as_deref()));
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (CACHE_CONTROL, "no-store".to_owned()),
            (HeaderName::from_static("content-security-policy"), header),
            // The client mounts this page in a frame of its own origin; the
            // Space-wide `DENY` would take the sandbox away from it.
            (
                HeaderName::from_static("x-frame-options"),
                "SAMEORIGIN".to_owned(),
            ),
        ],
        CARD_SANDBOX_PAGE,
    )
        .into_response()
}

/// The name of the cookie that binds one browser flow to its browser.
///
/// The sign-in's id is part of the name, and a UUID's text is letters, digits,
/// and hyphens, which a cookie name admits. The distinct name is what keeps two
/// flows of one account apart: an older flow's bind answer that reaches the
/// browser after a newer flow bound it writes its own name, so the browser
/// keeps the newer flow's binding instead of overwriting it.
fn sign_in_cookie_name(sign_in: Id) -> String {
    format!("{SIGN_IN_COOKIE_PREFIX}_{sign_in}")
}

/// The cookie that binds one browser flow to the browser that started it.
///
/// The cookie is first-party: the bind route runs on the Space's own origin,
/// so the authorization server's redirect carries it back. It is scoped to the
/// sign-in paths, script cannot read it, and it lasts no longer than the flow.
fn sign_in_cookie(sign_in: Id, nonce: &str, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{}={nonce}; Path=/api/mcp/signin; HttpOnly; SameSite=Lax; Max-Age={}{secure}",
        sign_in_cookie_name(sign_in),
        SIGN_IN_TTL.as_secs()
    )
}

/// The header that clears one flow's binding once the callback consumed it.
fn sign_in_cookie_cleared(sign_in: Id, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{}=; Path=/api/mcp/signin; HttpOnly; SameSite=Lax; Max-Age=0{secure}",
        sign_in_cookie_name(sign_in)
    )
}

/// Answers one browser step with a page that also clears the flow's binding
/// cookie.
fn sign_in_response(
    server: &SpaceServer,
    sign_in: Id,
    status: StatusCode,
    page: &'static str,
) -> Response {
    let mut response = sign_in_page(status, page);
    if let Ok(value) = HeaderValue::from_str(&sign_in_cookie_cleared(
        sign_in,
        server.public_url.is_some(),
    )) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

/// Binds one browser flow to the browser that started it.
///
/// The route is same-origin and first-party. A page of this Space opens it
/// with `window.open` on the Space's own origin; that is a same-site
/// top-level navigation, so the browser sends the initiating account's
/// `SameSite=Strict` session cookie. A browser flow requires that session and
/// checks it is the account that started the sign-in before it sets the nonce
/// cookie: a URL forwarded to another browser gets a generic failure page that
/// names neither the sign-in nor the account, and nothing is set.
///
/// A command line flow is different: the authenticated command line is the
/// initiator, and its finish is an authenticated command, so the browser that
/// opens the bind URL need not be signed in to this Space (a fresh browser
/// profile has no session at all). Such a flow binds without a session and
/// redirects to the provider, but sets no nonce cookie: the loopback receiver
/// and the authenticated finish are what bind the second hop, and a command
/// line flow owns no browser binding.
///
/// Only a pending flow may bind. A finished, failed, replaced, or exchanging
/// one already has or had its browser, so binding it again reads the same
/// failure page and sets nothing: a terminal flow's bind must not displace the
/// binding of the flow that replaced it.
///
/// The initiating browser's session is authenticated before the flow's record
/// is checked, and the check and the answer are one critical section under the
/// sign-ins lock: a flow a second start replaced while this request was
/// authenticating is refused instead of being answered from a snapshot taken
/// before the wait. Each flow's cookie carries its own name (see
/// [`sign_in_cookie_name`]), so a bind answer decided just before a
/// replacement writes only the older flow's name and cannot disturb the newer
/// flow's binding even when the browser receives it later.
///
/// The authorization server's redirect back is cross-site and the callback
/// route therefore never asks for the session cookie; the nonce cookie binds
/// the second hop to the browser the first hop ran in.
async fn mcp_sign_in_bind(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<SignInBindQuery>,
) -> Response {
    // A command line flow's browser needs no Space session, so first read which
    // kind of flow the URL names. Only that immutable flag is read here; the
    // whole record is read again under the lock below, after the identity
    // lookup, so a replacement meanwhile is still seen.
    let cli = {
        let signins = server.signins.lock().await;
        signins
            .get(&query.sign_in)
            .is_some_and(|pending| pending.cli)
    };
    // Authenticate the initiating browser before the flow's record is read: the
    // identity lookup may wait, and a flow a second start replaces while it does
    // must be refused by the check under the lock, not answered from a snapshot
    // taken before the wait.
    let session = if cli {
        None
    } else {
        match browser_session(&server, &headers).await {
            Some(session) => Some(session),
            None => return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE),
        }
    };
    // Decide and build the whole answer under the lock, and await nothing after
    // releasing it: a second start cannot replace the flow between the checks
    // and the Set-Cookie the browser receives.
    let mut signins = server.signins.lock().await;
    commands::sweep_sign_ins(&mut signins);
    // An unknown or expired sign-in and a foreign browser all read the same
    // page: it names neither the sign-in nor the account.
    let Some(pending) = signins.get(&query.sign_in) else {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    };
    // Only a flow still waiting for its browser may bind. A flow that is
    // exchanging, finished, failed, or replaced has already been spent (or was
    // replaced by one whose binding this browser holds), so its bind sets no
    // cookie.
    if !matches!(pending.status, SignInStatus::Pending) {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    }
    if pending.created_at.elapsed() >= SIGN_IN_TTL {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    }
    // Only the account that started a browser flow lets its browser bind the
    // flow. Another account learns nothing: the failure names neither the
    // sign-in nor the account it belongs to. A command line flow's bind is
    // authenticated by the command that started it, not by this browser.
    if !pending.cli {
        let Some(session) = session.as_ref() else {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        };
        if pending.account != session.id {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
    }
    let mut response = StatusCode::FOUND.into_response();
    let response_headers = response.headers_mut();
    // The nonce cookie is the browser flow's binding, and its name carries this
    // flow's sign-in, so no other flow writes it. A command line flow sets
    // none: it owns no browser binding.
    if !pending.cli
        && let Ok(cookie) = HeaderValue::from_str(&sign_in_cookie(
            query.sign_in,
            &pending.nonce,
            server.public_url.is_some(),
        ))
    {
        response_headers.insert(SET_COOKIE, cookie);
    }
    if let Ok(location) = HeaderValue::from_str(pending.plan.authorize_url.as_str()) {
        response_headers.insert(axum::http::header::LOCATION, location);
    }
    if let Ok(value) = HeaderValue::from_str("no-store") {
        response_headers.insert(CACHE_CONTROL, value);
    }
    response
}

/// Finishes a browser sign-in.
///
/// The route needs no session cookie: a browser navigation arrives from the
/// authorization server without one. It is authenticated by the state token,
/// by the nonce cookie the bind route set for that flow (its name carries the
/// sign-in id, so another flow's cookie never matches), and by the issuer key
/// in its path, so a callback forwarded to, or replayed by, another browser or
/// addressed to another issuer's callback is refused. The state is single use
/// and cleared before the token exchange, so a replayed callback finds nothing.
async fn mcp_sign_in_callback(
    State(server): State<Arc<SpaceServer>>,
    PathParams(key): PathParams<String>,
    headers: HeaderMap,
    Query(query): Query<SignInCallbackQuery>,
) -> Response {
    let Some(state) = query.state.as_deref().filter(|state| !state.is_empty()) else {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    };
    // Claim the flow under the lock and copy what the exchange needs: the
    // token endpoint wait must not hold the sign-ins.
    let pending = {
        let mut signins = server.signins.lock().await;
        commands::sweep_sign_ins(&mut signins);
        let Some(sign_in) = signins
            .iter()
            .find(|(_, pending)| {
                !pending.cli && !pending.plan.state.is_empty() && pending.plan.state == state
            })
            .map(|(sign_in, _)| *sign_in)
        else {
            // An unknown or spent state names no flow. This answer may arrive
            // in the browser a newer flow has since bound, so it must set and
            // clear no cookie: its page must leave that binding alone.
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        };
        // The binding cookie is read only once the flow is matched: its name is
        // the flow's own (see [`sign_in_cookie_name`]), so one flow's cookie
        // cannot satisfy another, and this answer clears only this flow's.
        let cookie = cookie_token(&headers, &sign_in_cookie_name(sign_in));
        let pending = signins
            .get_mut(&sign_in)
            .expect("the sign-in was just found");
        // The redirect URI the authorization server returned to carries the
        // issuer key the plan was discovered from. A callback under another
        // issuer's key is a mix-up (or a wrong path): it is refused before the
        // cookie is compared and before any code is exchanged, the flow is not
        // spent by it, and nothing is set.
        if key != crate::oauth::issuer_key(&pending.plan.issuer) {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // Only the browser the bind route gave the nonce to completes the
        // flow; the state token alone confirms nothing about who is here. A
        // foreign browser's request sets and clears nothing.
        if cookie != Some(pending.nonce.as_str()) {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // An expired flow is spent without being exchanged. It may have been
        // abandoned before a newer flow was bound, so it clears no cookie
        // either; only a flow this request claims may clear the binding.
        if pending.created_at.elapsed() >= SIGN_IN_TTL {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_EXPIRED.to_owned(),
            };
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // RFC 9207's `iss` names the authorization server that answered. An
        // answer that names another one would hand this flow's code to the
        // wrong issuer, and a server whose metadata advertised the parameter
        // always names its issuer. The request matched the state and the
        // nonce, so its failure clears the binding cookie it consumed.
        if !commands::accepts_response_issuer(&pending.plan, query.iss.as_deref()) {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_INCOMPLETE.to_owned(),
            };
            return sign_in_response(
                &server,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        if query.error.is_some() {
            // The authority's own words never reach the browser or a client.
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_CANCELLED.to_owned(),
            };
            return sign_in_response(
                &server,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        if query.code.as_deref().is_none_or(|code| code.is_empty()) {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_CANCELLED.to_owned(),
            };
            return sign_in_response(
                &server,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        // Admit the exchange: spending the state and marking the flow
        // executing are one step under the lock, so a replayed callback finds
        // nothing and a newer sign-in can still replace the flow while the
        // token request runs outside the lock.
        pending.begin_exchange(sign_in)
    };
    let code = query.code.as_deref().unwrap_or_default();
    let writes = commands::SignInWrites {
        store: &server.store,
        state: &server.state,
        secrets: &server.secrets,
        library: &server.library,
    };
    match commands::exchange_and_commit(&server.oauth, &server.signins, &pending, code, writes)
        .await
    {
        Ok(commands::SignInCommit::Committed { events }) => {
            broadcast(&server, &events);
            sign_in_response(
                &server,
                pending.sign_in,
                StatusCode::OK,
                SIGN_IN_FINISHED_PAGE,
            )
        }
        // The record did not change, so the client reads a fixed sentence.
        Ok(commands::SignInCommit::Failed { .. }) => sign_in_response(
            &server,
            pending.sign_in,
            StatusCode::BAD_REQUEST,
            SIGN_IN_FAILED_PAGE,
        ),
        // A newer sign-in replaced this flow while its token was in flight:
        // the token is discarded and no binding is cleared. The newer flow's
        // cookie is its own name, so this answer cannot disturb it.
        Ok(commands::SignInCommit::Discarded) => {
            sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE)
        }
        // The token endpoint's own error is not a client's to read. Only a
        // delivery that still owns this flow clears its binding cookie.
        Err(failure) => sign_in_failed_response(&server, pending.sign_in, failure.owned),
    }
}

/// Answers a browser callback whose exchange produced no credential.
///
/// Only a delivery that still owns its flow clears that flow's binding cookie:
/// a replaced flow's answer may arrive after a newer flow bound the same
/// browser, and clearing only this flow's cookie leaves the newer flow's
/// binding alone.
fn sign_in_failed_response(server: &SpaceServer, sign_in: Id, owned: bool) -> Response {
    if owned {
        sign_in_response(
            server,
            sign_in,
            StatusCode::BAD_REQUEST,
            SIGN_IN_FAILED_PAGE,
        )
    } else {
        sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE)
    }
}

async fn client_file(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    if !host.is_some_and(|host| is_browser_authority(&server, host)) {
        let port = host
            .and_then(split_authority)
            .and_then(|(_, port)| port)
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        let base = server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}{}", server.browser_host, port));
        // The query rides along: a device link's code must reach the page.
        let query = uri
            .query()
            .map(|query| format!("?{query}"))
            .unwrap_or_default();
        let location = format!("{}{}{}", base.trim_end_matches('/'), uri.path(), query);
        return (StatusCode::TEMPORARY_REDIRECT, [("location", location)]).into_response();
    }
    let Some(configured) = &server.ui else {
        return ApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    let requested = uri.path().trim_start_matches('/');
    let requested = if requested.is_empty() {
        PathBuf::from("index.html")
    } else {
        PathBuf::from(requested)
    };
    if requested.is_absolute()
        || requested
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return ApiError::not_found("no such file").into_response();
    }

    let target = root.join(&requested);
    let target = match tokio::fs::canonicalize(&target).await {
        Ok(target) if target.starts_with(&root) && target.is_file() => target,
        _ if requested.extension().is_some() => {
            return ApiError::not_found("no such file").into_response();
        }
        _ => match tokio::fs::canonicalize(root.join("index.html")).await {
            Ok(index) if index.starts_with(&root) && index.is_file() => index,
            _ => return ApiError::not_found("the browser client is missing").into_response(),
        },
    };

    let Ok(bytes) = tokio::fs::read(&target).await else {
        return ApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let cache = cache_control(&root, &target);
    let mut response = ([(axum::http::header::CONTENT_TYPE, content_type)], bytes).into_response();
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
    response
}

/// Returns how long a browser may keep a served client file.
fn cache_control(root: &Path, target: &Path) -> &'static str {
    let relative = target.strip_prefix(root).unwrap_or(target);
    if relative.starts_with("assets") {
        // Vite names every built asset after its content.
        "public, max-age=31536000, immutable"
    } else if relative.starts_with("fonts") {
        "public, max-age=604800"
    } else if relative.starts_with("icons") {
        "public, max-age=86400"
    } else {
        // The entry point, the worker, and the manifest name the next build.
        "no-cache"
    }
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn invite_page() -> Html<&'static str> {
    Html(
        "<!doctype html><title>Neha invitation</title>\
         <p>This link admits one User to the Space. Open it in the browser client,\
         or run <code>neha join &lt;this URL&gt;</code> in a terminal; the Space's\
         first User becomes its Space Owner and an invited User joins as a Member.",
    )
}

#[derive(Deserialize)]
struct JoinRequest {
    secret: String,
    display_name: String,
    password: String,
    /// The kind of client joining; absent names an unknown client.
    #[serde(default)]
    kind: Option<String>,
    /// The name the client gives itself; absent names none.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct LoginRequest {
    display_name: String,
    /// The password; the second step of a sign-in carries a challenge
    /// instead, and the Space ignores the password there.
    #[serde(default)]
    password: Option<String>,
    /// The kind of client signing in; absent names an unknown client.
    #[serde(default)]
    kind: Option<String>,
    /// The name the client gives itself; absent names none.
    #[serde(default)]
    name: Option<String>,
    /// The challenge a password earned for an account with an Authenticator;
    /// with it, `totp` completes the sign-in.
    #[serde(default)]
    challenge: Option<String>,
    /// A code from the account's Authenticator.
    #[serde(default)]
    totp: Option<String>,
}

#[derive(Serialize)]
struct SessionResponse {
    token: String,
    account: Account,
}

/// The event that admits a new User, and the state it projects.
///
/// The join records who joined before the invitation is finished; a crash
/// after this append is settled by the start-up repair.
async fn append_join(server: &Arc<SpaceServer>, account: &Account) -> Result<(), ApiError> {
    let joined = EventDraft::new(
        EventKind::UserJoined,
        Author::User(account.id),
        serde_json::json!({
            "display_name": account.display_name,
            "is_admin": account.is_admin,
        }),
    );
    let appended = server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("join:{}", account.id),
            vec![joined],
        ))
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // The projection holds the people a row can name by their display name.
    // The join has to reach it now, not only when a later start replays the
    // record.
    {
        let mut state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("the Space state is locked"))?;
        for event in &appended.events {
            state
                .apply(event)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        }
    }
    // A join is a space-level event: open clients must see the new User
    // without a reload, exactly as a command's events reach them.
    broadcast(server, &appended.events);

    Ok(())
}

async fn join(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<JoinRequest>,
) -> Result<Response, ApiError> {
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    let display_name = request.display_name.clone();
    {
        // Count the attempt before the asynchronous work: two starts that both
        // pass the check would otherwise both run before either records.
        let mut joins = server.joins.lock().expect("join lock");
        if !joins.allows(&display_name, source) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                "too many join attempts",
            ));
        }
        joins.record(&display_name, source);
    }
    match join_invited(&server, &headers, request).await {
        Ok(response) => {
            // A successful join is not a failed attempt.
            server
                .joins
                .lock()
                .expect("join lock")
                .release(&display_name, source);
            Ok(response)
        }
        Err(error) => Err(error),
    }
}

/// Creates the account a join admits, as the Owner or as an invited Member.
async fn join_invited(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
    request: JoinRequest,
) -> Result<Response, ApiError> {
    let browser = browser_request(server, headers);
    let client = session_client(
        browser,
        headers,
        request.kind.as_deref(),
        request.name.as_deref(),
    );
    let startup = server
        .invite
        .lock()
        .expect("invite lock")
        .as_ref()
        .is_some_and(|invite| invite.accepts(&request.secret));

    let (account, token) = if startup {
        let (account, token) = server
            .identity
            .create_owner_with(&request.display_name, &request.password, client.clone())
            .await
            .map_err(identity_error)?;
        if let Err(error) = append_join(server, &account).await {
            // The invitation was not consumed and the record took nothing, so
            // the account is rolled back and the link admits the User again.
            let _ = server.identity.forget_account(account.id).await;
            return Err(error);
        }
        server.consume_invite();
        (account, token)
    } else {
        // An invitation admits one User as a Member. The claim names the
        // account before it exists, so two joins that present one secret
        // cannot both take it.
        let id = Id::new();
        let claimed = server
            .identity
            .reserve_invitation(&request.secret, id)
            .await
            .map_err(identity_error)?;
        if !claimed {
            return Err(ApiError::not_found("this invitation is not usable"));
        }
        let created = server
            .identity
            .create_invited_with(id, &request.display_name, &request.password, client)
            .await;
        let (account, token) = match created {
            Ok(created) => created,
            Err(error) => {
                let _ = server.identity.release_invitation(id).await;
                return Err(identity_error(error));
            }
        };
        if let Err(error) = append_join(server, &account).await {
            let _ = server.identity.forget_account(account.id).await;
            let _ = server.identity.release_invitation(account.id).await;
            return Err(error);
        }
        if let Err(error) = server.identity.finalize_invitation(account.id).await {
            // The account and the record agree, so the join succeeded; the
            // pending row still names the account, and the next start drops
            // it. A link that cannot be finished now admits no one else.
            eprintln!("neha: cannot finish a used invitation: {error}");
        }
        (account, token)
    };

    // A Member who joins a Space that can already run a Bot finds a working
    // one instead of its first-run setup. The Owner's first join names no
    // default Model, so it creates nothing. The join is already recorded, so
    // a welcome that cannot be written must not undo it: the client falls
    // back to setup.
    if let Err(error) = commands::welcome_bot(&server.command_context(), &account).await {
        eprintln!(
            "neha: cannot create the first Bot for {}: {error}",
            account.id
        );
    }

    let cookie = browser.then(|| server.session_headers(&token));
    let response = if browser {
        Json(account).into_response()
    } else {
        Json(SessionResponse { token, account }).into_response()
    };
    Ok(match cookie {
        Some(cookie) => (cookie, response).into_response(),
        None => response,
    })
}

async fn login(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&request.display_name, source)
    {
        tracing::warn!(
            target: "neha::security",
            event = "security.rate_limited",
            operation = "login",
            ip = sanitize_value(&source.to_string()).as_str(),
            "sign-in attempts were rate-limited"
        );
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many sign-in attempts",
        ));
    }

    let browser = browser_request(&server, &headers);
    let client = session_client(
        browser,
        &headers,
        request.kind.as_deref(),
        request.name.as_deref(),
    );

    // The second step: a password earned this challenge, and the code
    // completes the sign-in. The challenge names the account and the client,
    // so the request needs neither a password nor a client of its own.
    if let Some(challenge) = request.challenge.as_deref() {
        return finish_login(&server, challenge, request.totp.as_deref(), source).await;
    }

    let Some(password) = request
        .password
        .as_deref()
        .filter(|password| !password.is_empty())
    else {
        return Err(missing_password());
    };
    match server
        .identity
        .login_with(&request.display_name, password, client.clone())
        .await
    {
        Ok(Login::Session { account, token }) => {
            Ok(session_answer(&server, account, token, browser))
        }
        Ok(Login::CodeRequired {
            account,
            password_hash,
            sealed,
        }) => {
            let challenge = server
                .authenticators
                .issue(account, client, password_hash, sealed);
            Ok(Json(json!({ "mfa_required": true, "challenge": challenge })).into_response())
        }
        Err(IdentityError::InvalidCredentials) => {
            Err(sign_in_failed(&server, &request.display_name, source))
        }
        Err(error) => Err(identity_error(error)),
    }
}

/// The Space's passkey ceremonies, or the answer a Space without a public
/// HTTPS origin gives: a browser performs no ceremony on any other origin.
fn passkeys(server: &SpaceServer) -> Result<&crate::passkey::Passkeys, ApiError> {
    server
        .passkeys
        .as_ref()
        .ok_or_else(|| ApiError::not_found("this Space offers no passkey"))
}

/// The client a browser request names, as the session records it.
fn browser_session_client(session: &crate::identity::Session) -> SessionClient {
    SessionClient::new(&session.kind, &session.name)
}

/// Lists the passkeys the caller's account holds.
async fn passkey_list(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<Vec<crate::passkey::PasskeyView>>, ApiError> {
    let rows = server
        .identity
        .passkeys(account.id)
        .await
        .map_err(identity_error)?;

    Ok(Json(
        rows.into_iter()
            .map(|(id, _, created_at)| crate::passkey::PasskeyView {
                id: URL_SAFE_NO_PAD.encode(id),
                created_at,
            })
            .collect(),
    ))
}

/// Removes one of the caller's passkeys.
async fn passkey_remove(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(id): PathParams<String>,
) -> Result<StatusCode, ApiError> {
    let Ok(credential_id) = URL_SAFE_NO_PAD.decode(&id) else {
        return Err(ApiError::not_found("no such passkey"));
    };
    if !server
        .identity
        .remove_passkey(account.id, &credential_id)
        .await
        .map_err(identity_error)?
    {
        return Err(ApiError::not_found("no such passkey"));
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyOptions<T> {
    /// What the browser names this ceremony by when it answers.
    challenge: String,
    /// The options the browser hands to the authenticator.
    options: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyRegisterFinish {
    challenge: String,
    credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyLoginStart {
    display_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyLoginFinish {
    // The challenge names the account, so the body carries none: a sign-in
    // costs the same whichever name a client claims.
    challenge: String,
    credential: webauthn_rs::prelude::PublicKeyCredential,
}

/// Starts adding a passkey to the caller's account.
async fn passkey_register_start(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::CreationChallengeResponse>>, ApiError> {
    let ceremonies = passkeys(&server)?;
    let rows = server
        .identity
        .passkeys(account.id)
        .await
        .map_err(identity_error)?;
    let existing: Vec<Vec<u8>> = rows.into_iter().map(|(id, _, _)| id).collect();
    let (challenge, options) = ceremonies
        .start_registration(&account, &browser_session_client(&session), &existing)
        .map_err(passkey_error)?;

    Ok(Json(PasskeyOptions { challenge, options }))
}

/// Stores the credential the authenticator made.
async fn passkey_register_finish(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    Json(request): Json<PasskeyRegisterFinish>,
) -> Result<Json<crate::passkey::PasskeyView>, ApiError> {
    let ceremonies = passkeys(&server)?;
    let passkey = ceremonies
        .finish_registration(
            &request.challenge,
            account.id,
            &browser_session_client(&session),
            &request.credential,
        )
        .map_err(passkey_error)?;
    let credential_id = passkey.cred_id().to_vec();
    let state = serde_json::to_string(&passkey)
        .map_err(|_| ApiError::internal("the passkey cannot be stored"))?;
    // The insert names the session that authorized the request, so a session
    // revoked while the ceremony ran adds nothing, and it answers the
    // timestamp the row holds.
    let created_at = server
        .identity
        .add_passkey(account.id, session.id, &credential_id, &state)
        .await
        .map_err(|error| match error {
            IdentityError::PasskeyTaken => ApiError::conflict("that passkey is already registered"),
            IdentityError::PasskeyLimit => {
                ApiError::conflict("this account holds as many passkeys as it may")
            }
            IdentityError::SessionEnded => ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "this session was removed",
            ),
            error => identity_error(error),
        })?;

    Ok(Json(crate::passkey::PasskeyView {
        id: URL_SAFE_NO_PAD.encode(&credential_id),
        created_at,
    }))
}

/// Starts signing an account in with one of its passkeys.
async fn passkey_login_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PasskeyLoginStart>,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::RequestChallengeResponse>>, ApiError> {
    let ceremonies = passkeys(&server)?;
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&request.display_name, source)
    {
        return Err(too_many_attempts());
    }
    let client = session_client(browser_request(&server, &headers), &headers, None, None);
    let Some((account, passkeys)) = account_passkeys(&server, &request.display_name).await? else {
        return Err(sign_in_failed(&server, &request.display_name, source));
    };
    let (challenge, options) = ceremonies
        .start_authentication(&account, &passkeys, &client)
        .map_err(|error| match error {
            // A full table is capacity, not a wrong password: it spends no
            // sign-in budget and says when to retry.
            crate::passkey::PasskeyError::Busy => too_many_attempts(),
            _ => sign_in_failed(&server, &request.display_name, source),
        })?;

    Ok(Json(PasskeyOptions { challenge, options }))
}

/// Signs the account in when the authenticator's assertion verifies.
async fn passkey_login_finish(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PasskeyLoginFinish>,
) -> Result<Response, ApiError> {
    let ceremonies = passkeys(&server)?;
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    // The ceremony names the account, so the budget is charged to that
    // account whichever name the request carries. A challenge nobody issued
    // is refused without charging anything: there is no account to charge.
    let Some(account) = ceremonies.peek(&request.challenge) else {
        return Err(challenge_not_usable());
    };
    // An assertion started before the budget ran out is still refused here:
    // the finishing step spends the same budget the starting step checked.
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&account.display_name, source)
    {
        return Err(too_many_attempts());
    }
    let client = session_client(browser_request(&server, &headers), &headers, None, None);
    let result = ceremonies
        .finish_authentication(&request.challenge, account.id, &client, &request.credential)
        .map_err(|_| sign_in_failed(&server, &account.display_name, source))?;
    // The assertion was checked against the credential the ceremony started
    // with, so the record is re-read inside the transaction that issues the
    // session: a credential removed while the ceremony ran admits nothing,
    // and a counter that another sign-in already passed admits nothing.
    let credential_id = result.cred_id().to_vec();
    let token = server
        .identity
        .finish_passkey_sign_in(account.id, &credential_id, client, move |stored| {
            settle_passkey(stored, &result)
        })
        .await
        .map_err(|error| match error {
            // A credential that left or moved since the ceremony verified
            // earns the same refusal a failed assertion does, recorded
            // against the attempt.
            IdentityError::PasskeyMissing | IdentityError::PasskeyReplayed => {
                sign_in_failed(&server, &account.display_name, source)
            }
            error => identity_error(error),
        })?;
    tracing::info!(
        target: "neha::security",
        event = "security.passkey.signed_in",
        account = %account.id,
        "a User signed in with a passkey"
    );

    Ok(session_answer(
        &server,
        account,
        token,
        browser_request(&server, &headers),
    ))
}

/// Returns the account and the passkeys it holds, or `None` for a name the
/// Space does not know or an account with no passkey.
async fn account_passkeys(
    server: &SpaceServer,
    display_name: &str,
) -> Result<Option<(Account, Vec<webauthn_rs::prelude::Passkey>)>, ApiError> {
    let Some(account) = server
        .identity
        .account_by_name(display_name)
        .await
        .map_err(identity_error)?
    else {
        return Ok(None);
    };
    let rows = server
        .identity
        .passkeys(account.id)
        .await
        .map_err(identity_error)?;
    let mut passkeys = Vec::with_capacity(rows.len());
    for (_, state, _) in rows {
        match serde_json::from_str::<webauthn_rs::prelude::Passkey>(&state) {
            Ok(passkey) => passkeys.push(passkey),
            Err(_) => return Err(ApiError::internal("a stored passkey cannot be read")),
        }
    }
    if passkeys.is_empty() {
        return Ok(None);
    }

    Ok(Some((account, passkeys)))
}

/// Whether an assertion's counter may settle the credential it verified.
///
/// A credential that has only ever reported zero keeps reporting zero (a
/// synced passkey), and is accepted. Any other credential must move past the
/// counter the record already holds; an equal or lower one is a replay or a
/// clone.
fn counter_moved(stored: u64, seen: u64) -> bool {
    stored == 0 && seen == 0 || seen > stored
}

/// Applies one verified assertion to the stored credential, answering the
/// state to keep, or `None` when the record already holds it.
///
/// The library's update always runs, so a credential whose counter did not
/// move but whose backup state changed keeps the new state. The counter policy
/// decides whether the assertion may settle the credential at all.
fn settle_passkey(
    stored: &str,
    result: &webauthn_rs::prelude::AuthenticationResult,
) -> Result<Option<String>, IdentityError> {
    let mut passkey: webauthn_rs::prelude::Passkey =
        serde_json::from_str(stored).map_err(|_| IdentityError::Corrupt)?;
    let seen = u64::from(result.counter());
    let stored_counter = serde_json::from_str::<serde_json::Value>(stored)
        .ok()
        .and_then(|state| state["cred"]["counter"].as_u64())
        .ok_or(IdentityError::Corrupt)?;
    let changed = passkey.update_credential(result);
    if !counter_moved(stored_counter, seen) {
        return Err(IdentityError::PasskeyReplayed);
    }
    match changed {
        None => Err(IdentityError::PasskeyMissing),
        Some(false) => Ok(None),
        Some(true) => serde_json::to_string(&passkey)
            .map(Some)
            .map_err(|_| IdentityError::Corrupt),
    }
}

/// The refusal a sign-in that spent its budget earns.
fn too_many_attempts() -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
        "too many sign-in attempts",
    )
}

/// Answers the refusal a passkey ceremony earns.
fn passkey_error(error: crate::passkey::PasskeyError) -> ApiError {
    use crate::passkey::PasskeyError;
    match error {
        PasskeyError::Unavailable => ApiError::not_found("this Space offers no passkey"),
        PasskeyError::Expired | PasskeyError::Mismatch => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::ChallengeExpired,
            "the passkey challenge is no longer usable",
        ),
        PasskeyError::Malformed | PasskeyError::Refused => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the passkey did not verify",
        ),
        // A library failure names internals a client has no use for.
        PasskeyError::Record(message) => {
            tracing::warn!(
                target: "neha::security",
                event = "security.passkey.refused",
                reason = sanitize_value(&message).as_str(),
                "a passkey ceremony could not run"
            );
            ApiError::internal("the passkey ceremony could not run")
        }
        PasskeyError::Busy => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many passkey ceremonies",
        ),
    }
}

/// The refusal a sign-in without a password earns.
fn missing_password() -> ApiError {
    ApiError::invalid_argument("a password is required")
}

/// Records a failed sign-in against its name and source, and answers the one
/// refusal a wrong password and a wrong code share.
fn sign_in_failed(server: &SpaceServer, display_name: &str, source: IpAddr) -> ApiError {
    tracing::warn!(
        target: "neha::security",
        event = "security.login_failed",
        ip = sanitize_value(&source.to_string()).as_str(),
        "a sign-in attempt failed"
    );
    server
        .login
        .lock()
        .expect("login lock")
        .record(display_name, source);
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "invalid credentials",
    )
}

/// Answers a sign-in the way the client carries its session: a cookie for the
/// Space's own pages, the token for every other client.
fn session_answer(
    server: &SpaceServer,
    account: Account,
    token: String,
    browser: bool,
) -> Response {
    let cookie = browser.then(|| server.session_headers(&token));
    let response = if browser {
        Json(account).into_response()
    } else {
        Json(SessionResponse { token, account }).into_response()
    };
    match cookie {
        Some(cookie) => (cookie, response).into_response(),
        None => response,
    }
}

/// The refusal an unknown, expired, or spent challenge earns; the client
/// starts again with the password.
fn challenge_not_usable() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::ChallengeExpired,
        "the sign-in challenge is not usable",
    )
}

/// Completes a sign-in whose password checked out.
///
/// The challenge names the account, the client, the password hash, and the
/// sealed seed it was issued against, and the sign-in is rate-limited under
/// that account. Its code is settled once, and the session is inserted in
/// the same transaction that checks the password hash, the seed, and the
/// code's time step.
async fn finish_login(
    server: &Arc<SpaceServer>,
    challenge: &str,
    code: Option<&str>,
    source: IpAddr,
) -> Result<Response, ApiError> {
    let Some((account, client, _password_hash, sealed)) = server.authenticators.peek(challenge)
    else {
        return Err(challenge_not_usable());
    };
    // A browser's session stays in its cookie, whichever headers the second
    // request carries, and the attempt is charged to the account the
    // challenge names, whichever name the request carries.
    let browser = client.kind == "browser";
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&account.display_name, source)
    {
        tracing::warn!(
            target: "neha::security",
            event = "security.rate_limited",
            operation = "login",
            ip = sanitize_value(&source.to_string()).as_str(),
            "sign-in attempts were rate-limited"
        );
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many sign-in attempts",
        ));
    }
    let Some(code) = code else {
        return Err(ApiError::invalid_argument(
            "a code from the Authenticator is required",
        ));
    };
    let seed = match server.secrets.open(&sealed) {
        Ok(seed) => seed,
        Err(_) => return Err(ApiError::internal("cannot open the seed")),
    };
    let step = std::cell::Cell::new(None);
    let settled = server.authenticators.complete(challenge, || {
        step.set(crate::authenticator::matches(
            &seed,
            code,
            crate::authenticator::unix_now(),
        ));
        step.get().is_some()
    });
    let Some((account, client, password_hash, sealed)) = settled else {
        crate::authenticator::log_refusal("sign-in", account.id);
        return Err(sign_in_failed(server, &account.display_name, source));
    };
    let Some(step) = step.get() else {
        server.authenticators.remove(challenge);
        return Err(ApiError::internal("a settled challenge names its step"));
    };
    let token = match server
        .identity
        .finish_sign_in(account.id, client, &password_hash, &sealed, step)
        .await
    {
        Ok(token) => token,
        Err(IdentityError::SignInChanged) => {
            server.authenticators.remove(challenge);
            return Err(challenge_not_usable());
        }
        Err(IdentityError::CodeUsed) => {
            // The code was real but already taken: it counts against the
            // challenge, which still takes a fresh code.
            server.authenticators.spend(challenge);
            crate::authenticator::log_refusal("sign-in", account.id);
            return Err(sign_in_failed(server, &account.display_name, source));
        }
        Err(error) => return Err(identity_error(error)),
    };
    server.authenticators.remove(challenge);
    tracing::info!(
        target: "neha::security",
        event = "security.authenticator.signed_in",
        account = %account.id,
        "a User signed in with an Authenticator code"
    );
    Ok(session_answer(server, account, token, browser))
}

impl SpaceServer {
    /// The authority one command reads and writes through.
    fn command_context(&self) -> crate::commands::CommandContext<'_> {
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

fn session_cookie_name(home: &Path) -> String {
    let digest = Sha256::digest(path_identity(home));
    let suffix: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("neha_session_{suffix}")
}

fn browser_request(server: &SpaceServer, headers: &HeaderMap) -> bool {
    let origin = headers.get(ORIGIN).and_then(|value| value.to_str().ok());
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    origin.is_some_and(|origin| {
        host.is_some_and(|host| {
            is_browser_authority(server, host)
                && same_authority(origin, host, server.browser_scheme())
        })
    })
}

/// Names the session a join or sign-in makes.
///
/// A browser names its own kind and the family its user agent reports; a CLI
/// sends the kind and machine name it knows. Neither records an address.
fn session_client(
    browser: bool,
    headers: &HeaderMap,
    kind: Option<&str>,
    name: Option<&str>,
) -> crate::identity::SessionClient {
    if browser {
        return crate::identity::SessionClient::new("browser", &browser_name(headers));
    }
    match (kind, name) {
        (Some(kind), name) => crate::identity::SessionClient::new(kind, name.unwrap_or("")),
        (None, _) => crate::identity::SessionClient::default(),
    }
}

/// Returns the browser family a user agent names, within the width a session
/// list shows.
fn browser_name(headers: &HeaderMap) -> String {
    let agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let family = if agent.contains("Firefox") {
        "Firefox"
    } else if agent.contains("Edg/") {
        "Edge"
    } else if agent.contains("Chrome") {
        "Chrome"
    } else if agent.contains("Safari") {
        "Safari"
    } else {
        "Browser"
    };

    family.to_owned()
}

/// Returns the account a browser request's session cookie names, when it
/// carries one.
///
/// The session cookie is first-party and `SameSite=Strict`; a browser sends it
/// on a same-site top-level navigation, which is what `window.open` from one
/// of this Space's pages is. Like [`Authed`], the cookie is read only when the
/// Host names the Space's own browser hostname, so another site cannot borrow
/// the session.
async fn browser_session(server: &SpaceServer, headers: &HeaderMap) -> Option<Account> {
    let browser_host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(split_authority)
        .is_some_and(|(host, _)| host.eq_ignore_ascii_case(&server.browser_host));
    if !browser_host {
        return None;
    }
    let token = cookie_token(headers, &server.session_cookie)?;
    server.identity.authenticate(token).await.ok().flatten()
}

/// Reports the log filter without echoing a custom directive's private text.
fn log_report_value() -> &'static str {
    match std::env::var("NEHA_LOG").as_deref() {
        Ok("off") => "off",
        Ok("error") => "error",
        Ok("warn") => "warn",
        Ok("info") => "info",
        Ok("debug") => "debug",
        Ok("trace") => "trace",
        Ok(_) => "custom",
        Err(_) => "default",
    }
}

/// Answers the Admin with a local, content-free report for support.
///
/// The report carries identifiers and counts so it can be correlated with the
/// logs, but never message text, display names, paths, prompts, tool arguments,
/// credentials, or raw error strings.
async fn diagnostics(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<Value>, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin may read diagnostics"));
    }
    let (counts, recent_runs) = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs: Vec<_> = state.runs.values().collect();
        runs.sort_by_key(|run| std::cmp::Reverse(run.seq));
        let recent_runs: Vec<Value> = runs
            .into_iter()
            .take(10)
            .map(|run| {
                json!({
                    "run": run.id,
                    "bot": run.bot,
                    "status": run.status,
                    "queued_seq": run.seq,
                    "started_seq": run.started,
                    "usage": run.usage,
                })
            })
            .collect();
        let counts = json!({
            "accounts": state.users.len(),
            "bots": state.bots.len(),
            "chats": state.chats.len(),
            "computers": {
                // A simulated Computer is online whenever the Space is; a
                // remote one only while its channel is up, exactly as the
                // Computer views show it.
                "online": state.computers.values().filter(|computer| {
                    let remote = computer.kind == "local"
                        || (computer.kind == "hosted" && server.links.hosted_workers());
                    !remote || server.links.online(computer.id)
                }).count(),
                "offline": state.computers.values().filter(|computer| {
                    let remote = computer.kind == "local"
                        || (computer.kind == "hosted" && server.links.hosted_workers());
                    remote && !server.links.online(computer.id)
                }).count(),
            },
            "runs": {
                "queued": state.runs.values().filter(|run| run.status == RunStatus::Queued).count(),
                "running": state.runs.values().filter(|run| run.status == RunStatus::Running).count(),
                "waiting": state.runs.values().filter(|run| run.status == RunStatus::Waiting).count(),
            },
            "approvals_pending": state.approvals.iter().filter(|approval| approval.decided.is_none()).count(),
        });
        (counts, recent_runs)
    };
    let storage = match &server.storage {
        Storage::Local => "local",
        Storage::S3(_) => "s3",
    };
    Ok(Json(json!({
        "report": "neha-diagnostics/1",
        "notice": "This report comes from this machine and contains no message content; review it before sharing.",
        "build": {
            "version": env!("CARGO_PKG_VERSION"),
            "schema_version": crate::schema::SCHEMA_VERSION,
            "protocol_version": neha::surface::PROTOCOL_VERSION,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "runtime": {
            "uptime_seconds": crate::metrics::uptime_seconds(),
            "address": if server.public_url.is_some() { "public" } else { "loopback" },
            "storage": storage,
            "workers": server.worker_runtime.is_some(),
            "catalog_refresh_hours": server.catalog.refresh_hours(),
        },
        "counts": counts,
        "recent_runs": recent_runs,
        "configuration": {
            // A report is shareable: a custom filter can name private targets,
            // so only a plain level is echoed and everything else is `custom`.
            "log": log_report_value(),
            "log_format": match std::env::var("NEHA_LOG_FORMAT").as_deref() {
                Ok("json") => "json",
                Ok("text") => "text",
                Ok(_) => "custom",
                Err(_) => "json",
            },
            "metrics_enabled": crate::metrics::token().is_some(),
        },
    })))
}

async fn me(Authed { account, .. }: Authed) -> Json<Account> {
    Json(account)
}

#[derive(Deserialize, Default)]
struct LogoutRequest {
    /// End every session of the account, not only this one.
    #[serde(default)]
    all: bool,
}

/// Signs the caller out, or every client of the caller out.
async fn logout(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Authed { account, session }: Authed,
    Json(request): Json<LogoutRequest>,
) -> Result<Response, ApiError> {
    let revoked = if request.all {
        server
            .identity
            .end_all_sessions(account.id, session.id)
            .await
            .map_err(identity_error)?
    } else {
        server
            .identity
            .end_session(account.id, session.id)
            .await
            .map_err(identity_error)?;
        vec![session.id]
    };
    for id in revoked {
        let _ = server.revocations.send(id);
    }

    let mut response = Json(serde_json::json!({"signed_out": true})).into_response();
    if browser_request(&server, &headers) {
        for (name, value) in server.clear_session_headers() {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
    }

    Ok(response)
}

#[derive(Serialize)]
struct PushStatusBody {
    key: String,
    muted_until: Option<u64>,
}

#[derive(Deserialize)]
struct PushSubscribeBody {
    endpoint: String,
    keys: PushSubscribeKeys,
}

#[derive(Deserialize)]
struct PushSubscribeKeys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
struct PushUnsubscribeBody {
    endpoint: String,
}

#[derive(Deserialize)]
struct PushMuteBody {
    minutes: u64,
}

/// Returns the VAPID public key and the Space's mute, when push is configured.
async fn push_status(
    State(server): State<Arc<SpaceServer>>,
    Authed { .. }: Authed,
) -> Result<Json<PushStatusBody>, ApiError> {
    let status = server
        .push
        .status()
        .ok_or_else(|| ApiError::unavailable("notifications are not configured"))?;

    Ok(Json(PushStatusBody {
        key: status.key,
        muted_until: status.muted_until,
    }))
}

/// Stores one browser's subscription for the signed-in account.
async fn push_subscribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    Json(body): Json<PushSubscribeBody>,
) -> Result<Json<Value>, ApiError> {
    let live = server
        .identity
        .live_session_ids()
        .await
        .map_err(identity_error)?;
    server
        .push
        .subscribe(
            account.id,
            session.id,
            body.endpoint,
            body.keys.p256dh,
            body.keys.auth,
            Some(&live),
        )
        .map_err(push_error)?;

    Ok(Json(serde_json::json!({"subscribed": true})))
}

/// Forgets one browser's subscription for the signed-in account.
async fn push_unsubscribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<PushUnsubscribeBody>,
) -> Result<Json<Value>, ApiError> {
    server
        .push
        .unsubscribe(account.id, &body.endpoint)
        .map_err(push_error)?;

    Ok(Json(serde_json::json!({"subscribed": false})))
}

/// Mutes the whole Space for a number of minutes.
async fn push_mute(
    State(server): State<Arc<SpaceServer>>,
    Authed { .. }: Authed,
    Json(body): Json<PushMuteBody>,
) -> Result<Json<Value>, ApiError> {
    let until = server.push.mute(body.minutes).map_err(push_error)?;

    Ok(Json(serde_json::json!({"muted_until": until})))
}

/// Ends a mute.
async fn push_unmute(
    State(server): State<Arc<SpaceServer>>,
    Authed { .. }: Authed,
) -> Result<Json<Value>, ApiError> {
    server.push.unmute().map_err(push_error)?;

    Ok(Json(serde_json::json!({"muted_until": null})))
}

fn push_error(error: crate::push::SubscribeError) -> ApiError {
    match error {
        crate::push::SubscribeError::Invalid(message) => ApiError::invalid_argument(message),
        crate::push::SubscribeError::TooMany => ApiError::conflict(error.message()),
        crate::push::SubscribeError::Store => ApiError::internal(error.message()),
    }
}

#[derive(Deserialize)]
struct UploadQuery {
    name: String,
    media_type: String,
}

/// Stores the request body as a File of a Conversation the account can read.
async fn file_upload(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(chat): PathParams<String>,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let chat = chat
        .parse()
        .map_err(|_| ApiError::not_found("no such Conversation"))?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a File must be at most 32 MiB",
            ));
        }
        Err(_) => {
            return Err(ApiError::invalid_argument(
                "the request body could not be read",
            ));
        }
    };
    let (is_group, bot) = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.groups.contains_key(&chat),
            state.chats.get(&chat).map(|chat| chat.bot),
        )
    };
    let _group = if is_group {
        Some(server.groups.lock_many(&[chat]).await)
    } else {
        None
    };
    let _admit = if let Some(bot) = bot {
        Some(server.runs.admit(bot).await)
    } else {
        None
    };
    let upload_lock = server.upload_lock(chat);
    let _upload = upload_lock.lock().await;
    let outcome = commands::file_upload(
        &server.store,
        &server.state,
        &server.blobs,
        &account,
        chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes: bytes.to_vec(),
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result).into_response())
}

/// Sends the bytes of a File in a Chat the account owns.
async fn file_download(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(id): PathParams<String>,
) -> Result<Response, ApiError> {
    let file = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        id.parse()
            .ok()
            .and_then(|id| state.owned_file(id, account.id).cloned())
    }
    .ok_or_else(|| ApiError::not_found("no such File"))?;
    let bytes = server.blobs.get(&file.sha256).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&file.media_type)
            .map_err(|_| ApiError::internal("the File has no usable media type"))?,
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            percent_encode(&file.name)
        ))
        .map_err(|_| ApiError::internal("the File has no usable name"))?,
    );

    Ok(response)
}

/// Serves the picture one recorded action made.
///
/// A picture is not a File: it has no name, Chat, or Message. The record names
/// it by its Blob digest under one action, and this route serves that digest
/// only to the User the run acts for. A generic Blob route would expose a
/// skill's script bytes too, so the record decides what a caller may read.
async fn run_action_image(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams((run, action)): PathParams<(String, String)>,
) -> Result<Response, ApiError> {
    let digest = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        run.parse()
            .ok()
            .and_then(|run| state.runs.get(&run))
            .filter(|run| run.acting == account.id)
            .and_then(|run| {
                let action = action.parse::<Id>().ok()?;
                run.actions
                    .iter()
                    .find(|view| view.id == action)?
                    .image
                    .clone()
            })
    }
    .ok_or_else(|| ApiError::not_found("no such picture"))?;
    // A picture is a JPEG: one encoder makes every picture the loop reads.
    let bytes = server.blobs.get(&digest).await?;
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));

    Ok(response)
}

/// Returns the binding of the request's Bot run token.
fn bot_bearer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<crate::state::BotToken, ApiError> {
    let token = bearer(headers).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "a Bot run token is required",
        )
    })?;
    let mut state = server
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;
    state.bot_token(token).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the Bot run token is not valid",
        )
    })
}

#[derive(Deserialize)]
struct BotMessageRequest {
    chat: Option<Id>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    file: Option<Id>,
    #[serde(default)]
    to: Option<Id>,
    #[serde(default)]
    command: Option<Id>,
}

/// Posts a Message as the Bot whose run token authorized the request.
async fn bot_message(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Json(request): Json<BotMessageRequest>,
) -> Result<Json<Value>, ApiError> {
    let token = bot_bearer(&server, &headers)?;
    let chat = request.chat.unwrap_or(token.chat);
    let outcome = if let Some(to) = request.to {
        let file = request.file.map(|file| file.to_string());
        let command = request.command.unwrap_or_else(|| {
            Id::from_deterministic(
                token.run.timestamp_ms(),
                &[
                    token.run.as_uuid().as_bytes(),
                    chat.as_uuid().as_bytes(),
                    to.as_uuid().as_bytes(),
                    request.text.as_bytes(),
                    file.as_deref().unwrap_or("").as_bytes(),
                ],
            )
        });
        commands::bot_handoff_message(
            &server.store,
            &server.state,
            &server.groups,
            &server.runs,
            &server.secrets,
            &token,
            chat,
            to,
            request.text,
            request.file,
            command,
        )
        .await?
    } else {
        let is_group = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .groups
            .contains_key(&chat);
        let _group = if is_group {
            Some(server.groups.lock_many(&[chat]).await)
        } else {
            None
        };
        let _admit = server.runs.admit(token.bot).await;
        commands::bot_message(
            &server.store,
            &server.state,
            &token,
            chat,
            request.text,
            request.file,
        )
        .await?
    };
    broadcast(&server, &outcome.events);
    for bot in outcome.queued {
        server.runs.enqueue(&server, bot);
    }

    Ok(Json(outcome.result))
}

/// Stores the request body as a File of the Chat a Bot's run token names.
async fn bot_file_upload(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let token = bot_bearer(&server, &headers)?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a File must be at most 32 MiB",
            ));
        }
        Err(_) => {
            return Err(ApiError::invalid_argument(
                "the request body could not be read",
            ));
        }
    };
    let is_group = server
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .groups
        .contains_key(&token.chat);
    let _group = if is_group {
        Some(server.groups.lock_many(&[token.chat]).await)
    } else {
        None
    };
    let _admit = server.runs.admit(token.bot).await;
    let upload_lock = server.upload_lock(token.chat);
    let _upload = upload_lock.lock().await;
    let outcome = commands::bot_file_upload(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        token.chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes: bytes.to_vec(),
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result))
}

/// Sends the bytes of a File in the Chat a Bot's run token names.
async fn bot_file_download(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(id): PathParams<String>,
) -> Result<Response, ApiError> {
    let token = bot_bearer(&server, &headers)?;
    let file = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        id.parse()
            .ok()
            .and_then(|id| state.file_of(token.chat, id).cloned())
    }
    .ok_or_else(|| ApiError::not_found("no such File"))?;
    let bytes = server.blobs.get(&file.sha256).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&file.media_type)
            .map_err(|_| ApiError::internal("the File has no usable media type"))?,
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            percent_encode(&file.name)
        ))
        .map_err(|_| ApiError::internal("the File has no usable name"))?,
    );

    Ok(response)
}

/// The query a Bot's Page save names.
#[derive(Deserialize)]
struct PageSaveQuery {
    /// The caller's command identifier, so a retry changes nothing new.
    command: Id,
    /// The title a create uses. An update keeps the Page's current title.
    #[serde(default)]
    title: Option<String>,
}

/// Reads a Page save's body, refusing the sizes the route does not accept.
fn page_body(body: Result<Bytes, BytesRejection>) -> Result<Vec<u8>, ApiError> {
    match body {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a Page must be at most 2 MiB",
            ))
        }
        Err(_) => Err(ApiError::invalid_argument(
            "the request body could not be read",
        )),
    }
}

/// Creates a Page as the Bot whose run token authorized the request.
async fn bot_page_create(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    query: Result<Query<PageSaveQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let token = bot_bearer(&server, &headers)?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page needs a command and a title"))?;
    let bytes = page_body(body)?;
    let _library = server.library.lock().await;
    let _admit = server.runs.admit(token.bot).await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        commands::PageSave {
            page: None,
            title: query.title,
            bytes,
            command: query.command,
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result))
}

/// Saves the next version of a Page as the Bot whose run token authorized it.
async fn bot_page_save(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(page): PathParams<String>,
    query: Result<Query<PageSaveQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let token = bot_bearer(&server, &headers)?;
    let page = page
        .parse()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page save needs a command"))?;
    let bytes = page_body(body)?;
    let _library = server.library.lock().await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        commands::PageSave {
            page: Some(page),
            title: query.title,
            bytes,
            command: query.command,
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result))
}

/// Serves the current HTML of a Page the account may read.
///
/// The document is sandboxed by the client and carries its own strict policy:
/// no network, no host resources, no frames, no forms, and no navigation. The
/// route is authorized on every request, so revoking access takes effect for
/// a frame that is already open when it reloads.
async fn page_content(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(page): PathParams<String>,
) -> Result<Response, ApiError> {
    let page = page
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let current = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .reads_page(page, account.id)
            .map(|view| (view.sha256.clone(), view.media_type.clone()))
            .ok_or_else(|| ApiError::not_found("no such Page"))?
    };
    let bytes = server.blobs.get(&current.0).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    let media_type = format!("{}; charset=utf-8", current.1);
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&media_type)
            .map_err(|_| ApiError::internal("the Page has no usable media type"))?,
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; sandbox allow-scripts; script-src 'unsafe-inline'; \
             style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; \
             object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
        ),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok(response)
}

#[derive(Deserialize)]
struct PairStartRequest {
    machine: String,
    workspace: String,
    token: String,
    poll_secret: String,
}

/// Starts pairing a real Computer.
///
/// The machine generated its token and polling secret and keeps them; the
/// Space stores only their digests and answers with the device identifier it
/// polls by and the code a User enters.
async fn computer_pair_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PairStartRequest>,
) -> Result<Json<Value>, ApiError> {
    // The start is unauthenticated, so its per-source bound must count the
    // browser or machine a trusted proxy forwards for, not the proxy.
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    // A Space with only a loopback listener has no origin another machine can
    // reach; a local caller may still exercise the flow, but a peer beyond the
    // machine is refused. A listener beyond the machine already needs a public
    // origin, so this refusal states the rule rather than closing a reachable
    // path.
    if server.public_url.is_none() && !source.is_loopback() {
        return Err(ApiError::forbidden(
            "pairing another machine needs a public origin on this Space",
        ));
    }
    let machine = request.machine.trim();
    if !is_pairing_text(machine) {
        return Err(ApiError::invalid_argument(
            "the machine name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    let workspace = request.workspace.trim();
    if !is_absolute_path(workspace) || !is_pairing_text(workspace) {
        return Err(ApiError::invalid_argument(
            "the workspace is not usable: it must be an absolute path of at most 256 bytes with no control characters",
        ));
    }
    if !is_pairing_secret(&request.token) || !is_pairing_secret(&request.poll_secret) {
        return Err(ApiError::invalid_argument(
            "the token and poll_secret must be 32 bytes of URL-safe base64",
        ));
    }
    // The admission check runs before a database connection is taken.
    if !server.pairs.lock().expect("pair lock").allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing starts; wait a minute",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    let start = server
        .identity
        .begin_pairing_from(
            &source.to_string(),
            machine,
            workspace,
            &request.token,
            &request.poll_secret,
        )
        .await
        .map_err(identity_error)?;

    Ok(Json(serde_json::json!({
        "device": start.device,
        "code": start.code,
        "expires_in": crate::identity::PAIRING_TTL_SECS,
        "interval": crate::identity::PAIRING_POLL_SECS,
    })))
}

/// Returns whether a path is absolute on the machine that sent it.
///
/// The Space checks a path from a machine whose platform may differ from its
/// own: a Linux Space pairs a Windows Computer, whose Workspace starts with a
/// drive letter or a UNC share.
fn is_absolute_path(value: &str) -> bool {
    if value.starts_with('/') || value.starts_with(r"\\") {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Returns whether a pairing field is usable: bounded, non-empty, no controls.
///
/// Pairing is the only unauthenticated write, and both values reach a terminal
/// and the record: a newline or an ANSI escape could forge either. The refusal
/// never echoes the value back.
fn is_pairing_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PAIRING_FIELD_BYTES
        && !value.chars().any(char::is_control)
}

/// Returns whether a value is a 32-byte URL-safe base64 secret.
fn is_pairing_secret(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Decodes one base64url SHA-256 digest a CLI sent at device-login start.
fn pairing_hash(value: &str) -> Option<Vec<u8>> {
    if !is_pairing_secret(value) {
        return None;
    }
    URL_SAFE_NO_PAD.decode(value).ok()
}

/// Returns the canonical origin a Computer says it reaches, or `None` when
/// the value is not an origin with no credentials or path.
fn computer_origin(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

/// Refuses a local-ticket route reached through a proxy.
///
/// The ticket is the Space machine's own shorthand for pairing a Computer
/// with no code. On a public origin it must not become another unauthenticated
/// entry: a direct loopback peer must also name a local authority and carry no
/// forwarding marker. A same-host proxy that preserves the public Host is
/// refused even when it forgets to add a forwarded header.
fn local_ticket_only(
    server: &SpaceServer,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    let local_authority = host.is_some_and(|host| {
        loopback_host(host) || (server.public_url.is_none() && is_browser_authority(server, host))
    });
    let direct = peer.ip().is_loopback() && local_authority && !has_forwarding_marker(headers);
    if direct {
        return Ok(());
    }

    Err(ApiError::forbidden(
        "the local Computer ticket is available only on the Space's machine",
    ))
}

/// Returns whether a request carries a header a proxy adds.
fn has_forwarding_marker(headers: &HeaderMap) -> bool {
    [
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
    ]
    .iter()
    .any(|name| headers.contains_key(*name))
}

/// Returns whether a value has the shape of a device identifier this Space
/// issues: 16 random bytes in URL-safe base64.
fn is_pairing_device(value: &str) -> bool {
    value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
}

#[derive(Deserialize)]
struct PairPollRequest {
    secret: String,
}

/// What a machine learns when it polls its pairing.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum PairingReply {
    /// No User approved the machine yet.
    Pending,
    /// A User approved the machine and the Space made its Computer.
    Approved {
        /// The Computer the machine now controls.
        computer: Id,
    },
}

/// Answers a machine's pairing poll.
///
/// The poll is a POST: the polling secret is a secret, and a request line ends
/// up in proxy logs and browser history. A poll never changes the pairing.
async fn computer_pair_poll(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    PathParams(device): PathParams<String>,
    Json(request): Json<PairPollRequest>,
) -> Result<Json<PairingReply>, ApiError> {
    // An unauthenticated poll reaches the database only when both values have
    // the shape this Space issued; a cheap refusal keeps junk from taking a
    // connection or a read.
    if !is_pairing_device(&device) || !is_pairing_secret(&request.secret) {
        return Err(ApiError::not_found("no such pairing"));
    }
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .device_polls
        .lock()
        .expect("device polls lock")
        .allows_poll(source)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing polls; slow down",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    match server
        .identity
        .pairing(&device, &request.secret)
        .await
        .map_err(identity_error)?
    {
        Some(PairingState::Pending) => Ok(Json(PairingReply::Pending)),
        Some(PairingState::Approved { computer }) => {
            // The token may be final while the record is not: the command that
            // claims the code finishes the token first and appends the Computer
            // second, so a crash in between rolls the token back. The machine
            // must keep polling until the record holds its Computer, or it
            // would save a pairing that the next start revokes.
            if !computer_is_recorded(&server, computer)? {
                return Ok(Json(PairingReply::Pending));
            }
            Ok(Json(PairingReply::Approved { computer }))
        }
        None => Err(ApiError::not_found("no such pairing")),
    }
}

#[derive(Deserialize)]
struct DeviceLoginStartRequest {
    client: String,
    /// The CLI token's SHA-256 digest, base64url encoded.
    token_hash: String,
    /// The polling secret's SHA-256 digest, base64url encoded.
    poll_hash: String,
}

/// Starts a CLI device login.
///
/// The CLI generated its token and polling secret and keeps them; the Space
/// stores only their digests and answers with the device identifier it polls
/// by and the code a signed-in User enters.
async fn device_login_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<DeviceLoginStartRequest>,
) -> Result<Json<Value>, ApiError> {
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    let client = request.client.trim();
    if !is_pairing_text(client) {
        return Err(ApiError::invalid_argument(
            "the client name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    let Some(token_hash) = pairing_hash(&request.token_hash) else {
        return Err(ApiError::invalid_argument(
            "token_hash must be the base64url SHA-256 digest of the CLI token",
        ));
    };
    let Some(poll_hash) = pairing_hash(&request.poll_hash) else {
        return Err(ApiError::invalid_argument(
            "poll_hash must be the base64url SHA-256 digest of the polling secret",
        ));
    };
    if !server.pairs.lock().expect("pair lock").allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing starts; wait a minute",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    let start = server
        .identity
        .begin_device_login(&source.to_string(), client, &token_hash, &poll_hash)
        .await
        .map_err(identity_error)?;

    Ok(Json(serde_json::json!({
        "device": start.device,
        "code": start.code,
        "expires_in": crate::identity::PAIRING_TTL_SECS,
        "interval": crate::identity::PAIRING_POLL_SECS,
    })))
}

#[derive(Deserialize)]
struct DeviceLoginPollRequest {
    secret: String,
}

/// What a CLI learns when it polls its device login.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DeviceLoginReply {
    /// No User approved this CLI yet.
    Pending,
    /// A User approved it; the CLI's own token is now a session.
    Approved {
        /// The account that approved the terminal.
        account: crate::identity::Account,
    },
}

/// Answers a CLI's device-login poll.
///
/// The poll is a POST: the polling secret is a secret, and a request line ends
/// up in proxy logs and browser history. A poll never changes the login.
async fn device_login_poll(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    PathParams(device): PathParams<String>,
    Json(request): Json<DeviceLoginPollRequest>,
) -> Result<Json<DeviceLoginReply>, ApiError> {
    if !is_pairing_device(&device) || !is_pairing_secret(&request.secret) {
        return Err(ApiError::not_found("no such device login"));
    }
    let source = proxy::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .device_polls
        .lock()
        .expect("device polls lock")
        .allows_poll(source)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many device-login polls; slow down",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    match server
        .identity
        .device_login(&device, &request.secret)
        .await
        .map_err(identity_error)?
    {
        Some(crate::identity::DeviceLoginState::Pending) => Ok(Json(DeviceLoginReply::Pending)),
        Some(crate::identity::DeviceLoginState::Approved { account }) => {
            Ok(Json(DeviceLoginReply::Approved { account }))
        }
        None => Err(ApiError::not_found("no such device login")),
    }
}

#[derive(Serialize)]
struct LocalTicketBody {
    ticket: String,
}

/// Issues a local ticket to a signed-in User.
///
/// This is the CLI-credential fallback for `neha computer pair`: the ticket
/// stays in the response and is never written to the Space's home.
async fn computer_ticket(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Authed { account, .. }: Authed,
) -> Result<Json<LocalTicketBody>, ApiError> {
    local_ticket_only(&server, peer, &headers)?;
    let ticket = ticket::issue(&server.identity, account.id)
        .await
        .map_err(ticket_error)?;

    Ok(Json(LocalTicketBody { ticket }))
}

#[derive(Deserialize)]
struct PairTicketRequest {
    ticket: String,
}

#[derive(Serialize)]
struct PairedComputerBody {
    computer: Id,
    credential: String,
}

/// Exchanges a local ticket for a Computer and its credential.
///
/// The endpoint needs no login: the ticket is the credential, it works once,
/// and it belongs to one start of the Space. Attempts are counted per source
/// address so an unauthenticated caller cannot churn tickets or Computers.
async fn computer_pair(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PairTicketRequest>,
) -> Result<Json<PairedComputerBody>, ApiError> {
    // The ticket belongs to the Space's own machine: this route counts its
    // attempts by the direct TCP peer and never reads a forwarded header.
    local_ticket_only(&server, source, &headers)?;
    if !server.pairs.lock().expect("pair lock").allows(source.ip()) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing attempts",
        ));
    }
    let start_ticket = server
        .start_ticket
        .lock()
        .expect("start ticket lock")
        .clone();
    let owner = ticket::claim(&server.identity, start_ticket.as_ref(), &request.ticket)
        .await
        .map_err(ticket_error)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the ticket is not valid",
            )
        })?;

    // The credential is recorded before the Computer, so a machine never gets
    // a working token for a Computer the record refuses. A failed append rolls
    // the token back before the answer.
    let computer = Id::new();
    let credential = ticket::secret();
    server
        .identity
        .record_computer_token(computer, &credential)
        .await
        .map_err(identity_error)?;
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": "local",
            "workspace": "",
        }),
    );
    let appended = match server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("computer.pair:{computer}"),
            vec![draft],
        ))
        .await
    {
        Ok(appended) => appended,
        Err(error) => {
            if let Err(cleanup) = server.identity.forget_computer_token(&credential).await {
                // The start-up reconciliation removes the orphan; report it
                // now so a failure to roll back is visible.
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.pairing.rollback.failed",
                    computer_id = %computer,
                    error_message = scrub_error(&cleanup.to_string()).as_str(),
                    "cannot roll back a pairing token"
                );
            }
            return Err(ApiError::internal(error.to_string()));
        }
    };
    {
        let mut state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("the Space state is locked"))?;
        for event in &appended.events {
            state
                .apply(event)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        }
    }
    broadcast(&server, &appended.events);

    Ok(Json(PairedComputerBody {
        computer,
        credential,
    }))
}

/// Maps a ticket failure to an API error.
fn ticket_error(error: TicketError) -> ApiError {
    match error {
        TicketError::Identity(error) => identity_error(error),
        TicketError::Io(_) | TicketError::Corrupt(_) => ApiError::internal(error.to_string()),
    }
}

/// Whether the record holds this Computer.
///
/// The pairing poll and the channel handshake both need the answer: the token
/// is finished before `ComputerCreated` is appended, so anything that trusts
/// the token alone could hand a machine a pairing the next start's
/// reconciliation rolls back.
fn computer_is_recorded(server: &SpaceServer, computer: Id) -> Result<bool, ApiError> {
    let state = server
        .state
        .lock()
        .map_err(|_| ApiError::internal("the Space state is locked"))?;

    Ok(state.computers.contains_key(&computer))
}

/// Upgrades a paired Computer's control connection.
async fn computer_socket(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token = bearer(&headers)
        .ok_or_else(unauthorized_computer)?
        .to_owned();
    // A token only opens a channel for a Computer the record holds: until the
    // append commits, the token may still be rolled back by the start-up
    // reconciliation, and the hung-up handshake is refused exactly like an
    // unknown Computer's.
    let computer = authenticate_computer(&server, &headers).await?;

    let span = tracing::info_span!(
        target: "neha::computer",
        "computer.channel",
        computer_id = %computer,
        otel.kind = "internal",
    );
    // Count the accepted channel before axum spawns its upgrade task, so a
    // stop waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(ws
        .max_message_size(MAX_CHANNEL_FRAME_BYTES)
        .max_frame_size(MAX_CHANNEL_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            let span = span.clone();
            let token = token.to_owned();
            async move {
                span.in_scope(|| {
                    tracing::debug!(target: "neha::computer", event = "computer.connected", computer_id = %computer, "a Computer connected");
                });
                handle_computer_socket(socket, server, computer, token)
                    .instrument(span.clone())
                    .await;
                span.in_scope(|| {
                    tracing::debug!(target: "neha::computer", event = "computer.disconnected", computer_id = %computer, "a Computer disconnected");
                });
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// Serves one Bot's screen to a viewer.
///
/// Only the Bot's owner watches it. The session exists for as long as this
/// connection does: the Space asks the Computer for the screen once its
/// channel is there, and relays the picture from the Computer's own
/// connection for the session. Watching and taking control are separate: the
/// watcher's text frames say which one they do.
async fn screen(
    Authed { account, .. }: Authed,
    State(server): State<Arc<SpaceServer>>,
    axum::extract::Path(bot): axum::extract::Path<String>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let Ok(bot) = bot.parse::<Id>() else {
        return Err(ApiError::not_found("no such Bot"));
    };
    let (computer, owner) = {
        let state = server.state.lock().expect("the state is not poisoned");
        let Some(bot) = state.bots.get(&bot) else {
            return Err(ApiError::not_found("no such Bot"));
        };
        (bot.computer, bot.owner)
    };
    if owner != account.id {
        return Err(ApiError::not_found("no such Bot"));
    }
    // The session belongs to the account that signed in for the watch: only
    // that account may take control through it.
    let account_id = account.id;
    // Count the accepted watch before axum spawns its upgrade task, so a stop
    // waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(ws
        .max_message_size(MAX_SCREEN_FRAME_BYTES)
        .max_frame_size(MAX_SCREEN_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                // Registration and a move cannot interleave: the move holds
                // this lock while it commits, so a watch either registered
                // before the move (and ends with it) or reads the new
                // assignment here.
                let _assignment = server.computer_assignments.lock().await;
                let (current, kind) = {
                    let state = server.state.lock().expect("the state is not poisoned");
                    (
                        state.bots.get(&bot).map(|bot| bot.computer),
                        state
                            .computers
                            .get(&computer)
                            .map(|computer| computer.kind.clone()),
                    )
                };
                // The refusals are decided under the assignment lock, but the
                // frames are written after it is dropped: a viewer that stopped
                // reading must not hold a Bot's move or a new watch behind it.
                let refusal = if current != Some(computer) {
                    Some(
                        serde_json::json!({
                            "error": "the Bot moved",
                            "code": "moved",
                        })
                        .to_string(),
                    )
                } else if kind.as_deref() == Some("hosted") && !server.links.hosted_workers() {
                    // A process-local Hosted Computer has no channel that
                    // could carry a screen: waiting out the attach limit
                    // cannot produce a picture, and a viewer told it was
                    // offline would be told the wrong reason. This asks
                    // whether the channel can exist, not whether the Chat
                    // offers the screen (the view's `screen` is that separate,
                    // user-visible capability). A Local Computer is not
                    // refused here: its channel answers for its own screen,
                    // so a future desktop capability needs no change to this
                    // route.
                    Some(
                        serde_json::json!({
                            "error": "this Computer has no screen",
                            "code": "no_screen",
                        })
                        .to_string(),
                    )
                } else {
                    None
                };
                if let Some(text) = refusal {
                    drop(_assignment);
                    let (mut sink, _) = socket.split();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    return;
                }
                let viewer = server.screens.open(computer, bot, account_id);
                drop(_assignment);
                serve_viewer(server, bot, viewer, socket).await;
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// Copies a viewer's screen both ways until either end stops.
///
/// The picture travels as binary frames and is relayed untouched. Text frames
/// are the control protocol ([`crate::screens::ViewerFrame`]): a claim or a
/// release changes who holds the screen, and input reaches the Computer only
/// from the session that holds it.
async fn serve_viewer(
    server: Arc<SpaceServer>,
    bot: Id,
    viewer: crate::screens::Viewer,
    socket: WebSocket,
) {
    let (mut sink, mut stream) = socket.split();
    let crate::screens::Viewer {
        session,
        computer,
        account,
        to_computer,
        mut to_viewer,
        mut cancelled,
        inherited_control,
        ..
    } = viewer;
    // A Hosted worker may be asleep: watching it is the demand that wakes it,
    // so the Space waits for its channel rather than refusing the watch.
    let Some(link) = wait_for_link(&server, computer, SCREEN_ATTACH_LIMIT, &mut cancelled).await
    else {
        // The wait ends on a timeout, a stop, or a move that cancelled the
        // session. Only the Bot's assignment says which reason the viewer
        // gets: a Bot that left is not an offline Computer.
        let moved = {
            let state = server.state.lock().expect("the state is not poisoned");
            state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
        };
        let text = if moved {
            serde_json::json!({
                "error": "the Bot moved",
                "code": "moved",
            })
        } else {
            serde_json::json!({
                "error": "the Computer is offline",
                "code": "offline",
            })
        }
        .to_string();
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
        end_session(&server, &session).await;
        return;
    };
    // The Bot may have moved while this watch waited for its Computer: the
    // last word on that belongs to the move's own lock, so the assignment, the
    // session's cancel signal, and the request are settled in one step.
    {
        let _assignment = server.computer_assignments.lock().await;
        let current = {
            let state = server.state.lock().expect("the state is not poisoned");
            state.bots.get(&bot).map(|bot| bot.computer)
        };
        if current != Some(computer) || *cancelled.borrow() {
            let text = serde_json::json!({
                "error": "the Bot moved",
                "code": "moved",
            })
            .to_string();
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            return;
        }
        if !link.notify(HostFrame::ScreenOpen {
            session: session.clone(),
            bot: bot.to_string(),
        }) {
            let text = serde_json::json!({
                "error": "the Computer is not taking new work",
                "code": "not_taking_work",
            })
            .to_string();
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            return;
        }
    }
    let mut link_closed = link.closed_signal();
    // A viewer that reconnected inside its account's grace keeps the screen:
    // its new session routes the input from the first event, and both ends
    // are told what the Space holds now. The control's guard is held from the
    // decision through the Computer's notice, so a release that raced the
    // reconnection is ordered before or after the whole step and the Computer
    // is never told about a hold that already ended. The grace deadline is
    // checked under the same guard: a grace that ended grants nothing.
    if inherited_control {
        let controls_now = match server.screens.control_target(&session) {
            Some((held_computer, held_bot)) => {
                let ordering = server.screens.lock_control(held_computer, held_bot).await;
                let controls_now = server.screens.inherit(&session);
                // The inheritance, the notice the Computer hears, and the
                // answer the viewer reads are one step under the guard.
                #[cfg(any(test, feature = "test-support"))]
                pause_inherit(held_computer).await;
                if controls_now && let Some(link) = server.links.link(computer) {
                    let generation = screen_generation(&server.state, held_computer, bot);
                    notify_control_mode(&link, &session, bot, true, true, generation);
                }
                drop(ordering);
                controls_now
            }
            None => false,
        };
        let text = crate::screens::control_state(controls_now);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
    }
    // Pointer motion is coalesced: a timer sends the freshest waiting position
    // once the interval passes, and every other event flushes it first.
    let mut pointer = crate::screens::PointerThrottle::new(server.screens.pointer_interval());
    let flush = tokio::time::sleep(std::time::Duration::from_secs(3600));
    tokio::pin!(flush);
    let mut flushing = false;
    // A viewer that never hears from its Computer says so instead of waiting
    // forever: starting a desktop is slow, but not this slow.
    let mut attaching = true;
    let deadline = tokio::time::sleep(SCREEN_ATTACH_LIMIT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    // A Computer that stopped reading must not stall the loop:
                    // the session ends instead, which is also what releases
                    // its worker.
                    match tokio::time::timeout(
                        SCREEN_WRITE_LIMIT,
                        to_computer.send(bytes.to_vec()),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => break,
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<crate::screens::ViewerFrame>(text.as_str()) {
                        Ok(crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Claim,
                        }) => {
                            let Some((held_computer, held_bot)) =
                                server.screens.control_target(&session)
                            else {
                                let text = serde_json::json!({
                                    "error": crate::screens::ControlRefusal::Taken.to_string(),
                                    "code": "taken",
                                })
                                .to_string();
                                let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                                continue;
                            };
                            // Every change of one screen's control and the
                            // Computer notice it sends happen under the same
                            // guard, so a reconnect's restatement can never be
                            // overwritten by a change it raced.
                            let ordering = server
                                .screens
                                .lock_control(held_computer, held_bot)
                                .await;
                            // The claim is planned, recorded, and only then
                            // applied: the record takes the change and the
                            // waits it settles before the Space holds the
                            // screen or the Computer hears it. A store failure
                            // then leaves a retry exactly one transition to
                            // make.
                            let intent = match server.screens.claim_intent(&session) {
                                Ok(intent) => intent,
                                Err(refusal) => {
                                    drop(ordering);
                                    refuse_viewer(&mut sink, &refusal.to_string(), Some("taken"))
                                        .await;
                                    continue;
                                }
                            };
                            // The claim's plan is ordered with everything that
                            // converts or answers an accepted takeover on this
                            // screen: a test can hold it here to race one.
                            #[cfg(any(test, feature = "test-support"))]
                            pause_claim(held_computer).await;
                            // The claim takes the screen a User accepted a
                            // takeover request for: their wait becomes a wait
                            // for control, in the same append as the control
                            // change that made it true.
                            let settled = commands::claim_takeover_drafts(
                                &server.state,
                                held_computer,
                                held_bot,
                                account,
                            );
                            match intent {
                                crate::screens::ControlClaim::Claimed(change) => {
                                    if let Err(error) =
                                        record_control_change(&server, &change, settled).await
                                    {
                                        eprintln!(
                                            "neha: cannot record a screen claim: {error}"
                                        );
                                        drop(ordering);
                                        refuse_viewer(
                                            &mut sink,
                                            "the screen's control could not be recorded",
                                            None,
                                        )
                                        .await;
                                        continue;
                                    }
                                    // The record holds the change: the live
                                    // lease moves now, and only now does the
                                    // Computer hear the hold.
                                    let claimed = server.screens.claim(&session);
                                    debug_assert!(
                                        claimed.is_ok(),
                                        "the screen's guard holds the claim it planned on"
                                    );
                                    notify_control_change(&server.links, &server.state, &change);
                                    drop(ordering);
                                    pointer.reset();
                                    flushing = false;
                                    let text = crate::screens::control_state(true);
                                    let _ =
                                        write_viewer(&mut sink, Message::Text(text.into())).await;
                                }
                                crate::screens::ControlClaim::AlreadyHeld => {
                                    // A second claim still confirms who controls,
                                    // and it binds a takeover request this account
                                    // accepted while the screen was already held:
                                    // the acceptance becomes the wait for control
                                    // the release then answers.
                                    if !settled.is_empty()
                                        && let Err(error) = record_events(
                                            &server,
                                            format!("screen.control:claim:{}", session),
                                            settled,
                                        )
                                        .await
                                    {
                                        eprintln!(
                                            "neha: cannot record a screen claim: {error}"
                                        );
                                        drop(ordering);
                                        refuse_viewer(
                                            &mut sink,
                                            "the screen's control could not be recorded",
                                            None,
                                        )
                                        .await;
                                        continue;
                                    }
                                    // The claim takes back a control that waited
                                    // inside its grace only after the record
                                    // took what it binds.
                                    let held = server.screens.claim(&session);
                                    debug_assert!(
                                        held.is_ok(),
                                        "the screen's guard holds the claim it planned on"
                                    );
                                    if server.screens.controls(&session)
                                        && let Some(link) = server.links.link(held_computer)
                                    {
                                        let generation =
                                            screen_generation(&server.state, held_computer, held_bot);
                                        notify_control_mode(
                                            &link,
                                            &session,
                                            held_bot,
                                            true,
                                            true,
                                            generation,
                                        );
                                    }
                                    drop(ordering);
                                    pointer.reset();
                                    flushing = false;
                                    let text = crate::screens::control_state(true);
                                    let _ =
                                        write_viewer(&mut sink, Message::Text(text.into())).await;
                                }
                            }
                        }
                        Ok(crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Release,
                        }) => {
                            // A position the viewer moved to but did not send
                            // before leaving control is not theirs to move.
                            pointer.reset();
                            flushing = false;
                            let mut resumed_bot = None;
                            if let Some((held_computer, held_bot)) =
                                server.screens.control_target(&session)
                            {
                                let ordering = server
                                    .screens
                                    .lock_control(held_computer, held_bot)
                                    .await;
                                if let Some(change) = server.screens.release_intent(&session) {
                                    // The record takes the release and the
                                    // resumes it settles before the live lease
                                    // gives the screen back or the Computer
                                    // hears it. A store failure leaves the
                                    // screen held, so the retry records one
                                    // release and wakes the waiting run.
                                    let settled = crate::screens::control_resume_drafts(
                                        &server.state,
                                        change.computer(),
                                        change.bot(),
                                    );
                                    match record_control_change(&server, &change, settled).await {
                                        Ok(resumed) => {
                                            let applied = server.screens.release(&session);
                                            debug_assert!(
                                                applied.is_some(),
                                                "the screen's guard holds the control it planned on"
                                            );
                                            notify_control_change(&server.links, &server.state, &change);
                                            if resumed {
                                                resumed_bot = Some(change.bot());
                                            }
                                        }
                                        Err(error) => {
                                            eprintln!(
                                                "neha: cannot record a screen release: {error}"
                                            );
                                            drop(ordering);
                                            refuse_viewer(
                                                &mut sink,
                                                "the screen's control could not be recorded",
                                                None,
                                            )
                                            .await;
                                            continue;
                                        }
                                    }
                                }
                                drop(ordering);
                            }
                            if let Some(bot) = resumed_bot {
                                server.runs.enqueue(&server, bot);
                            }
                            let text = crate::screens::control_state(false);
                            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                        }
                        Ok(crate::screens::ViewerFrame::Input { event }) => {
                            // A viewer without control moves nothing: its
                            // input is dropped silently.
                            if server.screens.controls(&session) {
                                match event {
                                    neha_computer::channel::ControlEvent::Pointer { x, y } => {
                                        let now = std::time::Instant::now();
                                        if let Some(position) = pointer.offer(x, y, now) {
                                            let sent = matches!(
                                                forward_control(
                                                    &server,
                                                    &link,
                                                    &session,
                                                    computer,
                                                    bot,
                                                    neha_computer::channel::ControlEvent::Pointer {
                                                        x: position.0,
                                                        y: position.1,
                                                    },
                                                )
                                                .await,
                                                Forwarded::Sent
                                            );
                                            if !sent {
                                                pointer.reset();
                                                flushing = false;
                                            }
                                        } else if let Some(wait) = pointer.wait(now) {
                                            flush.as_mut().reset(tokio::time::Instant::now() + wait);
                                            flushing = true;
                                        }
                                    }
                                    event => {
                                        // A click, a wheel turn, or a key stays
                                        // behind the position it was made at.
                                        // The flush is three-way: a queue that
                                        // cannot take the waiting move loses
                                        // the ordered transition too, and a key
                                        // or button the desktop never hears must
                                        // end the session instead of being
                                        // reported as delivered.
                                        let mut forwarded = Forwarded::Sent;
                                        if let Some(position) =
                                            pointer.flush(std::time::Instant::now())
                                        {
                                            forwarded = forward_control(
                                                &server,
                                                &link,
                                                &session,
                                                computer,
                                                bot,
                                                neha_computer::channel::ControlEvent::Pointer {
                                                    x: position.0,
                                                    y: position.1,
                                                },
                                            )
                                            .await;
                                        }
                                        if matches!(&forwarded, Forwarded::Sent) {
                                            forwarded = forward_control(
                                                &server, &link, &session, computer, bot, event,
                                            )
                                            .await;
                                        }
                                        match forwarded {
                                            Forwarded::Sent => {}
                                            Forwarded::NotControlling => {
                                                pointer.reset();
                                                flushing = false;
                                            }
                                            Forwarded::Lost => {
                                                // A key or button the bounded
                                                // queue cannot take ends the
                                                // input session: the desktop
                                                // may be left holding it, and
                                                // reporting success would hide
                                                // that.
                                                pointer.reset();
                                                flushing = false;
                                                match end_lost_input(
                                                    &server, &session, computer, bot,
                                                )
                                                .await
                                                {
                                                    LostInputEnd::Ended(resumed_bot) => {
                                                        if let Some(bot) = resumed_bot {
                                                            server.runs.enqueue(&server, bot);
                                                        }
                                                        let text = crate::screens::control_state(
                                                            false,
                                                        );
                                                        let _ = write_viewer(
                                                            &mut sink,
                                                            Message::Text(text.into()),
                                                        )
                                                        .await;
                                                    }
                                                    LostInputEnd::AlreadyFree => {
                                                        let text = crate::screens::control_state(
                                                            false,
                                                        );
                                                        let _ = write_viewer(
                                                            &mut sink,
                                                            Message::Text(text.into()),
                                                        )
                                                        .await;
                                                    }
                                                    // The record refused the end:
                                                    // the viewer keeps the control
                                                    // the Space still holds.
                                                    LostInputEnd::Unrecorded => {}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // A text frame that is not part of the control
                        // protocol is not part of the picture either.
                        Err(_) => {}
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                // A heartbeat or a control frame is not part of the picture;
                // the picture travels as bytes only.
                Some(Ok(_)) => {}
            },
            () = &mut flush, if flushing => {
                flushing = false;
                let now = std::time::Instant::now();
                if let Some(position) = pointer.take_due(now) {
                    // The ownership check happens when the frame would leave,
                    // not when it was coalesced: a release in between must
                    // drop the pending move instead of moving the desktop.
                    let sent = matches!(
                        forward_control(
                            &server,
                            &link,
                            &session,
                            computer,
                            bot,
                            neha_computer::channel::ControlEvent::Pointer {
                                x: position.0,
                                y: position.1,
                            },
                        )
                        .await,
                        Forwarded::Sent
                    );
                    if !sent {
                        pointer.reset();
                    }
                } else if let Some(wait) = pointer.wait(now) {
                    // The timer woke early: the position waits for the rest
                    // of its interval rather than arriving inside it.
                    flush.as_mut().reset(tokio::time::Instant::now() + wait);
                    flushing = true;
                }
            }
            () = &mut deadline, if attaching => {
                let text = serde_json::json!({
                    "error": "the screen did not start",
                    "code": "not_started",
                })
                .to_string();
                let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                break;
            }
            _ = link_closed.changed() => break,
            _ = cancelled.changed() => {
                // A move ends the session by cancelling it. Tell a viewer
                // that was already watching why, instead of dropping its
                // connection without a word. The `Moved` event and this
                // cancellation race, so either path sends the same frame.
                let moved = {
                    let state = server.state.lock().expect("the state is not poisoned");
                    state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
                };
                if moved {
                    let text = serde_json::json!({
                        "error": "the Bot moved",
                        "code": "moved",
                    })
                    .to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                }
                break;
            }
            event = to_viewer.recv() => match event {
                Some(crate::screens::ScreenEvent::Bytes(bytes)) => {
                    attaching = false;
                    if write_viewer(&mut sink, Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Some(crate::screens::ScreenEvent::Failed(reason)) => {
                    let text = serde_json::json!({ "error": reason }).to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    break;
                }
                Some(crate::screens::ScreenEvent::Moved) => {
                    let text = serde_json::json!({
                        "error": "the Bot moved",
                        "code": "moved",
                    })
                    .to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    break;
                }
                Some(crate::screens::ScreenEvent::Stopped) | None => break,
                Some(crate::screens::ScreenEvent::ControlReleased) => {
                    // Another client gave the screen back: a move the viewer
                    // made just before is not theirs to send any more, and
                    // the panel learns its keyboard and mouse no longer reach
                    // the desktop.
                    pointer.reset();
                    flushing = false;
                    let text = crate::screens::control_state(false);
                    if write_viewer(&mut sink, Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
            },
        }
    }
    // The session leaves with the connection: nothing a viewer's watch
    // registered may outlive it. Control its account holds starts its grace
    // instead of ending: a reload or a network drop keeps the screen.
    end_session(&server, &session).await;
    // The Computer ends its own side when the screen's connection closes; the
    // close frame is for a Computer still starting a desktop for this session.
    link.notify(HostFrame::ScreenClose {
        session: session.clone(),
    });
}

/// Ends one screen session, and starts the grace over the control it held.
///
/// The state machine owns no timer: the Space waits out the grace in
/// [`wait_out_grace`], so a screen whose User never comes back goes to its
/// Bots without any other request arriving.
async fn end_session(server: &Arc<SpaceServer>, session: &str) {
    let Some((computer, bot)) = server.screens.control_target(session) else {
        return;
    };
    let ordering = server.screens.lock_control(computer, bot).await;
    let Some(closed) = server.screens.close(session) else {
        return;
    };
    let grace = closed.grace.inspect(|grace| {
        // The control the session held waits for its account: the Computer is
        // told the screen is held, so its desktop stays up through the grace.
        notify_control_grace(
            &server.links,
            &server.state,
            grace.computer,
            &grace.session,
            grace.bot,
        );
    });
    drop(ordering);
    let Some(grace) = grace else {
        return;
    };
    let server = Arc::downgrade(server);
    tokio::spawn(async move { wait_out_grace(server, grace).await });
}

/// The wait before a failed expiry append is tried again; each later attempt
/// waits twice as long, up to [`GRACE_EXPIRY_MAX_BACKOFF`].
const GRACE_EXPIRY_BACKOFF: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(5)
} else {
    Duration::from_millis(100)
};

/// The longest wait between two attempts to record an ended grace.
///
/// A store that is down must not busy-loop the timer, and a store that comes
/// back must still heal the lease: the retry never gives up, it only slows
/// down.
const GRACE_EXPIRY_MAX_BACKOFF: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(3)
};

/// Waits out one screen's reconnect grace and gives the screen back when its
/// account did not return.
///
/// One loss starts one timer, and the timer re-reads the deadline: a viewer
/// that reconnects clears it, and a later loss sets a new one.
///
/// A record that refuses the end leaves the control held in both places: the
/// timer tries again under the screen's guard, re-reading the lease so it
/// records one end even when another path settled it meanwhile. It keeps
/// trying with a capped backoff until the lease is settled, so a store that
/// recovers after an outage still records the one end; there is one timer per
/// grace, and it ends when the lease does.
///
/// The timer holds no reference across its wait, so a Space that stops is not
/// kept alive by a grace it will not serve: the wait is in the record and the
/// next process recovers it.
async fn wait_out_grace(server: std::sync::Weak<SpaceServer>, grace: crate::screens::ControlGrace) {
    let mut backoff = GRACE_EXPIRY_BACKOFF;
    'grace: loop {
        let deadline = match server.upgrade() {
            Some(server) => server.screens.grace_deadline(grace.computer, grace.bot),
            None => return,
        };
        let Some(deadline) = deadline else {
            return;
        };
        let now = std::time::Instant::now();
        if let Some(wait) = deadline.checked_duration_since(now) {
            tokio::time::sleep(wait).await;
        }
        loop {
            // Each attempt upgrades the timer's weak reference, so the timer
            // never keeps a stopped Space alive across its wait.
            let Some(active) = server.upgrade() else {
                return;
            };
            let ordering = active.screens.lock_control(grace.computer, grace.bot).await;
            let now = std::time::Instant::now();
            let Some(change) =
                active
                    .screens
                    .expire_intent(grace.computer, grace.bot, grace.controller, now)
            else {
                // Either the grace was extended by a reconnection or the
                // control ended some other way; both leave nothing to do.
                let again = active
                    .screens
                    .grace_deadline(grace.computer, grace.bot)
                    .is_some();
                drop(ordering);
                if !again {
                    return;
                }
                backoff = GRACE_EXPIRY_BACKOFF;
                continue 'grace;
            };
            // The record takes the end and the resumes it settles before the
            // live grace ends or the Computer hears it: a store failure leaves
            // the control held, and a retry records one end.
            let settled = crate::screens::control_resume_drafts(
                &active.state,
                change.computer(),
                change.bot(),
            );
            match record_control_change(&active, &change, settled).await {
                Ok(resumed) => {
                    let expired =
                        active
                            .screens
                            .expire(grace.computer, grace.bot, grace.controller, now);
                    debug_assert!(
                        expired.is_some(),
                        "the screen's guard holds the grace it planned on"
                    );
                    notify_control_change(&active.links, &active.state, &change);
                    drop(ordering);
                    if resumed {
                        active.runs.enqueue(&active, change.bot());
                    }
                    return;
                }
                Err(error) => {
                    drop(ordering);
                    eprintln!(
                        "neha: cannot record an ended screen grace; the screen stays held until the record takes it: {error}"
                    );
                    drop(active);
                    tokio::time::sleep(backoff).await;
                    backoff = backoff.saturating_mul(2).min(GRACE_EXPIRY_MAX_BACKOFF);
                    // The retry re-reads the lease under the guard: a release or
                    // a reconnection in between ends its work here.
                }
            }
        }
    }
}

/// Tells one Computer who holds a screen after a control change.
///
/// The Computer that serves the screen now hears it, not the channel the
/// viewer attached to: a reconnect replaces a channel, and the new one must
/// learn the change too.
pub(crate) fn notify_control_change(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    change: &crate::screens::ControlChange,
) {
    let Some(link) = links.link(change.computer()) else {
        return;
    };
    // The record took the change before this notice, so the generation it
    // carries is the one the action's dispatch is judged against.
    let generation = screen_generation(state, change.computer(), change.bot());
    // A claim holds the screen; a release or an expired grace frees it.
    notify_control_mode(
        &link,
        change.session(),
        change.bot(),
        change.controlled(),
        change.controlled(),
        generation,
    );
}

/// Returns one screen's handoff generation as the record holds it.
fn screen_generation(state: &Mutex<crate::state::State>, computer: Id, bot: Id) -> u64 {
    state
        .lock()
        .map(|state| state.screen_generation(computer, bot))
        .unwrap_or(0)
}

/// Tells one Computer that a Bot's move ended the control of the screen it
/// left.
pub(crate) fn notify_control_moved(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    control: &crate::screens::EndedControl,
    bot: Id,
) {
    let Some(link) = links.link(control.computer) else {
        return;
    };
    let generation = screen_generation(state, control.computer, bot);
    notify_control_mode(&link, &control.session, bot, false, false, generation);
}

/// Tells one Computer that a screen is held for its User inside the reconnect
/// grace.
///
/// No session is connected, so nothing routes input, but the screen still
/// belongs to the User: its desktop must stay up and the Bot's screen actions
/// stay paused until the release or the end of the grace.
pub(crate) fn notify_control_grace(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    computer: Id,
    session: &str,
    bot: Id,
) {
    let Some(link) = links.link(computer) else {
        return;
    };
    let generation = screen_generation(state, computer, bot);
    notify_control_mode(&link, session, bot, false, true, generation);
}

/// Tells one Computer that a session holds, or no longer holds, its screen.
///
/// The notice is reliable: a queue that cannot take it closes the channel, and
/// the reconnect restates the Space's state. An acknowledgement to a viewer
/// must never outlive the truth the Computer was told.
fn notify_control_mode(
    link: &crate::computer_link::ComputerLink,
    session: &str,
    bot: Id,
    controlled: bool,
    held: bool,
    generation: u64,
) {
    let _ = link.notify_control(HostFrame::ControlMode {
        session: session.to_owned(),
        bot: bot.to_string(),
        controlled,
        held,
        generation,
    });
}

/// Forwards one viewer input event to a Computer.
///
/// Returns whether the frame entered the Computer's bounded queue: a queue
/// that cannot take a key or a button ends the input session instead of
/// pretending the event was delivered.
fn notify_control(
    link: &crate::computer_link::ComputerLink,
    session: &str,
    bot: Id,
    event: neha_computer::channel::ControlEvent,
) -> bool {
    link.notify(HostFrame::Control {
        session: session.to_owned(),
        bot: bot.to_string(),
        event,
    })
}

/// What forwarding one viewer input event did.
enum Forwarded {
    /// The Computer's bounded queue took the frame.
    Sent,
    /// The session no longer controls its screen: the frame is not owed.
    NotControlling,
    /// The Computer's queue could not take the frame.
    Lost,
}

/// Forwards one input event while the session still holds its screen at the
/// moment the frame leaves.
///
/// The receive-time check alone is not enough: a coalesced pointer move waits
/// for its interval, and another client can release the screen in between.
/// The control guard orders this check and send with every control change, so
/// a delayed move never leaves after the control ended.
async fn forward_control(
    server: &Arc<SpaceServer>,
    link: &crate::computer_link::ComputerLink,
    session: &str,
    computer: Id,
    bot: Id,
    event: neha_computer::channel::ControlEvent,
) -> Forwarded {
    let ordering = server.screens.lock_control(computer, bot).await;
    if !server.screens.controls(session) {
        return Forwarded::NotControlling;
    }
    let sent = notify_control(link, session, bot, event);
    drop(ordering);

    if sent {
        Forwarded::Sent
    } else {
        Forwarded::Lost
    }
}

/// What ending a lost input session found.
enum LostInputEnd {
    /// The control ended; the value names the Bot whose queue to wake.
    Ended(Option<Id>),
    /// The session no longer controlled the screen, so nothing was recorded.
    AlreadyFree,
    /// The record refused the end: control is unchanged and unacknowledged.
    Unrecorded,
}

/// Ends the control of a session whose key or button the bounded queue could
/// not take.
///
/// A dropped key-up would leave the desktop holding a key the User released,
/// and a dropped press would make one they hold invisible to the desktop. The
/// Space gives the screen back instead: the record takes the end, the Computer
/// hears it and releases what that session still holds down, the runs the
/// screen paused resume, and the viewer is told its keyboard and mouse no
/// longer reach the desktop. A store failure records nothing and tells
/// nothing: a control the record does not hold is not acknowledged.
async fn end_lost_input(
    server: &Arc<SpaceServer>,
    session: &str,
    computer: Id,
    bot: Id,
) -> LostInputEnd {
    let ordering = server.screens.lock_control(computer, bot).await;
    let Some(change) = server.screens.release_intent(session) else {
        drop(ordering);
        return LostInputEnd::AlreadyFree;
    };
    // The record takes the end and the resumes it settles before the live
    // control ends or the Computer hears it.
    let settled =
        crate::screens::control_resume_drafts(&server.state, change.computer(), change.bot());
    let resumed = match record_control_change(server, &change, settled).await {
        Ok(resumed) => resumed,
        Err(error) => {
            eprintln!("neha: cannot record a lost input session: {error}");
            drop(ordering);
            return LostInputEnd::Unrecorded;
        }
    };
    let released = server.screens.release(session);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the loss planned on"
    );
    notify_control_change(&server.links, &server.state, &change);
    drop(ordering);

    LostInputEnd::Ended(resumed.then_some(change.bot()))
}

/// The record event one screen control change writes.
///
/// One shape for every path that ends a control: a viewer's release, the end
/// of the grace, a command that releases the screen by name, and a Bot that
/// moves.
pub(crate) fn control_change_draft(change: &crate::screens::ControlChange) -> EventDraft {
    control_draft(
        change.session(),
        change.bot(),
        change.controller(),
        change.action(),
    )
}

/// The record event a Bot's move writes for the control its old screen lost.
pub(crate) fn control_moved_draft(control: &crate::screens::EndedControl, bot: Id) -> EventDraft {
    control_draft(&control.session, bot, control.controller, "moved")
}

/// The record event one control change writes, under its action's name.
fn control_draft(session: &str, bot: Id, controller: Id, action: &str) -> EventDraft {
    EventDraft::new(
        EventKind::ScreenControl,
        Author::User(controller),
        serde_json::json!({
            "session": session,
            "bot": bot,
            "controller": controller,
            "action": action,
        }),
    )
}

/// Records one screen control change and the waits it settles, for readers of
/// the record.
///
/// The change and the resumes or conversions it causes commit together: a
/// restart either reads both or neither. The caller persists before it applies
/// the live change or tells the Computer, so a store failure leaves the lease
/// and the runs' waits as they were and a retry records exactly one
/// transition. Returns whether the append resumed any run, so the caller wakes
/// its Bot's queue.
async fn record_control_change(
    server: &Arc<SpaceServer>,
    change: &crate::screens::ControlChange,
    settled: Vec<EventDraft>,
) -> Result<bool, StoreError> {
    let resumed = !settled.is_empty();
    let mut drafts = vec![control_change_draft(change)];
    drafts.extend(settled);
    record_events(
        server,
        format!("screen.control:{}:{}", change.session(), change.action()),
        drafts,
    )
    .await?;

    Ok(resumed)
}

/// Appends and applies events that are not a command's answer, and streams
/// them.
async fn record_events(
    server: &Arc<SpaceServer>,
    key: String,
    drafts: Vec<EventDraft>,
) -> Result<(), StoreError> {
    if drafts.is_empty() {
        return Ok(());
    }
    let appended = server
        .store
        .append(AppendRequest::new(Id::new(), key, drafts))
        .await?;
    if let Ok(mut state) = server.state.lock() {
        for event in &appended.events {
            if let Err(error) = state.apply(event) {
                eprintln!("neha: cannot project a screen change: {error}");
            }
        }
    }
    broadcast(server, &appended.events);

    Ok(())
}

/// Waits for a Computer's channel, so a watch can wake a sleeping worker.
async fn wait_for_link(
    server: &Arc<SpaceServer>,
    computer: Id,
    limit: std::time::Duration,
    cancelled: &mut tokio::sync::watch::Receiver<bool>,
) -> Option<Arc<crate::computer_link::ComputerLink>> {
    let started = std::time::Instant::now();
    loop {
        if let Some(link) = server.links.link(computer) {
            return Some(link);
        }
        if server.is_closed() || started.elapsed() > limit || *cancelled.borrow() {
            return None;
        }
        tokio::select! {
            _ = cancelled.changed() => return None,
            () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
        }
    }
}

/// Writes one message to a viewer, giving up when the viewer stopped reading
/// so a stuck socket cannot hold the session open.
async fn write_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: Message,
) -> Result<(), ()> {
    match tokio::time::timeout(SCREEN_WRITE_LIMIT, sink.send(message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// Tells one viewer that a control frame changed nothing, and why.
async fn refuse_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    reason: &str,
    code: Option<&str>,
) {
    let text = match code {
        Some(code) => serde_json::json!({ "error": reason, "code": code }).to_string(),
        None => serde_json::json!({ "error": reason }).to_string(),
    };
    let _ = write_viewer(sink, Message::Text(text.into())).await;
}

/// How long a viewer waits for its Computer's screen before the Space calls
/// it failed, including the time a sleeping worker takes to wake.
const SCREEN_ATTACH_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long one write to a viewer may take before the viewer is gone.
const SCREEN_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The Computer's own connection for one screen session.
///
/// The Computer opens it after the Space asks for a screen on the control
/// channel, so it is authenticated as that Computer and may attach only to its
/// own sessions.
async fn computer_screen(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<ScreenQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let computer = authenticate_computer(&server, &headers).await?;
    // Count the accepted picture line before axum spawns its upgrade task, so
    // a stop waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(ws
        .max_message_size(MAX_SCREEN_FRAME_BYTES)
        .max_frame_size(MAX_SCREEN_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                serve_screen_line(server, computer, query.session, socket).await;
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// The query a Computer's screen connection carries.
#[derive(Deserialize)]
struct ScreenQuery {
    session: String,
}

/// Copies a Computer's screen to the viewer waiting for it.
async fn serve_screen_line(
    server: Arc<SpaceServer>,
    computer: Id,
    session: String,
    socket: WebSocket,
) {
    let Some((to_viewer, mut from_viewer)) = server.screens.attach(&session, computer) else {
        // No viewer waits for this session, or it belongs to another Computer.
        return;
    };
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if to_viewer
                        .send(crate::screens::ScreenEvent::Bytes(bytes.to_vec()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    let _ = to_viewer
                        .send(crate::screens::ScreenEvent::Stopped)
                        .await;
                    break;
                }
                Some(Err(_)) => {
                    let _ = to_viewer
                        .send(crate::screens::ScreenEvent::Stopped)
                        .await;
                    break;
                }
                Some(Ok(_)) => {}
            },
            bytes = from_viewer.recv() => match bytes {
                Some(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
}

/// Returns the Computer a Bearer token authenticates, or the refusal to send.
async fn authenticate_computer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<Id, ApiError> {
    let token = bearer(headers)
        .ok_or_else(unauthorized_computer)?
        .to_owned();
    let computer = server
        .identity
        .authenticate_computer(&token)
        .await
        .map_err(identity_error)?
        .ok_or_else(unauthorized_computer)?;
    if !computer_is_recorded(server, computer)? {
        return Err(unauthorized_computer());
    }
    Ok(computer)
}

fn unauthorized_computer() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "a Computer token is required",
    )
}

/// Whether the Space operator explicitly accepted an unsandboxed Local
/// Computer. The Windows desktop sets this for its bundled Space; a remote
/// Space operator must set it deliberately.
fn unsandboxed_computers_allowed() -> bool {
    std::env::var("NEHA_ALLOW_UNSANDBOXED_COMPUTERS")
        .ok()
        .is_some_and(|value| allows_unsandboxed(Some(value.as_str())))
}

fn allows_unsandboxed(value: Option<&str>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

/// Serves one Computer's channel until it goes away.
///
/// The first frame must be a `Hello` naming the Computer the token belongs to,
/// speaking this Space's version, and stating that the machine fences its
/// Bots. The channel then registers, the run queue wakes, and frames flow both
/// ways until the connection drops, the Computer stays silent for too long, or
/// the Computer breaks the protocol.
/// Returns the access a Computer's greeting declares.
///
/// A greeting written before the capability fields takes them from its
/// `sandbox` flag: a sandboxed machine had the access model, and an
/// unsandboxed machine (an opted-in Windows daemon) had none of it. The
/// explicit fields win when a newer daemon sends them.
fn hello_access(
    sandbox: bool,
    supports_grants: Option<bool>,
    supports_full_access: Option<bool>,
) -> AccessCapabilities {
    AccessCapabilities {
        grants: supports_grants.unwrap_or(sandbox),
        full_access: supports_full_access.unwrap_or(sandbox),
        sandboxed: sandbox,
    }
}

async fn handle_computer_socket(
    mut socket: WebSocket,
    server: Arc<SpaceServer>,
    computer: Id,
    token: String,
) {
    // A connection that never greets is not the Computer we paired: it must
    // not hold a task open while waiting for a frame that may never come, and
    // a stop must end that wait so its handler drops the home lock.
    let mut stopping = server.stopping.subscribe();
    if server.is_closed() {
        return;
    }
    let hello = tokio::select! {
        _ = stopping.recv() => return,
        received = tokio::time::timeout(COMPUTER_HELLO, socket.recv()) => {
            match received {
                Ok(Some(Ok(Message::Text(text)))) => {
                    match serde_json::from_str::<DeviceFrame>(text.as_str()) {
                        Ok(DeviceFrame::Hello {
                            version,
                            computer: named,
                            workspace: _,
                            sandbox,
                            supports_grants,
                            supports_full_access,
                            origin,
                        }) => Some((
                            version,
                            named,
                            sandbox,
                            hello_access(sandbox, supports_grants, supports_full_access),
                            origin,
                        )),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    };
    // A daemon that cannot fence its machine never runs unless the Space
    // operator explicitly opted in to unsandboxed Local Computers. A connection
    // that names another Computer would act as that Computer: both are refused.
    let Some((version, named, sandbox, access, origin)) = hello else {
        return;
    };
    if version != CHANNEL_VERSION
        || named != computer.to_string()
        || (!sandbox && !unsandboxed_computers_allowed())
    {
        let unsandboxed_allowed = unsandboxed_computers_allowed();
        let reason = if version != CHANNEL_VERSION {
            "version_mismatch"
        } else if named != computer.to_string() {
            "name_mismatch"
        } else {
            "sandbox_not_allowed"
        };
        if version != CHANNEL_VERSION {
            // A version mismatch is an upgrade, not a fault: say which side is
            // old enough to fix.
            eprintln!(
                "neha: this Computer speaks channel version {version}, but this Space speaks {CHANNEL_VERSION}: update the Computer (or the Space) to the same release, then reconnect it"
            );
        }
        tracing::warn!(
            target: "neha::computer",
            event = "computer.reject",
            computer_id = %computer,
            version,
            sandbox,
            unsandboxed_allowed,
            reason,
            "Computer handshake rejected"
        );
        return;
    }
    // The origin reaches a Bot's shell environment; a malformed one would put
    // a different host in front of the run token, so the handshake is refused.
    let origin = match origin {
        Some(value) => match computer_origin(&value) {
            Some(origin) => Some(origin),
            None => {
                eprintln!("computer handshake rejected: the reported origin is not an origin");
                return;
            }
        },
        None => None,
    };

    // A revoke may have deleted the token after the HTTP check and before this
    // Hello passed its checks. The gate makes the final authentication and the
    // link publication one step: a revoked token cannot register a channel.
    let revoking = server.links.lock_revocations().await;
    let still_allowed = match server.identity.authenticate_computer(&token).await {
        Ok(Some(found)) => {
            found == computer && computer_is_recorded(&server, computer).unwrap_or(false)
        }
        Ok(None) | Err(_) => false,
    };
    if !still_allowed {
        return;
    }

    let (sink, mut stream) = socket.split();
    let (frames, mut outgoing) = mpsc::channel::<HostFrame>(computer_link::FRAME_QUEUE);
    // The daemon waits for this acknowledgement before it calls the channel
    // connected and resets its retry delay. Queue it before the link is
    // published, so a request that obtains the link cannot put an Action ahead
    // of the greeting answer.
    frames
        .send(HostFrame::Welcome)
        .await
        .expect("the fresh channel queue accepts its first frame");
    let link = server
        .links
        .connect_with_origin(computer, frames.clone(), access, origin);
    drop(revoking);
    // When a Computer reconnects, it replaces its old link and this handler
    // must stop: the Space already failed the old link's requests, and two
    // readers acting as one Computer would race each other.
    let mut closing = link.closed_signal();
    server.runs.wake_all(&server);
    // The writer owns the sending half, so this reader never blocks on a
    // Computer that stopped reading. Every frame has a deadline; one that
    // misses it closes the link, which fails its request and wakes this loop.
    let mut writer = tokio::spawn({
        let link = Arc::clone(&link);
        let mut closing = link.closed_signal();
        let mut sink = sink;
        async move {
            let mut cancelled_mid_send = false;
            loop {
                // A revoke can land between publishing the link and this
                // writer subscribing; the close signal already recorded then
                // would not wake `changed`, so read the current value too.
                if *closing.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = closing.changed() => break,
                    frame = outgoing.recv() => {
                        let Some(frame) = frame else { break; };
                        #[cfg(feature = "test-support")]
                        let is_action = matches!(frame, HostFrame::Action { .. });
                        #[cfg(feature = "test-support")]
                        if is_action {
                            crate::computer_link::pause_writer(link.computer).await;
                        }
                        let Ok(text) = serde_json::to_string(&frame) else { break; };
                        let deadline =
                            tokio::time::Instant::now() + computer_link::FRAME_TIMEOUT;
                        // `feed` accepts the frame into the sink's buffer but
                        // does not flush it. A close arriving while it waits
                        // must drop the socket without flushing: a buffered
                        // Action must not leave after a revoke reports success.
                        let fed = {
                            let feed = sink.feed(Message::Text(text.into()));
                            tokio::pin!(feed);
                            tokio::select! {
                                biased;
                                _ = closing.changed() => {
                                    cancelled_mid_send = true;
                                    break;
                                }
                                fed = tokio::time::timeout_at(deadline, &mut feed) => fed,
                            }
                        };
                        if !matches!(fed, Ok(Ok(()))) {
                            cancelled_mid_send = true;
                            link.close();
                            break;
                        }
                        #[cfg(feature = "test-support")]
                        if is_action {
                            crate::computer_link::pause_writer_after_feed(link.computer).await;
                            crate::computer_link::stall_writer_after_feed(link.computer).await;
                        }
                        if *closing.borrow() {
                            cancelled_mid_send = true;
                            break;
                        }
                        let flushed = tokio::select! {
                            biased;
                            _ = closing.changed() => {
                                cancelled_mid_send = true;
                                break;
                            }
                            flushed = tokio::time::timeout_at(deadline, sink.flush()) => flushed,
                        };
                        if !matches!(flushed, Ok(Ok(()))) {
                            cancelled_mid_send = true;
                            link.close();
                            break;
                        }
                    }
                }
            }
            if cancelled_mid_send {
                // The sink may hold a partially sent or buffered frame. Drop
                // it without flushing, then tell the revoke it can answer.
                drop(sink);
                link.mark_writer_stopped();
            } else {
                // Every earlier frame was flushed, so no Action is buffered:
                // the revoke can answer before the courtesy Close is sent.
                link.mark_writer_stopped();
                // Close from our side so a replaced Computer learns its
                // channel moved instead of discovering it on its next write.
                let _ = tokio::time::timeout(
                    computer_link::FRAME_TIMEOUT,
                    sink.send(Message::Close(None)),
                )
                .await;
            }
        }
    });
    link.set_writer_abort(writer.abort_handle());
    // A Computer that comes back lost the control state with its old channel.
    // The writer is running now, so it is told every screen a User still
    // holds; each notice is sent under its screen's control guard.
    restate_controls(&server, &link, computer).await;
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + COMPUTER_PING, COMPUTER_PING);
    let mut last_pong = Instant::now();
    loop {
        if *closing.borrow() || server.is_closed() {
            break;
        }
        tokio::select! {
            // The Space is stopping: end this channel so its handler can drop
            // the server handle that keeps the home lock.
            _ = stopping.recv() => break,
            changed = closing.changed() => {
                let _ = changed;
                break;
            }
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                let text = match message {
                    Message::Text(text) => text,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    // The channel speaks JSON text, nothing else.
                    Message::Binary(_) => break,
                };
                if text.len() > MAX_CHANNEL_FRAME_BYTES {
                    break;
                }
                match serde_json::from_str::<DeviceFrame>(text.as_str()) {
                    Ok(DeviceFrame::Pong) => last_pong = Instant::now(),
                    // A second Hello is a protocol error, not a heartbeat.
                    Ok(DeviceFrame::Hello { .. }) => break,
                    // A screen says why it stopped on the control channel;
                    // the viewer waiting on it reads that here.
                    Ok(DeviceFrame::ScreenFailed { session, reason }) => {
                        server.screens.report(
                            &session,
                            computer,
                            crate::screens::ScreenEvent::Failed(reason),
                        );
                    }
                    Ok(DeviceFrame::ScreenStopped { session }) => {
                        server
                            .screens
                            .report(&session, computer, crate::screens::ScreenEvent::Stopped);
                    }
                    Ok(frame) => {
                        if let Some((id, answer)) = computer_link::answer(frame) {
                            link.deliver(id, answer);
                        }
                    }
                    Err(_) => break,
                }
            }
            _ = ping.tick() => {
                if last_pong.elapsed() >= COMPUTER_IDLE {
                    break;
                }
                // A heartbeat must never block the reader: when the queue is
                // full the Computer is already wedged, and its requests will
                // fail on their own deadline.
                let _ = frames.try_send(HostFrame::Ping);
            }
        }
    }

    server.links.disconnect(&link);
    server.runs.wake_all(&server);
    // The writer stops on the link's close signal; give it its deadline, then
    // abort it if the socket refuses to finish. A revoke may already have
    // aborted it, but this handler alone joins it and publishes completion.
    if tokio::time::timeout(computer_link::FRAME_TIMEOUT, &mut writer)
        .await
        .is_err()
    {
        writer.abort();
        let _ = writer.await;
    }
    link.mark_writer_stopped();
}

/// Tells a reconnected Computer which screens a User still holds.
///
/// Each notice is sent under its screen's control guard, after the state was
/// read under that same guard: a release that races the reconnection is
/// ordered before or after this notice and the notice reads the state after
/// it, so the Computer never learns a hold that already ended.
async fn restate_controls(
    server: &Arc<SpaceServer>,
    link: &crate::computer_link::ComputerLink,
    computer: Id,
) {
    // The pairs are a snapshot of what the Space held when the channel came
    // up; a claim that lands later tells the new channel itself.
    for held in server.screens.held_on(computer) {
        #[cfg(any(test, feature = "test-support"))]
        pause_restate(computer).await;
        let ordering = server.screens.lock_control(computer, held.bot).await;
        let Some(now) = server.screens.held_screen(computer, held.bot) else {
            continue;
        };
        let generation = screen_generation(&server.state, computer, held.bot);
        let sent = link.notify_control(HostFrame::ControlMode {
            session: now.session,
            bot: held.bot.to_string(),
            controlled: now.controlled,
            held: true,
            generation,
        });
        drop(ordering);
        if !sent {
            break;
        }
    }
}

/// A pause installed before a reconnection reads one screen's control state,
/// for a reconnect-versus-release test.
#[cfg(any(test, feature = "test-support"))]
type RestatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static RESTATE_PAUSES: Mutex<Option<HashMap<Id, RestatePause>>> = Mutex::new(None);

/// Installs a pause before a reconnection restates one Computer's screens;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_restate_for_test(computer: Id) -> RestatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    RESTATE_PAUSES
        .lock()
        .expect("restate pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits before a reconnection reads one screen's control state, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_restate(computer: Id) {
    let pause = RESTATE_PAUSES
        .lock()
        .expect("restate pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// A pause installed after a viewer reconnection inherited one screen's
/// control, before the Computer is told, for a reconnect-versus-release test.
#[cfg(any(test, feature = "test-support"))]
type InheritPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static INHERIT_PAUSES: Mutex<Option<HashMap<Id, InheritPause>>> = Mutex::new(None);

/// Installs a pause after a reconnection inherits one screen's control;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_inherit_for_test(computer: Id) -> InheritPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    INHERIT_PAUSES
        .lock()
        .expect("inherit pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// A pause installed after a claim took one screen and before it records
/// what the claim binds, for a claim-versus-withdrawal test.
#[cfg(any(test, feature = "test-support"))]
type ClaimPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static CLAIM_PAUSES: Mutex<Option<HashMap<Id, ClaimPause>>> = Mutex::new(None);

/// Installs a pause after a claim took one screen; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_claim_for_test(computer: Id) -> ClaimPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    CLAIM_PAUSES
        .lock()
        .expect("claim pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits after a claim took one screen, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_claim(computer: Id) {
    let pause = CLAIM_PAUSES
        .lock()
        .expect("claim pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Waits after a reconnection inherited one screen's control, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_inherit(computer: Id) {
    let pause = INHERIT_PAUSES
        .lock()
        .expect("inherit pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Returns the value of an RFC 8187 `filename*`: every byte that is not an
/// `attr-char` as the uppercase hex of its UTF-8.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

async fn socket(
    Authed { account, session }: Authed,
    ws: WebSocketUpgrade,
    State(server): State<Arc<SpaceServer>>,
) -> Response {
    use tracing::Instrument as _;

    let connection_id = crate::diagnostics::request_id();
    let span = tracing::info_span!(
        target: "neha::ws",
        "ws.connection",
        connection_id = %connection_id,
        otel.kind = "internal",
    );
    // Count the accepted socket before axum spawns its upgrade task: under
    // load the task may not run before a stop begins, and the stop must still
    // wait for the server handle and home lock it owns.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            let span = span.clone();
            async move {
                let clients = Arc::clone(&server);
                clients.ws_clients.fetch_add(1, Ordering::Relaxed);
                span.in_scope(|| {
                    tracing::debug!(target: "neha::ws", event = "ws.connect", connection_id = %connection_id, "a client connected");
                });
                handle_socket(socket, server, account, session)
                    .instrument(span.clone())
                    .await;
                span.in_scope(|| {
                    tracing::debug!(target: "neha::ws", event = "ws.disconnect", connection_id = %connection_id, "a client disconnected");
                });
                clients.ws_clients.fetch_sub(1, Ordering::Relaxed);
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        })
}

async fn handle_socket(
    mut socket: WebSocket,
    server: Arc<SpaceServer>,
    account: Account,
    session: crate::identity::Session,
) {
    // The handshake and the record subscription are two waits; a removal that
    // lands between the request's authentication and this point must still
    // end the socket. Subscribe first, and state the session is live.
    let mut revocations = server.revocations.subscribe();
    match server
        .identity
        .session_is_live(account.id, session.id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            let _ = send_raw(
                &mut socket,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Unauthorized,
                    message: "this session was removed".to_owned(),
                },
            )
            .await;
            let _ = socket.close().await;
            return;
        }
        Err(error) => {
            let _ = send_raw(
                &mut socket,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Internal,
                    message: error.to_string(),
                },
            )
            .await;
            let _ = socket.close().await;
            return;
        }
    }
    let mut handshake_heartbeat = tokio::time::interval(HEARTBEAT);
    handshake_heartbeat.tick().await;
    // The greeting wait must end with the Space: a client that connects and
    // never sends `hello` holds this handler, and with it a server handle that
    // keeps the home lock. Subscribe before the wait and check the flag, so a
    // stop that landed just before the subscription is still seen.
    let mut stopping = server.stopping.subscribe();
    if server.is_closed() {
        let _ = socket.close().await;
        return;
    }
    let text = loop {
        tokio::select! {
            // The Space is stopping before the handshake finished.
            _ = stopping.recv() => {
                let _ = socket.close().await;
                return;
            }
            revoked = revocations.recv() => {
                let removed = match revoked {
                    Ok(id) => id == session.id,
                    Err(broadcast::error::RecvError::Lagged(_)) => !server
                        .identity
                        .session_is_live(account.id, session.id)
                        .await
                        .unwrap_or(false),
                    Err(broadcast::error::RecvError::Closed) => false,
                };
                if removed {
                    let _ = send_raw(
                        &mut socket,
                        ServerFrame::Error {
                            id: None,
                            code: ErrorCode::Unauthorized,
                            message: "this session was removed".to_owned(),
                        },
                    )
                    .await;
                    let _ = socket.close().await;
                    return;
                }
            }
            _ = handshake_heartbeat.tick() => {
                if !server
                    .identity
                    .session_is_live(account.id, session.id)
                    .await
                    .unwrap_or(false)
                {
                    let _ = send_raw(
                        &mut socket,
                        ServerFrame::Error {
                            id: None,
                            code: ErrorCode::Unauthorized,
                            message: "this session was removed".to_owned(),
                        },
                    )
                    .await;
                    let _ = socket.close().await;
                    return;
                }
            }
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) => break text,
                _ => return,
            },
        }
    };
    let (hello, capabilities) = match serde_json::from_str::<ClientFrame>(text.as_str()) {
        Ok(ClientFrame::Hello {
            version,
            capabilities,
        }) => (
            version,
            capabilities.into_iter().collect::<HashSet<String>>(),
        ),
        _ => {
            let _ = send_raw(
                &mut socket,
                ServerFrame::ProtocolError {
                    message: "the first frame must be hello".to_owned(),
                },
            )
            .await;
            return;
        }
    };
    if hello != PROTOCOL_VERSION {
        let _ = send_raw(
            &mut socket,
            ServerFrame::ProtocolError {
                message: format!("this Space speaks protocol version {PROTOCOL_VERSION}"),
            },
        )
        .await;
        return;
    }
    if send_raw(
        &mut socket,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
        },
    )
    .await
    .is_err()
    {
        return;
    }

    let (mut sink, mut stream) = socket.split();
    let (out, mut pending) = mpsc::channel::<ServerFrame>(128);
    let writer = tokio::spawn(async move {
        while let Some(frame) = pending.recv().await {
            let Ok(text) = serde_json::to_string(&frame) else {
                break;
            };
            if text.len() > MAX_FRAME_BYTES {
                let notice = ServerFrame::ProtocolError {
                    message: "a frame exceeded the 1 MiB limit".to_owned(),
                };
                if let Ok(text) = serde_json::to_string(&notice) {
                    let _ = sink.send(Message::Text(text.into())).await;
                }
                break;
            }
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        // A socket the Space ends says goodbye instead of resetting the
        // connection, so a client can tell the Space closed it.
        let _ = sink.send(Message::Close(None)).await;
    });

    let mut forwarder: Option<JoinHandle<()>> = None;
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.tick().await;

    loop {
        if server.is_closed() {
            break;
        }
        tokio::select! {
            // The Space is stopping: end this socket so its handler can drop
            // the server handle that keeps the home lock.
            _ = stopping.recv() => break,
            revoked = revocations.recv() => {
                // A command or a sign-out ended this session; finish the frames
                // already queued and tell the client why its next request will
                // fail, rather than letting a removed session act.
                let removed = match revoked {
                    Ok(id) => id == session.id,
                    // Revocations outran the channel: ask the record whether
                    // this session is still one of them.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        !server
                            .identity
                            .session_is_live(account.id, session.id)
                            .await
                            .unwrap_or(false)
                    }
                    Err(broadcast::error::RecvError::Closed) => false,
                };
                if removed {
                    let _ = send(
                        &out,
                        ServerFrame::Error {
                            id: None,
                            code: ErrorCode::Unauthorized,
                            message: "this session was removed".to_owned(),
                        },
                    )
                    .await;
                    break;
                }
            }
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                let Message::Text(text) = message else { continue; };
                match serde_json::from_str::<ClientFrame>(text.as_str()) {
                    Ok(ClientFrame::Hello { .. }) => {
                        if send(&out, ServerFrame::ProtocolError { message: "hello was already sent".to_owned() }).await.is_err() {
                            break;
                        }
                    }
                    Ok(ClientFrame::Subscribe { id: _, cursor, limit }) => {
                        // A removed session must read no snapshots and no live
                        // events, whether its broadcast arrived or not.
                        match server.identity.session_is_live(account.id, session.id).await {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: None,
                                        code: ErrorCode::Unauthorized,
                                        message: "this session was removed".to_owned(),
                                    },
                                )
                                .await;
                                break;
                            }
                            Err(error) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: None,
                                        code: ErrorCode::Internal,
                                        message: error.to_string(),
                                    },
                                )
                                .await;
                                break;
                            }
                        }
                        if let Some(task) = forwarder.take() {
                            // Await the abort: a replaced forwarder owns a
                            // server handle, and the home lock lives as long
                            // as the last one. Abort alone only schedules the
                            // teardown, so a stop could still miss the handle.
                            task.abort();
                            let _ = task.await;
                        }
                        let receiver = server.events.subscribe();
                        forwarder = Some(spawn_forwarder(
                            receiver,
                            server.clone(),
                            out.clone(),
                            cursor.unwrap_or(neha::seq::Seq::ZERO),
                            limit,
                            (account.id, session.id),
                            capabilities.clone(),
                        ));
                    }
                    Ok(ClientFrame::Command { id, command }) => {
                        if server.is_closed() {
                            let _ = send(&out, ServerFrame::Error { id: Some(id), code: ErrorCode::Unavailable, message: "the Space is stopping".to_owned() }).await;
                            break;
                        }
                        if send(&out, ServerFrame::Accepted { id }).await.is_err() {
                            break;
                        }
                        // A session a command ended must not act again even if
                        // the broadcast of its removal was lost.
                        match server.identity.session_is_live(account.id, session.id).await {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: Some(id),
                                        code: ErrorCode::Unauthorized,
                                        message: "this session was removed".to_owned(),
                                    },
                                )
                                .await;
                                break;
                            }
                            Err(error) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: Some(id),
                                        code: ErrorCode::Internal,
                                        message: error.to_string(),
                                    },
                                )
                                .await;
                                break;
                            }
                        }
                        // A recorded command answers from the record; it must not
                        // hold the Bot's place while it waits for the run's result.
                        let replayed = match &command {
                            CommandCall::BotMove { .. } => {
                                matches!(server.store.command(id).await, Ok(Some(_)))
                            }
                            _ => false,
                        };
                        // Taking the next place and recording it happen under the
                        // Bot's admit lock, so concurrent Messages confirm places
                        // that are unique and in the record's order. Two first
                        // submissions of one id may both miss the record and take
                        // the lock; the second then finds the record and waits for
                        // its result. That tiny race settles on the same answer.
                        //
                        // A move takes the same lock for its whole command: its
                        // check of the Bot's Computer and the event it appends must
                        // not interleave with another move, or the record would
                        // hold an event the projection refuses. The Computer the
                        // command saw before waiting is compared under the lock: a
                        // move that waited behind another move is refused instead
                        // of silently becoming a second, different move.
                        let admit = match &command {
                            CommandCall::BotMove { bot, .. } if !replayed => {
                                let observed = server.state.lock().ok().and_then(|state| {
                                    state.bots.get(bot).map(|bot| bot.computer)
                                });
                                let guard = server.runs.admit(*bot).await;
                                let current = server.state.lock().ok().and_then(|state| {
                                    state.bots.get(bot).map(|bot| bot.computer)
                                });
                                if current != observed {
                                    drop(guard);
                                    let moved = ApiError::invalid_argument(
                                        "the Bot moved while the command was waiting; show it and try again",
                                    );
                                    let _ = send(
                                        &out,
                                        ServerFrame::Error {
                                            id: Some(id),
                                            code: moved.code(),
                                            message: moved.to_string(),
                                        },
                                    )
                                    .await;
                                    continue;
                                }
                                Some(guard)
                            }
                            _ => None,
                        };
                        let context = server.command_context();
                        let reset = matches!(command, CommandCall::ComputerReset { .. });
                        let command_span = tracing::info_span!(
                            target: "neha::command",
                            "command",
                            command_id = %id,
                            otel.kind = "internal",
                        );
                        command_span.in_scope(|| {
                            tracing::debug!(target: "neha::command", event = "command.start", command_id = %id, "a command started");
                        });
                        let outcome = commands::execute(&context, &account, &session, id, command)
                            .instrument(command_span.clone())
                            .await;
                        // A Message that arrived during a reset queued a run
                        // whose pump saw the reset mark and stopped. Wake the
                        // pumps whether the reset succeeded or failed: the mark
                        // is gone either way.
                        if reset {
                            server.runs.wake_all(&server);
                        }
                        let result = match outcome {
                            Ok(outcome) => {
                                broadcast(&server, &outcome.events);
                                // The pump is woken before any frame whose failure
                                // ends this loop: a lost answer must not lose the run.
                                for bot in outcome.queued {
                                    server.runs.enqueue(&server, bot);
                                }
                                drop(admit);
                                if let Some(seq) = outcome.committed
                                    && send(&out, ServerFrame::Committed { id, seq }).await.is_err()
                                {
                                    break;
                                }
                                outcome.result
                            }
                            Err(error) => {
                                command_span.in_scope(|| {
                                    tracing::warn!(
                                        target: "neha::command",
                                        event = "command.fail",
                                        command_id = %id,
                                        code = ?error.code(),
                                        "a command failed"
                                    );
                                });
                                crate::metrics::install().ws_command_error(&format!("{:?}", error.code()));
                                let _ = send(&out, ServerFrame::Error { id: Some(id), code: error.code(), message: error.to_string() }).await;
                                continue;
                            }
                        };
                        if send(&out, ServerFrame::Confirmed { id, result }).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        if send(&out, ServerFrame::ProtocolError { message: "the frame is not valid JSON".to_owned() }).await.is_err() {
                            break;
                        }
                    }
                }
            }
            _ = heartbeat.tick() => {
                match server.identity.session_is_live(account.id, session.id).await {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = send(
                            &out,
                            ServerFrame::Error {
                                id: None,
                                code: ErrorCode::Unauthorized,
                                message: "this session was removed".to_owned(),
                            },
                        )
                        .await;
                        break;
                    }
                    Err(_) => {}
                }
                let cursor = server.store.last_seq().await.unwrap_or(neha::seq::Seq::ZERO);
                if send(&out, ServerFrame::Heartbeat { cursor }).await.is_err() {
                    break;
                }
            }
        }
    }

    if let Some(task) = forwarder.take() {
        // Await the abort so the forwarder's server handle is dropped before
        // this handler ends: the home lock lives as long as the last handle.
        task.abort();
        let _ = task.await;
    }
    drop(out);
    let _ = writer.await;
}

async fn send_raw(socket: &mut WebSocket, frame: ServerFrame) -> Result<(), ()> {
    let text = serde_json::to_string(&frame).map_err(|_| ())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}

async fn send(out: &mpsc::Sender<ServerFrame>, frame: ServerFrame) -> Result<(), ()> {
    out.send(frame).await.map_err(|_| ())
}

fn broadcast(server: &SpaceServer, events: &[neha::record::Event]) {
    for event in events {
        let _ = server.events.send(event.clone());
    }
}

fn spawn_forwarder(
    mut receiver: broadcast::Receiver<neha::record::Event>,
    server: Arc<SpaceServer>,
    out: mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    (account, session): (Id, Id),
    capabilities: HashSet<String>,
) -> JoinHandle<()> {
    let capabilities = Arc::new(capabilities);
    tokio::spawn(async move {
        // The socket ends a removed session too; the forwarder checks on its
        // own so a lost end cannot leave events streaming to it.
        let mut revocations = server.revocations.subscribe();
        if !server
            .identity
            .session_is_live(account, session)
            .await
            .unwrap_or(false)
        {
            return;
        }
        let reader = server.store.reader();
        let allows = || visibility(&server, account);
        let mut cursor = match catch_up(
            &reader,
            &out,
            cursor,
            limit,
            account,
            &capabilities,
            &allows,
        )
        .await
        {
            Ok(cursor) => cursor,
            Err(StreamError::Oversized(event)) => {
                let _ = out
                    .send(ServerFrame::ProtocolError {
                        message: format!("event {event} is larger than the frame limit"),
                    })
                    .await;
                return;
            }
            Err(StreamError::Store | StreamError::Closed) => {
                let _ = out
                    .send(ServerFrame::Error {
                        id: None,
                        code: ErrorCode::Internal,
                        message: "the record could not be read".to_owned(),
                    })
                    .await;
                return;
            }
        };
        loop {
            let received = tokio::select! {
                revoked = revocations.recv() => {
                    let removed = match revoked {
                        Ok(id) => id == session,
                        Err(broadcast::error::RecvError::Lagged(_)) => !server
                            .identity
                            .session_is_live(account, session)
                            .await
                            .unwrap_or(false),
                        Err(broadcast::error::RecvError::Closed) => false,
                    };
                    if removed {
                        return;
                    }
                    continue;
                }
                event = receiver.recv() => event,
            };
            match received {
                Ok(event) => {
                    if event.seq <= cursor {
                        continue;
                    }
                    // Publishers append and then broadcast independently, so a
                    // later sequence may arrive first. Drain the ordered record
                    // instead of advancing the cursor over an earlier event the
                    // client may still be shown: a skipped event must never
                    // hide a visible one that precedes it.
                    if cursor.next() != Some(event.seq) {
                        match catch_up(
                            &reader,
                            &out,
                            cursor,
                            limit,
                            account,
                            &capabilities,
                            &|| visibility(&server, account),
                        )
                        .await
                        {
                            Ok(next) => cursor = next,
                            Err(StreamError::Oversized(event)) => {
                                let _ = out
                                    .send(ServerFrame::ProtocolError {
                                        message: format!(
                                            "event {event} is larger than the frame limit"
                                        ),
                                    })
                                    .await;
                                break;
                            }
                            Err(StreamError::Store | StreamError::Closed) => break,
                        }
                        continue;
                    }
                    let seq = event.seq;
                    // A client sees its own events and the Space-wide ones,
                    // and a later kind only when it named the capability that
                    // admits it. A skipped event still advances the cursor, so
                    // a later reconnect neither repeats nor misses it.
                    let view = visibility(&server, account);
                    let Some(event) = event_for_account(account, event, &view, &capabilities)
                    else {
                        cursor = seq;
                        continue;
                    };
                    let frame = ServerFrame::Event { event };
                    if !frame_fits(&frame) {
                        let _ = out
                            .send(ServerFrame::ProtocolError {
                                message: format!("event {seq} is larger than the frame limit"),
                            })
                            .await;
                        break;
                    }
                    if out.send(frame).await.is_err() {
                        break;
                    }
                    cursor = seq;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    crate::metrics::install().ws_events_lagged();
                    let allows = || visibility(&server, account);
                    match catch_up(
                        &reader,
                        &out,
                        cursor,
                        limit,
                        account,
                        &capabilities,
                        &allows,
                    )
                    .await
                    {
                        Ok(next) => cursor = next,
                        Err(StreamError::Oversized(event)) => {
                            let _ = out
                                .send(ServerFrame::ProtocolError {
                                    message: format!(
                                        "event {event} is larger than the frame limit"
                                    ),
                                })
                                .await;
                            break;
                        }
                        Err(StreamError::Store | StreamError::Closed) => break,
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[derive(Debug)]
enum StreamError {
    Store,
    Oversized(neha::seq::Seq),
    Closed,
}

/// Projects a recorded event onto the shape a reader without the thinking
/// capability decodes.
///
/// A caller that names the thinking capability reads the recorded payload; a
/// caller that does not reads the shape written before the mapping existed.
/// Its `ModelData` rejects the new `thinking` field, and its level vocabulary
/// has no `off`, so the keys are removed for that reader alone. Events are
/// notifications either way: a current client refetches the Providers and Bots
/// it cares about, and the command surface (`model_list`, `provider_list`,
/// `bot_show`) carries a Model's thinking mapping. Only the wire frame
/// changes; the recorded event stays as written.
fn project_event(
    mut event: neha::record::Event,
    capabilities: &HashSet<String>,
) -> neha::record::Event {
    let kind = event.kind;
    let Some(data) = event.data.as_object_mut() else {
        return event;
    };
    // A client that declared only the original `vault` capability reads the
    // event shape it published: its `VaultSaved` decoder has no `sealed` field
    // and rejects unknown keys, so the generation reference is absent for that
    // reader alone. A caller that named `vault_update` reads the generation
    // (replacement events only reach such callers). The recorded event keeps
    // it either way.
    if kind == EventKind::VaultSaved && !capabilities.contains(VAULT_UPDATE_CAPABILITY) {
        data.remove("sealed");
    }
    // The picture was added to the create event after the base vocabulary. A
    // reader that did not name the capability still decodes the shape it
    // published; the current client reads the field.
    if kind == EventKind::BotCreated && !capabilities.contains(BOT_PICTURE_CAPABILITY) {
        data.remove("picture");
    }
    if matches!(kind, EventKind::BotCreated | EventKind::BotUpdated)
        && !capabilities.contains(BOT_RESPONSE_CAPABILITY)
    {
        data.remove("response_mode");
    }
    if capabilities.contains(THINKING_CAPABILITY) {
        return event;
    }
    if matches!(
        kind,
        EventKind::ProviderAdded | EventKind::ProviderModelsUpdated
    ) && let Some(models) = data.get_mut("models").and_then(Value::as_array_mut)
    {
        for model in models {
            if let Some(model) = model.as_object_mut() {
                // The accepted-level list beside it is what the older reader
                // understands; the mapping is not.
                model.remove("thinking");
            }
        }
    }
    // A level the older vocabulary cannot name is absent for it: a Provider
    // keeps its protocol default, and a Bot inherits its Model's level.
    if data.get("thinking").is_some_and(|level| level == "off") {
        data.remove("thinking");
        if kind == EventKind::BotUpdated {
            // The older vocabulary clears a level with `reset_thinking`;
            // without it the reader would keep the level it already had.
            data.insert("reset_thinking".to_owned(), Value::Bool(true));
        }
    }
    event
}

fn event_for_account(
    account: Id,
    event: neha::record::Event,
    view: &Visibility,
    capabilities: &HashSet<String>,
) -> Option<neha::record::Event> {
    if matches!(
        event.kind,
        EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunFinished
            | EventKind::RunWaiting
            | EventKind::RunResumed
    ) && let Some(run) = event
        .data
        .get("run")
        .and_then(Value::as_str)
        .and_then(|run| run.parse::<Id>().ok())
        && let Some(group) = view.run_conversations.get(&run).copied()
        && view.readable_groups.contains(&group)
        && !view.readable_runs.contains(&run)
    {
        let mut projected = event;
        projected.kind = EventKind::GroupStateChanged;
        projected.data = serde_json::json!({"group": group});
        projected.acting = None;
        return Some(projected);
    }
    if !visible_to(account, &event, view) || !admits(capabilities, event.kind) {
        return None;
    }
    let mut event = project_event(event, capabilities);
    if event.kind == EventKind::BotDeleted
        && let Some(groups) = event.data.get_mut("groups").and_then(Value::as_array_mut)
    {
        groups.retain(|group| {
            group
                .as_str()
                .and_then(|group| group.parse::<Id>().ok())
                .is_some_and(|group| view.readable_groups.contains(&group))
        });
    }
    if matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided
    ) && event.acting != Some(account)
        && let Some(conversation) = conversation_of_event(&event, view)
        && view.known_groups.contains(&conversation)
    {
        event.data = match event.kind {
            EventKind::ApprovalRequested => serde_json::json!({
                "approval": event.data.get("approval"),
                "conversation": conversation,
                "bot": event.data.get("bot"),
                "tool": event.data.get("tool"),
                "cautions": event.data.get("cautions"),
                "waiting_on": event.data.get("acting"),
                "decided": null,
                "can_answer": false,
            }),
            EventKind::ApprovalDecided => serde_json::json!({
                "approval": event.data.get("approval"),
                "conversation": conversation,
                "allow": event.data.get("allow"),
                "decided": event.data.get("allow"),
                "can_answer": false,
            }),
            _ => unreachable!(),
        };
    }
    Some(event)
}

fn frame_fits(frame: &ServerFrame) -> bool {
    serde_json::to_vec(frame).is_ok_and(|bytes| bytes.len() + 4096 <= MAX_FRAME_BYTES)
}

/// Sends every recorded page that fits a frame, then returns the cursor.
async fn catch_up(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    capabilities: &HashSet<String>,
    visibility: &(dyn Fn() -> Visibility + Send + Sync),
) -> Result<neha::seq::Seq, StreamError> {
    let page_size = limit.unwrap_or(256).clamp(1, 256);
    let mut cursor = cursor;
    let mut sent = false;
    loop {
        let page = reader
            .events_from(cursor, page_size)
            .await
            .map_err(|error| {
                crate::metrics::install().store_error("subscription_read");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "subscription_read",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "a subscription read failed"
                );
                StreamError::Store
            })?;
        // Read the access after the page, not before it: an event another
        // socket wrote while this read was in flight is judged by the access
        // that holds now, not by the one that held before the read.
        let view = visibility();
        if page.events.is_empty() {
            if page.next > cursor {
                cursor = page.next;
                continue;
            }
            if !sent {
                out.send(ServerFrame::Snapshot {
                    cursor,
                    events: Vec::new(),
                })
                .await
                .map_err(|_| StreamError::Closed)?;
            }
            return Ok(cursor);
        }
        let full_page = page.events.len() == page_size;
        let first = page.events[0].seq;
        let page_next = page.next;
        // Only the account's own events and the Space-wide ones go into a
        // snapshot, and a later kind only to a caller that named its
        // capability; a filtered event still counts as scanned, so the cursor
        // never repeats it. A sharing change rebuilds the snapshot before the
        // events after it, so a revocation in this page already hides what
        // comes next.
        let mut view = view;
        let mut events: Vec<neha::record::Event> = Vec::new();
        for event in page.events {
            if matches!(
                event.kind,
                neha::record::EventKind::BotAccessChanged
                    | neha::record::EventKind::GroupCreated
                    | neha::record::EventKind::GroupMemberAdded
                    | neha::record::EventKind::GroupMemberRemoved
                    | neha::record::EventKind::GroupDeleted
                    | neha::record::EventKind::BotDeleted
                    | neha::record::EventKind::PageAccessChanged
                    | neha::record::EventKind::PageDeleted
            ) {
                view = visibility();
            }
            if let Some(event) = event_for_account(account, event, &view, capabilities) {
                events.push(event);
            }
        }
        if events.is_empty() {
            cursor = page_next;
            if full_page {
                continue;
            }
            if !sent {
                out.send(ServerFrame::Snapshot {
                    cursor,
                    events: Vec::new(),
                })
                .await
                .map_err(|_| StreamError::Closed)?;
            }
            return Ok(cursor);
        }
        let complete = events.len();
        while !events.is_empty() {
            let candidate = if events.len() == complete {
                page_next
            } else {
                events.last().map(|event| event.seq).unwrap_or(cursor)
            };
            let frame = ServerFrame::Snapshot {
                cursor: candidate,
                events: events.clone(),
            };
            if frame_fits(&frame) {
                break;
            }
            events.pop();
        }
        if events.is_empty() {
            return Err(StreamError::Oversized(first));
        }
        let next = events.last().map(|event| event.seq).unwrap_or(page_next);
        // The chunk's cursor is where scanning resumes: the whole page when
        // its events fit, otherwise the last event the chunk holds.
        let next = if complete == events.len() {
            page_next
        } else {
            next
        };
        out.send(ServerFrame::Snapshot {
            cursor: next,
            events,
        })
        .await
        .map_err(|_| StreamError::Closed)?;
        sent = true;
        // A full page or a trimmed page leaves more to read.
        if !full_page && next >= page_next {
            return Ok(next);
        }
        cursor = next;
    }
}

/// Returns whether a caller's declared capabilities admit one event kind.
///
/// A kind the protocol version already carries needs no capability; a later
/// Presentation kind reaches only a caller that named the capability the
/// command surface gives it.
fn admits(capabilities: &HashSet<String>, kind: neha::record::EventKind) -> bool {
    neha::surface::event_capability(kind).is_none_or(|capability| capabilities.contains(capability))
}

/// Returns whether one account may see an event.
///
/// This milestone has no Groups: an event belongs to the User who wrote it, to
/// the User a Bot wrote it for, or to the Space itself. A Space-wide event is
/// one every account can already read through `provider list` or `model list`:
/// the Provider's address and its Models are not per-account secrets, so a
/// settings page open in another account follows them too. What the Space
/// offers every member is also Space-wide: a Space MCP server or skill, and the
/// changes to them. A personal credential, a personal server, a Bot's skill,
/// and a package's installation stay with the account they belong to. A
/// package's removal is every account's: the payload is only the package's
/// identifier, and a member whose open views still show the package's servers
/// and skills must refresh when the Admin takes it away.
///
/// The record is what decides: an event that names no scope is a historical
/// one, and a reader treats it the way the command surface treats a personal
/// resource, so it never widens what an older record lets a member read.
/// What the projection lets one account read right now.
///
/// The filter is rebuilt when a page starts, never held across a send: a
/// record page is filtered from a snapshot, and an event that changed the
/// snapshot reaches the next page.
#[derive(Clone, Default)]
pub(crate) struct Visibility {
    /// Whether the account administers the Space.
    pub(crate) administers: bool,
    /// The Bots the account may use.
    pub(crate) usable_bots: HashSet<Id>,
    /// The Chats the account owns and may still open.
    pub(crate) readable_chats: HashSet<Id>,
    /// The Groups the account currently belongs to.
    pub(crate) readable_groups: HashSet<Id>,
    /// Every Group the projection knows.
    pub(crate) known_groups: HashSet<Id>,
    /// The Runs the account acts for.
    pub(crate) readable_runs: HashSet<Id>,
    /// The Conversation that holds each Approval.
    pub(crate) approval_conversations: HashMap<Id, Id>,
    /// The Conversation that holds each Run.
    pub(crate) run_conversations: HashMap<Id, Id>,
    /// The Pages the account may read.
    pub(crate) readable_pages: HashSet<Id>,
    /// Whether `readable_chats` and `readable_runs` are the projection's answer
    /// rather than a test hook's role-only filter.
    pub(crate) readable_chats_known: bool,
}

/// Reads the visibility snapshot one account has now.
fn visibility(server: &SpaceServer, account: Id) -> Visibility {
    match server.state.lock() {
        Ok(state) => Visibility {
            administers: state
                .users
                .get(&account)
                .is_some_and(|user| user.role.administers()),
            usable_bots: state
                .bots
                .values()
                .filter(|bot| bot.access.allows(bot.owner, account))
                .map(|bot| bot.id)
                .collect(),
            readable_chats: state
                .chats
                .values()
                .filter(|chat| state.reads_chat(chat.id, account).is_some())
                .map(|chat| chat.id)
                .collect(),
            readable_runs: state
                .runs
                .values()
                .filter(|run| {
                    run.acting == account
                        && (state.reads_chat(run.chat, account).is_some()
                            || state.reads_group(run.chat, account).is_some())
                })
                .map(|run| run.id)
                .collect(),
            readable_groups: state
                .groups
                .values()
                .filter(|group| state.user_in_group(group.id, account))
                .map(|group| group.id)
                .collect(),
            known_groups: state.groups.keys().copied().collect(),
            approval_conversations: state
                .approvals
                .iter()
                .map(|approval| (approval.approval, approval.chat))
                .collect(),
            run_conversations: state
                .runs
                .iter()
                .map(|(run, view)| (*run, view.chat))
                .collect(),
            readable_pages: state
                .pages
                .values()
                .filter(|page| page.view.access.allows(page.view.owner, account))
                .map(|page| page.view.id)
                .collect(),
            readable_chats_known: true,
        },
        Err(_) => Visibility {
            administers: false,
            usable_bots: HashSet::new(),
            readable_chats: HashSet::new(),
            readable_groups: HashSet::new(),
            known_groups: HashSet::new(),
            readable_runs: HashSet::new(),
            approval_conversations: HashMap::new(),
            run_conversations: HashMap::new(),
            readable_pages: HashSet::new(),
            readable_chats_known: true,
        },
    }
}

/// Returns the Bot an event is about, when it names one.
fn event_bot(event: &neha::record::Event) -> Option<Id> {
    event
        .data
        .get("bot")
        .and_then(Value::as_str)
        .and_then(|bot| bot.parse().ok())
}

fn conversation_of_event(event: &neha::record::Event, view: &Visibility) -> Option<Id> {
    event
        .data
        .get("chat")
        .and_then(Value::as_str)
        .and_then(|chat| chat.parse().ok())
        .or_else(|| {
            event
                .data
                .get("approval")
                .and_then(Value::as_str)
                .and_then(|approval| approval.parse::<Id>().ok())
                .and_then(|approval| view.approval_conversations.get(&approval).copied())
        })
}

/// Whether one account may see an event, given what the projection lets it
/// read now.
fn visible_to(account: Id, event: &neha::record::Event, view: &Visibility) -> bool {
    use neha::record::EventKind;

    let administers = view.administers;
    // The file access a run pinned is the Computer's instruction, not a User's
    // event: it names the owner's machine paths and no client reads it. Keep it
    // out of every account's stream, including the acting User's.
    if event.kind == EventKind::RunAccess {
        return false;
    }
    if event.kind == EventKind::BotDeleted {
        return true;
    }
    if matches!(
        event.kind,
        EventKind::MemoryAdded
            | EventKind::MemoryAnswered
            | EventKind::RuleAdded
            | EventKind::SkillAdded
    ) && let Some(bot) = event
        .data
        .get("bot")
        .and_then(Value::as_str)
        .and_then(|bot| bot.parse::<Id>().ok())
        && !view.usable_bots.contains(&bot)
    {
        return false;
    }
    if event.kind == EventKind::GroupDeleted {
        return event
            .data
            .get("members")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|member| member.parse::<Id>().ok() == Some(account))
            });
    }
    if matches!(
        event.kind,
        EventKind::GroupCreated | EventKind::GroupMemberAdded | EventKind::GroupMemberRemoved
    ) {
        let Some(group) = event
            .data
            .get("group")
            .and_then(Value::as_str)
            .and_then(|group| group.parse::<Id>().ok())
        else {
            return false;
        };
        if event.kind == EventKind::GroupCreated {
            return matches!(event.author, neha::record::Author::User(id) if id == account);
        }
        let member = event.data.get("member").and_then(|member| {
            serde_json::from_value::<neha::record::GroupMemberRef>(member.clone()).ok()
        });
        return view.readable_groups.contains(&group)
            || matches!(member, Some(neha::record::GroupMemberRef::User { id }) if id == account);
    }
    if matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided
    ) && let Some(conversation) = conversation_of_event(event, view)
        && view.known_groups.contains(&conversation)
    {
        return view.readable_groups.contains(&conversation);
    }
    // The stream of a Chat belongs to the User who owns it, and only while the
    // Bot still lets them use it: revoking access takes the Chat, its messages,
    // and its Cards out of the record that User reads, not only out of its
    // commands. The projection keeps the Chat; the reader may not.
    if view.readable_chats_known
        && let Some(conversation) = conversation_of_event(event, view)
    {
        if view.known_groups.contains(&conversation) {
            if !view.readable_groups.contains(&conversation) {
                return false;
            }
            if matches!(event.kind, EventKind::MessageAdded | EventKind::FileAdded) {
                return true;
            }
        } else if !view.readable_chats.contains(&conversation) {
            return false;
        }
    }
    // A Run's stream is the Chat's stream: its replies, steps, actions, and
    // replies name work the reader only follows while the Chat is readable.
    // The event carries the Run, and the projection maps it to that Chat.
    if view.readable_chats_known
        && let Some(run) = event
            .data
            .get("run")
            .and_then(Value::as_str)
            .and_then(|run| run.parse::<Id>().ok())
        && !view.readable_runs.contains(&run)
    {
        return false;
    }
    // The invitation change belongs to the account's current role, not to the
    // author: a demoted Admin stops seeing it, including changes it made.
    if event.kind == EventKind::InvitationChanged {
        return administers;
    }
    // So do a package's installation, enablement, and report: their payloads
    // name the package's source, digest, contents, and skipped parts, which
    // only an Admin reads. Every Admin sees them, and a demoted Admin stops
    // seeing the ones it wrote.
    if matches!(
        event.kind,
        EventKind::PluginInstalled
            | EventKind::PluginEnabled
            | EventKind::PluginDisabled
            | EventKind::PluginReported
    ) {
        return administers;
    }
    // Page content is read through its own ACL, not through the source Chat
    // or the Bot that authored it. A Page event names no Chat once it has been
    // saved, so the projection's readable Pages decide.
    if matches!(
        event.kind,
        EventKind::PageCreated | EventKind::PageSaved | EventKind::PageRenamed
    ) {
        return event
            .data
            .get("page")
            .and_then(Value::as_str)
            .and_then(|page| page.parse::<Id>().ok())
            .is_some_and(|page| view.readable_pages.contains(&page));
    }
    // A sharing change tells both the People who lost access and those who
    // gained it, so either side of the change admits it. The event carries no
    // Page title or content.
    if event.kind == EventKind::PageAccessChanged {
        let neha::record::Author::User(owner) = event.author else {
            return false;
        };
        let previous = event
            .data
            .get("previous")
            .cloned()
            .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
        let access = event
            .data
            .get("access")
            .cloned()
            .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
        return owner == account
            || previous.is_some_and(|access| access.allows(owner, account))
            || access.is_some_and(|access| access.allows(owner, account));
    }
    // A deletion reaches the owner and the readers the Page had when it was
    // deleted. A reader whose access ended earlier already dropped the Page
    // when that change arrived.
    if event.kind == EventKind::PageDeleted {
        let neha::record::Author::User(owner) = event.author else {
            return false;
        };
        let access = event
            .data
            .get("access")
            .cloned()
            .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
        return owner == account || access.is_some_and(|access| access.allows(owner, account));
    }
    if matches!(event.author, neha::record::Author::User(author) if author == account) {
        return true;
    }
    if event.acting == Some(account) {
        return true;
    }

    match event.kind {
        EventKind::UserJoined
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::ProviderAdded
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved => true,
        // The pending invitation belongs to the Space Owner and the Admins, so
        // only they learn that another Admin changed it.
        EventKind::InvitationChanged => administers,
        // A Space server is every member's; a personal one is its owner's.
        EventKind::McpServerAdded => {
            event.data.get("scope").and_then(Value::as_str) == Some("space")
        }
        // Only a Space server's change is every member's: the update payload
        // names no person, so the scope the writer recorded decides. A
        // personal credential's change records the User scope even on a Space
        // server, so attaching a credential never reveals who did it.
        EventKind::McpServerUpdated | EventKind::McpServerRemoved => {
            event.data.get("scope").and_then(Value::as_str) == Some("space")
        }
        // A Space skill is every member's; a Bot's is its owner's.
        EventKind::SkillAdded => event.data.get("library").and_then(Value::as_str) == Some("space"),
        EventKind::SkillRemoved => {
            event.data.get("library").and_then(Value::as_str) == Some("space")
        }
        // A removal carries only the package id, so every member may learn
        // that the package left and refresh what it offered. An installation
        // and an enabled/disabled change carry source, commit, and digest
        // metadata and stay the Admin's, as do the package events of a record
        // this rule does not name.
        EventKind::PluginRemoved => true,
        // Who may use a Bot is not a secret between its Users: every User of
        // the Space learns a sharing change, so a revoked User drops the Bot
        // and a newly allowed one lists it.
        EventKind::BotAccessChanged => true,
        // A User who may use a Bot needs its current name and Computer.
        EventKind::BotRenamed | EventKind::BotMoved => {
            event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot))
        }
        _ => false,
    }
}

/// An authenticated account.
pub struct Authed {
    /// The account the request's token belongs to.
    pub account: Account,
    /// The session that signed the request in.
    pub session: crate::identity::Session,
}

impl FromRequestParts<Arc<SpaceServer>> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        server: &Arc<SpaceServer>,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer(&parts.headers)
            .or_else(|| {
                let browser_host = parts
                    .headers
                    .get(HOST)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|host| is_browser_authority(server, host));
                browser_host
                    .then(|| cookie_token(&parts.headers, &server.session_cookie))
                    .flatten()
            })
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthorized,
                    "a session token is required",
                )
            })?;
        let authenticated = server
            .identity
            .authenticate_session(token)
            .await
            .map_err(identity_error)?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthorized,
                    "the token is not valid",
                )
            })?;

        Ok(Self {
            account: authenticated.account,
            session: authenticated.session,
        })
    }
}

/// Heals a join a crash left between the account, the record, and the
/// invitation it claimed.
///
/// A join claims the invitation, writes the account, appends
/// `neha.user.joined`, and finishes the claim. A crash between any two steps
/// leaves one of these states, and this settles each before the Space accepts
/// connections:
///
/// - the claim names a User the record holds: finish the claim, so the link
///   admits no one else;
/// - the claim names no recorded User: release it, so the link admits one
///   Person again; the account, when it exists, is dropped below;
/// - an account the record never saw: drop it and its tokens.
///
/// The record decides every role, so the stored roles are brought in step
/// here too. A record whose User has no account cannot sign in and is refused
/// rather than served broken.
async fn reconcile_identity(identity: &Identity, state: &SpaceState) -> Result<(), ServerError> {
    let recorded: std::collections::HashMap<Id, neha::role::Role> = state
        .users
        .iter()
        .map(|(id, user)| (*id, user.role))
        .collect();
    let accounts = identity.account_ids().await?;
    for claim in identity.invitation_claims().await? {
        if recorded.contains_key(&claim) {
            identity.finalize_invitation(claim).await?;
        } else {
            identity.release_invitation(claim).await?;
        }
    }
    for account in &accounts {
        if !recorded.contains_key(account) {
            identity.forget_account(*account).await?;
        }
    }
    for account in recorded.keys() {
        if !accounts.contains(account) {
            return Err(ServerError::IdentityOutOfStep(format!(
                "the record names the User {account} but no account signs it in"
            )));
        }
    }
    let roles: Vec<(Id, neha::role::Role)> = recorded
        .iter()
        .map(|(account, role)| (*account, *role))
        .collect();
    identity.sync_roles(&roles).await?;

    Ok(())
}

/// Appends the invitation-change events a crash left unappended.
///
/// A create or revoke records its event command in the transaction that made
/// the change. A crash before the append leaves that notice behind; the start
/// appends the same event and forgets the notice, so no open client keeps a
/// stale pending invitation.
async fn flush_invitation_notices(store: &Store, identity: &Identity) -> Result<(), ServerError> {
    for (command, event_command, author) in identity.pending_notices().await? {
        store
            .append(AppendRequest::new(
                event_command,
                format!("invitation-notice:{command}"),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(author),
                    serde_json::json!({}),
                )],
            ))
            .await?;
        // The projection holds nothing for this Presentation event, so the
        // record's readers get it from the subscription they open next.
        identity.clear_notice(command).await?;
    }

    Ok(())
}

/// Heals a pairing a crash left between its claim and its Computer's record.
///
/// `computer_add` claims the code, appends the Computer and its command result,
/// then finishes the claim by writing the machine's token. A crash between the
/// steps leaves one of two states, and this settles both before the Space
/// accepts connections:
///
/// - the claim has no recorded Computer: roll it back, so the code works again
///   and the machine keeps polling pending;
/// - the record has the Computer but the claim is not finished: write the
///   token, so the machine becomes approved and can authenticate.
async fn reconcile_pairings(server: &Arc<SpaceServer>) -> Result<(), ServerError> {
    for claim in server.identity.pairing_claims().await? {
        let recorded = {
            let state = server.state.lock().map_err(|_| {
                ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
            })?;
            state
                .computers
                .get(&claim.computer)
                .is_some_and(|computer| computer.owner == claim.owner)
        };
        if recorded {
            if !claim.finalized
                && !server
                    .identity
                    .finalize_pairing(claim.owner, claim.computer)
                    .await?
            {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.pairing.reconcile.failed",
                    computer_id = %claim.computer,
                    reason = "claim_vanished",
                    "a recorded Computer's pairing claim vanished while reconciling"
                );
            }
        } else {
            server
                .identity
                .release_pairing(claim.owner, claim.computer)
                .await?;
        }
    }

    Ok(())
}

/// Finishes runs the previous Space run left working.
///
/// A one-shot run is answered or failed; it is never silently dropped. The
/// Bot says the work was interrupted and the command that started the run
/// receives that failure as its result. This runs after the Space owns its
/// port and before it serves, so a start that cannot listen writes nothing.
async fn recover_interrupted(store: &Store, state: &Mutex<SpaceState>) -> Result<(), StoreError> {
    // A run whose action waited keeps waiting when its approval is undecided;
    // an allowed one is left for the pump to resume. Anything else that was
    // still running when the Space stopped is recovered from its record: the
    // pump replays the completed steps and verifies or refuses an action that
    // started and never returned. A record that cannot be replayed fails the
    // run here, with its own message, instead of being dropped or rerun.
    let interrupted: Vec<crate::state::RunView> = {
        let state = state
            .lock()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state
            .runs
            .values()
            .filter(|run| {
                run.status == crate::state::RunStatus::Running || resume_reason(run).is_some()
            })
            .filter(|run| !state.is_resumable(run))
            .cloned()
            .collect()
    };
    for run in interrupted {
        // A run that stood aside resumes once no User can hold the screen it
        // waited for: control is live state and the previous Space process is
        // gone. Its first request reads the sentence the wait implies, and the
        // resume is recorded so a later restart reads the run as working.
        let resume = resume_reason(&run);
        match commands::prepare_recovery(
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
        ) {
            Ok(plan) => {
                if let Some((reason, instruction)) = resume {
                    let draft = crate::screens::run_resumed_draft(&run, reason, instruction);
                    record_startup_events(
                        store,
                        state,
                        format!("run.resume:{}", run.id),
                        vec![draft],
                    )
                    .await?;
                }
                let mut state = state
                    .lock()
                    .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
                if matches!(plan, commands::RecoveryPlan::Final { .. }) {
                    state.mark_final_recovered(run.id);
                } else if resume.is_none() {
                    state.mark_recovered(run.id);
                }
            }
            Err(reason) => {
                fail_interrupted(store, state, &run, &reason).await?;
            }
        }
    }

    Ok(())
}

/// Appends and applies events a start records before it serves. Returns
/// whether the record took them.
async fn record_startup_events(
    store: &Store,
    state: &Mutex<SpaceState>,
    key: String,
    drafts: Vec<EventDraft>,
) -> Result<bool, StoreError> {
    if drafts.is_empty() {
        return Ok(false);
    }
    let appended = store
        .append(AppendRequest::new(Id::new(), key, drafts))
        .await?;
    if !appended.existing {
        let mut state = state
            .lock()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        for event in &appended.events {
            state.apply(event).map_err(StoreError::Corrupt)?;
        }
    }

    Ok(!appended.events.is_empty())
}

/// Why a run that stood aside resumes when the Space starts, and the sentence
/// its first request reads.
///
/// A wait for control is over at a start because control is live state; a
/// takeover the User declined resumes with the sentence that says so. A
/// takeover nobody answered stays waiting.
fn resume_reason(
    run: &crate::state::RunView,
) -> Option<(neha::record::RunResumeReason, &'static str)> {
    let waiting = run.waiting.as_ref()?;
    match waiting.reason {
        neha::record::RunWaitReason::Control => Some((
            if waiting.answer == Some(neha::record::TakeoverAnswer::TakeControl) {
                neha::record::RunResumeReason::TakeoverAccepted
            } else {
                neha::record::RunResumeReason::Control
            },
            crate::state::AFTER_CONTROL_NOTE,
        )),
        neha::record::RunWaitReason::Takeover => {
            (waiting.answer == Some(neha::record::TakeoverAnswer::NotNow)).then_some((
                neha::record::RunResumeReason::TakeoverDeclined,
                crate::state::TAKEOVER_DECLINED_NOTE,
            ))
        }
    }
}

/// Records an interrupted run the record cannot replay as failed.
async fn fail_interrupted(
    store: &Store,
    state: &Mutex<SpaceState>,
    run: &crate::state::RunView,
    reason: &str,
) -> Result<(), StoreError> {
    let message = Id::new();
    let text = format!("I could not continue after the interruption: {reason}.");
    let error = format!("the Space stopped before the run finished: {reason}");
    let usage = commands::known_usage(state, run.id);
    let drafts = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(run.bot),
            serde_json::json!({"message": message, "chat": run.chat, "text": text, "run": run.id}),
        )
        .acting(run.acting),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            serde_json::json!({
                "run": run.id,
                "status": crate::state::RunStatus::Failed,
                "reply": message,
                "usage": usage,
                "error": error,
            }),
        )
        .acting(run.acting),
    ];
    let mut request = AppendRequest::new(Id::new(), format!("recover:{}", run.id), drafts);
    if run.settles_command {
        request = request.with_confirmation(
            run.command,
            serde_json::json!({
                "run": run.id,
                "message": run.message,
                "status": "failed",
                "reply": message,
                "text": text,
                "error": error,
            }),
        );
    }
    let appended = store.append(request).await?;
    let mut state = state
        .lock()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    for event in &appended.events {
        state.apply(event).map_err(StoreError::Corrupt)?;
    }

    Ok(())
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;

    value.strip_prefix("Bearer ").map(str::trim)
}

fn cookie_token<'a>(headers: &'a HeaderMap, cookie_name: &str) -> Option<&'a str> {
    let cookies = headers.get(COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (name, value) = cookie.trim().split_once('=')?;
        (name == cookie_name).then_some(value)
    })
}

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

struct Invite {
    secret: String,
    digest: [u8; 32],
}

impl Invite {
    fn generate() -> Self {
        let mut bytes = [0_u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let secret = URL_SAFE_NO_PAD.encode(bytes);
        let digest = digest(&secret);

        Self { secret, digest }
    }

    fn accepts(&self, secret: &str) -> bool {
        digest(secret).ct_eq(&self.digest).into()
    }
}

fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[derive(Default)]
struct LoginLimiter {
    failures: HashMap<String, Vec<Instant>>,
    sources: HashMap<IpAddr, Vec<Instant>>,
}

impl LoginLimiter {
    /// The key a name counts under: names sign in in any ASCII case, so every
    /// spelling of one account shares its budget, and accounts the schema
    /// keeps apart keep theirs.
    fn key(display_name: &str) -> String {
        display_name.to_ascii_lowercase()
    }

    fn allows(&mut self, display_name: &str, source: IpAddr) -> bool {
        self.prune();
        let key = Self::key(display_name);
        let account_ok = self
            .failures
            .get(&key)
            .is_none_or(|failures| failures.len() < LOGIN_ATTEMPTS);
        let source_ok = self
            .sources
            .get(&source)
            .is_none_or(|failures| failures.len() < SOURCE_ATTEMPTS);
        let room_for_name = self.failures.contains_key(&key) || self.failures.len() < LOGIN_NAMES;

        account_ok && source_ok && room_for_name
    }

    fn record(&mut self, display_name: &str, source: IpAddr) {
        let now = Instant::now();
        self.failures
            .entry(Self::key(display_name))
            .or_default()
            .push(now);
        self.sources.entry(source).or_default().push(now);
    }

    /// Takes back an attempt that succeeded.
    fn release(&mut self, display_name: &str, source: IpAddr) {
        if let Some(failures) = self.failures.get_mut(&Self::key(display_name)) {
            failures.pop();
            if failures.is_empty() {
                self.failures.remove(&Self::key(display_name));
            }
        }
        if let Some(failures) = self.sources.get_mut(&source) {
            failures.pop();
            if failures.is_empty() {
                self.sources.remove(&source);
            }
        }
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.failures.retain(|_, failures| {
            failures.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            !failures.is_empty()
        });
        self.sources.retain(|_, failures| {
            failures.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            !failures.is_empty()
        });
    }
}

/// The Space's memory of pairing attempts that are running or failed.
///
/// A pairing code is cheap to guess at if a caller may fire attempts in
/// parallel: two connections could both read a count below the limit and both
/// proceed. An attempt therefore takes its place before any asynchronous work
/// starts, and releases it once the attempt ends. Only failed attempts stay
/// counted for the window; a success frees its place at once.
///
/// The book lives in memory, so it resets when the Space restarts. Each
/// account has its own count; unrelated accounts never block one another.
#[derive(Default)]
pub struct PairingAttempts {
    /// Attempts that started and have not settle()d yet, by account.
    running: HashMap<Id, Vec<Instant>>,
    /// Failed attempts by account, inside the window.
    failures: HashMap<Id, Vec<Instant>>,
}

impl PairingAttempts {
    /// Takes one attempt place for an account before its lookup runs.
    ///
    /// Returns `false` when the account already has a full window of attempts
    /// or failed ones. The caller must call [`settle`](Self::settle) whatever
    /// the attempt's outcome, or its place stays taken until the window moves.
    pub(crate) fn reserve(&mut self, account: Id) -> bool {
        self.prune();
        let attempts = self.failures.get(&account).map_or(0, Vec::len)
            + self.running.get(&account).map_or(0, Vec::len);
        if attempts >= PAIRING_ATTEMPTS {
            return false;
        }
        self.running
            .entry(account)
            .or_default()
            .push(Instant::now());

        true
    }

    /// Releases the place [`reserve`](Self::reserve) took.
    ///
    /// A failed attempt stays counted for the window; a successful one or one
    /// whose lookup failed for a reason the User did not cause frees the place.
    pub(crate) fn settle(&mut self, account: Id, failed: bool) {
        if let Some(running) = self.running.get_mut(&account) {
            running.pop();
            if running.is_empty() {
                self.running.remove(&account);
            }
        }
        if failed {
            self.failures
                .entry(account)
                .or_default()
                .push(Instant::now());
        }
    }

    /// Drops attempts and failures that aged out of their window.
    fn prune(&mut self) {
        let now = Instant::now();
        self.running.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
        self.failures.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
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

    /// Mutes this Space's push notifications for a while.
    pub fn mute_push(running: &Running, minutes: u64) -> Result<u64, String> {
        running
            .server
            .push
            .mute(minutes)
            .map_err(|error| error.message().to_owned())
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
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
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
        serde_json::from_value(serde_json::json!({
            "cred_id": URL_SAFE_NO_PAD.encode(passkey.cred_id()),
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
