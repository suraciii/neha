//! Shared channel vocabulary used by the record storage seam.

use neha::id::Id;

/// The `channel_kind` value of the WeChat (ClawBot) channel.
pub const WEIXIN: &str = "weixin";

/// The `channel_kind` value of the Telegram Bot API channel.
pub const TELEGRAM: &str = "telegram";

/// Returns the stable auxiliary-secret name holding one connection's bot token.
///
/// WeChat connections keep `channel:weixin:{id}:bot_token` for backward
/// compatibility with existing databases; Telegram uses
/// `channel:telegram:{id}:bot_token`.
#[must_use]
pub fn secret_name_for(kind: &str, connection: Id) -> String {
    format!("channel:{kind}:{connection}:bot_token")
}

/// Returns the stable auxiliary-secret name holding one WeChat connection's bot
/// token.
#[must_use]
pub fn secret_name(connection: Id) -> String {
    secret_name_for(WEIXIN, connection)
}
