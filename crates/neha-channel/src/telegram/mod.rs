//! The Telegram Bot API channel (`getUpdates` long polling).
//!
//! [`TelegramClient`] speaks Telegram's Bot API purely outbound: `getMe`,
//! `deleteWebhook`, `setMyCommands`, `getUpdates`, `sendMessage`,
//! `editMessageText`, `answerCallbackQuery`, `sendChatAction`, media upload
//! (`sendPhoto`/`sendVideo`/`sendAudio`/`sendDocument`), and `getFile`
//! download. Every request target is checked against the strict
//! `https://api.telegram.org` allowlist, redirects are disabled, and the bot
//! token never enters any `Debug` output, log, or error string.

pub(crate) mod client;
pub(crate) mod multipart;
pub(crate) mod policy;
pub(crate) mod protocol;

#[cfg(test)]
mod tests;

pub use client::{
    InlineButton, InlineKeyboard, MediaGroupBuffer, TelegramBotInfo, TelegramClient,
    TelegramConfig, TelegramUpdate, parse_file_url,
};

/// The fixed Telegram Bot API entry point.
pub const DEFAULT_API_BASE: &str = "https://api.telegram.org";

/// The largest media upload Telegram's Bot API accepts (50 MiB).
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

/// The largest media file Telegram's Bot API `getFile` lets a bot download (20 MiB).
pub const MAX_DOWNLOAD_BYTES: usize = 20 * 1024 * 1024;

/// The maximum number of files merged from one Telegram `media_group_id`.
pub const MAX_MEDIA_GROUP_FILES: usize = 10;

/// The URL prefix used inside [`crate::InboundMedia::url`] to identify a
/// Telegram `file_id` that must be resolved via `getFile`.
pub const TELEGRAM_FILE_URL_PREFIX: &str = "tg-file:";
