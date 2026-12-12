//! The WeChat (ClawBot) channel: the iLink Bot protocol.
//!
//! This crate owns one capability: speaking WeChat's iLink Bot API. It defines
//! the channel-neutral types a caller hands to and receives from a channel, an
//! AES-128-ECB media codec, Markdown-to-text pagination, and an HTTP client
//! whose every outbound request is checked against the WeChat host allowlist.
//! It depends on no Neha runtime, Space, or Record type.

#![forbid(unsafe_code)]

pub mod format;
pub mod types;
pub mod weixin;

pub use types::{
    ChannelError, DownloadedMedia, InboundMedia, InboundMessage, MediaKind, OutboundMedia,
    QrChallenge, QrStatus, Updates, WeixinCredentials,
};

use serde::{Deserialize, Serialize};

/// The external chat protocols this workspace can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelKind {
    /// WeChat through the iLink Bot API (ClawBot).
    Weixin,
}

impl ChannelKind {
    /// Returns the stable value stored in channel records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weixin => "weixin",
        }
    }

    /// Parses a stored channel kind.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "weixin" => Some(Self::Weixin),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weixin_kind_round_trips_through_its_wire_value() {
        assert_eq!(ChannelKind::Weixin.as_str(), "weixin");
        assert_eq!(ChannelKind::parse("weixin"), Some(ChannelKind::Weixin));
        assert_eq!(ChannelKind::parse("Weixin"), None);
        assert_eq!(ChannelKind::parse("telegram"), None);
    }
}
