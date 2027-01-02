//! Web Push delivery for the installed browser client.
//!
//! A browser subscription is a device, not a record event. This module keeps
//! those devices in the database and delivers one notification for
//! each event the notification contract names: a finished run, or an approval
//! that waits for its User. The VAPID key is sealed with the Space's other
//! secrets.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{
    ApprovalRequested, Author, AutomationStopped, Event, EventKind, GroupMemberRef, MessageAdded,
    NotificationScope, QuestionRequested, RunFinished, RunOrigin, RunStatus, SummonAdded,
    SummonKind, TaskState, TaskStateChanged, VaultRequested,
};
use neha::seq::Seq;
use p256::PublicKey;
use sad_web_push::request_builder::try_build_request;
use sad_web_push::{
    ContentEncoding, SubscriptionInfo, VapidSignatureBuilder, WebPushMessageBuilder,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::presence::NoticeKind;
use crate::record_follower::{FollowerInput, FollowerMode, RecordFollower, RecordFollowerSink};
use crate::secrets::Secrets;
use neha_record::state::waits::{ActiveWait, WaitSlots};
use neha_record::state::{ContainerKind, HasGrants, SharedState, State, StateAccess};
use neha_record_sql::store::ProjectedStore;
#[cfg(test)]
use neha_record_sql::store::Store as DatabaseStore;
use neha_record_sql::store::read::{
    PushMessage, PushNotificationRequest, PushNotifications, PushRun,
};

/// Session-liveness and presence queries the Web Push worker uses without
/// holding `SpaceServer`.
pub(crate) trait PushHost: Send + Sync {
    /// Returns the currently live session ids for one Account.
    fn live_session_ids(&self, account: Id) -> BoxFuture<'_, HashSet<Id>>;
    /// Returns whether one Account session is still live.
    fn session_exists(&self, account: Id, session: Id) -> BoxFuture<'_, bool>;
    /// Returns whether an active desktop session already suppresses a notice.
    fn suppresses(
        &self,
        account: Id,
        kind: NoticeKind,
        conversation: Id,
        thread: Option<Id>,
    ) -> bool;
    /// Marks the push follower as holding buffered storm windows at start.
    fn begin_push_flush(&self) {}
    /// Marks the push follower as drained, releasing a graceful stop waiter.
    fn mark_push_flushed(&self) {}
}

/// Narrow handles the Web Push follower task owns.
pub(crate) struct PushContext {
    pub(crate) push: Arc<Push>,
    pub(crate) store: Arc<ProjectedStore>,
    pub(crate) state: SharedState,
    pub(crate) events: tokio::sync::broadcast::Sender<Arc<Event>>,
    pub(crate) host: Arc<dyn PushHost>,
    pub(crate) clock: Arc<dyn neha::clock::Clock>,
}

/// The largest number of push devices one Account may register in one Space.
const MAX_ACCOUNT_SUBSCRIPTIONS: usize = 10;
/// The largest number of push devices one Space may hold across its Members.
const MAX_SPACE_SUBSCRIPTIONS: usize = 200;
const MAX_ENDPOINT_BYTES: usize = 2_048;
/// The name of the Web Push follower's persisted cursor in `meta`.
const FOLLOWER_NAME: &str = "push";
const PUSH_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const BACKOFF_FAILURES: u32 = 3;
const BACKOFF_MINUTES: [u64; 3] = [1, 5, 15];
const MAX_BACKOFF_ENTRIES: usize = MAX_SPACE_SUBSCRIPTIONS;

/// One browser's push subscription.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Subscription {
    endpoint: String,
    p256dh: String,
    auth: String,
    account: Id,
    /// The session that registered this device. A device registered before
    /// sessions carried identifiers has none, and receives nothing until it
    /// registers again.
    #[serde(default)]
    session: Option<Id>,
}

/// The in-memory view of the database's subscription set.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    subscriptions: Vec<Subscription>,
}

/// The public answer to `GET /api/push`.
pub(crate) struct Status {
    pub key: String,
    pub relay_url: Option<String>,
}

/// Which delivery tier a notice belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeTier {
    /// Hard waits, summons, blocking failures, and human @mentions.
    T1,
    /// Final 1:1 replies, Automation results, human @all, and Computer updates.
    T2,
}

/// A notification the record asked for, before it is addressed to a device.
#[derive(Clone)]
struct Notice {
    account: Id,
    actor: Option<String>,
    bot: Option<Id>,
    conversation: Id,
    thread: Option<Id>,
    scope: NotificationScope,
    attention: crate::presence::NoticeKind,
    title: String,
    kind: &'static str,
    url: String,
    tag: String,
    /// The Run whose Hot presence was observed before the SQL snapshot. Terminal
    /// Runs may already be evicted, so absence alone is not a deletion signal.
    run: Option<Id>,
    /// The Run the notice belongs to, for same-turn suppression; kept even
    /// after the Run is evicted from Hot state.
    source_run: Option<Id>,
    tier: NoticeTier,
    /// The number of folded T1 notices for an aggregate notification.
    count: Option<u32>,
}

#[derive(Serialize)]
struct Payload<'a> {
    kind: &'a str,
    title: &'a str,
    url: &'a str,
    tag: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<u32>,
}

fn summon_tag(conversation: Id, thread: Option<Id>) -> String {
    match thread {
        Some(thread) => format!("summon:{conversation}:{thread}"),
        None => format!("summon:{conversation}"),
    }
}

fn update_tag(conversation: Id) -> String {
    format!("update:{conversation}")
}

/// The T1 storm window state kept by the push follower task.
#[derive(Default)]
struct Storm {
    windows: HashMap<Id, StormWindow>,
}

struct StormWindow {
    deadline: tokio::time::Instant,
    pending: Vec<Notice>,
}

impl Storm {
    fn has_window(&self, account: Id) -> bool {
        self.windows.contains_key(&account)
    }

    /// Opens the folding window after a first T1 was actually delivered.
    fn open_window(&mut self, account: Id, now: tokio::time::Instant, window: Duration) {
        self.windows.insert(
            account,
            StormWindow {
                deadline: now + window,
                pending: Vec::new(),
            },
        );
    }

    /// Folds a later T1 for an account whose window is open.
    fn push_pending(&mut self, notice: Notice) {
        if let Some(window) = self.windows.get_mut(&notice.account) {
            window.pending.push(notice);
        }
    }

    fn next_deadline(&self) -> Option<tokio::time::Instant> {
        self.windows.values().map(|window| window.deadline).min()
    }

    fn flush_due(&mut self, now: tokio::time::Instant) -> Vec<(Id, Vec<Notice>)> {
        let accounts: Vec<Id> = self
            .windows
            .iter()
            .filter(|(_, window)| window.deadline <= now)
            .map(|(account, _)| *account)
            .collect();
        accounts
            .into_iter()
            .filter_map(|account| {
                let window = self.windows.remove(&account)?;
                (!window.pending.is_empty()).then_some((account, window.pending))
            })
            .collect()
    }

    /// Removes and returns every open window with pending notices, so a
    /// stopping Space flushes folded T1 notices instead of dropping them.
    fn drain_all(&mut self) -> Vec<(Id, Vec<Notice>)> {
        let accounts: Vec<Id> = self.windows.keys().copied().collect();
        accounts
            .into_iter()
            .filter_map(|account| {
                let window = self.windows.remove(&account)?;
                (!window.pending.is_empty()).then_some((account, window.pending))
            })
            .collect()
    }
}

/// Builds one content-free aggregate notice from the T1 notices that arrived
/// after the first one in the window.
fn aggregate_notice(account: Id, pending: &[Notice]) -> Option<Notice> {
    let first = pending.first()?;
    Some(Notice {
        account,
        actor: None,
        bot: None,
        conversation: first.conversation,
        thread: None,
        scope: NotificationScope::Space,
        attention: crate::presence::NoticeKind::Waiting,
        title: "Neha".to_owned(),
        kind: "summon_aggregate",
        url: "/?requests=1".to_owned(),
        tag: "summon:batch".to_owned(),
        run: None,
        source_run: None,
        tier: NoticeTier::T2,
        count: Some(u32::try_from(pending.len()).unwrap_or(u32::MAX)),
    })
}

/// Drops duplicate T1 notices with the same tag (keeping the newest), and
/// suppresses a T2 Run notice when the same Run already produced a T1 notice
/// in this batch.
fn shape_notices(notices: Vec<Notice>) -> Vec<Notice> {
    let t1_runs: HashSet<Id> = notices
        .iter()
        .filter(|notice| notice.tier == NoticeTier::T1)
        .filter_map(|notice| notice.source_run)
        .collect();
    let filtered: Vec<Notice> = notices
        .into_iter()
        .filter(|notice| {
            !(notice.tier == NoticeTier::T2
                && notice.kind == "finished"
                && notice.source_run.is_some_and(|run| t1_runs.contains(&run)))
        })
        .collect();
    let mut seen = HashSet::new();
    let mut shaped = Vec::with_capacity(filtered.len());
    for notice in filtered.into_iter().rev() {
        if notice.tier == NoticeTier::T1 && !seen.insert((notice.account, notice.tag.clone())) {
            continue;
        }
        shaped.push(notice);
    }
    shaped.reverse();
    shaped
}

/// Returns whether a Computer update notification may reach one owner.
///
/// Like every other notification, the Space-wide mute suppresses it.
pub(crate) fn computer_update_notice_allowed(state: &State, owner: Id) -> bool {
    !state.notification_muted(owner, neha::record::NotificationScope::Space, None)
}

/// Builds one Computer update notification's tag and JSON payload.
///
/// The notice is content-free: it names the Computer that needs its owner's
/// attention and opens Settings -> Computers, never a Run, Chat, or Bot.
fn computer_update_notice(
    computer: Id,
    name: &str,
    target_version: &str,
    target_build_id: Option<&str>,
) -> Option<(String, Vec<u8>)> {
    let tag = format!(
        "computer-update:{computer}:{target_version}:{}",
        target_build_id.unwrap_or("none")
    );
    let payload = serde_json::to_vec(&Payload {
        kind: "computer_update",
        title: "A Computer needs an update",
        url: "/settings/computers",
        tag: &tag,
        actor: Some(name),
        count: None,
    })
    .ok()?;
    Some((tag, payload))
}

/// A bounded classification safe to record in diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FailureKind {
    NoVapidKey,
    Sign,
    Build,
    DnsNonPublic,
    Timeout,
    Connect,
    Tls,
    Transport,
    HttpStatus(u16),
}

impl FailureKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::NoVapidKey => "no_vapid_key",
            Self::Sign => "sign",
            Self::Build => "build",
            Self::DnsNonPublic => "dns_non_public",
            Self::Timeout => "timeout",
            Self::Connect => "connect",
            Self::Tls => "tls",
            Self::Transport => "transport",
            Self::HttpStatus(_) => "http_status",
        }
    }

    const fn status(self) -> u16 {
        match self {
            Self::HttpStatus(status) => status,
            _ => 0,
        }
    }
}

#[derive(Debug)]
enum Delivery {
    Sent,
    Gone,
    Failed(FailureKind),
    CoolingDown { retry_ms: u64 },
}

/// The resolver's explicit Operator exceptions. Loopback is a test-only fake
/// device; the benchmark range is the Fake-IP range used by transparent proxies.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct AddressPolicy {
    allow_loopback: bool,
    allow_benchmark: bool,
}

impl AddressPolicy {
    fn from_environment() -> Self {
        Self {
            allow_benchmark: std::env::var("NEHA_PUSH_ALLOW_BENCHMARK_IP").as_deref() == Ok("1"),
            ..Self::default()
        }
    }

    /// Admits loopback delivery endpoints, for tests that stand a fake push
    /// service beside the Space.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) const fn with_loopback() -> Self {
        Self {
            allow_loopback: true,
            allow_benchmark: false,
        }
    }

    fn allows(self, address: IpAddr) -> bool {
        public_address(address)
            || (self.allow_loopback && address.is_loopback())
            || (self.allow_benchmark && benchmark_address(address))
    }
}

/// The typed resolver failure that `push.fail` distinguishes from other DNS
/// errors. It names no host, address, URL, or credential.
#[derive(Debug)]
struct NonPublicAddress;

impl std::fmt::Display for NonPublicAddress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the push endpoint has no public address")
    }
}

impl std::error::Error for NonPublicAddress {}

/// One subscription's process-local consecutive-failure state.
#[derive(Debug, Default)]
struct Backoff {
    failures: u32,
    retry_at: Option<tokio::time::Instant>,
}

impl Backoff {
    fn record_failure(&mut self, now: tokio::time::Instant) {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= BACKOFF_FAILURES {
            let index = (self.failures - BACKOFF_FAILURES).min(2) as usize;
            self.retry_at = Some(now + Duration::from_secs(BACKOFF_MINUTES[index] * 60));
        }
    }

    fn retry_delay(&self, now: tokio::time::Instant) -> Option<Duration> {
        self.retry_at.and_then(|at| at.checked_duration_since(now))
    }
}

enum Readiness {
    Ready,
    Muted,
    Gone,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Resolves only addresses the Space may reach: public push services, and
/// loopback for a unit test's fake device. Redirects are disabled separately,
/// so a public service cannot hand the Space a private target.
struct PublicResolver {
    policy: AddressPolicy,
}

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let policy = self.policy;
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|error| -> BoxError { Box::new(error) })?;
            let public: Vec<std::net::SocketAddr> = addresses
                .filter(|address| policy.allows(address.ip()))
                .collect();
            if public.is_empty() {
                return Err(Box::new(NonPublicAddress) as BoxError);
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The Space's push devices and signing key.
pub(crate) struct Push {
    database: Arc<dyn neha_record_sql::store::RecordBackend>,
    secrets: Arc<Secrets>,
    store: tokio::sync::Mutex<Store>,
    /// Serializes on-demand loads after a startup read failed.
    loading: tokio::sync::Mutex<()>,
    /// Whether the stored subscription set has been loaded.
    subscriptions_loaded: AtomicBool,
    /// Whether both the stored subscription set and the VAPID key have been loaded.
    loaded: AtomicBool,
    /// The VAPID signing key and public key, loaded with the subscription set.
    vapid: Mutex<Option<VapidKey>>,
    /// The VAPID contact URI: the public origin, or a local placeholder.
    contact: String,
    /// Built on first delivery so a Space that never pushes does not build a
    /// TLS connection pool at startup.
    client: Arc<OnceLock<Arc<reqwest::Client>>>,
    /// The public Push Relay base URL advertised through `GET /api/push`, set
    /// by the deployment that hosts this Space.
    relay_url: Mutex<Option<String>>,
    /// The deployment-internal trusted Push Relay delivery base, when the
    /// operator configured `NEHA_PUSH_RELAY_INTERNAL_URL`.
    internal_relay_url: Mutex<Option<String>>,
    /// The plain HTTP client for the trusted internal relay target, built on
    /// first internal delivery. It carries no public-only resolver because the
    /// target is the deployment's own private address.
    internal_client: OnceLock<Arc<reqwest::Client>>,
    /// The public-address policy delivery and subscription use. A test may
    /// replace it with [`AddressPolicy::with_loopback`]; production always
    /// starts from the environment.
    address_policy: std::sync::RwLock<AddressPolicy>,
    /// Consecutive delivery failures by endpoint. This is deliberately not in
    /// `Store`: a restart forgets cooldowns and never creates a retry queue.
    backoff: Mutex<HashMap<String, Backoff>>,
    /// The last event whose notifications finished, for deterministic tests.
    pub(crate) processed: AtomicU64,
    /// The T1 storm folding window in milliseconds; 15s in production, a test
    /// may shorten it to prove folding without sleeping.
    storm_window_ms: AtomicU64,
    /// Forces account cleanup to fail without touching the stored subscriptions.
    #[cfg(feature = "test-support")]
    pub(crate) fail_account_cleanup: AtomicBool,
}

/// The VAPID key pair loaded from the Space's secrets.
struct VapidKey {
    key: [u8; 32],
    public: String,
}

impl Push {
    /// Loads the subscriptions and the VAPID key.
    ///
    /// Push is optional: a broken key or database row disables notifications
    /// instead of refusing to open the Space.
    pub(crate) async fn open(
        database: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        contact: String,
    ) -> Arc<Self> {
        Self::open_with(database, secrets, contact, Arc::new(OnceLock::new())).await
    }

    /// Loads this Space's push state around an existing connection pool.
    #[cfg(test)]
    pub(crate) async fn with_http(
        database: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        contact: String,
        client: Arc<reqwest::Client>,
    ) -> Arc<Self> {
        let cell = OnceLock::new();
        let _ = cell.set(client);
        Self::open_with(database, secrets, contact, Arc::new(cell)).await
    }

    /// Loads this Space's push state around a lazily initialized shared pool.
    pub(crate) async fn with_lazy_http(
        database: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        contact: String,
        client: Arc<OnceLock<Arc<reqwest::Client>>>,
    ) -> Arc<Self> {
        Self::open_with(database, secrets, contact, client).await
    }

    async fn open_with(
        database: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        contact: String,
        client: Arc<OnceLock<Arc<reqwest::Client>>>,
    ) -> Arc<Self> {
        let push = Self {
            database,
            secrets,
            store: tokio::sync::Mutex::new(Store::default()),
            loading: tokio::sync::Mutex::new(()),
            subscriptions_loaded: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            vapid: Mutex::new(None),
            contact,
            client,
            relay_url: Mutex::new(None),
            internal_relay_url: Mutex::new(internal_relay_url_from_env()),
            internal_client: OnceLock::new(),
            address_policy: std::sync::RwLock::new(AddressPolicy::from_environment()),
            backoff: Mutex::new(HashMap::new()),
            processed: AtomicU64::new(0),
            storm_window_ms: AtomicU64::new(15_000),
            #[cfg(feature = "test-support")]
            fail_account_cleanup: AtomicBool::new(false),
        };
        push.ensure_subscriptions_loaded().await;
        Arc::new(push)
    }

    /// Loads only the stored subscription rows, deferring VAPID key generation
    /// until push status, subscription writes, or an actual delivery needs it.
    async fn ensure_subscriptions_loaded(&self) {
        if self.subscriptions_loaded.load(Ordering::Acquire) {
            return;
        }
        let _loading = self.loading.lock().await;
        if self.subscriptions_loaded.load(Ordering::Acquire) {
            return;
        }
        let store = match self.load_subscriptions().await {
            Ok(store) => store,
            Err(reason) => {
                tracing::warn!(
                    target: "neha::push",
                    event = "push.disabled",
                    reason,
                    error_kind = "database",
                    "web push stays unavailable until a later load succeeds"
                );
                return;
            }
        };
        *self.store.lock().await = store;
        self.subscriptions_loaded.store(true, Ordering::Release);
    }

    /// Loads the stored subscription set and the VAPID key together.
    ///
    /// A transient database failure leaves push unavailable only until a later
    /// request asks for it again; both the subscription table and the secrets
    /// table on the same database are retried, and the load is single-flight
    /// so concurrent requests cannot install two different snapshots.
    async fn ensure_loaded(&self) {
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        let _loading = self.loading.lock().await;
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        let loaded_store = if !self.subscriptions_loaded.load(Ordering::Acquire) {
            match self.load_subscriptions().await {
                Ok(store) => Some(store),
                Err(reason) => {
                    tracing::warn!(
                        target: "neha::push",
                        event = "push.disabled",
                        reason,
                        error_kind = "database",
                        "web push stays unavailable until a later load succeeds"
                    );
                    return;
                }
            }
        } else {
            None
        };
        let (key, public) = match self.secrets.vapid_private_key().await {
            Ok(key) => match vapid_public(&key) {
                Some(public) => (key, public),
                None => {
                    tracing::warn!(
                        target: "neha::push",
                        event = "push.disabled",
                        reason = "vapid_key",
                        error_kind = "secrets",
                        "web push stays unavailable until a later load succeeds"
                    );
                    return;
                }
            },
            Err(error) => {
                tracing::warn!(
                    target: "neha::push",
                    event = "push.disabled",
                    reason = "vapid_key",
                    error = %error,
                    "web push stays unavailable until a later load succeeds"
                );
                return;
            }
        };
        if let Some(store) = loaded_store {
            *self.store.lock().await = store;
            self.subscriptions_loaded.store(true, Ordering::Release);
        }
        *self.vapid.lock().expect("push vapid lock") = Some(VapidKey { key, public });
        self.loaded.store(true, Ordering::Release);
    }

    /// Reads the stored subscription rows into an in-memory snapshot.
    async fn load_subscriptions(&self) -> Result<Store, &'static str> {
        let rows = self
            .database
            .push_subscriptions()
            .await
            .map_err(|_| "subscriptions_read_failed")?;
        let subscriptions = rows
            .into_iter()
            .map(|row| {
                Ok(Subscription {
                    endpoint: row.endpoint,
                    p256dh: row.p256dh,
                    auth: row.auth,
                    account: row.account_id.parse().map_err(|_| {
                        neha_record_sql::store::StoreError::Corrupt(
                            "a push Account identifier is invalid".to_owned(),
                        )
                    })?,
                    session: row
                        .session_id
                        .map(|session| {
                            session.parse().map_err(|_| {
                                neha_record_sql::store::StoreError::Corrupt(
                                    "a push Session identifier is invalid".to_owned(),
                                )
                            })
                        })
                        .transpose()?,
                })
            })
            .collect::<Result<Vec<_>, neha_record_sql::store::StoreError>>()
            .map_err(|_| "subscriptions_unreadable")?;
        Ok(Store { subscriptions })
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn http_for_test(&self) -> &Arc<reqwest::Client> {
        self.http()
    }

    /// Returns the connection pool, building it on first use.
    fn http(&self) -> &Arc<reqwest::Client> {
        self.client
            .get_or_init(|| Arc::new(build_http_client_with_policy(self.address_policy())))
    }

    /// Returns the address policy this Space currently enforces.
    fn address_policy(&self) -> AddressPolicy {
        *self
            .address_policy
            .read()
            .expect("push address policy lock")
    }

    /// Replaces the address policy this Space enforces, for tests that stand
    /// a loopback fake device beside the Space.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_address_policy_for_test(&self, policy: AddressPolicy) {
        *self
            .address_policy
            .write()
            .expect("push address policy lock") = policy;
    }

    /// Shortens the T1 storm window for a deterministic test.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_t1_storm_window_for_test(&self, window: Duration) {
        self.storm_window_ms.store(
            u64::try_from(window.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Sets the public Push Relay base URL this Space advertises through
    /// `GET /api/push`.
    pub(crate) fn set_relay_url(&self, relay_url: Option<String>) {
        let relay_url = relay_url
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty());
        *self.relay_url.lock().expect("push relay url lock") = relay_url;
    }

    /// Replaces the internal trusted relay delivery base, for tests.
    #[cfg(test)]
    pub(crate) fn set_internal_relay_url_for_test(&self, internal: Option<String>) {
        *self
            .internal_relay_url
            .lock()
            .expect("push internal relay url lock") =
            internal.and_then(|value| normalize_internal_relay_url(&value));
    }

    /// Returns the internal trusted delivery target for one relay endpoint.
    ///
    /// The rewrite applies only when the endpoint is exactly
    /// `<advertised relay_url>/push/<valid channel id>` and an internal relay
    /// base is configured. Every other endpoint keeps the public resolver.
    /// The target carries the public relay's authority so the Host Pod, which
    /// still routes and guards by its public `Host`, accepts the private
    /// connection as the public origin.
    fn internal_relay_target(&self, endpoint: &str) -> Option<(String, String)> {
        let internal = self
            .internal_relay_url
            .lock()
            .expect("push internal relay url lock")
            .clone()?;
        let relay_url = self
            .relay_url
            .lock()
            .expect("push relay url lock")
            .clone()?;
        let channel = relay_channel_from_endpoint(&relay_url, endpoint)?;
        let relay = reqwest::Url::parse(&relay_url).ok()?;
        let host = relay.host_str()?;
        let authority = match relay.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        Some((
            format!("{}/push/{channel}", internal.trim_end_matches('/')),
            authority,
        ))
    }

    /// Returns the client, URL, and optional public `Host` override one
    /// delivery request actually uses.
    async fn delivery_client(
        &self,
        endpoint: &str,
    ) -> Result<(Arc<reqwest::Client>, String, Option<String>), FailureKind> {
        if let Some((target, authority)) = self.internal_relay_target(endpoint) {
            return Ok((self.internal_http(), target, Some(authority)));
        }
        ensure_public_endpoint(endpoint, self.address_policy()).await?;
        Ok((self.http().clone(), endpoint.to_owned(), None))
    }

    /// Returns the internal relay client, building it on first use.
    fn internal_http(&self) -> Arc<reqwest::Client> {
        Arc::clone(
            self.internal_client
                .get_or_init(|| Arc::new(build_internal_http_client())),
        )
    }

    /// Returns the public key when push is configured.
    ///
    /// Retries the initial load when a transient database failure left push
    /// unloaded at Space start, so `GET /api/push` recovers as soon as the
    /// database is reachable again.
    pub(crate) async fn status(&self) -> Option<Status> {
        self.ensure_loaded().await;
        let key = self
            .vapid
            .lock()
            .expect("push vapid lock")
            .as_ref()
            .map(|vapid| vapid.public.clone())?;
        Some(Status {
            key,
            relay_url: self.relay_url.lock().expect("push relay url lock").clone(),
        })
    }

    /// Stores or updates one browser subscription.
    ///
    /// A live-check prunes endpoints this account can no longer reach, and a
    /// legacy row without a session, so abandoned devices do not hold the ten
    /// slots forever.
    pub(crate) async fn subscribe(
        &self,
        account: Id,
        session: Id,
        endpoint: String,
        p256dh: String,
        auth: String,
        live: Option<&std::collections::HashSet<Id>>,
    ) -> Result<(), SubscribeError> {
        self.ensure_loaded().await;
        self.writable()?;
        validate_subscription_with_policy(&endpoint, &p256dh, &auth, self.address_policy())?;
        let mut store = self.store.lock().await;
        let mut next = store.clone();
        // A row registered before sessions carried identifiers can never be
        // delivered, and an account's row whose session is gone is dead.
        next.subscriptions
            .retain(|subscription| subscription.session.is_some());
        if let Some(live) = live {
            next.subscriptions.retain(|subscription| {
                subscription
                    .session
                    .is_some_and(|session| live.contains(&session))
            });
        }
        let existing = next
            .subscriptions
            .iter()
            .position(|subscription| subscription.endpoint == endpoint);
        if existing.is_none() && next.subscriptions.len() >= MAX_SPACE_SUBSCRIPTIONS {
            return Err(SubscribeError::TooMany);
        }
        if !existing.is_some_and(|index| next.subscriptions[index].account == account)
            && next
                .subscriptions
                .iter()
                .filter(|subscription| subscription.account == account)
                .count()
                >= MAX_ACCOUNT_SUBSCRIPTIONS
        {
            return Err(SubscribeError::TooMany);
        }
        let backoff_endpoint = endpoint.clone();
        match existing {
            Some(index) => {
                next.subscriptions[index] = Subscription {
                    endpoint,
                    p256dh,
                    auth,
                    account,
                    session: Some(session),
                }
            }
            None => next.subscriptions.push(Subscription {
                endpoint,
                p256dh,
                auth,
                account,
                session: Some(session),
            }),
        }
        self.save(&next).await.map_err(|_| SubscribeError::Store)?;
        *store = next;
        self.clear_backoff(&backoff_endpoint);
        self.prune_backoff(&store);

        Ok(())
    }

    /// Forgets one browser subscription.
    pub(crate) async fn unsubscribe(
        &self,
        account: Id,
        endpoint: &str,
    ) -> Result<(), SubscribeError> {
        self.ensure_subscriptions_loaded().await;
        self.subscriptions_writable()?;
        let mut store = self.store.lock().await;
        let mut next = store.clone();
        next.subscriptions.retain(|subscription| {
            subscription.endpoint != endpoint || subscription.account != account
        });
        if next.subscriptions.len() == store.subscriptions.len() {
            return Ok(());
        }
        self.save(&next).await.map_err(|_| SubscribeError::Store)?;
        *store = next;
        self.clear_backoff(endpoint);

        Ok(())
    }

    /// Removes every push device belonging to one Account.
    pub(crate) async fn remove_account(&self, account: Id) -> Result<(), SubscribeError> {
        #[cfg(feature = "test-support")]
        if self.fail_account_cleanup.load(Ordering::Relaxed) {
            return Err(SubscribeError::Store);
        }
        self.ensure_subscriptions_loaded().await;
        self.subscriptions_writable()?;
        let mut store = self.store.lock().await;
        let mut next = store.clone();
        let removed: Vec<String> = next
            .subscriptions
            .iter()
            .filter(|subscription| subscription.account == account)
            .map(|subscription| subscription.endpoint.clone())
            .collect();
        next.subscriptions
            .retain(|subscription| subscription.account != account);
        if next.subscriptions.len() == store.subscriptions.len() {
            return Ok(());
        }
        self.save(&next).await.map_err(|_| SubscribeError::Store)?;
        *store = next;
        for endpoint in removed {
            self.clear_backoff(&endpoint);
        }

        Ok(())
    }

    /// Makes a later account cleanup fail for the leave-path regression test.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn fail_account_cleanup_for_test(&self) {
        self.fail_account_cleanup.store(true, Ordering::Relaxed);
    }

    /// Allows a pending account cleanup to finish after a forced failure.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn clear_account_cleanup_failure_for_test(&self) {
        self.fail_account_cleanup.store(false, Ordering::Relaxed);
    }

    /// Returns whether the test can still see a stored device for one Account.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) async fn has_account_subscription_for_test(&self, account: Id) -> bool {
        self.ensure_subscriptions_loaded().await;
        self.store
            .lock()
            .await
            .subscriptions
            .iter()
            .any(|row| row.account == account)
    }

    fn subscriptions_writable(&self) -> Result<(), SubscribeError> {
        if !self.subscriptions_loaded.load(Ordering::Acquire) {
            return Err(SubscribeError::Store);
        }
        Ok(())
    }

    fn writable(&self) -> Result<(), SubscribeError> {
        if !self.loaded.load(Ordering::Acquire) {
            return Err(SubscribeError::Store);
        }
        Ok(())
    }

    /// Builds one batch's notifications from one projection snapshot.
    async fn notices_batch(&self, context: &PushContext, events: &[Arc<Event>]) -> Vec<Notice> {
        self.ensure_subscriptions_loaded().await;
        if !self.subscriptions_loaded.load(Ordering::Acquire)
            || self.store.lock().await.subscriptions.is_empty()
        {
            return Vec::new();
        }
        self.ensure_loaded().await;
        if !self.loaded.load(Ordering::Acquire) {
            return Vec::new();
        }
        let request = push_request(events);
        let mut projections = PushNotifications::default();
        if !request.runs.is_empty()
            || !request.messages.is_empty()
            || !request.bots.is_empty()
            || !request.tasks.is_empty()
        {
            let runs_before = {
                let Ok(state) = context.state.read() else {
                    return Vec::new();
                };
                request
                    .runs
                    .iter()
                    .filter(|run| state.runs.contains_key(run))
                    .copied()
                    .collect::<HashSet<_>>()
            };
            projections = match context.store.reader().push_notifications(request).await {
                Ok(projections) => projections,
                Err(_) => {
                    crate::metrics::install().store_error("push_notifications");
                    tracing::warn!(
                        target: "neha::push",
                        event = "push.disabled_batch",
                        reason = "projection_read_failed",
                        error_kind = "database",
                        "a notification batch was not sent because its projection read failed"
                    );
                    return Vec::new();
                }
            };
            let Ok(state) = context.state.read() else {
                return Vec::new();
            };
            // A Run present before SQL but absent afterwards was deleted in the
            // read window. A Run absent at both observations is historical/evicted
            // state and keeps its projected route.
            projections
                .runs
                .retain(|run, _| !runs_before.contains(run) || state.runs.contains_key(run));
        }
        let Ok(state) = context.state.read() else {
            return Vec::new();
        };
        let mut notices = events
            .iter()
            .flat_map(|event| event_notices(event, &state, &projections))
            .collect::<Vec<_>>();
        notices
            .retain(|notice| !state.notification_muted(notice.account, notice.scope, notice.bot));
        shape_notices(notices)
    }

    /// Builds the same notices from a Hot fixture for classification unit tests.
    /// Production always reads `notices_batch` from the SQL projection snapshot.
    #[cfg(test)]
    fn notices(&self, event: &Event, state: &neha_record::state::ReplayState) -> Vec<Notice> {
        self.notices_for(std::slice::from_ref(event), state)
    }

    /// Builds the notices one batch would emit from a Hot fixture.
    #[cfg(test)]
    fn notices_for(
        &self,
        events: &[Event],
        state: &neha_record::state::ReplayState,
    ) -> Vec<Notice> {
        let projections = projections_from_state(state);
        let hot = state.hot();
        let mut notices = events
            .iter()
            .flat_map(|event| event_notices(event, hot, &projections))
            .collect::<Vec<_>>();
        notices.retain(|notice| !hot.notification_muted(notice.account, notice.scope, notice.bot));
        shape_notices(notices)
    }

    /// Addresses one notice to the live sessions of its User.
    async fn jobs(
        &self,
        notice: &Notice,
        live: &std::collections::HashSet<Id>,
    ) -> Option<(Vec<Subscription>, Vec<u8>)> {
        self.ensure_subscriptions_loaded().await;
        let subscriptions: Vec<Subscription> = {
            let store = self.store.lock().await;
            store
                .subscriptions
                .iter()
                .filter(|subscription| {
                    subscription.account == notice.account
                        && subscription
                            .session
                            .is_some_and(|session| live.contains(&session))
                })
                .cloned()
                .collect()
        };
        if subscriptions.is_empty() {
            return None;
        }
        self.ensure_loaded().await;
        let payload = serde_json::to_vec(&Payload {
            kind: notice.kind,
            title: &notice.title,
            url: &notice.url,
            tag: &notice.tag,
            actor: notice.actor.as_deref(),
            count: notice.count,
        })
        .ok()?;
        Some((subscriptions, payload))
    }

    /// Whether this exact device may still receive the notice. A mute stops
    /// every remaining device; a removed or re-subscribed device is skipped.
    async fn readiness(
        &self,
        notice: &Notice,
        sent: &Subscription,
        live: &std::collections::HashSet<Id>,
        suppressed: bool,
    ) -> Readiness {
        self.ensure_loaded().await;
        if !self.loaded.load(Ordering::Acquire) {
            return Readiness::Muted;
        }
        let store = self.store.lock().await;
        if suppressed {
            return Readiness::Muted;
        }
        if store.subscriptions.iter().any(|subscription| {
            subscription.account == notice.account
                && subscription.session == sent.session
                && subscription
                    .session
                    .is_some_and(|session| live.contains(&session))
                && subscription.endpoint == sent.endpoint
                && subscription.p256dh == sent.p256dh
                && subscription.auth == sent.auth
        }) {
            Readiness::Ready
        } else {
            Readiness::Gone
        }
    }

    /// Sends one encrypted push request to one browser.
    async fn deliver(&self, subscription: &Subscription, payload: &[u8]) -> Delivery {
        if let Some(retry) = self
            .backoff
            .lock()
            .expect("push backoff lock")
            .get(&subscription.endpoint)
            .and_then(|backoff| backoff.retry_delay(tokio::time::Instant::now()))
        {
            return Delivery::CoolingDown {
                retry_ms: u64::try_from(retry.as_millis()).unwrap_or(u64::MAX),
            };
        }
        self.ensure_loaded().await;
        let Some(key) = self
            .vapid
            .lock()
            .expect("push vapid lock")
            .as_ref()
            .map(|vapid| vapid.key)
        else {
            return self.failed(subscription, FailureKind::NoVapidKey);
        };
        let (client, target, host_override) =
            match self.delivery_client(&subscription.endpoint).await {
                Ok(delivery) => delivery,
                Err(kind) => {
                    crate::metrics::install().push_delivery("failed");
                    return self.failed(subscription, kind);
                }
            };
        let private = URL_SAFE_NO_PAD.encode(key);
        let info = SubscriptionInfo::new(
            subscription.endpoint.clone(),
            subscription.p256dh.clone(),
            subscription.auth.clone(),
        );
        // A test Space's fake device is plain HTTP on loopback; the
        // subscription route and the production resolver refuse that unless
        // the Space's address policy explicitly admits loopback.
        let insecure =
            self.address_policy().allow_loopback && subscription.endpoint.starts_with("http://");
        let mut vapid = match VapidSignatureBuilder::from_base64(&private, &info) {
            Ok(vapid) => vapid,
            Err(_) => return self.failed(subscription, FailureKind::Sign),
        };
        vapid.add_claim("sub", self.contact.as_str());
        vapid.allow_insecure_endpoint(insecure);
        let signature = match vapid.build() {
            Ok(signature) => signature,
            Err(_) => return self.failed(subscription, FailureKind::Sign),
        };
        let mut message = WebPushMessageBuilder::new(&info);
        message.set_ttl(PUSH_TTL.as_secs() as u32);
        message.set_payload(ContentEncoding::Aes128Gcm, payload);
        message.set_vapid_signature(signature);
        message.allow_insecure_endpoint(insecure);
        let message = match message.build() {
            Ok(message) => message,
            Err(_) => return self.failed(subscription, FailureKind::Build),
        };
        let request = match try_build_request::<Vec<u8>>(message) {
            Ok(request) => request,
            Err(_) => return self.failed(subscription, FailureKind::Build),
        };
        let (parts, body) = request.into_parts();
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::POST);
        let endpoint_host = reqwest::Url::parse(&subscription.endpoint)
            .ok()
            .and_then(|url| url.host_str().map(ToOwned::to_owned))
            .unwrap_or_default();
        let mut outgoing = client.request(method, target);
        for (name, value) in parts.headers.iter() {
            outgoing = outgoing.header(name.as_str(), value.as_bytes());
        }
        if let Some(authority) = host_override {
            outgoing = outgoing.header(reqwest::header::HOST, authority);
        }
        let span = tracing::info_span!(
            target: "neha::push",
            "push.delivery",
            endpoint_host = %endpoint_host,
            otel.kind = "client",
        );
        let response = {
            use tracing::Instrument as _;
            outgoing.body(body).send().instrument(span.clone()).await
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let kind = request_failure(&error);
                crate::metrics::install().push_delivery("failed");
                span.in_scope(|| {
                    tracing::debug!(
                        target: "neha::push",
                        event = "push.delivery",
                        endpoint_host = %endpoint_host,
                        outcome = "failed",
                        "a push delivery failed"
                    );
                });
                return self.failed(subscription, kind);
            }
        };
        let status = response.status().as_u16();
        crate::metrics::install().push_delivery(if (200..300).contains(&status) {
            "ok"
        } else {
            "failed"
        });
        span.in_scope(|| {
            tracing::debug!(
                target: "neha::push",
                event = "push.delivery",
                endpoint_host = %endpoint_host,
                status,
                outcome = if (200..300).contains(&status) { "ok" } else { "failed" },
                "a push delivery finished"
            );
        });
        match status {
            200..=299 => {
                self.clear_backoff(&subscription.endpoint);
                Delivery::Sent
            }
            404 | 410 => {
                self.clear_backoff(&subscription.endpoint);
                Delivery::Gone
            }
            _ => self.failed(subscription, FailureKind::HttpStatus(status)),
        }
    }

    fn failed(&self, subscription: &Subscription, kind: FailureKind) -> Delivery {
        let mut backoff = self.backoff.lock().expect("push backoff lock");
        if !backoff.contains_key(&subscription.endpoint)
            && backoff.len() >= MAX_BACKOFF_ENTRIES
            && let Some(oldest) = backoff.keys().next().cloned()
        {
            backoff.remove(&oldest);
        }
        backoff
            .entry(subscription.endpoint.clone())
            .or_default()
            .record_failure(tokio::time::Instant::now());
        Delivery::Failed(kind)
    }

    fn clear_backoff(&self, endpoint: &str) {
        self.backoff
            .lock()
            .expect("push backoff lock")
            .remove(endpoint);
    }

    fn prune_backoff(&self, store: &Store) {
        self.backoff
            .lock()
            .expect("push backoff lock")
            .retain(|endpoint, _| {
                store
                    .subscriptions
                    .iter()
                    .any(|subscription| subscription.endpoint == *endpoint)
            });
    }

    /// Sends one Computer update notification to the Account's live devices.
    ///
    /// Only subscriptions whose owner and live session still match receive
    /// it; delivery and failure backoff are the same path record
    /// notifications use, and a gone subscription is pruned. Returns whether
    /// at least one subscription accepted the push.
    pub(crate) async fn notify_computer_update(
        &self,
        owner: Id,
        live: &HashSet<Id>,
        computer: Id,
        name: &str,
        target_version: &str,
        target_build_id: Option<&str>,
    ) -> bool {
        let Some((_, payload)) =
            computer_update_notice(computer, name, target_version, target_build_id)
        else {
            return false;
        };
        self.ensure_subscriptions_loaded().await;
        if !self.subscriptions_loaded.load(Ordering::Acquire) {
            return false;
        }
        let subscriptions: Vec<Subscription> = {
            let store = self.store.lock().await;
            store
                .subscriptions
                .iter()
                .filter(|subscription| {
                    subscription.account == owner
                        && subscription
                            .session
                            .is_some_and(|session| live.contains(&session))
                })
                .cloned()
                .collect()
        };
        if subscriptions.is_empty() {
            return false;
        }
        self.ensure_loaded().await;
        if !self.loaded.load(Ordering::Acquire) {
            return false;
        }
        let mut delivered = false;
        for subscription in subscriptions {
            let still_registered = {
                let store = self.store.lock().await;
                store.subscriptions.iter().any(|current| {
                    current.account == owner
                        && current.session == subscription.session
                        && current.endpoint == subscription.endpoint
                        && current.p256dh == subscription.p256dh
                        && current.auth == subscription.auth
                })
            };
            if !still_registered {
                continue;
            }
            match self.deliver(&subscription, &payload).await {
                Delivery::Sent => delivered = true,
                Delivery::Gone => self.remove(&subscription).await,
                Delivery::CoolingDown { retry_ms } => {
                    let host = endpoint_host(&subscription.endpoint);
                    tracing::debug!(
                        target: "neha::push",
                        event = "push.delivery",
                        endpoint_host = %host,
                        status = 0,
                        outcome = "backoff",
                        retry_ms,
                        "a push delivery is cooling down"
                    );
                }
                Delivery::Failed(kind) => {
                    log_failure(&endpoint_host(&subscription.endpoint), kind);
                }
            }
        }
        delivered
    }

    async fn remove(&self, sent: &Subscription) {
        let mut store = self.store.lock().await;
        let mut next = store.clone();
        next.subscriptions.retain(|subscription| {
            !(subscription.endpoint == sent.endpoint
                && subscription.p256dh == sent.p256dh
                && subscription.auth == sent.auth)
        });
        if next.subscriptions.len() == store.subscriptions.len() {
            return;
        }
        if self.save(&next).await.is_ok() {
            *store = next;
            self.clear_backoff(&sent.endpoint);
        }
    }

    async fn save(&self, store: &Store) -> Result<(), neha_record_sql::store::StoreError> {
        let now = neha::time::Timestamp::now().as_microseconds();
        let subscriptions = store
            .subscriptions
            .iter()
            .map(
                |subscription| neha_record_sql::store::StoredPushSubscription {
                    endpoint: subscription.endpoint.clone(),
                    account_id: subscription.account.to_string(),
                    session_id: subscription.session.map(|session| session.to_string()),
                    p256dh: subscription.p256dh.clone(),
                    auth: subscription.auth.clone(),
                    created_at: now,
                },
            )
            .collect();
        self.database.save_push_subscriptions(subscriptions).await
    }
}

/// Builds the Web Push pool with its public-address resolver.
#[cfg(test)]
pub(crate) fn build_http_client() -> reqwest::Client {
    build_http_client_with_policy(AddressPolicy::from_environment())
}

/// Builds the Web Push pool under one explicit address policy.
fn build_http_client_with_policy(policy: AddressPolicy) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = explicit_push_proxy() {
        // An Operator's explicit proxy is authoritative. It resolves the push
        // service itself, so the public-address resolver is bypassed for that
        // hop by reqwest.
        builder = builder.proxy(proxy);
    } else if !standard_proxy_configured() {
        // Preserve the direct-by-default behavior without discarding an
        // explicitly configured standard Operator proxy.
        builder = builder.no_proxy();
    }
    builder
        .dns_resolver(std::sync::Arc::new(PublicResolver { policy }))
        .build()
        .expect("a push client")
}

/// Builds the plain client that delivers only to the deployment's own
/// trusted Push Relay internal URL.
///
/// It carries no public-only DNS resolver and no proxy: the target is the
/// deployment's private address chosen by the Operator, and redirects stay
/// disabled so a relay response cannot steer it elsewhere.
fn build_internal_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("an internal push relay client")
}

/// Reads `NEHA_PUSH_RELAY_INTERNAL_URL` and keeps it only when it is a plain
/// http(s) base URL without credentials, query, or fragment.
fn internal_relay_url_from_env() -> Option<String> {
    let value = std::env::var("NEHA_PUSH_RELAY_INTERNAL_URL").ok()?;
    normalize_internal_relay_url(&value)
}

fn normalize_internal_relay_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return None;
    }
    Some(trimmed.trim_end_matches('/').to_owned())
}

/// Returns the channel id of a Push Relay endpoint that exactly matches
/// `<relay_url>/push/<valid channel id>`.
fn relay_channel_from_endpoint<'a>(relay_url: &str, endpoint: &'a str) -> Option<&'a str> {
    let relay = relay_url.trim_end_matches('/');
    if relay.is_empty() {
        return None;
    }
    let prefix = format!("{relay}/push/");
    let channel = endpoint.strip_prefix(&prefix)?;
    neha::routing::is_push_relay_channel_id(channel).then_some(channel)
}

fn explicit_push_proxy() -> Option<reqwest::Proxy> {
    let value = std::env::var("NEHA_PUSH_PROXY")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())?;
    Some(reqwest::Proxy::all(value).expect("NEHA_PUSH_PROXY must be a proxy URL"))
}

fn standard_proxy_configured() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if std::env::var("NEHA_TEST_STANDARD_PROXY").as_deref() != Ok("1") {
        return false;
    }
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .any(|value| !value.trim().is_empty())
}

fn request_failure(error: &reqwest::Error) -> FailureKind {
    use std::error::Error as _;

    let mut source = error.source();
    while let Some(cause) = source {
        if cause.is::<NonPublicAddress>() {
            return FailureKind::DnsNonPublic;
        }
        source = cause.source();
    }
    if error.is_timeout() {
        FailureKind::Timeout
    } else {
        let mut source = error.source();
        while let Some(cause) = source {
            if cause.is::<rustls::Error>() {
                return FailureKind::Tls;
            }
            source = cause.source();
        }
        if error.is_connect() {
            FailureKind::Connect
        } else {
            FailureKind::Transport
        }
    }
}

/// Checks the endpoint locally even when an Operator proxy will make the
/// request. A proxy resolves the name independently, so reqwest's resolver is
/// not an SSRF boundary for that hop; the subscription contract still requires
/// a globally routable destination.
async fn ensure_public_endpoint(endpoint: &str, policy: AddressPolicy) -> Result<(), FailureKind> {
    let url = reqwest::Url::parse(endpoint).map_err(|_| FailureKind::Build)?;
    let host = url.host_str().ok_or(FailureKind::Build)?;
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(address) = bare.parse::<IpAddr>() {
        return if policy.allows(address) {
            Ok(())
        } else {
            Err(FailureKind::DnsNonPublic)
        };
    }
    let addresses = tokio::net::lookup_host((host, 0))
        .await
        .map_err(|_| FailureKind::Transport)?;
    check_public_addresses(addresses.map(|address| address.ip()), policy)
}

/// Every answer must be allowed. A mixed public/private answer set is refused:
/// a proxy may independently choose the private answer after this check.
fn check_public_addresses(
    addresses: impl IntoIterator<Item = IpAddr>,
    policy: AddressPolicy,
) -> Result<(), FailureKind> {
    let mut found = false;
    for address in addresses {
        found = true;
        if !policy.allows(address) {
            return Err(FailureKind::DnsNonPublic);
        }
    }
    if found {
        Ok(())
    } else {
        Err(FailureKind::DnsNonPublic)
    }
}

/// Marks the push follower drained when its task ends for any reason.
struct PushFlushGuard(Arc<dyn PushHost>);

impl Drop for PushFlushGuard {
    fn drop(&mut self) {
        self.0.mark_push_flushed();
    }
}

/// A sink that turns batches into Web Push notices and owns the storm windows.
struct PushSink<'a> {
    context: &'a PushContext,
    storm: &'a mut Storm,
}

impl RecordFollowerSink for PushSink<'_> {
    fn process_batch<'a>(
        &'a mut self,
        events: Vec<Arc<Event>>,
        mode: FollowerMode,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            process_push_batch(self.context, events, self.storm, mode).await;
        })
    }
}

/// Starts the task that turns new record events into notifications.
///
/// `cursor` is the last sequence the caller counted before starting work the
/// task must see; on the first run it initializes the persisted cursor, while
/// a restart resumes from the persisted cursor and replays only recent
/// still-pending T1 waits.
pub(crate) fn spawn(
    context: PushContext,
    cursor: Seq,
    stopping: tokio::sync::broadcast::Receiver<()>,
) -> JoinHandle<()> {
    context.host.begin_push_flush();
    let flush_guard = PushFlushGuard(Arc::clone(&context.host));
    tokio::spawn(async move {
        let _flush_guard = flush_guard;
        let start = RecordFollower::resolve_cursor(&context.store, FOLLOWER_NAME, cursor).await;
        let resume_tail = cursor.max(start.cursor);
        let mut follower = RecordFollower::new(
            Arc::clone(&context.store),
            &context.events,
            &start,
            resume_tail,
            FOLLOWER_NAME,
            "push.cursor_expired",
        );
        let mut storm = Storm::default();
        if start.resumed {
            let mut sink = PushSink {
                context: &context,
                storm: &mut storm,
            };
            follower
                .catch_up_on_restart(&mut sink, context.clock.now())
                .await;
        } else {
            let mut sink = PushSink {
                context: &context,
                storm: &mut storm,
            };
            follower.catch_up(&mut sink, FollowerMode::Normal).await;
        }
        let mut stopping = stopping;
        loop {
            let deadline = storm.next_deadline();
            let timer = async move {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            enum Wake {
                Input(FollowerInput),
                Timer,
                Stopping,
            }
            let wake = tokio::select! {
                input = follower.next() => Wake::Input(input),
                _ = timer => Wake::Timer,
                _ = stopping.recv() => Wake::Stopping,
            };
            match wake {
                Wake::Input(FollowerInput::Batch(events)) => {
                    let mut sink = PushSink {
                        context: &context,
                        storm: &mut storm,
                    };
                    follower
                        .process_batch(&mut sink, events, FollowerMode::Normal)
                        .await;
                }
                Wake::Input(FollowerInput::BatchThenCatchUp(events)) => {
                    let mut sink = PushSink {
                        context: &context,
                        storm: &mut storm,
                    };
                    follower
                        .process_batch(&mut sink, events, FollowerMode::Normal)
                        .await;
                    follower.catch_up(&mut sink, FollowerMode::Normal).await;
                }
                Wake::Input(FollowerInput::CatchUp) => {
                    let mut sink = PushSink {
                        context: &context,
                        storm: &mut storm,
                    };
                    follower.catch_up(&mut sink, FollowerMode::Normal).await;
                }
                Wake::Input(FollowerInput::Closed) => {
                    follower.persist().await;
                    break;
                }
                Wake::Timer => flush_storm(&context, &mut storm).await,
                Wake::Stopping => {
                    let _ = tokio::time::timeout(
                        crate::record_follower::SHUTDOWN_FLUSH_TIMEOUT,
                        flush_storm_on_shutdown(&context, &mut storm),
                    )
                    .await;
                    follower.persist().await;
                    break;
                }
            }
        }
    })
}

async fn flush_storm(context: &PushContext, storm: &mut Storm) {
    let due = storm.flush_due(tokio::time::Instant::now());
    flush_storm_windows(context, due).await;
}

async fn flush_storm_on_shutdown(context: &PushContext, storm: &mut Storm) {
    let pending = storm.drain_all();
    flush_storm_windows(context, pending).await;
}

async fn flush_storm_windows(context: &PushContext, windows: Vec<(Id, Vec<Notice>)>) {
    for (account, pending) in windows {
        let remaining: Vec<Notice> = match context.state.read() {
            Ok(state) => pending
                .into_iter()
                .filter(|notice| {
                    !state.notification_muted(notice.account, notice.scope, notice.bot)
                        && state.reads_conversation(notice.conversation, notice.account)
                        && !context.host.suppresses(
                            notice.account,
                            notice.attention,
                            notice.conversation,
                            notice.thread,
                        )
                })
                .collect(),
            Err(_) => continue,
        };
        if let Some(notice) = aggregate_notice(account, &remaining) {
            process_notice(context, &notice).await;
        }
    }
}

async fn process_push_batch(
    context: &PushContext,
    events: Vec<Arc<Event>>,
    storm: &mut Storm,
    mode: FollowerMode,
) {
    let Some(last) = events.last().map(|event| event.seq) else {
        return;
    };
    let events = match mode {
        FollowerMode::Normal => events,
        FollowerMode::RestartReplay => {
            let mut eligible = Vec::new();
            for event in events {
                if restart_replay_event_pending(context, &event).await {
                    eligible.push(event);
                }
            }
            eligible
        }
    };
    if !events.is_empty() {
        let notices = context.push.notices_batch(context, &events).await;
        for notice in notices {
            if notice.tier == NoticeTier::T1 {
                if storm.has_window(notice.account) {
                    storm.push_pending(notice);
                } else {
                    let delivered = process_notice(context, &notice).await;
                    if delivered {
                        let window = Duration::from_millis(
                            context.push.storm_window_ms.load(Ordering::Relaxed),
                        );
                        storm.open_window(notice.account, tokio::time::Instant::now(), window);
                    }
                }
            } else {
                process_notice(context, &notice).await;
            }
        }
    }
    context
        .push
        .processed
        .store(last.as_i64() as u64, Ordering::SeqCst);
}

/// Whether one event names a T1 waiting card that is still pending now.
///
/// Restart replay only re-sends these unresolved waits; old notifications,
/// decided cards, and finished Runs never replay.
async fn restart_replay_event_pending(context: &PushContext, event: &Event) -> bool {
    match event.kind {
        EventKind::ApprovalRequested => {
            let Ok(data) = serde_json::from_value::<ApprovalRequested>(event.data.clone()) else {
                return false;
            };
            context
                .store
                .reader()
                .approval_by_id(data.approval)
                .await
                .ok()
                .flatten()
                .is_some_and(|view| view.decided.is_none() && !view.expired)
        }
        EventKind::QuestionRequested => {
            let Ok(data) = serde_json::from_value::<QuestionRequested>(event.data.clone()) else {
                return false;
            };
            context.state.read().ok().is_some_and(|state| {
                state.questions.get(&data.question).is_some_and(|view| {
                    view.pending()
                        && state.runs.get(&view.run).is_some_and(|run| {
                            run.status == RunStatus::Waiting && run.question == Some(view.question)
                        })
                })
            })
        }
        EventKind::VaultRequested => {
            let Ok(data) = serde_json::from_value::<VaultRequested>(event.data.clone()) else {
                return false;
            };
            let pending = context
                .store
                .reader()
                .vault_request(data.request)
                .await
                .ok()
                .flatten()
                .is_some_and(|view| view.pending());
            pending
                && context.state.read().ok().is_some_and(|state| {
                    state.runs.get(&data.run).is_some_and(|run| {
                        run.active_wait() == Some(ActiveWait::VaultRequest(data.request))
                    })
                })
        }
        EventKind::RunWaiting => {
            let Ok(data) = serde_json::from_value::<neha::record::RunWaiting>(event.data.clone())
            else {
                return false;
            };
            if data.reason != neha::record::RunWaitReason::ControlRequest || data.answer.is_some() {
                return false;
            }
            let Some(request) = data.request else {
                return false;
            };
            context.state.read().ok().is_some_and(|state| {
                state.runs.get(&data.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting
                        && !run.quiet
                        && run.subagent.is_none()
                        && run.waiting.as_ref().is_some_and(|wait| {
                            wait.reason == neha::record::RunWaitReason::ControlRequest
                                && wait.answer.is_none()
                                && wait.request == Some(request)
                        })
                })
            })
        }
        _ => false,
    }
}

/// Whether one notice is suppressed by the account's mutes or an active
/// desktop lease. An aggregate already filtered its members individually in
/// `flush_storm`, so its synthetic first-conversation scope must not drop the
/// whole batch when that conversation's main stream is merely open.
fn notice_suppressed(host: &dyn PushHost, state: &State, notice: &Notice) -> bool {
    state.notification_muted(notice.account, notice.scope, notice.bot)
        || (notice.kind != "summon_aggregate"
            && host.suppresses(
                notice.account,
                notice.attention,
                notice.conversation,
                notice.thread,
            ))
}

async fn process_notice(context: &PushContext, notice: &Notice) -> bool {
    // A notice belongs to the sessions that exist now: a revoked browser, a
    // changed password, or a sign-out everywhere stops its device.
    let live = context.host.live_session_ids(notice.account).await;
    let Some((subscriptions, payload)) = context.push.jobs(notice, &live).await else {
        return false;
    };
    let mut delivered = false;
    // Sends are sequential: two notifications for one Chat must not race and
    // let the older tag replace the newer one, and shutdown must not leave a
    // detached send behind. One slow endpoint delays the next device by at
    // most the request timeout.
    for subscription in subscriptions {
        // The device may have waited behind a slow endpoint. Recheck its
        // session now, rather than trusting the snapshot taken before the
        // queue.
        let Some(session) = subscription.session else {
            continue;
        };
        if !context.host.session_exists(notice.account, session).await {
            continue;
        }
        let live_now = std::collections::HashSet::from([session]);
        // A slow earlier endpoint can outlive a membership or access change.
        // Recheck the notice's audience immediately before this HTTP request.
        let (allowed, suppressed) = match context.state.read() {
            Ok(state) => {
                // A departure notice outlives the Bot and Conversation it
                // refers to. The subscription owner is the creator the
                // cleanup named, so delivery does not depend on either.
                // A Group or Board notice follows its container's Grants; only
                // a Chat notice needs the Bot to remain usable.
                let shared = matches!(
                    notice.scope,
                    NotificationScope::Group { .. } | NotificationScope::Board { .. }
                );
                let bot_present = notice.bot.is_none_or(|bot| state.bots.contains_key(&bot));
                let run_present = notice.run.is_none_or(|run| state.runs.contains_key(&run));
                let allowed = notice.kind == "automation_stopped"
                    || notice.kind == "summon_aggregate"
                    || (bot_present
                        && run_present
                        && state.reads_conversation(notice.conversation, notice.account)
                        && (shared
                            || notice.bot.is_none_or(|bot| {
                                state.can_use_bot(bot, notice.account).is_some()
                            })));
                let suppressed = notice_suppressed(context.host.as_ref(), &state, notice);
                (allowed, suppressed)
            }
            Err(_) => (false, false),
        };
        if !allowed {
            break;
        }
        match context
            .push
            .readiness(notice, &subscription, &live_now, suppressed)
            .await
        {
            Readiness::Muted => {
                if suppressed {
                    break;
                }
                continue;
            }
            Readiness::Gone => continue,
            Readiness::Ready => {}
        }
        match context.push.deliver(&subscription, &payload).await {
            Delivery::Sent => delivered = true,
            Delivery::Gone => context.push.remove(&subscription).await,
            Delivery::CoolingDown { retry_ms } => {
                let host = endpoint_host(&subscription.endpoint);
                tracing::debug!(
                    target: "neha::push",
                    event = "push.delivery",
                    endpoint_host = %host,
                    status = 0,
                    outcome = "backoff",
                    retry_ms,
                    "a push delivery is cooling down"
                );
            }
            Delivery::Failed(kind) => {
                let host = endpoint_host(&subscription.endpoint);
                log_failure(&host, kind);
            }
        }
    }
    delivered
}

fn event_notices(event: &Event, state: &State, projections: &PushNotifications) -> Vec<Notice> {
    match event.kind {
        EventKind::RunFinished => finished(event, state, projections).into_iter().collect(),
        EventKind::RunWaiting => takeover(event, state, projections).into_iter().collect(),
        EventKind::ApprovalRequested => approval(event, state, projections),
        EventKind::VaultRequested => credential(event, state, projections).into_iter().collect(),
        EventKind::QuestionRequested => question(event, state, projections),
        EventKind::MessageAdded => mentions(event, state, projections),
        EventKind::TaskStateChanged => task_notice(event, state, projections).into_iter().collect(),
        EventKind::SummonAdded => summon(event, state, projections),
        EventKind::AutomationStopped => stopped(event, state).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Collects every projection identifier one batch can name. The backend adds
/// each Run's source/reply/replied Message and Bot, so this stays
/// constant-query work.
fn push_request(events: &[Arc<Event>]) -> PushNotificationRequest {
    let mut runs = HashSet::new();
    let mut messages = HashSet::new();
    let mut bots = HashSet::new();
    let mut tasks = HashSet::new();
    for event in events {
        match event.kind {
            EventKind::RunFinished => {
                if let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) {
                    runs.insert(data.run);
                    if let Some(reply) = data.reply {
                        messages.insert(reply);
                    }
                }
            }
            EventKind::RunWaiting => {
                if let Ok(data) =
                    serde_json::from_value::<neha::record::RunWaiting>(event.data.clone())
                    && data.reason == neha::record::RunWaitReason::ControlRequest
                    && data.answer.is_none()
                {
                    runs.insert(data.run);
                }
            }
            EventKind::ApprovalRequested => {
                if let Ok(data) = serde_json::from_value::<ApprovalRequested>(event.data.clone()) {
                    runs.insert(data.run);
                    bots.insert(data.bot);
                }
            }
            EventKind::VaultRequested => {
                if let Ok(data) = serde_json::from_value::<VaultRequested>(event.data.clone()) {
                    runs.insert(data.run);
                    bots.insert(data.bot);
                }
            }
            EventKind::QuestionRequested => {
                if let Ok(data) = serde_json::from_value::<QuestionRequested>(event.data.clone()) {
                    runs.insert(data.run);
                    bots.insert(data.bot);
                }
            }
            EventKind::MessageAdded => {
                if let Ok(data) = serde_json::from_value::<MessageAdded>(event.data.clone()) {
                    if data.mentions.is_empty() && !data.all_bots {
                        continue;
                    }
                    messages.insert(data.message);
                    if let Author::Bot(bot) = event.author {
                        bots.insert(bot);
                    }
                }
            }
            EventKind::TaskStateChanged => {
                if let Author::Bot(bot) = event.author {
                    bots.insert(bot);
                }
                if let Ok(data) = serde_json::from_value::<TaskStateChanged>(event.data.clone()) {
                    tasks.insert(data.task);
                }
            }
            EventKind::SummonAdded => {
                if let Ok(data) = serde_json::from_value::<SummonAdded>(event.data.clone()) {
                    bots.insert(data.bot);
                    tasks.extend(data.tasks);
                }
            }
            _ => {}
        }
    }
    PushNotificationRequest {
        runs: runs.into_iter().collect(),
        messages: messages.into_iter().collect(),
        bots: bots.into_iter().collect(),
        tasks: tasks.into_iter().collect(),
        task_threads: Vec::new(),
    }
}

#[cfg(test)]
fn projections_from_state(state: &neha_record::state::ReplayState) -> PushNotifications {
    let mut projections = PushNotifications::default();
    for message in state.cold().message_values() {
        projections.messages.insert(
            message.id,
            PushMessage {
                id: message.id,
                chat: message.chat,
                thread: message.thread_id,
                author: message.author,
                mentions: message.mentions.clone(),
                reply_to: message.reply_to,
            },
        );
    }
    for run in state.runs.values() {
        let source = projections.messages.get(&run.message);
        projections.runs.insert(
            run.id,
            PushRun {
                id: run.id,
                chat: run.chat,
                thread: source.and_then(|message| message.thread),
                bot: run.bot,
                acting: run.acting,
                message: run.message,
                source_reply_to: source.and_then(|message| message.reply_to),
                origin: run.origin,
                quiet: run.quiet,
                subagent: run.subagent,
                subagent_parent: run.subagent_parent,
                reply: run.reply,
                presented_view_card: State::view_presented_view_card(run),
                background_running: false,
                deferred_pending: false,
            },
        );
    }
    for bot in state.bots.values() {
        projections.bot_names.insert(bot.id, bot.name.clone());
    }
    for task in state.tasks() {
        projections.tasks.insert(task.task, task.clone());
        projections
            .task_threads
            .insert((task.group, task.root_message));
    }
    projections
}

fn run_route(projections: &PushNotifications, run: Id) -> Option<(&PushRun, &PushMessage)> {
    let run = projections.runs.get(&run)?;
    let source = projections.messages.get(&run.message)?;
    (source.chat == run.chat).then_some((run, source))
}

/// The Notification scope one Conversation owns.
fn notice_scope(container: ContainerKind, conversation: Id, bot: Id) -> NotificationScope {
    match container {
        ContainerKind::Chat => NotificationScope::Bot { bot },
        ContainerKind::Group => NotificationScope::Group {
            group: conversation,
        },
        ContainerKind::Board => NotificationScope::Board {
            board: conversation,
        },
    }
}

/// Builds the content-free Notification title for a Bot event, pairing the Bot
/// name with its Group or Board name when the work happened in a shared container.
fn bot_notice_title(
    state: &State,
    container: ContainerKind,
    conversation: Id,
    bot_name: &str,
) -> String {
    let bot = bot_name.trim();
    let container_name = match container {
        ContainerKind::Chat => None,
        ContainerKind::Group => state
            .groups
            .get(&conversation)
            .map(|group| group.name.trim()),
        ContainerKind::Board => state
            .boards
            .get(&conversation)
            .map(|board| board.name.trim()),
    }
    .filter(|name| !name.is_empty());
    match container_name {
        Some(name) if !bot.is_empty() && name != bot => format!("{bot} · {name}"),
        Some(name) if bot.is_empty() => name.to_owned(),
        _ => bot.to_owned(),
    }
}

fn finished(event: &Event, state: &State, projections: &PushNotifications) -> Option<Notice> {
    let data: RunFinished = serde_json::from_value(event.data.clone()).ok()?;
    let (run, source) = run_route(projections, data.run)?;
    if run.quiet || run.subagent.is_some() {
        return None;
    }
    if run.origin == RunOrigin::Automation
        && data.status == RunStatus::Failed
        && data.error.as_deref() == Some(neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL)
    {
        return None;
    }
    let reply = data.reply.or(run.reply);
    if data.status == RunStatus::Succeeded && reply.is_none() && !run.presented_view_card {
        return None;
    }
    if !matches!(data.status, RunStatus::Succeeded | RunStatus::Failed) {
        return None;
    }
    let thread_root = run.thread.or(source.thread).unwrap_or(source.id);
    let task_run = projections.task_threads.contains(&(run.chat, thread_root));
    if task_run
        && (run.origin == RunOrigin::BoardTask
            || (matches!(
                run.origin,
                RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
            ) && run.subagent_parent.is_some()))
    {
        return None;
    }
    let container = state.container_kind(run.chat)?;
    let account = if run.origin == RunOrigin::Automation {
        state.automation_for_run(run.id)?.creator
    } else if run.origin == RunOrigin::ProcessEvent {
        run.acting
    } else if container != ContainerKind::Chat {
        let Author::User(author) = source.author else {
            return None;
        };
        let addressed = source.mentions.contains(&run.bot)
            || source.reply_to.is_some_and(|reply| {
                projections
                    .messages
                    .get(&reply)
                    .is_some_and(|message| message.author == Author::Bot(run.bot))
            });
        if !addressed || event.acting != Some(run.acting) {
            return None;
        }
        author
    } else {
        if source.author != Author::User(run.acting) || event.acting != Some(run.acting) {
            return None;
        }
        run.acting
    };
    if !state.reads_conversation(run.chat, account) {
        return None;
    }
    if container == ContainerKind::Chat {
        state.can_use_bot(run.bot, account)?;
    }
    let title = bot_notice_title(
        state,
        container,
        run.chat,
        projections.bot_names.get(&run.bot)?,
    );
    if let Some(reply) = reply {
        let message = projections.messages.get(&reply)?;
        if message.chat != run.chat {
            return None;
        }
    }
    let thread = run.thread.or(source.thread);
    let mut url = format!("/?chat={}", run.chat);
    if let Some(thread) = thread {
        url.push_str(&format!("&thread={thread}"));
    }
    if let Some(message) = reply {
        url.push_str(&format!("&message={message}"));
    }
    let failed = data.status == RunStatus::Failed;
    let tier = if failed {
        NoticeTier::T1
    } else if run.origin == RunOrigin::ProcessEvent {
        // T3a: a succeeded process-event follow-up stays silent.
        return None;
    } else if run.origin == RunOrigin::Automation {
        NoticeTier::T2
    } else if container == ContainerKind::Chat {
        // T3a when a background process, deferred wake, or Subagent is still
        // continuing the conversation.
        if data.subagents_pending || run.background_running || run.deferred_pending {
            return None;
        }
        NoticeTier::T2
    } else {
        // T3a: ordinary Group and Board Run ends stay silent.
        return None;
    };
    let (kind, tag, attention) = if failed {
        (
            "failed",
            summon_tag(run.chat, thread),
            crate::presence::NoticeKind::Result,
        )
    } else {
        (
            "finished",
            update_tag(run.chat),
            crate::presence::NoticeKind::Result,
        )
    };
    Some(Notice {
        account,
        actor: None,
        bot: Some(run.bot),
        conversation: run.chat,
        thread,
        scope: notice_scope(container, run.chat, run.bot),
        attention,
        title,
        kind,
        url,
        tag,
        run: state.runs.contains_key(&run.id).then_some(run.id),
        source_run: Some(run.id),
        tier,
        count: None,
    })
}

fn task_notice(event: &Event, state: &State, projections: &PushNotifications) -> Option<Notice> {
    let data: TaskStateChanged = serde_json::from_value(event.data.clone()).ok()?;
    // Default Group/Board Task completion is T3a (0 OS notifications).
    if data.state != TaskState::Failed {
        return None;
    }
    let Author::Bot(bot) = event.author else {
        return None;
    };
    let task = projections.tasks.get(&data.task)?;
    let container = state.container_kind(task.group)?;
    if !state.reads_conversation(task.group, task.owner) {
        return None;
    }
    let title = bot_notice_title(
        state,
        container,
        task.group,
        projections.bot_names.get(&bot)?,
    );
    Some(Notice {
        account: task.owner,
        actor: None,
        bot: Some(bot),
        conversation: task.group,
        thread: Some(task.thread),
        scope: notice_scope(container, task.group, bot),
        attention: crate::presence::NoticeKind::Result,
        title,
        kind: "failed",
        url: format!("/?chat={}&thread={}", task.group, task.thread),
        tag: summon_tag(task.group, Some(task.thread)),
        run: None,
        source_run: data.run,
        tier: NoticeTier::T1,
        count: None,
    })
}

fn takeover(event: &Event, state: &State, projections: &PushNotifications) -> Option<Notice> {
    let data: neha::record::RunWaiting = serde_json::from_value(event.data.clone()).ok()?;
    if data.reason != neha::record::RunWaitReason::ControlRequest || data.answer.is_some() {
        return None;
    }
    let (run, source) = run_route(projections, data.run)?;
    if run.quiet || run.subagent.is_some() {
        return None;
    }
    if event.acting != Some(run.acting) {
        return None;
    }
    let title = projections.bot_names.get(&run.bot)?;
    waiting_notice_for(
        state,
        run.acting,
        run.bot,
        run.chat,
        "control_request",
        &format!("control_request={}", data.request.unwrap_or(data.run)),
        run,
        source,
        title,
    )
}

fn approval(event: &Event, state: &State, projections: &PushNotifications) -> Vec<Notice> {
    let Some(data) = serde_json::from_value::<ApprovalRequested>(event.data.clone()).ok() else {
        return Vec::new();
    };
    if event.acting != Some(data.acting) {
        return Vec::new();
    }
    let Some((run, source)) = run_route(projections, data.run) else {
        return Vec::new();
    };
    let Some(title) = projections.bot_names.get(&data.bot) else {
        return Vec::new();
    };
    let mut computers = vec![data.computer];
    if data.tool == "transfer_file"
        && let Some(source) = data.transfer_from
        && source != data.computer
    {
        computers.push(source);
    }
    let local_owners: Vec<Id> = computers
        .into_iter()
        .filter_map(|computer| state.computers.get(&computer))
        .filter(|computer| computer.kind == "local")
        .map(|computer| computer.owner)
        .collect();
    let recipients = state.approval_direct_recipients(
        data.chat,
        data.bot,
        data.acting,
        data.reason == neha::record::ApprovalReason::SpaceManagement,
        &local_owners,
    );
    recipients
        .into_iter()
        .filter_map(|account| {
            waiting_notice_for(
                state,
                account,
                data.bot,
                data.chat,
                "approval",
                &format!("approval={}", data.approval),
                run,
                source,
                title,
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn waiting_notice_for(
    state: &State,
    account: Id,
    bot: Id,
    chat: Id,
    kind: &'static str,
    target: &str,
    run: &PushRun,
    source: &PushMessage,
    title: &str,
) -> Option<Notice> {
    if run.chat != chat || !state.reads_conversation(chat, account) {
        return None;
    }
    let container = state.container_kind(chat)?;
    if container == ContainerKind::Chat {
        state.can_use_bot(bot, account)?;
    }
    let thread = run.thread.or(source.thread).filter(|t| {
        container == ContainerKind::Board || source.reply_to.is_some() || *t != source.id
    });

    Some(Notice {
        account,
        actor: None,
        bot: Some(bot),
        conversation: chat,
        thread,
        scope: notice_scope(container, chat, bot),
        attention: crate::presence::NoticeKind::Waiting,
        title: bot_notice_title(state, container, chat, title),
        kind,
        url: match thread {
            Some(thread) => format!("/?chat={chat}&thread={thread}&{target}"),
            None => format!("/?chat={chat}&{target}"),
        },
        tag: summon_tag(chat, thread),
        run: state.runs.contains_key(&run.id).then_some(run.id),
        source_run: Some(run.id),
        tier: NoticeTier::T1,
        count: None,
    })
}

/// A credential request the Bot waits for: the User answers it in the Chat.
///
/// The notice names the Bot and nothing of the work: like an Approval's, the
/// title is the Bot's name alone. The request's label and purpose are the
/// Chat's content, and the value does not exist yet; the link opens the Chat
/// where the User answers.
fn credential(event: &Event, state: &State, projections: &PushNotifications) -> Option<Notice> {
    let data: VaultRequested = serde_json::from_value(event.data.clone()).ok()?;
    if event.acting != Some(data.acting) {
        return None;
    }
    let (run, source) = run_route(projections, data.run)?;
    let title = projections.bot_names.get(&data.bot)?;
    waiting_notice_for(
        state,
        data.acting,
        data.bot,
        data.chat,
        "credential",
        &format!("credential={}", data.request),
        run,
        source,
        title,
    )
}

/// A Question the acting User answers in the Chat.
fn question(event: &Event, state: &State, projections: &PushNotifications) -> Vec<Notice> {
    let Some(data) = serde_json::from_value::<QuestionRequested>(event.data.clone()).ok() else {
        return Vec::new();
    };
    if event.acting != Some(data.acting) {
        return Vec::new();
    }
    let Some((run, source)) = run_route(projections, data.run) else {
        return Vec::new();
    };
    let Some(title) = projections.bot_names.get(&data.bot) else {
        return Vec::new();
    };
    let recipients = state.question_direct_recipients(data.chat, data.bot, data.acting);
    recipients
        .into_iter()
        .filter_map(|account| {
            waiting_notice_for(
                state,
                account,
                data.bot,
                data.chat,
                "question",
                &format!("question={}", data.question),
                run,
                source,
                title,
            )
        })
        .collect()
}

fn stopped(event: &Event, state: &State) -> Option<Notice> {
    let data: AutomationStopped = serde_json::from_value(event.data.clone()).ok()?;
    let group = state
        .groups
        .get(&data.conversation)
        .filter(|_| state.user_in_group(data.conversation, data.creator));
    let (scope, url) = match group {
        Some(group) => (
            NotificationScope::Group { group: group.id },
            format!("/?chat={}", group.id),
        ),
        None => (NotificationScope::Space, "/".to_owned()),
    };
    Some(Notice {
        account: data.creator,
        actor: None,
        bot: Some(data.bot),
        conversation: data.conversation,
        thread: None,
        scope,
        attention: crate::presence::NoticeKind::Address,
        title: "Automation stopped".to_owned(),
        kind: "automation_stopped",
        url,
        tag: summon_tag(data.conversation, None),
        run: None,
        source_run: None,
        tier: NoticeTier::T1,
        count: None,
    })
}

fn summon(event: &Event, state: &State, projections: &PushNotifications) -> Vec<Notice> {
    let Ok(data) = serde_json::from_value::<SummonAdded>(event.data.clone()) else {
        return Vec::new();
    };
    let Some(container) = state.container_kind(data.chat) else {
        return Vec::new();
    };
    let Some(bot_name) = projections.bot_names.get(&data.bot) else {
        return Vec::new();
    };
    let title = bot_notice_title(state, container, data.chat, bot_name);
    let mut recipients: Vec<Id> = if !data.users.is_empty() {
        data.users.clone()
    } else if !data.tasks.is_empty() {
        let mut recipients = Vec::new();
        for task in &data.tasks {
            if let Some(view) = projections.tasks.get(task)
                && !recipients.contains(&view.owner)
            {
                recipients.push(view.owner);
            }
        }
        if !recipients.contains(&data.acting) {
            recipients.push(data.acting);
        }
        recipients
    } else {
        vec![data.acting]
    };
    recipients.sort_unstable();
    recipients.dedup();
    let kind = match data.kind {
        Some(SummonKind::Decision) => "summon_decision",
        Some(SummonKind::Advice) => "summon_advice",
        Some(SummonKind::Material) => "summon_material",
        Some(SummonKind::Review) => "summon_review",
        None => "summon",
    };
    let thread = data.thread;
    let tag = summon_tag(data.chat, thread);
    let mut url = format!("/?chat={}", data.chat);
    if let Some(thread) = thread {
        url.push_str(&format!("&thread={thread}"));
    }
    url.push_str(&format!("&message={}", data.message));
    recipients
        .into_iter()
        .filter_map(|account| {
            if !state.reads_conversation(data.chat, account) {
                return None;
            }
            if container == ContainerKind::Chat {
                state.can_use_bot(data.bot, account)?;
            }
            Some(Notice {
                account,
                actor: None,
                bot: Some(data.bot),
                conversation: data.chat,
                thread,
                scope: notice_scope(container, data.chat, data.bot),
                attention: crate::presence::NoticeKind::Result,
                title: title.clone(),
                kind,
                url: url.clone(),
                tag: tag.clone(),
                run: None,
                source_run: Some(data.run),
                tier: NoticeTier::T1,
                count: None,
            })
        })
        .collect()
}

fn mentions(event: &Event, state: &State, projections: &PushNotifications) -> Vec<Notice> {
    // A Bot's free-text `@` never pushes a User; structured summons are the
    // only Bot-to-User call. Fail closed on any Bot-authored mention.
    let Author::User(author) = event.author else {
        return Vec::new();
    };
    let Ok(data) = serde_json::from_value::<MessageAdded>(event.data.clone()) else {
        return Vec::new();
    };
    let Some(message) = projections.messages.get(&data.message) else {
        return Vec::new();
    };
    if message.chat != data.chat {
        return Vec::new();
    }
    let Some(container) = state.container_kind(data.chat) else {
        return Vec::new();
    };
    let (mut users, title) = match container {
        ContainerKind::Group => {
            let Some(group) = state.groups.get(&data.chat) else {
                return Vec::new();
            };
            let public = group.public();
            let users = data
                .mentions
                .iter()
                .filter(|user| {
                    group.members.iter().any(
                        |member| matches!(member.member, GroupMemberRef::User { id } if id == **user),
                    ) || (public && state.users.contains_key(user))
                })
                .copied()
                .collect::<Vec<_>>();
            (users, group.name.clone())
        }
        ContainerKind::Board => {
            let Some(board) = state.boards.get(&data.chat) else {
                return Vec::new();
            };
            let users = data
                .mentions
                .iter()
                .filter(|user| {
                    state.users.contains_key(user) && board.grants().user_role(**user).is_some()
                })
                .copied()
                .collect::<Vec<_>>();
            (users, board.name.clone())
        }
        ContainerKind::Chat => return Vec::new(),
    };
    users.sort_unstable();
    users.dedup();
    let scope = match container {
        ContainerKind::Group => NotificationScope::Group { group: data.chat },
        ContainerKind::Board => NotificationScope::Board { board: data.chat },
        ContainerKind::Chat => return Vec::new(),
    };
    let actor = state
        .users
        .get(&author)
        .map(|user| user.display_name.clone());
    let thread = message.thread.filter(|t| {
        container == ContainerKind::Board || message.reply_to.is_some() || *t != message.id
    });
    let url = match thread {
        Some(thread) => format!(
            "/?chat={}&thread={thread}&message={}",
            data.chat, data.message
        ),
        None => format!("/?chat={}&message={}", data.chat, data.message),
    };
    let mut all_readers: Vec<Id> = match container {
        ContainerKind::Group => {
            let mut readers = state
                .groups
                .get(&data.chat)
                .map(|group| group.grants().user_ids())
                .unwrap_or_default();
            if state
                .groups
                .get(&data.chat)
                .is_some_and(|group| group.everyone.is_some())
            {
                readers.extend(
                    state
                        .users
                        .keys()
                        .copied()
                        .filter(|user| state.reads_conversation(data.chat, *user)),
                );
            }
            readers
        }
        ContainerKind::Board => {
            let mut readers = state
                .boards
                .get(&data.chat)
                .map(|board| board.grants().user_ids())
                .unwrap_or_default();
            if state
                .boards
                .get(&data.chat)
                .is_some_and(|board| board.everyone.is_some())
            {
                readers.extend(
                    state
                        .users
                        .keys()
                        .copied()
                        .filter(|user| state.reads_conversation(data.chat, *user)),
                );
            }
            readers
        }
        ContainerKind::Chat => Vec::new(),
    };
    all_readers.sort_unstable();
    all_readers.dedup();
    let broadcast = data.all_bots
        || (!users.is_empty()
            && users.len() > 1
            && all_readers.iter().all(|user| users.contains(user)));
    if broadcast {
        let recipients: Vec<Id> = all_readers
            .into_iter()
            .filter(|user| *user != author)
            .collect();
        return recipients
            .into_iter()
            .map(|account| Notice {
                account,
                actor: actor.clone(),
                bot: None,
                conversation: data.chat,
                thread,
                scope,
                attention: crate::presence::NoticeKind::Result,
                title: title.clone(),
                kind: "announcement",
                url: url.clone(),
                tag: update_tag(data.chat),
                run: None,
                source_run: None,
                tier: NoticeTier::T2,
                count: None,
            })
            .collect();
    }
    users
        .into_iter()
        .filter(|account| *account != author)
        .map(|account| Notice {
            account,
            actor: actor.clone(),
            bot: None,
            conversation: data.chat,
            thread,
            scope,
            attention: crate::presence::NoticeKind::Address,
            title: title.clone(),
            kind: "message",
            url: url.clone(),
            tag: summon_tag(data.chat, thread),
            run: None,
            source_run: None,
            tier: NoticeTier::T1,
            count: None,
        })
        .collect()
}

fn validate_subscription_with_policy(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    policy: AddressPolicy,
) -> Result<(), SubscribeError> {
    if endpoint.len() > MAX_ENDPOINT_BYTES {
        return Err(SubscribeError::Invalid("the endpoint is too long"));
    }
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return Err(SubscribeError::Invalid("the endpoint is not a URL"));
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SubscribeError::Invalid("the endpoint carries credentials"));
    }
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    // `host_str` keeps the brackets around an IPv6 literal.
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let address = bare.parse::<std::net::IpAddr>().ok();
    let loopback = bare == "localhost" || address.is_some_and(|address| address.is_loopback());
    let testing = policy.allow_loopback && url.scheme() == "http" && loopback;
    // Push services are HTTPS. Loopback HTTP exists only for a test Space
    // whose address policy explicitly admits a fake device beside it.
    if url.scheme() != "https" && !testing {
        return Err(SubscribeError::Invalid("the endpoint must use HTTPS"));
    }
    // The endpoint comes from a signed-in User, but it must not turn the Space
    // into a probe of its own host or private network. A public https name is
    // still resolved by the machine; redirects are disabled at delivery.
    if !testing && !public_destination(host, address, policy) {
        return Err(SubscribeError::Invalid(
            "the endpoint must be a public push service",
        ));
    }
    let Ok(public) = URL_SAFE_NO_PAD.decode(p256dh) else {
        return Err(SubscribeError::Invalid("the p256dh key is not base64url"));
    };
    if public.len() != 65 || PublicKey::from_sec1_bytes(&public).is_err() {
        return Err(SubscribeError::Invalid("the p256dh key is not P-256"));
    }
    let Ok(auth) = URL_SAFE_NO_PAD.decode(auth) else {
        return Err(SubscribeError::Invalid("the auth secret is not base64url"));
    };
    if auth.len() != 16 {
        return Err(SubscribeError::Invalid("the auth secret must be 16 bytes"));
    }

    Ok(())
}

/// Whether a push destination is a public name or address, not this host or a
/// private network. A name can still resolve privately; the Space sends only to
/// an endpoint its signed-in owner registered, and redirects stay disabled.
fn public_destination(
    host: &str,
    address: Option<std::net::IpAddr>,
    policy: AddressPolicy,
) -> bool {
    if let Some(address) = address {
        return public_address(address) || (policy.allow_benchmark && benchmark_address(address));
    }
    !(host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local"))
}

fn benchmark_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let octets = address.octets();
            octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
        }
        IpAddr::V6(_) => false,
    }
}

fn public_address(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(address) => public_ipv4(address),
        std::net::IpAddr::V6(address) => {
            if let Some(address) = address.to_ipv4_mapped() {
                return public_ipv4(address);
            }
            // Start from global unicast (2000::/3), then remove the special
            // ranges inside it. Site-local fec0::/10 and discard-only 100::/64
            // are outside global unicast and therefore already refused.
            let segments = address.segments();
            if segments[0] & 0xe000 != 0x2000 {
                return false;
            }
            !((segments[0] == 0x2001
                && (segments[1] == 0x0db8
                    || segments[1] == 0x0000
                    || segments[1] == 0x0002
                    || (segments[1] & 0xfff0) == 0x0010
                    || (segments[1] & 0xfff0) == 0x0020))
                || segments[0] == 0x2002
                || (segments[0] == 0x3fff && (segments[1] & 0xf000) == 0))
        }
    }
}

/// The IPv4 ranges that are not globally routable. This is deliberately
/// explicit: a resolver result and a literal take the same path.
fn public_ipv4(address: std::net::Ipv4Addr) -> bool {
    let octets = address.octets();
    let shared = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let protocol = octets[0] == 192 && octets[1] == 0 && (octets[2] == 0 || octets[2] == 2);
    let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let documentation = (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
    let relay = octets[0] == 192 && octets[1] == 88 && octets[2] == 99;
    !(octets[0] == 0
        || octets[0] == 10
        || octets[0] == 127
        || shared
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
        || protocol
        || benchmark
        || documentation
        || relay
        || octets[0] >= 224)
}

fn vapid_public(key: &[u8; 32]) -> Option<String> {
    let private = URL_SAFE_NO_PAD.encode(key);
    let partial = VapidSignatureBuilder::from_base64_no_sub(&private).ok()?;
    Some(URL_SAFE_NO_PAD.encode(partial.get_public_key()))
}

fn endpoint_host(endpoint: &str) -> String {
    reqwest::Url::parse(endpoint)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "the push service".to_owned())
}

fn log_failure(host: &str, kind: FailureKind) {
    if kind == FailureKind::DnsNonPublic {
        tracing::warn!(
            target: "neha::push",
            event = "push.fail",
            endpoint_host = %host,
            error_kind = kind.as_str(),
            status = kind.status(),
            hint = "docs/notifications.md#self-hosting-proxies",
            "a push endpoint resolved only to a non-public address"
        );
    } else {
        tracing::warn!(
            target: "neha::push",
            event = "push.fail",
            endpoint_host = %host,
            error_kind = kind.as_str(),
            status = kind.status(),
            "a push could not be delivered"
        );
    }
}

/// A subscription, mute, or state request was refused.
#[derive(Debug)]
pub(crate) enum SubscribeError {
    /// The request names something the Space will not store.
    Invalid(&'static str),
    /// The Space already holds its limit of devices.
    TooMany,
    /// The subscription set could not be written.
    Store,
}

impl SubscribeError {
    /// The message a client reads.
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::Invalid(message) => message,
            Self::TooMany => "too many subscribed devices",
            Self::Store => "the push subscriptions could not be saved",
        }
    }
}

#[cfg(test)]
mod tests;
