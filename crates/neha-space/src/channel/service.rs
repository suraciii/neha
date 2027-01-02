//! The Space's channel state: connections, QR login, and short tags.
//!
//! The connection rows live in one auxiliary table; the bot token lives in
//! `space_secrets` under the row's name. This type keeps the readable copy in
//! memory so inbound routing and outbound delivery never open the database on
//! the Message path.
#[cfg(test)]
use neha_record_sql::store::Store;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use neha::id::Id;
use neha_channel::telegram::{TelegramClient, TelegramConfig};
use neha_channel::weixin::{WeixinClient, WeixinConfig};
use neha_channel::{ChannelError, ChannelKind};

use super::{
    AUTH_TTL_SECONDS, AUTH_TTL_US, MAX_PENDING_AUTH_PER_USER, STATUS_ACTIVE, STATUS_DISABLED,
    STATUS_PAUSED, STATUS_REAUTH_REQUIRED, SYNC_CHANNEL_ONLY, SYNC_SMART, SYNC_WECHAT_ONLY,
    now_micros, secret_name_for,
};
use crate::error::ApiError;
use crate::secrets::{Secrets, SecretsError};
use neha_record_sql::store::{
    StoredChannelConnection, StoredChannelDeliveredCard, StoredChannelMissedNotice,
};

/// How a connection delivers proactive work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// Deliver channel-originated work always, and desktop or Automation work
    /// only while the desktop is away.
    Smart,
    /// Deliver only work the external channel started.
    WechatOnly,
}

impl SyncMode {
    /// Returns the wire spelling for one channel kind.
    ///
    /// WeChat preserves the legacy `wechat_only` spelling for backward
    /// compatibility; Telegram uses the channel-neutral `channel_only`.
    pub(crate) const fn as_str_for(self, kind: ChannelKind) -> &'static str {
        match (self, kind) {
            (Self::Smart, _) => SYNC_SMART,
            (Self::WechatOnly, ChannelKind::Weixin) => SYNC_WECHAT_ONLY,
            (Self::WechatOnly, ChannelKind::Telegram) => SYNC_CHANNEL_ONLY,
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "smart" => Some(Self::Smart),
            "wechat_only" | "channel_only" => Some(Self::WechatOnly),
            _ => None,
        }
    }
}

/// The lifecycle state of one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelStatus {
    /// Polling and delivering.
    Active,
    /// A temporary pause; the token is still valid.
    Paused,
    /// The token was rejected; the User must scan again.
    ReauthRequired,
    /// The connection was ended.
    Disabled,
}

impl ChannelStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Active => STATUS_ACTIVE,
            Self::Paused => super::STATUS_PAUSED,
            Self::ReauthRequired => STATUS_REAUTH_REQUIRED,
            Self::Disabled => STATUS_DISABLED,
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "active" => Self::Active,
            "paused" => Self::Paused,
            "reauth_required" => Self::ReauthRequired,
            _ => Self::Disabled,
        }
    }
}

/// One connection as this process reads it.
#[derive(Clone)]
pub struct ChannelConnection {
    pub id: Id,
    pub user_id: Id,
    pub kind: ChannelKind,
    pub target_bot_id: Option<Id>,
    pub external_bot_id: String,
    pub external_user_id: String,
    pub base_url: String,
    pub sync_cursor: String,
    pub last_context_token: String,
    pub last_inbound_at: Option<i64>,
    pub sync_mode: SyncMode,
    pub status: ChannelStatus,
    pub token_generation: i64,
    pub paused_until: Option<i64>,
    pub last_error: Option<String>,
    pub poller_pod_id: Option<String>,
    pub poller_lease_until: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    /// The bot token, read from the sealed secret on open. Never serialized.
    pub token: Option<String>,
}

impl std::fmt::Debug for ChannelConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelConnection")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("kind", &self.kind)
            .field("target_bot_id", &self.target_bot_id)
            .field("external_bot_id", &self.external_bot_id)
            .field("external_user_id", &self.external_user_id)
            .field("base_url", &self.base_url)
            .field("sync_mode", &self.sync_mode)
            .field("status", &self.status)
            .field("token_generation", &self.token_generation)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .finish_non_exhaustive()
    }
}

/// Maximum bounded missed notices kept per WeChat connection while the
/// 24-hour proactive window is closed.
pub(crate) const MAX_MISSED_NOTICES_PER_CONNECTION: usize = 20;

/// The kind of waiting card a connection actually received.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeliveredCardKind {
    /// An Approval that waits for allow or deny.
    Approval,
    /// A Question that waits for an answer.
    Question,
    /// A control request.
    ControlRequest,
    /// A Credential request.
    Vault,
}

impl DeliveredCardKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::ControlRequest => "control_request",
            Self::Vault => "credential",
        }
    }

    pub(crate) const fn storage_names(self) -> &'static [&'static str] {
        match self {
            Self::Approval => &["approval"],
            Self::Question => &["question"],
            Self::ControlRequest => &["control_request", "takeover"],
            Self::Vault => &["credential", "vault"],
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "approval" => Some(Self::Approval),
            "question" => Some(Self::Question),
            "control_request" | "takeover" => Some(Self::ControlRequest),
            "credential" | "vault" => Some(Self::Vault),
            _ => None,
        }
    }
}

/// One waiting card this process successfully delivered to a connection.
///
/// The registry is process memory only: after a restart a card that was not
/// redelivered cannot be answered with a bare reply, while its `#A`/`#Q` tag
/// still addresses it through the Record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeliveredCard {
    /// What the card asks.
    pub kind: DeliveredCardKind,
    /// The Approval, Question, takeover request, or Credential request id.
    pub id: Id,
}

impl ChannelConnection {
    fn from_stored(row: StoredChannelConnection) -> Self {
        let kind = ChannelKind::parse(&row.channel_kind).unwrap_or(ChannelKind::Weixin);
        let sync_mode = SyncMode::parse(&row.sync_mode).unwrap_or(SyncMode::Smart);
        let status = ChannelStatus::parse(&row.status);
        Self {
            id: row.id,
            user_id: row.user_id,
            kind,
            target_bot_id: row.target_bot_id,
            external_bot_id: row.external_bot_id,
            external_user_id: row.external_user_id,
            base_url: row.base_url,
            sync_cursor: row.sync_cursor,
            last_context_token: row.last_context_token,
            last_inbound_at: row.last_inbound_at,
            sync_mode,
            status,
            token_generation: row.token_generation,
            paused_until: row.paused_until,
            last_error: row.last_error,
            poller_pod_id: row.poller_pod_id,
            poller_lease_until: row.poller_lease_until,
            created_at: row.created_at,
            updated_at: row.updated_at,
            token: None,
        }
    }

    pub(crate) fn to_stored(&self) -> StoredChannelConnection {
        StoredChannelConnection {
            id: self.id,
            user_id: self.user_id,
            channel_kind: self.kind.as_str().to_owned(),
            target_bot_id: self.target_bot_id,
            external_bot_id: self.external_bot_id.clone(),
            external_user_id: self.external_user_id.clone(),
            base_url: self.base_url.clone(),
            sync_cursor: self.sync_cursor.clone(),
            last_context_token: self.last_context_token.clone(),
            last_inbound_at: self.last_inbound_at,
            sync_mode: self.sync_mode.as_str_for(self.kind).to_owned(),
            status: self.status.as_str().to_owned(),
            token_generation: self.token_generation,
            paused_until: self.paused_until,
            last_error: self.last_error.clone(),
            poller_pod_id: self.poller_pod_id.clone(),
            poller_lease_until: self.poller_lease_until,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    /// Whether a proactive message may still reach this connection.
    ///
    /// WeChat requires an active connection, a context token, and inbound
    /// activity within the 24-hour window. Telegram has no 24-hour window once
    /// the User completes 1:1 `/start` pairing.
    pub(crate) fn proactive_window_open(&self, now: i64) -> bool {
        if self.status != ChannelStatus::Active {
            return false;
        }
        match self.kind {
            ChannelKind::Weixin => {
                !self.last_context_token.trim().is_empty()
                    && self
                        .last_inbound_at
                        .is_some_and(|at| now.saturating_sub(at) <= super::PROACTIVE_WINDOW_US)
            }
            ChannelKind::Telegram => !self.external_user_id.trim().is_empty(),
        }
    }

    /// The Bot this connection currently posts to: the explicit override when
    /// usable, else the User's Primary Bot when usable, else None.
    pub fn target_bot(&self, state: &neha_record::state::State) -> Option<Id> {
        self.target_bot_id
            .filter(|bot| bot_usable(state, self.user_id, *bot))
            .or_else(|| {
                state
                    .primary_bot(self.user_id)
                    .filter(|bot| bot_usable(state, self.user_id, *bot))
            })
    }

    /// Whether the connection currently follows the Primary Bot slot.
    pub fn follows_primary(&self) -> bool {
        self.target_bot_id.is_none()
    }
}

/// One QR login the Space is waiting on.
struct PendingAuth {
    user: Id,
    qrcode: String,
    api_base: String,
    target_bot: Option<Id>,
    started_at: i64,
}

/// One Telegram Bot Token + `/start <code>` pairing session in process memory.
struct PendingTelegramAuth {
    user: Id,
    bot_token: String,
    bot_username: String,
    api_base: String,
    pairing_code: String,
    offset: Option<i64>,
    target_bot: Option<Id>,
    started_at: i64,
}

#[derive(Default)]
struct ChannelState {
    connections: HashMap<Id, ChannelConnection>,
    pending: HashMap<Id, PendingAuth>,
    pending_telegram: HashMap<Id, PendingTelegramAuth>,
}

/// Drops every expired QR login and the oldest ones beyond one User's bound.
///
/// Expired entries belong to no User any more, so cleaning only the caller's
/// entries would let another User's abandoned scans stay in memory forever.
fn prune_pending_auth(state: &mut ChannelState, user: Id, now: i64) {
    state
        .pending
        .retain(|_, pending| now.saturating_sub(pending.started_at) < AUTH_TTL_US);
    let mut held = state
        .pending
        .iter()
        .filter(|(_, pending)| pending.user == user)
        .map(|(id, pending)| (pending.started_at, *id))
        .collect::<Vec<_>>();
    held.sort_unstable();
    // The new scan replaces the oldest one when the bound is reached.
    while held.len() >= MAX_PENDING_AUTH_PER_USER {
        let (_, oldest) = held.remove(0);
        state.pending.remove(&oldest);
    }
}

fn prune_pending_telegram_auth(state: &mut ChannelState, user: Id, now: i64) {
    state
        .pending_telegram
        .retain(|_, pending| now.saturating_sub(pending.started_at) < AUTH_TTL_US);
    let mut held = state
        .pending_telegram
        .iter()
        .filter(|(_, pending)| pending.user == user)
        .map(|(id, pending)| (pending.started_at, *id))
        .collect::<Vec<_>>();
    held.sort_unstable();
    while held.len() >= MAX_PENDING_AUTH_PER_USER {
        let (_, oldest) = held.remove(0);
        state.pending_telegram.remove(&oldest);
    }
}

/// The result of starting one Telegram pairing session.
pub(crate) struct StartedTelegramAuth {
    pub auth_id: Id,
    pub bot_username: String,
    pub deep_link: String,
    pub pairing_code: String,
    pub expires_in_seconds: i64,
}

/// A 64-bit FNV-1a seed for one Approval's persisted tag.
fn approval_seed(connection: Id, approval: Id) -> u64 {
    let seed = format!("{connection}:{approval}");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in seed.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The result of starting one QR login.
pub(crate) struct StartedAuth {
    pub auth_id: Id,
    pub qrcode_content: String,
    /// The QR code's remaining life, in seconds.
    pub expires_in_seconds: i64,
}

/// The result of polling one QR login.
pub(crate) struct PolledAuth {
    pub status: &'static str,
    pub connection: Option<ChannelConnection>,
}

/// The Space's channel state.
pub struct Channels {
    store: Arc<dyn neha_record_sql::store::RecordBackend>,
    secrets: Arc<Secrets>,
    security: crate::config::SecurityPolicy,
    /// Built on first channel request so Spaces without external channels do
    /// not initialize TLS root stores at startup.
    http_weixin: std::sync::OnceLock<Option<reqwest::Client>>,
    http_telegram: std::sync::OnceLock<Option<reqwest::Client>>,
    weixin_enabled: bool,
    telegram_enabled: bool,
    state: RwLock<ChannelState>,
    /// Serializes on-demand loads after a startup connection-row read failed.
    ///
    /// Lock order is `loading` -> `lifecycle` -> `state`: a load holds the
    /// lifecycle lock while it reads and installs the snapshot, and the
    /// operations that change the cached connection set hold `lifecycle` too.
    loading: tokio::sync::Mutex<()>,
    /// Whether the connection rows have been loaded into `state`.
    connections_loaded: AtomicBool,
    /// The typing ticket of each WeChat connection, fetched once and reused.
    typing_tickets: RwLock<HashMap<Id, String>>,
    /// The last BCP-47 language tag observed on inbound updates per connection.
    inbound_languages: RwLock<HashMap<Id, String>>,
    /// Cached persisted User UI locales (`user_locales`), refreshed on write
    /// and read-through from SQL on asynchronous channel delivery.
    user_locales: RwLock<HashMap<Id, String>>,
    /// Waiting cards actually delivered to each connection in this process.
    delivered: RwLock<HashMap<Id, Vec<DeliveredCard>>>,
    /// One serial send queue per connection so messages keep their order.
    send_locks: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes a login confirmation against a disconnect or lifecycle end.
    /// Without it, two concurrent confirmations can both read the same old
    /// generation and leave the cache and the row naming different tokens.
    lifecycle: tokio::sync::Mutex<()>,
    /// Per-instance mock iLink origin override for tests.
    #[cfg(any(test, feature = "test-support"))]
    test_api_base: Mutex<Option<String>>,
    /// Per-instance mock Telegram Bot API origin override for tests.
    #[cfg(any(test, feature = "test-support"))]
    test_telegram_api_base: Mutex<Option<String>>,
    /// Per-instance waiting-card merge window override (in microseconds; 0 = default).
    #[cfg(any(test, feature = "test-support"))]
    waiting_batch_window_us: std::sync::atomic::AtomicI64,
}

impl Channels {
    /// Opens the channel state with an explicit operator switch for all kinds.
    #[cfg(test)]
    pub(crate) async fn open_with_enabled(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        security: &crate::config::SecurityPolicy,
        enabled: bool,
    ) -> Arc<Self> {
        Self::open_with_kinds(store, secrets, security, enabled, enabled).await
    }

    /// Opens the channel state with independent per-channel operator switches.
    pub(crate) async fn open_with_kinds(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        secrets: Arc<Secrets>,
        security: &crate::config::SecurityPolicy,
        weixin_enabled: bool,
        telegram_enabled: bool,
    ) -> Arc<Self> {
        let channels = Self {
            store,
            secrets,
            security: security.clone(),
            http_weixin: std::sync::OnceLock::new(),
            http_telegram: std::sync::OnceLock::new(),
            weixin_enabled,
            telegram_enabled,
            state: RwLock::new(ChannelState::default()),
            loading: tokio::sync::Mutex::new(()),
            connections_loaded: AtomicBool::new(false),
            typing_tickets: RwLock::new(HashMap::new()),
            inbound_languages: RwLock::new(HashMap::new()),
            user_locales: RwLock::new(HashMap::new()),
            delivered: RwLock::new(HashMap::new()),
            send_locks: Mutex::new(HashMap::new()),
            lifecycle: tokio::sync::Mutex::new(()),
            #[cfg(any(test, feature = "test-support"))]
            test_api_base: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            test_telegram_api_base: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            waiting_batch_window_us: std::sync::atomic::AtomicI64::new(0),
        };
        // A startup read that fails leaves the cache unloaded, not
        // authoritatively empty; a later asynchronous entry point retries it.
        let _ = channels.ensure_loaded().await;
        Arc::new(channels)
    }

    /// Points this Space's WeChat QR login at a mock iLink server in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_api_base_for_test(&self, base: Option<String>) {
        if let Ok(mut current) = self.test_api_base.lock() {
            *current = base;
        }
    }

    /// Points this Space's Telegram pairing at a mock Bot API server in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_telegram_api_base_for_test(&self, base: Option<String>) {
        if let Ok(mut current) = self.test_telegram_api_base.lock() {
            *current = base;
        }
    }

    /// Shortens this Space's blocking-card merge window in tests;
    /// `Duration::ZERO` restores [`super::batch::WAITING_BATCH_WINDOW_US`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_waiting_batch_window_for_test(&self, interval: std::time::Duration) {
        let micros = i64::try_from(interval.as_micros()).unwrap_or(i64::MAX);
        self.waiting_batch_window_us
            .store(micros, Ordering::Relaxed);
    }

    /// Effective blocking-card merge window for this Space, in microseconds.
    pub(crate) fn waiting_batch_window_us(&self) -> i64 {
        #[cfg(any(test, feature = "test-support"))]
        {
            let micros = self.waiting_batch_window_us.load(Ordering::Relaxed);
            if micros > 0 {
                return micros;
            }
        }
        super::batch::WAITING_BATCH_WINDOW_US
    }

    fn auth_api_base(&self) -> String {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(value) = self
            .test_api_base
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .or_else(|| {
                std::env::var("NEHA_CHANNEL_WEIXIN_API_BASE")
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
        {
            return value;
        }
        neha_channel::weixin::DEFAULT_API_BASE.to_owned()
    }

    fn telegram_auth_api_base(&self) -> String {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(value) = self
            .test_telegram_api_base
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .or_else(|| {
                std::env::var("NEHA_CHANNEL_TELEGRAM_API_BASE")
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
        {
            return value;
        }
        neha_channel::telegram::DEFAULT_API_BASE.to_owned()
    }

    /// Loads the Space's channel connections when a startup read failed.
    ///
    /// A transient database failure leaves the cache unloaded instead of
    /// treating the empty set as authoritative. A later asynchronous entry
    /// point retries under a single-flight load lock, reads the rows and their
    /// sealed tokens, and drops disabled rows just like startup. The lifecycle
    /// lock stays held while the snapshot is read and installed so a completed
    /// confirmation, disconnect, settings update, or refresh cannot be
    /// overwritten by a stale read.
    pub async fn ensure_loaded(&self) -> Result<(), ApiError> {
        if self.connections_loaded.load(Ordering::Acquire) {
            return Ok(());
        }
        let _loading = self.loading.lock().await;
        if self.connections_loaded.load(Ordering::Acquire) {
            return Ok(());
        }
        let _lifecycle = self.lifecycle.lock().await;
        let rows = match self.store.channel_connections().await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.connections_unreadable",
                    error_kind = "database",
                    "the channel connections could not be read; a later request will retry"
                );
                let _ = error;
                return Err(ApiError::internal(
                    "the channel connections could not be read",
                ));
            }
        };
        let mut connections = HashMap::with_capacity(rows.len());
        for row in rows {
            let connection = ChannelConnection::from_stored(row);
            // A row a lifecycle end or an older build left `disabled` is not a
            // connection: it must never report `connected: true` after a
            // restart.
            if connection.status == ChannelStatus::Disabled {
                continue;
            }
            connections.insert(connection.id, connection);
        }
        for connection in connections.values_mut() {
            let name = secret_name_for(connection.kind.as_str(), connection.id);
            match self.secrets.get_named_secret(&name).await {
                Ok(token) => connection.token = token,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.token_unreadable",
                        connection = %connection.id,
                        error_kind = secret_error_kind(&error),
                        "a channel token could not be opened; the connection waits for a re-scan"
                    );
                }
            }
        }
        if let Ok(mut state) = self.state.write() {
            // Pending logins are process memory, not database rows; a load
            // replaces only the connection set.
            state.connections = connections;
        } else {
            return Err(ApiError::internal("channel state lock"));
        }
        self.connections_loaded.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn enabled(&self) -> bool {
        self.weixin_enabled || self.telegram_enabled
    }

    pub(crate) fn kind_enabled(&self, kind: ChannelKind) -> bool {
        match kind {
            ChannelKind::Weixin => self.weixin_enabled,
            ChannelKind::Telegram => self.telegram_enabled,
        }
    }

    pub(crate) fn enabled_kinds(&self) -> Vec<String> {
        let mut kinds = Vec::new();
        if self.weixin_enabled {
            kinds.push(ChannelKind::Weixin.as_str().to_owned());
        }
        if self.telegram_enabled {
            kinds.push(ChannelKind::Telegram.as_str().to_owned());
        }
        kinds
    }

    /// Returns every active channel connection belonging to one User.
    pub fn connections_for(&self, user: Id) -> Vec<ChannelConnection> {
        let Ok(state) = self.state.read() else {
            return Vec::new();
        };
        let mut list: Vec<ChannelConnection> = state
            .connections
            .values()
            .filter(|connection| connection.user_id == user)
            .cloned()
            .collect();
        list.sort_by_key(|c| (c.created_at, c.id));
        list
    }

    /// Returns one User's connection for a specific channel kind, when bound.
    pub fn connection_for_kind(&self, user: Id, kind: ChannelKind) -> Option<ChannelConnection> {
        self.state
            .read()
            .ok()?
            .connections
            .values()
            .find(|connection| connection.user_id == user && connection.kind == kind)
            .cloned()
    }

    /// Returns the sync mode a newly bound connection of `kind` starts with.
    ///
    /// The first channel the User binds follows Smart sync. When the same User
    /// already holds another channel kind whose connection is not disabled and
    /// follows Smart sync, a brand-new second binding starts channel-only so
    /// one piece of work does not reach two external chats. Only a new row is
    /// decided here: a reconnect or rebind of an existing connection keeps the
    /// mode the User chose.
    async fn new_connection_sync_mode(&self, user: Id, kind: ChannelKind) -> SyncMode {
        let other_smart = self
            .store
            .channel_connections()
            .await
            .ok()
            .is_some_and(|rows| {
                rows.into_iter().any(|row| {
                    row.user_id == user
                        && row.channel_kind != kind.as_str()
                        && ChannelStatus::parse(&row.status) != ChannelStatus::Disabled
                        && SyncMode::parse(&row.sync_mode) == Some(SyncMode::Smart)
                })
            });
        if other_smart {
            SyncMode::WechatOnly
        } else {
            SyncMode::Smart
        }
    }

    /// Returns the WeChat connection of one User (or any first connection for
    /// tests written before multi-channel support).
    #[cfg(test)]
    pub fn connection_for(&self, user: Id) -> Option<ChannelConnection> {
        self.connection_for_kind(user, ChannelKind::Weixin)
            .or_else(|| self.connections_for(user).into_iter().next())
    }

    /// Records the latest inbound BCP-47 language tag observed on one connection.
    pub(crate) fn record_inbound_language(&self, connection: Id, language: Option<&str>) {
        let Some(tag) = language.map(str::trim).filter(|tag| !tag.is_empty()) else {
            return;
        };
        if let Ok(mut map) = self.inbound_languages.write() {
            map.insert(connection, tag.to_owned());
        }
    }

    /// Returns the last inbound BCP-47 language tag observed on one connection.
    pub(crate) fn inbound_language(&self, connection: Id) -> Option<String> {
        self.inbound_languages
            .read()
            .ok()
            .and_then(|map| map.get(&connection).cloned())
    }

    /// Persists one User's UI locale (`en-US` / `zh-CN`) and refreshes the
    /// in-memory cache.
    pub async fn set_user_locale(&self, user: Id, locale: &str) -> Result<(), ApiError> {
        self.store
            .set_user_locale(user, locale.to_owned(), now_micros())
            .await
            .map_err(|_| ApiError::internal("the user locale could not be saved"))?;
        if let Ok(mut map) = self.user_locales.write() {
            map.insert(user, locale.to_owned());
        }
        Ok(())
    }

    /// Removes one User's cached and persisted UI locale (called on member leave).
    pub async fn forget_user_locale(&self, user: Id) {
        if let Ok(mut map) = self.user_locales.write() {
            map.remove(&user);
        }
        let _ = self.store.delete_user_locale(user).await;
    }

    /// Resolves the output language for one connection asynchronously, reading
    /// `user_locales` from SQL so changes made on any Pod take effect immediately.
    pub(crate) async fn resolve_locale(
        &self,
        connection: &ChannelConnection,
        run_locale: Option<&str>,
    ) -> super::copy::ChannelLocale {
        let persisted = match self.store.user_locale(connection.user_id).await {
            Ok(Some(tag)) => {
                if let Ok(mut map) = self.user_locales.write() {
                    map.insert(connection.user_id, tag.clone());
                }
                Some(tag)
            }
            Ok(None) => {
                if let Ok(mut map) = self.user_locales.write() {
                    map.remove(&connection.user_id);
                }
                None
            }
            Err(_) => self
                .user_locales
                .read()
                .ok()
                .and_then(|map| map.get(&connection.user_id).cloned()),
        };
        let inbound = self.inbound_language(connection.id);
        super::copy::ChannelLocale::resolve_with_user(
            persisted.as_deref(),
            run_locale,
            inbound.as_deref(),
            connection.kind,
        )
    }

    /// Re-reads one connection's durable status into the live cache.
    ///
    /// A Cluster poller writes `reauth_required` or `paused` in PostgreSQL;
    /// the Owner Pod may be another process with a warm cache. Reading the row
    /// before a delivery or an API answer keeps the cache from claiming active
    /// after the poller retired the token.
    pub(crate) async fn refresh_connection(&self, id: Id) -> Result<(), String> {
        // Serialize with a confirmation: a row read before a new token must not
        // roll the cache back to the old generation.
        let _lifecycle = self.lifecycle.lock().await;
        let row = self
            .store
            .channel_connection(id)
            .await
            .map_err(|error| error.to_string())?;
        let cached = self.connection(id);
        let cached_generation = cached
            .as_ref()
            .map(|connection| connection.token_generation);
        let cached_has_token = cached
            .as_ref()
            .is_some_and(|connection| connection.token.is_some());
        if let Some(row) = row.as_ref()
            && ChannelStatus::parse(&row.status) != ChannelStatus::Disabled
            && cached_generation == Some(row.token_generation)
            && cached_has_token
        {
            // The token column is not refreshed here. Only a same-generation
            // row whose token is already cached may patch narrow fields; a
            // new generation or a connection whose startup token read failed
            // needs its sealed token loaded, or an old or missing token would
            // be kept forever.
            if let Ok(mut state) = self.state.write()
                && let Some(updated) = state.connections.get_mut(&id)
            {
                updated.status = ChannelStatus::parse(&row.status);
                updated.last_error = row.last_error.clone();
                updated.paused_until = row.paused_until;
            }
            return Ok(());
        }
        match row {
            Some(row) if ChannelStatus::parse(&row.status) != ChannelStatus::Disabled => {
                let name = secret_name_for(&row.channel_kind, id);
                let token = match self.secrets.get_named_secret(&name).await {
                    Ok(token) => token,
                    Err(
                        error @ (SecretsError::NotFound
                        | SecretsError::Decrypt
                        | SecretsError::Corrupt),
                    ) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.token_unreadable",
                            connection = %id,
                            error_kind = secret_error_kind(&error),
                            "a channel token could not be opened; the connection waits for a re-scan"
                        );
                        None
                    }
                    Err(error) => return Err(error.to_string()),
                };
                let mut fresh = ChannelConnection::from_stored(row);
                fresh.token = token;
                if let Ok(mut state) = self.state.write() {
                    state.connections.insert(id, fresh);
                }
            }
            _ => {
                if let Ok(mut state) = self.state.write() {
                    state.connections.remove(&id);
                }
                self.forget_connection_runtime(id);
            }
        }
        Ok(())
    }

    pub fn connection(&self, id: Id) -> Option<ChannelConnection> {
        self.state.read().ok()?.connections.get(&id).cloned()
    }

    pub fn connections(&self) -> Vec<ChannelConnection> {
        self.state
            .read()
            .map(|state| state.connections.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Serializes outbound messages to one connection in arrival order.
    ///
    /// A multi-part Run result (text, File, Page image) and a waiting card
    /// deliver under one guard, so a slow Page preview never lets a later
    /// message overtake the image it belongs to.
    pub(crate) async fn lock_send(&self, connection: Id) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .send_locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(
                locks
                    .entry(connection)
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        lock.lock_owned().await
    }

    /// Remembers the waiting cards one connection actually received in memory.
    pub fn record_delivered(&self, connection: Id, cards: &[DeliveredCard]) {
        if cards.is_empty() {
            return;
        }
        let Ok(mut delivered) = self.delivered.write() else {
            return;
        };
        let entry = delivered.entry(connection).or_default();
        for card in cards {
            if !entry.contains(card) {
                entry.push(*card);
            }
        }
    }

    /// Persists delivered waiting cards (including optional Telegram
    /// `external_message_id` mappings) to `channel_delivered_cards` and mirrors
    /// them into process memory.
    pub(crate) async fn record_delivered_persisted(
        &self,
        connection: Id,
        cards: &[(DeliveredCard, Id, Option<String>)],
    ) {
        if cards.is_empty() {
            return;
        }
        let plain: Vec<DeliveredCard> = cards.iter().map(|(card, _, _)| *card).collect();
        self.record_delivered(connection, &plain);
        let now = now_micros();
        let rows: Vec<StoredChannelDeliveredCard> = cards
            .iter()
            .map(
                |(card, chat, external_message_id)| StoredChannelDeliveredCard {
                    connection_id: connection,
                    card_kind: card.kind.as_str().to_owned(),
                    card_id: card.id,
                    chat_id: *chat,
                    external_message_id: external_message_id.clone(),
                    created_at: now,
                },
            )
            .collect();
        if let Err(error) = self.store.save_channel_delivered_cards(rows).await {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivered_cards.save_failed",
                connection = %connection,
                error = %error,
                "could not persist delivered channel waiting cards"
            );
        }
    }

    /// Returns the waiting cards one connection actually received (in-memory view).
    pub fn delivered_cards(&self, connection: Id) -> Vec<DeliveredCard> {
        self.delivered
            .read()
            .ok()
            .and_then(|delivered| delivered.get(&connection).cloned())
            .unwrap_or_default()
    }

    /// Returns the waiting cards one connection received, reading durable rows
    /// from `channel_delivered_cards` so bare replies survive Space restarts
    /// and Cluster passivations.
    pub(crate) async fn delivered_cards_persisted(&self, connection: Id) -> Vec<DeliveredCard> {
        let mut cards = self.delivered_cards(connection);
        if let Ok(rows) = self
            .store
            .channel_delivered_cards_for_connection(connection)
            .await
        {
            for row in rows {
                if let Some(kind) = DeliveredCardKind::parse(&row.card_kind) {
                    let card = DeliveredCard {
                        kind,
                        id: row.card_id,
                    };
                    if !cards.contains(&card) {
                        cards.push(card);
                    }
                }
            }
        }
        cards
    }

    /// Reads every persisted delivered-card row matching `(kind, card_id)`
    /// across connections without removing them, so a Telegram edit can be
    /// retried and the row is deleted only after the edit succeeds.
    pub(crate) async fn delivered_cards_for_card(
        &self,
        kind: DeliveredCardKind,
        card_id: Id,
    ) -> Vec<StoredChannelDeliveredCard> {
        let mut rows = Vec::new();
        for &storage_name in kind.storage_names() {
            let matched = self
                .store
                .channel_delivered_cards_for_card(storage_name.to_owned(), card_id)
                .await
                .unwrap_or_default();
            rows.extend(matched);
        }
        rows
    }

    /// Removes one persisted delivered-card row and its process-memory entry
    /// after the card settled (its Telegram message was edited or no edit was
    /// needed).
    pub(crate) async fn delete_delivered_card(&self, row: &StoredChannelDeliveredCard) {
        if let Some(kind) = DeliveredCardKind::parse(&row.card_kind)
            && let Ok(mut delivered) = self.delivered.write()
            && let Some(entry) = delivered.get_mut(&row.connection_id)
        {
            entry.retain(|card| !(card.kind == kind && card.id == row.card_id));
            if entry.is_empty() {
                delivered.remove(&row.connection_id);
            }
        }
        if let Err(error) = self
            .store
            .delete_channel_delivered_card_for_connection(
                row.connection_id,
                row.card_kind.clone(),
                row.card_id,
            )
            .await
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivered_cards.delete_failed",
                connection = %row.connection_id,
                error = %error,
                "could not delete a settled delivered channel card row"
            );
        }
    }

    /// Atomically reads and removes every persisted delivered-card row matching
    /// `(kind, card_id)` across connections (also pruning process memory).
    #[cfg(test)]
    pub(crate) async fn take_delivered_cards_for_card(
        &self,
        kind: DeliveredCardKind,
        card_id: Id,
    ) -> Vec<StoredChannelDeliveredCard> {
        if let Ok(mut delivered) = self.delivered.write() {
            for entry in delivered.values_mut() {
                entry.retain(|card| !(card.kind == kind && card.id == card_id));
            }
            delivered.retain(|_, entry| !entry.is_empty());
        }
        let mut rows = Vec::new();
        for &storage_name in kind.storage_names() {
            let matched = self
                .store
                .channel_delivered_cards_for_card(storage_name.to_owned(), card_id)
                .await
                .unwrap_or_default();
            if !matched.is_empty() {
                let _ = self
                    .store
                    .delete_channel_delivered_card(storage_name.to_owned(), card_id)
                    .await;
                rows.extend(matched);
            }
        }
        rows
    }

    /// Atomically removes and returns one delivered-card row for one connection
    /// (called before executing a Telegram callback so the outbound settle hook
    /// does not race and double-edit the same message).
    pub(crate) async fn take_delivered_card_for_connection(
        &self,
        connection: Id,
        kind: DeliveredCardKind,
        card_id: Id,
    ) -> Option<StoredChannelDeliveredCard> {
        if let Ok(mut delivered) = self.delivered.write()
            && let Some(entry) = delivered.get_mut(&connection)
        {
            entry.retain(|card| !(card.kind == kind && card.id == card_id));
            if entry.is_empty() {
                delivered.remove(&connection);
            }
        }
        let existing = self
            .store
            .channel_delivered_cards_for_connection(connection)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|row| {
                DeliveredCardKind::parse(&row.card_kind) == Some(kind) && row.card_id == card_id
            });
        if let Some(row) = &existing {
            let _ = self
                .store
                .delete_channel_delivered_card_for_connection(
                    connection,
                    row.card_kind.clone(),
                    card_id,
                )
                .await;
        }
        existing
    }

    /// Restores a previously taken delivered-card row when a Telegram callback
    /// failed or kept its buttons active.
    pub(crate) async fn restore_delivered_card(&self, row: StoredChannelDeliveredCard) {
        if let Some(kind) = DeliveredCardKind::parse(&row.card_kind) {
            self.record_delivered(
                row.connection_id,
                &[DeliveredCard {
                    kind,
                    id: row.card_id,
                }],
            );
        }
        let _ = self.store.save_channel_delivered_cards(vec![row]).await;
    }

    /// Reads every persisted delivered-card row for one connection (used on
    /// `RunFinished` to clean up any waiting cards closed by run termination).
    pub(crate) async fn stored_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> Vec<StoredChannelDeliveredCard> {
        self.store
            .channel_delivered_cards_for_connection(connection)
            .await
            .unwrap_or_default()
    }

    /// Records one bounded, desensitized WeChat missed notice while the 24-hour
    /// proactive window is closed.
    pub(crate) async fn record_missed_notice(&self, connection: Id, kind: &str, summary: String) {
        self.record_missed_notice_with_id(connection, Id::new(), kind, summary)
            .await;
    }

    /// Records one missed notice keyed by its card so a restart rescan updates
    /// the same row instead of appending another copy of the same pending card.
    pub(crate) async fn record_missed_notice_for_card(
        &self,
        connection: Id,
        card_id: Id,
        kind: &str,
        summary: String,
    ) {
        let id = Id::from_deterministic(
            0,
            &[
                b"channel-missed-notice",
                connection.as_uuid().as_bytes(),
                card_id.as_uuid().as_bytes(),
                kind.as_bytes(),
            ],
        );
        self.record_missed_notice_with_id(connection, id, kind, summary)
            .await;
    }

    async fn record_missed_notice_with_id(
        &self,
        connection: Id,
        id: Id,
        kind: &str,
        summary: String,
    ) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return;
        }
        let bounded: String = trimmed.chars().take(160).collect();
        let notice = StoredChannelMissedNotice {
            id,
            connection_id: connection,
            kind: kind.to_owned(),
            summary: bounded,
            created_at: now_micros(),
        };
        if let Err(error) = self
            .store
            .append_channel_missed_notice(notice, MAX_MISSED_NOTICES_PER_CONNECTION)
            .await
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.missed_notice.save_failed",
                connection = %connection,
                error = %error,
                "could not persist missed WeChat notice"
            );
        }
    }

    /// Reads all missed notices for one WeChat connection, oldest first,
    /// without removing them.
    pub(crate) async fn missed_notices(&self, connection: Id) -> Vec<StoredChannelMissedNotice> {
        self.store
            .channel_missed_notices(connection)
            .await
            .unwrap_or_default()
    }

    /// Removes the missed notices that a successful digest send delivered.
    pub(crate) async fn delete_missed_notices(&self, connection: Id, ids: &[Id]) {
        if ids.is_empty() {
            return;
        }
        if let Err(error) = self
            .store
            .delete_channel_missed_notices(connection, ids.to_vec())
            .await
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.missed_notice.delete_failed",
                connection = %connection,
                error = %error,
                "could not delete delivered missed WeChat notices"
            );
        }
    }

    /// Drops delivered-card records that are no longer pending for the
    /// connection, so the bounded list tracks only live cards.
    pub fn retain_delivered(&self, connection: Id, keep: &[DeliveredCard]) {
        let Ok(mut delivered) = self.delivered.write() else {
            return;
        };
        if let Some(entry) = delivered.get_mut(&connection) {
            entry.retain(|card| keep.contains(card));
            if entry.is_empty() {
                delivered.remove(&connection);
            }
        }
    }

    /// Returns the WeChat client for one connection, or an error when it has
    /// no token or is not a WeChat connection.
    pub fn client(&self, connection: &ChannelConnection) -> Result<WeixinClient, ChannelError> {
        if connection.kind != ChannelKind::Weixin {
            return Err(ChannelError::Config(
                "the connection is not a WeChat channel".to_owned(),
            ));
        }
        let token = connection
            .token
            .clone()
            .ok_or_else(|| ChannelError::Config("the connection has no bot token".to_owned()))?;
        self.client_with(WeixinConfig {
            api_base: Some(connection.base_url.clone()),
            cdn_base: None,
            bot_token: Some(token),
            channel_version: env!("CARGO_PKG_VERSION").to_owned(),
            bot_agent: "Neha".to_owned(),
        })
    }

    /// Returns the Telegram client for one connection, or an error when it has
    /// no token or is not a Telegram connection.
    pub fn telegram_client(
        &self,
        connection: &ChannelConnection,
    ) -> Result<TelegramClient, ChannelError> {
        if connection.kind != ChannelKind::Telegram {
            return Err(ChannelError::Config(
                "the connection is not a Telegram channel".to_owned(),
            ));
        }
        let token = connection
            .token
            .clone()
            .ok_or_else(|| ChannelError::Config("the connection has no bot token".to_owned()))?;
        self.telegram_client_with(TelegramConfig {
            api_base: Some(connection.base_url.clone()),
            bot_token: token,
        })
    }

    fn auth_client(&self, api_base: &str) -> Result<WeixinClient, ChannelError> {
        self.client_with(WeixinConfig {
            api_base: Some(api_base.to_owned()),
            cdn_base: None,
            bot_token: None,
            channel_version: env!("CARGO_PKG_VERSION").to_owned(),
            bot_agent: "Neha".to_owned(),
        })
    }

    fn http_pool(&self, kind: ChannelKind) -> Result<reqwest::Client, ChannelError> {
        let slot = match kind {
            ChannelKind::Weixin => &self.http_weixin,
            ChannelKind::Telegram => &self.http_telegram,
        };
        slot.get_or_init(
            || match super::http::build_http_client_for(kind, &self.security) {
                Ok(http) => Some(http),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.http_unavailable",
                        kind = kind.as_str(),
                        error = %error,
                        "the channel HTTP pool could not be built"
                    );
                    None
                }
            },
        )
        .clone()
        .ok_or_else(|| ChannelError::Config("the channel egress pool is unavailable".to_owned()))
    }

    /// Builds the one HTTP client a WeChat request uses.
    fn client_with(&self, config: WeixinConfig) -> Result<WeixinClient, ChannelError> {
        let http = self.http_pool(ChannelKind::Weixin)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            WeixinClient::with_loopback(config, http)
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            WeixinClient::with_http(config, http)
        }
    }

    /// Builds the one HTTP client a Telegram request uses.
    fn telegram_client_with(&self, config: TelegramConfig) -> Result<TelegramClient, ChannelError> {
        let http = self.http_pool(ChannelKind::Telegram)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            TelegramClient::with_loopback(config, http)
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            TelegramClient::with_http(config, http)
        }
    }

    /// Starts one QR login for a User.
    pub(crate) async fn auth_start(
        &self,
        user: Id,
        target_bot: Option<Id>,
    ) -> Result<StartedAuth, ApiError> {
        self.require_kind_enabled(ChannelKind::Weixin)?;
        let api_base = self.auth_api_base();
        let client = self.auth_client(&api_base).map_err(|error| {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.auth_start_failed",
                error_kind = auth_error_kind(&error),
                error = %error,
                "the WeChat QR login client could not be built"
            );
            channel_error(error)
        })?;
        let challenge = client.request_qr().await.map_err(|error| {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.auth_start_failed",
                error_kind = auth_error_kind(&error),
                error = %error,
                "the WeChat QR login request failed"
            );
            channel_error(error)
        })?;
        let auth_id = Id::new();
        let started_at = now_micros();
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| ApiError::internal("channel state lock"))?;
            prune_pending_auth(&mut state, user, started_at);
            state.pending.insert(
                auth_id,
                PendingAuth {
                    user,
                    qrcode: challenge.qrcode,
                    api_base,
                    target_bot,
                    started_at,
                },
            );
        }
        Ok(StartedAuth {
            auth_id,
            qrcode_content: challenge.content,
            expires_in_seconds: AUTH_TTL_SECONDS,
        })
    }

    /// Polls one QR login. A confirmed login seals the token and stores the row.
    ///
    /// A login without an explicit target keeps the connection following the
    /// User's Primary Bot; only the body of a scan names an override.
    pub(crate) async fn auth_poll(&self, user: Id, auth_id: Id) -> Result<PolledAuth, ApiError> {
        self.require_kind_enabled(ChannelKind::Weixin)?;
        let pending = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("channel state lock"))?;
            state
                .pending
                .get(&auth_id)
                .filter(|pending| pending.user == user)
                .map(|pending| PendingAuth {
                    user: pending.user,
                    qrcode: pending.qrcode.clone(),
                    api_base: pending.api_base.clone(),
                    target_bot: pending.target_bot,
                    started_at: pending.started_at,
                })
        };
        // A forgotten or foreign id is already expired from the caller's view;
        // answering "expired" does not disclose whether it ever existed.
        let Some(pending) = pending else {
            return Ok(PolledAuth {
                status: "expired",
                connection: None,
            });
        };
        if now_micros().saturating_sub(pending.started_at) >= AUTH_TTL_US {
            self.forget_auth(auth_id);
            return Ok(PolledAuth {
                status: "expired",
                connection: None,
            });
        }
        let client = self.auth_client(&pending.api_base).map_err(|error| {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.auth_poll_failed",
                error_kind = auth_error_kind(&error),
                error = %error,
                "the WeChat QR poll client could not be built"
            );
            channel_error(error)
        })?;
        let status = client.poll_qr(&pending.qrcode).await.map_err(|error| {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.auth_poll_failed",
                error_kind = auth_error_kind(&error),
                error = %error,
                "the WeChat QR poll failed"
            );
            channel_error(error)
        })?;
        match status {
            neha_channel::QrStatus::Wait => Ok(PolledAuth {
                status: "wait",
                connection: None,
            }),
            neha_channel::QrStatus::Scanned => Ok(PolledAuth {
                status: "scanned",
                connection: None,
            }),
            neha_channel::QrStatus::Expired | neha_channel::QrStatus::AlreadyBound => {
                self.forget_auth(auth_id);
                Ok(PolledAuth {
                    status: "expired",
                    connection: None,
                })
            }
            neha_channel::QrStatus::Redirect(host) => {
                let api_base = format!("https://{host}");
                {
                    let mut state = self
                        .state
                        .write()
                        .map_err(|_| ApiError::internal("channel state lock"))?;
                    if let Some(pending) = state.pending.get_mut(&auth_id) {
                        pending.api_base = api_base;
                    }
                }
                Ok(PolledAuth {
                    status: "wait",
                    connection: None,
                })
            }
            neha_channel::QrStatus::NeedsVerify
            | neha_channel::QrStatus::Blocked
            | neha_channel::QrStatus::Unknown(_) => Err(ApiError::unavailable(
                "WeChat asked for an additional confirmation; start the connection again",
            )),
            neha_channel::QrStatus::Confirmed(credentials) => {
                let connection = self
                    .store_confirmed(user, Some(auth_id), pending.target_bot, credentials)
                    .await?;
                self.forget_auth(auth_id);
                Ok(PolledAuth {
                    status: "confirmed",
                    connection: Some(connection),
                })
            }
        }
    }

    /// Starts one Telegram pairing session by validating the Bot Token,
    /// clearing any conflicting webhook, registering commands, capturing the
    /// baseline `getUpdates` offset, and returning a one-time `t.me` deep link.
    pub(crate) async fn telegram_auth_start(
        &self,
        user: Id,
        bot_token: String,
        target_bot: Option<Id>,
    ) -> Result<StartedTelegramAuth, ApiError> {
        self.require_kind_enabled(ChannelKind::Telegram)?;
        let token = bot_token.trim().to_owned();
        if token.is_empty()
            || token.contains(char::is_whitespace)
            || token.contains('\0')
            || !token.contains(':')
        {
            return Err(ApiError::invalid_argument(
                "Telegram bot token must be a valid BotFather token",
            ));
        }
        let api_base = self.telegram_auth_api_base();
        let client = self
            .telegram_client_with(TelegramConfig {
                api_base: Some(api_base.clone()),
                bot_token: token.clone(),
            })
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;
        let bot_info = client
            .get_me()
            .await
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;
        client
            .delete_webhook(false)
            .await
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;
        if let Err(error) = client
            .set_my_commands(&[
                ("status", "Show current Bot and pending items"),
                ("stop", "Stop the current run"),
                ("help", "Show channel help"),
            ])
            .await
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.telegram.set_commands_failed",
                error_kind = auth_error_kind(&error),
                "Telegram setMyCommands failed during pairing; continuing"
            );
        }
        let baseline_updates = client
            .get_updates(Some(-1), 0, &["message"])
            .await
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;
        let offset = baseline_updates
            .iter()
            .map(|u| u.update_id)
            .max()
            .map(|max_id| max_id.saturating_add(1));

        let pairing_code = format!("neha_{:016x}", rand::random::<u64>());
        let deep_link = format!("https://t.me/{}?start={pairing_code}", bot_info.username);
        let auth_id = Id::new();
        let started_at = now_micros();
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| ApiError::internal("channel state lock"))?;
            prune_pending_telegram_auth(&mut state, user, started_at);
            state.pending_telegram.insert(
                auth_id,
                PendingTelegramAuth {
                    user,
                    bot_token: token,
                    bot_username: bot_info.username.clone(),
                    api_base,
                    pairing_code: pairing_code.clone(),
                    offset,
                    target_bot,
                    started_at,
                },
            );
        }
        Ok(StartedTelegramAuth {
            auth_id,
            bot_username: bot_info.username,
            deep_link,
            pairing_code,
            expires_in_seconds: AUTH_TTL_SECONDS,
        })
    }

    /// Returns the explicit target Bot id for one pending Telegram pairing
    /// session, if any.
    pub(crate) fn pending_telegram_target(&self, user: Id, auth_id: Id) -> Option<Id> {
        self.state.read().ok().and_then(|state| {
            state
                .pending_telegram
                .get(&auth_id)
                .filter(|pending| pending.user == user)
                .and_then(|pending| pending.target_bot)
        })
    }

    /// Polls one Telegram pairing session, strictly requiring a 1:1 `private`
    /// `/start <pairing_code>` message and discarding all group or mismatched
    /// updates.
    pub(crate) async fn telegram_auth_poll(
        &self,
        user: Id,
        auth_id: Id,
        bot_display_name: Option<String>,
    ) -> Result<PolledAuth, ApiError> {
        self.require_kind_enabled(ChannelKind::Telegram)?;
        let pending = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("channel state lock"))?;
            state
                .pending_telegram
                .get(&auth_id)
                .filter(|pending| pending.user == user)
                .map(|pending| PendingTelegramAuth {
                    user: pending.user,
                    bot_token: pending.bot_token.clone(),
                    bot_username: pending.bot_username.clone(),
                    api_base: pending.api_base.clone(),
                    pairing_code: pending.pairing_code.clone(),
                    offset: pending.offset,
                    target_bot: pending.target_bot,
                    started_at: pending.started_at,
                })
        };
        let Some(pending) = pending else {
            return Ok(PolledAuth {
                status: "expired",
                connection: None,
            });
        };
        if now_micros().saturating_sub(pending.started_at) >= AUTH_TTL_US {
            self.forget_telegram_auth(auth_id);
            return Ok(PolledAuth {
                status: "expired",
                connection: None,
            });
        }
        let client = self
            .telegram_client_with(TelegramConfig {
                api_base: Some(pending.api_base.clone()),
                bot_token: pending.bot_token.clone(),
            })
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;
        let updates = client
            .get_updates(pending.offset, 0, &["message"])
            .await
            .map_err(|error| channel_error_for(ChannelKind::Telegram, error))?;

        let mut next_offset = pending.offset;
        let mut matched: Option<(String, String, Option<String>)> = None;
        for update in updates {
            let candidate_next = update.update_id.saturating_add(1);
            next_offset = Some(next_offset.map_or(candidate_next, |cur| cur.max(candidate_next)));
            let Some(message) = update.message else {
                continue;
            };
            let Some(text) = message.text.as_deref() else {
                continue;
            };
            if matches_telegram_start_code(text, &pending.bot_username, &pending.pairing_code) {
                matched = Some((
                    message.sender_id,
                    update.chat_id.to_string(),
                    message.language_code,
                ));
                break;
            }
        }
        if let Some(next_offset) = next_offset
            && let Ok(mut state) = self.state.write()
            && let Some(entry) = state.pending_telegram.get_mut(&auth_id)
        {
            entry.offset = Some(next_offset);
        }

        let Some((sender_id, chat_id, language_code)) = matched else {
            return Ok(PolledAuth {
                status: "wait",
                connection: None,
            });
        };

        let cursor = next_offset.map(|n| n.to_string()).unwrap_or_default();
        let connection = self
            .store_confirmed_telegram(
                user,
                auth_id,
                pending.target_bot,
                pending.bot_token,
                pending.bot_username,
                sender_id,
                chat_id.clone(),
                pending.api_base,
                cursor,
            )
            .await?;
        self.forget_telegram_auth(auth_id);
        self.record_inbound_language(connection.id, language_code.as_deref());

        // Best-effort bilingual confirmation in the paired private chat.
        let locale = self.resolve_locale(&connection, None).await;
        let confirm =
            super::copy::telegram_paired_confirmation(locale, bot_display_name.as_deref());
        let _ = client.send_message(&chat_id, &confirm, None).await;

        Ok(PolledAuth {
            status: "confirmed",
            connection: Some(connection),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_confirmed_telegram(
        &self,
        user: Id,
        auth_id: Id,
        target_bot: Option<Id>,
        bot_token: String,
        bot_username: String,
        external_user_id: String,
        chat_id: String,
        base_url: String,
        sync_cursor: String,
    ) -> Result<ChannelConnection, ApiError> {
        let _lifecycle = self.lifecycle.lock().await;
        let still_pending = self.state.read().ok().and_then(|state| {
            state
                .pending_telegram
                .get(&auth_id)
                .map(|pending| pending.user)
        }) == Some(user);
        if !still_pending {
            return Err(ApiError::unavailable("the Telegram pairing was cancelled"));
        }
        let cached = self.connection_for_kind(user, ChannelKind::Telegram);
        let stored = match &cached {
            Some(_) => None,
            None => self
                .store
                .channel_connections()
                .await
                .ok()
                .and_then(|rows| {
                    rows.into_iter().find(|row| {
                        row.user_id == user && row.channel_kind == ChannelKind::Telegram.as_str()
                    })
                }),
        };
        let now = now_micros();
        let (id, created_at, sync_mode, target_bot, generation) = if let Some(existing) = &cached {
            (
                existing.id,
                existing.created_at,
                existing.sync_mode,
                target_bot.or(existing.target_bot_id),
                existing.token_generation.saturating_add(1),
            )
        } else if let Some(row) = &stored {
            (
                row.id,
                row.created_at,
                SyncMode::parse(&row.sync_mode).unwrap_or(SyncMode::Smart),
                target_bot.or(row.target_bot_id),
                row.token_generation.saturating_add(1),
            )
        } else {
            (
                Id::new(),
                now,
                self.new_connection_sync_mode(user, ChannelKind::Telegram)
                    .await,
                target_bot,
                1,
            )
        };
        let connection = ChannelConnection {
            id,
            user_id: user,
            kind: ChannelKind::Telegram,
            target_bot_id: target_bot,
            external_bot_id: bot_username,
            external_user_id,
            base_url,
            sync_cursor,
            last_context_token: chat_id,
            last_inbound_at: Some(now),
            sync_mode,
            status: ChannelStatus::Active,
            token_generation: generation,
            paused_until: None,
            last_error: None,
            poller_pod_id: None,
            poller_lease_until: None,
            created_at,
            updated_at: now,
            token: Some(bot_token.clone()),
        };
        let name = secret_name_for(ChannelKind::Telegram.as_str(), id);
        let sealed = self
            .secrets
            .seal_named_secret(&name, bot_token.as_bytes())
            .map_err(|_| ApiError::internal("the channel token could not be sealed"))?;
        self.store
            .save_channel_connection_with_secret(connection.to_stored(), name, sealed)
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be stored"))?;
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(connection.id, connection.clone());
        }
        self.forget_connection_runtime(connection.id);
        Ok(connection)
    }

    async fn store_confirmed(
        &self,
        user: Id,
        auth_id: Option<Id>,
        target_bot: Option<Id>,
        credentials: neha_channel::WeixinCredentials,
    ) -> Result<ChannelConnection, ApiError> {
        if credentials.bot_token.trim().is_empty()
            || credentials.bot_id.trim().is_empty()
            || credentials.user_id.trim().is_empty()
            || credentials.bot_token.contains('\0')
        {
            return Err(ApiError::unavailable(
                "WeChat confirmed the login without a usable credential",
            ));
        }
        // The base URL comes from the server. Constructing a client validates
        // its scheme and host against the protocol allowlist before it is
        // persisted, so a redirected login cannot point the poller at a private
        // network.
        self.client_with(WeixinConfig {
            api_base: Some(credentials.base_url.clone()),
            cdn_base: None,
            bot_token: Some(credentials.bot_token.clone()),
            channel_version: env!("CARGO_PKG_VERSION").to_owned(),
            bot_agent: "Neha".to_owned(),
        })
        .map_err(channel_error)?;

        let _lifecycle = self.lifecycle.lock().await;
        // A disconnect or lifecycle end may have removed this login while the
        // phone was confirming it. Do not resurrect a cancelled scan.
        if let Some(auth_id) = auth_id {
            let still_pending = self
                .state
                .read()
                .ok()
                .and_then(|state| state.pending.get(&auth_id).map(|pending| pending.user))
                == Some(user);
            if !still_pending {
                return Err(ApiError::unavailable("the WeChat login was cancelled"));
            }
        }
        // A reconnect reuses the row its unique key already holds. The cached
        // copy is authoritative while this process is open; when a lifecycle
        // end removed the cache but left a historical row (an older build's
        // `disabled` zombie), the database row's identifier is reused so the
        // upsert can never meet the unique key with a fresh identifier.
        let cached = self.connection_for_kind(user, ChannelKind::Weixin);
        let stored = match &cached {
            Some(_) => None,
            None => self
                .store
                .channel_connections()
                .await
                .ok()
                .and_then(|rows| {
                    rows.into_iter().find(|row| {
                        row.user_id == user && row.channel_kind == ChannelKind::Weixin.as_str()
                    })
                }),
        };
        let now = now_micros();
        let (id, created_at, sync_mode, target_bot, generation) = if let Some(existing) = &cached {
            (
                existing.id,
                existing.created_at,
                existing.sync_mode,
                target_bot.or(existing.target_bot_id),
                existing.token_generation.saturating_add(1),
            )
        } else if let Some(row) = &stored {
            (
                row.id,
                row.created_at,
                SyncMode::parse(&row.sync_mode).unwrap_or(SyncMode::Smart),
                target_bot.or(row.target_bot_id),
                row.token_generation.saturating_add(1),
            )
        } else {
            (
                Id::new(),
                now,
                self.new_connection_sync_mode(user, ChannelKind::Weixin)
                    .await,
                target_bot,
                1,
            )
        };
        let connection = ChannelConnection {
            id,
            user_id: user,
            kind: ChannelKind::Weixin,
            target_bot_id: target_bot,
            external_bot_id: credentials.bot_id,
            external_user_id: credentials.user_id,
            base_url: credentials.base_url,
            sync_cursor: String::new(),
            last_context_token: String::new(),
            last_inbound_at: None,
            sync_mode,
            status: ChannelStatus::Active,
            token_generation: generation,
            paused_until: None,
            last_error: None,
            // The new generation makes the previous poller lease stale; the
            // next reconcile claims the row with the new generation instead of
            // inheriting a lease no running task owns.
            poller_pod_id: None,
            poller_lease_until: None,
            created_at,
            updated_at: now,
            token: Some(credentials.bot_token.clone()),
        };
        // One transaction replaces the sealed token and the connection row,
        // so a failure leaves either the old binding or the new one, never a
        // generation paired with the other token.
        let name = secret_name_for(ChannelKind::Weixin.as_str(), id);
        let sealed = self
            .secrets
            .seal_named_secret(&name, credentials.bot_token.as_bytes())
            .map_err(|_| ApiError::internal("the channel token could not be sealed"))?;
        self.store
            .save_channel_connection_with_secret(connection.to_stored(), name, sealed)
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be stored"))?;
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(connection.id, connection.clone());
        }
        self.forget_connection_runtime(connection.id);
        Ok(connection)
    }

    /// Changes a connection's target Bot and/or sync mode in one update.
    ///
    /// The in-memory copy is patched in place only after the database reports
    /// the row updated, so a slow request never overwrites newer field values
    /// with its pre-write clone.
    pub(crate) async fn apply_settings(
        &self,
        user: Id,
        kind: ChannelKind,
        target: Option<Option<Id>>,
        mode: Option<SyncMode>,
    ) -> Result<ChannelConnection, ApiError> {
        // Serialize with a lazy connection load and a reconnect, so a stale
        // snapshot cannot overwrite settings that already committed.
        let _lifecycle = self.lifecycle.lock().await;
        let connection = self
            .connection_for_kind(user, kind)
            .ok_or_else(|| ApiError::not_found("no such channel connection"))?;
        let written = self
            .store
            .update_channel_settings(
                connection.id,
                target,
                mode.map(|mode| mode.as_str_for(kind).to_owned()),
            )
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be saved"))?;
        if !written {
            return Err(ApiError::not_found("no such channel connection"));
        }
        let Ok(mut state) = self.state.write() else {
            return Err(ApiError::internal("channel state lock"));
        };
        let Some(updated) = state.connections.get_mut(&connection.id) else {
            return Err(ApiError::not_found("no such channel connection"));
        };
        if let Some(target) = target {
            updated.target_bot_id = target;
        }
        if let Some(mode) = mode {
            updated.sync_mode = mode;
        }
        updated.updated_at = now_micros();
        Ok(updated.clone())
    }

    /// Clears every explicit target that names one deleted Bot.
    ///
    /// The lifecycle lock serializes this with a concurrent PATCH, and the
    /// database row and the cached connection change together, so the memory
    /// target never points at a deleted Bot.
    pub async fn clear_deleted_target(
        &self,
        bot: Id,
    ) -> Result<(), neha_record_sql::store::StoreError> {
        let _lifecycle = self.lifecycle.lock().await;
        for row in self.store.channel_connections().await? {
            if row.target_bot_id != Some(bot) {
                continue;
            }
            self.store
                .update_channel_settings(row.id, Some(None), None)
                .await?;
            if let Ok(mut state) = self.state.write()
                && let Some(connection) = state.connections.get_mut(&row.id)
            {
                connection.target_bot_id = None;
                connection.updated_at = now_micros();
            }
        }
        Ok(())
    }

    /// Ends one User's connection of `kind` and removes every credential it holds.
    pub(crate) async fn disconnect(&self, user: Id, kind: ChannelKind) -> Result<(), ApiError> {
        let _lifecycle = self.lifecycle.lock().await;
        if let Ok(mut state) = self.state.write() {
            match kind {
                ChannelKind::Weixin => state.pending.retain(|_, pending| pending.user != user),
                ChannelKind::Telegram => state
                    .pending_telegram
                    .retain(|_, pending| pending.user != user),
            }
        }
        let Some(connection) = self.connection_for_kind(user, kind) else {
            return Ok(());
        };
        self.store
            .delete_channel_connection_with_secret(
                connection.id,
                secret_name_for(kind.as_str(), connection.id),
            )
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be removed"))?;
        if let Ok(mut state) = self.state.write() {
            state.connections.remove(&connection.id);
        }
        self.forget_connection_runtime(connection.id);
        Ok(())
    }

    /// Ends every connection of one Account after a freeze or departure.
    pub async fn disable_user(&self, user: Id) -> Result<Vec<Id>, ApiError> {
        let _lifecycle = self.lifecycle.lock().await;
        if let Ok(mut state) = self.state.write() {
            state.pending.retain(|_, pending| pending.user != user);
            state
                .pending_telegram
                .retain(|_, pending| pending.user != user);
        }
        // A lifecycle end removes the connection row, its sealed token, and
        // its auxiliary rows in one transaction. A `disabled` row would keep
        // the unique key and make the next scan fail, and would reload as
        // `connected: true` after a restart.
        let mut removed = self
            .store
            .delete_channel_connections_for_user(user)
            .await
            .map_err(|_| ApiError::internal("a channel connection could not be removed"))?;
        // A confirmation that raced this call is serialized by the lifecycle
        // lock, but a row cached before the lock may still name the user.
        let cached = self
            .connections()
            .into_iter()
            .filter(|connection| connection.user_id == user)
            .map(|connection| connection.id)
            .collect::<Vec<_>>();
        if let Ok(mut state) = self.state.write() {
            for id in cached.iter().chain(removed.iter()) {
                state.connections.remove(id);
            }
        }
        for id in cached.iter().chain(removed.iter()) {
            self.forget_connection_runtime(*id);
        }
        if let Ok(mut locales) = self.user_locales.write() {
            locales.remove(&user);
        }
        for id in cached {
            if !removed.contains(&id) {
                removed.push(id);
            }
        }
        Ok(removed)
    }

    /// Records one inbound message's context and freshness.
    pub(crate) async fn record_inbound(
        &self,
        connection: Id,
        context_token: &str,
        at: i64,
    ) -> Result<(), ApiError> {
        let written = self
            .store
            .record_channel_inbound(connection, context_token.to_owned(), at, now_micros())
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be saved"))?;
        if !written {
            return Err(ApiError::not_found("no such channel connection"));
        }
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
        {
            updated.last_context_token = context_token.to_owned();
            updated.last_inbound_at = Some(at);
            updated.updated_at = now_micros();
        }
        Ok(())
    }

    /// Records a `-14` or HTTP 401 on the connection.
    pub async fn mark_reauthorization(&self, connection: Id, generation: i64, reason: &str) {
        let Some(current) = self.connection(connection) else {
            return;
        };
        if current.token_generation != generation || current.status == ChannelStatus::Disabled {
            // A re-scan replaced the token or the connection was disabled; the
            // stale client's failure says nothing about the current login.
            return;
        }
        let written = self
            .store
            .update_channel_status(
                connection,
                generation,
                ChannelStatus::ReauthRequired.as_str().to_owned(),
                Some(reason.to_owned()),
                current.paused_until,
            )
            .await;
        match written {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.status_write_failed",
                    error = %error,
                    error_kind = "database",
                    "the channel status could not be saved"
                );
                return;
            }
        }
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && updated.status != ChannelStatus::Disabled
        {
            updated.status = ChannelStatus::ReauthRequired;
            updated.last_error = Some(reason.to_owned());
            updated.updated_at = now_micros();
        }
    }

    /// Returns the short tag of one Approval in a Chat, assigning it on first use.
    pub async fn tag_for_approval(&self, connection: Id, approval: Id) -> Option<String> {
        if let Ok(Some(tag)) = self.store.channel_approval_tag(connection, approval).await {
            return Some(tag);
        }
        let mut candidate = approval_seed(connection, approval);
        for _ in 0..16 {
            let tag = format!("#A{candidate}");
            if self
                .store
                .record_channel_approval_tag(connection, approval, tag, now_micros())
                .await
                .is_err()
            {
                return None;
            }
            match self.store.channel_approval_tag(connection, approval).await {
                Ok(Some(stored)) => return Some(stored),
                _ => candidate = candidate.wrapping_add(1),
            }
        }
        None
    }

    /// Resolves a persisted short tag to its exact Approval.
    pub async fn approval_for_tag(&self, connection: Id, tag: &str) -> Option<Id> {
        self.store
            .channel_approval_for_tag(connection, tag.to_owned())
            .await
            .ok()
            .flatten()
    }

    /// Returns one connection's typing ticket, fetching and caching it once.
    ///
    /// The ticket is cosmetic: a failure answers `None` and the caller stays
    /// silent. The cache is shared with the heartbeat, so an immediate report
    /// after an inbound message costs no second ticket request.
    pub(crate) async fn typing_ticket(&self, connection: &ChannelConnection) -> Option<String> {
        if let Ok(tickets) = self.typing_tickets.read()
            && let Some(ticket) = tickets.get(&connection.id)
        {
            return Some(ticket.clone());
        }
        let client = self.client(connection).ok()?;
        let ticket = client
            .typing_ticket(
                &connection.external_user_id,
                Some(connection.last_context_token.as_str()),
            )
            .await
            .ok()?;
        if let Ok(mut tickets) = self.typing_tickets.write() {
            tickets.insert(connection.id, ticket.clone());
        }
        Some(ticket)
    }

    /// Clears every process-local cache for one removed or reconnected
    /// connection: its typing ticket, cached language, delivered waiting cards,
    /// and send lock.
    fn forget_connection_runtime(&self, id: Id) {
        if let Ok(mut tickets) = self.typing_tickets.write() {
            tickets.remove(&id);
        }
        if let Ok(mut langs) = self.inbound_languages.write() {
            langs.remove(&id);
        }
        if let Ok(mut delivered) = self.delivered.write() {
            delivered.remove(&id);
        }
        if let Ok(mut locks) = self.send_locks.lock() {
            locks.remove(&id);
        }
    }

    /// Resumes one paused connection because its User sent a message.
    ///
    /// A paused connection still receives replies; without this the owner
    /// would answer `Ok` without delivering and the poller would advance past
    /// the message.
    pub(crate) async fn resume_for_inbound(&self, connection: Id, generation: i64) -> bool {
        let resumed = matches!(
            self.store
                .resume_channel_inbound(connection, generation, now_micros())
                .await,
            Ok(true)
        );
        // The manager may have already resumed the row while this Space's
        // cache still says paused; accept the authoritative active row.
        let active = if resumed {
            true
        } else {
            matches!(
                self.store.channel_connection(connection).await,
                Ok(Some(row)) if row.token_generation == generation && row.status == "active"
            )
        };
        if !active {
            return false;
        }
        let Ok(mut state) = self.state.write() else {
            return false;
        };
        let Some(updated) = state.connections.get_mut(&connection) else {
            return false;
        };
        if updated.token_generation != generation {
            return false;
        }
        match updated.status {
            ChannelStatus::Paused => {
                updated.status = ChannelStatus::Active;
                updated.paused_until = None;
                updated.last_error = None;
                updated.updated_at = now_micros();
                true
            }
            ChannelStatus::Active => true,
            ChannelStatus::ReauthRequired | ChannelStatus::Disabled => false,
        }
    }

    /// Records a temporary pause on one connection of the given generation.
    pub async fn mark_paused(
        &self,
        connection: Id,
        generation: i64,
        reason: &str,
        until: i64,
    ) -> bool {
        let Some(current) = self.connection(connection) else {
            return false;
        };
        if current.token_generation != generation
            || !matches!(
                current.status,
                ChannelStatus::Active | ChannelStatus::Paused
            )
        {
            return false;
        }
        match self
            .store
            .update_channel_status(
                connection,
                generation,
                STATUS_PAUSED.to_owned(),
                Some(reason.to_owned()),
                Some(until),
            )
            .await
        {
            Ok(true) => {}
            _ => return false,
        }
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && matches!(
                updated.status,
                ChannelStatus::Active | ChannelStatus::Paused
            )
        {
            updated.status = ChannelStatus::Paused;
            updated.last_error = Some(reason.to_owned());
            updated.paused_until = Some(until);
            updated.updated_at = now_micros();
        }
        true
    }

    /// Mirrors a durable `last_error` change on an active connection into this
    /// process's in-memory cache without issuing a second database write.
    pub fn sync_last_error_in_memory(
        &self,
        connection: Id,
        generation: i64,
        last_error: Option<&str>,
    ) {
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && updated.status == ChannelStatus::Active
        {
            updated.last_error = last_error.map(str::to_owned);
            updated.updated_at = now_micros();
        }
    }

    /// Mirrors a durable `paused -> active` resume into this process's
    /// in-memory cache without issuing a second database write.
    pub fn sync_resumed_in_memory(&self, connection: Id, generation: i64) {
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && updated.status == ChannelStatus::Paused
        {
            updated.status = ChannelStatus::Active;
            updated.paused_until = None;
            updated.last_error = None;
            updated.updated_at = now_micros();
        }
    }

    /// Mirrors a durable `reauth_required` transition into this process's
    /// in-memory cache without issuing a second database write.
    pub fn sync_reauthorization_in_memory(&self, connection: Id, generation: i64, reason: &str) {
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && updated.status != ChannelStatus::Disabled
        {
            updated.status = ChannelStatus::ReauthRequired;
            updated.last_error = Some(reason.to_owned());
            updated.paused_until = None;
            updated.updated_at = now_micros();
        }
    }

    /// Mirrors a durable `paused` transition into this process's in-memory
    /// cache without issuing a second database write.
    pub fn sync_paused_in_memory(&self, connection: Id, generation: i64, reason: &str, until: i64) {
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
            && matches!(
                updated.status,
                ChannelStatus::Active | ChannelStatus::Paused
            )
        {
            updated.status = ChannelStatus::Paused;
            updated.last_error = Some(reason.to_owned());
            updated.paused_until = Some(until);
            updated.updated_at = now_micros();
        }
    }

    fn forget_auth(&self, auth_id: Id) {
        if let Ok(mut state) = self.state.write() {
            state.pending.remove(&auth_id);
        }
    }

    fn forget_telegram_auth(&self, auth_id: Id) {
        if let Ok(mut state) = self.state.write() {
            state.pending_telegram.remove(&auth_id);
        }
    }

    pub(crate) fn require_kind_enabled(&self, kind: ChannelKind) -> Result<(), ApiError> {
        if self.kind_enabled(kind) {
            Ok(())
        } else {
            let label = match kind {
                ChannelKind::Weixin => "WeChat",
                ChannelKind::Telegram => "Telegram",
            };
            Err(ApiError::unavailable(format!(
                "this deployment disabled the {label} channel"
            )))
        }
    }
}

/// Checks whether an inbound private message is `/start <code>` (or
/// `/start@<bot_username> <code>`) matching the exact one-time pairing code.
pub(crate) fn matches_telegram_start_code(
    text: &str,
    bot_username: &str,
    expected_code: &str,
) -> bool {
    let mut parts = text.split_whitespace();
    let Some(cmd) = parts.next() else {
        return false;
    };
    let Some(code) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    let valid_cmd = cmd == "/start"
        || cmd
            .strip_prefix("/start@")
            .is_some_and(|name| name.eq_ignore_ascii_case(bot_username));
    valid_cmd && code == expected_code
}

/// Maps one protocol failure to a bounded diagnostic label without secrets.
fn auth_error_kind(error: &ChannelError) -> &'static str {
    match error {
        ChannelError::StaleToken => "stale_token",
        ChannelError::RateLimited => "rate_limited",
        ChannelError::Config(_) => "config",
        ChannelError::Protocol(_) => "protocol",
        ChannelError::Transport(_) => "transport",
        ChannelError::Timeout => "timeout",
        ChannelError::Http(_) => "http",
        ChannelError::TooLarge => "too_large",
        ChannelError::MediaDecrypt => "media_decrypt",
    }
}

/// Maps one protocol failure to the API's vocabulary without leaking a token.
pub(crate) fn channel_error(error: ChannelError) -> ApiError {
    channel_error_for(ChannelKind::Weixin, error)
}

pub(crate) fn channel_error_for(kind: ChannelKind, error: ChannelError) -> ApiError {
    let name = match kind {
        ChannelKind::Weixin => "WeChat",
        ChannelKind::Telegram => "Telegram",
    };
    match error {
        ChannelError::StaleToken => match kind {
            ChannelKind::Weixin => {
                ApiError::forbidden("the WeChat login expired; scan the QR code again")
            }
            ChannelKind::Telegram => ApiError::forbidden(
                "the Telegram bot token was rejected; reconnect with a valid token",
            ),
        },
        ChannelError::RateLimited => {
            ApiError::unavailable(format!("{name} is rate limiting messages"))
        }
        ChannelError::Config(_) => {
            ApiError::invalid_argument(format!("the {name} channel configuration is not accepted"))
        }
        ChannelError::Protocol(_) => {
            ApiError::unavailable(format!("{name} did not answer with a usable API message"))
        }
        ChannelError::Transport(_) | ChannelError::Timeout => {
            ApiError::unavailable(format!("{name} is unreachable"))
        }
        ChannelError::Http(status) => ApiError::unavailable(match status {
            401 | 403 => format!("{name} refused the channel credential"),
            _ => format!("{name} refused the request"),
        }),
        ChannelError::TooLarge => {
            ApiError::invalid_argument(format!("the file is larger than {name} accepts"))
        }
        ChannelError::MediaDecrypt => ApiError::invalid_argument("the file could not be decrypted"),
    }
}

pub fn secret_error_kind(error: &SecretsError) -> &'static str {
    match error {
        SecretsError::NotFound => "missing",
        SecretsError::MissingMasterKey => "missing_master_key",
        SecretsError::Decrypt => "decrypt",
        SecretsError::Kek(_) => "kek",
        SecretsError::Config(_) => "config",
        SecretsError::Key | SecretsError::Encrypt | SecretsError::Corrupt => "unreadable",
        SecretsError::Io(_) => "io",
        _ => "store",
    }
}

/// Returns the display name of a Bot, when it still exists.
pub(crate) fn bot_name(state: &neha_record::state::State, bot: Id) -> Option<String> {
    state.bots.get(&bot).map(|view| view.name.clone())
}

/// Returns whether a User may target a Bot with their channel.
pub(crate) fn bot_usable(state: &neha_record::state::State, user: Id, bot: Id) -> bool {
    state.can_use_bot(bot, user).is_some()
}

/// Clears a legacy auto-pinned target that names the User's current Primary Bot.
///
/// A connection created before following the Primary Bot was the default stored
/// the then-current Primary Bot in `target_bot_id`. When that target still
/// names the current Primary Bot it is equivalent to following, so clear it
/// persistently. A target naming another Bot stays the User's explicit choice.
///
/// A connection whose old auto-pinned Bot stopped being Primary before this
/// upgrade cannot be told apart from an explicit choice; it stays explicit, and
/// the User can restore following from Settings or with
/// `neha channel target wechat --follow`. Writes through the public settings
/// path already normalize a target equal to the Primary Bot to following, so a
/// later explicit choice of the current Primary Bot is not cleared again.
pub(crate) async fn clear_legacy_pinned_targets(
    store: &Arc<dyn neha_record_sql::store::RecordBackend>,
    state: &neha_record::state::SharedState,
) -> Result<usize, neha_record_sql::store::StoreError> {
    let rows = store.channel_connections().await?;
    let pinned: Vec<Id> = {
        let Ok(state) = state.read() else {
            return Ok(0);
        };
        rows.iter()
            .filter(|row| {
                row.target_bot_id
                    .is_some_and(|target| state.primary_bot(row.user_id) == Some(target))
            })
            .map(|row| row.id)
            .collect()
    };
    let mut cleared = 0;
    for id in pinned {
        if store.update_channel_settings(id, Some(None), None).await? {
            cleared += 1;
        }
    }
    Ok(cleared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::secret_name;
    use neha_record_sql::store::StoredChannelConnection;

    fn connection(status: &str, context: &str, inbound: Option<i64>) -> ChannelConnection {
        ChannelConnection::from_stored(StoredChannelConnection {
            id: Id::new(),
            user_id: Id::new(),
            channel_kind: "weixin".to_owned(),
            target_bot_id: None,
            external_bot_id: "bot@external.example".to_owned(),
            external_user_id: "user@external.example".to_owned(),
            base_url: "https://weixin.example".to_owned(),
            sync_cursor: String::new(),
            last_context_token: context.to_owned(),
            last_inbound_at: inbound,
            sync_mode: "smart".to_owned(),
            status: status.to_owned(),
            token_generation: 1,
            paused_until: None,
            last_error: None,
            poller_pod_id: None,
            poller_lease_until: None,
            created_at: 1,
            updated_at: 1,
        })
    }

    fn connection_for(user: Id, target_bot_id: Option<Id>) -> ChannelConnection {
        let mut connection = connection("active", "ctx", None);
        connection.user_id = user;
        connection.target_bot_id = target_bot_id;
        connection
    }

    fn bot(state: &mut neha_record::state::State, owner: Id, name: &str) -> Id {
        let mut view = crate::commands::fixtures::bot_view();
        let id = Id::new();
        view.id = id;
        view.owner = owner;
        view.name = name.to_owned();
        state.bots.insert(id, view);
        id
    }

    #[test]
    fn the_proactive_window_needs_an_active_connection_and_a_recent_message() {
        let now = 1_000_000_000_i64;
        assert!(connection("active", "ctx", Some(now - 1)).proactive_window_open(now));
        assert!(
            !connection(
                "active",
                "ctx",
                Some(now - crate::channel::PROACTIVE_WINDOW_US - 1)
            )
            .proactive_window_open(now)
        );
        assert!(!connection("active", "ctx", None).proactive_window_open(now));
        assert!(!connection("active", "  ", Some(now - 1)).proactive_window_open(now));
        assert!(!connection("paused", "ctx", Some(now - 1)).proactive_window_open(now));
        assert!(!connection("reauth_required", "ctx", Some(now - 1)).proactive_window_open(now));
        assert!(!connection("disabled", "ctx", Some(now - 1)).proactive_window_open(now));
    }

    #[test]
    fn a_connection_targets_its_explicit_bot_or_falls_back_to_the_primary_bot() {
        let owner = Id::new();
        let stranger = Id::new();
        let mut state = neha_record::state::State::default();
        let primary = bot(&mut state, owner, "Primary");
        let other = bot(&mut state, owner, "Other");
        state.primary_bots.insert(owner, primary);

        // Following resolves the User's Primary Bot slot.
        let following = connection_for(owner, None);
        assert!(following.follows_primary());
        assert_eq!(following.target_bot(&state), Some(primary));

        // An explicit usable target wins over the Primary Bot.
        let explicit = connection_for(owner, Some(other));
        assert!(!explicit.follows_primary());
        assert_eq!(explicit.target_bot(&state), Some(other));

        // Re-pointing the Primary Bot moves a follower, not an explicit target.
        let third = bot(&mut state, owner, "Third");
        state.primary_bots.insert(owner, third);
        assert_eq!(following.target_bot(&state), Some(third));
        assert_eq!(explicit.target_bot(&state), Some(other));

        // An explicit target the User can no longer use falls back to Primary.
        state.bots.remove(&other);
        assert_eq!(explicit.target_bot(&state), Some(third));
        assert!(!explicit.follows_primary());

        // A shared Bot is a usable explicit target, never the Primary slot.
        let shared = bot(&mut state, owner, "Shared");
        state.bots.get_mut(&shared).expect("the shared Bot").access =
            neha::record::BotAccess::Everyone;
        let shared_target = connection_for(stranger, Some(shared));
        assert_eq!(shared_target.target_bot(&state), Some(shared));
        assert_eq!(connection_for(stranger, None).target_bot(&state), None);

        // A User with no usable Bot resolves None in both states.
        let following_none = connection_for(stranger, None);
        assert!(following_none.follows_primary());
        assert_eq!(following_none.target_bot(&state), None);
        let unusable = connection_for(stranger, Some(third));
        assert!(!unusable.follows_primary());
        assert_eq!(unusable.target_bot(&state), None);
    }

    fn pending_auth(user: Id, started_at: i64) -> PendingAuth {
        PendingAuth {
            user,
            qrcode: format!("qr-{started_at}"),
            api_base: "https://weixin.example".to_owned(),
            target_bot: None,
            started_at,
        }
    }

    #[test]
    fn a_user_holds_at_most_three_qr_sessions() {
        let now = 10_000_000_i64;
        let user = Id::new();
        let mut state = ChannelState::default();
        let mut ids = Vec::new();
        for age in [3, 2, 1] {
            let id = Id::new();
            state.pending.insert(id, pending_auth(user, now - age));
            ids.push(id);
        }
        prune_pending_auth(&mut state, user, now);
        assert_eq!(state.pending.len(), MAX_PENDING_AUTH_PER_USER - 1);
        assert!(
            !state.pending.contains_key(&ids[0]),
            "the oldest scan is replaced"
        );
        assert!(state.pending.contains_key(&ids[1]));
        assert!(state.pending.contains_key(&ids[2]));
    }

    async fn test_store() -> (
        tempfile::TempDir,
        Arc<dyn neha_record_sql::store::RecordBackend>,
        Arc<Secrets>,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let secrets = Arc::new(
            Secrets::load_with_kek(
                &home,
                store.backend(),
                store.space_scope().to_owned(),
                crate::config::DeploymentMode::Local,
                None,
            )
            .await
            .unwrap(),
        );
        (directory, store.backend(), secrets)
    }

    fn stored_row(user: Id, status: &str, generation: i64) -> StoredChannelConnection {
        StoredChannelConnection {
            id: Id::new(),
            user_id: user,
            channel_kind: "weixin".to_owned(),
            target_bot_id: Some(Id::new()),
            external_bot_id: "bot@external.example".to_owned(),
            external_user_id: "user@external.example".to_owned(),
            base_url: neha_channel::weixin::DEFAULT_API_BASE.to_owned(),
            sync_cursor: "cursor".to_owned(),
            last_context_token: "context".to_owned(),
            last_inbound_at: Some(5),
            sync_mode: "wechat_only".to_owned(),
            status: status.to_owned(),
            token_generation: generation,
            paused_until: None,
            last_error: None,
            poller_pod_id: Some("old-pod".to_owned()),
            poller_lease_until: Some(9_999),
            created_at: 111,
            updated_at: 111,
        }
    }

    fn credentials() -> neha_channel::WeixinCredentials {
        neha_channel::WeixinCredentials {
            bot_token: "token".to_owned(),
            bot_id: "bot@external.example".to_owned(),
            user_id: "user@external.example".to_owned(),
            base_url: neha_channel::weixin::DEFAULT_API_BASE.to_owned(),
        }
    }

    #[test]
    fn an_immediate_typing_report_needs_a_live_connection() {
        use crate::server::channel_outbound::typing_ready;

        let mut ready = connection("active", "ctx", Some(1));
        ready.token = Some("token".to_owned());
        assert!(typing_ready(&ready));

        let mut no_token = ready.clone();
        no_token.token = None;
        assert!(!typing_ready(&no_token));

        let mut no_context = ready.clone();
        no_context.last_context_token.clear();
        assert!(!typing_ready(&no_context));

        let mut paused = ready.clone();
        paused.status = ChannelStatus::Paused;
        assert!(!typing_ready(&paused));
    }

    #[tokio::test]
    async fn a_disabled_deployment_refuses_the_channel_write_paths() {
        let (_directory, store, secrets) = test_store().await;
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            secrets,
            &crate::config::SecurityPolicy::default(),
            false,
        )
        .await;
        // `PATCH` and `DELETE` call this same gate before any write.
        assert!(channels.require_kind_enabled(ChannelKind::Weixin).is_err());
        assert!(
            channels
                .require_kind_enabled(ChannelKind::Telegram)
                .is_err()
        );
        // `auth_start` reaches the gate before it builds a client or a socket.
        assert!(channels.auth_start(Id::new(), None).await.is_err());
        assert!(channels.connections().is_empty());
    }

    #[tokio::test]
    async fn wechat_and_telegram_coexist_per_user_with_independent_settings_and_disconnect() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let mut wx = stored_row(user, "active", 1);
        wx.sync_mode = "smart".to_owned();
        let mut tg = stored_row(user, "active", 1);
        tg.sync_mode = "smart".to_owned();
        tg.channel_kind = "telegram".to_owned();
        tg.external_bot_id = "neha_bot".to_owned();
        tg.external_user_id = "998877".to_owned();
        tg.base_url = "https://api.telegram.org".to_owned();

        let wx_secret = secret_name_for("weixin", wx.id);
        let tg_secret = secret_name_for("telegram", tg.id);
        store.save_channel_connection(wx.clone()).await.unwrap();
        store.save_channel_connection(tg.clone()).await.unwrap();
        secrets
            .put_named_secret(&wx_secret, b"wx-token")
            .await
            .unwrap();
        secrets
            .put_named_secret(&tg_secret, b"tg-token")
            .await
            .unwrap();

        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        assert_eq!(channels.connections_for(user).len(), 2);
        assert_eq!(
            channels
                .connection_for_kind(user, ChannelKind::Weixin)
                .unwrap()
                .token
                .as_deref(),
            Some("wx-token")
        );
        assert_eq!(
            channels
                .connection_for_kind(user, ChannelKind::Telegram)
                .unwrap()
                .token
                .as_deref(),
            Some("tg-token")
        );

        // Changing Telegram's sync mode leaves WeChat untouched.
        let updated_tg = channels
            .apply_settings(
                user,
                ChannelKind::Telegram,
                None,
                Some(SyncMode::WechatOnly),
            )
            .await
            .unwrap();
        assert_eq!(updated_tg.sync_mode, SyncMode::WechatOnly);
        assert_eq!(
            channels
                .connection_for_kind(user, ChannelKind::Weixin)
                .unwrap()
                .sync_mode,
            SyncMode::Smart
        );

        // Disconnecting WeChat removes only WeChat's row & secret; Telegram remains intact.
        channels
            .disconnect(user, ChannelKind::Weixin)
            .await
            .unwrap();
        assert!(
            channels
                .connection_for_kind(user, ChannelKind::Weixin)
                .is_none()
        );
        assert!(
            channels
                .connection_for_kind(user, ChannelKind::Telegram)
                .is_some()
        );
        assert!(
            secrets
                .get_named_secret(&wx_secret)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            secrets
                .get_named_secret(&tg_secret)
                .await
                .unwrap()
                .as_deref(),
            Some("tg-token")
        );
    }

    #[tokio::test]
    async fn a_disabled_row_never_reopens_as_a_connection() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let row = stored_row(user, "disabled", 3);
        store.save_channel_connection(row.clone()).await.unwrap();
        let channels = Channels::open_with_enabled(
            store,
            secrets,
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        assert!(channels.connections().is_empty());
        assert!(channels.connection_for(user).is_none());
    }

    #[tokio::test]
    async fn a_connection_whose_startup_token_read_failed_reloads_its_token() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let row = stored_row(user, "active", 5);
        store.save_channel_connection(row.clone()).await.unwrap();

        // The row opens even though its sealed token is absent, leaving the
        // cached connection at the current generation without a token.
        let channels = Channels::open_with_enabled(
            store.clone(),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        let cached = channels.connection(row.id).expect("the connection");
        assert_eq!(cached.token_generation, row.token_generation);
        assert!(cached.token.is_none());

        // A later refresh at the same generation must load the token now that
        // it exists instead of taking the same-generation fast path.
        secrets
            .put_named_secret(&secret_name(row.id), b"recovered-token")
            .await
            .unwrap();
        channels.refresh_connection(row.id).await.unwrap();
        assert_eq!(
            channels
                .connection(row.id)
                .expect("the refreshed connection")
                .token
                .as_deref(),
            Some("recovered-token")
        );
    }

    #[tokio::test]
    async fn a_connection_row_read_failure_at_start_is_loaded_on_a_later_request() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let secrets = Arc::new(
            Secrets::load_with_kek(
                &home,
                store.backend(),
                store.space_scope().to_owned(),
                crate::config::DeploymentMode::Local,
                None,
            )
            .await
            .unwrap(),
        );
        let user = Id::new();
        let row = stored_row(user, "active", 3);
        store.save_channel_connection(row.clone()).await.unwrap();
        secrets
            .put_named_secret(&secret_name(row.id), b"recovered-token")
            .await
            .unwrap();
        let disabled = stored_row(Id::new(), "disabled", 1);
        store
            .save_channel_connection(disabled.clone())
            .await
            .unwrap();

        // A missing table makes the startup connection-row read fail once.
        use sqlx::Connection as _;
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(home.db_path());
        let mut conn = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE channel_connections RENAME TO channel_connections_unavailable")
            .execute(&mut conn)
            .await
            .unwrap();
        let channels = Channels::open_with_enabled(
            store.backend(),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        assert!(
            channels.connections().is_empty(),
            "a failed startup read is not authoritative"
        );
        sqlx::query("ALTER TABLE channel_connections_unavailable RENAME TO channel_connections")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        // A later asynchronous request retries the read and restores the
        // stored connections with their tokens and disabled rows filtered.
        channels
            .ensure_loaded()
            .await
            .expect("the later load succeeds");
        let loaded = channels
            .connection(row.id)
            .expect("the stored connection is visible");
        assert_eq!(loaded.status, ChannelStatus::Active);
        assert_eq!(loaded.token.as_deref(), Some("recovered-token"));
        assert!(channels.connection_for(user).is_some());
        assert!(
            channels.connection(disabled.id).is_none(),
            "a disabled row is still not a connection"
        );
    }

    #[tokio::test]
    async fn a_reconnect_reuses_the_row_its_unique_key_already_holds() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let historical = stored_row(user, "disabled", 7);
        store
            .save_channel_connection(historical.clone())
            .await
            .unwrap();
        let channels = Channels::open_with_enabled(
            store.clone(),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // A scan after a lifecycle end reuses the row instead of colliding on
        // the unique key, and clears the stale poller lease.
        let connection = channels
            .store_confirmed(user, None, None, credentials())
            .await
            .expect("a reconnect never collides with the unique key");
        assert_eq!(connection.id, historical.id);
        assert_eq!(connection.token_generation, historical.token_generation + 1);
        assert_eq!(connection.created_at, historical.created_at);
        assert_eq!(connection.sync_mode, SyncMode::WechatOnly);
        assert_eq!(connection.status, ChannelStatus::Active);
        assert_eq!(connection.poller_pod_id, None);
        let rows = store.channel_connections().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, historical.id);
        assert_eq!(rows[0].status, "active");

        // A second scan keeps the same row and bumps the generation again.
        let again = channels
            .store_confirmed(user, None, None, credentials())
            .await
            .unwrap();
        assert_eq!(again.id, historical.id);
        assert_eq!(again.token_generation, historical.token_generation + 2);
        assert_eq!(store.channel_connections().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn legacy_pinned_targets_are_cleared_but_real_overrides_stay() {
        let (_directory, store, _secrets) = test_store().await;
        let owner = Id::new();
        let other_owner = Id::new();
        let mut state = neha_record::state::State::default();
        let primary = bot(&mut state, owner, "Primary");
        state.primary_bots.insert(owner, primary);
        let other_primary = bot(&mut state, other_owner, "Other Primary");
        let other = bot(&mut state, other_owner, "Other");
        state.primary_bots.insert(other_owner, other_primary);
        let shared = neha_record::state::SharedState::from_state(state);
        let mut pinned = stored_row(owner, "active", 1);
        pinned.target_bot_id = Some(primary);
        let mut explicit = stored_row(other_owner, "active", 2);
        explicit.target_bot_id = Some(other);
        store
            .save_channel_connection(pinned.clone())
            .await
            .expect("save the pinned row");
        store
            .save_channel_connection(explicit.clone())
            .await
            .expect("save the explicit row");

        let cleared = clear_legacy_pinned_targets(&store, &shared)
            .await
            .expect("clear legacy targets");
        assert_eq!(cleared, 1);
        let rows = store.channel_connections().await.expect("read rows");
        let pinned = rows
            .iter()
            .find(|row| row.id == pinned.id)
            .expect("the pinned row survives");
        assert_eq!(
            pinned.target_bot_id, None,
            "a target equal to the current Primary Bot starts following"
        );
        let explicit = rows
            .iter()
            .find(|row| row.id == explicit.id)
            .expect("the explicit row survives");
        assert_eq!(
            explicit.target_bot_id,
            Some(other),
            "a target naming another Bot stays the User's override"
        );

        // The migration runs once per start but stays idempotent: a later
        // connection with no explicit target has nothing to clear.
        let cleared = clear_legacy_pinned_targets(&store, &shared)
            .await
            .expect("second pass");
        assert_eq!(cleared, 0);
    }

    #[tokio::test]
    async fn a_first_connection_follows_the_primary_bot_and_a_rescan_keeps_its_choice() {
        let (_directory, store, secrets) = test_store().await;
        let channels = Channels::open_with_enabled(
            store,
            secrets,
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // A first scan without an explicit target follows the Primary Bot
        // instead of freezing the current one into the row.
        let follower = Id::new();
        let connection = channels
            .store_confirmed(follower, None, None, credentials())
            .await
            .expect("the first connection");
        assert_eq!(connection.target_bot_id, None);
        assert!(connection.follows_primary());
        let rescan = channels
            .store_confirmed(follower, None, None, credentials())
            .await
            .expect("the rescan");
        assert_eq!(rescan.target_bot_id, None, "a rescan keeps following");

        // An explicit target chosen at the scan is stored and preserved by a
        // later scan that names none.
        let explicit = Id::new();
        let target = Id::new();
        let chosen = channels
            .store_confirmed(explicit, None, Some(target), credentials())
            .await
            .expect("the explicit connection");
        assert_eq!(chosen.target_bot_id, Some(target));
        assert!(!chosen.follows_primary());
        let kept = channels
            .store_confirmed(explicit, None, None, credentials())
            .await
            .expect("the rescan preserves the target");
        assert_eq!(kept.target_bot_id, Some(target));
    }

    #[tokio::test]
    async fn clearing_a_target_keeps_the_connection_following() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let row = stored_row(user, "active", 1);
        store.save_channel_connection(row.clone()).await.unwrap();
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            secrets,
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        assert!(
            channels
                .connection(row.id)
                .expect("the stored connection")
                .target_bot_id
                .is_some()
        );

        let target = channels
            .connection(row.id)
            .expect("the stored connection")
            .target_bot_id
            .expect("an explicit target");
        channels
            .clear_deleted_target(target)
            .await
            .expect("the deleted target clears");
        let cleared = channels
            .connection(row.id)
            .expect("clearing a target keeps the connection");
        assert_eq!(cleared.target_bot_id, None);
        assert!(cleared.follows_primary());
        let stored = store
            .channel_connection(row.id)
            .await
            .expect("the stored row")
            .expect("the row survives");
        assert_eq!(stored.target_bot_id, None);
    }

    #[tokio::test]
    async fn concurrent_confirmations_share_one_row_and_advance_generation() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let channels = Channels::open_with_enabled(
            store.clone(),
            secrets,
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        let (first, second) = tokio::join!(
            channels.store_confirmed(user, None, None, credentials()),
            channels.store_confirmed(user, None, None, credentials()),
        );
        let first = first.expect("the first confirmation");
        let second = second.expect("the second confirmation");
        assert_eq!(first.id, second.id, "one unique-key row");
        let mut generations = [first.token_generation, second.token_generation];
        generations.sort_unstable();
        assert_eq!(
            generations,
            [1, 2],
            "each confirmation consumes a generation"
        );
        assert_eq!(channels.connections().len(), 1);
        assert_eq!(store.channel_connections().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_cancelled_scan_cannot_store_credentials() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let channels = Channels::open_with_enabled(
            store.clone(),
            secrets,
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        let error = channels
            .store_confirmed(user, Some(Id::new()), None, credentials())
            .await
            .expect_err("the pending scan is gone");
        assert_eq!(error.code(), neha::error::ErrorCode::Unavailable);
        assert!(store.channel_connections().await.unwrap().is_empty());
        assert!(channels.connections().is_empty());
    }

    #[tokio::test]
    async fn a_second_channel_starts_channel_only_while_the_first_stays_smart() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // The first channel a User binds follows Smart sync.
        let weixin = channels
            .store_confirmed(user, None, None, credentials())
            .await
            .unwrap();
        assert_eq!(weixin.sync_mode, SyncMode::Smart);

        // A brand-new second channel starts channel-only so one piece of work
        // does not reach two external chats.
        channels.state.write().unwrap().pending_telegram.insert(
            Id::new(),
            PendingTelegramAuth {
                user,
                bot_token: "123456:TEST".to_owned(),
                bot_username: "neha_test_bot".to_owned(),
                api_base: "https://api.telegram.org".to_owned(),
                pairing_code: "neha_test".to_owned(),
                offset: None,
                target_bot: None,
                started_at: 0,
            },
        );
        let auth_id = *channels
            .state
            .read()
            .unwrap()
            .pending_telegram
            .keys()
            .next()
            .unwrap();
        let telegram = channels
            .store_confirmed_telegram(
                user,
                auth_id,
                None,
                "123456:TEST".to_owned(),
                "neha_test_bot".to_owned(),
                "998877".to_owned(),
                "chat-1".to_owned(),
                "https://api.telegram.org".to_owned(),
                String::new(),
            )
            .await
            .unwrap();
        assert_eq!(telegram.sync_mode, SyncMode::WechatOnly);
        assert_eq!(telegram.to_stored().sync_mode, "channel_only");

        // Reconnecting the existing WeChat row keeps the mode the User chose,
        // even though Telegram now follows Smart sync.
        channels
            .apply_settings(user, ChannelKind::Telegram, None, Some(SyncMode::Smart))
            .await
            .unwrap();
        channels
            .apply_settings(user, ChannelKind::Weixin, None, Some(SyncMode::WechatOnly))
            .await
            .unwrap();
        let reconnected = channels
            .store_confirmed(user, None, None, credentials())
            .await
            .unwrap();
        assert_eq!(reconnected.sync_mode, SyncMode::WechatOnly);
    }

    #[test]
    fn an_expired_qr_session_of_another_user_is_dropped() {
        let now = 10_000_000_i64;
        let user = Id::new();
        let other = Id::new();
        let fresh = Id::new();
        let expired = Id::new();
        let mut state = ChannelState::default();
        state.pending.insert(fresh, pending_auth(other, now - 1));
        state
            .pending
            .insert(expired, pending_auth(other, now - AUTH_TTL_US));
        prune_pending_auth(&mut state, user, now);
        assert!(state.pending.contains_key(&fresh));
        assert!(
            !state.pending.contains_key(&expired),
            "another User's abandoned scan does not stay in memory forever"
        );
    }

    #[test]
    fn delivered_card_kind_parses_current_and_legacy_control_request() {
        assert_eq!(
            DeliveredCardKind::parse("control_request"),
            Some(DeliveredCardKind::ControlRequest)
        );
        assert_eq!(
            DeliveredCardKind::parse("takeover"),
            Some(DeliveredCardKind::ControlRequest)
        );
        assert_eq!(
            DeliveredCardKind::ControlRequest.as_str(),
            "control_request"
        );
        assert_eq!(
            DeliveredCardKind::ControlRequest.storage_names(),
            &["control_request", "takeover"]
        );
        assert_eq!(
            DeliveredCardKind::Vault.storage_names(),
            &["credential", "vault"]
        );
    }

    #[tokio::test]
    async fn take_delivered_cards_settles_and_deletes_legacy_takeover_and_vault_rows() {
        let (_directory, store, secrets) = test_store().await;
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;
        let connection_a = Id::new();
        let connection_b = Id::new();
        let takeover_card = Id::new();
        let vault_card = Id::new();
        store
            .save_channel_delivered_cards(vec![
                StoredChannelDeliveredCard {
                    connection_id: connection_a,
                    card_kind: "takeover".to_owned(),
                    card_id: takeover_card,
                    chat_id: Id::new(),
                    external_message_id: Some("msg-1".to_owned()),
                    created_at: 1,
                },
                StoredChannelDeliveredCard {
                    connection_id: connection_b,
                    card_kind: "takeover".to_owned(),
                    card_id: takeover_card,
                    chat_id: Id::new(),
                    external_message_id: Some("msg-2".to_owned()),
                    created_at: 2,
                },
                StoredChannelDeliveredCard {
                    connection_id: connection_a,
                    card_kind: "vault".to_owned(),
                    card_id: vault_card,
                    chat_id: Id::new(),
                    external_message_id: Some("msg-3".to_owned()),
                    created_at: 3,
                },
            ])
            .await
            .unwrap();

        // Single-connection take matches and deletes legacy `takeover` row.
        let taken_one = channels
            .take_delivered_card_for_connection(
                connection_a,
                DeliveredCardKind::ControlRequest,
                takeover_card,
            )
            .await
            .expect("legacy takeover row for connection_a should match");
        assert_eq!(taken_one.card_kind, "takeover");
        assert!(
            channels
                .take_delivered_card_for_connection(
                    connection_a,
                    DeliveredCardKind::ControlRequest,
                    takeover_card,
                )
                .await
                .is_none(),
            "taken legacy row must be deleted from store"
        );

        // Card-wide take settles and deletes remaining legacy `takeover` row on connection_b.
        let taken_all = channels
            .take_delivered_cards_for_card(DeliveredCardKind::ControlRequest, takeover_card)
            .await;
        assert_eq!(taken_all.len(), 1);
        assert_eq!(taken_all[0].connection_id, connection_b);
        assert!(
            channels
                .take_delivered_cards_for_card(DeliveredCardKind::ControlRequest, takeover_card)
                .await
                .is_empty()
        );

        // Card-wide take also settles and deletes legacy `vault` rows.
        let taken_vault = channels
            .take_delivered_cards_for_card(DeliveredCardKind::Vault, vault_card)
            .await;
        assert_eq!(taken_vault.len(), 1);
        assert_eq!(taken_vault[0].card_kind, "vault");
        assert!(
            channels
                .take_delivered_cards_for_card(DeliveredCardKind::Vault, vault_card)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn refresh_connection_refreshes_status_when_token_is_missing_corrupt_or_tampered() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let mut row = stored_row(user, "active", 5);
        store.save_channel_connection(row.clone()).await.unwrap();
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // 1. Missing secret row (`Ok(None)`): refresh succeeds and mirrors DB status/last_error.
        row.status = "reauth_required".to_owned();
        row.last_error = Some("stale_token".to_owned());
        store.save_channel_connection(row.clone()).await.unwrap();
        channels
            .refresh_connection(row.id)
            .await
            .expect("missing secret row does not fail refresh");
        let refreshed = channels
            .connection(row.id)
            .expect("connection stays cached after missing-secret refresh");
        assert_eq!(refreshed.status, ChannelStatus::ReauthRequired);
        assert_eq!(refreshed.last_error.as_deref(), Some("stale_token"));
        assert!(refreshed.token.is_none());

        // 2. Truncated ciphertext (`SecretsError::Corrupt`): refresh succeeds and mirrors DB fields.
        let name = secret_name(row.id);
        store
            .put_secret(name.clone(), vec![0x01, 0x02])
            .await
            .unwrap();
        row.last_error = Some("corrupt_token".to_owned());
        store.save_channel_connection(row.clone()).await.unwrap();
        channels
            .refresh_connection(row.id)
            .await
            .expect("truncated ciphertext does not fail refresh");
        let refreshed = channels
            .connection(row.id)
            .expect("connection stays cached after corrupt-secret refresh");
        assert_eq!(refreshed.status, ChannelStatus::ReauthRequired);
        assert_eq!(refreshed.last_error.as_deref(), Some("corrupt_token"));
        assert!(refreshed.token.is_none());

        // 3. Tampered ciphertext (`SecretsError::Decrypt`): refresh succeeds and mirrors DB fields.
        secrets
            .put_named_secret(&name, b"valid-token")
            .await
            .unwrap();
        let mut sealed = store
            .secret(&name)
            .await
            .unwrap()
            .expect("sealed token row exists");
        let last = sealed.last_mut().expect("sealed ciphertext is non-empty");
        *last ^= 0x5a;
        store.put_secret(name, sealed).await.unwrap();
        row.status = "paused".to_owned();
        row.last_error = Some("tampered_token".to_owned());
        store.save_channel_connection(row.clone()).await.unwrap();
        channels
            .refresh_connection(row.id)
            .await
            .expect("tampered ciphertext does not fail refresh");
        let refreshed = channels
            .connection(row.id)
            .expect("connection stays cached after tampered-secret refresh");
        assert_eq!(refreshed.status, ChannelStatus::Paused);
        assert_eq!(refreshed.last_error.as_deref(), Some("tampered_token"));
        assert!(refreshed.token.is_none());
    }

    #[tokio::test]
    async fn status_transition_guards_do_not_overwrite_reauth_required_or_disabled() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let mut row = stored_row(user, "reauth_required", 3);
        row.last_error = Some("stale_token".to_owned());
        store.save_channel_connection(row.clone()).await.unwrap();
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // `sync_paused_in_memory` and `mark_paused` must not downgrade `reauth_required`.
        channels.sync_paused_in_memory(row.id, row.token_generation, "rate_limited", 999);
        let cached = channels.connection(row.id).expect("reauth connection");
        assert_eq!(cached.status, ChannelStatus::ReauthRequired);
        assert_eq!(cached.last_error.as_deref(), Some("stale_token"));
        assert_eq!(cached.paused_until, None);

        assert!(
            !channels
                .mark_paused(row.id, row.token_generation, "rate_limited", 999)
                .await
        );
        let cached = channels.connection(row.id).expect("reauth connection");
        assert_eq!(cached.status, ChannelStatus::ReauthRequired);
        assert_eq!(cached.last_error.as_deref(), Some("stale_token"));

        // Neither `sync_reauthorization_in_memory` nor `mark_reauthorization` may overwrite `disabled`.
        if let Ok(mut state) = channels.state.write()
            && let Some(updated) = state.connections.get_mut(&row.id)
        {
            updated.status = ChannelStatus::Disabled;
            updated.last_error = Some("disconnected".to_owned());
        }
        channels.sync_reauthorization_in_memory(row.id, row.token_generation, "stale_token");
        let cached = channels.connection(row.id).expect("disabled connection");
        assert_eq!(cached.status, ChannelStatus::Disabled);
        assert_eq!(cached.last_error.as_deref(), Some("disconnected"));

        channels
            .mark_reauthorization(row.id, row.token_generation, "stale_token")
            .await;
        let cached = channels.connection(row.id).expect("disabled connection");
        assert_eq!(cached.status, ChannelStatus::Disabled);
        assert_eq!(cached.last_error.as_deref(), Some("disconnected"));
    }

    #[tokio::test]
    async fn resume_for_inbound_respects_memory_status_and_keeps_active_errors() {
        let (_directory, store, secrets) = test_store().await;
        let user = Id::new();
        let mut row = stored_row(user, "paused", 3);
        row.paused_until = None;
        store.save_channel_connection(row.clone()).await.unwrap();
        let channels = Channels::open_with_enabled(
            Arc::clone(&store),
            Arc::clone(&secrets),
            &crate::config::SecurityPolicy::default(),
            true,
        )
        .await;

        // A concurrent reauthorization or disable in memory must win over the
        // durable resume, and the resume reports the connection unusable.
        for status in [ChannelStatus::ReauthRequired, ChannelStatus::Disabled] {
            store.save_channel_connection(row.clone()).await.unwrap();
            {
                let mut state = channels.state.write().unwrap();
                let updated = state.connections.get_mut(&row.id).expect("cached row");
                updated.status = status;
                updated.last_error = Some("concurrent".to_owned());
                updated.paused_until = Some(123);
                updated.updated_at = 7;
            }
            assert!(
                !channels
                    .resume_for_inbound(row.id, row.token_generation)
                    .await,
                "{status:?} must not be resumed"
            );
            let cached = channels.connection(row.id).expect("cached row");
            assert_eq!(cached.status, status);
            assert_eq!(cached.last_error.as_deref(), Some("concurrent"));
            assert_eq!(cached.paused_until, Some(123));
            assert_eq!(cached.updated_at, 7);
        }

        // A missing memory row or another token generation fails closed.
        store.save_channel_connection(row.clone()).await.unwrap();
        {
            let mut state = channels.state.write().unwrap();
            let updated = state.connections.get_mut(&row.id).expect("cached row");
            updated.status = ChannelStatus::Paused;
        }
        assert!(
            !channels
                .resume_for_inbound(row.id, row.token_generation + 1)
                .await
        );
        {
            let mut state = channels.state.write().unwrap();
            state.connections.remove(&row.id);
        }
        assert!(
            !channels
                .resume_for_inbound(row.id, row.token_generation)
                .await
        );

        // A paused connection resumes and clears its pause fields.
        store.save_channel_connection(row.clone()).await.unwrap();
        {
            let mut state = channels.state.write().unwrap();
            let mut restored = ChannelConnection::from_stored(row.clone());
            restored.last_error = Some("rate_limited".to_owned());
            restored.paused_until = Some(999);
            restored.updated_at = 1;
            state.connections.insert(row.id, restored);
        }
        assert!(
            channels
                .resume_for_inbound(row.id, row.token_generation)
                .await
        );
        let cached = channels.connection(row.id).expect("cached row");
        assert_eq!(cached.status, ChannelStatus::Active);
        assert_eq!(cached.last_error, None);
        assert_eq!(cached.paused_until, None);
        assert!(cached.updated_at > 1);

        // An already active connection stays active and keeps its last error.
        {
            let mut state = channels.state.write().unwrap();
            let updated = state.connections.get_mut(&row.id).expect("cached row");
            updated.last_error = Some("keep".to_owned());
            updated.updated_at = 11;
        }
        assert!(
            channels
                .resume_for_inbound(row.id, row.token_generation)
                .await
        );
        let cached = channels.connection(row.id).expect("cached row");
        assert_eq!(cached.status, ChannelStatus::Active);
        assert_eq!(cached.last_error.as_deref(), Some("keep"));
        assert_eq!(cached.updated_at, 11);
    }
}
