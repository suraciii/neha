//! The WeChat iLink Bot protocol.
//!
//! [`WeixinClient`] speaks the protocol: QR login, long polling, message send,
//! typing state, and encrypted media through the WeChat CDN. Every request
//! target is checked against the WeChat host allowlist, and the client never
//! follows a redirect.

pub mod crypto;

pub(crate) mod client;
pub(crate) mod policy;
pub(crate) mod protocol;

#[cfg(test)]
mod tests;

pub use client::{WeixinClient, WeixinConfig};

/// The fixed iLink Bot API entry point.
pub const DEFAULT_API_BASE: &str = "https://ilinkai.weixin.qq.com";

/// The fixed WeChat CDN entry point for encrypted media.
pub const DEFAULT_CDN_BASE: &str = "https://novac2c.cdn.weixin.qq.com/c2c";

/// The largest media item the channel accepts or sends, in bytes.
pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
