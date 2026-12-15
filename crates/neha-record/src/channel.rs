//! Shared channel vocabulary used by the record storage seam.

use neha::id::Id;

/// The `channel_kind` value of the WeChat (ClawBot) channel.
pub const WEIXIN: &str = "weixin";

/// Returns the stable auxiliary-secret name holding one connection's bot token.
#[must_use]
pub fn secret_name(connection: Id) -> String {
    format!("channel:{WEIXIN}:{connection}:bot_token")
}
