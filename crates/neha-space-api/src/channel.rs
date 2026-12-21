//! The HTTP bodies of a Space's external chat channel management routes.
//!
//! The Shape is generated into the client's `channel.ts`; the browser and the
//! CLI read these types. No token or context token crosses this boundary.

use neha::id::Id;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One connection as the client reads it. The token and the context token
/// never leave the Space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelSummary {
    /// The channel kind: `weixin` or `telegram`.
    pub kind: String,
    /// Whether this Space holds a connection for the signed-in User.
    pub connected: bool,
    /// `active`, `paused`, `reauth_required`, or `disabled`.
    pub status: String,
    /// `smart`, `channel_only`, or the legacy WeChat alias `wechat_only`.
    pub sync_mode: String,
    /// The Bot the connection currently posts to, when one is available:
    /// the explicit target while the User can still use it, otherwise the
    /// User's Primary Bot.
    pub target_bot_id: Option<Id>,
    /// The current target Bot's name, when it still exists.
    pub target_bot_name: Option<String>,
    /// Whether the connection currently follows the User's Primary Bot.
    #[serde(default)]
    pub target_follows_primary: bool,
    /// Whether a proactive message may still reach this channel.
    pub proactive_window_active: bool,
    /// When the User last wrote from this channel, in Unix microseconds.
    pub last_inbound_at: Option<i64>,
    /// The last failure the Space recorded, when it has one.
    pub last_error: Option<String>,
    /// The public external bot username (for example a Telegram `@username`),
    /// when the channel exposes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_bot_username: Option<String>,
}

/// The channel list the Settings page reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelsResponse {
    /// Whether the operator allows at least one external channel in this
    /// deployment.
    pub enabled: bool,
    /// The external channel kinds enabled by the operator (`weixin`, `telegram`).
    /// Absent from a Space built before multi-channel support existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled_kinds: Option<Vec<String>>,
    /// The signed-in User's connections.
    pub channels: Vec<ChannelSummary>,
}

/// One WeChat QR login the Settings page displays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelAuthStarted {
    /// The login to poll.
    pub auth_id: Id,
    /// The QR content to render.
    pub qrcode_content: String,
    /// How long the QR stays valid, in seconds.
    pub expires_in: i64,
}

/// One Telegram pairing session the Settings page displays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct TelegramAuthStarted {
    /// The pairing session to poll.
    pub auth_id: Id,
    /// The verified Telegram bot's `@username` (without leading `@`).
    pub bot_username: String,
    /// One-click pairing link `https://t.me/<username>?start=<code>`.
    pub deep_link: String,
    /// The one-time pairing code inside the deep link.
    pub pairing_code: String,
    /// How long the pairing stays valid, in seconds.
    pub expires_in: i64,
}

/// The state of one channel login or pairing session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelAuthPoll {
    /// `wait`, `scanned`, `confirmed`, or `expired`.
    pub status: String,
    /// The stored connection once confirmed.
    pub connection: Option<ChannelSummary>,
}
