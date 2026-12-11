//! The Space's channel state: connections, QR login, and short tags.
//!
//! The connection rows live in one auxiliary table; the bot token lives in
//! `space_secrets` under the row's name. This type keeps the readable copy in
//! memory so inbound routing and outbound delivery never open the database on
//! the Message path.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use neha::id::Id;
use neha_channel::weixin::{WeixinClient, WeixinConfig};
use neha_channel::{ChannelError, ChannelKind};

use super::{
    AUTH_TTL_US, STATUS_ACTIVE, STATUS_DISABLED, STATUS_PAUSED, STATUS_REAUTH_REQUIRED, SYNC_SMART,
    SYNC_WECHAT_ONLY, enabled_from_env, now_micros, secret_name,
};
use crate::error::ApiError;
use crate::secrets::{Secrets, SecretsError};
use crate::store::{Store, StoredChannelConnection};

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
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Smart => SYNC_SMART,
            Self::WechatOnly => SYNC_WECHAT_ONLY,
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "smart" => Some(Self::Smart),
            "wechat_only" => Some(Self::WechatOnly),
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
#[derive(Clone, Debug)]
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
            sync_mode: self.sync_mode.as_str().to_owned(),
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

    /// Whether a proactive message may still use this context token.
    pub(crate) fn proactive_window_open(&self, now: i64) -> bool {
        self.last_inbound_at
            .is_some_and(|at| now.saturating_sub(at) <= super::PROACTIVE_WINDOW_US)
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

#[derive(Default)]
struct ChannelState {
    connections: HashMap<Id, ChannelConnection>,
    pending: HashMap<Id, PendingAuth>,
}

/// Short approval tags (`#A1`) scoped to one Chat, recomputed per process.
#[derive(Default)]
struct TagState {
    approval: HashMap<(Id, Id), (Id, String)>,
    tag: HashMap<(Id, String), (Id, Id)>,
}

impl TagState {
    /// Allocates one deterministic tag across every Chat of a connection.
    ///
    /// A User can bind one WeChat account to a Space where two Bots each have
    /// a Chat, and the Space may restart between the card and the answer.
    /// Deriving the number from `(connection, approval)` gives the same tag on
    /// every open, so an old card can only resolve to its own Approval; an
    /// unknown tag is refused instead of answering a newer card.
    fn tag_for(&mut self, connection: Id, chat: Id, approval: Id) -> String {
        if let Some((_, tag)) = self.approval.get(&(connection, approval)) {
            return tag.clone();
        }
        let mut next = fnv1a(&format!("{connection}:{approval}")) % 4_000_000_000 + 1;
        loop {
            let tag = format!("#A{next}");
            match self.tag.get(&(connection, tag.clone())) {
                Some((existing_chat, existing_approval))
                    if *existing_chat == chat && *existing_approval == approval =>
                {
                    break;
                }
                Some(_) => next = next % 4_000_000_000 + 1,
                None => {
                    self.approval
                        .insert((connection, approval), (chat, tag.clone()));
                    self.tag.insert((connection, tag.clone()), (chat, approval));
                    return tag;
                }
            }
        }
        self.approval
            .get(&(connection, approval))
            .map(|(_, tag)| tag.clone())
            .unwrap_or_default()
    }

    fn approval_for(&self, connection: Id, tag: &str) -> Option<(Id, Id)> {
        self.tag.get(&(connection, tag.to_owned())).copied()
    }
}

/// FNV-1a over one tag seed; deterministic across processes and restarts.
fn fnv1a(seed: &str) -> u32 {
    let mut hash = 0x811c_9dc5_u32;
    for byte in seed.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// The result of starting one QR login.
pub(crate) struct StartedAuth {
    pub auth_id: Id,
    pub qrcode_content: String,
    pub expires_in_ms: i64,
}

/// The result of polling one QR login.
pub(crate) struct PolledAuth {
    pub status: &'static str,
    pub connection: Option<ChannelConnection>,
}

/// The Space's channel state.
pub struct Channels {
    store: Arc<Store>,
    secrets: Arc<Secrets>,
    http: Option<reqwest::Client>,
    enabled: bool,
    state: RwLock<ChannelState>,
    tags: std::sync::Mutex<TagState>,
}

impl Channels {
    /// Opens the channel state for one Space and loads its connections.
    ///
    /// A connection whose token cannot be opened stays pollable by the manager
    /// but cannot deliver from this process; the row keeps its generation so a
    /// re-scan repairs it.
    pub(crate) async fn open(store: Arc<Store>, secrets: Arc<Secrets>) -> Arc<Self> {
        let rows = match store.channel_connections().await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.connections_unreadable",
                    error_kind = "database",
                    "the channel connections could not be read; the channel is disabled for this start"
                );
                let _ = error;
                Vec::new()
            }
        };
        let mut connections = HashMap::with_capacity(rows.len());
        for row in rows {
            let connection = ChannelConnection::from_stored(row);
            connections.insert(connection.id, connection);
        }
        let mut state = ChannelState {
            connections,
            pending: HashMap::new(),
        };
        for connection in state.connections.values_mut() {
            match secrets.get_named_secret(&secret_name(connection.id)).await {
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
        Arc::new(Self {
            store,
            secrets,
            http: super::http::build_http_client().ok(),
            enabled: enabled_from_env(),
            state: RwLock::new(state),
            tags: std::sync::Mutex::new(TagState::default()),
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the connection of one User, when the Space holds one.
    pub fn connection_for(&self, user: Id) -> Option<ChannelConnection> {
        self.state
            .read()
            .ok()?
            .connections
            .values()
            .find(|connection| connection.user_id == user)
            .cloned()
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

    /// Returns the client for one connection, or an error when it has no token.
    pub fn client(&self, connection: &ChannelConnection) -> Result<WeixinClient, ChannelError> {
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

    fn auth_client(&self, api_base: &str) -> Result<WeixinClient, ChannelError> {
        self.client_with(WeixinConfig {
            api_base: Some(api_base.to_owned()),
            cdn_base: None,
            bot_token: None,
            channel_version: env!("CARGO_PKG_VERSION").to_owned(),
            bot_agent: "Neha".to_owned(),
        })
    }

    /// Builds the one HTTP client a channel request uses.
    ///
    /// A test build admits a loopback mock; the production path only admits a
    /// public HTTPS host, and both paths enforce the same URL policy.
    fn client_with(&self, config: WeixinConfig) -> Result<WeixinClient, ChannelError> {
        let http = self.http.clone().ok_or_else(|| {
            ChannelError::Config("the channel egress pool is unavailable".to_owned())
        })?;
        #[cfg(any(test, feature = "test-support"))]
        {
            WeixinClient::with_loopback(config, http)
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            WeixinClient::with_http(config, http)
        }
    }

    /// Starts one QR login for a User.
    pub(crate) async fn auth_start(
        &self,
        user: Id,
        target_bot: Option<Id>,
    ) -> Result<StartedAuth, ApiError> {
        self.require_enabled()?;
        let api_base = auth_api_base();
        let client = self.auth_client(&api_base).map_err(channel_error)?;
        let challenge = client.request_qr().await.map_err(channel_error)?;
        let auth_id = Id::new();
        let started_at = now_micros();
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| ApiError::internal("channel state lock"))?;
            state.pending.retain(|_, pending| {
                pending.user != user
                    || now_micros().saturating_sub(pending.started_at) < AUTH_TTL_US
            });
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
            expires_in_ms: AUTH_TTL_US,
        })
    }

    /// Polls one QR login. A confirmed login seals the token and stores the row.
    pub(crate) async fn auth_poll(
        &self,
        user: Id,
        auth_id: Id,
        default_bot: Option<Id>,
    ) -> Result<PolledAuth, ApiError> {
        self.require_enabled()?;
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
        let client = self.auth_client(&pending.api_base).map_err(channel_error)?;
        let status = client
            .poll_qr(&pending.qrcode)
            .await
            .map_err(channel_error)?;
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
                    .store_confirmed(user, pending.target_bot.or(default_bot), credentials)
                    .await?;
                self.forget_auth(auth_id);
                Ok(PolledAuth {
                    status: "confirmed",
                    connection: Some(connection),
                })
            }
        }
    }

    async fn store_confirmed(
        &self,
        user: Id,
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

        let existing = self.connection_for(user);
        let now = now_micros();
        let (id, created_at, sync_mode, target_bot, generation, poller_pod, lease) = match &existing
        {
            Some(existing) => (
                existing.id,
                existing.created_at,
                existing.sync_mode,
                target_bot.or(existing.target_bot_id),
                existing.token_generation.saturating_add(1),
                existing.poller_pod_id.clone(),
                existing.poller_lease_until,
            ),
            None => (Id::new(), now, SyncMode::Smart, target_bot, 1, None, None),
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
            poller_pod_id: poller_pod,
            poller_lease_until: lease,
            created_at,
            updated_at: now,
            token: Some(credentials.bot_token.clone()),
        };
        // One transaction replaces the sealed token and the connection row,
        // so a failure leaves either the old binding or the new one, never a
        // generation paired with the other token.
        let name = secret_name(id);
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
        Ok(connection)
    }

    /// Changes a connection's target Bot without touching poll state.
    pub(crate) async fn set_target(
        &self,
        user: Id,
        target: Option<Id>,
    ) -> Result<ChannelConnection, ApiError> {
        let mut connection = self
            .connection_for(user)
            .ok_or_else(|| ApiError::not_found("no WeChat connection"))?;
        self.store
            .update_channel_target(connection.id, target)
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be saved"))?;
        connection.target_bot_id = target;
        connection.updated_at = now_micros();
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(connection.id, connection.clone());
        }
        Ok(connection)
    }

    /// Changes how a connection delivers proactive work without touching its cursor.
    pub(crate) async fn set_sync_mode(
        &self,
        user: Id,
        mode: SyncMode,
    ) -> Result<ChannelConnection, ApiError> {
        let mut connection = self
            .connection_for(user)
            .ok_or_else(|| ApiError::not_found("no WeChat connection"))?;
        self.store
            .update_channel_sync_mode(connection.id, mode.as_str().to_owned())
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be saved"))?;
        connection.sync_mode = mode;
        connection.updated_at = now_micros();
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(connection.id, connection.clone());
        }
        Ok(connection)
    }

    /// Ends one User's connection and removes every credential it holds.
    pub(crate) async fn disconnect(&self, user: Id) -> Result<(), ApiError> {
        let Some(connection) = self.connection_for(user) else {
            return Ok(());
        };
        self.store
            .delete_channel_connection_with_secret(connection.id, secret_name(connection.id))
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be removed"))?;
        if let Ok(mut state) = self.state.write() {
            state.connections.remove(&connection.id);
        }
        Ok(())
    }

    /// Ends every connection of one Account after a freeze or departure.
    pub async fn disable_user(&self, user: Id) -> Result<Vec<Id>, ApiError> {
        let ids = self
            .connections()
            .into_iter()
            .filter(|connection| connection.user_id == user)
            .map(|connection| connection.id)
            .collect::<Vec<_>>();
        let mut disabled = Vec::new();
        for id in ids {
            let removed = self
                .store
                .disable_channel_connection_with_secret(id, secret_name(id))
                .await
                .map_err(|_| ApiError::internal("a channel connection could not be disabled"))?;
            if removed {
                disabled.push(id);
            }
        }
        if let Ok(mut state) = self.state.write() {
            for id in &disabled {
                state.connections.remove(id);
            }
        }
        Ok(disabled)
    }

    /// Records one inbound message's context and freshness.
    pub(crate) async fn record_inbound(
        &self,
        connection: Id,
        context_token: &str,
        at: i64,
    ) -> Result<(), ApiError> {
        let mut updated = self
            .connection(connection)
            .ok_or_else(|| ApiError::not_found("no such channel connection"))?;
        updated.last_context_token = context_token.to_owned();
        updated.last_inbound_at = Some(at);
        updated.updated_at = now_micros();
        self.store
            .record_channel_inbound(updated.id, context_token.to_owned(), at, updated.updated_at)
            .await
            .map_err(|_| ApiError::internal("the channel connection could not be saved"))?;
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(updated.id, updated);
        }
        Ok(())
    }

    /// Records a `-14` or HTTP 401 on the connection.
    pub async fn mark_reauthorization(&self, connection: Id, generation: i64, reason: &str) {
        let Some(mut updated) = self.connection(connection) else {
            return;
        };
        if updated.token_generation != generation {
            // A re-scan replaced the token; the stale client's failure says
            // nothing about the new login.
            return;
        }
        updated.status = ChannelStatus::ReauthRequired;
        updated.last_error = Some(reason.to_owned());
        updated.updated_at = now_micros();
        let written = self
            .store
            .update_channel_status(
                updated.id,
                updated.token_generation,
                updated.status.as_str().to_owned(),
                updated.last_error.clone(),
                updated.paused_until,
            )
            .await;
        if let Err(error) = written {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.status_write_failed",
                error = %error,
                error_kind = "database",
                "the channel status could not be saved"
            );
            return;
        }
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(updated.id, updated);
        }
    }

    /// Returns the short tag of one Approval in a Chat, assigning it on first use.
    pub fn tag_for_approval(&self, connection: Id, chat: Id, approval: Id) -> String {
        self.tags
            .lock()
            .map(|mut tags| tags.tag_for(connection, chat, approval))
            .unwrap_or_default()
    }

    /// Resolves a short tag to the exact Chat and Approval of one connection.
    pub fn approval_for_tag(&self, connection: Id, tag: &str) -> Option<(Id, Id)> {
        self.tags
            .lock()
            .ok()
            .and_then(|tags| tags.approval_for(connection, tag))
    }

    /// Drops one connection from the open Space after its row was revoked.
    pub fn forget_connection(&self, id: Id) {
        if let Ok(mut state) = self.state.write() {
            state.connections.remove(&id);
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
        if let Ok(mut state) = self.state.write()
            && let Some(updated) = state.connections.get_mut(&connection)
            && updated.token_generation == generation
        {
            updated.status = ChannelStatus::Active;
            updated.paused_until = None;
            updated.last_error = None;
            updated.updated_at = now_micros();
        }
        true
    }

    /// Records a temporary pause on one connection of the given generation.
    pub async fn mark_paused(
        &self,
        connection: Id,
        generation: i64,
        reason: &str,
        until: i64,
    ) -> bool {
        let Some(mut updated) = self.connection(connection) else {
            return false;
        };
        if updated.token_generation != generation {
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
        updated.status = ChannelStatus::Paused;
        updated.last_error = Some(reason.to_owned());
        updated.paused_until = Some(until);
        updated.updated_at = now_micros();
        if let Ok(mut state) = self.state.write() {
            state.connections.insert(updated.id, updated);
        }
        true
    }

    fn forget_auth(&self, auth_id: Id) {
        if let Ok(mut state) = self.state.write() {
            state.pending.remove(&auth_id);
        }
    }

    fn require_enabled(&self) -> Result<(), ApiError> {
        if self.enabled {
            Ok(())
        } else {
            Err(ApiError::unavailable(
                "this deployment disabled the WeChat channel",
            ))
        }
    }
}

/// Maps one protocol failure to the API's vocabulary without leaking a token.
pub(crate) fn channel_error(error: ChannelError) -> ApiError {
    match error {
        ChannelError::StaleToken => {
            ApiError::forbidden("the WeChat login expired; scan the QR code again")
        }
        ChannelError::RateLimited => {
            ApiError::unavailable("WeChat is rate limiting proactive messages")
        }
        ChannelError::Config(_) => {
            ApiError::unavailable("the WeChat channel configuration is not accepted")
        }
        ChannelError::Protocol(_) => {
            ApiError::unavailable("WeChat did not answer with a usable Api message")
        }
        ChannelError::Transport(_) | ChannelError::Timeout => {
            ApiError::unavailable("WeChat is unreachable")
        }
        ChannelError::Http(status) => ApiError::unavailable(match status {
            401 | 403 => "WeChat refused the channel credential",
            _ => "WeChat refused the request",
        }),
        ChannelError::TooLarge => {
            ApiError::invalid_argument("the file is larger than WeChat accepts")
        }
        ChannelError::MediaDecrypt => ApiError::invalid_argument("the file could not be decrypted"),
    }
}

pub fn secret_error_kind(error: &SecretsError) -> &'static str {
    match error {
        SecretsError::NotFound => "missing",
        SecretsError::Key
        | SecretsError::Encrypt
        | SecretsError::Corrupt
        | SecretsError::LegacyImportPending(_) => "unreadable",
        SecretsError::Io(_) => "io",
        _ => "store",
    }
}

/// The iLink entry point a QR login starts from.
///
/// Production always uses the fixed WeChat origin. A test build may point it at
/// a loopback mock, which the client's URL policy admits under `test-support`.
pub(crate) fn auth_api_base() -> String {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(value) = test_api_base() {
        return value;
    }
    neha_channel::weixin::DEFAULT_API_BASE.to_owned()
}

/// A test build's loopback iLink origin, set once by an integration fixture.
#[cfg(any(test, feature = "test-support"))]
static TEST_API_BASE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
fn test_api_base() -> Option<String> {
    TEST_API_BASE
        .lock()
        .ok()
        .and_then(|current| current.clone())
}

/// Points a test build's QR login at its mock iLink server.
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))]
pub fn set_test_api_base(base: Option<String>) {
    if let Ok(mut current) = TEST_API_BASE.lock() {
        *current = base;
    }
}

/// Returns the display name of a Bot, when it still exists.
pub(crate) fn bot_name(state: &crate::state::State, bot: Id) -> Option<String> {
    state.bots.get(&bot).map(|view| view.name.clone())
}

/// Returns whether a User may target a Bot with their channel.
pub(crate) fn bot_usable(state: &crate::state::State, user: Id, bot: Id) -> bool {
    state.can_use_bot(bot, user).is_some()
}
