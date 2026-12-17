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
    /// The channel kind: `weixin`.
    pub kind: String,
    /// Whether this Space holds a connection for the signed-in User.
    pub connected: bool,
    /// `active`, `paused`, `reauth_required`, or `disabled`.
    pub status: String,
    /// `smart` or `wechat_only`.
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
    /// Whether a proactive message may still reach WeChat.
    pub proactive_window_active: bool,
    /// When the User last wrote from WeChat, in Unix microseconds.
    pub last_inbound_at: Option<i64>,
    /// The last failure the Space recorded, when it has one.
    pub last_error: Option<String>,
}

/// The channel list the Settings page reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelsResponse {
    /// Whether the operator allows the channel in this deployment.
    pub enabled: bool,
    /// The signed-in User's connections.
    pub channels: Vec<ChannelSummary>,
}

/// One QR login the Settings page displays.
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

/// The state of one QR login.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "channel.ts")]
pub struct ChannelAuthPoll {
    /// `wait`, `scanned`, `confirmed`, or `expired`.
    pub status: String,
    /// The stored connection once confirmed.
    pub connection: Option<ChannelSummary>,
}
