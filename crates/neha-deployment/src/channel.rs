//! The process-level channel manager.
//!
//! One task per Deployment reconciles the channel connections of every active
//! Space and keeps one long-poll task per pollable connection. The manager
//! holds only a `Weak` runtime: a released Deployment stops it, and each poll
//! task upgrades the same weak handle only when it needs to route a message.
//!
//! The Space's own [`neha_space::channel::Channels`] state stays the authority for
//! delivering a message once it reaches the Owner Pod. This module owns the
//! deployment-wide questions instead: which connection exists, which Pod holds
//! its poller lease, and where its Space is currently owned.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use neha::id::Id;
use neha_channel::ChannelKind;
use neha_channel::telegram::{MediaGroupBuffer, TelegramClient, TelegramConfig};
use neha_channel::types::{InboundMessage, MediaKind};
use neha_channel::weixin::{WeixinClient, WeixinConfig};
use sha1::{Digest as _, Sha1};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::DeploymentRuntime;
use neha_host::HostingError;
use neha_host::store::SpaceStatus;
use neha_record_sql::store::InboundClaim;
use neha_space::channel::offline::OfflineSpace;
use neha_space::channel::{
    ChannelCallback, ChannelInbound, ERROR_CLIENT_FAILED, ERROR_CREDENTIALS_UNAVAILABLE,
    ERROR_EGRESS_UNAVAILABLE, ERROR_STALE_TOKEN, ERROR_UPSTREAM_UNREACHABLE, InboundFile,
    POLLER_LEASE_US, RECONCILE_INTERVAL, STATUS_ACTIVE, STATUS_PAUSED, STATUS_REAUTH_REQUIRED,
    now_micros, secret_name_for,
};
use neha_space::secrets::SecretsError;

#[cfg(feature = "postgres")]
#[path = "channel/postgres.rs"]
mod backend;
#[cfg(not(feature = "postgres"))]
#[path = "channel/local.rs"]
mod backend;

/// How often one poll task renews its cross-Pod lease.
const CLAIM_INTERVAL: Duration = Duration::from_secs(6);
/// The long-poll timeout to ask for before the server suggests one.
const DEFAULT_LONGPOLL_MS: u64 = 35_000;
/// The slack added to the server's suggested long-poll timeout so the client
/// gives up after the server would, not before.
const LONGPOLL_SLACK_MS: u64 = 15_000;
/// How long one connection waits after the channel asks it to slow down.
const RATE_LIMIT_PAUSE: Duration = Duration::from_secs(60);
/// The backoff ladder for a transport or protocol failure, in seconds.
const BACKOFF_SECONDS: [u64; 5] = [2, 5, 15, 30, 60];
/// How long a connection stays paused after its client could not be built.
const CLIENT_PAUSE_US: i64 = 60 * 1_000_000;
/// How long a stopping poll task may finish its in-flight delivery before it is
/// aborted.
///
/// A poll task records one message receipt before delivery and finalizes it
/// after, so aborting at the cancel signal could leave the receipt `inflight`
/// until a later poller takes over the stale claim. The bounded grace lets the
/// delivery finish or roll back first.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// The longest long-poll timeout a server suggestion may ask for.
const MAX_LONGPOLL_MS: u64 = 60_000;
/// The bound on one inbound delivery, local or forwarded to a remote Owner.
const INBOUND_DELIVERY_TIMEOUT: Duration = Duration::from_secs(120);
/// Consecutive upstream poll failures (`PollFailure::Other`, ~2 min across
/// `BACKOFF_SECONDS`) before surfacing `upstream_unreachable` on the connection.
const UPSTREAM_ERROR_THRESHOLD: usize = 5;

/// Per-deployment channel manager and endpoint configuration.
#[derive(Clone, Debug)]
pub struct ChannelRuntimeConfig {
    /// Whether this deployment spawns the background channel manager task.
    pub enabled: bool,
    reconcile_interval_us: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    waiting_batch_window: Arc<std::sync::Mutex<Option<Duration>>>,
    #[cfg(any(test, feature = "test-support"))]
    weixin_api_base: Arc<std::sync::Mutex<Option<String>>>,
    #[cfg(any(test, feature = "test-support"))]
    telegram_api_base: Arc<std::sync::Mutex<Option<String>>>,
}

impl ChannelRuntimeConfig {
    /// Production defaults: manager enabled with [`RECONCILE_INTERVAL`].
    #[must_use]
    pub fn production() -> Self {
        Self {
            enabled: true,
            reconcile_interval_us: Arc::new(std::sync::atomic::AtomicU64::new(
                u64::try_from(RECONCILE_INTERVAL.as_micros()).unwrap_or(u64::MAX),
            )),
            #[cfg(any(test, feature = "test-support"))]
            waiting_batch_window: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(any(test, feature = "test-support"))]
            weixin_api_base: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(any(test, feature = "test-support"))]
            telegram_api_base: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Test-fixture defaults: manager disabled unless `NEHA_TEST_CHANNEL_MANAGER=1`,
    /// so hundreds of non-channel Space fixtures never poll offline SQLite files.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn for_test() -> Self {
        Self {
            enabled: std::env::var("NEHA_TEST_CHANNEL_MANAGER").as_deref() == Ok("1"),
            reconcile_interval_us: Arc::new(std::sync::atomic::AtomicU64::new(
                u64::try_from(RECONCILE_INTERVAL.as_micros()).unwrap_or(u64::MAX),
            )),
            waiting_batch_window: Arc::new(std::sync::Mutex::new(None)),
            weixin_api_base: Arc::new(std::sync::Mutex::new(None)),
            telegram_api_base: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Enables or disables the background channel manager on this deployment.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Configures this deployment's reconciliation cadence.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_reconcile_interval(self, interval: Duration) -> Self {
        self.set_reconcile_interval(interval);
        self
    }

    /// Updates this deployment's reconciliation cadence while running.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_reconcile_interval(&self, interval: Duration) {
        let micros = u64::try_from(interval.as_micros()).unwrap_or(u64::MAX);
        self.reconcile_interval_us
            .store(micros, std::sync::atomic::Ordering::Relaxed);
    }

    /// Configures the waiting-card merge window applied to opened Spaces.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_waiting_batch_window(self, interval: Duration) -> Self {
        *self
            .waiting_batch_window
            .lock()
            .expect("channel waiting batch window") = Some(interval);
        self
    }

    /// Points opened Spaces' WeChat QR login at a mock iLink server.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_weixin_api_base(self, base: impl Into<String>) -> Self {
        *self.weixin_api_base.lock().expect("channel weixin base") = Some(base.into());
        self
    }

    /// Points opened Spaces' Telegram pairing at a mock Bot API server.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_telegram_api_base(self, base: impl Into<String>) -> Self {
        *self
            .telegram_api_base
            .lock()
            .expect("channel telegram base") = Some(base.into());
        self
    }

    /// Returns this deployment's current reconciliation cadence.
    #[must_use]
    pub(crate) fn reconcile_interval(&self) -> Duration {
        let micros = self
            .reconcile_interval_us
            .load(std::sync::atomic::Ordering::Relaxed);
        if micros > 0 {
            Duration::from_micros(micros)
        } else {
            RECONCILE_INTERVAL
        }
    }

    /// Applies test endpoint and batch-window overrides to one opened Space.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn apply_to_space(&self, channels: &neha_space::channel::Channels) {
        if let Some(base) = self
            .weixin_api_base
            .lock()
            .expect("channel weixin base")
            .clone()
        {
            channels.set_api_base_for_test(Some(base));
        }
        if let Some(base) = self
            .telegram_api_base
            .lock()
            .expect("channel telegram base")
            .clone()
        {
            channels.set_telegram_api_base_for_test(Some(base));
        }
        if let Some(window) = *self
            .waiting_batch_window
            .lock()
            .expect("channel waiting batch window")
        {
            channels.set_waiting_batch_window_for_test(window);
        }
    }
}

/// Starts the deployment's channel manager.
///
/// The task holds only a `Weak` runtime and stops cleanly once `stop` fires or
/// the Deployment is released, closing every poller and offline SQLite pool.
pub(crate) fn spawn(
    hosting: Weak<DeploymentRuntime>,
    mut stop: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let Some(config) = hosting
        .upgrade()
        .map(|runtime| runtime.channel_config.clone())
    else {
        return tokio::spawn(async {});
    };
    if !config.enabled {
        return tokio::spawn(async {});
    }
    tokio::spawn(async move {
        let mut manager = Manager::new(hosting);
        loop {
            if *stop.borrow() {
                break;
            }
            let Some(hosting) = manager.hosting.upgrade() else {
                break;
            };
            if hosting.cp.is_shutting_down() {
                drop(hosting);
                break;
            }
            if let Err(error) = manager.reconcile(&hosting).await {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.reconcile_failed",
                    error = %error,
                    "the channel reconciliation will be retried"
                );
            }
            drop(hosting);
            tokio::select! {
                biased;
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(config.reconcile_interval()) => {}
            }
        }
        manager.stop_all().await;
        if let Some(hosting) = manager.hosting.upgrade()
            && pod_is_draining(&hosting)
            && !hosting.placement.is_fenced()
        {
            let current_pod_id = pod_id(&hosting);
            manager
                .release_poller_leases(&hosting, &current_pod_id)
                .await;
        }
        manager.offline.clear();
        tracing::info!(
            target: "neha::channel",
            event = "channel.manager.stopped",
            "the channel manager stopped with its deployment"
        );
    })
}

/// One connection's running poll task.
struct PollTask {
    /// The token generation this task polls; a re-scan replaces the task.
    generation: i64,
    /// The Pod identity this task polls under; a rejoin replaces the task.
    pod_id: String,
    /// Makes the task return at its next select point.
    cancel: watch::Sender<bool>,
    /// The task itself, aborted when the connection leaves the desired set.
    task: JoinHandle<()>,
}

/// What one reconciliation pass wants one connection to do.
struct DesiredPoll {
    kind: ChannelKind,
    generation: i64,
    pod_id: String,
    external_user_id: String,
    base_url: String,
    token: String,
    cursor: String,
    has_last_error: bool,
    offline: Arc<OfflineSpace>,
}

/// Whether a running poll task still matches the desired generation and Pod
/// identity. A rejoined Pod has a new identity even when its reconnect keeps
/// the same token generation.
fn poll_task_matches(task: &PollTask, generation: i64, pod_id: &str) -> bool {
    task.generation == generation && task.pod_id == pod_id
}

fn kind_enabled(hosting: &DeploymentRuntime, kind: ChannelKind) -> bool {
    let flag = match kind {
        ChannelKind::Weixin => neha::flags::FeatureFlag::ChannelWeixin,
        ChannelKind::Telegram => neha::flags::FeatureFlag::ChannelTelegram,
    };
    hosting
        .feature_flags
        .is_enabled(flag, neha::flags::LabsOverride::default())
}

/// The deployment-wide reconciliation state.
struct Manager {
    hosting: Weak<DeploymentRuntime>,
    tasks: HashMap<(Id, Id), PollTask>,
    offline: HashMap<Id, Arc<OfflineSpace>>,
    /// Cached probe for the additive cross-Space candidate function.
    #[cfg(feature = "postgres")]
    cross_space_scan: Option<bool>,
}

impl Manager {
    fn new(hosting: Weak<DeploymentRuntime>) -> Self {
        Self {
            hosting,
            tasks: HashMap::new(),
            offline: HashMap::new(),
            #[cfg(feature = "postgres")]
            cross_space_scan: None,
        }
    }

    /// Reconciles the running poll tasks with the deployment's connections.
    async fn reconcile(&mut self, hosting: &Arc<DeploymentRuntime>) -> Result<(), HostingError> {
        // Fencing outranks draining: a fenced Pod must not fetch a page it can
        // no longer acknowledge, and a draining Pod hands its connections to
        // the next Owner instead of keeping them until the process exits.
        let fenced_or_draining = hosting.cluster_fenced_or_draining();
        let any_enabled = kind_enabled(hosting, ChannelKind::Weixin)
            || kind_enabled(hosting, ChannelKind::Telegram);
        if !any_enabled || !hosting.placement.hosts_spaces() || fenced_or_draining {
            let current_pod_id = pod_id(hosting);
            let draining = pod_is_draining(hosting);
            self.stop_all().await;
            if draining && !hosting.placement.is_fenced() && pod_id(hosting) == current_pod_id {
                self.release_poller_leases(hosting, &current_pod_id).await;
            }
            self.offline.clear();
            return Ok(());
        }
        if self.try_reconcile_cross_space(hosting).await? {
            return Ok(());
        }
        self.reconcile_per_space(hosting).await
    }

    /// Reconciles one Space at a time; used by SQLite deployments and as the
    /// N-1 fallback when the additive cross-Space scan function is absent.
    async fn reconcile_per_space(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
    ) -> Result<(), HostingError> {
        let spaces = tokio::time::timeout(
            neha_host::types::BACKGROUND_STEP_TIMEOUT,
            hosting.cp.spaces().all_spaces(),
        )
        .await
        .map_err(|_| HostingError::Message("the channel Space scan timed out".to_owned()))??
        .into_iter()
        .filter(|space| {
            space.status == SpaceStatus::Active
                && space.deleted_at.is_none()
                && space.compute_pool == hosting.compute_pool
        })
        .collect::<Vec<_>>();
        let live = spaces.iter().map(|space| space.id).collect::<HashSet<_>>();
        self.offline.retain(|space, _| live.contains(space));
        // A task that lost its lease or finished its work must not keep the
        // key occupied; the next pass decides whether to start a new one.
        self.tasks.retain(|_, task| !task.task.is_finished());
        let pod_id = pod_id(hosting);
        let (pods, db_now) = cluster_pods(hosting).await;
        let mut desired: HashMap<(Id, Id), DesiredPoll> = HashMap::new();
        // A Space whose channel state or connection rows could not be read
        // keeps the poll tasks it already had: a transient database failure or
        // timeout is not proof that its connections disappeared.
        let mut unresolved: HashSet<Id> = HashSet::new();
        // One connection whose running task already matches this Pod and token
        // generation keeps its task without re-reading the sealed token; a
        // connection whose token could not be read also keeps its running task
        // while the row still names the same generation and Pod.
        let mut preserved: HashSet<(Id, Id)> = HashSet::new();
        for space in &spaces {
            let offline = match tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                self.offline_space(hosting, space.id),
            )
            .await
            {
                Ok(Some(offline)) => offline,
                Ok(None) => {
                    unresolved.insert(space.id);
                    continue;
                }
                Err(_) => {
                    unresolved.insert(space.id);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.space_open_failed",
                        space = %space.id,
                        "opening a Space's channel state timed out"
                    );
                    continue;
                }
            };
            let rows = match tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                offline.connections(),
            )
            .await
            {
                Ok(Ok(rows)) => rows,
                Ok(Err(error)) => {
                    unresolved.insert(space.id);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.connections_unreadable",
                        space = %space.id,
                        error = %error,
                        "a Space's channel connections could not be read"
                    );
                    continue;
                }
                Err(_) => {
                    unresolved.insert(space.id);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.connections_unreadable",
                        space = %space.id,
                        "reading a Space's channel connections timed out"
                    );
                    continue;
                }
            };
            let now = now_micros();
            for row in rows {
                let Some(kind) = ChannelKind::parse(&row.channel_kind) else {
                    continue;
                };
                if !kind_enabled(hosting, kind) {
                    continue;
                }
                if !pollable(&row.status, row.paused_until, now) {
                    continue;
                }
                if !this_pod_polls(&pod_id, &pods, row.id, &row, db_now) {
                    continue;
                }
                // An already-running poll task whose token generation and Pod
                // identity still match the row needs no fresh secret read or
                // AEAD open: its token is unchanged and the task keeps polling
                // under this Pod.
                if row.status != STATUS_PAUSED
                    && self
                        .tasks
                        .get(&(space.id, row.id))
                        .is_some_and(|task| poll_task_matches(task, row.token_generation, &pod_id))
                {
                    preserved.insert((space.id, row.id));
                    continue;
                }
                let Some(token) = self
                    .load_poll_token(
                        hosting,
                        space.id,
                        &row,
                        kind,
                        &pod_id,
                        now,
                        &offline,
                        &mut preserved,
                    )
                    .await
                else {
                    continue;
                };
                desired.insert(
                    (space.id, row.id),
                    DesiredPoll {
                        kind,
                        generation: row.token_generation,
                        pod_id: pod_id.clone(),
                        external_user_id: row.external_user_id,
                        base_url: row.base_url,
                        token,
                        cursor: row.sync_cursor,
                        has_last_error: row.status != STATUS_PAUSED && row.last_error.is_some(),
                        offline: Arc::clone(&offline),
                    },
                );
            }
        }
        self.finish_reconcile(hosting, &unresolved, &preserved, desired)
            .await;
        Ok(())
    }

    /// Reads one connection's sealed bot token and resumes an expired pause
    /// only after the token opens cleanly.
    ///
    /// Checking the token before resuming prevents `paused <-> active` UI
    /// flicker while a master-key or credential problem persists, and
    /// transitions unrecoverable token failures out of a misleading `active`
    /// state.
    #[allow(clippy::too_many_arguments)]
    async fn load_poll_token(
        &self,
        hosting: &Arc<DeploymentRuntime>,
        space: Id,
        row: &neha_record_sql::store::StoredChannelConnection,
        kind: ChannelKind,
        pod_id: &str,
        now: i64,
        offline: &Arc<OfflineSpace>,
        preserved: &mut HashSet<(Id, Id)>,
    ) -> Option<String> {
        let connection = row.id;
        let generation = row.token_generation;
        match tokio::time::timeout(
            neha_host::types::BACKGROUND_STEP_TIMEOUT,
            offline.secret(&secret_name_for(kind.as_str(), connection)),
        )
        .await
        {
            Ok(Ok(Some(token))) if !token.trim().is_empty() => {
                if row.status == STATUS_PAUSED {
                    match tokio::time::timeout(
                        neha_host::types::BACKGROUND_STEP_TIMEOUT,
                        offline.resume_inbound(connection, generation, now),
                    )
                    .await
                    {
                        Ok(Ok(true)) => {
                            sync_resumed_open_space(hosting, space, connection, generation).await;
                        }
                        Ok(Ok(false)) => return None,
                        Ok(Err(error)) => {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.status_write_failed",
                                space = %space,
                                connection = %connection,
                                error = %error,
                                "a paused channel connection could not resume"
                            );
                            return None;
                        }
                        Err(_) => {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.status_write_failed",
                                space = %space,
                                connection = %connection,
                                "resuming a paused channel connection timed out"
                            );
                            return None;
                        }
                    }
                }
                Some(token)
            }
            Ok(Ok(_)) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.token_unreadable",
                    space = %space,
                    connection = %connection,
                    error_kind = "missing",
                    "a channel token is missing; the connection requires re-authorization"
                );
                if let Err(error) =
                    mark_reauth_for(hosting, space, connection, generation, offline).await
                {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.status_write_failed",
                        space = %space,
                        connection = %connection,
                        error = %error,
                        "a reauthorization status could not be saved"
                    );
                }
                None
            }
            Ok(Err(error)) => {
                let error_kind = neha_space::channel::service::secret_error_kind(&error);
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.token_unreadable",
                    space = %space,
                    connection = %connection,
                    error_kind,
                    "a channel token could not be opened"
                );
                match error {
                    SecretsError::MissingMasterKey
                    | SecretsError::Key
                    | SecretsError::Kek(_)
                    | SecretsError::Config(_) => {
                        if let Err(write_error) = pause_connection_for(
                            hosting,
                            space,
                            connection,
                            generation,
                            offline,
                            ERROR_CREDENTIALS_UNAVAILABLE,
                        )
                        .await
                        {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.status_write_failed",
                                space = %space,
                                connection = %connection,
                                error = %write_error,
                                "a paused channel status could not be saved"
                            );
                        }
                    }
                    SecretsError::NotFound | SecretsError::Decrypt | SecretsError::Corrupt => {
                        if let Err(write_error) =
                            mark_reauth_for(hosting, space, connection, generation, offline).await
                        {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.status_write_failed",
                                space = %space,
                                connection = %connection,
                                error = %write_error,
                                "a reauthorization status could not be saved"
                            );
                        }
                    }
                    SecretsError::Store(_)
                    | SecretsError::Io(_)
                    | SecretsError::Database(_)
                    | SecretsError::Encrypt => {
                        if self
                            .tasks
                            .get(&(space, connection))
                            .is_some_and(|task| poll_task_matches(task, generation, pod_id))
                        {
                            preserved.insert((space, connection));
                        }
                    }
                }
                None
            }
            Err(_) => {
                if self
                    .tasks
                    .get(&(space, connection))
                    .is_some_and(|task| poll_task_matches(task, generation, pod_id))
                {
                    preserved.insert((space, connection));
                }
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.token_unreadable",
                    space = %space,
                    connection = %connection,
                    error_kind = "timeout",
                    "reading a channel token timed out; the connection will retry"
                );
                None
            }
        }
    }

    /// Stops stale poll tasks and starts the desired ones.
    async fn finish_reconcile(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
        unresolved: &HashSet<Id>,
        preserved: &HashSet<(Id, Id)>,
        desired: HashMap<(Id, Id), DesiredPoll>,
    ) {
        let stale = self
            .tasks
            .iter()
            .filter(|(key, task)| {
                if unresolved.contains(&key.0) || preserved.contains(key) {
                    return false;
                }
                desired
                    .get(key)
                    .is_none_or(|next| !poll_task_matches(task, next.generation, &next.pod_id))
            })
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in stale {
            self.stop_task(&key).await;
        }
        for (key, next) in desired {
            if self.tasks.contains_key(&key) {
                continue;
            }
            let (cancel, cancel_rx) = watch::channel(false);
            let spec = PollSpec {
                space: key.0,
                connection: key.1,
                kind: next.kind,
                generation: next.generation,
                pod_id: next.pod_id.clone(),
                external_user_id: next.external_user_id,
                base_url: next.base_url,
                token: next.token,
                cursor: next.cursor,
                has_last_error: next.has_last_error,
                offline: next.offline,
                security: hosting.cp.policy.security.clone(),
                hosting: Weak::clone(&self.hosting),
                #[cfg(test)]
                backoff_override: None,
            };
            tracing::info!(
                target: "neha::channel",
                event = "channel.manager.poll_started",
                space = %key.0,
                connection = %key.1,
                generation = next.generation,
                "a channel poller started"
            );
            let task = tokio::spawn(run_poll(spec, cancel_rx));
            self.tasks.insert(
                key,
                PollTask {
                    generation: next.generation,
                    pod_id: next.pod_id,
                    cancel,
                    task,
                },
            );
        }
    }

    /// Returns one Space's cached offline Record, opening it on first use.
    async fn offline_space(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
        space: Id,
    ) -> Option<Arc<OfflineSpace>> {
        if let Some(offline) = self.offline.get(&space) {
            return Some(Arc::clone(offline));
        }
        match hosting.offline_space(space).await {
            Ok(offline) => {
                self.offline.insert(space, Arc::clone(&offline));
                Some(offline)
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.space_open_failed",
                    space = %space,
                    error = %error,
                    "a Space's channel state could not be opened"
                );
                None
            }
        }
    }

    /// Stops one connection's poll task.
    async fn stop_task(&mut self, key: &(Id, Id)) {
        if let Some(mut task) = self.tasks.remove(key) {
            let _ = task.cancel.send(true);
            // Wait the bounded grace before aborting: an in-flight delivery
            // must finish or roll back its receipt instead of being killed
            // mid-commit and leaving the message permanently `inflight`.
            if tokio::time::timeout(STOP_GRACE, &mut task.task)
                .await
                .is_err()
            {
                task.task.abort();
                let _ = task.task.await;
            }
            tracing::info!(
                target: "neha::channel",
                event = "channel.manager.poll_stopped",
                space = %key.0,
                connection = %key.1,
                "a channel poller stopped"
            );
        }
    }

    /// Stops every poll task, leaving the rows untouched.
    async fn stop_all(&mut self) {
        for key in self.tasks.keys().copied().collect::<Vec<_>>() {
            self.stop_task(&key).await;
        }
    }

    /// Releases every poller lease this Pod holds for its current token
    /// generations.
    ///
    /// The manager calls this once it observes a drain, so another live Pod can
    /// take over each connection on its next pass rather than waiting for the
    /// lease TTL to run out.
    async fn release_poller_leases(&mut self, hosting: &Arc<DeploymentRuntime>, pod_id: &str) {
        if self.release_poller_leases_via_scan(hosting, pod_id).await {
            return;
        }
        for (space, offline) in &self.offline {
            let rows = match tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                offline.connections(),
            )
            .await
            {
                Ok(Ok(rows)) => rows,
                Ok(Err(error)) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.lease_release_failed",
                        space = %space,
                        error = %error,
                        "a draining Pod could not read its channel leases"
                    );
                    continue;
                }
                Err(_) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.lease_release_failed",
                        space = %space,
                        "reading a draining Pod's channel leases timed out"
                    );
                    continue;
                }
            };
            for row in rows
                .iter()
                .filter(|row| row.poller_pod_id.as_deref() == Some(pod_id))
            {
                match tokio::time::timeout(
                    neha_host::types::BACKGROUND_STEP_TIMEOUT,
                    offline.release_poll(row.id, pod_id, row.token_generation),
                )
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.manager.lease_release_failed",
                            space = %space,
                            connection = %row.id,
                            error = %error,
                            "a draining Pod could not release a channel lease"
                        );
                    }
                    Err(_) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.manager.lease_release_failed",
                            space = %space,
                            connection = %row.id,
                            "releasing a draining Pod's channel lease timed out"
                        );
                    }
                }
            }
        }
    }
}

/// One poll task's fixed inputs.
struct PollSpec {
    space: Id,
    connection: Id,
    kind: ChannelKind,
    generation: i64,
    external_user_id: String,
    base_url: String,
    token: String,
    cursor: String,
    has_last_error: bool,
    offline: Arc<OfflineSpace>,
    security: neha_space::config::SecurityPolicy,
    hosting: Weak<DeploymentRuntime>,
    pod_id: String,
    #[cfg(test)]
    backoff_override: Option<Duration>,
}

fn poll_backoff(spec: &PollSpec, failures: usize) -> Duration {
    #[cfg(test)]
    if let Some(delay) = spec.backoff_override {
        return delay;
    }
    #[cfg(not(test))]
    let _ = spec;
    let seconds = BACKOFF_SECONDS[failures.min(BACKOFF_SECONDS.len() - 1)];
    jitter(seconds)
}

/// How long the Telegram poller buffers `media_group_id` updates before
/// flushing them as a single multi-file inbound message.
const TELEGRAM_MEDIA_GROUP_WINDOW_MS: u64 = 500;

/// Telegram Bot API long-poll timeout in seconds.
const TELEGRAM_LONGPOLL_SECS: u64 = 30;

/// Runs one poll-task store step under the shared background bound so a
/// stalled database cannot wedge a poll task or its lease handoff.
async fn store_step<T>(
    step: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match tokio::time::timeout(neha_host::types::BACKGROUND_STEP_TIMEOUT, step).await {
        Ok(result) => result,
        Err(_) => Err("the channel store step timed out".to_owned()),
    }
}

/// Long-polls one connection until it disappears or this Pod loses its lease.
async fn run_poll(spec: PollSpec, cancel: watch::Receiver<bool>) {
    match spec.kind {
        ChannelKind::Weixin => run_weixin_poll(spec, cancel).await,
        ChannelKind::Telegram => run_telegram_poll(spec, cancel).await,
    }
}

/// Long-polls one Telegram Bot API connection using `getUpdates`.
///
/// Strictly drops every non-private chat and every `from.id != external_user_id`,
/// buffers `media_group_id` albums for ~500ms (up to 10 files), and forwards
/// normalized messages and `callback_query` presses through the same receipt +
/// lease pipeline as WeChat.
async fn run_telegram_poll(mut spec: PollSpec, mut cancel: watch::Receiver<bool>) {
    let config = TelegramConfig {
        api_base: Some(spec.base_url.clone()),
        bot_token: spec.token.clone(),
    };
    let http = match neha_space::channel::http::build_http_client_for(
        ChannelKind::Telegram,
        &spec.security,
    ) {
        Ok(http) => http,
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.manager.http_unavailable",
                space = %spec.space,
                connection = %spec.connection,
                error = %error,
                "the Telegram egress pool could not be built; the connection is paused"
            );
            let _ = pause_connection(&spec, ERROR_EGRESS_UNAVAILABLE).await;
            return;
        }
    };
    #[cfg(any(test, feature = "test-support"))]
    let built = TelegramClient::with_loopback(config, http);
    #[cfg(not(any(test, feature = "test-support")))]
    let built = TelegramClient::with_http(config, http);
    let client = match built {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.manager.client_failed",
                space = %spec.space,
                connection = %spec.connection,
                error_kind = channel_error_kind(&error),
                "a Telegram poller could not build its client; the connection is paused"
            );
            let _ = pause_connection(&spec, ERROR_CLIENT_FAILED).await;
            return;
        }
    };
    if !poll_allowed(&spec).await {
        return;
    }
    match store_step(spec.offline.claim_generation(
        spec.connection,
        spec.generation,
        &spec.pod_id,
        POLLER_LEASE_US,
    ))
    .await
    {
        Ok(true) => {}
        Ok(false) | Err(_) => return,
    }
    let mut poll_offset: Option<i64> = spec.cursor.trim().parse::<i64>().ok();
    let mut persisted_offset: Option<i64> = poll_offset;
    let mut media_groups = MediaGroupBuffer::default();
    let mut pending_delivery: std::collections::VecDeque<InboundMessage> =
        std::collections::VecDeque::new();
    let mut failures = 0_usize;
    let mut upstream_failures = 0_usize;
    let mut upstream_error_reported = spec.has_last_error;
    let mut claim = tokio::time::interval(CLAIM_INTERVAL);
    claim.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        if !poll_allowed(&spec).await {
            return;
        }
        // Drain any already-buffered inbound messages before polling Telegram
        // again so a transient delivery error never drops a flushed album.
        if !pending_delivery.is_empty() {
            let mut delivered = true;
            while let Some(message) = pending_delivery.front().cloned() {
                if *cancel.borrow() || !poll_allowed(&spec).await {
                    return;
                }
                match store_step(spec.offline.claim_generation(
                    spec.connection,
                    spec.generation,
                    &spec.pod_id,
                    POLLER_LEASE_US,
                ))
                .await
                {
                    Ok(true) => {}
                    Ok(false) | Err(_) => return,
                }
                let Some(inbound) = inbound_from_message(spec.connection, message) else {
                    pending_delivery.pop_front();
                    continue;
                };
                if deliver_one_inbound(&spec, &mut cancel, inbound).await {
                    pending_delivery.pop_front();
                } else {
                    delivered = false;
                    break;
                }
            }
            if !delivered {
                failures = failures.saturating_add(1);
                let delay = poll_backoff(&spec, failures);
                if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                    return;
                }
                continue;
            }
            failures = 0;
            if media_groups.is_empty()
                && let Some(next_val) = poll_offset
                && poll_offset != persisted_offset
            {
                let cursor_str = next_val.to_string();
                match store_step(spec.offline.set_cursor(
                    spec.connection,
                    spec.generation,
                    &spec.pod_id,
                    &cursor_str,
                ))
                .await
                {
                    Ok(true) => {
                        persisted_offset = Some(next_val);
                        spec.cursor = cursor_str;
                    }
                    Ok(false) => return,
                    Err(_) => {
                        failures = failures.saturating_add(1);
                        let delay = poll_backoff(&spec, failures);
                        if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                            return;
                        }
                        continue;
                    }
                }
            }
        }

        // When media groups are buffered, use a short poll timeout so the 500ms
        // album collection window flushes promptly even if no further updates
        // arrive.
        let poll_timeout_secs = if media_groups.is_empty() {
            TELEGRAM_LONGPOLL_SECS
        } else {
            0
        };
        if !media_groups.is_empty() {
            tokio::select! {
                _ = cancel.changed() => return,
                _ = tokio::time::sleep(Duration::from_millis(TELEGRAM_MEDIA_GROUP_WINDOW_MS)) => {}
            }
        }
        let poll = client.get_updates(
            poll_offset,
            poll_timeout_secs,
            &["message", "callback_query"],
        );
        tokio::pin!(poll);
        let outcome = loop {
            tokio::select! {
                _ = cancel.changed() => return,
                _ = claim.tick() => {
                    if !poll_allowed(&spec).await {
                        return;
                    }
                    match store_step(
                        spec.offline.claim_generation(
                            spec.connection,
                            spec.generation,
                            &spec.pod_id,
                            POLLER_LEASE_US,
                        ),
                    )
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) | Err(_) => return,
                    }
                }
                result = &mut poll => break result,
            }
        };
        match outcome {
            Ok(updates) => {
                failures = 0;
                upstream_failures = 0;
                if upstream_error_reported && set_poll_last_error(&spec, None).await {
                    upstream_error_reported = false;
                }
                let now_ms = u64::try_from(now_micros().max(0)).unwrap_or(0) / 1000;
                for update in updates {
                    let candidate = update.update_id.saturating_add(1);
                    poll_offset = Some(poll_offset.map_or(candidate, |cur| cur.max(candidate)));
                    let Some(message) = update.message else {
                        continue;
                    };
                    // Strictly accept only the paired 1:1 user.
                    if message.sender_id != spec.external_user_id {
                        continue;
                    }
                    if let Some(group_id) = update.media_group_id {
                        if let Some(full) =
                            media_groups.push(update.chat_id, group_id, message, now_ms)
                        {
                            pending_delivery.push_back(full);
                        }
                    } else {
                        // A non-album message flushes any buffered album first to
                        // preserve conversation order.
                        pending_delivery.extend(media_groups.drain_all());
                        pending_delivery.push_back(message);
                    }
                }
                pending_delivery
                    .extend(media_groups.flush_due(now_ms, TELEGRAM_MEDIA_GROUP_WINDOW_MS));

                let mut delivered = true;
                while let Some(message) = pending_delivery.front().cloned() {
                    if *cancel.borrow() || !poll_allowed(&spec).await {
                        return;
                    }
                    match store_step(spec.offline.claim_generation(
                        spec.connection,
                        spec.generation,
                        &spec.pod_id,
                        POLLER_LEASE_US,
                    ))
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) | Err(_) => return,
                    }
                    let Some(inbound) = inbound_from_message(spec.connection, message) else {
                        pending_delivery.pop_front();
                        continue;
                    };
                    if deliver_one_inbound(&spec, &mut cancel, inbound).await {
                        pending_delivery.pop_front();
                    } else {
                        delivered = false;
                        break;
                    }
                }
                if !delivered {
                    failures = failures.saturating_add(1);
                    let delay = poll_backoff(&spec, failures);
                    if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                        return;
                    }
                    continue;
                }
                // Only advance the persisted cursor once every buffered album
                // and pending message has been delivered durably.
                if media_groups.is_empty()
                    && pending_delivery.is_empty()
                    && let Some(next_val) = poll_offset
                    && poll_offset != persisted_offset
                {
                    let cursor_str = next_val.to_string();
                    match store_step(spec.offline.set_cursor(
                        spec.connection,
                        spec.generation,
                        &spec.pod_id,
                        &cursor_str,
                    ))
                    .await
                    {
                        Ok(true) => {
                            persisted_offset = Some(next_val);
                            spec.cursor = cursor_str;
                        }
                        Ok(false) => return,
                        Err(_) => {
                            failures = failures.saturating_add(1);
                            let delay = poll_backoff(&spec, failures);
                            if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                                return;
                            }
                        }
                    }
                }
            }
            Err(error) => match poll_failure(&error) {
                PollFailure::Stale => {
                    let _ = mark_reauth(&spec).await;
                    return;
                }
                PollFailure::RateLimited => {
                    if !wait_with_lease(&mut spec, &mut cancel, RATE_LIMIT_PAUSE).await {
                        return;
                    }
                }
                PollFailure::Other => {
                    if matches!(&error, neha_channel::ChannelError::Protocol(msg) if msg.contains("conflict"))
                    {
                        let _ = client.delete_webhook(false).await;
                    }
                    let delay = poll_backoff(&spec, failures);
                    failures = failures.saturating_add(1);
                    upstream_failures = upstream_failures.saturating_add(1);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.poll_failed",
                        space = %spec.space,
                        connection = %spec.connection,
                        generation = spec.generation,
                        error_kind = channel_error_kind(&error),
                        retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "a Telegram channel poll failed; retrying"
                    );
                    if upstream_failures >= UPSTREAM_ERROR_THRESHOLD
                        && !upstream_error_reported
                        && set_poll_last_error(&spec, Some(ERROR_UPSTREAM_UNREACHABLE)).await
                    {
                        upstream_error_reported = true;
                    }
                    if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                        return;
                    }
                }
            },
        }
    }
}

/// Claims, routes, and finalizes one inbound message for a poll task.
/// Returns `true` if delivery settled cleanly (or was already finalized),
/// `false` if the page should be retried later.
async fn deliver_one_inbound(
    spec: &PollSpec,
    cancel: &mut watch::Receiver<bool>,
    inbound: ChannelInbound,
) -> bool {
    match store_step(
        spec.offline
            .begin_inbound(spec.connection, &inbound.message_id),
    )
    .await
    {
        Ok(InboundClaim::Claimed) => {}
        Ok(InboundClaim::InflightPending) | Err(_) => return false,
        Ok(InboundClaim::Finalized) => return true,
    }
    let Some(hosting) = spec.hosting.upgrade() else {
        let _ = store_step(
            spec.offline
                .unmark_inbound(spec.connection, &inbound.message_id),
        )
        .await;
        return false;
    };
    let route = hosting.route_channel_inbound(spec.space, inbound.clone());
    tokio::pin!(route);
    let mut renew = tokio::time::interval(CLAIM_INTERVAL);
    let mut route_started = false;
    let routed = loop {
        tokio::select! {
            _ = cancel.changed() => break None,
            _ = renew.tick() => {
                if hosting.cluster_fenced_or_draining() || pod_id(&hosting) != spec.pod_id {
                    break None;
                }
                match store_step(spec.offline.claim_generation(
                    spec.connection,
                    spec.generation,
                    &spec.pod_id,
                    POLLER_LEASE_US,
                ))
                .await
                {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break None,
                }
            }
            routed = async {
                route_started = true;
                (&mut route).await
            } => break Some(routed),
        }
    };
    let routed = match routed {
        Some(routed) => routed,
        None if !route_started => {
            let _ = store_step(
                spec.offline
                    .unmark_inbound(spec.connection, &inbound.message_id),
            )
            .await;
            return false;
        }
        None => match tokio::time::timeout(Duration::from_millis(1_500), &mut route).await {
            Ok(routed) => routed,
            Err(_) => return false,
        },
    };
    match routed {
        Ok(()) => {
            let _ = store_step(spec.offline.mark_inbound(
                spec.connection,
                &inbound.message_id,
                "routed",
            ))
            .await;
            true
        }
        Err(error) => {
            if route_outcome_permanent(&error) {
                let _ = store_step(spec.offline.mark_inbound(
                    spec.connection,
                    &inbound.message_id,
                    "dropped",
                ))
                .await;
                true
            } else if route_outcome_unknown(&error) {
                false
            } else {
                let _ = store_step(
                    spec.offline
                        .unmark_inbound(spec.connection, &inbound.message_id),
                )
                .await;
                false
            }
        }
    }
}

/// Long-polls one WeChat connection until it disappears or this Pod loses its lease.
async fn run_weixin_poll(mut spec: PollSpec, mut cancel: watch::Receiver<bool>) {
    let config = WeixinConfig {
        api_base: Some(spec.base_url.clone()),
        cdn_base: None,
        bot_token: Some(spec.token.clone()),
        channel_version: env!("CARGO_PKG_VERSION").to_owned(),
        bot_agent: "Neha".to_owned(),
    };
    let http =
        match neha_space::channel::http::build_http_client_for(ChannelKind::Weixin, &spec.security)
        {
            Ok(http) => http,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.http_unavailable",
                    space = %spec.space,
                    connection = %spec.connection,
                    error = %error,
                    "the channel egress pool could not be built; the connection is paused"
                );
                let _ = pause_connection(&spec, ERROR_EGRESS_UNAVAILABLE).await;
                return;
            }
        };
    #[cfg(any(test, feature = "test-support"))]
    let built = WeixinClient::with_loopback(config, http);
    #[cfg(not(any(test, feature = "test-support")))]
    let built = WeixinClient::with_http(config, http);
    let client = match built {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.manager.client_failed",
                space = %spec.space,
                connection = %spec.connection,
                error_kind = channel_error_kind(&error),
                "a channel poller could not build its client; the connection is paused"
            );
            if let Err(error) = pause_connection(&spec, ERROR_CLIENT_FAILED).await {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.status_write_failed",
                    space = %spec.space,
                    connection = %spec.connection,
                    error = %error,
                    "a paused channel status could not be saved"
                );
            }
            return;
        }
    };
    // Elect and claim before the first getupdates: a task that never owned the
    // connection must not fetch a page it cannot acknowledge, and a Pod that
    // fenced or began draining after reconcile must not acquire a fresh lease.
    if !poll_allowed(&spec).await {
        return;
    }
    match store_step(spec.offline.claim_generation(
        spec.connection,
        spec.generation,
        &spec.pod_id,
        POLLER_LEASE_US,
    ))
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!(
                target: "neha::channel",
                event = "channel.manager.lease_held",
                space = %spec.space,
                connection = %spec.connection,
                "another Pod owns this channel poller"
            );
            return;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.manager.lease_failed",
                space = %spec.space,
                connection = %spec.connection,
                error = %error,
                "a channel poller could not claim its lease"
            );
            return;
        }
    }
    let mut timeout_ms = longpoll_timeout_ms(None);
    let mut failures = 0_usize;
    let mut upstream_failures = 0_usize;
    let mut upstream_error_reported = spec.has_last_error;
    let mut claim = tokio::time::interval(CLAIM_INTERVAL);
    claim.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if !poll_allowed(&spec).await {
            return;
        }
        let cursor = spec.cursor.clone();
        let poll = client.get_updates(&cursor, std::time::Duration::from_millis(timeout_ms));
        tokio::pin!(poll);
        let outcome = loop {
            tokio::select! {
                _ = cancel.changed() => return,
                _ = claim.tick() => {
                    if !poll_allowed(&spec).await {
                        return;
                    }
                    match store_step(
                        spec.offline.claim_generation(
                            spec.connection,
                            spec.generation,
                            &spec.pod_id,
                            POLLER_LEASE_US,
                        ),
                    )
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            tracing::info!(
                                target: "neha::channel",
                                event = "channel.manager.lease_lost",
                                space = %spec.space,
                                connection = %spec.connection,
                                "another Pod owns this channel poller"
                            );
                            return;
                        }
                        Err(error) => {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.lease_failed",
                                space = %spec.space,
                                connection = %spec.connection,
                                error = %error,
                                "a channel poller could not renew its lease"
                            );
                            return;
                        }
                    }
                }
                result = &mut poll => break result,
            }
        };
        match outcome {
            Ok(updates) => {
                failures = 0;
                upstream_failures = 0;
                if upstream_error_reported && set_poll_last_error(&spec, None).await {
                    upstream_error_reported = false;
                }
                tracing::debug!(
                    target: "neha::channel",
                    event = "channel.manager.poll",
                    space = %spec.space,
                    connection = %spec.connection,
                    messages = updates.messages.len(),
                    cursor_changed = updates.cursor != spec.cursor,
                    "a channel long poll answered"
                );
                let next_cursor = updates.cursor.clone();
                timeout_ms = longpoll_timeout_ms(updates.longpolling_timeout_ms);
                let mut delivered = true;
                for message in updates.messages {
                    // Do not start another message after a stop or a fence.
                    if *cancel.borrow() || !poll_allowed(&spec).await {
                        return;
                    }
                    // A page may take longer than the lease to deliver (media,
                    // a cold wake); renew before each message so no other Pod
                    // can claim the connection mid-page.
                    match store_step(spec.offline.claim_generation(
                        spec.connection,
                        spec.generation,
                        &spec.pod_id,
                        POLLER_LEASE_US,
                    ))
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) | Err(_) => return,
                    }
                    let Some(inbound) = inbound_from_message(spec.connection, message) else {
                        continue;
                    };
                    // Record the receipt before delivery: an immediate replay
                    // must skip a message already claimed instead of
                    // re-reading a changed waiting state. A poller that dies
                    // before finalizing leaves the receipt `inflight`, which a
                    // later poller may take over once it goes stale.
                    match store_step(
                        spec.offline
                            .begin_inbound(spec.connection, &inbound.message_id),
                    )
                    .await
                    {
                        Ok(InboundClaim::Claimed) => {}
                        Ok(InboundClaim::InflightPending) => {
                            // An earlier delivery still owns an unexpired
                            // `inflight` receipt. Do not skip the message or
                            // advance `sync_cursor` past it: retry this page
                            // until the receipt settles or the stale window
                            // lets this poller take it over.
                            delivered = false;
                            tracing::debug!(
                                target: "neha::channel",
                                event = "channel.manager.inbound_pending",
                                space = %spec.space,
                                connection = %spec.connection,
                                "an unexpired channel message claim is still in flight; the page is retried"
                            );
                            break;
                        }
                        Ok(InboundClaim::Finalized) => {
                            // The message was already routed or dropped;
                            // never route it twice.
                            tracing::debug!(
                                target: "neha::channel",
                                event = "channel.manager.inbound_replayed",
                                space = %spec.space,
                                connection = %spec.connection,
                                "an already-received channel message was skipped"
                            );
                            continue;
                        }
                        Err(error) => {
                            delivered = false;
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.inbound_mark_failed",
                                space = %spec.space,
                                connection = %spec.connection,
                                error = %error,
                                "an inbound channel receipt could not be recorded; the page is retried"
                            );
                            break;
                        }
                    }
                    let Some(hosting) = spec.hosting.upgrade() else {
                        let _ = store_step(
                            spec.offline
                                .unmark_inbound(spec.connection, &inbound.message_id),
                        )
                        .await;
                        return;
                    };
                    // Keep the lease fresh while a slow cold wake or media
                    // download runs. A cancellation or lease loss stops the
                    // page, but the route already in flight is allowed to
                    // settle so its receipt is not left `inflight`.
                    let route = hosting.route_channel_inbound(spec.space, inbound.clone());
                    tokio::pin!(route);
                    let mut renew = tokio::time::interval(CLAIM_INTERVAL);
                    let mut stop_after = false;
                    let mut release_on_stop = false;
                    let mut route_started = false;
                    let routed = loop {
                        tokio::select! {
                            _ = cancel.changed() => {
                                stop_after = true;
                                break None;
                            }
                            _ = renew.tick() => {
                                if hosting.cluster_fenced_or_draining()
                                    || pod_id(&hosting) != spec.pod_id
                                {
                                    stop_after = true;
                                    release_on_stop = pod_is_draining(&hosting)
                                        && !hosting.placement.is_fenced()
                                        && pod_id(&hosting) == spec.pod_id;
                                    break None;
                                }
                                match store_step(
                                    spec.offline.claim_generation(
                                        spec.connection,
                                        spec.generation,
                                        &spec.pod_id,
                                        POLLER_LEASE_US,
                                    ),
                                )
                                .await
                                {
                                    Ok(true) => {}
                                    Ok(false) | Err(_) => {
                                        stop_after = true;
                                        break None;
                                    }
                                }
                            }
                            routed = async {
                                route_started = true;
                                (&mut route).await
                            } => break Some(routed),
                        }
                    };
                    let routed = match routed {
                        Some(routed) => routed,
                        None if !route_started => {
                            // The route future was never polled, so the Owner
                            // saw no request; its receipt can be removed.
                            let _ = store_step(
                                spec.offline
                                    .unmark_inbound(spec.connection, &inbound.message_id),
                            )
                            .await;
                            if release_on_stop {
                                release_poll_lease(&spec).await;
                            }
                            return;
                        }
                        None => {
                            match tokio::time::timeout(Duration::from_millis(1_500), &mut route)
                                .await
                            {
                                Ok(routed) => routed,
                                Err(_) => {
                                    // A started route may have committed at the
                                    // Owner; keep the receipt rather than risk a
                                    // second dynamic decision.
                                    tracing::warn!(
                                        target: "neha::channel",
                                        event = "channel.manager.route_unsettled",
                                        space = %spec.space,
                                        connection = %spec.connection,
                                        "an in-flight channel route did not settle; its receipt is kept"
                                    );
                                    if release_on_stop {
                                        release_poll_lease(&spec).await;
                                    }
                                    return;
                                }
                            }
                        }
                    };
                    match routed {
                        Ok(()) => {
                            if let Err(error) = store_step(spec.offline.mark_inbound(
                                spec.connection,
                                &inbound.message_id,
                                "routed",
                            ))
                            .await
                            {
                                tracing::warn!(
                                    target: "neha::channel",
                                    event = "channel.manager.inbound_mark_failed",
                                    space = %spec.space,
                                    connection = %spec.connection,
                                    error = %error,
                                    "a routed channel receipt could not be finalized"
                                );
                            }
                        }
                        Err(error) => {
                            // A refused or failed request definitely did not
                            // commit, so retry it. A timeout is ambiguous: the
                            // owner may have committed before the reply was
                            // lost, so keep the receipt rather than re-judging
                            // it here; it only becomes claimable again after
                            // the stale window.
                            if route_outcome_permanent(&error) {
                                // The Space is gone or refused this message;
                                // retrying the page would loop forever. Mark
                                // the receipt so the same message is not
                                // replayed after a later page failure.
                                if let Err(mark_error) = store_step(spec.offline.mark_inbound(
                                    spec.connection,
                                    &inbound.message_id,
                                    "dropped",
                                ))
                                .await
                                {
                                    tracing::warn!(
                                        target: "neha::channel",
                                        event = "channel.manager.inbound_mark_failed",
                                        space = %spec.space,
                                        connection = %spec.connection,
                                        error = %mark_error,
                                        "a refused channel message could not be dropped"
                                    );
                                }
                                tracing::warn!(
                                    target: "neha::channel",
                                    event = "channel.manager.route_dropped",
                                    space = %spec.space,
                                    connection = %spec.connection,
                                    error = %error,
                                    "a channel message was refused permanently and dropped"
                                );
                                if stop_after {
                                    if release_on_stop {
                                        release_poll_lease(&spec).await;
                                    }
                                    return;
                                }
                                continue;
                            } else if route_outcome_unknown(&error) {
                                tracing::warn!(
                                    target: "neha::channel",
                                    event = "channel.manager.route_unknown",
                                    space = %spec.space,
                                    connection = %spec.connection,
                                    "a channel delivery outcome is unknown; its receipt is kept to avoid a second action"
                                );
                                // Do not advance the page: the messages after
                                // this one have not been attempted.
                                delivered = false;
                            } else {
                                let _ = store_step(
                                    spec.offline
                                        .unmark_inbound(spec.connection, &inbound.message_id),
                                )
                                .await;
                                delivered = false;
                                tracing::warn!(
                                    target: "neha::channel",
                                    event = "channel.manager.route_failed",
                                    space = %spec.space,
                                    connection = %spec.connection,
                                    error = %error,
                                    "an inbound channel message could not be delivered; the page is retried"
                                );
                            }
                            break;
                        }
                    }
                    if stop_after {
                        if release_on_stop {
                            release_poll_lease(&spec).await;
                        }
                        return;
                    }
                }
                if !delivered {
                    failures = failures.saturating_add(1);
                    let delay = poll_backoff(&spec, failures);
                    if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                        return;
                    }
                    continue;
                }
                if !next_cursor.is_empty() && next_cursor != spec.cursor {
                    match store_step(spec.offline.set_cursor(
                        spec.connection,
                        spec.generation,
                        &spec.pod_id,
                        &next_cursor,
                    ))
                    .await
                    {
                        Ok(true) => spec.cursor = next_cursor,
                        Ok(false) => {
                            // A re-scan replaced this token generation; this
                            // task has no claim on the new connection.
                            return;
                        }
                        Err(error) => {
                            tracing::warn!(
                                target: "neha::channel",
                                event = "channel.manager.cursor_write_failed",
                                space = %spec.space,
                                connection = %spec.connection,
                                error = %error,
                                "a channel sync cursor could not be saved; the page is retried"
                            );
                            failures = failures.saturating_add(1);
                            let delay = poll_backoff(&spec, failures);
                            if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                                return;
                            }
                        }
                    }
                }
                failures = 0;
            }
            Err(error) => match poll_failure(&error) {
                PollFailure::Stale => {
                    if let Err(error) = mark_reauth(&spec).await {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.manager.status_write_failed",
                            space = %spec.space,
                            connection = %spec.connection,
                            error = %error,
                            "a reauthorization status could not be saved"
                        );
                    }
                    return;
                }
                PollFailure::RateLimited => {
                    if !wait_with_lease(&mut spec, &mut cancel, RATE_LIMIT_PAUSE).await {
                        return;
                    }
                }
                PollFailure::Other => {
                    let delay = poll_backoff(&spec, failures);
                    failures = failures.saturating_add(1);
                    upstream_failures = upstream_failures.saturating_add(1);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.poll_failed",
                        space = %spec.space,
                        connection = %spec.connection,
                        generation = spec.generation,
                        error_kind = channel_error_kind(&error),
                        retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "a channel poll failed; retrying"
                    );
                    if upstream_failures >= UPSTREAM_ERROR_THRESHOLD
                        && !upstream_error_reported
                        && set_poll_last_error(&spec, Some(ERROR_UPSTREAM_UNREACHABLE)).await
                    {
                        upstream_error_reported = true;
                    }
                    if !wait_with_lease(&mut spec, &mut cancel, delay).await {
                        return;
                    }
                }
            },
        }
    }
}

/// Returns whether this Pod may still poll and renew its lease.
///
/// A draining Pod releases its poller lease before stopping so another Pod can
/// take over without waiting for the lease TTL to expire.
async fn poll_allowed(spec: &PollSpec) -> bool {
    let Some(hosting) = spec.hosting.upgrade() else {
        return false;
    };
    if pod_id(&hosting) != spec.pod_id {
        return false;
    }
    let fenced_or_draining = hosting.cluster_fenced_or_draining();
    let draining = pod_is_draining(&hosting);
    let may_release = !hosting.placement.is_fenced() && pod_id(&hosting) == spec.pod_id;
    drop(hosting);
    if fenced_or_draining {
        if draining && may_release {
            release_poll_lease(spec).await;
        }
        return false;
    }
    true
}

/// Waits while keeping the poller lease fresh, and reports whether to continue.
async fn wait_with_lease(
    spec: &mut PollSpec,
    cancel: &mut watch::Receiver<bool>,
    duration: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        if !poll_allowed(spec).await {
            return false;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return true;
        }
        let step = remaining.min(CLAIM_INTERVAL);
        tokio::select! {
            _ = cancel.changed() => return false,
            _ = tokio::time::sleep(step) => {}
        }
        if !poll_allowed(spec).await {
            return false;
        }
        match store_step(spec.offline.claim_generation(
            spec.connection,
            spec.generation,
            &spec.pod_id,
            POLLER_LEASE_US,
        ))
        .await
        {
            Ok(true) => {}
            Ok(false) => return false,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.lease_failed",
                    space = %spec.space,
                    connection = %spec.connection,
                    error = %error,
                    "a channel poller could not renew its lease"
                );
                return false;
            }
        }
    }
}

/// Releases one poll task's lease so another Pod can take it over.
async fn release_poll_lease(spec: &PollSpec) {
    if let Err(error) = store_step(spec.offline.release_poll(
        spec.connection,
        &spec.pod_id,
        spec.generation,
    ))
    .await
    {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.manager.lease_release_failed",
            connection = %spec.connection,
            error = %error,
            "a draining Pod could not release a channel lease"
        );
    }
}

/// How one poll failure is handled.
enum PollFailure {
    /// The token was retired; the User must scan again.
    Stale,
    /// The channel asked the caller to slow down.
    RateLimited,
    /// Anything else is retried with backoff.
    Other,
}

/// Classifies one long-poll failure.
fn poll_failure(error: &neha_channel::ChannelError) -> PollFailure {
    match error {
        neha_channel::ChannelError::StaleToken | neha_channel::ChannelError::Http(401) => {
            PollFailure::Stale
        }
        neha_channel::ChannelError::RateLimited => PollFailure::RateLimited,
        _ => PollFailure::Other,
    }
}

/// Returns a stable label for one channel failure, for logs.
fn channel_error_kind(error: &neha_channel::ChannelError) -> &'static str {
    match error {
        neha_channel::ChannelError::Config(_) => "config",
        neha_channel::ChannelError::Transport(_) => "transport",
        neha_channel::ChannelError::Timeout => "timeout",
        neha_channel::ChannelError::Protocol(_) => "protocol",
        neha_channel::ChannelError::StaleToken => "stale_token",
        neha_channel::ChannelError::RateLimited => "rate_limited",
        neha_channel::ChannelError::Http(_) => "http",
        neha_channel::ChannelError::TooLarge => "too_large",
        neha_channel::ChannelError::MediaDecrypt => "media_decrypt",
    }
}

/// Adds ±20% jitter to one backoff step.
fn jitter(seconds: u64) -> Duration {
    // A cheap, allocation-free spread derived from the clock: the retry
    // cadence must not synchronize every Pod's reconnect.
    let spread = (now_micros().unsigned_abs() % 401) as f64 / 1_000.0;
    let factor = 0.8 + spread;
    let millis = (seconds as f64 * 1_000.0 * factor).max(0.0);
    Duration::from_millis(u64::try_from(millis as u128).unwrap_or(u64::MAX))
}

/// Returns the long-poll timeout to ask for after one response.
///
/// The server's suggestion is clamped between the default and [`MAX_LONGPOLL_MS`]
/// so a stale or hostile server cannot hold the client's request open
/// indefinitely or force a busy loop.
fn longpoll_timeout_ms(suggested: Option<u64>) -> u64 {
    suggested
        .unwrap_or(DEFAULT_LONGPOLL_MS)
        .clamp(DEFAULT_LONGPOLL_MS, MAX_LONGPOLL_MS)
        + LONGPOLL_SLACK_MS
}

/// Returns whether one stored connection should be polled now.
fn pollable(status: &str, paused_until: Option<i64>, now: i64) -> bool {
    match status {
        STATUS_ACTIVE => true,
        STATUS_PAUSED => paused_until.is_none_or(|until| until <= now),
        _ => false,
    }
}

/// Converts one protocol message to the shape the Space routes.
///
/// A message without a context token cannot be answered, so it is dropped
/// instead of being routed into a Chat the Space could never reply to.
fn inbound_from_message(connection: Id, message: InboundMessage) -> Option<ChannelInbound> {
    let context_token = message.context_token.filter(|token| !token.is_empty())?;
    Some(ChannelInbound {
        connection,
        sender_id: message.sender_id,
        message_id: message.external_message_id,
        text: message.text,
        files: message.files.into_iter().map(inbound_file).collect(),
        quoted_text: message.quoted_text,
        context_token,
        received_at_ms: i64::try_from(message.received_at_ms).unwrap_or(i64::MAX),
        callback: message.callback.map(|cb| ChannelCallback {
            callback_query_id: cb.callback_query_id,
            data: cb.data,
            external_message_id: cb.external_message_id,
        }),
        language_code: message.language_code,
    })
}

/// Converts one protocol attachment to the Space's inbound File shape.
fn inbound_file(media: neha_channel::InboundMedia) -> InboundFile {
    InboundFile {
        kind: media_kind_label(media.kind).to_owned(),
        name: media.name,
        url: media.url,
        key: media.aes_key,
        size: media.plain_size,
        duration_secs: media.duration_secs,
    }
}

/// Returns the stored label of one media kind.
fn media_kind_label(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => "image",
        MediaKind::Voice => "voice",
        MediaKind::File => "file",
        MediaKind::Video => "video",
    }
}

/// Records that the token was retired, unless a newer login replaced it.
async fn mark_reauth(spec: &PollSpec) -> Result<(), String> {
    let Some(hosting) = spec.hosting.upgrade() else {
        let _ = store_step(spec.offline.set_status(
            spec.connection,
            spec.generation,
            STATUS_REAUTH_REQUIRED,
            Some(ERROR_STALE_TOKEN),
            None,
        ))
        .await?;
        return Ok(());
    };
    mark_reauth_for(
        &hosting,
        spec.space,
        spec.connection,
        spec.generation,
        &spec.offline,
    )
    .await
}

async fn mark_reauth_for(
    hosting: &Arc<DeploymentRuntime>,
    space: Id,
    connection: Id,
    generation: i64,
    offline: &OfflineSpace,
) -> Result<(), String> {
    let written = store_step(offline.set_status(
        connection,
        generation,
        STATUS_REAUTH_REQUIRED,
        Some(ERROR_STALE_TOKEN),
        None,
    ))
    .await?;
    if !written {
        return Ok(());
    }
    // The open runtime keeps its own readable copy for outbound delivery; the
    // database write alone would leave it delivering a token WeChat retired.
    let server = hosting
        .spaces
        .read()
        .await
        .get(&space)
        .map(|runtime| std::sync::Arc::clone(&runtime.server));
    if let Some(server) = server {
        server
            .channels
            .sync_reauthorization_in_memory(connection, generation, ERROR_STALE_TOKEN);
    }
    Ok(())
}

/// Pauses one connection that cannot currently deliver.
async fn pause_connection(spec: &PollSpec, reason: &str) -> Result<(), String> {
    let Some(hosting) = spec.hosting.upgrade() else {
        let until = now_micros().saturating_add(CLIENT_PAUSE_US);
        let _ = store_step(spec.offline.set_status(
            spec.connection,
            spec.generation,
            STATUS_PAUSED,
            Some(reason),
            Some(until),
        ))
        .await?;
        return Ok(());
    };
    pause_connection_for(
        &hosting,
        spec.space,
        spec.connection,
        spec.generation,
        &spec.offline,
        reason,
    )
    .await
}

async fn pause_connection_for(
    hosting: &Arc<DeploymentRuntime>,
    space: Id,
    connection: Id,
    generation: i64,
    offline: &OfflineSpace,
    reason: &str,
) -> Result<(), String> {
    let until = now_micros().saturating_add(CLIENT_PAUSE_US);
    let written = store_step(offline.set_status(
        connection,
        generation,
        STATUS_PAUSED,
        Some(reason),
        Some(until),
    ))
    .await?;
    if !written {
        return Ok(());
    }
    let server = hosting
        .spaces
        .read()
        .await
        .get(&space)
        .map(|runtime| std::sync::Arc::clone(&runtime.server));
    if let Some(server) = server {
        server
            .channels
            .sync_paused_in_memory(connection, generation, reason, until);
    }
    Ok(())
}

/// Writes or clears `last_error` for an active polled connection and mirrors
/// the update into any open Space runtime on this Pod.
async fn set_poll_last_error(spec: &PollSpec, last_error: Option<&str>) -> bool {
    let Ok(true) = store_step(spec.offline.set_last_error(
        spec.connection,
        spec.generation,
        &spec.pod_id,
        last_error,
    ))
    .await
    else {
        return false;
    };
    if let Some(hosting) = spec.hosting.upgrade() {
        let server = hosting
            .spaces
            .read()
            .await
            .get(&spec.space)
            .map(|runtime| std::sync::Arc::clone(&runtime.server));
        if let Some(server) = server {
            server
                .channels
                .sync_last_error_in_memory(spec.connection, spec.generation, last_error);
        }
    }
    true
}

/// Mirrors a durable `paused -> active` resume into an open Space runtime on
/// this Pod so `GET /api/channels` reflects recovery without waiting for a
/// separate cache reload.
async fn sync_resumed_open_space(
    hosting: &Arc<DeploymentRuntime>,
    space: Id,
    connection: Id,
    generation: i64,
) {
    let server = hosting
        .spaces
        .read()
        .await
        .get(&space)
        .map(|runtime| std::sync::Arc::clone(&runtime.server));
    if let Some(server) = server {
        server
            .channels
            .sync_resumed_in_memory(connection, generation);
    }
}

/// Returns whether a route error leaves the Owner's commit unknown.
fn route_outcome_unknown(error: &HostingError) -> bool {
    matches!(error, HostingError::ChannelUnknown)
}

/// Returns whether retrying the same message can never succeed.
fn route_outcome_permanent(error: &HostingError) -> bool {
    matches!(
        error,
        HostingError::ChannelRejected(_) | HostingError::NotFound(_)
    )
}

/// Returns whether this Pod is draining: it stopped opening Spaces or the
/// deployment is shutting down.
fn pod_is_draining(hosting: &DeploymentRuntime) -> bool {
    hosting.placement.is_node_draining() || hosting.cp.is_shutting_down()
}

/// Returns the Pod ids that currently own Cluster Spaces, and the database
/// clock their poller leases are judged by.
///
/// The election key is the `pod_id` UUID text, the exact domain [`pod_id`]
/// writes onto a claimed connection; a `pod_addr` (`IP:port`) could never match
/// it. The database clock is returned so lease expiry is never decided with a
/// Pod's local clock.
pub(crate) async fn cluster_pods(hosting: &Arc<DeploymentRuntime>) -> (Vec<String>, Option<i64>) {
    backend::cluster_pods(hosting).await
}

/// Returns this connection's highest-scoring live Pod.
fn rendezvous_winner(connection: Id, pods: &[String]) -> Option<&str> {
    let text = connection.to_string();
    pods.iter()
        .max_by_key(|pod| {
            let mut hasher = Sha1::new();
            hasher.update(text.as_bytes());
            hasher.update(b"\0");
            hasher.update(pod.as_bytes());
            let digest = hasher.finalize();
            u64::from_be_bytes(digest[..8].try_into().unwrap_or([0; 8]))
        })
        .map(String::as_str)
}

/// Returns whether this Pod should poll one connection now.
///
/// The database lease still arbitrates; the rendezvous only keeps every Pod
/// from racing for a fresh connection another live Pod should own. A live lease
/// held by another Pod is never stolen, and its expiry is judged with the
/// database clock. An expired lease admits any live Pod, so a live-but-stuck
/// preferred Pod cannot starve a takeover.
pub(crate) fn this_pod_polls(
    pod_id: &str,
    pods: &[String],
    connection: Id,
    row: &neha_record_sql::store::StoredChannelConnection,
    db_now: Option<i64>,
) -> bool {
    this_pod_polls_lease(
        pod_id,
        pods,
        connection,
        row.poller_pod_id.as_deref(),
        row.poller_lease_until,
        db_now,
    )
}

/// Returns whether this Pod should poll one connection from its lease fields.
pub(crate) fn this_pod_polls_lease(
    pod_id: &str,
    pods: &[String],
    connection: Id,
    poller_pod_id: Option<&str>,
    poller_lease_until: Option<i64>,
    db_now: Option<i64>,
) -> bool {
    if poller_pod_id == Some(pod_id) {
        // This Pod already owns the database lease; renewing it is its job.
        return true;
    }
    match (poller_pod_id, poller_lease_until) {
        // A lease that recorded no expiry can never be renewed, so any live Pod
        // may claim it; the claiming UPDATE still arbitrates.
        (Some(_), None) => true,
        (Some(_), Some(until)) => match db_now {
            Some(now) if until <= now => true,
            // Without the database clock, a lease others may still hold stays
            // untouched: a Pod never trusts its own clock to steal it.
            Some(_) | None => false,
        },
        // A connection no Pod has claimed goes to the rendezvous winner first,
        // so a fresh connection does not make every Pod race the database.
        (None, _) => rendezvous_winner(connection, pods).is_none_or(|winner| winner == pod_id),
    }
}

/// Returns the poller identity this Pod writes on a claimed connection.
fn pod_id(hosting: &DeploymentRuntime) -> String {
    crate::runtime::cluster::node_pod_id(hosting)
        .map_or_else(|| "local".to_owned(), |id| id.to_string())
}

impl DeploymentRuntime {
    /// Delivers one inbound message to the runtime that owns its Space.
    ///
    /// Local and cold Spaces open on this Pod; a remote Owner receives the
    /// message over the signed internal route instead. The poller never opens
    /// an arbitrary remote Space: it forwards only to the Owner the deployment
    /// directory names.
    pub(crate) async fn route_channel_inbound(
        self: &Arc<Self>,
        space: Id,
        inbound: ChannelInbound,
    ) -> Result<(), HostingError> {
        if !self.placement.hosts_spaces() {
            return Err(HostingError::OwnerMoved);
        }
        // Never route a message without a known local Space pool: another
        // pool's Pod IPs are not reachable from this cluster, and a missing
        // Host row must not fall back to this Pod's own address map.
        let pool = self.required_space_compute_pool(space).await?;
        if !self.compute_pool_is_local(&pool) {
            return Err(HostingError::OwnerMoved);
        }
        self.route_inbound(space, inbound).await
    }

    /// Resolves one Host Account to its Space-local Account.
    ///
    /// Channel rows key on the Space-local User, while freeze and leave name a
    /// Host Account. An open runtime answers from its identity store; a cold
    /// Space answers from the Record directory projection.
    pub(crate) async fn local_space_user(
        &self,
        space: Id,
        host_user: Id,
    ) -> Result<Option<Id>, HostingError> {
        let subject = self.cp.subject(space, host_user);
        // Do not skip an open runtime merely because a reconcile holds the map;
        // a skipped identity lookup falls back to a directory that may not name
        // this Account. Drop the map guard before awaiting the identity read.
        let runtime = {
            let spaces = self.spaces.read().await;
            spaces.get(&space).cloned()
        };
        if let Some(runtime) = runtime
            && let Ok(Some(account)) = runtime
                .server
                .identity
                .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
                .await
        {
            return Ok(Some(account.id));
        }
        match self.cp.space_backend.read_directory(space).await {
            Ok(directory) => Ok(directory.accounts.get(&subject).copied()),
            // No local directory means no channel row can be addressed by a
            // Space-local User; other failures must keep the caller retrying.
            Err(neha_space::space_backend::SpaceBackendError::DirectoryUnavailable) => Ok(None),
            Err(error) => Err(HostingError::Message(format!(
                "the Space directory could not be read: {error}"
            ))),
        }
    }

    /// Ends every channel connection of one Space and removes its credentials.
    pub(crate) async fn disable_space_channels(&self, space: Id) -> Result<(), HostingError> {
        // The lock is entered normally: `try_lock` silently skipped an open
        // Space whenever a reconciliation held the map, leaving its in-memory
        // token live after the database row was revoked.
        let runtime = self.spaces.read().await.get(&space).cloned();
        if let Some(runtime) = runtime {
            runtime
                .server
                .channels
                .ensure_loaded()
                .await
                .map_err(|error| {
                    HostingError::Message(format!(
                        "the Space's channel connections could not be read: {error}"
                    ))
                })?;
            let mut users = runtime
                .server
                .channels
                .connections()
                .into_iter()
                .map(|connection| connection.user_id)
                .collect::<Vec<_>>();
            users.sort_unstable();
            users.dedup();
            for user in users {
                runtime
                    .server
                    .channels
                    .disable_user(user)
                    .await
                    .map_err(|error| {
                        HostingError::Message(format!(
                            "the Space's channel connection could not be disabled: {error}"
                        ))
                    })?;
            }
            return Ok(());
        }
        let offline = self.offline_space(space).await?;
        let rows = offline.connections().await.map_err(HostingError::Message)?;
        for row in rows {
            offline
                .delete_connection_with_secret(row.id)
                .await
                .map_err(HostingError::Message)?;
        }
        Ok(())
    }

    /// Ends one User's channel connection in one Space after a freeze or a
    /// Membership departure, and removes the credentials it held.
    pub(crate) async fn disable_user_channels(
        &self,
        space: Id,
        host_user: Id,
    ) -> Result<(), HostingError> {
        let Some(user) = self.local_space_user(space, host_user).await? else {
            return Ok(());
        };
        // Enter the map lock normally: a frozen Account's live token must be
        // revoked in the open Space as well as in the Record.
        let runtime = self.spaces.read().await.get(&space).cloned();
        if let Some(runtime) = runtime {
            runtime
                .server
                .channels
                .disable_user(user)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Ok(());
        }
        let offline = self.offline_space(space).await?;
        let rows = offline.connections().await.map_err(HostingError::Message)?;
        for row in rows.iter().filter(|row| row.user_id == user) {
            offline
                .delete_connection_with_secret(row.id)
                .await
                .map_err(HostingError::Message)?;
        }
        Ok(())
    }

    /// Delivers one message to a Space runtime on this Pod, opening it first
    /// when this Pod owns it.
    pub(crate) async fn deliver_channel_inbound_local(
        self: &Arc<Self>,
        space: Id,
        inbound: ChannelInbound,
    ) -> Result<(), HostingError> {
        tokio::time::timeout(
            INBOUND_DELIVERY_TIMEOUT,
            self.deliver_channel_inbound_local_inner(space, inbound),
        )
        .await
        .map_err(|_| HostingError::ChannelUnknown)?
    }

    /// Runs the local delivery under the shared inbound delivery bound.
    ///
    /// A timed-out delivery is ambiguous: the Space may have committed before
    /// the future was dropped, so it surfaces as [`HostingError::ChannelUnknown`]
    /// and the caller keeps the receipt instead of retrying it immediately.
    async fn deliver_channel_inbound_local_inner(
        self: &Arc<Self>,
        space: Id,
        inbound: ChannelInbound,
    ) -> Result<(), HostingError> {
        let mut runtime = self.spaces.read().await.get(&space).cloned();
        // A runtime whose store failed or whose lease moved ownership is dead
        // even while it lingers in the serving map. Drop this reference and
        // take the normal wake path, whose `open_runtime` evicts the dead
        // runtime and builds a fresh one. A draining runtime stays on its
        // normal path: its in-flight delivery is still allowed to settle.
        if runtime.as_ref().is_some_and(|runtime| {
            !runtime.is_draining_store_closed() && runtime.is_closed_or_lost_ownership()
        }) {
            runtime = None;
        }
        if runtime.is_none() {
            match self.wake_space_local(space).await {
                Ok(()) => {}
                Err(HostingError::OwnerMoved) => {
                    if self.forward_to_remote_owner(space, &inbound).await? {
                        return Ok(());
                    }
                    return Err(HostingError::OwnerMoved);
                }
                Err(error) => return Err(error),
            }
            runtime = self.spaces.read().await.get(&space).cloned();
        }
        let Some(runtime) = runtime else {
            return Err(HostingError::Unavailable(
                "the Space Owner has no open runtime".to_owned(),
            ));
        };
        if !runtime.is_draining_store_closed() && runtime.is_closed_or_lost_ownership() {
            // The wake path did not replace the dead runtime (the Space is
            // deleted or inactive). Do not deliver to a closed store.
            return Err(HostingError::Unavailable(
                "the Space runtime is closed and could not be reopened".to_owned(),
            ));
        }
        neha_space::server::channel_inbound::handle(&runtime.server, inbound)
            .await
            .map_err(|error| HostingError::Message(error.to_string()))
    }

    /// Opens one Space's Record without a runtime.
    pub(crate) async fn offline_space(&self, space: Id) -> Result<Arc<OfflineSpace>, HostingError> {
        let backend = self
            .offline_backend(space)
            .await
            .map_err(HostingError::Message)?;
        OfflineSpace::open_with_kek(backend, self.cp.proxy.deployment(), self.kek.clone())
            .await
            .map(Arc::new)
            .map_err(HostingError::Message)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    use neha::id::Id;
    use neha_record_sql::store::InboundClaim;
    use neha_space::config::Storage;
    use tokio::sync::watch;
    use tokio::task::JoinHandle;

    use super::{Manager, PollSpec, PollTask};
    use crate::runtime::Hosting;
    use neha_host::store::{HostStore, SpaceStatus};
    use neha_host::types::Config;

    /// A loopback iLink that keeps offering one message with a fixed cursor
    /// until the test flips `serve_message`.
    struct StaleInboundIlink {
        updates: AtomicU64,
        serve_message: AtomicBool,
        release_second: tokio::sync::Notify,
    }

    impl Default for StaleInboundIlink {
        fn default() -> Self {
            Self {
                updates: AtomicU64::new(0),
                serve_message: AtomicBool::new(false),
                release_second: tokio::sync::Notify::new(),
            }
        }
    }

    async fn stale_inbound_ilink(
        axum::extract::State(state): axum::extract::State<Arc<StaleInboundIlink>>,
        request: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse as _;

        let path = request.uri().path().to_owned();
        let _ = axum::body::to_bytes(request.into_body(), 1024 * 1024).await;
        match path.as_str() {
            "/ilink/bot/getupdates" => {
                let arrival = state.updates.fetch_add(1, Ordering::SeqCst) + 1;
                if arrival == 2 {
                    // Let the test inspect the pending first retry before the
                    // second response hands the now-stale claim back.
                    state.release_second.notified().await;
                }
                let messages = if state.serve_message.load(Ordering::SeqCst) {
                    vec![serde_json::json!({
                        "seq": 1,
                        "message_id": "message-stale",
                        "from_user_id": "wx-user",
                        "message_type": 1,
                        "context_token": "context-stale",
                        "create_time_ms": 1_700_000_000_000_u64,
                        "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
                    })]
                } else {
                    Vec::new()
                };
                axum::Json(serde_json::json!({
                    "ret": 0,
                    "msgs": messages,
                    "get_updates_buf": "cursor-1",
                    "longpolling_timeout_ms": 100,
                }))
                .into_response()
            }
            "/ilink/bot/getconfig" => axum::Json(serde_json::json!({
                "ret": 0,
                "typing_ticket": "mock-typing-ticket",
            }))
            .into_response(),
            "/ilink/bot/sendtyping" | "/ilink/bot/sendmessage" => {
                axum::Json(serde_json::json!({"ret": 0})).into_response()
            }
            _ => axum::http::StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn receipt_action(db: &mut sqlx::SqliteConnection, message_id: &str) -> Option<String> {
        sqlx::query_scalar::<_, String>(
            "SELECT action FROM channel_inbound_messages WHERE message_id = ?",
        )
        .bind(message_id)
        .fetch_optional(db)
        .await
        .expect("the receipt lookup")
    }

    /// A poll task that records the cancel signal and then finishes after a
    /// short in-flight tail.
    fn cancellable_task(
        finished: Arc<AtomicBool>,
        tail: Duration,
    ) -> (watch::Sender<bool>, JoinHandle<()>) {
        let (cancel, mut cancelled) = watch::channel(false);
        let task = tokio::spawn(async move {
            let _ = cancelled.changed().await;
            if !tail.is_zero() {
                tokio::time::sleep(tail).await;
            }
            finished.store(true, Ordering::SeqCst);
        });
        (cancel, task)
    }

    /// A draining manager stops every poll task before reading connections, and
    /// a task already finishing one delivery gets its bounded grace instead of
    /// an immediate abort that could leave a receipt `inflight`.
    #[tokio::test]
    async fn a_draining_manager_stops_poll_tasks_without_aborting_in_flight_work() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let finished = Arc::new(AtomicBool::new(false));
        let (cancel, task) = cancellable_task(Arc::clone(&finished), Duration::from_millis(50));
        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.tasks.insert(
            (Id::new(), Id::new()),
            PollTask {
                generation: 1,
                pod_id: "local".to_owned(),
                cancel,
                task,
            },
        );

        hosting.cp.begin_shutdown();
        manager
            .reconcile(&hosting)
            .await
            .expect("the draining reconcile succeeds");
        assert!(manager.tasks.is_empty(), "the poll task was stopped");
        assert!(
            finished.load(Ordering::SeqCst),
            "the poll task finished inside its grace instead of being aborted"
        );
    }

    /// A Host polls only the channel connections of Spaces in its own compute
    /// pool: another pool's Spaces keep their homes and connections untouched.
    #[tokio::test]
    async fn channel_reconcile_only_polls_spaces_in_this_hosts_compute_pool() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.example.com".to_owned(),
                origin: "https://neha.example.com".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 10)
            .await
            .expect("the Owner Account");
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.compute_pool = "pool-a".to_owned();
            runtime.compute_pools = vec!["pool-a".to_owned()];
        });
        let space_a = hosting
            .create_space(&owner, "Pool A", None)
            .await
            .expect("a pool-a Space");
        // Release the open runtime and make the Space non-active so the next
        // create does not try to sync this fixture's empty offline backend.
        hosting.stop_space_runtime(space_a.id).await;
        hosting
            .cp
            .spaces()
            .set_space_status(space_a.id, SpaceStatus::Disabled)
            .await
            .expect("the pool-a Space is disabled for the fixture");
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.compute_pool = "pool-b".to_owned();
            runtime.compute_pools = vec!["pool-b".to_owned()];
        });
        let space_b = hosting
            .create_space(&owner, "Pool B", None)
            .await
            .expect("a pool-b Space");
        assert_eq!(space_a.compute_pool, "pool-a");
        assert_eq!(space_b.compute_pool, "pool-b");
        hosting.stop_space_runtime(space_b.id).await;
        hosting
            .cp
            .spaces()
            .set_space_status(space_a.id, SpaceStatus::Active)
            .await
            .expect("the pool-a Space is active again");
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.compute_pool = "pool-a".to_owned();
        });
        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager
            .reconcile(&hosting)
            .await
            .expect("the reconcile succeeds");
        let tracked = manager.offline.keys().copied().collect::<HashSet<_>>();
        assert_eq!(
            tracked,
            HashSet::from([space_a.id]),
            "only pool-a Spaces are polled from this Host"
        );
    }

    #[tokio::test]
    async fn a_poll_task_is_stale_when_either_generation_or_pod_identity_changes() {
        let (cancel, task) = cancellable_task(Arc::new(AtomicBool::new(false)), Duration::ZERO);
        let poll = PollTask {
            generation: 7,
            pod_id: "old-pod".to_owned(),
            cancel,
            task,
        };
        assert!(super::poll_task_matches(&poll, 7, "old-pod"));
        assert!(!super::poll_task_matches(&poll, 8, "old-pod"));
        assert!(
            !super::poll_task_matches(&poll, 7, "new-pod"),
            "the same generation under a rejoined Pod identity is stale"
        );
    }

    #[tokio::test]
    async fn a_running_poll_task_keeps_its_connection_without_re_reading_the_sealed_token() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "channel-running", "Channel Space", owner.id)
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");

        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state.users.keys().next().expect("the Space has a User")
        };
        let connection = Id::new();
        let now = neha_space::channel::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@external.example".to_owned(),
                external_user_id: "user@external.example".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: String::new(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: "active".to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("the connection is seeded");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;

        let (cancel, task) = cancellable_task(Arc::new(AtomicBool::new(false)), Duration::ZERO);
        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.tasks.insert(
            (space.id, connection),
            PollTask {
                generation: 1,
                pod_id: "local".to_owned(),
                cancel,
                task,
            },
        );
        manager
            .reconcile(&hosting)
            .await
            .expect("the reconcile succeeds");
        assert!(
            manager.tasks.contains_key(&(space.id, connection)),
            "a running poller with a matching generation keeps polling without re-opening its absent token"
        );
        if let Some(poll) = manager.tasks.remove(&(space.id, connection)) {
            let _ = poll.cancel.send(true);
            let _ = poll.task.await;
        }
    }

    #[tokio::test]
    async fn a_transient_connection_read_failure_keeps_the_spaces_poll_task() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.example.com".to_owned(),
                origin: "https://neha.example.com".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 10)
            .await
            .expect("the Owner Account");
        let space = hosting
            .create_space(&owner, "Channel Space", None)
            .await
            .expect("a Space");
        hosting.stop_space_runtime(space.id).await;

        // The Space opens, but reading its auxiliary channel table fails like
        // a transient database error would.
        let db_path = hosting.space_path(space.id).join("db").join("neha.sqlite3");
        use sqlx::Connection as _;
        let mut conn = sqlx::SqliteConnection::connect_with(
            &sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
        )
        .await
        .expect("a direct database connection");
        sqlx::query("ALTER TABLE channel_connections RENAME COLUMN base_url TO broken_base_url")
            .execute(&mut conn)
            .await
            .expect("the channel table is broken for the failure");
        conn.close().await.expect("the direct connection closes");

        let finished = Arc::new(AtomicBool::new(false));
        let (cancel, task) = cancellable_task(Arc::clone(&finished), Duration::ZERO);
        let connection = Id::new();
        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.tasks.insert(
            (space.id, connection),
            PollTask {
                generation: 1,
                pod_id: "local".to_owned(),
                cancel,
                task,
            },
        );

        manager
            .reconcile(&hosting)
            .await
            .expect("a Space whose connections cannot be read is skipped");
        assert!(
            manager.tasks.contains_key(&(space.id, connection)),
            "a transient read failure keeps the running poll task"
        );
        assert!(
            !finished.load(Ordering::SeqCst),
            "the poll task was not stopped"
        );
    }

    #[test]
    fn a_longpoll_suggestion_is_clamped_to_a_bounded_window() {
        assert_eq!(super::longpoll_timeout_ms(None), 35_000 + 15_000);
        assert_eq!(super::longpoll_timeout_ms(Some(1)), 35_000 + 15_000);
        assert_eq!(super::longpoll_timeout_ms(Some(45_000)), 45_000 + 15_000);
        assert_eq!(super::longpoll_timeout_ms(Some(u64::MAX)), 60_000 + 15_000);
    }

    #[tokio::test]
    async fn local_delivery_reopens_a_closed_cached_runtime() {
        use neha::record::{Author, EventDraft, EventKind};

        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "channel-reopen", "Channel Space", owner.id)
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");

        // Seed an active channel connection for one User, then reopen
        // once so the Space's Channels cache loads the connection.
        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state
                .users
                .keys()
                .next()
                .expect("the Space has an Owner user")
        };
        let connection = Id::new();
        let now = neha_space::channel::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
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
            })
            .await
            .expect("the connection is seeded");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;
        let dead = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space reopens");
        assert!(
            dead.server.channels.connection(connection).is_some(),
            "the reopened runtime loaded the channel connection"
        );

        // A fatal projection failure closes the cached runtime while it stays
        // in the serving map until the next open evicts it.
        neha_space::server::test_support::fail_after_apply_for_test(&dead.server);
        neha_space::server::test_support::append_for_test(
            &dead.server,
            neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "fatal-projection".to_owned(),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(Id::new()),
                    serde_json::json!({}),
                )],
            ),
        )
        .await
        .expect_err("the injected fatal failure closes the runtime");
        assert!(dead.is_closed_or_lost_ownership());
        assert!(!dead.is_draining_store_closed());
        // Only the serving map holds the dead runtime; delivery must evict it
        // and open a fresh runtime instead of reusing the closed one.
        let old = Arc::downgrade(&dead);
        drop(dead);

        hosting
            .deliver_channel_inbound_local(
                space.id,
                neha_space::channel::ChannelInbound {
                    connection,
                    sender_id: "user@external.example".to_owned(),
                    message_id: "message-recovered".to_owned(),
                    text: Some("hello".to_owned()),
                    files: Vec::new(),
                    quoted_text: None,
                    context_token: "context-recovered".to_owned(),
                    received_at_ms: 1_700_000_000_000,
                    callback: None,
                    language_code: None,
                },
            )
            .await
            .expect("the reopened Space receives the inbound message");

        let current = hosting
            .spaces
            .read()
            .await
            .get(&space.id)
            .cloned()
            .expect("a live runtime is cached");
        assert!(
            old.upgrade().is_none(),
            "the dead cached runtime was evicted and torn down"
        );
        assert!(!current.is_closed_or_lost_ownership());
        assert_eq!(
            current
                .server
                .channels
                .connection(connection)
                .expect("the connection is cached in the reopened runtime")
                .last_context_token,
            "context-recovered"
        );
    }

    /// A live `inflight` receipt makes `run_poll` retry the page without
    /// advancing `sync_cursor`, so the message is not lost. Once the stale
    /// window passes the poller takes the claim over and delivers it.
    #[tokio::test]
    async fn run_poll_keeps_the_cursor_for_a_live_inflight_receipt_until_takeover() {
        use sqlx::Connection as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a mock iLink listener");
        let base_url = format!("http://{}", listener.local_addr().expect("an address"));
        let ilink = Arc::new(StaleInboundIlink::default());
        ilink.serve_message.store(true, Ordering::SeqCst);
        let router = axum::Router::new()
            .fallback(stale_inbound_ilink)
            .with_state(Arc::clone(&ilink));
        let mock = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "channel-stale", "Channel Space", owner.id)
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");

        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state
                .users
                .keys()
                .next()
                .expect("the Space has an Owner user")
        };
        let connection = Id::new();
        let now = neha_space::channel::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@external.example".to_owned(),
                external_user_id: "wx-user".to_owned(),
                base_url: base_url.clone(),
                sync_cursor: "cursor-0".to_owned(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: "active".to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("the connection is seeded");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;

        // An earlier poller recorded the receipt and died 60 seconds ago,
        // inside the 180-second stale window.
        let offline = hosting
            .offline_space(space.id)
            .await
            .expect("the offline channel state");
        assert_eq!(
            offline
                .begin_inbound(connection, "message-stale")
                .await
                .unwrap(),
            InboundClaim::Claimed
        );
        let db_path = hosting.space_path(space.id).join("db").join("neha.sqlite3");
        let mut db = sqlx::SqliteConnection::connect_with(
            &sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&db_path)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await
        .expect("a direct database connection");
        sqlx::query(
            "UPDATE channel_inbound_messages SET created_at = created_at - ? \
             WHERE message_id = ?",
        )
        .bind(60_000_000_i64)
        .bind("message-stale")
        .execute(&mut db)
        .await
        .expect("the receipt is 60 seconds old");

        let (cancel, cancel_rx) = watch::channel(false);
        let spec = PollSpec {
            space: space.id,
            connection,
            kind: neha_channel::ChannelKind::Weixin,
            generation: 1,
            external_user_id: "user@external.example".to_owned(),
            base_url,
            token: "mock-bot-token".to_owned(),
            cursor: "cursor-0".to_owned(),
            has_last_error: false,
            offline: Arc::clone(&offline),
            security: hosting.cp.policy.security.clone(),
            hosting: Arc::downgrade(&hosting),
            pod_id: "local".to_owned(),
            backoff_override: Some(Duration::from_millis(20)),
        };
        let task = tokio::spawn(super::run_poll(spec, cancel_rx));

        // One page plus the backoff retry: the live receipt stays pending and
        // the cursor must not advance past the undelivered message.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while ilink.updates.load(Ordering::SeqCst) < 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the poller retried the pending page; updates={}",
                ilink.updates.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            offline
                .connection(connection)
                .await
                .unwrap()
                .expect("the connection row")
                .sync_cursor,
            "cursor-0",
            "the cursor must not advance past a live inflight receipt"
        );
        assert_eq!(
            receipt_action(&mut db, "message-stale").await.as_deref(),
            Some("inflight"),
            "the live receipt stays pending"
        );

        // Age the receipt past the stale window instead of sleeping 180s.
        sqlx::query(
            "UPDATE channel_inbound_messages SET created_at = created_at - ? \
             WHERE message_id = ?",
        )
        .bind(neha_record_sql::store::channel::CHANNEL_INBOUND_STALE_US)
        .bind("message-stale")
        .execute(&mut db)
        .await
        .expect("the receipt is stale");
        ilink.release_second.notify_one();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let cursor = offline
                .connection(connection)
                .await
                .unwrap()
                .expect("the connection row")
                .sync_cursor;
            if cursor == "cursor-1" {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the stale claim was taken over and delivered; cursor={cursor}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ilink.serve_message.store(false, Ordering::SeqCst);
        let _ = cancel.send(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the poll task stops on cancel")
            .expect("the poll task finishes");
        assert_eq!(
            receipt_action(&mut db, "message-stale").await.as_deref(),
            Some("routed"),
            "the taken-over message was delivered and finalized"
        );
        db.close().await.expect("the direct connection closes");
        mock.abort();
    }

    #[cfg(feature = "postgres")]
    mod postgres_tests {
        use super::*;

        #[tokio::test]
        async fn a_rejoined_pod_identity_invalidates_the_old_generation_poller() {
            let Some(url) = neha_record_sql::postgres::test_database_url() else {
                eprintln!(
                    "skipping PostgreSQL channel identity test: NEHA_TEST_DATABASE_URL is not set"
                );
                return;
            };
            let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
            let old = neha_record_sql::postgres::cluster::ClusterNode::start(
                neha_record_sql::postgres::heartbeat_pool_from(&pool)
                    .await
                    .unwrap(),
                "127.0.0.1:7337".to_owned(),
                "default",
            )
            .await
            .unwrap();
            let directory = tempfile::tempdir().expect("a temporary directory");
            let store = HostStore::open(directory.path())
                .await
                .expect("the Host store");
            let mut hosting = Hosting::for_test(
                Config {
                    root: directory.path().to_path_buf(),
                    storage: Storage::Local,
                    domain: "localhost".to_owned(),
                    origin: "http://localhost".to_owned(),
                    external_origin: None,
                    ui: None,
                    multi_space: false,
                    worker_config: None,
                    mailer: None,
                },
                store,
            );
            crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
                runtime.install_cluster_node_for_test(Arc::clone(&old));
            });
            let offline = hosting.offline_space(Id::new()).await.unwrap();
            let mut spec = PollSpec {
                space: Id::new(),
                connection: Id::new(),
                kind: neha_channel::ChannelKind::Weixin,
                generation: 1,
                external_user_id: "user@external.example".to_owned(),
                base_url: String::new(),
                token: String::new(),
                cursor: String::new(),
                has_last_error: false,
                offline,
                security: hosting.cp.policy.security.clone(),
                hosting: Arc::downgrade(&hosting),
                pod_id: old.pod_id().to_string(),
                backoff_override: None,
            };
            assert!(
                crate::channel::poll_allowed(&spec).await,
                "the current Pod identity may poll"
            );
            old.expire_watchdog_for_test();
            assert!(
                !crate::channel::poll_allowed(&spec).await,
                "a fenced identity may not poll"
            );
            let next = neha_record_sql::postgres::cluster::ClusterNode::start(
                neha_record_sql::postgres::heartbeat_pool_from(&pool)
                    .await
                    .unwrap(),
                "127.0.0.1:7338".to_owned(),
                "default",
            )
            .await
            .unwrap();
            assert!(hosting.placement.replace_cluster_node(Arc::clone(&next)));
            assert!(
                !crate::channel::poll_allowed(&spec).await,
                "the previous generation stays invalid after a new identity is published"
            );
            spec.pod_id = next.pod_id().to_string();
            assert!(
                crate::channel::poll_allowed(&spec).await,
                "the newly published identity may poll"
            );
            drop(hosting);
            drop(next);
            drop(old);
            pool.close().await;
            neha_record_sql::postgres::drop_test_schema(&url, &schema)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn reconcile_pauses_missing_master_key_without_flicker_and_auto_recovers() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "channel-missing-key", "Channel Space", owner.id)
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");
        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state.users.keys().next().expect("the Space has a User")
        };
        let connection = Id::new();
        let secret_name = neha_space::channel::secret_name_for("weixin", connection);
        neha_space::server::test_support::secrets_for_test(&runtime.server)
            .store_named_secret(&secret_name, b"wx-token-123")
            .await
            .expect("stored secret");
        let now = super::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@im.bot".to_owned(),
                external_user_id: "user@im.wechat".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: String::new(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: super::STATUS_ACTIVE.to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("saved connection");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;
        let space_path = hosting.space_path(space.id);

        // Remove master.key to simulate an unreadable master key.
        let master_key_path = space_path.join("secrets/master.key");
        let saved_master_key = std::fs::read(&master_key_path).expect("saved master key");
        std::fs::remove_file(&master_key_path).expect("removed master key");

        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.reconcile(&hosting).await.expect("first reconcile");
        assert!(
            manager.tasks.is_empty(),
            "poller must not start without key"
        );

        let offline = hosting.offline_space(space.id).await.unwrap();
        let row = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(row.status, super::STATUS_PAUSED);
        assert_eq!(
            row.last_error.as_deref(),
            Some(super::ERROR_CREDENTIALS_UNAVAILABLE)
        );
        assert!(row.paused_until.is_some());

        // Expire paused_until while master.key is still absent: row must stay
        // paused (zero paused->active flicker) and push paused_until forward.
        offline
            .set_status(
                connection,
                1,
                super::STATUS_PAUSED,
                Some(super::ERROR_CREDENTIALS_UNAVAILABLE),
                Some(1),
            )
            .await
            .unwrap();
        manager.reconcile(&hosting).await.expect("second reconcile");
        assert!(manager.tasks.is_empty());
        let still_paused = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(still_paused.status, super::STATUS_PAUSED);
        assert_eq!(
            still_paused.last_error.as_deref(),
            Some(super::ERROR_CREDENTIALS_UNAVAILABLE)
        );
        assert!(still_paused.paused_until.is_some_and(|until| until > 1));

        // Restore master.key and expire pause: reconcile auto-recovers to active
        // and starts the poller.
        std::fs::write(&master_key_path, saved_master_key).expect("restored master key");
        offline
            .set_status(
                connection,
                1,
                super::STATUS_PAUSED,
                Some(super::ERROR_CREDENTIALS_UNAVAILABLE),
                Some(1),
            )
            .await
            .unwrap();
        manager
            .reconcile(&hosting)
            .await
            .expect("recovery reconcile");
        let recovered = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(recovered.status, super::STATUS_ACTIVE);
        assert_eq!(recovered.last_error, None);
        assert_eq!(recovered.paused_until, None);
        assert!(manager.tasks.contains_key(&(space.id, connection)));

        manager.stop_all().await;
    }

    #[tokio::test]
    async fn reconcile_pauses_truncated_master_key_and_auto_recovers() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(
                Id::new(),
                "channel-truncated-key",
                "Channel Space",
                owner.id,
            )
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");
        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state.users.keys().next().expect("the Space has a User")
        };
        let connection = Id::new();
        let secret_name = neha_space::channel::secret_name_for("weixin", connection);
        neha_space::server::test_support::secrets_for_test(&runtime.server)
            .store_named_secret(&secret_name, b"wx-token-123")
            .await
            .expect("stored secret");
        let now = super::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@im.bot".to_owned(),
                external_user_id: "user@im.wechat".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: String::new(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: super::STATUS_ACTIVE.to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("saved connection");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;
        let space_path = hosting.space_path(space.id);

        // Truncate master.key to simulate a half-written or malformed key file.
        let master_key_path = space_path.join("secrets/master.key");
        let saved_master_key = std::fs::read(&master_key_path).expect("saved master key");
        std::fs::write(&master_key_path, &saved_master_key[..16]).expect("truncated master key");

        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.reconcile(&hosting).await.expect("first reconcile");
        assert!(
            manager.tasks.is_empty(),
            "poller must not start with truncated master key"
        );

        let offline = hosting.offline_space(space.id).await.unwrap();
        let row = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(row.status, super::STATUS_PAUSED);
        assert_eq!(
            row.last_error.as_deref(),
            Some(super::ERROR_CREDENTIALS_UNAVAILABLE)
        );
        assert!(row.paused_until.is_some());

        // Restore master.key and expire pause: reconcile auto-recovers to active.
        std::fs::write(&master_key_path, saved_master_key).expect("restored master key");
        offline
            .set_status(
                connection,
                1,
                super::STATUS_PAUSED,
                Some(super::ERROR_CREDENTIALS_UNAVAILABLE),
                Some(1),
            )
            .await
            .unwrap();
        manager
            .reconcile(&hosting)
            .await
            .expect("recovery reconcile");
        let recovered = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(recovered.status, super::STATUS_ACTIVE);
        assert_eq!(recovered.last_error, None);
        assert_eq!(recovered.paused_until, None);
        assert!(manager.tasks.contains_key(&(space.id, connection)));

        manager.stop_all().await;
    }

    #[tokio::test]
    async fn reconcile_marks_missing_token_secret_reauth_required() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(
                Id::new(),
                "channel-missing-token",
                "Channel Space",
                owner.id,
            )
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");
        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state.users.keys().next().expect("the Space has a User")
        };
        let connection = Id::new();
        let now = super::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@im.bot".to_owned(),
                external_user_id: "user@im.wechat".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: String::new(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: super::STATUS_ACTIVE.to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("saved connection");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;

        let mut manager = Manager::new(Arc::downgrade(&hosting));
        manager.reconcile(&hosting).await.expect("reconcile");
        assert!(manager.tasks.is_empty());

        let offline = hosting.offline_space(space.id).await.unwrap();
        let row = offline.connection(connection).await.unwrap().unwrap();
        assert_eq!(row.status, super::STATUS_REAUTH_REQUIRED);
        assert_eq!(row.last_error.as_deref(), Some(super::ERROR_STALE_TOKEN));
    }

    #[tokio::test]
    async fn sustained_upstream_poll_failures_surface_and_clear_on_recovery() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("channel-owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "channel-upstream", "Channel Space", owner.id)
            .await
            .expect("a Space");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space is active");
        let runtime = hosting
            .open_runtime(&space.address)
            .await
            .expect("the Space opens");
        let user = {
            let state = neha_space::server::test_support::state(&runtime.server);
            let state = state.read().expect("the Space state");
            *state.users.keys().next().expect("the Space has a User")
        };
        let connection = Id::new();
        let now = super::now_micros();
        runtime
            .server
            .store
            .record()
            .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
                id: connection,
                user_id: user,
                channel_kind: "weixin".to_owned(),
                target_bot_id: None,
                external_bot_id: "bot@im.bot".to_owned(),
                external_user_id: "user@im.wechat".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                sync_cursor: "cursor-0".to_owned(),
                last_context_token: String::new(),
                last_inbound_at: None,
                sync_mode: "smart".to_owned(),
                status: super::STATUS_ACTIVE.to_owned(),
                token_generation: 1,
                paused_until: None,
                last_error: None,
                poller_pod_id: None,
                poller_lease_until: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("saved connection");
        drop(runtime);
        hosting.stop_space_runtime(space.id).await;

        struct FlakyIlink {
            calls: AtomicU64,
            recover: watch::Receiver<bool>,
        }
        let (recover_tx, recover_rx) = watch::channel(false);
        let flaky = Arc::new(FlakyIlink {
            calls: AtomicU64::new(0),
            recover: recover_rx,
        });
        let router = axum::Router::new()
            .fallback(
                |axum::extract::State(state): axum::extract::State<Arc<FlakyIlink>>| async move {
                    use axum::response::IntoResponse as _;
                    let n = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if n <= super::UPSTREAM_ERROR_THRESHOLD as u64 {
                        return axum::http::StatusCode::BAD_GATEWAY.into_response();
                    }
                    let mut rx = state.recover.clone();
                    let _ = rx.wait_for(|&ready| ready).await;
                    axum::Json(serde_json::json!({
                        "ret": 0,
                        "msgs": [],
                        "get_updates_buf": "cursor-1",
                        "longpolling_timeout_ms": 50,
                    }))
                    .into_response()
                },
            )
            .with_state(Arc::clone(&flaky));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("mock listener");
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let offline = hosting.offline_space(space.id).await.unwrap();
        let (cancel, cancel_rx) = watch::channel(false);
        let spec = PollSpec {
            space: space.id,
            connection,
            kind: neha_channel::ChannelKind::Weixin,
            generation: 1,
            external_user_id: "user@im.wechat".to_owned(),
            base_url,
            token: "mock-token".to_owned(),
            cursor: "cursor-0".to_owned(),
            has_last_error: false,
            offline: Arc::clone(&offline),
            security: hosting.cp.policy.security.clone(),
            hosting: Arc::downgrade(&hosting),
            pod_id: "local".to_owned(),
            backoff_override: Some(Duration::from_millis(5)),
        };
        let poll_task = tokio::spawn(super::run_poll(spec, cancel_rx));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let row = offline.connection(connection).await.unwrap().unwrap();
            if row.last_error.as_deref() == Some(super::ERROR_UPSTREAM_UNREACHABLE) {
                assert_eq!(row.status, super::STATUS_ACTIVE);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected upstream_unreachable after {} failures, got {:?}",
                super::UPSTREAM_ERROR_THRESHOLD,
                row.last_error
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Release recovery response and verify last_error clears automatically.
        let _ = recover_tx.send(true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let row = offline.connection(connection).await.unwrap().unwrap();
            if row.last_error.is_none() && row.sync_cursor == "cursor-1" {
                assert_eq!(row.status, super::STATUS_ACTIVE);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected last_error to clear on recovery, got {:?}",
                row.last_error
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let _ = cancel.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), poll_task).await;
        server_task.abort();
    }
}
