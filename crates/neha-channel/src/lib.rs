//! External chat channel protocol clients: WeChat (ClawBot) and Telegram.
//!
//! This crate owns speaking external messaging protocols (WeChat's iLink Bot
//! API and Telegram's Bot API). It defines channel-neutral types a caller
//! hands to and receives from a channel, an AES-128-ECB media codec,
//! Markdown-to-text pagination, a pure-Rust multipart builder, and HTTP
//! clients whose every outbound request is checked against each protocol's
//! strict host allowlist. It depends on no Neha runtime, Space, or Record type.

#![forbid(unsafe_code)]

pub mod format;
pub mod telegram;
pub mod types;
pub mod weixin;

pub use types::{
    ChannelError, DownloadedMedia, InboundCallback, InboundMedia, InboundMessage, MediaKind,
    OutboundMedia, QrChallenge, QrStatus, Updates, WeixinCredentials,
};

use serde::{Deserialize, Serialize};

/// The external chat protocols this workspace can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelKind {
    /// WeChat through the iLink Bot API (ClawBot).
    Weixin,
    /// Telegram through the Bot API (`getUpdates` long polling).
    Telegram,
}

impl ChannelKind {
    /// Returns the stable value stored in channel records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weixin => "weixin",
            Self::Telegram => "telegram",
        }
    }

    /// Parses a stored channel kind.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "weixin" => Some(Self::Weixin),
            "telegram" => Some(Self::Telegram),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_kinds_round_trip_through_their_wire_values() {
        assert_eq!(ChannelKind::Weixin.as_str(), "weixin");
        assert_eq!(ChannelKind::parse("weixin"), Some(ChannelKind::Weixin));
        assert_eq!(ChannelKind::Telegram.as_str(), "telegram");
        assert_eq!(ChannelKind::parse("telegram"), Some(ChannelKind::Telegram));
        assert_eq!(ChannelKind::parse("Weixin"), None);
        assert_eq!(ChannelKind::parse("Telegram"), None);
        assert_eq!(ChannelKind::parse("slack"), None);
    }
}
