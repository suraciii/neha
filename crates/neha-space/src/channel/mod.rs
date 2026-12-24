//! External chat channels: WeChat (ClawBot) and Telegram delivery layers.
//!
//! A channel is a delivery surface beside the browser Client and the CLI: it
//! carries Messages, Files, Waiting cards, and proactive results between one
//! User's Chat and an external messaging account. The protocol clients live in
//! `neha-channel`; this module owns the Space-side state, while the app-tier
//! command handlers drive inbound routing and outbound delivery.
//!
//! The protocol never enters the Record: auxiliary tables hold the connection
//! and the Run origins, so replay and the hot-state manifest stay unchanged.
//! The bot token is a Space secret, sealed like every other auxiliary
//! credential.

pub mod api;
pub(crate) mod batch;
pub(crate) mod copy;
pub mod http;
pub mod offline;
pub mod service;

pub use service::{ChannelConnection, ChannelStatus, Channels, DeliveredCard, DeliveredCardKind};

use neha::id::Id;

/// Collapses whitespace in one Card or summary line.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncates one collapsed field to `limit` characters.
pub(crate) fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns one collapsed field capped at `limit` characters, or `None` when
/// the field is empty.
pub(crate) fn short_field(text: &str, limit: usize) -> Option<String> {
    let collapsed = one_line(text);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_chars(&collapsed, limit))
    }
}

pub use neha_record::channel::{TELEGRAM, WEIXIN, secret_name, secret_name_for};

/// The default synchronous mode: deliver what needs a phone and stay quiet
/// while the desktop is present.
pub const SYNC_SMART: &str = "smart";
/// Deliver only runs the external channel started (generic spelling).
pub const SYNC_CHANNEL_ONLY: &str = "channel_only";
/// Legacy WeChat spelling of [`SYNC_CHANNEL_ONLY`], preserved for backward
/// compatibility with existing WeChat connections and clients.
pub const SYNC_WECHAT_ONLY: &str = "wechat_only";
/// The connection is polling and may deliver.
pub const STATUS_ACTIVE: &str = "active";
/// A `-14` or an HTTP 401 retired the token; the User must re-authorize.
pub const STATUS_REAUTH_REQUIRED: &str = "reauth_required";
/// A temporary pause, such as a rate limit. A pause never needs a new auth.
pub const STATUS_PAUSED: &str = "paused";
/// How long one rate-limited connection pauses before retrying.
pub const RATE_LIMIT_PAUSE_US: i64 = 60 * 1_000_000;
/// The connection was ended by its User or a lifecycle cleanup.
pub const STATUS_DISABLED: &str = "disabled";

/// Every channel timestamp is Unix microseconds, like the Space's other
/// auxiliary tables.
pub const PROACTIVE_WINDOW_US: i64 = 24 * 60 * 60 * 1_000_000;
/// A desktop Run longer than this reaches the phone when the desktop left.
pub const LONG_RUN_US: i64 = 120 * 1_000_000;
/// How often the manager reconciles the connection set with the database.
pub const RECONCILE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// The manager's reconcile interval for this process.
///
/// Production always uses [`RECONCILE_INTERVAL`]. A test process may shorten
/// it so a takeover does not have to wait out the production poll cadence.
#[must_use]
pub fn reconcile_interval() -> std::time::Duration {
    #[cfg(any(test, feature = "test-support"))]
    {
        let micros = TEST_RECONCILE_INTERVAL_MICROS.load(std::sync::atomic::Ordering::Relaxed);
        if micros > 0 {
            return std::time::Duration::from_micros(micros);
        }
    }
    RECONCILE_INTERVAL
}

#[cfg(any(test, feature = "test-support"))]
static TEST_RECONCILE_INTERVAL_MICROS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Shortens the manager's reconcile interval for the tests in this process.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn set_reconcile_interval_for_test(interval: std::time::Duration) {
    let micros = u64::try_from(interval.as_micros()).unwrap_or(u64::MAX);
    TEST_RECONCILE_INTERVAL_MICROS.store(micros, std::sync::atomic::Ordering::Relaxed);
}

/// Shortens the blocking-card batch window for tests in this process;
/// `Duration::ZERO` restores the production four-second window.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn set_waiting_batch_window_for_test(interval: std::time::Duration) {
    batch::set_waiting_batch_window_for_test(interval);
}
/// How long one Pod's poller lease lasts; renewed three times per lease.
pub const POLLER_LEASE_US: i64 = 20 * 1_000_000;
/// How often an active run reports WeChat's typing indicator.
pub const TYPING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);
/// How often an active run refreshes Telegram's typing indicator (expires at 5s).
pub const TELEGRAM_TYPING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);
/// One auth/pairing session survives this long in process memory.
pub const AUTH_TTL_US: i64 = 5 * 60 * 1_000_000;
/// The same lifetime in seconds, which is the unit the API reports.
pub const AUTH_TTL_SECONDS: i64 = AUTH_TTL_US / 1_000_000;
const _: () = assert!(AUTH_TTL_SECONDS * 1_000_000 == AUTH_TTL_US);
/// The most pending auth sessions one User may hold at once; a new session
/// replaces the oldest beyond this bound.
pub const MAX_PENDING_AUTH_PER_USER: usize = 3;

/// Returns the current time in the unit every channel timestamp uses.
pub fn now_micros() -> i64 {
    neha::time::Timestamp::now().as_microseconds()
}

/// One external media item a poller forwards to the Space.
///
/// The Space downloads the bytes itself: the poller holds no File store, and
/// the bytes stay behind the Space's egress policy.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InboundFile {
    /// `image`, `voice`, `file`, or `video`.
    pub kind: String,
    /// The original File name, when the protocol carries one.
    pub name: Option<String>,
    /// The absolute CDN URL or `tg-file:<file_id>` handle to download.
    pub url: String,
    /// The AES-128 key needed to open the download, when the item is encrypted.
    pub key: Option<[u8; 16]>,
    /// The declared plaintext size, when the protocol carries one.
    pub size: Option<u64>,
    /// The audio or voice clip duration in seconds, when the protocol reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
}

/// One interactive button press a poller forwards to the Space.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ChannelCallback {
    /// The protocol's callback identifier to acknowledge promptly.
    pub callback_query_id: String,
    /// The compact payload embedded on the pressed button.
    pub data: String,
    /// The external message identifier whose markup can be edited in place.
    pub external_message_id: String,
}

/// One inbound message a poller delivers to the Space that owns its connection.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ChannelInbound {
    /// The connection that received the message.
    pub connection: Id,
    /// The sender identity the protocol reported.
    pub sender_id: String,
    /// The protocol's stable identifier for this message.
    pub message_id: String,
    /// The text, or the voice transcript when the message is voice.
    pub text: Option<String>,
    /// The attached media, downloaded by the Space.
    #[serde(default)]
    pub files: Vec<InboundFile>,
    /// The text of the message this one quotes.
    pub quoted_text: Option<String>,
    /// The conversation context the reply must carry.
    pub context_token: String,
    /// When the sender sent the message, in Unix milliseconds.
    pub received_at_ms: i64,
    /// An interactive button press payload, when this inbound came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback: Option<ChannelCallback>,
    /// The sender's reported BCP-47 language tag (e.g. Telegram `language_code`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_code: Option<String>,
}
