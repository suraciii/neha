//! The Telegram Bot API HTTP client and media-group aggregator.
//!
//! Every request checks the strict `api.telegram.org` host allowlist, disables
//! redirects, and ensures the bot token never appears in any `Debug` output or
//! `ChannelError` string.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::multipart::MultipartForm;
use super::policy;
use super::protocol::{
    AnswerCallbackQueryRequest, ApiResponse, BotCommand, DeleteWebhookRequest,
    EditMessageTextRequest, GetFileRequest, GetUpdatesRequest, InlineKeyboardButton,
    InlineKeyboardMarkup, SendChatActionRequest, SendMessageRequest, SetMyCommandsRequest,
    WireBotUser, WireFile, WireMessage, WireSentMessage, WireUpdate,
};
use super::{
    DEFAULT_API_BASE, MAX_DOWNLOAD_BYTES, MAX_MEDIA_GROUP_FILES, MAX_UPLOAD_BYTES,
    TELEGRAM_FILE_URL_PREFIX,
};
use crate::types::{
    ChannelError, DownloadedMedia, InboundCallback, InboundMedia, InboundMessage, MediaKind,
    OutboundMedia,
};

/// Timeout for ordinary Bot API calls (`getMe`, `sendMessage`, `editMessageText`, etc.).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout for media upload/download calls.
const MEDIA_TIMEOUT: Duration = Duration::from_secs(60);

/// Slack added to Telegram's server-side `getUpdates` long-poll timeout.
const LONGPOLL_SLACK: Duration = Duration::from_secs(15);

/// Configuration for one [`TelegramClient`].
#[derive(Clone)]
pub struct TelegramConfig {
    /// The API base URL; `None` uses [`DEFAULT_API_BASE`].
    pub api_base: Option<String>,
    /// The Bot API token issued by `@BotFather`.
    pub bot_token: String,
}

impl fmt::Debug for TelegramConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TelegramConfig")
            .field("api_base", &self.api_base)
            .field("bot_token", &"<redacted>")
            .finish()
    }
}

/// Verified Telegram bot metadata returned by `getMe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelegramBotInfo {
    /// Numeric Telegram bot user ID.
    pub id: i64,
    /// Public `@username` without a leading `@`.
    pub username: String,
    /// Display name configured in `@BotFather`.
    pub first_name: String,
}

/// One Inline Keyboard button attached to a Telegram message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineButton {
    /// Button caption shown to the User.
    pub text: String,
    /// Compact `callback_data` (`<= 64` bytes) sent back on press.
    pub callback_data: Option<String>,
    /// Optional HTTPS URL opened in the browser when pressed.
    pub url: Option<String>,
}

impl InlineButton {
    /// Builds a callback button.
    pub fn callback(text: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            callback_data: Some(data.into()),
            url: None,
        }
    }

    /// Builds a URL button.
    pub fn url(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            callback_data: None,
            url: Some(url.into()),
        }
    }
}

/// An Inline Keyboard attached to a Telegram message.
///
/// An empty `rows` vector explicitly clears existing buttons when passed to
/// [`TelegramClient::edit_message_text`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineKeyboard {
    /// Button rows from top to bottom.
    pub rows: Vec<Vec<InlineButton>>,
}

impl InlineKeyboard {
    /// Returns an empty keyboard, used to clear buttons in place.
    pub fn empty() -> Self {
        Self { rows: Vec::new() }
    }

    fn to_wire(&self) -> InlineKeyboardMarkup {
        InlineKeyboardMarkup {
            inline_keyboard: self
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|button| InlineKeyboardButton {
                            text: button.text.clone(),
                            callback_data: button.callback_data.clone(),
                            url: button.url.clone(),
                        })
                        .collect()
                })
                .collect(),
        }
    }
}

/// One normalized private-chat update received from Telegram `getUpdates`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelegramUpdate {
    /// Monotonic Telegram `update_id`.
    pub update_id: i64,
    /// Private chat ID (equal to the sender's user ID in 1:1 chats).
    pub chat_id: i64,
    /// Optional `media_group_id` when this update belongs to a multi-media album.
    pub media_group_id: Option<String>,
    /// Channel-neutral message payload (or `None` when filtered out as non-private/bot/empty).
    pub message: Option<InboundMessage>,
}

/// Extracts the Telegram `file_id` from an [`InboundMedia::url`].
pub fn parse_file_url(url: &str) -> Option<&str> {
    url.strip_prefix(TELEGRAM_FILE_URL_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Pure, deterministic buffer that merges Telegram album items sharing a
/// `(chat_id, media_group_id)` within a short collection window.
///
/// Callers pass timestamps in milliseconds so unit tests exercise every
/// boundary without wall-clock sleeps.
#[derive(Default)]
pub struct MediaGroupBuffer {
    groups: BTreeMap<(i64, String), PendingGroup>,
}

struct PendingGroup {
    opened_at_ms: u64,
    message: InboundMessage,
}

impl MediaGroupBuffer {
    /// Inserts one update that carries a `media_group_id`.
    ///
    /// Returns `Some(merged)` immediately if the group reached
    /// [`MAX_MEDIA_GROUP_FILES`], otherwise buffers it until [`Self::flush_due`]
    /// or [`Self::drain_all`].
    pub fn push(
        &mut self,
        chat_id: i64,
        group_id: String,
        mut message: InboundMessage,
        now_ms: u64,
    ) -> Option<InboundMessage> {
        let key = (chat_id, group_id);
        let entry = self
            .groups
            .entry(key.clone())
            .or_insert_with(|| PendingGroup {
                opened_at_ms: now_ms,
                message: InboundMessage {
                    external_message_id: message.external_message_id.clone(),
                    sender_id: message.sender_id.clone(),
                    context_token: message.context_token.clone(),
                    text: None,
                    files: Vec::new(),
                    quoted_text: None,
                    received_at_ms: message.received_at_ms,
                    callback: None,
                    language_code: message.language_code.clone(),
                },
            });
        if entry.message.text.is_none() {
            entry.message.text = message.text.take();
        }
        if entry.message.quoted_text.is_none() {
            entry.message.quoted_text = message.quoted_text.take();
        }
        if entry.message.language_code.is_none() {
            entry.message.language_code = message.language_code.take();
        }
        let remaining = MAX_MEDIA_GROUP_FILES.saturating_sub(entry.message.files.len());
        entry
            .message
            .files
            .extend(message.files.into_iter().take(remaining));
        if entry.message.files.len() >= MAX_MEDIA_GROUP_FILES {
            self.groups.remove(&key).map(|group| group.message)
        } else {
            None
        }
    }

    /// Removes and returns every buffered group whose `window_ms` has elapsed.
    pub fn flush_due(&mut self, now_ms: u64, window_ms: u64) -> Vec<InboundMessage> {
        let due_keys: Vec<(i64, String)> = self
            .groups
            .iter()
            .filter(|(_, group)| now_ms.saturating_sub(group.opened_at_ms) >= window_ms)
            .map(|(key, _)| key.clone())
            .collect();
        due_keys
            .into_iter()
            .filter_map(|key| self.groups.remove(&key).map(|group| group.message))
            .collect()
    }

    /// Removes and returns every buffered group regardless of deadline.
    pub fn drain_all(&mut self) -> Vec<InboundMessage> {
        let keys: Vec<(i64, String)> = self.groups.keys().cloned().collect();
        keys.into_iter()
            .filter_map(|key| self.groups.remove(&key).map(|group| group.message))
            .collect()
    }

    /// Returns whether any media group is currently waiting to flush.
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Returns the earliest timestamp among buffered groups, if any.
    pub fn earliest_opened_ms(&self) -> Option<u64> {
        self.groups.values().map(|group| group.opened_at_ms).min()
    }
}

/// The Telegram Bot API HTTP client.
#[derive(Clone)]
pub struct TelegramClient {
    http: reqwest::Client,
    api_base: Url,
    bot_token: String,
}

impl fmt::Debug for TelegramClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TelegramClient")
            .field("api_base", &self.api_base.as_str())
            .field("bot_token", &"<redacted>")
            .finish()
    }
}

impl TelegramClient {
    /// Builds a production client that allows only `https://api.telegram.org`.
    pub fn with_http(config: TelegramConfig, http: reqwest::Client) -> Result<Self, ChannelError> {
        Self::build(config, http, false)
    }

    /// Builds a client that also admits a loopback mock server for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_loopback(
        config: TelegramConfig,
        http: reqwest::Client,
    ) -> Result<Self, ChannelError> {
        Self::build(config, http, true)
    }

    fn build(
        config: TelegramConfig,
        http: reqwest::Client,
        allow_loopback: bool,
    ) -> Result<Self, ChannelError> {
        let token = config.bot_token.trim().to_owned();
        if token.is_empty()
            || token.contains(char::is_whitespace)
            || token.chars().any(char::is_control)
            || token.contains('/')
            || token.contains('?')
            || token.contains('#')
        {
            return Err(ChannelError::Config(
                "Telegram bot token is empty or malformed".to_owned(),
            ));
        }
        let raw_base = config.api_base.as_deref().unwrap_or(DEFAULT_API_BASE);
        let api_base = policy::check_base_url(raw_base, allow_loopback)
            .map_err(|error| ChannelError::Config(error.to_string()))?;
        Ok(Self {
            http,
            api_base,
            bot_token: token,
        })
    }

    fn method_url(&self, method: &str) -> String {
        format!(
            "{}/bot{}/{method}",
            self.api_base.as_str().trim_end_matches('/'),
            self.bot_token
        )
    }

    fn file_download_url(&self, file_path: &str) -> Result<String, ChannelError> {
        let valid = policy::check_file_path(file_path)
            .map_err(|error| ChannelError::Protocol(error.to_string()))?;
        Ok(format!(
            "{}/file/bot{}/{valid}",
            self.api_base.as_str().trim_end_matches('/'),
            self.bot_token
        ))
    }

    /// Validates the bot token and returns the bot's identity.
    pub async fn get_me(&self) -> Result<TelegramBotInfo, ChannelError> {
        let user: WireBotUser = self
            .post_json("getMe", &serde_json::json!({}), REQUEST_TIMEOUT)
            .await?;
        let username = user
            .username
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                ChannelError::Protocol("Telegram bot has no public username".to_owned())
            })?
            .to_owned();
        Ok(TelegramBotInfo {
            id: user.id,
            username,
            first_name: user.first_name,
        })
    }

    /// Clears any configured webhook so `getUpdates` long polling will not
    /// receive `409 Conflict`.
    pub async fn delete_webhook(&self, drop_pending_updates: bool) -> Result<(), ChannelError> {
        let _: bool = self
            .post_json(
                "deleteWebhook",
                &DeleteWebhookRequest {
                    drop_pending_updates,
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Registers the slash commands shown in Telegram's command menu.
    pub async fn set_my_commands(&self, commands: &[(&str, &str)]) -> Result<(), ChannelError> {
        let payload = SetMyCommandsRequest {
            commands: commands
                .iter()
                .map(|(command, description)| BotCommand {
                    command,
                    description,
                })
                .collect(),
        };
        let _: bool = self
            .post_json("setMyCommands", &payload, REQUEST_TIMEOUT)
            .await?;
        Ok(())
    }

    /// Long-polls Telegram for new updates and normalizes private-chat items.
    ///
    /// Non-private updates (groups, supergroups, channels) are kept with
    /// `message: None` so the caller can still advance `update_id` past them
    /// without routing them.
    pub async fn get_updates(
        &self,
        offset: Option<i64>,
        timeout_secs: u64,
        allowed_updates: &[&str],
    ) -> Result<Vec<TelegramUpdate>, ChannelError> {
        let request_timeout = Duration::from_secs(timeout_secs).saturating_add(LONGPOLL_SLACK);
        let raw: Vec<WireUpdate> = self
            .post_json(
                "getUpdates",
                &GetUpdatesRequest {
                    offset,
                    timeout: timeout_secs,
                    allowed_updates: allowed_updates.to_vec(),
                },
                request_timeout,
            )
            .await?;
        Ok(raw.into_iter().map(normalize_update).collect())
    }

    /// Sends one plain-text message, optionally with an Inline Keyboard, and
    /// returns Telegram's `message_id`.
    pub async fn send_message(
        &self,
        chat_id: &str,
        text: &str,
        reply_markup: Option<&InlineKeyboard>,
    ) -> Result<i64, ChannelError> {
        let sent: WireSentMessage = self
            .post_json(
                "sendMessage",
                &SendMessageRequest {
                    chat_id,
                    text,
                    reply_markup: reply_markup.map(InlineKeyboard::to_wire),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(sent.message_id)
    }

    /// Edits one message's text and optional Inline Keyboard in place.
    ///
    /// Telegram's `"message is not modified"` 400 error is treated as success
    /// so idempotent retries never fail.
    pub async fn edit_message_text(
        &self,
        chat_id: &str,
        message_id: i64,
        text: &str,
        reply_markup: Option<&InlineKeyboard>,
    ) -> Result<(), ChannelError> {
        let result: Result<serde_json::Value, ChannelError> = self
            .post_json_allow_not_modified(
                "editMessageText",
                &EditMessageTextRequest {
                    chat_id,
                    message_id,
                    text,
                    reply_markup: reply_markup.map(InlineKeyboard::to_wire),
                },
                REQUEST_TIMEOUT,
            )
            .await;
        result.map(|_| ())
    }

    /// Acknowledges an Inline Keyboard `callback_query` to dismiss Telegram's
    /// button loading spinner.
    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
    ) -> Result<(), ChannelError> {
        let _: bool = self
            .post_json(
                "answerCallbackQuery",
                &AnswerCallbackQueryRequest {
                    callback_query_id,
                    text,
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Sends a transient chat action such as `"typing"`.
    pub async fn send_chat_action(&self, chat_id: &str, action: &str) -> Result<(), ChannelError> {
        let _: bool = self
            .post_json(
                "sendChatAction",
                &SendChatActionRequest { chat_id, action },
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Uploads one media attachment using a pure-Rust `multipart/form-data`
    /// request and returns Telegram's `message_id`.
    pub async fn send_media(
        &self,
        chat_id: &str,
        media: &OutboundMedia,
        caption: Option<&str>,
    ) -> Result<i64, ChannelError> {
        if media.bytes.len() > MAX_UPLOAD_BYTES {
            return Err(ChannelError::TooLarge);
        }
        let (method, field_name) =
            media_upload_endpoint(media.kind, &media.media_type, media.bytes.len());
        let mut form = MultipartForm::new();
        form.text("chat_id", chat_id);
        if let Some(caption) = caption.map(str::trim).filter(|text| !text.is_empty()) {
            // Telegram captions cap at 1024 characters.
            let bounded: String = caption.chars().take(1024).collect();
            form.text("caption", &bounded);
        }
        form.file(field_name, &media.name, &media.media_type, &media.bytes);
        let (content_type, body) = form.finish();
        let url = self.method_url(method);
        let response = self
            .http
            .post(url)
            .timeout(MEDIA_TIMEOUT)
            .header(CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(sanitize_reqwest_error)?;
        let sent: WireSentMessage = decode_api_response(response, false).await?;
        Ok(sent.message_id)
    }

    /// Resolves a Telegram `file_id` via `getFile` and downloads its bytes.
    pub async fn download_file(
        &self,
        file_id: &str,
        kind: MediaKind,
        name: Option<String>,
        expected_size: Option<u64>,
    ) -> Result<DownloadedMedia, ChannelError> {
        if expected_size.is_some_and(|size| size > MAX_DOWNLOAD_BYTES as u64) {
            return Err(ChannelError::TooLarge);
        }
        let file: WireFile = self
            .post_json("getFile", &GetFileRequest { file_id }, REQUEST_TIMEOUT)
            .await?;
        if file
            .file_size
            .is_some_and(|size| size > MAX_DOWNLOAD_BYTES as u64)
        {
            return Err(ChannelError::TooLarge);
        }
        let file_path = file.file_path.as_deref().ok_or_else(|| {
            ChannelError::Protocol("Telegram getFile omitted file_path".to_owned())
        })?;
        let url = self.file_download_url(file_path)?;
        let mut response = self
            .http
            .get(url)
            .timeout(MEDIA_TIMEOUT)
            .send()
            .await
            .map_err(sanitize_reqwest_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(map_http_status(status.as_u16()));
        }
        if let Some(len) = response.content_length()
            && len > MAX_DOWNLOAD_BYTES as u64
        {
            return Err(ChannelError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(sanitize_reqwest_error)? {
            if bytes.len().saturating_add(chunk.len()) > MAX_DOWNLOAD_BYTES {
                return Err(ChannelError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        let inferred_name = name.or_else(|| {
            file_path
                .rsplit('/')
                .next()
                .filter(|seg| !seg.is_empty())
                .map(str::to_owned)
        });
        let media_type = infer_media_type(kind, inferred_name.as_deref(), file_path).to_owned();
        Ok(DownloadedMedia {
            media_type,
            name: inferred_name,
            bytes,
        })
    }

    async fn post_json<Req: Serialize, Res: DeserializeOwned>(
        &self,
        method: &str,
        body: &Req,
        timeout: Duration,
    ) -> Result<Res, ChannelError> {
        let url = self.method_url(method);
        let response = self
            .http
            .post(url)
            .timeout(timeout)
            .json(body)
            .send()
            .await
            .map_err(sanitize_reqwest_error)?;
        decode_api_response(response, false).await
    }

    async fn post_json_allow_not_modified<Req: Serialize, Res: DeserializeOwned>(
        &self,
        method: &str,
        body: &Req,
        timeout: Duration,
    ) -> Result<Res, ChannelError> {
        let url = self.method_url(method);
        let response = self
            .http
            .post(url)
            .timeout(timeout)
            .json(body)
            .send()
            .await
            .map_err(sanitize_reqwest_error)?;
        decode_api_response(response, true).await
    }
}

/// Telegram `sendPhoto` rejects images larger than 10 MiB; larger images must
/// go through `sendDocument` (up to 50 MiB).
const MAX_PHOTO_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

pub(super) fn media_upload_endpoint(
    kind: MediaKind,
    media_type: &str,
    byte_len: usize,
) -> (&'static str, &'static str) {
    let lower = media_type.to_ascii_lowercase();
    match kind {
        MediaKind::Image
            if byte_len <= MAX_PHOTO_UPLOAD_BYTES
                && matches!(
                    lower.as_str(),
                    "image/jpeg" | "image/jpg" | "image/png" | "image/webp"
                ) =>
        {
            ("sendPhoto", "photo")
        }
        MediaKind::Video => ("sendVideo", "video"),
        MediaKind::Voice => ("sendAudio", "audio"),
        _ => ("sendDocument", "document"),
    }
}

fn infer_media_type(kind: MediaKind, name: Option<&str>, file_path: &str) -> &'static str {
    let ext = name
        .and_then(|n| n.rsplit('.').next())
        .or_else(|| file_path.rsplit('.').next())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ogg" | "oga" | "opus") => "audio/ogg",
        Some("mp3") => "audio/mpeg",
        Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        _ => match kind {
            MediaKind::Image => "image/jpeg",
            MediaKind::Voice => "audio/ogg",
            MediaKind::Video => "video/mp4",
            MediaKind::File => "application/octet-stream",
        },
    }
}

/// Maps `reqwest::Error` without ever copying the request URL (which carries
/// the Telegram bot token) into the error string.
fn sanitize_reqwest_error(error: reqwest::Error) -> ChannelError {
    if error.is_timeout() {
        ChannelError::Timeout
    } else if error.is_connect() {
        ChannelError::Transport("could not connect to Telegram API".to_owned())
    } else if error.is_decode() {
        ChannelError::Protocol("could not decode Telegram API response".to_owned())
    } else if let Some(status) = error.status() {
        map_http_status(status.as_u16())
    } else {
        ChannelError::Transport("Telegram API request failed".to_owned())
    }
}

fn map_http_status(status: u16) -> ChannelError {
    match status {
        401 => ChannelError::StaleToken,
        429 => ChannelError::RateLimited,
        other => ChannelError::Http(other),
    }
}

async fn decode_api_response<T: DeserializeOwned>(
    response: reqwest::Response,
    allow_not_modified: bool,
) -> Result<T, ChannelError> {
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(sanitize_reqwest_error)?;
    if let Ok(parsed) = serde_json::from_slice::<ApiResponse<T>>(&bytes) {
        if parsed.ok {
            return parsed.result.ok_or_else(|| {
                ChannelError::Protocol("Telegram API answered ok without result".to_owned())
            });
        }
        let code = parsed.error_code.unwrap_or(i64::from(status));
        let desc = parsed.description.unwrap_or_default();
        if allow_not_modified
            && code == 400
            && desc
                .to_ascii_lowercase()
                .contains("message is not modified")
        {
            return serde_json::from_value(serde_json::Value::Null)
                .map_err(|_| ChannelError::Protocol("unexpected not-modified result".to_owned()));
        }
        return Err(match code {
            401 => ChannelError::StaleToken,
            429 => ChannelError::RateLimited,
            409 => ChannelError::Protocol(
                "Telegram conflict: another poller or webhook is active".to_owned(),
            ),
            code if (100..=599).contains(&code) => ChannelError::Http(code as u16),
            _ => ChannelError::Protocol("Telegram API rejected the request".to_owned()),
        });
    }
    if !(200..300).contains(&status) {
        return Err(map_http_status(status));
    }
    Err(ChannelError::Protocol(
        "Telegram API returned non-JSON payload".to_owned(),
    ))
}

/// Normalizes one raw Telegram update into a [`TelegramUpdate`].
///
/// Strictly accepts ONLY `private` 1:1 chats from non-bot users. Groups,
/// supergroups, channels, and bot senders yield `message: None` while keeping
/// `update_id` so the poller can advance the offset safely.
pub(crate) fn normalize_update(update: WireUpdate) -> TelegramUpdate {
    let update_id = update.update_id;
    if let Some(cb) = update.callback_query {
        if cb.from.is_bot {
            return TelegramUpdate {
                update_id,
                chat_id: 0,
                media_group_id: None,
                message: None,
            };
        }
        let Some(msg) = cb.message else {
            return TelegramUpdate {
                update_id,
                chat_id: 0,
                media_group_id: None,
                message: None,
            };
        };
        if msg.chat.kind != "private" {
            return TelegramUpdate {
                update_id,
                chat_id: msg.chat.id,
                media_group_id: None,
                message: None,
            };
        }
        let Some(data) = cb.data.filter(|d| !d.is_empty()) else {
            return TelegramUpdate {
                update_id,
                chat_id: msg.chat.id,
                media_group_id: None,
                message: None,
            };
        };
        let chat_id = msg.chat.id;
        return TelegramUpdate {
            update_id,
            chat_id,
            media_group_id: None,
            message: Some(InboundMessage {
                external_message_id: format!("cb:{}", cb.id),
                sender_id: cb.from.id.to_string(),
                context_token: Some(chat_id.to_string()),
                text: None,
                files: Vec::new(),
                quoted_text: None,
                received_at_ms: u64::try_from(msg.date).unwrap_or(0).saturating_mul(1000),
                callback: Some(InboundCallback {
                    callback_query_id: cb.id,
                    data,
                    external_message_id: msg.message_id.to_string(),
                }),
                language_code: cb.from.language_code,
            }),
        };
    }

    let Some(msg) = update.message else {
        return TelegramUpdate {
            update_id,
            chat_id: 0,
            media_group_id: None,
            message: None,
        };
    };
    if msg.chat.kind != "private" {
        return TelegramUpdate {
            update_id,
            chat_id: msg.chat.id,
            media_group_id: None,
            message: None,
        };
    }
    let Some(from) = msg.from else {
        return TelegramUpdate {
            update_id,
            chat_id: msg.chat.id,
            media_group_id: None,
            message: None,
        };
    };
    if from.is_bot {
        return TelegramUpdate {
            update_id,
            chat_id: msg.chat.id,
            media_group_id: None,
            message: None,
        };
    }

    let text = msg
        .text
        .as_deref()
        .or(msg.caption.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let quoted_text = msg
        .reply_to_message
        .as_deref()
        .and_then(extract_quoted_text);
    let mut files = Vec::new();
    if let Some(photos) = &msg.photo
        && let Some(best) = photos.iter().max_by_key(|p| {
            (
                p.file_size.unwrap_or(0),
                u64::from(p.width) * u64::from(p.height),
            )
        })
    {
        files.push(InboundMedia {
            kind: MediaKind::Image,
            name: None,
            url: format!("{TELEGRAM_FILE_URL_PREFIX}{}", best.file_id),
            aes_key: None,
            encrypted_size: None,
            plain_size: best.file_size,
            duration_secs: None,
        });
    }
    if let Some(doc) = &msg.document {
        files.push(InboundMedia {
            kind: MediaKind::File,
            name: doc.file_name.clone(),
            url: format!("{TELEGRAM_FILE_URL_PREFIX}{}", doc.file_id),
            aes_key: None,
            encrypted_size: None,
            plain_size: doc.file_size,
            duration_secs: None,
        });
    }
    if let Some(voice) = &msg.voice {
        files.push(InboundMedia {
            kind: MediaKind::Voice,
            name: Some("voice.ogg".to_owned()),
            url: format!("{TELEGRAM_FILE_URL_PREFIX}{}", voice.file_id),
            aes_key: None,
            encrypted_size: None,
            plain_size: voice.file_size,
            duration_secs: voice.duration,
        });
    }
    if let Some(audio) = &msg.audio {
        files.push(InboundMedia {
            kind: MediaKind::Voice,
            name: audio.file_name.clone(),
            url: format!("{TELEGRAM_FILE_URL_PREFIX}{}", audio.file_id),
            aes_key: None,
            encrypted_size: None,
            plain_size: audio.file_size,
            duration_secs: audio.duration,
        });
    }
    if let Some(video) = &msg.video {
        files.push(InboundMedia {
            kind: MediaKind::Video,
            name: video.file_name.clone(),
            url: format!("{TELEGRAM_FILE_URL_PREFIX}{}", video.file_id),
            aes_key: None,
            encrypted_size: None,
            plain_size: video.file_size,
            duration_secs: None,
        });
    }

    if text.is_none() && files.is_empty() {
        return TelegramUpdate {
            update_id,
            chat_id: msg.chat.id,
            media_group_id: None,
            message: None,
        };
    }

    let chat_id = msg.chat.id;
    TelegramUpdate {
        update_id,
        chat_id,
        media_group_id: msg.media_group_id,
        message: Some(InboundMessage {
            external_message_id: msg.message_id.to_string(),
            sender_id: from.id.to_string(),
            context_token: Some(chat_id.to_string()),
            text,
            files,
            quoted_text,
            received_at_ms: u64::try_from(msg.date).unwrap_or(0).saturating_mul(1000),
            callback: None,
            language_code: from.language_code,
        }),
    }
}

fn extract_quoted_text(msg: &WireMessage) -> Option<String> {
    if let Some(text) = msg
        .text
        .as_deref()
        .or(msg.caption.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(text.to_owned());
    }
    if let Some(name) = msg
        .document
        .as_ref()
        .and_then(|d| d.file_name.as_deref())
        .or_else(|| msg.audio.as_ref().and_then(|a| a.file_name.as_deref()))
        .or_else(|| msg.video.as_ref().and_then(|v| v.file_name.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(name.to_owned());
    }
    if msg.voice.is_some() {
        return Some("voice message".to_owned());
    }
    if msg.photo.is_some() {
        return Some("photo".to_owned());
    }
    None
}
