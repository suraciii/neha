//! Built-in Push Relay runtime state and the per-Host SSE wake fanout.
//!
//! The relay stores ciphertext only. This module owns the deployment-level
//! switch, the public `relay_url` the Space advertises through `GET /api/push`,
//! per-channel push rate limiting, bounded SSE stream tracking, and a targeted
//! wake fanout so a push accepted on this Host immediately wakes only the SSE
//! streams watching that channel. On PostgreSQL the store emits
//! `NOTIFY neha_push_relay` and a listener on every Host Pod wakes its own
//! streams; a stream also rechecks the backlog on a short interval so a dropped
//! notification self-heals.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

/// How often an open stream refreshes its channels' `last_seen` stamps and
/// detects deleted or revoked channels.
pub const STREAM_TOUCH_INTERVAL: Duration = Duration::from_secs(30);

/// The fixed-window push acceptance budget per channel: at most this many
/// accepted pushes per `PUSH_RATE_WINDOW`.
pub const PUSH_RATE_LIMIT: usize = 60;

/// The push acceptance rate-limit window.
pub const PUSH_RATE_WINDOW: Duration = Duration::from_secs(60);

/// The largest number of concurrent SSE streams watching one channel on a Host.
pub const MAX_STREAMS_PER_CHANNEL: usize = 4;

/// The largest number of concurrent SSE streams one Host holds across all
/// channels.
pub const MAX_STREAMS_PER_HOST: usize = 4_096;

/// The largest number of wake messages kept in the broadcast fanout.
const WAKE_CHANNEL_CAPACITY: usize = 1_024;

/// The largest number of tracked rate-limit buckets before stale ones are pruned.
const RATE_BUCKETS: usize = 4_096;

/// One wake signal sent on the local Push Relay SSE broadcast channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeSignal {
    /// New ciphertext was queued for this channel.
    Push(Arc<str>),
    /// This channel was deleted or revoked; watching streams should re-verify
    /// liveness immediately instead of waiting for the periodic touch interval.
    Revoked(Arc<str>),
    /// Deployment-wide wake (disable, shutdown, or cross-Pod listener reconnect).
    All,
}

/// Why opening a new SSE stream was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamLimitError {
    /// One of the requested channels already has the maximum number of open streams.
    PerChannelLimit,
    /// This Host already holds the maximum number of open SSE streams.
    HostLimit,
    /// This Host is shutting down and no longer accepts new streams.
    ShuttingDown,
}

struct StreamTracker {
    total: usize,
    per_channel: HashMap<String, usize>,
    max_per_channel: usize,
    max_per_host: usize,
}

impl StreamTracker {
    fn new() -> Self {
        Self {
            total: 0,
            per_channel: HashMap::new(),
            max_per_channel: MAX_STREAMS_PER_CHANNEL,
            max_per_host: MAX_STREAMS_PER_HOST,
        }
    }
}

/// An RAII lease for one open SSE stream.
///
/// Dropping the guard decrements the Host and per-channel stream counters,
/// removes zero-count channel entries, and updates the active-stream gauge.
pub struct StreamGuard {
    streams: Arc<Mutex<StreamTracker>>,
    channel_ids: Vec<String>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut tracker = self
            .streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tracker.total = tracker.total.saturating_sub(1);
        for channel_id in &self.channel_ids {
            if let Some(count) = tracker.per_channel.get_mut(channel_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    tracker.per_channel.remove(channel_id);
                }
            }
        }
        neha_telemetry::metrics::install().push_relay_streams(tracker.total as u64);
    }
}

/// The built-in Push Relay state one Control Plane owns.
pub struct PushRelay {
    enabled: AtomicBool,
    wake: tokio::sync::broadcast::Sender<WakeSignal>,
    shutdown: tokio::sync::watch::Sender<bool>,
    rate: Mutex<HashMap<String, VecDeque<Instant>>>,
    streams: Arc<Mutex<StreamTracker>>,
    keepalive: Mutex<Duration>,
    poll_interval: Mutex<Duration>,
    touch_interval: Mutex<Duration>,
    rate_limit: Mutex<(usize, Duration)>,
}

impl std::fmt::Debug for PushRelay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PushRelay")
            .field("enabled", &self.enabled())
            .field("active_streams", &self.active_streams())
            .finish()
    }
}

impl PushRelay {
    /// Resolves the deployment's Push Relay settings from the environment.
    ///
    /// `NEHA_PUSH_RELAY_ENABLED` defaults to enabled; only an explicit `false`
    /// (case-insensitive) turns it off.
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
        Self::with_enabled(enabled)
    }

    /// Builds the enabled Push Relay for tests without reading the process
    /// environment.
    #[must_use]
    pub fn for_test() -> Self {
        Self::with_enabled(true)
    }

    /// Builds Push Relay state around an explicit enabled flag.
    #[must_use]
    pub fn with_enabled(enabled: bool) -> Self {
        let (wake, _) = tokio::sync::broadcast::channel(WAKE_CHANNEL_CAPACITY);
        let (shutdown, _) = tokio::sync::watch::channel(false);
        Self {
            enabled: AtomicBool::new(enabled),
            wake,
            shutdown,
            rate: Mutex::new(HashMap::new()),
            streams: Arc::new(Mutex::new(StreamTracker::new())),
            keepalive: Mutex::new(SSE_KEEPALIVE_INTERVAL),
            poll_interval: Mutex::new(STREAM_POLL_INTERVAL),
            touch_interval: Mutex::new(STREAM_TOUCH_INTERVAL),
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

    /// Replaces the stream touch interval, for tests that check channel
    /// revocation without waiting thirty seconds.
    #[doc(hidden)]
    pub fn set_touch_interval(&self, touch_interval: Duration) {
        *self
            .touch_interval
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = touch_interval;
    }

    /// Replaces the per-channel and per-Host stream concurrency caps, for tests.
    #[doc(hidden)]
    pub fn set_stream_limits(&self, max_per_channel: usize, max_per_host: usize) {
        let mut tracker = self
            .streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tracker.max_per_channel = max_per_channel;
        tracker.max_per_host = max_per_host;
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

    /// The channel activity refresh interval.
    #[must_use]
    pub fn touch_interval(&self) -> Duration {
        *self
            .touch_interval
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Enables or disables the relay, for tests of the disabled surface.
    #[doc(hidden)]
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.wake_all();
        }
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

    /// Wakes every local SSE stream watching `channel_id` for new ciphertext.
    pub fn wake_channel(&self, channel_id: &str) {
        let _ = self.wake.send(WakeSignal::Push(Arc::from(channel_id)));
    }

    /// Wakes every local SSE stream watching `channel_id` so it immediately
    /// re-verifies channel liveness and closes if the channel was deleted.
    pub fn wake_channel_revoked(&self, channel_id: &str) {
        let _ = self.wake.send(WakeSignal::Revoked(Arc::from(channel_id)));
    }

    /// Wakes every local SSE stream so it rechecks its backlog or state.
    pub fn wake_all(&self) {
        let _ = self.wake.send(WakeSignal::All);
    }

    /// Subscribes to the local wake fanout.
    #[must_use]
    pub fn subscribe_wake(&self) -> tokio::sync::broadcast::Receiver<WakeSignal> {
        self.wake.subscribe()
    }

    /// Signals every open SSE stream that this Host is shutting down.
    pub fn notify_shutdown(&self) {
        let _ = self.shutdown.send_replace(true);
        self.wake_all();
    }

    /// Subscribes to the Push Relay shutdown signal.
    #[must_use]
    pub fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// Returns whether this Push Relay has entered shutdown.
    #[must_use]
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// Returns whether the channel is currently over its push budget without
    /// inserting a bucket or consuming quota.
    #[must_use]
    pub fn is_push_rate_limited(&self, channel_id: &str) -> bool {
        let (limit, window) = *self
            .rate_limit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if limit == 0 {
            return true;
        }
        let now = Instant::now();
        let cutoff = now.checked_sub(window).unwrap_or(now);
        let rate = self
            .rate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entries) = rate.get(channel_id) else {
            return false;
        };
        entries.iter().filter(|at| **at > cutoff).count() >= limit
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
        let cutoff = now.checked_sub(window).unwrap_or(now);
        let mut rate = self
            .rate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if rate.len() >= RATE_BUCKETS && !rate.contains_key(channel_id) {
            rate.retain(|_, entries| entries.back().is_some_and(|at| *at > cutoff));
            if rate.len() >= RATE_BUCKETS
                && let Some(oldest_key) = rate
                    .iter()
                    .min_by_key(|(_, entries)| entries.back().copied())
                    .map(|(key, _)| key.clone())
            {
                rate.remove(&oldest_key);
            }
        }
        let entries = rate.entry(channel_id.to_owned()).or_default();
        while entries.front().is_some_and(|at| *at <= cutoff) {
            entries.pop_front();
        }
        if entries.len() >= limit {
            return false;
        }
        entries.push_back(now);
        true
    }

    /// Atomically reserves one SSE stream slot across this Host and every
    /// named channel, returning an RAII guard that releases it on drop.
    pub fn try_acquire_stream(
        &self,
        channel_ids: Vec<String>,
    ) -> Result<StreamGuard, StreamLimitError> {
        if self.is_shutting_down() {
            return Err(StreamLimitError::ShuttingDown);
        }
        let mut unique_ids = Vec::with_capacity(channel_ids.len());
        for channel_id in channel_ids {
            if !unique_ids.contains(&channel_id) {
                unique_ids.push(channel_id);
            }
        }
        let mut tracker = self
            .streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_shutting_down() {
            return Err(StreamLimitError::ShuttingDown);
        }
        if tracker.total >= tracker.max_per_host {
            return Err(StreamLimitError::HostLimit);
        }
        for channel_id in &unique_ids {
            let count = tracker.per_channel.get(channel_id).copied().unwrap_or(0);
            if count >= tracker.max_per_channel {
                return Err(StreamLimitError::PerChannelLimit);
            }
        }
        tracker.total += 1;
        for channel_id in &unique_ids {
            *tracker.per_channel.entry(channel_id.clone()).or_insert(0) += 1;
        }
        neha_telemetry::metrics::install().push_relay_streams(tracker.total as u64);
        Ok(StreamGuard {
            streams: Arc::clone(&self.streams),
            channel_ids: unique_ids,
        })
    }

    /// The number of SSE streams this Host currently holds.
    #[must_use]
    pub fn active_streams(&self) -> u64 {
        self.streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .total as u64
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

    #[test]
    fn stream_limits_release_on_drop_and_targeted_wakes_route_by_channel() {
        let relay = PushRelay::for_test();
        relay.set_stream_limits(2, 3);
        let mut wake = relay.subscribe_wake();

        let guard_a1 = relay
            .try_acquire_stream(vec!["chan-a".to_owned()])
            .expect("first stream on chan-a");
        let guard_a2 = relay
            .try_acquire_stream(vec!["chan-a".to_owned()])
            .expect("second stream on chan-a");
        assert_eq!(relay.active_streams(), 2);
        assert_eq!(
            relay.try_acquire_stream(vec!["chan-a".to_owned()]).err(),
            Some(StreamLimitError::PerChannelLimit)
        );

        let guard_b = relay
            .try_acquire_stream(vec!["chan-b".to_owned()])
            .expect("third stream on chan-b");
        assert_eq!(relay.active_streams(), 3);
        assert_eq!(
            relay.try_acquire_stream(vec!["chan-c".to_owned()]).err(),
            Some(StreamLimitError::HostLimit)
        );

        drop(guard_a1);
        assert_eq!(relay.active_streams(), 2);
        let guard_a3 = relay
            .try_acquire_stream(vec!["chan-a".to_owned()])
            .expect("chan-a slot released on drop");
        assert_eq!(relay.active_streams(), 3);

        drop(guard_a2);
        drop(guard_a3);
        drop(guard_b);
        assert_eq!(relay.active_streams(), 0);
        assert!(
            relay.streams.lock().unwrap().per_channel.is_empty(),
            "zero-count channel entries are cleaned up on drop"
        );

        relay.wake_channel("chan-a");
        assert_eq!(
            wake.try_recv().unwrap(),
            WakeSignal::Push(Arc::from("chan-a"))
        );
        relay.wake_channel_revoked("chan-a");
        assert_eq!(
            wake.try_recv().unwrap(),
            WakeSignal::Revoked(Arc::from("chan-a"))
        );
        relay.wake_all();
        assert_eq!(wake.try_recv().unwrap(), WakeSignal::All);

        relay.notify_shutdown();
        assert!(relay.is_shutting_down());
        assert_eq!(
            relay.try_acquire_stream(vec!["chan-a".to_owned()]).err(),
            Some(StreamLimitError::ShuttingDown)
        );
    }

    #[test]
    fn rate_limiter_precheck_is_read_only_and_evicts_only_the_oldest_bucket() {
        let relay = PushRelay::for_test();
        relay.set_rate_limit(1, Duration::from_secs(60));

        assert!(!relay.is_push_rate_limited("unknown-channel"));
        assert!(
            relay.rate.lock().unwrap().is_empty(),
            "precheck must not allocate a bucket"
        );

        assert!(relay.allow_push("victim"));
        assert!(relay.is_push_rate_limited("victim"));
        for index in 0..(RATE_BUCKETS - 1) {
            assert!(relay.allow_push(&format!("ch-{index}")));
        }
        assert_eq!(relay.rate.lock().unwrap().len(), RATE_BUCKETS);

        // One more distinct channel evicts only the single oldest bucket
        // instead of clearing the whole table.
        assert!(relay.allow_push("overflow-channel"));
        assert_eq!(relay.rate.lock().unwrap().len(), RATE_BUCKETS);
        assert!(
            relay.is_push_rate_limited("overflow-channel"),
            "fresh channel remains rate-limited"
        );
        assert!(
            relay.is_push_rate_limited(&format!("ch-{}", RATE_BUCKETS - 2)),
            "other active channels keep their buckets"
        );
    }
}
