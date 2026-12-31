//! Shared Push Relay HTTP and SSE handlers.
//!
//! Both the Host plane (`neha-host`) and the standalone `neha-relay` server
//! mount the same routes and share all request validation, SSE streaming,
//! polling, acknowledgement, and response shapes. Authentication, origin
//! policy, and storage are injected through [`PushRelayBackend`].

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Extension, Path};
use axum::http::header::{CACHE_CONTROL, CONTENT_ENCODING};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, delete, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::PushRelayError;
use crate::protocol::{
    CreatePushRelayChannel, MAX_ACK_IDS, MAX_CREDENTIAL_BODY_BYTES, MAX_MESSAGES_PER_CHANNEL,
    MAX_PUSH_BODY_BYTES, MAX_PUSH_TTL_SECS, MAX_STREAM_CHANNELS, PushAccepted, PushRelayAuth,
    PushRelayChannelStatus, PushRelayDelete, PushRelayMessage, bearer_credential,
    parse_channel_credentials, push_url, relay_now, single_authorization, valid_channel_id,
};
use crate::runtime::{PushRelay, StreamLimitError, WakeSignal};

const TTL: &str = "ttl";

/// A boxed future returned by [`PushRelayBackend`] methods.
pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Storage, authentication, and origin policy behind the shared handlers.
pub trait PushRelayBackend: Clone + Send + Sync + 'static {
    /// The opaque owner identity a management route resolved.
    type Caller: Clone + Send + Sync + 'static;

    /// Enforces the backend's `Origin` policy for mutating/stream routes.
    fn check_origin(&self, headers: &HeaderMap) -> Result<(), PushRelayError>;

    /// The public Push Relay base URL new channels advertise.
    fn relay_url(&self) -> String;

    /// Authenticates a channel-management caller (Host/Space Session or invite token).
    fn authenticate_management<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> BackendFuture<'a, Result<Self::Caller, PushRelayError>>;

    /// Creates one channel for the authenticated caller.
    fn create_channel<'a>(
        &'a self,
        caller: Self::Caller,
        now: i64,
    ) -> BackendFuture<'a, Result<CreatePushRelayChannel, PushRelayError>>;

    /// Deletes one channel by its capability stream token.
    fn delete_channel_for_token<'a>(
        &'a self,
        channel_id: &'a str,
        token: &'a str,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>>;

    /// Deletes one channel owned by an authenticated management caller.
    fn delete_channel_for_caller<'a>(
        &'a self,
        channel_id: &'a str,
        caller: Self::Caller,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>>;

    /// Resolves one channel id and stream token.
    fn authenticate_channel<'a>(
        &'a self,
        channel_id: &'a str,
        stream_token: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<Option<PushRelayAuth>, PushRelayError>>;

    /// Resolves several channel credentials, returning one result per
    /// credential in the same order.
    ///
    /// A backend that shares one database overrides this to resolve the whole
    /// batch in one read transaction; the default resolves them one at a time.
    fn authenticate_channels<'a>(
        &'a self,
        credentials: &'a [(String, String)],
        now: i64,
    ) -> BackendFuture<'a, Result<Vec<Option<PushRelayAuth>>, PushRelayError>> {
        Box::pin(async move {
            let mut results = Vec::with_capacity(credentials.len());
            for (channel_id, stream_token) in credentials {
                results.push(
                    self.authenticate_channel(channel_id, stream_token, now)
                        .await?,
                );
            }
            Ok(results)
        })
    }

    /// Returns the stored channel status.
    fn channel_status<'a>(
        &'a self,
        channel_id: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<PushRelayChannelStatus, PushRelayError>>;

    /// Stores one ciphertext without refreshing activity.
    fn enqueue_message<'a>(
        &'a self,
        channel_id: &'a str,
        payload: &'a [u8],
        encoding: &'a str,
        ttl: i64,
        now: i64,
    ) -> BackendFuture<'a, Result<PushAccepted, PushRelayError>>;

    /// Refreshes channel activity and returns how many live channels changed.
    fn touch_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
    ) -> BackendFuture<'a, Result<usize, PushRelayError>>;

    /// Returns unacknowledged, unexpired messages for the named channels.
    fn messages_for_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
        limit_per_channel: usize,
    ) -> BackendFuture<'a, Result<Vec<PushRelayMessage>, PushRelayError>>;

    /// Deletes acknowledged message identifiers across channels.
    fn ack_batch<'a>(
        &'a self,
        batch: &'a [(String, Vec<String>)],
    ) -> BackendFuture<'a, Result<usize, PushRelayError>>;

    /// Runs after one message was stored (for example the Host PostgreSQL wake).
    fn after_push<'a>(
        &'a self,
        channel_id: &'a str,
    ) -> BackendFuture<'a, Result<(), PushRelayError>>;
}

/// The runtime and backend mounted as one axum extension layer.
pub struct PushRelayApp<B: PushRelayBackend> {
    runtime: Arc<PushRelay>,
    backend: B,
}

/// Builds the Push Relay router for any outer router state.
///
/// The router carries its own extension state, so it merges into the Host
/// `ControlPlane` router and the standalone relay public router unchanged.
pub fn router<S, B>(runtime: Arc<PushRelay>, backend: B) -> axum::Router<S>
where
    S: Clone + Send + Sync + 'static,
    B: PushRelayBackend,
{
    let app = Arc::new(PushRelayApp { runtime, backend });
    let base = neha::routing::PUSH_RELAY_PATH;
    let route = |subroute: &str| format!("{base}{subroute}");
    axum::Router::new()
        .route(
            &route(neha::routing::push_relay::CHANNELS),
            post(create_channel::<B>),
        )
        .route(
            &route(neha::routing::push_relay::CHANNELS_BY_CHANNEL_ID),
            delete(delete_channel::<B>),
        )
        .route(
            &route(neha::routing::push_relay::PUSH_BY_CHANNEL_ID),
            post(accept_push::<B>),
        )
        .route(&route(neha::routing::push_relay::STREAM), post(stream::<B>))
        .route(&route(neha::routing::push_relay::POLL), post(poll::<B>))
        .route(&route(neha::routing::push_relay::ACK), post(ack::<B>))
        .route(base, any(not_found))
        .route(&route("/{*rest}"), any(not_found))
        .layer(axum::middleware::from_fn(default_no_store))
        .layer(Extension(app))
}

async fn default_no_store(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    if !response.headers().contains_key(CACHE_CONTROL) {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

async fn not_found() -> PushRelayError {
    PushRelayError::not_found("no such endpoint")
}

fn enabled<B: PushRelayBackend>(app: &PushRelayApp<B>) -> Result<(), PushRelayError> {
    if app.runtime.enabled() {
        Ok(())
    } else {
        Err(PushRelayError::not_found("no such endpoint"))
    }
}

async fn bounded_body(
    body: Body,
    limit: usize,
    message: &'static str,
) -> Result<Vec<u8>, PushRelayError> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|_| PushRelayError::invalid("the request body could not be read"))?;
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(PushRelayError::payload_too_large(message));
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

async fn create_channel<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    headers: HeaderMap,
) -> Result<Response, PushRelayError> {
    enabled(&app)?;
    app.backend.check_origin(&headers)?;
    let caller = app.backend.authenticate_management(&headers).await?;
    let now = relay_now();
    let (channel_id, stream_token) = match app.backend.create_channel(caller, now).await? {
        CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } => (channel_id, stream_token),
        CreatePushRelayChannel::QuotaExceeded => {
            return Err(PushRelayError::conflict(
                "this Account already has the maximum number of Push Relay channels",
            ));
        }
        CreatePushRelayChannel::Unauthorized => {
            return Err(PushRelayError::unauthorized(
                "sign in to the deployment first",
            ));
        }
    };
    let relay_url = app.backend.relay_url();
    let response = CreatedChannel {
        push_url: push_url(&relay_url, &channel_id),
        channel_id,
        stream_token,
    };
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

async fn delete_channel<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, PushRelayError> {
    enabled(&app)?;
    app.backend.check_origin(&headers)?;
    if !valid_channel_id(&channel_id) {
        return Err(PushRelayError::not_found("no such Push Relay channel"));
    }
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    // An Authorization header carries either the channel's capability token or
    // a management bearer credential (Host Session or invite token), and never
    // falls back to a Session cookie.
    if let Some(header) = single_authorization(&headers)? {
        let bearer = bearer_credential(header)?;
        let cap = bearer
            .split_once(':')
            .filter(|(id, _)| *id == channel_id)
            .map_or(bearer, |(_, secret)| secret);
        if matches!(
            app.backend
                .delete_channel_for_token(&channel_id, cap)
                .await?,
            PushRelayDelete::Deleted
        ) {
            app.runtime.wake_channel_revoked(&channel_id);
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let caller = match app.backend.authenticate_management(&headers).await {
            Ok(caller) => caller,
            Err(err)
                if matches!(
                    err.status(),
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                ) =>
            {
                return Err(PushRelayError::not_found("no such Push Relay channel"));
            }
            Err(err) => return Err(err),
        };
        return match app
            .backend
            .delete_channel_for_caller(&channel_id, caller)
            .await?
        {
            PushRelayDelete::Deleted => {
                app.runtime.wake_channel_revoked(&channel_id);
                Ok(StatusCode::NO_CONTENT.into_response())
            }
            PushRelayDelete::NotFound => {
                Err(PushRelayError::not_found("no such Push Relay channel"))
            }
        };
    }
    if !body.is_empty() {
        let json: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| PushRelayError::invalid("the request JSON is invalid"))?;
        let token = json
            .get("stream_token")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(token) = token {
            let cap = token
                .split_once(':')
                .filter(|(id, _)| *id == channel_id)
                .map_or(token, |(_, secret)| secret);
            return match app
                .backend
                .delete_channel_for_token(&channel_id, cap)
                .await?
            {
                PushRelayDelete::Deleted => {
                    app.runtime.wake_channel_revoked(&channel_id);
                    Ok(StatusCode::NO_CONTENT.into_response())
                }
                PushRelayDelete::NotFound => {
                    Err(PushRelayError::not_found("no such Push Relay channel"))
                }
            };
        }
    }
    let caller = app.backend.authenticate_management(&headers).await?;
    match app
        .backend
        .delete_channel_for_caller(&channel_id, caller)
        .await?
    {
        PushRelayDelete::Deleted => {
            app.runtime.wake_channel_revoked(&channel_id);
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        PushRelayDelete::NotFound => Err(PushRelayError::not_found("no such Push Relay channel")),
    }
}

/// Validates one RFC 8030/8291 push and stores its ciphertext.
async fn accept_push<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, PushRelayError> {
    enabled(&app)?;
    if !valid_channel_id(&channel_id) {
        return Err(PushRelayError::not_found("no such Push Relay channel"));
    }
    let valid_encoding = headers
        .get(CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .is_some_and(|value| value.eq_ignore_ascii_case("aes128gcm"));
    if !valid_encoding {
        return Err(PushRelayError::unsupported_media_type(
            "push deliveries must use Content-Encoding: aes128gcm",
        ));
    }
    let ttl = headers
        .get(TTL)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .ok_or_else(|| PushRelayError::invalid("the TTL header is required"))?;
    let ttl = ttl
        .parse::<u64>()
        .ok()
        .filter(|ttl| (1..=MAX_PUSH_TTL_SECS).contains(ttl))
        .ok_or_else(|| PushRelayError::invalid("the TTL must be between 1 and 86400 seconds"))?;
    if app.runtime.is_push_rate_limited(&channel_id) {
        return Err(PushRelayError::rate_limited(
            "this Push Relay channel is receiving pushes too quickly",
        ));
    }
    let payload = bounded_body(body, MAX_PUSH_BODY_BYTES, "the push body exceeds 16 KiB").await?;
    if payload.is_empty() {
        return Err(PushRelayError::invalid("the push body is empty"));
    }
    let now = relay_now();
    match app.backend.channel_status(&channel_id, now).await? {
        PushRelayChannelStatus::Missing => {
            return Err(PushRelayError::not_found("no such Push Relay channel"));
        }
        PushRelayChannelStatus::Inactive => {
            return Err(PushRelayError::gone(
                "this Push Relay channel is no longer active",
            ));
        }
        PushRelayChannelStatus::Active(_) => {}
    }
    if !app.runtime.allow_push(&channel_id) {
        return Err(PushRelayError::rate_limited(
            "this Push Relay channel is receiving pushes too quickly",
        ));
    }
    match app
        .backend
        .enqueue_message(
            &channel_id,
            &payload,
            "aes128gcm",
            i64::try_from(ttl).unwrap_or(i64::MAX),
            now,
        )
        .await?
    {
        PushAccepted::Stored { .. } => {
            app.runtime.wake_channel(&channel_id);
            if let Err(error) = app.backend.after_push(&channel_id).await {
                tracing::warn!(
                    target: "neha::push_relay",
                    event = "push_relay.notify_failed",
                    error = %error,
                    "a Push Relay listener wake could not be published"
                );
            }
            Ok(StatusCode::CREATED.into_response())
        }
        PushAccepted::Gone => Err(PushRelayError::gone(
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
async fn authenticate_channels<B: PushRelayBackend>(
    app: &PushRelayApp<B>,
    body: &[u8],
    headers: &HeaderMap,
) -> Result<Vec<crate::ChannelCredential>, PushRelayError> {
    let authorization = single_authorization(headers)?;
    let credentials = parse_channel_credentials((!body.is_empty()).then_some(body), authorization)
        .map_err(PushRelayError::invalid)?;
    if credentials.is_empty() || credentials.len() > MAX_STREAM_CHANNELS {
        return Err(PushRelayError::invalid(
            "provide between one and sixteen channels",
        ));
    }
    let now = relay_now();
    let pairs: Vec<(String, String)> = credentials
        .iter()
        .map(|credential| {
            (
                credential.channel_id.clone(),
                credential.stream_token.clone(),
            )
        })
        .collect();
    let results = app.backend.authenticate_channels(&pairs, now).await?;
    if results.len() != credentials.len() {
        return Err(PushRelayError::internal(
            "the Push Relay backend did not resolve every channel credential",
        ));
    }
    let mut seen = HashSet::new();
    let mut accepted = Vec::with_capacity(credentials.len());
    for (credential, auth) in credentials.into_iter().zip(results) {
        if !seen.insert(credential.channel_id.clone()) {
            return Err(PushRelayError::invalid("duplicate channel credentials"));
        }
        if auth.is_none() {
            return Err(PushRelayError::unauthorized(
                "the Push Relay channel credentials are not valid",
            ));
        }
        accepted.push(credential);
    }
    Ok(accepted)
}

async fn poll<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<serde_json::Value>, PushRelayError> {
    enabled(&app)?;
    app.backend.check_origin(&headers)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let credentials = authenticate_channels(&app, &body, &headers).await?;
    let now = relay_now();
    let channel_ids: Vec<String> = credentials
        .iter()
        .map(|credential| credential.channel_id.clone())
        .collect();
    app.backend.touch_channels(&channel_ids, now).await?;
    let messages = app
        .backend
        .messages_for_channels(&channel_ids, now, MAX_MESSAGES_PER_CHANNEL)
        .await?;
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

async fn ack<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<serde_json::Value>, PushRelayError> {
    enabled(&app)?;
    app.backend.check_origin(&headers)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let payload: AckPayload = serde_json::from_slice(&body)
        .map_err(|_| PushRelayError::invalid("the ack JSON is invalid"))?;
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
                    return Err(PushRelayError::invalid(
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
        return Err(PushRelayError::invalid(
            "provide between one and sixteen channels",
        ));
    }
    let header_credentials = match single_authorization(&headers)? {
        Some(header) => {
            Some(parse_channel_credentials(None, Some(header)).map_err(PushRelayError::invalid)?)
        }
        None => None,
    };
    let mut header_map: HashMap<String, String> = HashMap::new();
    if let Some(credentials) = &header_credentials {
        for credential in credentials {
            if header_map
                .insert(
                    credential.channel_id.clone(),
                    credential.stream_token.clone(),
                )
                .is_some()
            {
                return Err(PushRelayError::invalid("duplicate channel credentials"));
            }
        }
    }
    // Pass 1: validate every item before touching storage. When an
    // Authorization header is present it is authoritative and never falls back
    // to body tokens.
    let mut validated: Vec<(String, String, Vec<String>)> = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        let channel_id = item
            .channel_id
            .or_else(|| {
                header_credentials
                    .as_ref()
                    .filter(|_| header_map.len() == 1)
                    .and_then(|_| header_map.keys().next().cloned())
            })
            .ok_or_else(|| PushRelayError::invalid("channel_id is required"))?;
        if !valid_channel_id(&channel_id) {
            return Err(PushRelayError::invalid("the channel_id is malformed"));
        }
        if !seen.insert(channel_id.clone()) {
            return Err(PushRelayError::invalid("duplicate channel credentials"));
        }
        let stream_token = if header_credentials.is_some() {
            header_map.get(&channel_id).cloned().ok_or_else(|| {
                PushRelayError::unauthorized("the Push Relay channel credentials are not valid")
            })?
        } else {
            item.stream_token
                .ok_or_else(|| PushRelayError::invalid("stream_token is required"))?
        };
        if stream_token.is_empty() {
            return Err(PushRelayError::invalid("stream_token is required"));
        }
        if item.message_ids.len() > MAX_ACK_IDS {
            return Err(PushRelayError::invalid("too many acknowledged messages"));
        }
        validated.push((channel_id, stream_token, item.message_ids));
    }
    // Pass 2: authenticate every channel before deleting anything.
    let now = relay_now();
    let credentials: Vec<(String, String)> = validated
        .iter()
        .map(|(channel_id, stream_token, _)| (channel_id.clone(), stream_token.clone()))
        .collect();
    let results = app.backend.authenticate_channels(&credentials, now).await?;
    if results.len() != validated.len() {
        return Err(PushRelayError::internal(
            "the Push Relay backend did not resolve every channel credential",
        ));
    }
    let mut batch: Vec<(String, Vec<String>)> = Vec::with_capacity(validated.len());
    for ((channel_id, _, message_ids), auth) in validated.into_iter().zip(results) {
        if auth.is_none() {
            return Err(PushRelayError::unauthorized(
                "the Push Relay channel credentials are not valid",
            ));
        }
        if !message_ids.is_empty() {
            batch.push((channel_id, message_ids));
        }
    }
    // Pass 3: delete all acknowledged messages in one atomic backend call.
    let removed = app.backend.ack_batch(&batch).await?;
    Ok(Json(serde_json::json!({ "acknowledged": removed })))
}

async fn stream<B: PushRelayBackend>(
    Extension(app): Extension<Arc<PushRelayApp<B>>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, PushRelayError> {
    enabled(&app)?;
    app.backend.check_origin(&headers)?;
    let body = bounded_body(
        body,
        MAX_CREDENTIAL_BODY_BYTES,
        "the request body is too large",
    )
    .await?;
    let credentials = authenticate_channels(&app, &body, &headers).await?;
    let channel_ids: Vec<String> = credentials
        .iter()
        .map(|credential| credential.channel_id.clone())
        .collect();
    let stream_guard = app
        .runtime
        .try_acquire_stream(channel_ids.clone())
        .map_err(|error| match error {
            StreamLimitError::PerChannelLimit => PushRelayError::rate_limited(
                "this Push Relay channel already has the maximum number of open streams",
            ),
            StreamLimitError::HostLimit | StreamLimitError::ShuttingDown => {
                PushRelayError::service_unavailable(
                    "the Push Relay cannot accept another stream right now",
                )
            }
        })?;
    let now = relay_now();
    let updated = app.backend.touch_channels(&channel_ids, now).await?;
    if updated < channel_ids.len() {
        return Err(PushRelayError::unauthorized(
            "the Push Relay channel credentials are not valid",
        ));
    }
    let keepalive = app.runtime.keepalive_interval();
    let touch_interval = app.runtime.touch_interval();
    let (sender, receiver) = mpsc::channel::<Result<Event, Infallible>>(64);
    let task_app = Arc::clone(&app);
    let channel_set: HashSet<String> = channel_ids.iter().cloned().collect();
    tokio::spawn(async move {
        let _stream_guard = stream_guard;
        let mut wake = task_app.runtime.subscribe_wake();
        let mut shutdown_rx = task_app.runtime.subscribe_shutdown();
        let mut delivered: HashSet<String> = HashSet::new();
        let mut last_touch = Instant::now();
        let mut force_touch = false;
        let mut send_shutdown_comment = false;
        'stream: loop {
            // Rebuild the backlog timer on every pass so a health-change wake
            // switches this already-open stream between the healthy and
            // degraded poll intervals immediately.
            let mut poll_tick = tokio::time::interval(task_app.runtime.poll_interval());
            poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            poll_tick.tick().await;
            if task_app.runtime.is_shutting_down()
                || *shutdown_rx.borrow_and_update()
                || !task_app.runtime.enabled()
            {
                send_shutdown_comment = true;
                break 'stream;
            }
            let now = relay_now();
            if force_touch || last_touch.elapsed() >= touch_interval {
                match task_app.backend.touch_channels(&channel_ids, now).await {
                    Ok(updated) if updated < channel_ids.len() => break 'stream,
                    Ok(_) => {
                        force_touch = false;
                        last_touch = Instant::now();
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::push_relay",
                            event = "push_relay.stream_touch_failed",
                            error = %error,
                            "a Push Relay stream could not refresh channel activity"
                        );
                    }
                }
            }
            match task_app
                .backend
                .messages_for_channels(&channel_ids, now, MAX_MESSAGES_PER_CHANNEL)
                .await
            {
                Ok(messages) => {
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
                        tokio::select! {
                            biased;
                            _ = shutdown_rx.changed() => {
                                send_shutdown_comment = true;
                                break 'stream;
                            }
                            result = sender.send(Ok(event)) => {
                                if result.is_err() {
                                    break 'stream;
                                }
                            }
                        }
                    }
                    // Only a message still in the backlog can be re-fetched, so drop
                    // every remembered id that has since been acked or expired.
                    delivered.retain(|id| fetched.contains(id.as_str()));
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::push_relay",
                        event = "push_relay.stream_poll_failed",
                        error = %error,
                        "a Push Relay stream could not read its backlog"
                    );
                }
            }
            loop {
                if task_app.runtime.is_shutting_down()
                    || *shutdown_rx.borrow_and_update()
                    || !task_app.runtime.enabled()
                {
                    send_shutdown_comment = true;
                    break 'stream;
                }
                tokio::select! {
                    biased;
                    _ = sender.closed() => break 'stream,
                    _ = shutdown_rx.changed() => {
                        send_shutdown_comment = true;
                        break 'stream;
                    }
                    result = wake.recv() => {
                        if task_app.runtime.is_shutting_down()
                            || *shutdown_rx.borrow_and_update()
                            || !task_app.runtime.enabled()
                        {
                            send_shutdown_comment = true;
                            break 'stream;
                        }
                        match result {
                            Ok(WakeSignal::All) => break,
                            Ok(WakeSignal::Push(id)) if channel_set.contains(id.as_ref()) => break,
                            Ok(WakeSignal::Revoked(id)) if channel_set.contains(id.as_ref()) => {
                                force_touch = true;
                                break;
                            }
                            Ok(WakeSignal::Push(_) | WakeSignal::Revoked(_)) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                force_touch = true;
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                send_shutdown_comment = true;
                                break 'stream;
                            }
                        }
                    }
                    _ = poll_tick.tick() => break,
                }
            }
        }
        if send_shutdown_comment {
            let _ = sender.try_send(Ok(Event::default().comment("shutdown")));
        }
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

#[cfg(test)]
mod golden_tests {
    use super::*;

    fn golden(name: &str) -> serde_json::Value {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../neha/fixtures/cross-runtime-parity.json"
        ))
        .expect("cross-runtime parity fixture must be valid JSON");
        serde_json::from_str(
            fixture["json_payloads"][name]
                .as_str()
                .unwrap_or_else(|| panic!("json_payloads.{name} string")),
        )
        .expect("golden payload JSON")
    }

    #[test]
    fn cross_runtime_relay_payload_goldens_match_the_wire_dtos() {
        let created = CreatedChannel {
            channel_id: "abcdefghijklmnop".to_owned(),
            push_url: "https://relay.example.com/api/push-relay/push/abcdefghijklmnop".to_owned(),
            stream_token: "tok_1234567890abcdef".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&created).expect("serialize created channel"),
            golden("relay_created_channel")
        );

        let message = PushRelayMessage {
            id: "msg-1".to_owned(),
            channel_id: "abcdefghijklmnop".to_owned(),
            payload: b"hello".to_vec(),
            encoding: "aes128gcm".to_owned(),
            ttl: 300,
            created_at: 1_767_225_600_000_000,
            expires_at: 1_767_225_900_000_000,
        };
        let body = MessageBody::from(&message);
        assert_eq!(
            serde_json::to_value(&body).expect("serialize message body"),
            golden("relay_message")
        );
        assert_eq!(
            serde_json::json!({ "messages": [MessageBody::from(&message)] }),
            golden("relay_poll")
        );
    }
}
