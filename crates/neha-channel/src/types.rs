//! Channel-neutral types exchanged with an external chat channel.
//!
//! The wire models and their per-protocol quirks stay in [`crate::weixin`];
//! these types cross the crate boundary.

/// The media kinds the channel can carry in either direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    /// A still image.
    Image,
    /// A voice recording.
    Voice,
    /// An arbitrary attachment.
    File,
    /// A video clip.
    Video,
}

impl MediaKind {
    /// Returns the MIME type assumed when a server names none.
    pub(crate) const fn default_media_type(self) -> &'static str {
        match self {
            Self::Image => "image/jpeg",
            Self::Voice => "audio/silk",
            Self::File => "application/octet-stream",
            Self::Video => "video/mp4",
        }
    }
}

/// One inbound attachment, already resolved to a download target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundMedia {
    /// The attachment kind.
    pub kind: MediaKind,
    /// The original name, when the protocol carries one.
    pub name: Option<String>,
    /// The absolute download URL. An item without one produces no media.
    pub url: String,
    /// The AES-128 key that opens the downloaded bytes, when encrypted.
    pub aes_key: Option<[u8; 16]>,
    /// The ciphertext size, when the protocol reports it.
    pub encrypted_size: Option<u64>,
    /// The plaintext size, when the protocol reports it.
    pub plain_size: Option<u64>,
    /// The audio or voice clip duration in seconds, when the protocol reports it.
    pub duration_secs: Option<u32>,
}

/// One interactive button press delivered by a channel (such as a Telegram
/// Inline Keyboard `callback_query`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundCallback {
    /// The protocol's callback identifier to acknowledge promptly.
    pub callback_query_id: String,
    /// The compact payload embedded on the button.
    pub data: String,
    /// The external message identifier whose markup can be edited in place.
    pub external_message_id: String,
}

/// One inbound message, normalized across the channel's item model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundMessage {
    /// The channel's stable identifier for this message.
    pub external_message_id: String,
    /// The sender identity the channel reported.
    pub sender_id: String,
    /// The conversation context a reply must carry, when the channel issues one.
    pub context_token: Option<String>,
    /// The message text, or the voice transcript when the message is voice.
    pub text: Option<String>,
    /// The attached media in the order the channel listed it.
    pub files: Vec<InboundMedia>,
    /// The text of the message this one quotes, when it quotes one.
    pub quoted_text: Option<String>,
    /// When the sender sent the message, in Unix milliseconds.
    pub received_at_ms: u64,
    /// An interactive button callback, when this update came from a button press.
    pub callback: Option<InboundCallback>,
    /// The sender's reported BCP-47 language tag (e.g. Telegram `language_code`).
    pub language_code: Option<String>,
}

/// One attachment to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundMedia {
    /// The attachment kind.
    pub kind: MediaKind,
    /// The original name shown to the recipient.
    pub name: String,
    /// The MIME type of the plaintext bytes.
    pub media_type: String,
    /// The plaintext bytes.
    pub bytes: Vec<u8>,
}

/// One downloaded and decrypted attachment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedMedia {
    /// The MIME type the server declared, or the kind's default.
    pub media_type: String,
    /// The original name, when the protocol carried one.
    pub name: Option<String>,
    /// The plaintext bytes.
    pub bytes: Vec<u8>,
}

/// The credentials a confirmed QR login issues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeixinCredentials {
    /// The bot token that authenticates every later request.
    pub bot_token: String,
    /// The bot account identity.
    pub bot_id: String,
    /// The WeChat identity that scanned the login.
    pub user_id: String,
    /// The API base URL the server wants later requests sent to.
    pub base_url: String,
}

/// One state of a QR login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QrStatus {
    /// Waiting for a scan or another state change.
    Wait,
    /// The QR code was scanned.
    Scanned,
    /// The login succeeded and issued credentials.
    Confirmed(WeixinCredentials),
    /// The QR code expired.
    Expired,
    /// This bot is already bound, so no new credentials were issued.
    AlreadyBound,
    /// The phone asks for a verification code.
    NeedsVerify,
    /// Too many wrong verification codes.
    Blocked,
    /// Later polls must use the returned host.
    Redirect(String),
    /// A status this release does not know.
    Unknown(String),
}

/// One QR login challenge to display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrChallenge {
    /// The value later status polls must send.
    pub qrcode: String,
    /// The URL or content to render as a QR code.
    pub content: String,
}

/// One long-poll result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updates {
    /// The messages the channel delivered, oldest first.
    pub messages: Vec<InboundMessage>,
    /// The cursor to send with the next poll.
    pub cursor: String,
    /// The server's suggested long-poll timeout, when it reports one.
    pub longpolling_timeout_ms: Option<u64>,
}

/// One failure of a channel operation.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// The channel configuration cannot be used.
    #[error("invalid channel configuration: {0}")]
    Config(String),
    /// The request could not reach the channel.
    #[error("the channel request failed: {0}")]
    Transport(String),
    /// The request timed out before the channel answered.
    #[error("the channel request timed out")]
    Timeout,
    /// The channel answered with an unusable payload.
    #[error("the channel response is invalid: {0}")]
    Protocol(String),
    /// The channel no longer accepts the bot token.
    #[error("the channel token is stale")]
    StaleToken,
    /// The channel asked the caller to slow down.
    #[error("the channel is rate limited")]
    RateLimited,
    /// The endpoint refused the request with an HTTP status.
    #[error("the channel endpoint refused the request with HTTP {0}")]
    Http(u16),
    /// The media exceeds the channel limit.
    #[error("the media is too large")]
    TooLarge,
    /// The encrypted media could not be opened.
    #[error("the media could not be decrypted")]
    MediaDecrypt,
}

impl ChannelError {
    /// Returns whether the failure retires the current bot token.
    pub fn is_stale_token(&self) -> bool {
        matches!(self, Self::StaleToken)
    }
}
