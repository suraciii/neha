//! External chat channels: the WeChat (ClawBot) delivery layer.
//!
//! A channel is a delivery surface beside the browser Client and the CLI: it
//! carries Messages, Files, Waiting cards, and proactive results between one
//! User's Chat and an external messaging account. The iLink protocol client
//! lives in `neha-channel`; this module owns the Space-side state, the inbound
//! command routing, and the outbound delivery matrix.
//!
//! The protocol never enters the Record: two auxiliary tables hold the
//! connection and the Run origins, so replay and the hot-state manifest stay
//! unchanged. The bot token is a Space secret, sealed like every other
//! auxiliary credential.

pub mod api;
pub mod http;
pub mod inbound;
pub mod offline;
pub mod outbound;
pub mod service;

pub use service::{ChannelConnection, ChannelStatus, Channels};

use neha::id::Id;

/// The `channel_kind` value of the WeChat (ClawBot) channel.
pub const WEIXIN: &str = "weixin";
/// The default synchronous mode: deliver what needs a phone and stay quiet
/// while the desktop is present.
pub const SYNC_SMART: &str = "smart";
/// Deliver only runs the external channel started.
pub const SYNC_WECHAT_ONLY: &str = "wechat_only";
/// The connection is polling and may deliver.
pub const STATUS_ACTIVE: &str = "active";
/// A `-14` or an HTTP 401 retired the token; the User must scan again.
pub const STATUS_REAUTH_REQUIRED: &str = "reauth_required";
/// A temporary pause, such as a rate limit. A pause never needs a new scan.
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
/// How long one Pod's poller lease lasts; renewed three times per lease.
pub const POLLER_LEASE_US: i64 = 20 * 1_000_000;
/// How often an active run reports WeChat's typing indicator.
pub const TYPING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);
/// One QR auth session survives this long in process memory.
pub const AUTH_TTL_US: i64 = 5 * 60 * 1_000_000;
/// The same lifetime in seconds, which is the unit the API reports.
pub const AUTH_TTL_SECONDS: i64 = AUTH_TTL_US / 1_000_000;
/// The most QR sessions one User may hold at once; a new scan replaces the
/// oldest beyond this bound.
pub const MAX_PENDING_AUTH_PER_USER: usize = 3;

/// Returns the current time in the unit every channel timestamp uses.
pub fn now_micros() -> i64 {
    neha::time::Timestamp::now().as_microseconds()
}

/// Returns the sealed-secret row name of one connection's bot token.
pub fn secret_name(connection: Id) -> String {
    format!("channel:{WEIXIN}:{connection}:bot_token")
}

/// Returns whether the operator allows the WeChat channel.
///
/// The default is on: a Hosted Deployment that must not let tenants bind
/// WeChat sets `NEHA_CHANNEL_WEIXIN_ENABLED=0`, and the API then reports the
/// channel as unavailable instead of opening a socket.
pub fn enabled_from_env() -> bool {
    match std::env::var("NEHA_CHANNEL_WEIXIN_ENABLED") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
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
    /// The absolute CDN URL to download.
    pub url: String,
    /// The AES-128 key needed to open the download, when the item is encrypted.
    pub key: Option<[u8; 16]>,
    /// The declared plaintext size, when the protocol carries one.
    pub size: Option<u64>,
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
}
