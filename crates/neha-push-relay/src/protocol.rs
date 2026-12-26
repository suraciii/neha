//! Push Relay protocol models, limits, credential parsing, and timestamps.
//!
//! No SQL: the Host persists these models in SQLite/PostgreSQL, while the
//! standalone `neha-relay` keeps them in [`crate::memory::MemoryPushRelay`].

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use rand::RngExt as _;
use sha2::{Digest as _, Sha256};
use url::Url;

/// The largest number of active channels one owner (Account or invite token)
/// may hold.
pub const MAX_CHANNELS_PER_ACCOUNT: usize = 5;

/// The largest number of unacknowledged ciphertexts one channel retains.
pub const MAX_MESSAGES_PER_CHANNEL: usize = 50;

/// The largest body a Push Relay accepted: 16 KiB.
pub const MAX_PUSH_BODY_BYTES: usize = 16 * 1024;

/// The largest accepted RFC 8030 `TTL` in seconds: 24 hours.
pub const MAX_PUSH_TTL_SECS: u64 = 24 * 60 * 60;

/// How long a channel may stay idle before GC collects it and pushes answer 410.
pub const CHANNEL_INACTIVE_NANOS: i64 = 30 * 24 * 60 * 60 * 1_000_000;

/// The canonical Push Relay base path.
pub const PUSH_RELAY_PATH: &str = neha::routing::PUSH_RELAY_PATH;

/// The canonical Push Relay endpoint path suffix.
pub const PUSH_PATH_PREFIX: &str = "/push/";

/// The largest credential request body the stream, poll, ack, or delete route
/// reads.
pub const MAX_CREDENTIAL_BODY_BYTES: usize = 16 * 1024;

/// The largest number of channels one stream, poll, or ack may name at once.
pub const MAX_STREAM_CHANNELS: usize = 16;

/// The largest number of message identifiers one channel ack may carry.
pub const MAX_ACK_IDS: usize = 256;

/// The channel identifier shape accepted by every Push Relay route.
#[must_use]
pub fn valid_channel_id(value: &str) -> bool {
    neha::routing::is_push_relay_channel_id(value)
}

/// The stored channel metadata a Push Relay route may read.
#[derive(Clone, Debug)]
pub struct PushRelayChannelRecord {
    /// The channel identifier.
    pub id: String,
    /// The Account that owns the channel.
    pub account_id: Id,
    /// The Host Session that created the channel, when one did.
    pub host_session_id: Option<Id>,
    /// The Space that registered the subscription, when one did.
    pub space_id: Option<Id>,
    /// When the channel was created, in Unix microseconds.
    pub created_at: i64,
    /// When the channel last registered activity, in Unix microseconds.
    pub last_seen: i64,
}

/// One stored ciphertext message as the push, stream, and poll routes return it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushRelayMessage {
    /// The message identifier, also the SSE event id.
    pub id: String,
    /// The channel the message belongs to.
    pub channel_id: String,
    /// The exact ciphertext bytes received.
    pub payload: Vec<u8>,
    /// The `Content-Encoding` the push carried.
    pub encoding: String,
    /// The RFC 8030 TTL the push carried, in seconds.
    pub ttl: i64,
    /// When the message was accepted, in Unix microseconds.
    pub created_at: i64,
    /// When the message expires, in Unix microseconds.
    pub expires_at: i64,
}

/// The result of accepting one Push Relay push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushAccepted {
    /// The ciphertext was stored under the channel's bounded backlog.
    Stored {
        /// The number of messages evicted to keep the channel bounded.
        evicted: usize,
    },
    /// The channel does not exist, was collected, or is inactive.
    Gone,
}

/// An authenticated channel credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushRelayAuth {
    /// The channel the token names.
    pub id: String,
    /// The Account that owns the channel.
    pub account_id: Id,
    /// The Space that registered it, when one did.
    pub space_id: Option<Id>,
}

/// The outcome of deleting one channel by identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushRelayDelete {
    /// The channel existed and was removed with its queued messages.
    Deleted,
    /// No such channel exists for that owner or credential.
    NotFound,
}

/// The outcome of creating one Push Relay channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreatePushRelayChannel {
    /// The channel was created; `stream_token` is returned once and never persisted.
    Created {
        /// The public channel identifier.
        channel_id: String,
        /// The plaintext stream token.
        stream_token: String,
    },
    /// The Account already holds the maximum number of active channels.
    QuotaExceeded,
    /// The Account, Session, Space, or Space Membership is no longer active.
    Unauthorized,
}

/// The state of one channel by identifier, before token authentication.
#[derive(Clone, Debug)]
pub enum PushRelayChannelStatus {
    /// The channel exists and its activity is within the retention window.
    Active(PushRelayChannelRecord),
    /// The channel exists but has been idle past the retention window.
    Inactive,
    /// No channel with this identifier exists.
    Missing,
}

/// One channel credential as a client sends it to stream, poll, or ack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelCredential {
    /// The channel identifier.
    pub channel_id: String,
    /// The plaintext stream token.
    pub stream_token: String,
}

/// A fresh 256-bit URL-safe random token (channel id, stream token, message id).
#[must_use]
pub fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Returns a secret's SHA-256 digest.
#[must_use]
pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Extracts at most one valid UTF-8 `Authorization` header value.
///
/// Rejects duplicate `Authorization` headers or non-UTF-8 values with `401`
/// so conflicting headers can never bypass credential checks.
pub fn single_authorization(
    headers: &axum::http::HeaderMap,
) -> Result<Option<&str>, crate::PushRelayError> {
    let mut values = headers.get_all(axum::http::header::AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(crate::PushRelayError::unauthorized(
            "the Authorization header is not valid",
        ));
    }
    let header = first.to_str().map_err(|_| {
        crate::PushRelayError::unauthorized("the Authorization header is not valid")
    })?;
    Ok(Some(header))
}

/// Extracts the Bearer credential from one `Authorization` header value.
pub fn bearer_credential(header: &str) -> Result<&str, crate::PushRelayError> {
    let Some((scheme, token)) = header.split_once(' ') else {
        return Err(crate::PushRelayError::unauthorized(
            "the Authorization header is not valid",
        ));
    };
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(crate::PushRelayError::unauthorized(
            "the Authorization header is not valid",
        ));
    }
    Ok(token)
}

/// Parses one JSON body or `Authorization` header into channel credentials.
///
/// Accepted JSON shapes:
/// - `{"channels":[{"channel_id":"…","stream_token":"…"}, …]}`
/// - an array of credential objects
/// - a single credential object
///
/// The `Authorization` header carries `Bearer <base64url(json)>`, where the
/// JSON is any of the shapes above, or the compact `Bearer <channel_id>:<stream_token>`.
/// Credentials never travel in a URL query.
pub fn parse_channel_credentials(
    body: Option<&[u8]>,
    authorization: Option<&str>,
) -> Result<Vec<ChannelCredential>, String> {
    if let Some(header) = authorization {
        let Some((scheme, token)) = header.split_once(' ') else {
            return Err("the Authorization header must use Bearer".to_owned());
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err("the Authorization header must use Bearer".to_owned());
        }
        let token = token.trim();
        if token.is_empty() {
            return Err("the Authorization header is empty".to_owned());
        }
        if let Some((channel_id, stream_token)) = token.split_once(':') {
            if !valid_channel_id(channel_id) || stream_token.is_empty() {
                return Err("the channel credentials are malformed".to_owned());
            }
            return Ok(vec![ChannelCredential {
                channel_id: channel_id.to_owned(),
                stream_token: stream_token.to_owned(),
            }]);
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| "the Authorization header is not valid base64url".to_owned())?;
        return parse_credentials_json(&decoded);
    }
    let Some(body) = body else {
        return Err(
            "provide channel credentials in the JSON body or Authorization header".to_owned(),
        );
    };
    parse_credentials_json(body)
}

/// Parses a JSON credential body into channel credentials.
pub fn parse_credentials_json(bytes: &[u8]) -> Result<Vec<ChannelCredential>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "the credentials JSON is invalid".to_owned())?;
    let items: Vec<&serde_json::Value> = match &value {
        serde_json::Value::Array(items) => items.iter().collect(),
        serde_json::Value::Object(object) => match object.get("channels") {
            Some(serde_json::Value::Array(items)) => items.iter().collect(),
            Some(_) => return Err("channels must be an array".to_owned()),
            None => vec![&value],
        },
        _ => return Err("the credentials JSON must be an object or array".to_owned()),
    };
    if items.is_empty() || items.len() > MAX_STREAM_CHANNELS {
        return Err("provide between one and sixteen channels".to_owned());
    }
    let mut credentials = Vec::with_capacity(items.len());
    for item in items {
        let object = item
            .as_object()
            .ok_or_else(|| "each channel must be an object".to_owned())?;
        let channel_id = object
            .get("channel_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "channel_id is required".to_owned())?
            .to_owned();
        let stream_token = object
            .get("stream_token")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "stream_token is required".to_owned())?
            .to_owned();
        if !valid_channel_id(&channel_id) || stream_token.is_empty() {
            return Err("the channel credentials are malformed".to_owned());
        }
        credentials.push(ChannelCredential {
            channel_id,
            stream_token,
        });
    }
    Ok(credentials)
}

/// The current time as a Push Relay activity stamp.
#[must_use]
pub fn relay_now() -> i64 {
    neha::time::Timestamp::now().as_microseconds()
}

/// The public URL one channel pushes to.
#[must_use]
pub fn push_url(relay_url: &str, channel_id: &str) -> String {
    format!(
        "{}{PUSH_PATH_PREFIX}{channel_id}",
        relay_url.trim_end_matches('/')
    )
}

/// Normalizes an operator-supplied custom Push Relay base URL.
///
/// Accepts an HTTPS origin or an HTTPS URL whose path is `/api/push-relay`
/// (with optional trailing slash), returning the base ending in
/// `/api/push-relay`. Returns `None` for anything else.
#[must_use]
pub fn normalize_custom_relay_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() && path != "/api/push-relay" {
        return None;
    }
    let host = url.host_str()?;
    let port = url.port().filter(|port| *port != 443);
    let authority = match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Some(format!("https://{authority}{PUSH_RELAY_PATH}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_credentials_require_a_bearer_scheme_and_valid_shape() {
        let credentials = parse_channel_credentials(None, Some("Bearer abcdefghijklmnop:secret"))
            .expect("compact bearer credentials");
        assert_eq!(
            credentials,
            vec![ChannelCredential {
                channel_id: "abcdefghijklmnop".to_owned(),
                stream_token: "secret".to_owned(),
            }]
        );
        assert!(
            parse_channel_credentials(None, Some("bEaReR abcdefghijklmnop:secret")).is_ok(),
            "the bearer scheme is case-insensitive"
        );
        assert!(parse_channel_credentials(None, Some("Basic abcdefghijklmnop:secret")).is_err());
        assert!(parse_channel_credentials(None, Some("Bearer")).is_err());
        assert!(parse_channel_credentials(None, Some("Bearer    ")).is_err());
        assert!(
            parse_channel_credentials(None, Some("Bearer short:secret")).is_err(),
            "a malformed channel id is refused"
        );
        assert!(
            parse_channel_credentials(
                Some(br#"{"channel_id":"abcdefghijklmnop","stream_token":"secret"}"#),
                Some("not-a-bearer"),
            )
            .is_err(),
            "an explicit Authorization header is authoritative over the body"
        );
        assert!(
            parse_channel_credentials(
                Some(
                    br#"{"channels":[{"channel_id":"abcdefghijklmnop","stream_token":"secret"}]}"#
                ),
                None,
            )
            .is_ok()
        );
        assert!(
            parse_channel_credentials(Some(br#"{"channels":[]}"#), None,).is_err(),
            "an empty channel list is refused"
        );
    }

    #[test]
    fn custom_relay_url_accepts_an_origin_or_the_push_relay_path() {
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/api/push-relay/"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com:8443"),
            Some("https://relay.example.com:8443/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com:443/api/push-relay"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(normalize_custom_relay_url("http://relay.example.com"), None);
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/other"),
            None
        );
        assert_eq!(normalize_custom_relay_url(""), None);
        assert_eq!(
            normalize_custom_relay_url("https://user:pass@relay.example.com"),
            None
        );
    }
}
