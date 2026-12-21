//! The HTTP surface a browser or the CLI uses to manage its channels.
//!
//! Every route is scoped to the signed-in User: a Space Member reads and
//! changes only their own connections. The bot token never crosses this
//! boundary.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use neha::id::Id;
use neha_channel::ChannelKind;
use neha_space_api::channel::{
    ChannelAuthPoll, ChannelAuthStarted, ChannelSummary, ChannelsResponse, TelegramAuthStarted,
};
use serde::Deserialize;

use crate::channel::now_micros;
use crate::channel::service::{ChannelConnection, SyncMode, bot_name, bot_usable};
use crate::error::ApiError;
use crate::server::{Authed, SpaceServer};

#[derive(Deserialize)]
pub(crate) struct ChannelAuthStartBody {
    #[serde(default)]
    pub target_bot_id: Option<Id>,
}

#[derive(Deserialize)]
pub(crate) struct TelegramAuthStartBody {
    pub bot_token: String,
    #[serde(default)]
    pub target_bot_id: Option<Id>,
}

#[derive(Deserialize)]
pub(crate) struct ChannelPatchBody {
    #[serde(default)]
    pub target_bot_id: Option<Id>,
    #[serde(default)]
    pub sync_mode: Option<String>,
    #[serde(default)]
    pub follow_primary: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct LocalePutBody {
    pub locale: String,
}

#[derive(serde::Serialize)]
pub(crate) struct LocalePutResponse {
    pub locale: &'static str,
}

/// Persists the signed-in User's UI locale (`en-US` / `zh-CN`) for external
/// chat channels.
pub(crate) async fn set_my_locale(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<LocalePutBody>,
) -> Result<Json<LocalePutResponse>, ApiError> {
    let Some(canonical) = crate::channel::copy::ChannelLocale::parse_strict(&body.locale) else {
        return Err(ApiError::invalid_argument(
            "locale must be one of: en-US, zh-CN",
        ));
    };
    server
        .channels
        .set_user_locale(account.id, canonical)
        .await?;
    Ok(Json(LocalePutResponse { locale: canonical }))
}

/// Lists the signed-in User's channel connections.
pub(crate) async fn list(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<ChannelsResponse>, ApiError> {
    server.channels.ensure_loaded().await?;
    // A poller on another Pod may have written a new status. Refresh every
    // cached row for this User before answering so a revoked token is never
    // reported active.
    for connection in server.channels.connections_for(account.id) {
        if server
            .channels
            .refresh_connection(connection.id)
            .await
            .is_err()
        {
            return Err(ApiError::internal(
                "the channel connection could not be read",
            ));
        }
    }
    let registered = server.channels.connections_for(account.id);
    Ok(Json(ChannelsResponse {
        enabled: server.channels.enabled(),
        enabled_kinds: Some(server.channels.enabled_kinds()),
        channels: registered
            .iter()
            .map(|connection| summary(&server, connection))
            .collect(),
    }))
}

/// Starts one WeChat QR login.
pub(crate) async fn auth_start(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<ChannelAuthStartBody>,
) -> Result<Json<ChannelAuthStarted>, ApiError> {
    server.channels.ensure_loaded().await?;
    let existing = server
        .channels
        .connection_for_kind(account.id, ChannelKind::Weixin)
        .is_some();
    let mut target = body.target_bot_id;
    if let Some(bot) = target {
        ensure_target(&server, account.id, bot)?;
        if !existing && primary_bot(&server, account.id) == Some(bot) {
            target = None;
        }
    }
    let started = server.channels.auth_start(account.id, target).await?;
    Ok(Json(ChannelAuthStarted {
        auth_id: started.auth_id,
        qrcode_content: started.qrcode_content,
        expires_in: started.expires_in_seconds,
    }))
}

/// Polls one WeChat QR login.
pub(crate) async fn auth_poll(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Path(auth): Path<Id>,
) -> Result<Json<ChannelAuthPoll>, ApiError> {
    server.channels.ensure_loaded().await?;
    let polled = server.channels.auth_poll(account.id, auth).await?;
    let status = polled.status;
    let mut connection = polled.connection;
    if let Some(current) = &connection
        && current
            .target_bot_id
            .is_some_and(|bot| primary_bot(&server, account.id) == Some(bot))
        && let Ok(cleared) = server
            .channels
            .apply_settings(account.id, ChannelKind::Weixin, Some(None), None)
            .await
    {
        connection = Some(cleared);
    }
    Ok(Json(ChannelAuthPoll {
        status: status.to_owned(),
        connection: connection
            .as_ref()
            .map(|connection| summary(&server, connection)),
    }))
}

/// Starts one Telegram Bot Token + `/start <code>` pairing session.
pub(crate) async fn telegram_auth_start(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<TelegramAuthStartBody>,
) -> Result<Json<TelegramAuthStarted>, ApiError> {
    server.channels.ensure_loaded().await?;
    let existing = server
        .channels
        .connection_for_kind(account.id, ChannelKind::Telegram)
        .is_some();
    let mut target = body.target_bot_id;
    if let Some(bot) = target {
        ensure_target(&server, account.id, bot)?;
        if !existing && primary_bot(&server, account.id) == Some(bot) {
            target = None;
        }
    }
    let started = server
        .channels
        .telegram_auth_start(account.id, body.bot_token, target)
        .await?;
    Ok(Json(TelegramAuthStarted {
        auth_id: started.auth_id,
        bot_username: started.bot_username,
        deep_link: started.deep_link,
        pairing_code: started.pairing_code,
        expires_in: started.expires_in_seconds,
    }))
}

/// Polls one Telegram pairing session until the User opens the one-time
/// `t.me` link in a private 1:1 chat.
pub(crate) async fn telegram_auth_poll(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Path(auth): Path<Id>,
) -> Result<Json<ChannelAuthPoll>, ApiError> {
    server.channels.ensure_loaded().await?;
    let explicit_target = server.channels.pending_telegram_target(account.id, auth);
    let target_name = server.state.read().ok().and_then(|state| {
        explicit_target
            .or_else(|| state.primary_bot(account.id))
            .and_then(|bot| bot_name(&state, bot))
    });
    let polled = server
        .channels
        .telegram_auth_poll(account.id, auth, target_name)
        .await?;
    let status = polled.status;
    let mut connection = polled.connection;
    if let Some(current) = &connection
        && current
            .target_bot_id
            .is_some_and(|bot| primary_bot(&server, account.id) == Some(bot))
        && let Ok(cleared) = server
            .channels
            .apply_settings(account.id, ChannelKind::Telegram, Some(None), None)
            .await
    {
        connection = Some(cleared);
    }
    Ok(Json(ChannelAuthPoll {
        status: status.to_owned(),
        connection: connection
            .as_ref()
            .map(|connection| summary(&server, connection)),
    }))
}

/// Changes the target Bot or the sync mode of one connection.
pub(crate) async fn patch(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Path(kind): Path<String>,
    Json(body): Json<ChannelPatchBody>,
) -> Result<Json<ChannelSummary>, ApiError> {
    let kind = ensure_kind(&kind)?;
    server.channels.require_kind_enabled(kind)?;
    let follow_primary = body.follow_primary == Some(true);
    if body.target_bot_id.is_none() && body.sync_mode.is_none() && !follow_primary {
        return Err(ApiError::invalid_argument("no channel setting named"));
    }
    if follow_primary && body.target_bot_id.is_some() {
        return Err(ApiError::invalid_argument(
            "follow_primary and target_bot_id cannot be combined",
        ));
    }
    let mode = match body.sync_mode.as_deref() {
        Some(mode) => Some(
            SyncMode::parse(mode).ok_or_else(|| ApiError::invalid_argument("no such sync mode"))?,
        ),
        None => None,
    };
    if let Some(bot) = body.target_bot_id {
        ensure_target(&server, account.id, bot)?;
    }
    server.channels.ensure_loaded().await?;
    let target = if follow_primary {
        Some(None)
    } else {
        body.target_bot_id.map(|bot| {
            if primary_bot(&server, account.id) == Some(bot) {
                None
            } else {
                Some(bot)
            }
        })
    };
    let connection = server
        .channels
        .apply_settings(account.id, kind, target, mode)
        .await?;
    Ok(Json(summary(&server, &connection)))
}

/// Disconnects one of the signed-in User's channels.
pub(crate) async fn disconnect(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Path(kind): Path<String>,
) -> Result<StatusCode, ApiError> {
    let kind = ensure_kind(&kind)?;
    server.channels.require_kind_enabled(kind)?;
    server.channels.ensure_loaded().await?;
    server.channels.disconnect(account.id, kind).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn ensure_kind(kind: &str) -> Result<ChannelKind, ApiError> {
    ChannelKind::parse(kind).ok_or_else(|| ApiError::not_found("no such channel kind"))
}

fn ensure_target(server: &Arc<SpaceServer>, user: Id, bot: Id) -> Result<(), ApiError> {
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if bot_usable(&state, user, bot) {
        Ok(())
    } else {
        Err(ApiError::not_found("no such Bot"))
    }
}

/// The User's current Primary Bot, when the state still names one.
fn primary_bot(server: &Arc<SpaceServer>, user: Id) -> Option<Id> {
    let state = server.state.read().ok()?;
    state.primary_bot(user)
}

fn summary(server: &Arc<SpaceServer>, connection: &ChannelConnection) -> ChannelSummary {
    let (target, target_bot_name, now) = match server.state.read() {
        Ok(state) => {
            let target = connection.target_bot(&state);
            (
                target,
                target.and_then(|bot| bot_name(&state, bot)),
                now_micros(),
            )
        }
        Err(_) => (None, None, now_micros()),
    };
    let external_bot_username = (connection.kind == ChannelKind::Telegram
        && !connection.external_bot_id.trim().is_empty())
    .then(|| connection.external_bot_id.clone());
    ChannelSummary {
        kind: connection.kind.as_str().to_owned(),
        connected: true,
        status: connection.status.as_str().to_owned(),
        sync_mode: connection.sync_mode.as_str_for(connection.kind).to_owned(),
        target_bot_id: target,
        target_bot_name,
        target_follows_primary: connection.follows_primary(),
        proactive_window_active: connection.proactive_window_open(now),
        last_inbound_at: connection.last_inbound_at,
        last_error: connection.last_error.clone(),
        external_bot_username,
    }
}
