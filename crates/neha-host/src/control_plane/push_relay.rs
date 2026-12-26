//! Built-in Push Relay runtime state and the per-Host SSE wake fanout.
//!
//! The relay stores ciphertext only. This module owns the deployment-level
//! switch, the public `relay_url` the Space advertises through `GET /api/push`,
//! the internal Split-DNS delivery URL, per-channel push rate limiting, and a
//! bounded wake fanout so a push accepted on this Host immediately wakes any
//! SSE stream it holds. On PostgreSQL the store emits `NOTIFY neha_push_relay`
//! and a listener on every Host Pod wakes its own streams; a stream also
//! rechecks the backlog on a short interval so a dropped notification self-heals.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use neha::time::Timestamp;

use super::ControlPlane;
use crate::store::push_relay::{PUSH_PATH_PREFIX, valid_channel_id};
use neha::routing::PUSH_RELAY_PATH;

/// The PostgreSQL notification channel every Host Pod listens on.
pub const PG_NOTIFY_CHANNEL: &str = "neha_push_relay";

/// The SSE keep-alive interval: four minutes, so reverse proxies do not time
/// out an idle stream.
pub const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(4 * 60);

/// How often an open stream rechecks the backlog even without a wake, so a
/// missed PostgreSQL notification or a cross-Pod write still arrives promptly.
pub const STREAM_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The fixed-window push acceptance budget per channel: at most this many
/// accepted pushes per `PUSH_RATE_WINDOW`.
pub const PUSH_RATE_LIMIT: usize = 60;

/// The push acceptance rate-limit window.
pub const PUSH_RATE_WINDOW: Duration = Duration::from_secs(60);

/// The largest number of wake channels kept in the broadcast fanout.
const WAKE_CHANNEL_CAPACITY: usize = 256;

/// The largest number of tracked rate-limit buckets before stale ones are pruned.
const RATE_BUCKETS: usize = 4_096;

/// The built-in Push Relay state one Control Plane owns.
pub struct PushRelay {
    enabled: AtomicBool,
    internal_url: std::sync::RwLock<Option<String>>,
    wake: tokio::sync::broadcast::Sender<()>,
    rate: Mutex<HashMap<String, VecDeque<Instant>>>,
    active_streams: AtomicU64,
    keepalive: Mutex<Duration>,
    poll_interval: Mutex<Duration>,
    rate_limit: Mutex<(usize, Duration)>,
}

impl std::fmt::Debug for PushRelay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PushRelay")
            .field("enabled", &self.enabled())
            .field("has_internal_url", &self.internal_url().is_some())
            .finish()
    }
}

impl PushRelay {
    /// Resolves the deployment's Push Relay settings from the environment.
    ///
    /// `NEHA_PUSH_RELAY_ENABLED` defaults to enabled; only an explicit `false`
    /// (case-insensitive) turns it off. `NEHA_PUSH_RELAY_INTERNAL_URL` is the
    /// optional internal trusted delivery URL Spaces rewrite relay pushes to.
    #[must_use]
    pub fn from_environment() -> Self {
        let enabled = match std::env::var("NEHA_PUSH_RELAY_ENABLED") {
            Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
                "0" | "false" | "no" | "off" => false,
                "1" | "true" | "yes" | "on" | "" => true,
                other => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "push_relay.enabled_invalid",
                        value = other,
                        "NEHA_PUSH_RELAY_ENABLED is not a boolean; keeping the Push Relay enabled"
                    );
                    true
                }
            },
            Err(_) => true,
        };
        let internal_url = std::env::var("NEHA_PUSH_RELAY_INTERNAL_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty());
        Self::with_options(enabled, internal_url)
    }

    /// Builds the enabled Push Relay for tests without reading the process
    /// environment.
    #[must_use]
    pub fn for_test() -> Self {
        Self::with_options(true, None)
    }

    /// Builds Push Relay state around explicit settings.
    #[must_use]
    pub fn with_options(enabled: bool, internal_url: Option<String>) -> Self {
        let (wake, _) = tokio::sync::broadcast::channel(WAKE_CHANNEL_CAPACITY);
        Self {
            enabled: AtomicBool::new(enabled),
            internal_url: std::sync::RwLock::new(
                internal_url
                    .map(|value| value.trim().trim_end_matches('/').to_owned())
                    .filter(|value| !value.is_empty()),
            ),
            wake,
            rate: Mutex::new(HashMap::new()),
            active_streams: AtomicU64::new(0),
            keepalive: Mutex::new(SSE_KEEPALIVE_INTERVAL),
            poll_interval: Mutex::new(STREAM_POLL_INTERVAL),
            rate_limit: Mutex::new((PUSH_RATE_LIMIT, PUSH_RATE_WINDOW)),
        }
    }

    /// Replaces the stream timings, for tests that cannot wait four minutes
    /// for a keep-alive comment.
    #[doc(hidden)]
    pub fn set_stream_timings(&self, keepalive: Duration, poll_interval: Duration) {
        *self
            .keepalive
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = keepalive;
        *self
            .poll_interval
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = poll_interval;
    }

    /// The SSE keep-alive interval.
    #[must_use]
    pub fn keepalive_interval(&self) -> Duration {
        *self
            .keepalive
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The backlog recheck interval.
    #[must_use]
    pub fn poll_interval(&self) -> Duration {
        *self
            .poll_interval
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Enables or disables the relay, for tests of the disabled surface.
    #[doc(hidden)]
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    /// Replaces the internal trusted delivery URL, for tests and runtime
    /// configuration.
    #[doc(hidden)]
    pub fn set_internal_url(&self, internal_url: Option<String>) {
        let value = internal_url
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty());
        *self
            .internal_url
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }

    /// Replaces the per-channel push budget, for tests that cannot send sixty
    /// pushes.
    #[doc(hidden)]
    pub fn set_rate_limit(&self, limit: usize, window: Duration) {
        *self
            .rate_limit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = (limit, window);
    }

    /// Returns whether the built-in Push Relay is offered.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// Returns the internal trusted delivery base URL, when configured.
    #[must_use]
    pub fn internal_url(&self) -> Option<String> {
        self.internal_url
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the public Push Relay base URL a Space advertises, or `None`
    /// when the relay is disabled or the deployment has no shareable HTTPS
    /// origin.
    ///
    /// The public URL lives on the deployment root origin so a phone keeps one
    /// stable relay across every Space it saved. A Local loopback deployment
    /// has no reachable public origin and advertises nothing; the relay routes
    /// still accept delivery on the loopback origin, and channel creation
    /// answers that origin's `push_url`.
    #[must_use]
    pub fn public_relay_url(&self, control_plane: &ControlPlane) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        let origin = control_plane.sharing_origin();
        if !origin.starts_with("https://") {
            return None;
        }
        Some(format!("{origin}{PUSH_RELAY_PATH}"))
    }

    /// Wakes every local SSE stream so it rechecks its backlog.
    pub fn wake_all(&self) {
        let _ = self.wake.send(());
    }

    /// Subscribes to the local wake fanout.
    #[must_use]
    pub fn subscribe_wake(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.wake.subscribe()
    }

    /// Records one accepted push against the channel's fixed-window budget.
    ///
    /// Returns `false` when the channel exceeded [`PUSH_RATE_LIMIT`] pushes in
    /// the trailing [`PUSH_RATE_WINDOW`].
    #[must_use]
    pub fn allow_push(&self, channel_id: &str) -> bool {
        let (limit, window) = *self
            .rate_limit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if limit == 0 {
            return false;
        }
        let now = Instant::now();
        let mut rate = self
            .rate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if rate.len() >= RATE_BUCKETS && !rate.contains_key(channel_id) {
            let cutoff = now.checked_sub(window).unwrap_or(now);
            rate.retain(|_, entries| entries.back().is_some_and(|at| *at > cutoff));
            if rate.len() >= RATE_BUCKETS {
                rate.clear();
            }
        }
        let entries = rate.entry(channel_id.to_owned()).or_default();
        let cutoff = now.checked_sub(window).unwrap_or(now);
        while entries.front().is_some_and(|at| *at <= cutoff) {
            entries.pop_front();
        }
        if entries.len() >= limit {
            return false;
        }
        entries.push_back(now);
        true
    }

    /// Records that one SSE stream started and returns the new count.
    pub fn stream_started(&self) -> u64 {
        let streams = self.active_streams.fetch_add(1, Ordering::SeqCst) + 1;
        neha_telemetry::metrics::install().push_relay_streams(streams);
        streams
    }

    /// Records that one SSE stream ended.
    pub fn stream_finished(&self) -> u64 {
        let mut current = self.active_streams.load(Ordering::SeqCst);
        let streams = loop {
            let next = current.saturating_sub(1);
            match self.active_streams.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break next,
                Err(actual) => current = actual,
            }
        };
        neha_telemetry::metrics::install().push_relay_streams(streams);
        streams
    }

    /// The number of SSE streams this Host currently holds.
    #[must_use]
    pub fn active_streams(&self) -> u64 {
        self.active_streams.load(Ordering::SeqCst)
    }
}

/// One channel credential as a client sends it to stream, poll, or ack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelCredential {
    /// The channel identifier.
    pub channel_id: String,
    /// The plaintext stream token.
    pub stream_token: String,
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
        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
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
    if items.is_empty() || items.len() > 16 {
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
    Timestamp::now().as_microseconds()
}

/// The public URL one channel pushes to.
#[must_use]
pub fn push_url(relay_url: &str, channel_id: &str) -> String {
    format!(
        "{}{PUSH_PATH_PREFIX}{channel_id}",
        relay_url.trim_end_matches('/')
    )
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
}
