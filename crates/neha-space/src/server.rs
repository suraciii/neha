//! The Space's HTTP and WebSocket server.
//!
//! A client admitted by the Control Plane reaches every Space capability
//! through one WebSocket and sends and receives Files over HTTP.

use std::net::SocketAddr;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use axum::Json;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::routing::{any, get, patch, post};
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, MAX_PAGE_BYTES};
use neha::template::MAX_BOT_TEMPLATE_BYTES;
use serde_json::Value;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

use crate::commands::CommandPlane;
#[cfg(any(test, feature = "test-support"))]
use crate::commands::{SIGN_IN_EXPIRED, SIGN_IN_INCOMPLETE, SIGN_IN_TTL, SignInStatus};
use crate::config::{ConfigError, Storage};
use crate::diagnostics::storage_kind;
pub use crate::error::ApiError;
pub(crate) use crate::error::identity_error;
use crate::home::{Home, HomeLock};
use crate::identity::{Account, Identity, IdentityError};
use neha_blob::blobs::BlobsError;
use neha_model_client::{ModelClient, ModelError};
use neha_net::proxy::ProxyConfig;
use neha_record::ownership::OwnershipGuard;

pub(crate) use neha_net::authority::split_authority;
#[doc(hidden)]
pub use neha_net::authority::{canonical_authority, same_authority};
/// The default Computer tool timeout.
#[doc(hidden)]
pub const DEFAULT_TOOL_TIMEOUT: Duration = neha_computer::local::DEFAULT_TIMEOUT;
pub use crate::identity::PairingAttempts;
use crate::identity::ticket::{PairLimiter, TicketError};
use crate::secrets::SecretsError;
use crate::space::Running;
pub use auth::{Authenticated, DelegatedCredentialSource, Session, SessionClient};
pub use auth::{BoxFuture, DELEGATED_ISSUER, DelegatedIdentity, DelegatedSignIn, SessionAuthority};
use bot_templates::{download_bot_template, upload_bot_template};
use card_sandbox::mcp_card_sandbox;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use card_sandbox::{CARD_SANDBOX_CSP, CARD_SANDBOX_PAGE};
pub use client::Authed;
pub(crate) use client::bearer;
#[doc(hidden)]
pub use client::cache_control as client_cache_control;
use client::{browser_request, browser_session, client_file, cookie_token};
#[cfg(test)]
use computer_socket::hello_access;
use computer_socket::{computer_screen, computer_socket};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use computer_socket::{
    pause_attach_for_test, pause_claim_for_test, pause_inherit_for_test, pause_restate_for_test,
};
#[doc(hidden)]
pub use direct::direct_peers_notify;
pub use directory::{SpaceDirectory, SpaceDirectoryError, SpaceTransferLock};
pub use directory::{
    SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated, SpaceDirectoryInvitationUrl,
    SpaceDirectoryMember,
};
use files::{
    bot_board_read, bot_file_download, bot_file_upload, bot_library, bot_message, bot_page_create,
    bot_page_download, bot_page_save, bot_task_get, bot_task_list, bot_thread_read, file_download,
    file_preview, file_upload, page_content, page_download, page_print, run_action_image,
};
#[doc(hidden)]
pub use guard::add_space_security_headers;
#[cfg(any(debug_assertions, test, feature = "test-support"))]
#[doc(hidden)]
pub use guard::lock_order_root;
use guard::{guard, matched_route, trace_request};
pub use models::{
    ComputeUsageDebit, DelegatedModels, DeploymentFlags, DeploymentModelCatalog,
    DeploymentModelRuntime, DeploymentPluginSnapshot, DeploymentPlugins, DeploymentUsageDebit,
    HostedComputePricing, StaticDeploymentFlags,
};
use neha_record::state::State as SpaceState;
use neha_record_sql::store::StoreError;
pub(crate) use origin::{OriginKind, ResolvedOrigin};
pub(crate) use origin::{browser_origin, request_origin, resolve, resolve_headers};
use pair_token::{PairTokens, computer_pair_token_create, computer_pair_token_redeem};
#[cfg(any(test, feature = "test-support"))]
use pairing::MAX_PAIRING_FIELD_BYTES;
#[cfg(test)]
use pairing::is_absolute_path;
use pairing::{
    ANONYMOUS_PAIR_PERMITS, computer_is_recorded, computer_pair, computer_pair_poll,
    computer_pair_start, computer_ticket,
};
#[doc(hidden)]
pub use proxy::browser_host as local_browser_host;
use proxy::{browser_host, is_browser_authority, public_url_from_env, refuse_unencrypted_listener};
#[doc(hidden)]
pub use proxy::{loopback_host, normalize_public_url};
use push::{push_status, push_subscribe, push_unsubscribe};
use sessions::logout;
use sign_in::{mcp_sign_in_bind, mcp_sign_in_callback, oauth_client_metadata};
#[cfg(any(test, feature = "test-support"))]
use sign_in::{sign_in_cookie, sign_in_cookie_cleared, sign_in_cookie_name};
#[cfg(test)]
pub(crate) use socket::project_event;
use socket::socket;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use socket::{StreamError, Visibility, catch_up};
use ssh_upgrade::{SshUpgrades, computer_ssh_upgrade, computer_ssh_upgrade_status};
#[cfg(feature = "test-support")]
use startup::start_with_options;
#[doc(hidden)]
pub use startup::{DelegatedSpaceOptions, SpaceOptions};
pub use startup::{
    prepare_start, start, start_with_tool_timeout, start_with_ui, start_with_ui_prepared,
    start_with_ui_public,
};
#[cfg(any(test, feature = "test-support"))]
pub use startup::{
    start_with_clock, start_with_external_origin, start_with_options_for_test,
    start_with_worker_config,
};
use viewer::screen;

mod attention;
mod auth;
mod bot_templates;
mod card_sandbox;
mod client;
mod computer_socket;
mod delegated;
pub(crate) mod direct;
mod directory;
mod export;
mod files;
mod guard;
mod models;
mod origin;
mod pair_token;
mod pairing;
mod proxy;
mod public_pages;
mod public_templates;
mod push;
mod sessions;
mod sign_in;
mod socket;
mod ssh_upgrade;
mod startup;
mod viewer;
mod voice;
mod voice_session;

/// How long a browser session cookie lasts: 400 days.
const SESSION_MAX_AGE_SECONDS: u64 = 400 * 24 * 60 * 60;
/// The Host schema version recorded in one portable Space export's manifest.
///
/// `neha-space` does not depend on `neha-host`; the deployment tests assert
/// this stays equal to `neha_host::HOST_SCHEMA_VERSION` so a Host schema bump
/// cannot silently drift from exported source metadata.
pub const SPACE_EXPORT_HOST_SCHEMA_VERSION: i64 = 19;
/// Maximum concurrent subscription catch-up / lag-recovery DB reads per Space.
pub(crate) const CATCHUP_RECOVERY_PERMITS: usize = 8;
/// How many pairing attempts one User may have in a window.
/// Per-key locks that disappear once their last holder is gone.
type WeakLocks<K> = std::collections::HashMap<K, std::sync::Weak<tokio::sync::Mutex<()>>>;

/// A Space ready to answer clients.
pub struct SpaceServer {
    /// The exclusive lock on this home. Run pumps share it so a dropped server
    /// cannot release the home while a pump still writes to the record.
    _home_lock: Arc<HomeLock>,
    /// The backend proof that this process may still mutate the Space.
    pub(crate) ownership: Arc<dyn OwnershipGuard>,
    /// The command authority shared with the Run pumps.
    pub(crate) plane: Arc<CommandPlane>,
    /// The pump handles a command context hands to a reset's wake guard.
    ///
    /// Built once from this server's handles: every field is shared, and a
    /// command only needs it while it runs.
    run_wake: std::sync::OnceLock<Arc<neha_bot::run::RunDeps>>,
    /// The one Run dependency bundle this server shares, kept alive so an
    /// event scope's weak handles outlive each temporary clone.
    run_deps: std::sync::OnceLock<neha_bot::run::RunDeps>,
    /// This Space's home, for exports that read the local database and blobs.
    home: Home,
    /// The PostgreSQL business pool this Space records in, when it runs on
    /// PostgreSQL rather than SQLite.
    #[cfg(feature = "postgres")]
    pg_pool: Option<sqlx::PgPool>,
    storage: Storage,
    pub(crate) model: Arc<ModelClient>,
    /// The sessions a command or a sign-out just ended, so a socket holding one
    /// closes instead of acting on a dead session.
    /// Tells every accepted socket that the Space is stopping, so its handler
    /// ends and the last handle to the server can drop.
    stopping: broadcast::Sender<()>,
    /// Tells the channel outbound loop to flush its buffered cards and stop.
    channel_stopping: broadcast::Sender<()>,
    /// Whether the channel outbound loop has drained its buffers (or never
    /// started), so a graceful stop waits for it before aborting tasks.
    outbound_flushed: tokio::sync::watch::Sender<bool>,
    pub(crate) tool_timeout: Duration,
    /// Bounded `events` retention policy validated at Space startup.
    pub(crate) event_retention_policy: crate::config::EventRetentionPolicy,
    /// Local-ticket and device-code starts, counted per source address.
    pub(crate) pairs: Mutex<PairLimiter>,
    /// Pairing polls, counted per source address at polling pace.
    pub(crate) pair_polls: Mutex<PairLimiter>,
    /// Bounds anonymous pairing database work so a flood cannot queue ahead
    /// of signed-in callers for the record's connections.
    pub(crate) pair_work: tokio::sync::Semaphore,
    /// One-way pairing tokens, stored by digest in memory for ten minutes.
    pub(crate) pair_tokens: PairTokens,
    /// Serializes token redemption so one token cannot mint two Computers.
    pub(crate) pair_redeem: tokio::sync::Mutex<()>,
    /// In-flight and recently finished SSH-to-Local upgrade jobs.
    pub(crate) ssh_upgrades: SshUpgrades,
    /// Bounds concurrent subscription catch-up / lag-recovery DB reads so a
    /// burst of lagging sockets cannot saturate the Record pool.
    pub(crate) catchup_work: tokio::sync::Semaphore,
    /// Bounded 2-second positive Session liveness cache for live fanout frames.
    pub(crate) session_liveness: delegated::SessionLivenessCache,
    /// The ticket file this start wrote for its Admin, with its digest.
    start_ticket: Mutex<Option<crate::identity::ticket::StartTicket>>,
    /// Set once the Space stops: no command may then start new work.
    closed: Arc<AtomicBool>,
    /// Connected browser WebSockets, for the metrics gauge.
    pub(crate) ws_clients: AtomicU64,
    /// When this Space first had no clients, Runs, or Computers.
    idle_since: Mutex<Option<Instant>>,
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
    uploads: Mutex<WeakLocks<Id>>,
    /// One in-flight speech-to-text request per Account.
    voice_locks: Mutex<WeakLocks<Id>>,
    /// One in-flight read-aloud request per Account, independent of the
    /// transcription lock so dictating and reading aloud never block each other.
    speech_locks: Mutex<WeakLocks<Id>>,
    /// One open voice conversation per Account per Chat, held for the life of
    /// the socket so a second connection to the same Chat is refused.
    voice_session_locks: Mutex<WeakLocks<(Id, Id)>>,
    ui: Option<PathBuf>,
    /// Cached build identity of the served entry point, refreshed by mtime.
    client_release_cache: tokio::sync::Mutex<client::ClientReleaseCache>,
    session_cookie: String,
    /// The one external HTTPS origin a Local Space also serves, when its
    /// operator configured a trusted TLS proxy in front of it.
    pub(crate) external_origin: Option<String>,
    /// The authority the browser uses: the public origin or the local host and port.
    browser_authority: Mutex<Option<String>>,
    /// The Gateway authentication and forwarded-address policy.
    proxy: ProxyConfig,
    /// The installed browser clients' push subscriptions.
    pub(crate) push: std::sync::Arc<crate::push::Push>,
    /// The Space's external chat channels (WeChat ClawBot).
    #[doc(hidden)]
    pub channels: std::sync::Arc<crate::channel::Channels>,
    /// Rendered Page previews the Desktop shell renders offscreen and returns.
    pub(crate) page_previews: Arc<crate::page_preview::PagePreviews>,
    /// Serializes delegated Membership creation and its join-event repair.
    provisioning: tokio::sync::Mutex<()>,
    /// Caps concurrent `GET /api/space/export` streams to one at a time per Space.
    pub(crate) export_gate: Arc<tokio::sync::Semaphore>,
    /// The one distributor Computer updates are served through: signed
    /// manifests, verified artifact bytes, and Desktop feed tickets.
    pub(crate) computer_updates: Arc<crate::computer_updates::ComputerUpdates>,
}

impl Deref for SpaceServer {
    type Target = CommandPlane;

    fn deref(&self) -> &Self::Target {
        &self.plane
    }
}

impl crate::screens::ScreenHost for SpaceServer {
    fn screens(&self) -> &crate::screens::Screens {
        &self.plane.screens
    }

    fn state(&self) -> &neha_record::state::SharedState {
        &self.plane.state
    }

    fn links(&self) -> &crate::computer_link::ComputerLinks {
        &self.plane.links
    }

    fn enqueue_bot(&self, bot: Id) {
        self.plane
            .runs
            .enqueue_deps(&SpaceServer::run_deps(self), bot);
    }

    fn worker_runtime(&self) -> Option<&Arc<crate::workers::WorkerRuntime>> {
        self.plane.worker_runtime.as_ref()
    }

    fn store(&self) -> &neha_record_sql::store::ProjectedStore {
        &self.plane.store
    }
}

impl crate::workers::WorkerResetHost for SpaceServer {
    fn settle_reset_command<'a>(
        &'a self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move { self.plane.store.settle_command(command, result).await })
    }

    fn finish_reset_state(&self, computer: Id, command: Id, failed: bool) {
        if let Ok(mut runtime) = self.plane.runtime.lock() {
            if failed {
                runtime.mark_reset_failed(command);
            }
            runtime.end_reset(computer);
        }
    }

    fn wake_reset_runs(&self) {
        self.plane.runs.wake_all_deps(&SpaceServer::run_deps(self));
    }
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

/// Starts a test Space with independently advanceable expiry and presence clocks.
#[cfg(feature = "test-support")]
pub async fn start_with_presence_clock(
    home: Home,
    port: u16,
    expiry_clock: Arc<dyn neha_record::clock::Clock>,
    presence_clock: Box<dyn crate::presence::Clock>,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = None;
    options.workers = crate::config::WorkerPlan::LocalOnly;
    options.clock = expiry_clock;
    options.presence_clock = presence_clock;
    start_with_options(options, port).await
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
    proxy: ProxyConfig,
    workers: crate::config::WorkerPlan,
    kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    containerized: bool,
    database_plan: crate::config::DatabasePlan,
}

/// A point-in-time snapshot of a Space's User roles and roster sequence.
pub type RosterSnapshot = (Vec<(Id, neha::role::Role)>, neha::seq::Seq);

impl SpaceServer {
    /// Grants an accepted invitation's landing authority once its Member's
    /// Space-local identity exists. A deleted target or a lost inviter grant is
    /// a safe no-op; a storage failure is returned so a Cluster provision can
    /// retry.
    pub async fn apply_invitation_landing(
        &self,
        invitation_id: Id,
        inviter_subject: &str,
        invitee_subject: &str,
        landing_kind: &str,
        landing_id: Id,
    ) -> Result<(), ApiError> {
        crate::commands::landing::apply_invitation_landing(
            &self.plane,
            invitation_id,
            inviter_subject,
            invitee_subject,
            landing_kind,
            landing_id,
        )
        .await
    }

    /// Writes the Local Computer ticket for a delegated Space Owner.
    ///
    /// Hosting opens delegated Spaces directly rather than through the standalone
    /// startup helper, so it calls this after the Owner Membership is provisioned.
    #[doc(hidden)]
    pub async fn issue_local_ticket(
        &self,
        path: Option<PathBuf>,
        url: &str,
    ) -> Result<Option<PathBuf>, ServerError> {
        let Some(path) = path else {
            return Ok(None);
        };
        crate::identity::ticket::clear(&self.identity).await?;
        crate::identity::ticket::remove_file(&path).await?;
        let Some(owner) = self.identity.owner_account().await? else {
            return Ok(None);
        };
        let start =
            crate::identity::ticket::issue_for_start(&self.identity, &path, owner.id, url).await?;
        *self.start_ticket.lock().map_err(|_| {
            ServerError::IdentityOutOfStep("the start ticket is unavailable".to_owned())
        })? = Some(start.clone());
        Ok(Some(start.path))
    }

    /// The authority one command reads and writes through.
    pub(crate) fn command_context(&self) -> crate::commands::CommandContext<'_> {
        self.command_context_for_connection(Id::new())
    }

    /// Runs `operation` while holding this Space's role-change lock so an
    /// external membership decision cannot race `UserTransferred` or role edits.
    pub async fn with_roles_lock<T>(&self, operation: impl std::future::Future<Output = T>) -> T {
        let _roles = self.locks.roles().await;
        operation.await
    }

    /// Returns whether this process still holds a live writer lease for this Space.
    #[must_use]
    pub fn is_live_owner(&self) -> bool {
        self.ownership.assert_live().is_ok()
    }

    /// The Computer update distributor `computer_apply_update` and the Auto
    /// scheduler resolve a release through.
    pub fn computer_updates(&self) -> &Arc<crate::computer_updates::ComputerUpdates> {
        &self.computer_updates
    }

    /// Wakes this Space's Worker manager after a Hosting billing or credit
    /// change so running Hosted Computers re-check admission immediately.
    pub fn notify_compute_policy_changed(&self) {
        if let Some(worker) = &self.plane.worker_runtime {
            worker.notify_billing_change();
        }
    }

    /// Snapshots all User roles and the highest roster sequence under one read lock.
    pub fn roster_snapshot(&self) -> Result<RosterSnapshot, &'static str> {
        let state = self
            .state
            .read()
            .map_err(|_| "the Space state is unavailable")?;
        let roles = state
            .users
            .values()
            .map(|user| (user.id, user.role))
            .collect();
        Ok((roles, state.roster_seq.unwrap_or(neha::seq::Seq::ZERO)))
    }

    /// Returns the highest record sequence that changed this Space's User
    /// roster, or [`neha::seq::Seq::ZERO`] when none has been observed yet.
    #[must_use]
    pub fn roster_seq(&self) -> neha::seq::Seq {
        self.state
            .read()
            .ok()
            .and_then(|state| state.roster_seq)
            .unwrap_or(neha::seq::Seq::ZERO)
    }

    /// The authority one command reads and writes through for one connection.
    fn command_context_for_connection(
        &self,
        connection: Id,
    ) -> crate::commands::CommandContext<'_> {
        let mut context = self.plane.context(connection);
        context.run_wake = Some(Arc::clone(
            self.run_wake.get_or_init(|| Arc::new(self.run_deps())),
        ));
        context.channels = Some(&self.channels);
        context
    }

    /// Stops Runs for one delegated Account after the deployment froze it.
    #[doc(hidden)]
    pub async fn freeze_delegated_account(self: &Arc<Self>, subject: &str) -> Result<bool, String> {
        let stopped = self.stop_delegated_account_work(subject).await?;
        if stopped {
            let account = self
                .plane
                .identity
                .delegated_account(DELEGATED_ISSUER, subject)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "the delegated Account is gone".to_owned())?;
            let _ = self
                .end_delegated_sessions(account.id)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(stopped)
    }

    /// Stops one delegated Account's Runs and owned Workers without ending its
    /// other Sessions.
    #[doc(hidden)]
    pub async fn stop_delegated_account_work(&self, subject: &str) -> Result<bool, String> {
        let Some(account) = self
            .plane
            .identity
            .delegated_account(DELEGATED_ISSUER, subject)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(false);
        };
        let queued = self
            .plane
            .stop_account_runs(account.id)
            .await
            .map_err(|error| error.to_string())?;
        for bot in queued {
            self.runs.enqueue_deps(&self.run_deps(), bot);
        }
        if let Some(workers) = &self.worker_runtime {
            let computers = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?
                .computers
                .values()
                .filter(|computer| computer.owner == account.id && computer.kind == "hosted")
                .map(|computer| computer.id)
                .collect::<Vec<_>>();
            for computer in computers {
                // The manager may be starting this Computer right now; a
                // departure must not interleave with that lifecycle call.
                let _lifecycle = workers.lock_lifecycle(computer).await;
                workers
                    .stop(computer)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(true)
    }

    /// Returns the authority the browser uses for this Space.
    fn browser_authority(&self) -> Option<String> {
        self.browser_authority
            .lock()
            .ok()
            .and_then(|authority| authority.clone())
    }

    fn browser_scheme(&self) -> &'static str {
        if self
            .public_url
            .as_deref()
            .is_some_and(|url| url.starts_with("https://"))
        {
            "https"
        } else {
            "http"
        }
    }

    /// Returns the canonical browser origin this Space serves.
    pub(crate) fn browser_origin(&self) -> String {
        self.plane.browser_origin()
    }

    /// Returns the policy of the origin this Space's browser clients use.
    ///
    /// Test helpers and cookie assertions name the deployment's own browser
    /// origin without a request; the resolver still decides its shape.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn canonical_origin(&self) -> ResolvedOrigin {
        let origin = self.browser_origin();
        let host = origin
            .split_once("://")
            .map_or(origin.as_str(), |(_, rest)| rest);
        resolve(self, host).unwrap_or_else(|| origin::local(self))
    }

    /// Returns whether the request's own origin is served over TLS.
    ///
    /// Session cookies a request sets must carry `Secure` exactly when the
    /// browser reached that origin over HTTPS; the Local `.localhost` origin
    /// and an external proxied origin differ in one request set.
    pub(crate) fn request_secure(&self, headers: &HeaderMap) -> bool {
        resolve_headers(self, headers).is_some_and(|origin| origin.secure_cookie)
    }

    fn clear_session_headers(&self, origin: &ResolvedOrigin) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let secure = if origin.secure_cookie { "; Secure" } else { "" };
        let cookie = format!(
            "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}",
            origin.cookie_name
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
            headers.insert(SET_COOKIE, value);
        }
        headers
    }

    fn session_headers(&self, origin: &ResolvedOrigin, token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let secure = if origin.secure_cookie { "; Secure" } else { "" };
        // The handoff returns from the deployment root, which a development
        // HTTP deployment reaches as a different site (`localhost` to
        // `work.localhost`), and which a custom-domain Space can also reach
        // cross-site (different eTLD+1). Strict would withhold the new cookie
        // on that top-level return and loop back to sign-in. Lax still keeps
        // mutations first-party, while standard HTTPS subdomain deployments
        // without custom Space domains keep Strict.
        let same_site = if matches!(
            self.config.policy.address_mode,
            crate::config::AddressMode::Subdomain { .. }
        ) && (!origin.secure_cookie
            || self.config.policy.allow_custom_space_domains)
        {
            "Lax"
        } else {
            "Strict"
        };
        let cookie = format!(
            "{}={token}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={SESSION_MAX_AGE_SECONDS}{secure}",
            origin.cookie_name
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
            headers.insert(SET_COOKIE, value);
        }
        headers
    }
}

#[derive(serde::Serialize)]
struct MeAnswer {
    #[serde(flatten)]
    account: Account,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_operator: Option<bool>,
}

async fn me(
    axum::extract::State(server): axum::extract::State<Arc<SpaceServer>>,
    Authed {
        account, session, ..
    }: Authed,
) -> Json<MeAnswer> {
    let is_operator = server
        .directory
        .caller_is_operator(&server.space_id, session.id)
        .await
        .ok()
        .flatten();
    Json(MeAnswer {
        account,
        is_operator,
    })
}

/// How long a viewer waits for its Computer's screen before the Space calls
/// it failed, including the time a sleeping worker takes to wake.
///
/// It matches the Hosted Worker's own 60-second wake window (`WAKE_TIMEOUT` in
/// `remote.rs`), so a viewer never gives up while the Worker it woke is still
/// coming online.
const SCREEN_ATTACH_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long one write to a viewer may take before the viewer is gone.
const SCREEN_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The matched route template, put on the response by [`matched_route`].
#[derive(Clone)]
struct MatchedRoute(String);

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
    ///
    /// The store's raw error can carry a remote response body, so only its
    /// bounded kind crosses this seam.
    #[error("the File store {storage} cannot be used ({kind})")]
    FileStore {
        /// Where the Space was told to store the bytes.
        storage: Box<Storage>,
        /// The bounded failure kind.
        kind: &'static str,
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
    /// PostgreSQL startup failed.
    #[cfg(feature = "postgres")]
    #[error("PostgreSQL error: {0}")]
    Postgres(String),
    /// The startup expiry scan cannot complete.
    #[error("expiry error: {0}")]
    Expiry(String),
    /// The startup Standing Work scan cannot complete.
    #[error("Standing Work error: {0}")]
    Standing(String),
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
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use axum::http::{HeaderMap, Method, Uri};
    use tokio::sync::Notify;

    #[cfg(feature = "postgres")]
    use super::ServerError;
    use super::{
        ApiError, BoxFuture, DelegatedIdentity, HostedComputePricing, PairingAttempts, Running,
        SpaceServer, StreamError,
    };
    use crate::catalog::CatalogStore;
    use crate::computer_link::ComputerLinks;
    use crate::home::{Home, HomeError};
    use crate::identity::Identity;
    use crate::secrets::Secrets;
    use neha_bot::run::RunQueue;
    use neha_record_sql::store::{Store, StoreError, StoreReader};

    pub use super::{start_with_clock, start_with_external_origin, start_with_presence_clock};

    pub use super::directory::UnavailableSpaceDirectory as TestSpaceDirectory;

    /// Holds one accepted socket open so a stop waits for it, for tests of the
    /// bounded fenced socket wait.
    pub fn hold_accepted_socket_for_test(server: &Arc<SpaceServer>) -> impl Drop + 'static {
        super::AcceptedSocket::enter(Arc::clone(server))
    }

    /// Subscribes to every recorded event this process publishes.
    ///
    /// `nextest` gives each test its own process, so a wait helper can wake on
    /// the event that settles its view instead of polling with sleeps.
    pub fn subscribe_test_events() -> tokio::sync::broadcast::Receiver<neha::record::Event> {
        crate::fanout::test_bus::subscribe()
    }

    /// Subscribes to Computer channel connect and disconnect changes.
    pub fn subscribe_test_links() -> tokio::sync::broadcast::Receiver<neha::id::Id> {
        crate::computer_link::test_bus::subscribe()
    }

    #[derive(Clone)]
    struct TestSession {
        space_id: String,
        token: String,
        identity: DelegatedIdentity,
    }

    static TEST_SESSIONS: std::sync::LazyLock<Mutex<HashMap<neha::id::Id, TestSession>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    /// Registers one live Control Plane Session for a fixture that seeds
    /// push state or a Record directly instead of signing in over HTTP.
    pub fn register_test_session(
        running: &Running,
        host_session_id: neha::id::Id,
        account: neha::id::Id,
        subject: &str,
        display_name: &str,
    ) {
        TestSessionAuthority::add(
            running.server.space_id.clone(),
            format!("test-session-{host_session_id}"),
            DelegatedIdentity {
                host_account_id: account,
                subject: subject.to_owned(),
                display_name: display_name.to_owned(),
                host_session_id,
                kind: "test".to_owned(),
                name: String::new(),
                created_at: 0,
                last_seen: 0,
                credential_source: crate::identity::DelegatedCredentialSource::HostSession,
            },
        );
    }

    /// An in-memory Control Plane Session authority for integration fixtures.
    #[derive(Default)]
    pub struct TestSessionAuthority;

    impl TestSessionAuthority {
        pub(crate) fn add(
            space_id: String,
            token: String,
            identity: DelegatedIdentity,
        ) -> neha::id::Id {
            let id = identity.host_session_id;
            TEST_SESSIONS
                .lock()
                .expect("test Session authority")
                .insert(
                    id,
                    TestSession {
                        space_id,
                        token,
                        identity,
                    },
                );
            id
        }
    }

    impl super::SessionAuthority for TestSessionAuthority {
        fn session_cookie_name(&self, _space_id: &str) -> String {
            "neha_test_session".to_owned()
        }

        fn resolve_token<'a>(
            &'a self,
            space_id: &'a str,
            token: &'a str,
        ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
            // The map holds only live Sessions; every revocation removes its
            // entry, so a hit is this test authority's liveness proof.
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .values()
                    .find(|session| session.space_id == space_id && session.token == token)
                    .map(|session| session.identity.clone()))
            })
        }

        fn exchange_handoff<'a>(
            &'a self,
            _space_id: &'a str,
            _code: &'a str,
        ) -> BoxFuture<'a, Result<Option<super::DelegatedSignIn>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn live_sessions<'a>(
            &'a self,
            space_id: &'a str,
            subject: &'a str,
        ) -> BoxFuture<'a, Result<Vec<neha::id::Id>, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .iter()
                    .filter(|(_, session)| {
                        session.space_id == space_id && session.identity.subject == subject
                    })
                    .map(|(id, _)| *id)
                    .collect())
            })
        }

        fn all_live_sessions<'a>(
            &'a self,
            space_id: &'a str,
        ) -> BoxFuture<'a, Result<Vec<neha::id::Id>, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .iter()
                    .filter(|(_, session)| session.space_id == space_id)
                    .map(|(id, _)| *id)
                    .collect())
            })
        }

        fn space_session_active<'a>(
            &'a self,
            space_id: &'a str,
            subject: &'a str,
            host_session_id: neha::id::Id,
            _source: crate::identity::DelegatedCredentialSource,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .get(&host_session_id)
                    .is_some_and(|session| {
                        session.space_id == space_id && session.identity.subject == subject
                    }))
            })
        }

        fn member_active<'a>(
            &'a self,
            _space_id: &'a str,
            _subject: &'a str,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async { Ok(true) })
        }

        fn requires_delegated_subject(&self) -> bool {
            false
        }

        fn touch_session<'a>(
            &'a self,
            _session: neha::id::Id,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn root_origin<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn space_name<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn revoke_session<'a>(
            &'a self,
            session: neha::id::Id,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .remove(&session);
                Ok(())
            })
        }

        fn revoke_space_session<'a>(
            &'a self,
            _space_id: &'a str,
            host_session_id: neha::id::Id,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move { self.revoke_session(host_session_id).await })
        }

        fn revoke_all<'a>(
            &'a self,
            subject: &'a str,
            caller: neha::id::Id,
        ) -> BoxFuture<'a, Result<Option<Vec<neha::id::Id>>, String>> {
            Box::pin(async move {
                let mut sessions = TEST_SESSIONS.lock().expect("test Session authority");
                let Some(caller_session) = sessions.get(&caller) else {
                    return Ok(None);
                };
                let space_id = caller_session.space_id.clone();
                let revoked: Vec<neha::id::Id> = sessions
                    .iter()
                    .filter(|(_, session)| {
                        session.space_id == space_id && session.identity.subject == subject
                    })
                    .map(|(id, _)| *id)
                    .collect();
                sessions.retain(|_, session| {
                    session.space_id != space_id || session.identity.subject != subject
                });
                Ok(Some(revoked))
            })
        }
    }

    /// Creates a Control Plane-backed test Account and signs in one client.
    pub async fn sign_in(running: &Running, display_name: &str) -> serde_json::Value {
        let server = &running.server;
        let subject = format!("test:{}", display_name.to_ascii_lowercase());
        let owner_account = server.identity.owner_account().await.unwrap();
        let account = if let Some(account) = server
            .identity
            .delegated_account(super::DELEGATED_ISSUER, &subject)
            .await
            .unwrap()
        {
            account
        } else if let Some(owner) = owner_account
            .as_ref()
            .filter(|owner| owner.display_name == display_name)
        {
            owner.clone()
        } else if owner_account.is_some() {
            server
                .provision_delegated_member(&subject, display_name)
                .await
                .unwrap()
        } else {
            server
                .provision_delegated_owner(&subject, display_name)
                .await
                .unwrap()
        };
        let subject = server
            .identity
            .delegated_subject(account.id)
            .await
            .unwrap()
            .unwrap_or(subject);
        issue_test_session(running, account, subject).await
    }

    async fn issue_test_session(
        running: &Running,
        account: crate::identity::Account,
        subject: String,
    ) -> serde_json::Value {
        let server = &running.server;
        let _ = crate::commands::ensure_primary_bot(&server.command_context(), &account).await;
        let token = format!("test-session-{}", neha::id::Id::new());
        TestSessionAuthority::add(
            server.space_id.clone(),
            token.clone(),
            DelegatedIdentity {
                host_account_id: account.id,
                subject,
                display_name: account.display_name.clone(),
                host_session_id: neha::id::Id::new(),
                kind: "test".to_owned(),
                name: String::new(),
                created_at: 0,
                last_seen: 0,
                credential_source: crate::identity::DelegatedCredentialSource::HostSession,
            },
        );
        serde_json::json!({"token": token, "account": account})
    }

    /// Resolves one test token through the same authority path as a real client.
    pub async fn authenticated(running: &Running, token: &str) -> super::Authenticated {
        running
            .server
            .authenticate_token(token)
            .await
            .expect("test Session resolution")
            .expect("a live test Session")
    }

    /// Formats the Space cookie for one test Session.
    pub fn session_cookie(running: &Running, token: &str) -> String {
        session_set_cookie(running, token)
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    /// Returns the full `Set-Cookie` value for one test Session.
    pub fn session_set_cookie(running: &Running, token: &str) -> String {
        running
            .server
            .session_headers(&running.server.canonical_origin(), token)
            .get(axum::http::header::SET_COOKIE)
            .expect("the Session cookie")
            .to_str()
            .unwrap()
            .to_owned()
    }

    /// Ends one test Session, optionally publishing the revocation sockets watch.
    pub async fn revoke_session(running: &Running, session: neha::id::Id, notify: bool) {
        running
            .server
            .authority
            .revoke_session(session)
            .await
            .expect("test Session revocation");
        if notify {
            running.server.session_liveness.evict_session(session);
            let _ = running.server.revocations.send(session);
        }
    }

    /// Pauses the next live loop for one Account after its initial catch-up.
    pub fn pause_live_for_test(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::socket::pause_live_for_test(account)
    }

    /// Pauses the next recovery send for one Account before its liveness check.
    pub fn pause_recovery_for_test(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::socket::pause_recovery_for_test(account)
    }

    /// Runs the Member-leave cleanup for an already resolved Account.
    pub async fn remove_account(
        running: &Running,
        account: &crate::identity::Account,
        generation: i64,
    ) -> Result<(), ApiError> {
        crate::commands::member_leave::remove_account(&running.server, account, generation).await
    }

    /// Computes one Account's departure impact from live State and SQL pages.
    pub async fn departure_impact(
        running: &Running,
        account: neha::id::Id,
    ) -> crate::space_backend::DepartureImpact {
        running
            .server
            .plane
            .departure_impact(account)
            .await
            .unwrap()
    }

    /// Pauses Member-leave after Bot deletion and before Computer cleanup.
    pub fn pause_member_leave_computers(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::member_leave::pause_member_leave_computers_for_test(account)
    }

    /// Pauses Member-leave after it stops the departing Account's Runs.
    pub fn pause_member_leave(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::member_leave::pause_member_leave_for_test(account)
    }

    /// Pauses a departure or a freeze after it read the Task claims it may
    /// release and before it takes the Bots' locks; returns (reached, release).
    pub fn pause_claim_release(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::member_leave::pause_claim_release_for_test(account)
    }

    /// The longest machine name or workspace a pairing request may carry.
    pub const MAX_PAIRING_FIELD_BYTES: usize = super::MAX_PAIRING_FIELD_BYTES;

    /// Stops accepting new work while the listener still answers `/readyz`.
    pub fn close(running: &Running) {
        running.server.close();
    }

    /// Pauses the next File write; returns `(reached, release)`.
    pub fn pause_next_file_put_for_test(
        running: &Running,
    ) -> (std::sync::Arc<Notify>, std::sync::Arc<Notify>) {
        running.server.blobs.pause_next_put_for_test()
    }

    /// Pauses one action-image read after its SQL snapshot and before Hot.
    pub fn pause_action_image_after_snapshot_for_test(
        run: neha::id::Id,
        action: neha::id::Id,
    ) -> (Arc<Notify>, Arc<Notify>) {
        super::files::pause_action_image_after_snapshot_for_test(run, action)
    }

    /// Returns the client address selected by a publicly constructed server.
    pub fn client_ip_for_test(
        server: &SpaceServer,
        peer: IpAddr,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> IpAddr {
        server.proxy.client_ip(peer, method, uri, headers)
    }

    /// Returns the catalog cache path selected by the real startup path.
    pub async fn catalog_cache_path_for_test(server: &SpaceServer) -> String {
        server
            .catalog
            .status()
            .await
            .expect("catalog status")
            .cache_path
    }

    /// Returns whether the real startup path selected the Worker runtime.
    pub fn worker_runtime_for_test(server: &SpaceServer) -> bool {
        server.worker_runtime.is_some()
    }

    /// Opens an independent PostgreSQL runtime for multi-owner tests.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres(
        home: Home,
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: neha::id::Id,
    ) -> Result<SpaceServer, ServerError> {
        super::SpaceServer::open_postgres_for_test(home, pool, control_pool, space_id).await
    }

    /// Fails the next PostgreSQL activation after its lease is acquired.
    #[cfg(feature = "postgres")]
    pub fn fail_next_open_for_test(space_id: neha::id::Id) {
        super::SpaceServer::fail_next_open_for_test(space_id);
    }

    /// Fails the next projected append after COMMIT and State application.
    #[cfg(feature = "test-support")]
    pub fn fail_next_append_after_apply_for_test(running: &crate::Running) {
        running.server.store.fail_after_apply_for_test();
    }

    /// Returns whether one Run still has a live pump task.
    #[cfg(feature = "test-support")]
    pub fn run_is_active_for_test(running: &crate::Running, run: neha::id::Id) -> bool {
        running.server.runs.has_active_run(run)
    }

    /// Joins pumps after a fatal stop without sending another stop.
    #[cfg(feature = "test-support")]
    pub async fn join_run_pumps_for_test(running: &crate::Running) {
        running.server.runs.join_pumps_for_test().await;
    }

    /// Opens a PostgreSQL test runtime with an injected expiry clock.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_with_clock(
        home: Home,
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: neha::id::Id,
        clock: Arc<dyn neha_record::clock::Clock>,
    ) -> Result<SpaceServer, ServerError> {
        super::SpaceServer::open_postgres_for_test_with_clock(
            home,
            pool,
            control_pool,
            space_id,
            clock,
        )
        .await
    }

    /// Simulates SIGKILL by stopping heartbeats without releasing the lease.
    #[cfg(feature = "postgres")]
    pub async fn simulate_crash_for_test(server: &SpaceServer) {
        server.store.simulate_crash_for_test().await;
    }

    /// Starts the real Standing Work scheduler for a cold runtime.
    #[cfg(feature = "postgres")]
    pub async fn spawn_standing_for_test(
        server: Arc<SpaceServer>,
    ) -> Result<tokio::task::JoinHandle<()>, String> {
        crate::commands::standing_loop::spawn(server).await
    }

    /// Returns the runtime's Record.
    pub fn store(server: &SpaceServer) -> &Store {
        neha_record_sql::store::raw_store(server.store.as_ref())
    }

    /// Appends through the production projection, State, wakeup, and publish path.
    #[cfg(feature = "test-support")]
    pub async fn append_for_test(
        server: &SpaceServer,
        request: neha_record_sql::store::AppendRequest,
    ) -> Result<neha_record_sql::store::AppendResult, neha_record_sql::store::StoreError> {
        server.plane.store.append(request).await
    }

    /// Returns the runtime's Identity tables.
    pub fn identity(server: &SpaceServer) -> &Identity {
        &server.identity
    }

    /// Returns the runtime's projection.
    pub fn state(server: &SpaceServer) -> neha_record::state::StateRef<'_> {
        &server.state
    }

    /// Reads one Run's durable status from the projection table.
    pub async fn run_status_for_test(
        server: &SpaceServer,
        run: neha::id::Id,
    ) -> Option<neha_record::state::RunStatus> {
        server
            .store
            .reader()
            .run_by_id(run)
            .await
            .expect("test run lookup")
            .map(|view| view.status)
    }

    /// Builds a command context for tests executing commands against a [`SpaceServer`].
    pub fn command_context(server: &SpaceServer) -> crate::commands::CommandContext<'_> {
        server.command_context()
    }

    /// Executes one typed command for an integration-test Account.
    pub async fn execute_command(
        server: &SpaceServer,
        account: &crate::identity::Account,
        command: neha::surface::CommandCall,
    ) -> Result<serde_json::Value, ApiError> {
        let session = crate::identity::Session {
            id: neha::id::Id::new(),
            kind: "test".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
        };
        crate::commands::execute(
            &server.command_context(),
            account,
            &session,
            neha::id::Id::new(),
            command,
        )
        .await
        .map(|outcome| outcome.result)
    }

    /// Returns the runtime's live Computer channels.
    pub fn links(server: &SpaceServer) -> &ComputerLinks {
        &server.links
    }

    /// Returns the runtime's Worker client.
    pub fn worker_runtime(server: &SpaceServer) -> Option<Arc<crate::workers::WorkerRuntime>> {
        server.worker_runtime.clone()
    }

    /// Returns the runtime's Hosted Compute meter.
    pub fn compute_meter(server: &SpaceServer) -> Option<Arc<crate::compute_meter::ComputeMeter>> {
        server.compute_meter().cloned()
    }

    /// Returns the Control Plane Hosted Compute pricing seam this deployment
    /// injected, when it has one.
    pub fn hosted_compute(server: &SpaceServer) -> Option<Arc<dyn HostedComputePricing>> {
        server.plane.hosted_compute.clone()
    }

    /// Sets the connected-browser gauge for a passivation boundary test.
    pub fn set_ws_clients_for_test(server: &SpaceServer, count: u64) {
        server
            .ws_clients
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    /// Sets the running-Worker gauge for a passivation boundary test.
    pub fn set_workers_running_for_test(server: &SpaceServer, count: u64) {
        server
            .workers_running
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    /// Inserts an active Run into the projection for a passivation boundary test.
    pub fn set_active_run_for_test(server: &SpaceServer) {
        let id = neha::id::Id::new();
        let run = neha_record::state::RunView {
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            id,
            chat: neha::id::Id::new(),
            thread_id: None,
            bot: neha::id::Id::new(),
            acting: neha::id::Id::new(),
            command: neha::id::Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: neha::record::RunOrigin::StandingWork,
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
            message: neha::id::Id::new(),
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            seq: neha::seq::Seq::from_i64(1).unwrap(),
            started: None,
            started_at: None,
            finished_at: None,
            status: neha_record::state::RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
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
        };
        server
            .state
            .write()
            .expect("passivation test state")
            .runs
            .insert(id, run);
    }

    /// Evaluates the four passivity conditions with an injected idle window.
    pub fn passivation_due_for_test(
        server: &SpaceServer,
        idle_window: std::time::Duration,
    ) -> bool {
        server.passivation_due(idle_window)
    }

    /// Returns the acquired fencing token.
    #[cfg(feature = "postgres")]
    pub fn fencing_token_for_test(server: &SpaceServer) -> u64 {
        server.ownership.fencing_token()
    }

    /// Returns the Pod identifier for database-clock failure injection.
    #[cfg(feature = "postgres")]
    pub fn pod_id_for_test(server: &SpaceServer) -> Option<uuid::Uuid> {
        server.cluster_node().map(|node| node.pod_id())
    }

    /// Stops the Pod heartbeat without waiting for real time.
    #[cfg(feature = "postgres")]
    pub async fn stop_heartbeat_for_test(server: &SpaceServer) {
        if let Some(node) = server.cluster_node() {
            node.stop_heartbeat_for_test().await;
        }
    }

    /// Advances the monotonic watchdog past its eight-second deadline.
    #[cfg(feature = "postgres")]
    pub fn expire_watchdog_for_test(server: &SpaceServer) {
        if let Some(node) = server.cluster_node() {
            node.expire_watchdog_for_test();
        }
    }

    /// Persists the draining marker through the control pool.
    #[cfg(feature = "postgres")]
    pub async fn drain_for_test(server: &SpaceServer) -> Result<(), StoreError> {
        server
            .cluster_node()
            .expect("a PostgreSQL runtime has a Pod")
            .drain()
            .await
            .map_err(StoreError::from)
    }

    /// Renews the Pod row without touching any Space lease.
    #[cfg(feature = "postgres")]
    pub async fn renew_heartbeat_for_test(server: &SpaceServer) -> Result<(), StoreError> {
        server
            .cluster_node()
            .expect("a PostgreSQL runtime has a Pod")
            .renew()
            .await
            .map_err(StoreError::from)
    }

    /// Writes one durable wakeup deadline under the lease.
    #[cfg(feature = "postgres")]
    pub async fn set_next_wakeup_for_test(
        server: &SpaceServer,
        at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        server.store.set_next_wakeup_for_test(at).await
    }

    /// Starts due work as the internal wake HTTP handler does.
    pub fn wake_runtime_for_test(server: &SpaceServer) {
        server.wake();
    }

    /// Runs the same local unload used by the fencing monitor.
    #[cfg(feature = "postgres")]
    pub async fn fence_local_for_test(server: &SpaceServer) -> bool {
        server.fence_local().await
    }

    /// Returns whether the runtime stopped accepting work.
    pub fn is_closed_for_test(server: &SpaceServer) -> bool {
        server.is_closed()
    }

    /// Returns how many SSH upgrade jobs are still running.
    pub fn ssh_upgrades_running_for_test(server: &SpaceServer) -> usize {
        server.ssh_upgrades.running_count()
    }

    /// Writes the passivation snapshot, verifies the wakeup index, and releases the lease.
    #[cfg(feature = "postgres")]
    pub async fn prepare_passivation_for_test(server: &SpaceServer) -> Result<(), StoreError> {
        server.store.prepare_passivation().await
    }

    /// Releases the lease under its fencing token.
    #[cfg(feature = "postgres")]
    pub async fn release_for_test(server: &SpaceServer) -> Result<(), StoreError> {
        server.store.release().await
    }

    /// Writes one sealed auxiliary secret under the lease.
    #[cfg(feature = "postgres")]
    pub async fn put_secret_for_test(
        server: &SpaceServer,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<(), StoreError> {
        server.store.put_secret(name, ciphertext).await
    }

    /// Replaces Web Push subscriptions under the lease.
    #[cfg(feature = "postgres")]
    pub async fn save_push_for_test(
        server: &SpaceServer,
        subscriptions: Vec<neha_record_sql::store::StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        server.store.save_push_subscriptions(subscriptions).await
    }

    /// Why sending a reader's recorded pages stopped, as the socket reports it.
    #[derive(Debug)]
    #[cfg(any(test, feature = "test-support"))]
    pub enum CatchUpError {
        /// The record could not be read.
        Store,
        /// The requested cursor fell behind the pruned `floor_seq`.
        CursorExpired,
        /// The page did not fit one frame.
        Oversized(neha::seq::Seq),
        /// The socket closed.
        Closed,
    }

    /// The private state of a running Space, for tests that inspect it.
    pub struct Fields<'a> {
        /// The Space's home directory, reconstructed for tests that inspect it.
        pub home: Home,
        /// The record.
        pub store: &'a Store,
        /// The in-process projection.
        pub state: neha_record::state::StateRef<'a>,
        /// The Provider keys.
        pub secrets: &'a Secrets,
        /// Accounts, device tokens, and pairings.
        pub identity: &'a Identity,
        /// The live Computer channels.
        pub links: &'a ComputerLinks,
        /// The Space's pairing attempts.
        pub pairings: &'a tokio::sync::Mutex<PairingAttempts>,
        /// The command-plane locks, for a test that paces a writer.
        pub(crate) locks: &'a crate::commands::Locks,
        /// Whether Hosted Computers run in worker containers.
        pub workers: bool,
        /// The run queue.
        pub(crate) runs: &'a RunQueue,
        /// The live event stream.
        pub events: &'a tokio::sync::broadcast::Sender<neha::record::Event>,
        /// The models.dev catalog and its cache.
        pub catalog: &'a Arc<CatalogStore>,
        /// The File store.
        pub blobs: &'a neha_blob::blobs::Blobs,
        /// The screens clients are watching.
        pub screens: &'a crate::screens::Screens,
        pub presence: &'a crate::presence::Presence,
    }

    impl<'a> Fields<'a> {
        /// Reads one named auxiliary secret for a lifecycle assertion.
        pub async fn named_secret_for_test(
            &self,
            name: &str,
        ) -> Result<Option<String>, crate::secrets::SecretsError> {
            self.secrets.get_named_secret(name).await
        }

        /// Holds the approvals lock so a test can keep a writer waiting.
        pub async fn lock_approvals_for_test(&self) -> tokio::sync::MutexGuard<'a, ()> {
            self.locks.hold_approvals_for_test().await
        }

        /// Returns whether the Computer-assignment lock is currently held.
        pub fn computer_assignments_held_for_test(&self) -> bool {
            self.locks.computer_assignments_held_for_test()
        }

        /// Acquires one Bot's run gate for concurrency and lock-order tests.
        pub async fn gate_bot(&self, bot: neha::id::Id) -> crate::commands::OwnedLockGuard<()> {
            self.runs.gate(bot).await
        }

        /// Acquires one Bot's admit lock for concurrency and lock-order tests.
        pub async fn admit_bot(&self, bot: neha::id::Id) -> crate::commands::OwnedLockGuard<()> {
            self.runs.admit(bot).await
        }

        /// Returns whether a Bot's admit lock is currently held.
        #[cfg(feature = "test-support")]
        pub fn admit_held_for_test(&self, bot: neha::id::Id) -> bool {
            self.runs.admit_held_for_test(bot)
        }

        /// Shuts down every Run pump in this Space.
        pub async fn shutdown_runs(&self) {
            self.runs.shutdown().await;
        }
    }

    /// The HTTP pools owned or shared by one opened [`SpaceServer`].
    pub struct ServerHttpPools {
        pub model: Arc<reqwest::Client>,
        pub catalog: Option<Arc<reqwest::Client>>,
        pub oauth: Arc<reqwest::Client>,
        pub push: Arc<reqwest::Client>,
        pub worker: Option<Arc<reqwest::Client>>,
    }

    /// Returns the HTTP pools attached to one [`SpaceServer`].
    pub fn http_pools_for_test(server: &SpaceServer) -> ServerHttpPools {
        ServerHttpPools {
            model: Arc::clone(server.model.http_for_test()),
            catalog: server.catalog.http_for_test().cloned(),
            oauth: Arc::clone(server.oauth.http_for_test()),
            push: Arc::clone(server.push.http_for_test()),
            worker: server
                .worker_runtime
                .as_ref()
                .map(|runtime| Arc::clone(runtime.http_for_test())),
        }
    }

    /// Returns whether two Spaces share the same [`neha_model_client::ModelClient`].
    pub fn model_ptr_eq_for_test(first: &SpaceServer, second: &SpaceServer) -> bool {
        Arc::ptr_eq(&first.model, &second.model)
    }

    /// Returns whether two Spaces share the same [`CatalogStore`].
    pub fn catalog_ptr_eq_for_test(first: &SpaceServer, second: &SpaceServer) -> bool {
        Arc::ptr_eq(&first.catalog, &second.catalog)
    }

    /// Returns one Space's catalog store for test inspection.
    pub fn catalog_for_test(server: &SpaceServer) -> &Arc<CatalogStore> {
        &server.catalog
    }

    /// Returns one Space's OAuth client for test inspection.
    pub fn oauth_for_test(server: &SpaceServer) -> &crate::oauth::OAuthClient {
        &server.oauth
    }

    /// Returns one Space's secrets store for test inspection.
    pub fn secrets_for_test(server: &SpaceServer) -> &Secrets {
        &server.secrets
    }

    /// Returns one Space's screen-sharing table for test inspection.
    pub fn screens_for_test(server: &SpaceServer) -> &crate::screens::Screens {
        &server.screens
    }

    /// Subscribes to one Space's session-revocation channel for tests.
    pub fn subscribe_revocations_for_test(
        server: &SpaceServer,
    ) -> tokio::sync::broadcast::Receiver<neha::id::Id> {
        server.revocations.subscribe()
    }

    /// Returns the number of registered fanout connections for lifecycle tests.
    pub fn fanout_connection_count_for_test(server: &SpaceServer) -> usize {
        server.fanout.connection_count()
    }

    /// Returns the Web Push VAPID public key for one Space.
    pub async fn push_key_for_test(server: &SpaceServer) -> Option<String> {
        server.push.status().await.map(|status| status.key)
    }

    /// Registers one Web Push subscription directly on a [`SpaceServer`].
    #[allow(clippy::too_many_arguments)]
    pub async fn subscribe_push_for_server(
        server: &SpaceServer,
        account: neha::id::Id,
        session: neha::id::Id,
        endpoint: String,
        p256dh: String,
        auth: String,
        live: Option<&std::collections::HashSet<neha::id::Id>>,
    ) -> Result<(), String> {
        server
            .push
            .subscribe(account, session, endpoint, p256dh, auth, live)
            .await
            .map(|_| ())
            .map_err(|error| format!("{error:?}"))
    }

    /// Returns whether one Account has any stored Web Push subscription.
    #[cfg(feature = "test-support")]
    pub async fn has_push_subscription_for_test(
        server: &SpaceServer,
        account: neha::id::Id,
    ) -> bool {
        server.push.has_account_subscription_for_test(account).await
    }

    /// Forces Web Push account cleanup to fail until cleared.
    #[cfg(feature = "test-support")]
    pub fn fail_push_account_cleanup_for_test(server: &SpaceServer) {
        server.push.fail_account_cleanup_for_test();
    }

    /// Clears the forced Web Push account cleanup failure.
    #[cfg(feature = "test-support")]
    pub fn clear_push_account_cleanup_failure_for_test(server: &SpaceServer) {
        server.push.clear_account_cleanup_failure_for_test();
    }

    /// Creates one Standing Work item through the Space's production automation seam.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_standing_work_for_test(
        server: &SpaceServer,
        command: neha::id::Id,
        fingerprint: String,
        bot: neha::id::Id,
        conversation: neha::id::Id,
        creator: neha::id::Id,
        name: String,
        trigger: neha::record::StandingTrigger,
        prompt: String,
        time_zone: String,
    ) -> Result<neha::id::Id, ApiError> {
        Ok(server
            .standing_ops()
            .create(
                command,
                fingerprint,
                bot,
                conversation,
                creator,
                name,
                trigger,
                prompt,
                time_zone,
            )
            .await?
            .work)
    }

    /// Fires one Standing Work item and returns the recorded outcome (or `None`
    /// when a quiet Watcher check was queued).
    pub async fn fire_standing_work_for_test(
        server: &SpaceServer,
        work: neha::id::Id,
        now: neha::time::Timestamp,
        manual: bool,
    ) -> Result<Option<neha::record::StandingOutcome>, ApiError> {
        match server
            .standing_ops()
            .fire(work, now, manual, neha::id::Id::new(), None, None)
            .await?
        {
            neha_bot::automation::FireResult::Fired(outcome) => Ok(Some(outcome)),
            neha_bot::automation::FireResult::Check(_) => Ok(None),
        }
    }

    /// Returns whether this Pod began draining the Space.
    pub fn pod_draining_for_test(server: &SpaceServer) -> bool {
        server.pod_draining()
    }

    /// Makes the next checkpoint fail before it writes, for drain tests.
    pub fn fail_next_checkpoint_for_test(server: &SpaceServer) {
        server.store.fail_next_checkpoint_for_test();
    }

    /// Injects a post-COMMIT projection failure after State was applied.
    pub fn fail_after_apply_for_test(server: &SpaceServer) {
        server.store.fail_after_apply_for_test();
    }

    /// Returns the shared Pod membership handle for a PostgreSQL [`SpaceServer`].
    #[cfg(feature = "postgres")]
    pub fn cluster_node_for_test(
        server: &SpaceServer,
    ) -> Option<Arc<neha_record_sql::postgres::cluster::ClusterNode>> {
        server.cluster_node()
    }

    /// Marks one Run active on a Bot's main lane and wakes the Bot's pump.
    pub fn set_active_run_and_enqueue_for_test(
        server: &SpaceServer,
        bot: neha::id::Id,
        run: neha::id::Id,
    ) {
        let chat = server
            .state
            .read()
            .ok()
            .and_then(|state| {
                state
                    .runs
                    .get(&run)
                    .map(|view| view.chat)
                    .or_else(|| state.bots.get(&bot).map(|view| view.chat))
            })
            .unwrap_or(bot);
        server.runs.set_active_run(bot, chat, run, None);
        server.runs.enqueue_deps(&server.run_deps(), bot);
    }

    /// Returns an active Main-lane Run currently recorded on a Bot.
    pub fn active_run_for_test(server: &SpaceServer, bot: neha::id::Id) -> Option<neha::id::Id> {
        server.runs.any_active_main_run_for_test(bot)
    }

    /// Wakes one Bot's Run pump.
    pub fn enqueue_bot_for_test(server: &SpaceServer, bot: neha::id::Id) {
        server.runs.enqueue_deps(&server.run_deps(), bot);
    }

    /// Runs the resume entry point for one Run in tests.
    pub async fn resume_run_for_test(
        server: &SpaceServer,
        run: &neha_record::state::RunView,
        recovered_at_takeover: bool,
    ) -> Result<(), ApiError> {
        let deps = server.run_deps();
        crate::commands::resume_run(&server.plane, &deps, run, recovered_at_takeover)
            .await
            .map(|_| ())
    }

    /// Offers a User's Primary Bot when the Space has a default Model.
    pub async fn ensure_primary_bot_for_test(
        server: &SpaceServer,
        account: &crate::identity::Account,
    ) -> Result<Option<crate::commands::Outcome>, ApiError> {
        crate::commands::ensure_primary_bot(&server.command_context(), account).await
    }

    /// Returns the process-local bound URL recorded on a [`SpaceServer`].
    pub fn runtime_url_for_test(server: &SpaceServer) -> Option<String> {
        server
            .runtime
            .lock()
            .expect("runtime state lock")
            .url
            .clone()
    }

    /// Issues one process-local Bot token directly on a [`SpaceServer`].
    pub fn issue_bot_token_for_server(
        server: &SpaceServer,
        binding: neha_record::state::BotToken,
    ) -> String {
        server
            .bot_runtime
            .lock()
            .expect("runtime state lock")
            .issue_bot_token(binding)
    }

    /// Returns whether any process-local Bot token is bound to one Run.
    pub fn has_bot_token_for_run(server: &SpaceServer, run: neha::id::Id) -> bool {
        server
            .bot_runtime
            .lock()
            .expect("runtime state lock")
            .bot_tokens
            .values()
            .any(|token| token.run == run)
    }

    /// Reads one projected Message by identifier.
    pub async fn message_by_id_for_test(
        server: &SpaceServer,
        id: neha::id::Id,
    ) -> Result<Option<neha_record::state::MessageView>, StoreError> {
        server.store.reader().message_by_id(id).await
    }

    /// Pauses Member-leave during Page transfer.
    #[cfg(feature = "test-support")]
    pub fn pause_page_transfer(account: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::member_leave::pause_page_transfer_for_test(account)
    }

    /// Returns the Supervisor Workspace path for one Computer.
    pub fn workspace_path_for_test(space_id: Option<&str>, computer: neha::id::Id) -> String {
        crate::workers::workspace_path(space_id, computer)
    }

    /// Adds one active queued Run to Hot state without waking a pump.
    pub fn queue_run_for_test(
        server: &SpaceServer,
        bot: neha::id::Id,
        chat: neha::id::Id,
        acting: neha::id::Id,
    ) -> neha::id::Id {
        queue_run_for_test_with_subagent(server, bot, chat, acting, None)
    }

    /// Adds one active Subagent Run to Hot state without waking a pump.
    pub fn queue_run_for_test_with_subagent(
        server: &SpaceServer,
        bot: neha::id::Id,
        chat: neha::id::Id,
        acting: neha::id::Id,
        subagent: Option<neha::id::Id>,
    ) -> neha::id::Id {
        let run = neha::id::Id::new();
        let event = neha::record::Event {
            seq: neha::seq::Seq::from_i64(1).unwrap(),
            kind: neha::record::EventKind::RunQueued,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::from_microseconds(0).unwrap(),
            author: neha::record::Author::Bot(bot),
            acting: Some(acting),
            command: Some(neha::id::Id::new()),
            data: serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": neha::id::Id::new(),
                "message": neha::id::Id::new(),
                "subagent": subagent,
                "settles_command": false,
            }),
        };
        neha_record::state::apply_event::<neha_record::state::State, neha_record::state::ColdStore>(
            &mut server.state.write().expect("state lock"),
            &mut neha_record::state::ColdStore::complete(),
            &event,
        )
        .expect("the test Run is valid");
        run
    }

    /// Records one active Run through the production append path.
    pub async fn record_active_run_for_test(
        server: &SpaceServer,
        bot: neha::id::Id,
        chat: neha::id::Id,
        acting: neha::id::Id,
    ) -> neha::id::Id {
        let run = neha::id::Id::new();
        for kind in [
            neha::record::EventKind::RunQueued,
            neha::record::EventKind::RunStarted,
        ] {
            let mut data = serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": neha::id::Id::new(),
                "message": neha::id::Id::new(),
            });
            if kind == neha::record::EventKind::RunQueued {
                data["settles_command"] = serde_json::json!(false);
            }
            let draft = neha::record::EventDraft::new(kind, neha::record::Author::Bot(bot), data)
                .acting(acting);
            server
                .store
                .append(neha_record_sql::store::AppendRequest::new(
                    neha::id::Id::new(),
                    format!("test-run:{run}:{kind:?}"),
                    vec![draft],
                ))
                .await
                .expect("the active test Run is recorded");
        }
        run
    }

    impl Running {
        /// Stops one Account's Runs through the command plane's shared entry,
        /// as a cluster freeze or session revocation does.
        pub async fn stop_account_runs_for_test(
            &self,
            account: neha::id::Id,
        ) -> Result<(), crate::server::ApiError> {
            let queued = self.server.plane.stop_account_runs(account).await?;
            for bot in queued {
                self.server.runs.enqueue_deps(&self.server.run_deps(), bot);
            }
            Ok(())
        }

        /// Returns one Run's durable status.
        pub async fn run_status_for_test(
            &self,
            run: neha::id::Id,
        ) -> Option<neha_record::state::RunStatus> {
            run_status_for_test(&self.server, run).await
        }

        /// Issues a process-local Bot token for an integration test.
        pub fn issue_bot_token_for_test(&self, binding: neha_record::state::BotToken) -> String {
            self.server
                .bot_runtime
                .lock()
                .expect("runtime state lock")
                .issue_bot_token(binding)
        }

        /// Returns the process-local Bot tokens an integration test inspects.
        pub fn bot_tokens_for_test(
            &self,
        ) -> std::collections::HashMap<String, neha_record::state::BotToken> {
            self.server
                .bot_runtime
                .lock()
                .expect("runtime state lock")
                .bot_tokens
                .clone()
        }

        /// Returns whether a Worker Workspace reset is in progress.
        pub fn is_resetting_for_test(&self, computer: neha::id::Id) -> bool {
            self.server
                .runtime
                .lock()
                .expect("runtime state lock")
                .is_resetting(computer)
        }

        /// Adds one active queued Run to Hot state without waking a pump.
        pub fn queue_run_for_test(
            &self,
            bot: neha::id::Id,
            chat: neha::id::Id,
            acting: neha::id::Id,
        ) -> neha::id::Id {
            self.queue_run_for_test_with_subagent(bot, chat, acting, None)
        }

        /// Adds one active Subagent Run to Hot state without waking a pump.
        pub fn queue_run_for_test_with_subagent(
            &self,
            bot: neha::id::Id,
            chat: neha::id::Id,
            acting: neha::id::Id,
            subagent: Option<neha::id::Id>,
        ) -> neha::id::Id {
            queue_run_for_test_with_subagent(&self.server, bot, chat, acting, subagent)
        }

        /// Records one active Run through the production append path.
        pub async fn record_active_run_for_test(
            &self,
            bot: neha::id::Id,
            chat: neha::id::Id,
            acting: neha::id::Id,
        ) -> neha::id::Id {
            record_active_run_for_test(&self.server, bot, chat, acting).await
        }

        /// Ends one test Run in Hot state without waking a pump.
        pub fn finish_run_for_test(&self, run: neha::id::Id) {
            let event = neha::record::Event {
                seq: neha::seq::Seq::from_i64(2).unwrap(),
                kind: neha::record::EventKind::RunFinished,
                version: neha::record::KIND_VERSION,
                at: neha::time::Timestamp::from_microseconds(0).unwrap(),
                author: neha::record::Author::Bot(neha::id::Id::new()),
                acting: None,
                command: Some(neha::id::Id::new()),
                data: serde_json::json!({"run": run, "status": "cancelled"}),
            };
            neha_record::state::apply_event::<
                neha_record::state::State,
                neha_record::state::ColdStore,
            >(
                &mut self.server.state.write().expect("state lock"),
                &mut neha_record::state::ColdStore::complete(),
                &event,
            )
            .expect("the test Run is active");
        }

        /// Returns the number of registered WebSocket connections.
        pub fn connection_count(&self) -> usize {
            self.server.fanout.connection_count()
        }

        /// Returns the number of subscriptions still accepting live items.
        pub fn active_connection_count(&self) -> usize {
            self.server.fanout.active_connection_count()
        }

        /// Returns the running-worker gauge a test asserts without the endpoint.
        pub fn workers_running(&self) -> u64 {
            self.server
                .workers_running
                .load(std::sync::atomic::Ordering::Relaxed)
        }

        /// Starts one Subagent lane for the queue tests without a command.
        pub fn enqueue_subagent_for_test(&self, bot: neha::id::Id, subagent: neha::id::Id) {
            self.server
                .runs
                .enqueue_subagent_for_test(&self.server.run_deps(), bot, subagent);
        }

        /// Resets the child-pump iteration counter.
        pub fn reset_child_iterations_for_test(&self) {
            neha_bot::run::reset_child_iterations_for_test();
        }

        /// Returns the child-pump iteration counter.
        pub fn child_iterations_for_test(&self) -> u64 {
            neha_bot::run::child_iterations_for_test()
        }

        /// Resets the delivery reconciliation counter of the main-lane pumps.
        pub fn reset_reconcile_passes_for_test(&self) {
            neha_bot::run::reset_reconcile_passes_for_test();
        }

        /// Returns the delivery reconciliations the main-lane pumps finished.
        pub fn reconcile_passes_for_test(&self) -> (u64, u64) {
            neha_bot::run::reconcile_passes_for_test()
        }

        /// Returns how many Subagent lanes the queue holds.
        pub fn subagent_lanes_for_test(&self) -> usize {
            self.server.runs.subagent_lanes_for_test()
        }

        /// Returns the private state a test inspects without moving the Space.
        pub fn test_fields(&self) -> Fields<'_> {
            let server = &self.server;

            Fields {
                home: Home::resolve(&self.home_root).expect("the running Space home"),
                store: neha_record_sql::store::raw_store(server.store.as_ref()),
                state: &server.state,
                secrets: &server.secrets,
                identity: &server.identity,
                links: &server.links,
                pairings: &server.pairings,
                locks: &server.locks,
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

    /// Sends every recorded page that fits a frame, as the socket would.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn catch_up(
        reader: &StoreReader,
        out: &tokio::sync::mpsc::Sender<neha::surface::ServerFrame>,
        cursor: neha::seq::Seq,
        limit: Option<usize>,
        account: neha::id::Id,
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
        super::catch_up(reader, out, cursor, limit, account, &allows)
            .await
            .map_err(|error| match error {
                StreamError::Store => CatchUpError::Store,
                StreamError::CursorExpired => CatchUpError::CursorExpired,
                StreamError::Oversized(cursor) => CatchUpError::Oversized(cursor),
                StreamError::Closed | StreamError::SessionGone => CatchUpError::Closed,
            })
    }

    /// Stores or updates one browser push subscription.
    pub async fn subscribe_push(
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
            .await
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
        neha_bot::run::pause_start_for_test(bot)
    }

    /// Installs a pause for one Bot's pump before it takes the Bot's admit
    /// lock; returns (reached, release). Commands that take the same lock still
    /// run while the pump waits.
    pub fn pause_work_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        neha_bot::run::pause_work_for_test(bot)
    }

    /// Wakes one Bot's pump so an installed test pause can reach its barrier.
    pub fn wake_for_test(running: &Running, bot: neha::id::Id) {
        running
            .server
            .runs
            .enqueue_deps(&running.server.run_deps(), bot);
    }

    /// Installs a pause before the Computer's next Action is written.
    pub fn pause_writer_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::computer_link::pause_writer_for_test(computer)
    }

    /// Installs a pause after a lazy runtime bound the Computer's channel and
    /// before its caller re-checks the Run; returns (reached, release).
    pub fn pause_after_bind_for_test(computer: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::computer_link::pause_after_bind_for_test(computer)
    }

    /// Shortens how long a voice conversation's tool must run before the
    /// listener hears the Bot is working; `Duration::ZERO` restores it.
    pub fn set_voice_working_delay_for_test(delay: std::time::Duration) {
        super::voice_session::set_working_delay_for_test(delay)
    }

    /// Holds one Chat's voice Run events before local application so a test
    /// can put projected state ahead of the event queue; `None` releases.
    pub fn hold_voice_record_events_for_test(chat: Option<neha::id::Id>) {
        super::voice_session::set_record_events_hold_for_test(chat)
    }

    /// The number of voice Run events currently held by the test hook.
    pub fn held_voice_record_events_for_test() -> usize {
        super::voice_session::held_record_events_for_test()
    }

    /// Installs a pause after a process frame's last awaited preparation and
    /// before its final check; returns (reached, release).
    pub fn pause_process_dispatch_for_test(run: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::runs::pause_process_dispatch_for_test(run)
    }

    /// Makes the next connection of one Computer fail the check its link's
    /// publication is gated on, after the greeting itself passed.
    pub fn refuse_next_final_check_for_test(computer: neha::id::Id) {
        super::computer_socket::refuse_next_final_check_for_test(computer)
    }

    /// Registers one managed session without a Computer behind it.
    ///
    /// A calibration test uses it to show a count the Computer does not really
    /// run; production registers sessions only from a Computer's answer. Also
    /// marks `run` active in Hot `State` when absent so the finished-run sweep
    /// leaves the synthetic session alive for calibration and reconnect checks.
    pub fn register_managed_session(
        running: &Running,
        computer: neha::id::Id,
        bot: neha::id::Id,
        run: neha::id::Id,
        session: &str,
    ) {
        {
            let mut state = running.server.plane.state.write().unwrap();
            state
                .runs
                .entry(run)
                .or_insert_with(|| neha_record::state::RunView {
                    cwd_configured: false,
                    id: run,
                    chat: neha::id::Id::new(),
                    bot,
                    acting: neha::id::Id::new(),
                    command: neha::id::Id::new(),
                    settles_command: true,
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
                    allow_silent: false,
                    message: neha::id::Id::new(),
                    thread_id: None,
                    seq: neha::seq::Seq::ZERO,
                    started: None,
                    started_at: None,
                    finished_at: None,
                    status: neha_record::state::RunStatus::Running,
                    reply: None,
                    usage: None,
                    usage_seq: neha::seq::Seq::ZERO,
                    error: None,
                    error_code: None,
                    approval: None,
                    vault_request: None,
                    question: None,
                    cwd: None,
                    cwd_writable: false,
                    once_grant: None,
                    once_read_grant: None,
                    computer: Some(computer),
                    access: None,
                    steps: Vec::new(),
                    actions: Vec::new(),
                    plan: Vec::new(),
                    waiting: None,
                    result: None,
                    delivered: false,
                    tainted: None,
                    external_taint: None,
                    subagent: None,
                    subagent_title: None,
                    subagent_parent: None,
                    input: None,
                    locale: None,
                });
        }
        running.server.process_sessions().opened(
            computer,
            bot,
            run,
            session,
            std::sync::Arc::new(neha_bot::process_sessions::LaunchSecrets::default()),
            None,
        );
    }

    /// Returns how many managed sessions count as active work on one Computer.
    pub fn active_managed_sessions(running: &Running, computer: neha::id::Id) -> usize {
        running.server.process_sessions().active(computer)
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

    /// Scripts how long the Space's next picture writes to one Bot's viewer
    /// take, so a test can exercise the flow policy without a slow socket.
    pub fn script_viewer_lag_for_test(
        bot: neha::id::Id,
        latencies: impl IntoIterator<Item = std::time::Duration>,
    ) {
        crate::screens::script_viewer_lag_for_test(bot, latencies);
    }

    /// Stalls one Bot's next write to its viewer until the write limit ends
    /// it; returns (reached, release) for a stalled-socket test.
    pub fn stall_viewer_write_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::viewer::stall_viewer_write_for_test(bot)
    }

    /// Shortens one Bot's viewer write limit, so a stalled write tears down
    /// without the production ten-second wait.
    pub fn limit_viewer_writes_for_test(bot: neha::id::Id, limit: std::time::Duration) {
        super::viewer::set_viewer_write_limit_for_test(bot, limit);
    }

    /// Installs a pause after a watch's loop ends and before its teardown
    /// starts; returns (reached, release).
    pub fn pause_viewer_teardown_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        super::viewer::pause_viewer_teardown_for_test(bot)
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

    /// Borrows the server one test Space runs, so a test cannot accidentally
    /// hold a cloned `Arc` across `running.shutdown().await` and trigger the
    /// two-second shutdown wait.
    pub fn server_for_test(running: &super::Running) -> &Arc<super::SpaceServer> {
        &running.server
    }

    /// Seeds one active channel connection targeting one Bot.
    ///
    /// A Bot deletion test checks that its retry still clears an explicit
    /// channel target while keeping the connection; a real QR login would need
    /// the external service.
    pub async fn seed_channel_target_for_test(
        running: &super::Running,
        user: neha::id::Id,
        bot: neha::id::Id,
    ) -> neha::id::Id {
        let id = neha::id::Id::new();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let row = neha_record_sql::store::StoredChannelConnection {
            id,
            user_id: user,
            channel_kind: "weixin".to_owned(),
            target_bot_id: Some(bot),
            external_bot_id: "bot@external.example".to_owned(),
            external_user_id: "user@external.example".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            sync_cursor: String::new(),
            last_context_token: String::new(),
            last_inbound_at: Some(now),
            sync_mode: "smart".to_owned(),
            status: "active".to_owned(),
            token_generation: 1,
            paused_until: None,
            last_error: None,
            poller_pod_id: None,
            poller_lease_until: None,
            created_at: now,
            updated_at: now,
        };
        running
            .server
            .store
            .record()
            .save_channel_connection(row)
            .await
            .expect("the channel connection fixture is stored");
        id
    }

    /// Returns whether one seeded channel connection still exists.
    pub async fn channel_target_exists_for_test(
        running: &super::Running,
        id: neha::id::Id,
    ) -> bool {
        running
            .server
            .store
            .record()
            .channel_connections()
            .await
            .is_ok_and(|rows| rows.iter().any(|row| row.id == id))
    }

    /// Installs a pause after a run stood aside and before its wait is
    /// recorded; returns (reached, release).
    pub fn pause_wait_before_record_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_wait_before_record_for_test(bot)
    }

    /// Installs a pause after a recovered final answer is planned and before
    /// its gated end is written; returns (reached, release).
    pub fn pause_recovered_final_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_recovered_final_for_test(bot)
    }

    /// Installs a pause after a run's next screen generation check; returns
    /// (reached, release).
    pub fn pause_after_screen_check_for_test(bot: neha::id::Id) -> (Arc<Notify>, Arc<Notify>) {
        crate::commands::pause_after_screen_check_for_test(bot)
    }

    /// Returns how many callers wait for one Bot's admit lock.
    pub fn admit_waiters(bot: neha::id::Id) -> usize {
        neha_bot::run::admit_waiters(bot)
    }

    /// Returns how many callers wait for one Bot's gate.
    pub fn gate_waiters(bot: neha::id::Id) -> usize {
        neha_bot::run::gate_waiters(bot)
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
        running.server.store.publish_recorded(events);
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
        running.server.plane.browser_origin()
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

#[cfg(test)]
mod tests;
