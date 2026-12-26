//! The built-in Push Relay routes.
//!
//! The relay is a stateless, ciphertext-only mailbox. A Space registers one
//! Push Relay endpoint and the relay stores the RFC 8291 ciphertext
//! byte-for-byte until a phone streams or polls it and acknowledges delivery.
//! Credentials never travel in a URL query: the push endpoint names only the
//! public channel identifier, while stream, poll, delete, and ack carry the
//! stream token in the JSON body or `Authorization` header.
//!
//! Every route is gated by the deployment's Push Relay switch
//! (`NEHA_PUSH_RELAY_ENABLED`, default on). When the relay is off, its whole
//! prefix answers `404` so an Operator can roll it back at runtime.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_ENCODING, COOKIE};

/// The RFC 8030 TTL header.
const TTL: &str = "ttl";
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::StreamExt as _;
use neha::id::Id;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::error::HostApiError;
use super::{require_origin, store};
use crate::control_plane::push_relay::{
    ChannelCredential, parse_channel_credentials, push_url, relay_now,
};
use crate::store::push_relay::{
    MAX_ACK_IDS, MAX_CREDENTIAL_BODY_BYTES, MAX_MESSAGES_PER_CHANNEL, MAX_PUSH_BODY_BYTES,
    MAX_STREAM_CHANNELS, PushAccepted, PushRelayChannelStatus, PushRelayDelete, PushRelayMessage,
    valid_channel_id,
};

/// The Push Relay routes, merged into the Control Plane router.
pub fn router() -> axum::Router<Arc<crate::control_plane::ControlPlane>> {
    axum::Router::new()
        .route("/api/push-relay/channels", post(create_channel))
        .route(
            "/api/push-relay/channels/{channel_id}",
            axum::routing::delete(delete_channel),
        )
        .route("/api/push-relay/push/{channel_id}", post(accept_push))
        .route("/api/push-relay/stream", post(stream))
        .route("/api/push-relay/poll", post(poll))
        .route("/api/push-relay/ack", post(ack))
        .route("/api/push-relay", axum::routing::any(not_found))
        .route("/api/push-relay/{*rest}", axum::routing::any(not_found))
}

async fn not_found() -> HostApiError {
    HostApiError::not_found("no such endpoint")
}

/// Returns whether the relay is enabled, or the uniform refusal when it is off.
fn enabled(hosting: &crate::control_plane::ControlPlane) -> Result<(), HostApiError> {
    if hosting.push_relay.enabled() {
        Ok(())
    } else {
        Err(HostApiError::not_found("no such endpoint"))
    }
}

/// One authenticated caller of a channel-management route.
struct ChannelCaller {
    account_id: Id,
    host_session_id: Option<Id>,
    space_id: Option<Id>,
}

/// Authenticates a Host or Space Session for channel creation and deletion.
///
/// Native clients send one Host Session to both planes as a bearer token or
/// cookie. In SingleOrigin a browser on the default Space carries the Host
/// Session cookie; in Subdomain a Space Session cookie resolves through the
/// membership-joined `resolve_space_session_full` query and records its Space
/// for cascade deletion. The relay routes live on the Host plane, so a client
/// on a Space subdomain sends them to the root origin.
async fn authenticate_caller(
    hosting: &crate::control_plane::ControlPlane,
    headers: &HeaderMap,
) -> Result<ChannelCaller, HostApiError> {
    // An explicit Authorization header is authoritative: a malformed scheme
    // or an invalid token never falls back to a cookie.
    if headers.contains_key(AUTHORIZATION) {
        let token = match neha_net::credentials::request_credential(headers) {
            Ok(Some(token)) => token,
            Ok(None) => {
                return Err(HostApiError::unauthorized(
                    "sign in to the deployment first",
                ));
            }
            Err(_) => {
                return Err(HostApiError::unauthorized(
                    "the Authorization header is not valid",
                ));
            }
        };
        return authenticate_host_token(hosting, token)
            .await?
            .ok_or_else(|| HostApiError::unauthorized("sign in to the deployment first"));
    }
    // Prefer a Space credential when both cookies are present, so the channel
    // records its Space for member-removal cascade.
    if let Some(cookies) = headers.get(COOKIE).and_then(|value| value.to_str().ok()) {
        for cookie in cookies.split(';') {
            let Some((name, value)) = cookie.trim().split_once('=') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            let Some(space) = space_cookie_id(name) else {
                continue;
            };
            let hash = store::hash_token(value);
            if let Some(resolved) = hosting
                .store
                .resolve_space_session_full(space, &hash)
                .await
                .map_err(HostApiError::from)?
            {
                return Ok(ChannelCaller {
                    account_id: resolved.account.id,
                    host_session_id: Some(resolved.session.id),
                    space_id: Some(space),
                });
            }
        }
        for cookie in cookies.split(';') {
            let Some((name, value)) = cookie.trim().split_once('=') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() || (name != "neha_host" && name != "__Host-neha_host") {
                continue;
            }
            if let Some(caller) = authenticate_host_token(hosting, value).await? {
                return Ok(caller);
            }
        }
    }
    Err(HostApiError::unauthorized(
        "sign in to the deployment first",
    ))
}

/// Resolves one Host Session token into its channel owner.
async fn authenticate_host_token(
    hosting: &crate::control_plane::ControlPlane,
    token: &str,
) -> Result<Option<ChannelCaller>, HostApiError> {
    let hash = store::hash_token(token);
    Ok(hosting
        .store
        .authenticate(&hash)
        .await
        .map_err(HostApiError::from)?
        .map(|(account, session)| ChannelCaller {
            account_id: account.id,
            host_session_id: Some(session.id),
            space_id: None,
        }))
}

/// Returns the Space identifier embedded in a Space Session cookie name.
fn space_cookie_id(name: &str) -> Option<Id> {
    let suffix = name
        .strip_prefix("__Host-neha_space_")
        .or_else(|| name.strip_prefix("neha_space_"))?;
    suffix.parse().ok()
}

/// Reads a bounded request body, answering `413` when the bound is exceeded.
async fn bounded_body(
    body: Body,
    limit: usize,
    message: &'static str,
) -> Result<Vec<u8>, HostApiError> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|_| HostApiError::invalid("the request body could not be read"))?;
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(HostApiError::payload_too_large(message));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Serialize)]
struct CreatedChannel {
    channel_id: String,
    push_url: String,
    stream_token: String,
}

async fn create_channel(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    enabled(&hosting)?;
    require_origin(&headers, &hosting)?;
    let caller = authenticate_caller(&hosting, &headers).await?;
    let now = relay_now();
    // In SingleOrigin the Host Session names the deployment's one default
    // Space, so bind the channel to it and let member removal cascade.
    let space_id = match caller.space_id {
        Some(space) => Some(space),
        None if hosting.single_origin() => hosting
            .default_space_id()
            .await
            .map_err(HostApiError::from)?,
        None => None,
    };
    let Some((channel_id, stream_token)) = hosting
        .store
        .create_push_relay_channel(caller.account_id, caller.host_session_id, space_id, now)
        .await
        .map_err(HostApiError::from)?
    else {
        return Err(HostApiError::conflict(
            "this Account already has the maximum number of Push Relay channels",
        ));
    };
    let relay_url = hosting
        .push_relay
        .public_relay_url(&hosting)
        .unwrap_or_else(|| {
            format!(
                "{}{}",
                hosting.sharing_origin(),
                neha::routing::PUSH_RELAY_PATH
            )
        });
    let response = CreatedChannel {
        push_url: push_url(&relay_url, &channel_id),
        channel_id,
        stream_token,
    };
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

async fn delete_channel(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, HostApiError> {
    enabled(&hosting)?;
    require_origin(&headers, &hosting)?;
    if !valid_channel_id(&channel_id) {
        return Err(HostApiError::not_found("no such Push Relay channel"));
    }
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    // A capability token names the channel directly; a Host or Space Session
    // cookie deletes a channel its Account owns. An explicit Authorization
    // header is authoritative and never silently retried as a Session
    // credential.
    let mut token = if headers.contains_key(AUTHORIZATION) {
        match neha_net::credentials::request_credential(&headers) {
            Ok(Some(token)) => Some(token.to_owned()),
            Ok(None) => {
                return Err(HostApiError::unauthorized(
                    "sign in to the deployment first",
                ));
            }
            Err(_) => {
                return Err(HostApiError::unauthorized(
                    "the Authorization header is not valid",
                ));
            }
        }
    } else {
        None
    };
    if token.is_none() && !body.is_empty() {
        let json: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| HostApiError::invalid("the request JSON is invalid"))?;
        token = json
            .get("stream_token")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
    }
    if let Some(token) = token {
        let token = token
            .split_once(':')
            .filter(|(id, _)| *id == channel_id)
            .map_or(token.as_str(), |(_, secret)| secret);
        return match hosting
            .store
            .delete_push_relay_channel_for_token(&channel_id, token)
            .await
            .map_err(HostApiError::from)?
        {
            PushRelayDelete::Deleted => Ok(StatusCode::NO_CONTENT.into_response()),
            PushRelayDelete::NotFound => Err(HostApiError::not_found("no such Push Relay channel")),
        };
    }
    let caller = authenticate_caller(&hosting, &headers).await?;
    match hosting
        .store
        .delete_push_relay_channel_for_account(&channel_id, caller.account_id)
        .await
        .map_err(HostApiError::from)?
    {
        PushRelayDelete::Deleted => Ok(StatusCode::NO_CONTENT.into_response()),
        PushRelayDelete::NotFound => Err(HostApiError::not_found("no such Push Relay channel")),
    }
}

/// Validates one RFC 8030/8291 push and stores its ciphertext.
async fn accept_push(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, HostApiError> {
    enabled(&hosting)?;
    if !valid_channel_id(&channel_id) {
        return Err(HostApiError::not_found("no such Push Relay channel"));
    }
    let encoding = headers
        .get(CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(encoding) = encoding.filter(|value| value.eq_ignore_ascii_case("aes128gcm")) else {
        return Err(HostApiError::unsupported_media_type(
            "push deliveries must use Content-Encoding: aes128gcm",
        ));
    };
    let ttl = headers
        .get(TTL)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .ok_or_else(|| HostApiError::invalid("the TTL header is required"))?;
    let ttl = ttl
        .parse::<u64>()
        .ok()
        .filter(|ttl| *ttl <= crate::store::push_relay::MAX_PUSH_TTL_SECS)
        .ok_or_else(|| HostApiError::invalid("the TTL must be between 0 and 86400 seconds"))?;
    let payload = bounded_body(body, MAX_PUSH_BODY_BYTES, "the push body exceeds 16 KiB").await?;
    if payload.is_empty() {
        return Err(HostApiError::invalid("the push body is empty"));
    }
    let now = relay_now();
    match hosting
        .store
        .push_relay_channel_status(&channel_id, now)
        .await
        .map_err(HostApiError::from)?
    {
        PushRelayChannelStatus::Missing => {
            return Err(HostApiError::not_found("no such Push Relay channel"));
        }
        PushRelayChannelStatus::Inactive => {
            return Err(HostApiError::gone(
                "this Push Relay channel is no longer active",
            ));
        }
        PushRelayChannelStatus::Active(_) => {}
    }
    if !hosting.push_relay.allow_push(&channel_id) {
        return Err(HostApiError::rate_limited(
            "this Push Relay channel is receiving pushes too quickly",
        ));
    }
    match hosting
        .store
        .enqueue_push_relay_message(
            &channel_id,
            &payload,
            encoding,
            i64::try_from(ttl).unwrap_or(i64::MAX),
            now,
        )
        .await
        .map_err(HostApiError::from)?
    {
        PushAccepted::Stored { .. } => {
            hosting.push_relay.wake_all();
            if let Err(error) = hosting.store.notify_push_relay(&channel_id).await {
                tracing::warn!(
                    target: "neha::push_relay",
                    event = "push_relay.notify_failed",
                    error = %error,
                    "a Push Relay listener wake could not be published"
                );
            }
            Ok(StatusCode::CREATED.into_response())
        }
        PushAccepted::Gone => Err(HostApiError::gone(
            "this Push Relay channel is no longer active",
        )),
    }
}

#[derive(Serialize)]
struct MessageBody<'a> {
    id: &'a str,
    channel_id: &'a str,
    payload: String,
    encoding: &'a str,
    ttl: i64,
    created_at: i64,
    expires_at: i64,
}

impl<'a> From<&'a PushRelayMessage> for MessageBody<'a> {
    fn from(message: &'a PushRelayMessage) -> Self {
        Self {
            id: &message.id,
            channel_id: &message.channel_id,
            payload: BASE64_STANDARD.encode(&message.payload),
            encoding: &message.encoding,
            ttl: message.ttl,
            created_at: message.created_at,
            expires_at: message.expires_at,
        }
    }
}

/// Resolves and authenticates every credential in a stream or poll request,
/// preserving the caller's order and refusing duplicates.
async fn authenticate_channels(
    hosting: &crate::control_plane::ControlPlane,
    body: &[u8],
    headers: &HeaderMap,
) -> Result<Vec<ChannelCredential>, HostApiError> {
    let authorization = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let credentials = parse_channel_credentials((!body.is_empty()).then_some(body), authorization)
        .map_err(HostApiError::invalid)?;
    if credentials.is_empty() || credentials.len() > MAX_STREAM_CHANNELS {
        return Err(HostApiError::invalid(
            "provide between one and sixteen channels",
        ));
    }
    let now = relay_now();
    let mut seen = HashSet::new();
    let mut accepted = Vec::with_capacity(credentials.len());
    for credential in credentials {
        if !seen.insert(credential.channel_id.clone()) {
            return Err(HostApiError::invalid("duplicate channel credentials"));
        }
        let auth = hosting
            .store
            .authenticate_push_relay_channel(&credential.channel_id, &credential.stream_token, now)
            .await
            .map_err(HostApiError::from)?;
        if auth.is_none() {
            return Err(HostApiError::unauthorized(
                "the Push Relay channel credentials are not valid",
            ));
        }
        accepted.push(credential);
    }
    Ok(accepted)
}

async fn poll(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<serde_json::Value>, HostApiError> {
    enabled(&hosting)?;
    require_origin(&headers, &hosting)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let credentials = authenticate_channels(&hosting, &body, &headers).await?;
    let now = relay_now();
    let channel_ids: Vec<String> = credentials
        .iter()
        .map(|credential| credential.channel_id.clone())
        .collect();
    hosting
        .store
        .touch_push_relay_channels(&channel_ids, now)
        .await
        .map_err(HostApiError::from)?;
    let messages = hosting
        .store
        .push_relay_messages_for_channels(&channel_ids, now, MAX_MESSAGES_PER_CHANNEL)
        .await
        .map_err(HostApiError::from)?;
    let messages: Vec<MessageBody<'_>> = messages.iter().map(MessageBody::from).collect();
    Ok(Json(serde_json::json!({ "messages": messages })))
}

#[derive(Deserialize)]
struct AckItem {
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    stream_token: Option<String>,
    #[serde(default)]
    message_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AckPayload {
    List(Vec<AckItem>),
    Object {
        #[serde(default)]
        channel_id: Option<String>,
        #[serde(default)]
        stream_token: Option<String>,
        #[serde(default)]
        message_ids: Vec<String>,
        #[serde(default)]
        channels: Option<Vec<AckItem>>,
    },
}

async fn ack(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<serde_json::Value>, HostApiError> {
    enabled(&hosting)?;
    require_origin(&headers, &hosting)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let payload: AckPayload = serde_json::from_slice(&body)
        .map_err(|_| HostApiError::invalid("the ack JSON is invalid"))?;
    let items: Vec<AckItem> = match payload {
        AckPayload::List(items) => items,
        AckPayload::Object {
            channel_id,
            stream_token,
            message_ids,
            channels,
        } => {
            if let Some(channels) = channels {
                if channel_id.is_some() || stream_token.is_some() || !message_ids.is_empty() {
                    return Err(HostApiError::invalid(
                        "name either channels or a single channel",
                    ));
                }
                channels
            } else {
                vec![AckItem {
                    channel_id,
                    stream_token,
                    message_ids,
                }]
            }
        }
    };
    if items.is_empty() || items.len() > MAX_STREAM_CHANNELS {
        return Err(HostApiError::invalid(
            "provide between one and sixteen channels",
        ));
    }
    let header_credentials = match headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        Some(header) => {
            Some(parse_channel_credentials(None, Some(header)).map_err(HostApiError::invalid)?)
        }
        None => None,
    };
    let mut header_map: HashMap<String, String> = HashMap::new();
    if let Some(credentials) = &header_credentials {
        for credential in credentials {
            header_map.insert(
                credential.channel_id.clone(),
                credential.stream_token.clone(),
            );
        }
    }
    let now = relay_now();
    let mut removed = 0_usize;
    let mut seen = HashSet::new();
    for item in items {
        let channel_id = item
            .channel_id
            .or_else(|| {
                (header_map.len() == 1)
                    .then(|| header_map.keys().next().cloned())
                    .flatten()
            })
            .ok_or_else(|| HostApiError::invalid("channel_id is required"))?;
        if !valid_channel_id(&channel_id) {
            return Err(HostApiError::invalid("the channel_id is malformed"));
        }
        if !seen.insert(channel_id.clone()) {
            return Err(HostApiError::invalid("duplicate channel credentials"));
        }
        let stream_token = item
            .stream_token
            .or_else(|| header_map.get(&channel_id).cloned())
            .ok_or_else(|| HostApiError::invalid("stream_token is required"))?;
        if stream_token.is_empty() {
            return Err(HostApiError::invalid("stream_token is required"));
        }
        if item.message_ids.len() > MAX_ACK_IDS {
            return Err(HostApiError::invalid("too many acknowledged messages"));
        }
        let auth = hosting
            .store
            .authenticate_push_relay_channel(&channel_id, &stream_token, now)
            .await
            .map_err(HostApiError::from)?;
        if auth.is_none() {
            return Err(HostApiError::unauthorized(
                "the Push Relay channel credentials are not valid",
            ));
        }
        if item.message_ids.is_empty() {
            continue;
        }
        removed += hosting
            .store
            .ack_push_relay_messages(&channel_id, &item.message_ids)
            .await
            .map_err(HostApiError::from)?;
    }
    Ok(Json(serde_json::json!({ "acknowledged": removed })))
}

async fn stream(
    State(hosting): State<Arc<crate::control_plane::ControlPlane>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, HostApiError> {
    enabled(&hosting)?;
    require_origin(&headers, &hosting)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let credentials = authenticate_channels(&hosting, &body, &headers).await?;
    let channel_ids: Vec<String> = credentials
        .iter()
        .map(|credential| credential.channel_id.clone())
        .collect();
    let now = relay_now();
    hosting
        .store
        .touch_push_relay_channels(&channel_ids, now)
        .await
        .map_err(HostApiError::from)?;
    hosting.push_relay.stream_started();
    let keepalive = hosting.push_relay.keepalive_interval();
    let poll_interval = hosting.push_relay.poll_interval();
    let (sender, receiver) = mpsc::channel::<Result<Event, Infallible>>(64);
    let control_plane = Arc::clone(&hosting);
    tokio::spawn(async move {
        let mut wake = control_plane.push_relay.subscribe_wake();
        let mut delivered: HashSet<String> = HashSet::new();
        let mut last_touch = Instant::now();
        loop {
            if control_plane.is_shutting_down() {
                break;
            }
            let now = relay_now();
            let messages = match control_plane
                .store
                .push_relay_messages_for_channels(&channel_ids, now, MAX_MESSAGES_PER_CHANNEL)
                .await
            {
                Ok(messages) => messages,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::push_relay",
                        event = "push_relay.stream_poll_failed",
                        error = %error,
                        "a Push Relay stream could not read its backlog"
                    );
                    Vec::new()
                }
            };
            if last_touch.elapsed() >= std::time::Duration::from_secs(30) {
                let _ = control_plane
                    .store
                    .touch_push_relay_channels(&channel_ids, now)
                    .await;
                last_touch = Instant::now();
            }
            let fetched: HashSet<&str> =
                messages.iter().map(|message| message.id.as_str()).collect();
            for message in &messages {
                if !delivered.insert(message.id.clone()) {
                    continue;
                }
                let data = match serde_json::to_string(&MessageBody::from(message)) {
                    Ok(data) => data,
                    Err(_) => continue,
                };
                let event = Event::default()
                    .id(message.id.clone())
                    .event("message")
                    .data(data);
                if sender.send(Ok(event)).await.is_err() {
                    drop(sender);
                    control_plane.push_relay.stream_finished();
                    return;
                }
            }
            // Only a message still in the backlog can be re-fetched, so drop
            // every remembered id that has since been acked or expired.
            delivered.retain(|id| fetched.contains(id.as_str()));
            tokio::select! {
                biased;
                _ = sender.closed() => break,
                _ = wake.recv() => {}
                _ = tokio::time::sleep(poll_interval) => {}
            }
        }
        let _ = sender.send(Ok(Event::default().comment("shutdown"))).await;
        drop(sender);
        control_plane.push_relay.stream_finished();
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    });
    let sse = Sse::new(stream).keep_alive(KeepAlive::new().interval(keepalive).text("keepalive"));
    let mut response = sse.into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}
