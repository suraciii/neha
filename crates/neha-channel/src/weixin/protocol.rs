//! Wire models of the iLink Bot API.
//!
//! The models mirror the JSON the service sends. Optional fields stay optional
//! where the service omits them, unknown fields are ignored so a newer server
//! may widen a response, and scalar fields that the service spells as either a
//! string or a number are read leniently.

use serde::{Deserialize, Deserializer, Serialize};

/// The metadata every authenticated bot request carries.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct BaseInfo<'a> {
    /// The channel's own version string.
    pub channel_version: &'a str,
    /// The observing agent's name.
    pub bot_agent: &'a str,
}

/// The QR-code request body. This request carries no `base_info`.
#[derive(Debug, Default, Serialize)]
pub(crate) struct QrCodeRequest {
    /// The most recent local bot tokens; empty on a first login.
    pub local_token_list: Vec<String>,
}

/// A QR-code response.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct QrCodeResponse {
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
    /// The value later status polls send.
    pub qrcode: Option<String>,
    /// The URL or content to render as a QR code.
    pub qrcode_img_content: Option<String>,
}

/// A QR-status response. Status polls carry no authentication.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct QrStatusResponse {
    /// The login state.
    pub status: Option<String>,
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
    /// The token a confirmed login issues.
    pub bot_token: Option<String>,
    /// The bot account a confirmed login binds.
    pub ilink_bot_id: Option<String>,
    /// The scanning user a confirmed login reports.
    pub ilink_user_id: Option<String>,
    /// The API base URL a confirmed login hands out.
    pub baseurl: Option<String>,
    /// The host later polls use after a redirect.
    pub redirect_host: Option<String>,
}

/// The long-poll request body.
#[derive(Debug, Serialize)]
pub(crate) struct GetUpdatesRequest<'a> {
    /// The cursor from the previous response.
    pub get_updates_buf: &'a str,
    /// The request metadata.
    pub base_info: BaseInfo<'a>,
}

/// A long-poll response.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct UpdatesResponse {
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
    /// The delivered messages.
    #[serde(default)]
    pub msgs: Vec<WeixinMessage>,
    /// The cursor to send with the next poll.
    pub get_updates_buf: Option<String>,
    /// The server's suggested long-poll timeout.
    pub longpolling_timeout_ms: Option<u64>,
}

/// One inbound message.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct WeixinMessage {
    /// The message sequence number.
    #[serde(default, deserialize_with = "scalar_string")]
    pub seq: Option<String>,
    /// The channel's message identifier.
    #[serde(default, deserialize_with = "scalar_string")]
    pub message_id: Option<String>,
    /// The client-generated identifier the sender chose.
    #[serde(default, deserialize_with = "scalar_string")]
    pub client_id: Option<String>,
    /// The sender identity.
    #[serde(default, deserialize_with = "scalar_string")]
    pub from_user_id: Option<String>,
    /// The group the message belongs to, when it is a group message.
    #[serde(default, deserialize_with = "scalar_string")]
    pub group_id: Option<String>,
    /// The conversation context a reply must carry.
    #[serde(default, deserialize_with = "scalar_string")]
    pub context_token: Option<String>,
    /// When the sender sent the message, in milliseconds.
    #[serde(default, alias = "create_time", deserialize_with = "scalar_u64")]
    pub create_time_ms: Option<u64>,
    /// The message content.
    #[serde(default)]
    pub item_list: Vec<WeixinItem>,
    /// The referenced message, when the service puts it on the message.
    #[serde(default)]
    pub ref_msg: Option<RefMessage>,
}

/// One content item of a message.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct WeixinItem {
    /// The item kind: 1 text, 2 image, 3 voice, 4 file, 5 video.
    #[serde(rename = "type", default, deserialize_with = "scalar_i64")]
    pub item_type: Option<i64>,
    /// The text, when the item is text.
    #[serde(default)]
    pub text_item: Option<TextItem>,
    /// The image, when the item is an image.
    #[serde(default)]
    pub image_item: Option<ImageItem>,
    /// The voice recording, when the item is voice.
    #[serde(default)]
    pub voice_item: Option<VoiceItem>,
    /// The attachment, when the item is a file.
    #[serde(default)]
    pub file_item: Option<FileItem>,
    /// The video, when the item is a video.
    #[serde(default)]
    pub video_item: Option<VideoItem>,
    /// The referenced message, when the item quotes one.
    #[serde(default)]
    pub ref_msg: Option<RefMessage>,
}

/// A text item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct TextItem {
    /// The text itself.
    pub text: Option<String>,
}

/// An image item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct ImageItem {
    /// The encrypted CDN reference.
    pub media: Option<CdnMedia>,
    /// The AES key as 32 hexadecimal characters; preferred over `media`.
    pub aeskey: Option<String>,
    /// A direct image URL, when the service reports one.
    pub url: Option<String>,
    /// The ciphertext byte count.
    #[serde(default, deserialize_with = "scalar_u64")]
    pub mid_size: Option<u64>,
}

/// A voice item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct VoiceItem {
    /// The encrypted CDN reference.
    pub media: Option<CdnMedia>,
    /// The transcript, when the service transcribes the recording.
    pub text: Option<String>,
}

/// A file item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct FileItem {
    /// The encrypted CDN reference.
    pub media: Option<CdnMedia>,
    /// The original file name.
    pub file_name: Option<String>,
    /// The plaintext byte count, which the service spells as a string.
    #[serde(default, deserialize_with = "scalar_u64")]
    pub len: Option<u64>,
}

/// A video item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct VideoItem {
    /// The encrypted CDN reference.
    pub media: Option<CdnMedia>,
    /// The ciphertext byte count.
    #[serde(default, deserialize_with = "scalar_u64")]
    pub video_size: Option<u64>,
}

/// The encrypted CDN reference of a media item.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct CdnMedia {
    /// The encrypted download parameter.
    pub encrypt_query_param: Option<String>,
    /// The AES key in one of the accepted encodings.
    pub aes_key: Option<String>,
    /// A complete download URL, which takes precedence.
    pub full_url: Option<String>,
}

/// A referenced message.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct RefMessage {
    /// A short title the service shows for the reference.
    pub title: Option<String>,
    /// The referenced item itself.
    #[serde(default)]
    pub message_item: Option<Box<WeixinItem>>,
}

/// An outbound message request body.
#[derive(Debug, Serialize)]
pub(crate) struct SendMessageRequest<'a> {
    /// The message to send.
    pub msg: OutgoingMessage<'a>,
    /// The request metadata.
    pub base_info: BaseInfo<'a>,
}

/// One outbound message.
#[derive(Debug, Serialize)]
pub(crate) struct OutgoingMessage<'a> {
    /// Always empty for a bot reply.
    pub from_user_id: &'a str,
    /// The recipient.
    pub to_user_id: &'a str,
    /// A client-generated identifier unique to this send.
    pub client_id: &'a str,
    /// 2 for a bot message.
    pub message_type: u8,
    /// 2 for a finished message.
    pub message_state: u8,
    /// The conversation context of the message being answered.
    pub context_token: &'a str,
    /// The message content.
    pub item_list: Vec<OutgoingItem>,
}

/// One outbound content item.
#[derive(Debug, Default, Serialize)]
pub(crate) struct OutgoingItem {
    /// The item kind: 1 text, 2 image, 3 voice, 4 file, 5 video.
    #[serde(rename = "type")]
    pub item_type: u8,
    /// The text, when the item is text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_item: Option<OutgoingText>,
    /// The image, when the item is an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_item: Option<OutgoingMediaItem>,
    /// The voice recording, when the item is voice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_item: Option<OutgoingMediaItem>,
    /// The attachment, when the item is a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_item: Option<OutgoingFileItem>,
    /// The video, when the item is a video.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_item: Option<OutgoingMediaItem>,
}

/// The text of an outbound text item.
#[derive(Debug, Serialize)]
pub(crate) struct OutgoingText {
    /// The text itself.
    pub text: String,
}

/// An outbound media item.
#[derive(Debug, Serialize)]
pub(crate) struct OutgoingMediaItem {
    /// The CDN reference.
    pub media: OutgoingMediaRef,
    /// The ciphertext byte count of an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mid_size: Option<u64>,
    /// The ciphertext byte count of a video.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_size: Option<u64>,
}

/// An outbound file item.
#[derive(Debug, Serialize)]
pub(crate) struct OutgoingFileItem {
    /// The CDN reference.
    pub media: OutgoingMediaRef,
    /// The original file name.
    pub file_name: String,
    /// The plaintext byte count, spelled as a decimal string.
    pub len: String,
}

/// The CDN reference an outbound media item carries.
#[derive(Debug, Serialize)]
pub(crate) struct OutgoingMediaRef {
    /// The download parameter the CDN returned.
    pub encrypt_query_param: String,
    /// The AES key as base64 of its 32 hexadecimal characters.
    pub aes_key: String,
    /// The encryption scheme; 1 is AES-128-ECB.
    pub encrypt_type: u8,
}

/// The media upload URL request body.
#[derive(Debug, Serialize)]
pub(crate) struct UploadUrlRequest<'a> {
    /// The client-generated file key.
    pub filekey: &'a str,
    /// 1 image, 2 video, 3 file, 4 voice.
    pub media_type: u8,
    /// The recipient.
    pub to_user_id: &'a str,
    /// The plaintext byte count.
    pub rawsize: u64,
    /// The plaintext MD5 as 32 hexadecimal characters.
    pub rawfilemd5: String,
    /// The ciphertext byte count.
    pub filesize: u64,
    /// No thumbnail is uploaded.
    pub no_need_thumb: bool,
    /// The AES key as 32 hexadecimal characters.
    pub aeskey: String,
    /// The request metadata.
    pub base_info: BaseInfo<'a>,
}

/// The media upload URL response.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct UploadUrlResponse {
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
    /// A complete upload URL; preferred when present.
    pub upload_full_url: Option<String>,
    /// The parameter used to build a CDN upload URL.
    pub upload_param: Option<String>,
}

/// The typing configuration request body.
#[derive(Debug, Serialize)]
pub(crate) struct GetConfigRequest<'a> {
    /// The conversation partner.
    pub ilink_user_id: &'a str,
    /// The conversation context, when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_token: Option<&'a str>,
    /// The request metadata.
    pub base_info: BaseInfo<'a>,
}

/// The typing configuration response.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct GetConfigResponse {
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
    /// The ticket later typing requests carry.
    pub typing_ticket: Option<String>,
}

/// The typing state request body.
#[derive(Debug, Serialize)]
pub(crate) struct SendTypingRequest<'a> {
    /// The conversation partner.
    pub ilink_user_id: &'a str,
    /// The ticket from the typing configuration.
    pub typing_ticket: &'a str,
    /// 1 for typing, 2 for cancel typing.
    pub status: u8,
    /// The request metadata.
    pub base_info: BaseInfo<'a>,
}

/// A response that carries only return codes.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct SimpleResponse {
    /// The application return code.
    pub ret: Option<i64>,
    /// The application error code.
    pub errcode: Option<i64>,
    /// The application error message.
    pub errmsg: Option<String>,
}

/// Reads a JSON string or number as a string.
pub(crate) fn scalar_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(value)) => Some(value),
        Some(serde_json::Value::Number(value)) => Some(value.to_string()),
        Some(_) => return Err(serde::de::Error::custom("expected a string or a number")),
    })
}

/// Reads a JSON number or decimal string as an unsigned integer.
pub(crate) fn scalar_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(value)) => value
            .as_u64()
            .or_else(|| value.as_i64().and_then(|value| u64::try_from(value).ok())),
        Some(serde_json::Value::String(value)) => value.trim().parse::<u64>().ok(),
        Some(_) => None,
    })
}

/// Reads a JSON number or decimal string as a signed integer.
pub(crate) fn scalar_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(value)) => value.as_i64(),
        Some(serde_json::Value::String(value)) => value.trim().parse::<i64>().ok(),
        Some(_) => None,
    })
}
