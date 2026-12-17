//! The HTTP surface a browser or the CLI uses to manage its channel.
//!
//! Every route is scoped to the signed-in User: a Space Member reads and
//! changes only their own connection. The bot token never crosses this
//! boundary.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use neha::id::Id;
use neha_space_api::channel::{
    ChannelAuthPoll, ChannelAuthStarted, ChannelSummary, ChannelsResponse,
};
use serde::Deserialize;

use crate::channel::service::{ChannelConnection, SyncMode, bot_name, bot_usable};
use crate::channel::{WEIXIN, now_micros};
use crate::error::ApiError;
use crate::server::{Authed, SpaceServer};

#[derive(Deserialize)]
pub(crate) struct ChannelAuthStartBody {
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

/// Lists the signed-in User's channel connections.
pub(crate) async fn list(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<ChannelsResponse>, ApiError> {
    server.channels.ensure_loaded().await?;
    // A poller on another Pod may have written a new status. Refresh the one
    // cached row before answering so a revoked token is never reported active.
    if let Some(connection) = server.channels.connection_for(account.id)
        && server
            .channels
            .refresh_connection(connection.id)
            .await
            .is_err()
    {
        return Err(ApiError::internal(
            "the channel connection could not be read",
        ));
    }
    let registered = server.channels.connection_for(account.id);
    Ok(Json(ChannelsResponse {
        enabled: server.channels.enabled(),
        channels: registered
            .iter()
            .map(|connection| summary(&server, connection))
            .collect(),
    }))
}

/// Starts one QR login.
pub(crate) async fn auth_start(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<ChannelAuthStartBody>,
) -> Result<Json<ChannelAuthStarted>, ApiError> {
    server.channels.ensure_loaded().await?;
    let existing = server.channels.connection_for(account.id).is_some();
    let mut target = body.target_bot_id;
    if let Some(bot) = target {
        ensure_target(&server, account.id, bot)?;
        // On a first connection a target that is the Primary Bot is the
        // following state, not an override. A re-scan keeps its replace
        // semantics and is normalized when it confirms.
        if !existing && primary_bot(&server, account.id) == Some(bot) {
            target = None;
        }
    }
    // Only an explicit target from this request is stored: a re-scan that
    // names none keeps the connection's chosen target, or keeps following.
    let started = server.channels.auth_start(account.id, target).await?;
    Ok(Json(ChannelAuthStarted {
        auth_id: started.auth_id,
        qrcode_content: started.qrcode_content,
        expires_in: started.expires_in_seconds,
    }))
}

/// Polls one QR login.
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
            .apply_settings(account.id, Some(None), None)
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
    ensure_kind(&kind)?;
    server.channels.require_enabled()?;
    let follow_primary = body.follow_primary == Some(true);
    if body.target_bot_id.is_none() && body.sync_mode.is_none() && !follow_primary {
        return Err(ApiError::invalid_argument("no channel setting named"));
    }
    if follow_primary && body.target_bot_id.is_some() {
        return Err(ApiError::invalid_argument(
            "follow_primary and target_bot_id cannot be combined",
        ));
    }
    // Validate the whole request before the first write, so an invalid mode
    // cannot leave a half-applied patch.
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
    // One update carries both fields, so an invalid mode or a failed second
    // write cannot leave a half-applied patch.
    let target = if follow_primary {
        Some(None)
    } else {
        body.target_bot_id.map(|bot| {
            // Naming the current Primary Bot is the following state, not an
            // override; store it as None so a later Primary Bot change moves
            // the connection and a restart never clears a real override.
            if primary_bot(&server, account.id) == Some(bot) {
                None
            } else {
                Some(bot)
            }
        })
    };
    let connection = server
        .channels
        .apply_settings(account.id, target, mode)
        .await?;
    Ok(Json(summary(&server, &connection)))
}

/// Disconnects the signed-in User's channel.
pub(crate) async fn disconnect(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Path(kind): Path<String>,
) -> Result<StatusCode, ApiError> {
    ensure_kind(&kind)?;
    server.channels.require_enabled()?;
    server.channels.ensure_loaded().await?;
    server.channels.disconnect(account.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn ensure_kind(kind: &str) -> Result<(), ApiError> {
    if kind == WEIXIN {
        Ok(())
    } else {
        Err(ApiError::not_found("no such channel kind"))
    }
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
            // Report the effective target: the explicit override while usable,
            // otherwise the User's Primary Bot. A connection with no usable
            // target reports none, so the client offers the chooser again.
            let target = connection.target_bot(&state);
            (
                target,
                target.and_then(|bot| bot_name(&state, bot)),
                now_micros(),
            )
        }
        Err(_) => (None, None, now_micros()),
    };
    ChannelSummary {
        kind: connection.kind.as_str().to_owned(),
        connected: true,
        status: connection.status.as_str().to_owned(),
        sync_mode: connection.sync_mode.as_str().to_owned(),
        target_bot_id: target,
        target_bot_name,
        target_follows_primary: connection.follows_primary(),
        proactive_window_active: connection.proactive_window_open(now),
        last_inbound_at: connection.last_inbound_at,
        last_error: connection.last_error.clone(),
    }
}
