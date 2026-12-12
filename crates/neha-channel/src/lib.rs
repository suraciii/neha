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

    /// Returns what this channel can carry today.
    pub const fn capabilities(self) -> ChannelCapabilities {
        match self {
            Self::Weixin => ChannelCapabilities {
                text: true,
                image: true,
                voice: true,
                file: true,
                video: true,
                typing: true,
                // WeChat delivers a proactive reply within 24 hours of the
                // message it answers; later replies need a new inbound message.
                proactive_window_secs: Some(24 * 60 * 60),
            },
        }
    }
}

/// The message kinds and delivery features a channel supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelCapabilities {
    /// Whether the channel carries text.
    pub text: bool,
    /// Whether the channel carries images.
    pub image: bool,
    /// Whether the channel carries voice recordings.
    pub voice: bool,
    /// Whether the channel carries arbitrary files.
    pub file: bool,
    /// Whether the channel carries video clips.
    pub video: bool,
    /// Whether the channel exposes a typing indicator.
    pub typing: bool,
    /// How long after an inbound message a proactive reply may be delivered.
    pub proactive_window_secs: Option<u64>,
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

    #[test]
    fn the_weixin_capabilities_cover_every_supported_kind() {
        let capabilities = ChannelKind::Weixin.capabilities();
        assert!(capabilities.text);
        assert!(capabilities.image);
        assert!(capabilities.voice);
        assert!(capabilities.file);
        assert!(capabilities.video);
        assert!(capabilities.typing);
        assert_eq!(capabilities.proactive_window_secs, Some(24 * 60 * 60));
    }
}
