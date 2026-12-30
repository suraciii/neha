//! Host-side wrapper around the shared Push Relay runtime.
//!
//! The runtime state, limits, wake fanout, and protocol models live in
//! `neha-push-relay`. This module owns the Host backend those handlers call:
//! it authenticates Host/Space Sessions through the Control Plane's session
//! authority, checks deployment origins, and writes through the Host store
//! this layer owns.

pub use neha_push_relay::*;

use std::sync::Arc;

use axum::http::HeaderMap;

use super::routes::{HostApiError, require_origin};
use super::{ControlPlane, HostingError};

/// Returns the public Push Relay base URL this Host advertises to Spaces.
#[must_use]
pub fn public_relay_url(control_plane: &ControlPlane) -> Option<String> {
    control_plane
        .push_relay
        .public_relay_url_for(&control_plane.sharing_origin())
}

/// The Push Relay routes, merged into the Control Plane router.
pub fn router(hosting: Arc<ControlPlane>) -> axum::Router<Arc<ControlPlane>> {
    neha_push_relay::router(
        Arc::clone(&hosting.push_relay),
        ControlPlanePushRelayBackend { hosting },
    )
}

/// One authenticated caller of a channel-management route.
#[derive(Clone)]
struct HostCaller {
    account_id: neha::id::Id,
    host_session_id: Option<neha::id::Id>,
    space_id: Option<neha::id::Id>,
}

#[derive(Clone)]
struct ControlPlanePushRelayBackend {
    hosting: Arc<ControlPlane>,
}

/// Authenticates a Host or Space Session for channel creation and deletion.
///
/// Native clients send one Host Session to both planes as a bearer token or
/// cookie. In SingleOrigin a browser on the default Space carries the Host
/// Session cookie; in Subdomain a Space Session cookie resolves through the
/// membership-joined `HostSessions::resolve_space_session` query and records
/// its Space for cascade deletion. The relay routes live on the Host plane, so a client
/// on a Space subdomain sends them to the root origin.
async fn authenticate_caller(
    hosting: &ControlPlane,
    headers: &HeaderMap,
) -> Result<HostCaller, PushRelayError> {
    // An explicit Authorization header is authoritative: a malformed scheme,
    // duplicate header, or invalid token never falls back to a cookie.
    if let Some(header) = single_authorization(headers)? {
        let token = bearer_credential(header)?;
        return authenticate_host_token(hosting, token)
            .await?
            .ok_or_else(|| PushRelayError::unauthorized("sign in to the deployment first"));
    }
    let Some(origin) = hosting.request_origin(headers) else {
        return Err(PushRelayError::unauthorized(
            "sign in to the deployment first",
        ));
    };
    let host_cookie_name = origin.cookie_name.as_str();
    let space_prefix = if origin.secure {
        "__Host-neha_space_"
    } else {
        "neha_space_"
    };
    // Scan all Cookie headers once in memory with zero DB queries in the loop,
    // capturing at most one Host cookie and one Space cookie for this origin's
    // exact security prefix (`__Host-` on HTTPS).
    let mut host_cookie: Option<&str> = None;
    let mut space_cookie: Option<(neha::id::Id, &str)> = None;
    for header in headers.get_all(axum::http::header::COOKIE) {
        let Ok(cookies) = header.to_str() else {
            continue;
        };
        for cookie in cookies.split(';') {
            let Some((name, value)) = cookie.trim().split_once('=') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if host_cookie.is_none() && name == host_cookie_name {
                host_cookie = Some(value);
            } else if space_cookie.is_none()
                && let Some(space) = name
                    .strip_prefix(space_prefix)
                    .and_then(|suffix| suffix.parse().ok())
            {
                space_cookie = Some((space, value));
            }
            if host_cookie.is_some() && space_cookie.is_some() {
                break;
            }
        }
        if host_cookie.is_some() && space_cookie.is_some() {
            break;
        }
    }
    // Authenticate the Host cookie first so a tossed Space cookie cannot
    // override or shadow a valid Host Session, and cap lookups to at most 2.
    if let Some(value) = host_cookie
        && let Some(caller) = authenticate_host_token(hosting, value).await?
    {
        return Ok(caller);
    }
    if let Some((space, value)) = space_cookie {
        let hash = super::store::hash_token(value);
        if let Some(resolved) = hosting
            .sessions()
            .resolve_space_session(space, &hash)
            .await
            .map_err(|error| PushRelayError::from(HostApiError::from(error)))?
        {
            return Ok(HostCaller {
                account_id: resolved.account.id,
                host_session_id: Some(resolved.session.id),
                space_id: Some(space),
            });
        }
    }
    Err(PushRelayError::unauthorized(
        "sign in to the deployment first",
    ))
}

/// Resolves one Host Session token into its channel owner.
async fn authenticate_host_token(
    hosting: &ControlPlane,
    token: &str,
) -> Result<Option<HostCaller>, PushRelayError> {
    let hash = super::store::hash_token(token);
    Ok(hosting
        .sessions()
        .authenticate(&hash)
        .await
        .map_err(|error| PushRelayError::from(HostApiError::from(error)))?
        .map(|(account, session)| HostCaller {
            account_id: account.id,
            host_session_id: Some(session.id),
            space_id: None,
        }))
}

impl PushRelayBackend for ControlPlanePushRelayBackend {
    type Caller = HostCaller;

    fn check_origin(&self, headers: &HeaderMap) -> Result<(), PushRelayError> {
        require_origin(headers, &self.hosting).map_err(PushRelayError::from)
    }

    fn relay_url(&self) -> String {
        let origin = self.hosting.sharing_origin();
        self.hosting
            .push_relay
            .public_relay_url_for(&origin)
            .unwrap_or_else(|| format!("{origin}{}", neha::routing::PUSH_RELAY_PATH))
    }

    fn authenticate_management<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> BackendFuture<'a, Result<HostCaller, PushRelayError>> {
        Box::pin(async move { authenticate_caller(&self.hosting, headers).await })
    }

    fn create_channel<'a>(
        &'a self,
        caller: HostCaller,
        now: i64,
    ) -> BackendFuture<'a, Result<CreatePushRelayChannel, PushRelayError>> {
        Box::pin(async move {
            // In SingleOrigin the Host Session names the deployment's one default
            // Space, so bind the channel to it and let member removal cascade.
            let space_id = match caller.space_id {
                Some(space) => Some(space),
                None if self.hosting.single_origin() => self
                    .hosting
                    .default_space_id()
                    .await
                    .map_err(|error| PushRelayError::from(HostApiError::from(error)))?,
                None => None,
            };
            self.hosting
                .store
                .create_push_relay_channel(caller.account_id, caller.host_session_id, space_id, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn delete_channel_for_token<'a>(
        &'a self,
        channel_id: &'a str,
        token: &'a str,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .delete_push_relay_channel_for_token(channel_id, token)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn delete_channel_for_caller<'a>(
        &'a self,
        channel_id: &'a str,
        caller: HostCaller,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .delete_push_relay_channel_for_account(channel_id, caller.account_id)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn authenticate_channel<'a>(
        &'a self,
        channel_id: &'a str,
        stream_token: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<Option<PushRelayAuth>, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .authenticate_push_relay_channel(channel_id, stream_token, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn authenticate_channels<'a>(
        &'a self,
        credentials: &'a [(String, String)],
        now: i64,
    ) -> BackendFuture<'a, Result<Vec<Option<PushRelayAuth>>, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .authenticate_push_relay_channels(credentials, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn channel_status<'a>(
        &'a self,
        channel_id: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<PushRelayChannelStatus, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .push_relay_channel_status(channel_id, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn enqueue_message<'a>(
        &'a self,
        channel_id: &'a str,
        payload: &'a [u8],
        encoding: &'a str,
        ttl: i64,
        now: i64,
    ) -> BackendFuture<'a, Result<PushAccepted, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .enqueue_push_relay_message(channel_id, payload, encoding, ttl, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn touch_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
    ) -> BackendFuture<'a, Result<usize, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .touch_push_relay_channels(channel_ids, now)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn messages_for_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
        limit_per_channel: usize,
    ) -> BackendFuture<'a, Result<Vec<PushRelayMessage>, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .push_relay_messages_for_channels(channel_ids, now, limit_per_channel)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn ack_batch<'a>(
        &'a self,
        batch: &'a [(String, Vec<String>)],
    ) -> BackendFuture<'a, Result<usize, PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .ack_push_relay_batch(batch)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }

    fn after_push<'a>(
        &'a self,
        channel_id: &'a str,
    ) -> BackendFuture<'a, Result<(), PushRelayError>> {
        Box::pin(async move {
            self.hosting
                .store
                .notify_push_relay(channel_id)
                .await
                .map_err(|error| PushRelayError::from(HostApiError::from(error)))
        })
    }
}

impl From<HostApiError> for PushRelayError {
    fn from(error: HostApiError) -> Self {
        let (status, code, message) = error.into_parts();
        Self::from_parts(status, code, message)
    }
}

impl From<HostingError> for PushRelayError {
    fn from(error: HostingError) -> Self {
        PushRelayError::from(HostApiError::from(error))
    }
}
