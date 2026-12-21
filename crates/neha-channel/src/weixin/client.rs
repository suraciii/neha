//! The WeChat iLink Bot HTTP client.
//!
//! The client owns the protocol's transport rules: the common request headers,
//! the `base_info` metadata, long-poll timeouts, media encryption and upload,
//! and the host allowlist that every target, including a server-supplied media
//! URL, must pass before a request is sent. It never follows a redirect, and
//! its errors and traces never repeat a token, a context token, a QR code, an
//! AES key, or an encrypted query parameter.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use data_encoding::HEXLOWER;
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use super::protocol::{
    BaseInfo, CdnMedia, GetConfigRequest, GetConfigResponse, GetUpdatesRequest, ImageItem,
    OutgoingFileItem, OutgoingItem, OutgoingMediaItem, OutgoingMediaRef, OutgoingMessage,
    OutgoingText, QrCodeRequest, QrCodeResponse, QrStatusResponse, RefMessage, SendMessageRequest,
    SendTypingRequest, SimpleResponse, UpdatesResponse, UploadUrlRequest, UploadUrlResponse,
    WeixinItem, WeixinMessage,
};
use super::{DEFAULT_API_BASE, DEFAULT_CDN_BASE, MAX_MEDIA_BYTES, crypto, policy};
use crate::types::{
    ChannelError, DownloadedMedia, InboundMedia, InboundMessage, MediaKind, OutboundMedia,
    QrChallenge, QrStatus, Updates, WeixinCredentials,
};

/// The application identifier every request carries.
const API_APP_ID: &str = "bot";

/// The application client version every request carries.
const API_APP_VERSION: &str = "1";

/// The authentication scheme the bot token uses.
const API_AUTH_TYPE: &str = "ilink_bot_token";

/// The header that names the authentication scheme.
const HEADER_AUTH_TYPE: &str = "AuthorizationType";

/// The header that names the application.
const HEADER_APP_ID: &str = "iLink-App-Id";

/// The header that names the application client version.
const HEADER_APP_VERSION: &str = "iLink-App-ClientVersion";

/// The header that carries the anti-replay user number.
const HEADER_UIN: &str = "X-WECHAT-UIN";

/// The CDN upload response header that carries the download parameter.
const HEADER_ENCRYPTED_PARAM: &str = "x-encrypted-param";

/// The client-side timeout of one QR status poll.
const QR_STATUS_TIMEOUT: Duration = Duration::from_secs(35);

/// The timeout of one ordinary API request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The timeout of a media upload URL request.
const UPLOAD_URL_TIMEOUT: Duration = Duration::from_secs(15);

/// The timeout of one CDN upload attempt.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// The timeout of one CDN media download.
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// How many times a failed CDN upload is retried.
const UPLOAD_RETRIES: u32 = 3;

/// The first backoff of a failed CDN upload; each retry doubles it.
const UPLOAD_BACKOFF: Duration = Duration::from_millis(200);

/// The longest metadata string `base_info` sends.
const MAX_METADATA_BYTES: usize = 256;

/// How one iLink client is configured.
#[derive(Clone)]
pub struct WeixinConfig {
    /// The API base URL; `None` uses [`DEFAULT_API_BASE`].
    pub api_base: Option<String>,
    /// The CDN base URL; `None` uses [`DEFAULT_CDN_BASE`].
    pub cdn_base: Option<String>,
    /// The bot token; `None` during login and QR polling.
    pub bot_token: Option<String>,
    /// The channel version reported in `base_info`.
    pub channel_version: String,
    /// The agent name reported in `base_info`.
    pub bot_agent: String,
}

impl fmt::Debug for WeixinConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WeixinConfig")
            .field("api_base", &self.api_base)
            .field("cdn_base", &self.cdn_base)
            .field("bot_token", &self.bot_token.as_ref().map(|_| "<redacted>"))
            .field("channel_version", &self.channel_version)
            .field("bot_agent", &self.bot_agent)
            .finish()
    }
}

/// A client of the WeChat iLink Bot API.
pub struct WeixinClient {
    http: reqwest::Client,
    api_base: String,
    cdn_base: String,
    bot_token: Option<String>,
    channel_version: String,
    bot_agent: String,
    allow_loopback: bool,
}

impl fmt::Debug for WeixinClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WeixinClient")
            .field("api_base", &self.api_base)
            .field("cdn_base", &self.cdn_base)
            .field("bot_token", &self.bot_token.as_ref().map(|_| "<redacted>"))
            .field("channel_version", &self.channel_version)
            .field("bot_agent", &self.bot_agent)
            .finish_non_exhaustive()
    }
}

impl WeixinClient {
    /// Builds a client around the deployment's HTTP pool.
    ///
    /// The caller owns the pool and must build it with
    /// `redirect(Policy::none())` and the Space's egress resolver, so a server
    /// URL cannot redirect or resolve into a private network. Every request
    /// target is still validated here before a request is sent.
    pub fn with_http(config: WeixinConfig, http: reqwest::Client) -> Result<Self, ChannelError> {
        Self::build(config, http, false)
    }

    /// Builds a client that may reach an HTTP loopback target.
    ///
    /// This exists for in-process mock servers in this crate's tests and in an
    /// out-of-crate test suite that enables the `test-support` feature. A
    /// production deployment never calls it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_loopback(
        config: WeixinConfig,
        http: reqwest::Client,
    ) -> Result<Self, ChannelError> {
        Self::build(config, http, true)
    }

    /// Starts one QR login.
    pub async fn request_qr(&self) -> Result<QrChallenge, ChannelError> {
        let body = QrCodeRequest {
            local_token_list: Vec::new(),
        };
        let response = self
            .post_json(
                "/ilink/bot/get_bot_qrcode?bot_type=3",
                &body,
                REQUEST_TIMEOUT,
            )
            .await?;
        check_status(response.status())?;
        let response: QrCodeResponse = json_body(response, "QR code").await?;
        check_business(
            response.ret,
            response.errcode,
            response.errmsg.as_deref(),
            "QR code",
        )?;
        let qrcode = non_empty(response.qrcode).ok_or_else(|| {
            ChannelError::Protocol("the QR code response has no qrcode".to_owned())
        })?;
        let content = non_empty(response.qrcode_img_content).ok_or_else(|| {
            ChannelError::Protocol("the QR code response has no qrcode_img_content".to_owned())
        })?;
        Ok(QrChallenge { qrcode, content })
    }

    /// Polls one QR login.
    ///
    /// A timeout, a network failure, or a 5xx answer means `wait`: the caller
    /// keeps polling. A 401 means the login is over, a 429 is reported as rate
    /// limiting, and any other 4xx is reported as an HTTP error.
    pub async fn poll_qr(&self, qrcode: &str) -> Result<QrStatus, ChannelError> {
        let mut url = self.api_url("/ilink/bot/get_qrcode_status")?;
        url.query_pairs_mut().append_pair("qrcode", qrcode);
        let url = self.check_request_url(url.as_str())?;
        let request = self
            .http
            .get(url)
            .timeout(QR_STATUS_TIMEOUT)
            .header(HEADER_APP_ID, API_APP_ID)
            .header(HEADER_APP_VERSION, API_APP_VERSION);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!(
                    target: "neha::channel::weixin",
                    event = "weixin_qr_status_wait",
                    timed_out = error.is_timeout(),
                    "the QR status poll did not answer; treating it as wait"
                );
                return Ok(QrStatus::Wait);
            }
        };
        if !response.status().is_success() {
            // A timeout, a network failure, or a server error means the login
            // may still proceed and the caller keeps polling. A client error
            // is final: a 401 ends the login, a 429 asks us to slow down, and
            // any other 4xx is the endpoint refusing the request.
            if response.status().is_client_error() {
                return Err(qr_http_error(response.status()));
            }
            return Ok(QrStatus::Wait);
        }
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(_) => return Ok(QrStatus::Wait),
        };
        let response: QrStatusResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ChannelError::Protocol("the QR status response is not valid JSON".to_owned())
        })?;
        self.qr_status(response)
    }

    /// Long-polls for inbound messages.
    ///
    /// `timeout` is both the request's read timeout and how long the server may
    /// hold it; the caller picks it from the server's suggestion. A timeout or
    /// network failure returns no messages without moving the cursor.
    pub async fn get_updates(
        &self,
        cursor: &str,
        timeout: Duration,
    ) -> Result<Updates, ChannelError> {
        self.require_token()?;
        let body = GetUpdatesRequest {
            get_updates_buf: cursor,
            base_info: self.base_info(),
        };
        let response = match self
            .post_json("/ilink/bot/getupdates", &body, timeout)
            .await
        {
            Ok(response) => response,
            // A long-poll read timeout is normal control flow and keeps the
            // cursor. Any other transport failure surfaces so the caller backs
            // off instead of hammering an unreachable endpoint.
            Err(ChannelError::Timeout) => return Ok(empty_updates(cursor)),
            Err(error) => return Err(error),
        };
        check_status(response.status())?;
        // The long-poll timer can expire after the status line arrived but
        // before the whole body did. That is the same empty answer as a
        // request timeout, so keep the cursor. Any other body failure is
        // reported through the transport mapping, which never repeats the URL.
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(error) if error.is_timeout() => return Ok(empty_updates(cursor)),
            Err(error) => return Err(transport_error(error)),
        };
        let response: UpdatesResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ChannelError::Protocol("the update response is not valid JSON".to_owned())
        })?;
        check_business(
            response.ret,
            response.errcode,
            response.errmsg.as_deref(),
            "update",
        )?;
        let mut messages = Vec::new();
        for (index, message) in response.msgs.into_iter().enumerate() {
            if let Some(message) = self.inbound_message(message, index) {
                messages.push(message);
            }
        }
        let cursor = non_empty(response.get_updates_buf).unwrap_or_else(|| cursor.to_owned());
        Ok(Updates {
            messages,
            cursor,
            longpolling_timeout_ms: response.longpolling_timeout_ms,
        })
    }

    /// Sends one text message as the answer to an inbound message.
    pub async fn send_text(
        &self,
        to: &str,
        context_token: &str,
        text: &str,
    ) -> Result<(), ChannelError> {
        self.require_token()?;
        let client_id = unique_client_id();
        let body = SendMessageRequest {
            msg: OutgoingMessage {
                from_user_id: "",
                to_user_id: to,
                client_id: &client_id,
                message_type: 2,
                message_state: 2,
                context_token,
                item_list: vec![OutgoingItem {
                    item_type: 1,
                    text_item: Some(OutgoingText {
                        text: text.to_owned(),
                    }),
                    ..OutgoingItem::default()
                }],
            },
            base_info: self.base_info(),
        };
        self.send_message(&body).await
    }

    /// Encrypts `media`, uploads it through the CDN, and sends its reference.
    pub async fn send_media(
        &self,
        to: &str,
        context_token: &str,
        media: &OutboundMedia,
    ) -> Result<(), ChannelError> {
        self.require_token()?;
        if media.bytes.len() > MAX_MEDIA_BYTES {
            return Err(ChannelError::TooLarge);
        }
        let key: [u8; 16] = rand::random();
        let ciphertext = crypto::encrypt(&key, &media.bytes);
        let filekey = unique_filekey();
        let upload = self
            .request_upload_url(to, media, &filekey, &key, ciphertext.len())
            .await?;
        let target = self.upload_target(upload, &filekey)?;
        let encrypt_query_param = self.upload_ciphertext(&target, &ciphertext).await?;
        let item = outgoing_media_item(media, &key, &encrypt_query_param, ciphertext.len() as u64);
        let client_id = unique_client_id();
        let body = SendMessageRequest {
            msg: OutgoingMessage {
                from_user_id: "",
                to_user_id: to,
                client_id: &client_id,
                message_type: 2,
                message_state: 2,
                context_token,
                item_list: vec![item],
            },
            base_info: self.base_info(),
        };
        self.send_message(&body).await
    }

    /// Fetches the typing ticket of one conversation.
    pub async fn typing_ticket(
        &self,
        to: &str,
        context_token: Option<&str>,
    ) -> Result<String, ChannelError> {
        self.require_token()?;
        let body = GetConfigRequest {
            ilink_user_id: to,
            context_token,
            base_info: self.base_info(),
        };
        let response = self
            .post_json("/ilink/bot/getconfig", &body, REQUEST_TIMEOUT)
            .await?;
        check_status(response.status())?;
        let response: GetConfigResponse = json_body(response, "typing configuration").await?;
        check_business(
            response.ret,
            response.errcode,
            response.errmsg.as_deref(),
            "typing configuration",
        )?;
        non_empty(response.typing_ticket).ok_or_else(|| {
            ChannelError::Protocol(
                "the typing configuration response has no typing_ticket".to_owned(),
            )
        })
    }

    /// Sets or cancels the typing indicator of one conversation.
    pub async fn set_typing(
        &self,
        to: &str,
        ticket: &str,
        typing: bool,
    ) -> Result<(), ChannelError> {
        self.require_token()?;
        let body = SendTypingRequest {
            ilink_user_id: to,
            typing_ticket: ticket,
            status: if typing { 1 } else { 2 },
            base_info: self.base_info(),
        };
        let response = self
            .post_json("/ilink/bot/sendtyping", &body, REQUEST_TIMEOUT)
            .await?;
        check_status(response.status())?;
        read_business(response, "typing status").await
    }

    /// Downloads and decrypts one inbound media item.
    pub async fn download(&self, media: &InboundMedia) -> Result<DownloadedMedia, ChannelError> {
        let url = self.check_request_url(&media.url)?;
        let response = self
            .http
            .get(url)
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(transport_error)?;
        if !response.status().is_success() {
            return Err(cdn_http_error(response.status()));
        }
        if media
            .plain_size
            .is_some_and(|length| length > MAX_MEDIA_BYTES as u64)
        {
            return Err(ChannelError::TooLarge);
        }
        // PKCS#7 adds at most one block; a legal maximum-size plaintext is a
        // little larger on the wire.
        let ciphertext_limit = MAX_MEDIA_BYTES as u64 + 16;
        if response
            .content_length()
            .is_some_and(|length| length > ciphertext_limit)
        {
            return Err(ChannelError::TooLarge);
        }
        let media_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(';').next().unwrap_or(value).trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| media.kind.default_media_type().to_owned());
        let mut response = response;
        let mut bytes = Vec::new();
        loop {
            let Some(chunk) = response.chunk().await.map_err(|_| {
                ChannelError::Transport("the media download was interrupted".to_owned())
            })?
            else {
                break;
            };
            if bytes.len().saturating_add(chunk.len()) as u64 > ciphertext_limit {
                return Err(ChannelError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        let bytes = match media.aes_key {
            Some(key) => crypto::decrypt(&key, &bytes)?,
            None => bytes,
        };
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(ChannelError::TooLarge);
        }
        Ok(DownloadedMedia {
            media_type,
            name: media.name.clone(),
            bytes,
        })
    }

    /// Builds and validates the client.
    fn build(
        config: WeixinConfig,
        http: reqwest::Client,
        allow_loopback: bool,
    ) -> Result<Self, ChannelError> {
        validate_metadata("channel_version", &config.channel_version)?;
        validate_metadata("bot_agent", &config.bot_agent)?;
        if let Some(token) = &config.bot_token {
            validate_token(token)?;
        }
        let api_base = normalize_base(
            config.api_base.as_deref().unwrap_or(DEFAULT_API_BASE),
            allow_loopback,
            "API base",
        )?;
        let cdn_base = normalize_base(
            config.cdn_base.as_deref().unwrap_or(DEFAULT_CDN_BASE),
            allow_loopback,
            "CDN base",
        )?;
        Ok(Self {
            http,
            api_base,
            cdn_base,
            bot_token: config.bot_token,
            channel_version: config.channel_version.trim().to_owned(),
            bot_agent: config.bot_agent.trim().to_owned(),
            allow_loopback,
        })
    }

    /// Returns the request metadata of this client.
    fn base_info(&self) -> BaseInfo<'_> {
        BaseInfo {
            channel_version: &self.channel_version,
            bot_agent: &self.bot_agent,
        }
    }

    /// Returns the bot token, or an error when this client has none.
    fn require_token(&self) -> Result<&str, ChannelError> {
        self.bot_token
            .as_deref()
            .ok_or_else(|| ChannelError::Config("the client has no bot token".to_owned()))
    }

    /// Returns the headers of a JSON POST request.
    fn json_headers(&self) -> Result<HeaderMap, ChannelError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(HEADER_UIN, header_value(&wechat_uin())?);
        headers.insert(HEADER_APP_ID, HeaderValue::from_static(API_APP_ID));
        headers.insert(
            HEADER_APP_VERSION,
            HeaderValue::from_static(API_APP_VERSION),
        );
        // Login and QR requests carry no token; only then may the request
        // claim the bot-token authentication scheme.
        if let Some(token) = &self.bot_token {
            headers.insert(HEADER_AUTH_TYPE, HeaderValue::from_static(API_AUTH_TYPE));
            headers.insert(AUTHORIZATION, header_value(&format!("Bearer {token}"))?);
        }
        Ok(headers)
    }

    /// Sends one JSON POST request and returns the unread response.
    async fn post_json<T>(
        &self,
        path: &str,
        body: &T,
        timeout: Duration,
    ) -> Result<reqwest::Response, ChannelError>
    where
        T: Serialize + ?Sized,
    {
        let url = self.api_url(path)?;
        let headers = self.json_headers()?;
        self.http
            .post(url)
            .timeout(timeout)
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(transport_error)
    }

    /// Builds one API URL and validates it.
    fn api_url(&self, path: &str) -> Result<Url, ChannelError> {
        self.check_request_url(&format!("{}{}", self.api_base, path))
    }

    /// Validates one request target against the host policy.
    fn check_request_url(&self, raw: &str) -> Result<Url, ChannelError> {
        policy::check_url(raw, self.allow_loopback).map_err(|error| {
            ChannelError::Transport(format!("the request target is not permitted: {error}"))
        })
    }

    /// Builds one CDN URL with its query and validates it.
    fn cdn_url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, ChannelError> {
        let mut url = self.check_request_url(&format!("{}{}", self.cdn_base, path))?;
        {
            let mut pairs = url.query_pairs_mut();
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        self.check_request_url(url.as_str())
    }

    /// Requests the upload target of one media item.
    async fn request_upload_url(
        &self,
        to: &str,
        media: &OutboundMedia,
        filekey: &str,
        key: &[u8; 16],
        ciphertext_len: usize,
    ) -> Result<UploadUrlResponse, ChannelError> {
        let body = UploadUrlRequest {
            filekey,
            media_type: upload_media_type(media.kind),
            to_user_id: to,
            rawsize: media.bytes.len() as u64,
            rawfilemd5: crypto::md5_hex(&media.bytes),
            filesize: ciphertext_len as u64,
            no_need_thumb: true,
            aeskey: HEXLOWER.encode(key),
            base_info: self.base_info(),
        };
        let response = self
            .post_json("/ilink/bot/getuploadurl", &body, UPLOAD_URL_TIMEOUT)
            .await?;
        check_status(response.status())?;
        let response: UploadUrlResponse = json_body(response, "media upload URL").await?;
        check_business(
            response.ret,
            response.errcode,
            response.errmsg.as_deref(),
            "media upload URL",
        )?;
        Ok(response)
    }

    /// Resolves the upload target the server handed out.
    fn upload_target(
        &self,
        response: UploadUrlResponse,
        filekey: &str,
    ) -> Result<Url, ChannelError> {
        if let Some(full_url) = non_empty(response.upload_full_url) {
            return self.check_request_url(&full_url);
        }
        let param = non_empty(response.upload_param).ok_or_else(|| {
            ChannelError::Protocol("the media upload response has no upload URL".to_owned())
        })?;
        self.cdn_url(
            "/upload",
            &[
                ("encrypted_query_param", param.as_str()),
                ("filekey", filekey),
            ],
        )
    }

    /// Uploads ciphertext, retrying a 5xx or a network failure with backoff.
    async fn upload_ciphertext(
        &self,
        target: &Url,
        ciphertext: &[u8],
    ) -> Result<String, ChannelError> {
        let mut retries = 0;
        loop {
            let outcome = self
                .http
                .post(target.clone())
                .timeout(UPLOAD_TIMEOUT)
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(ciphertext.to_vec())
                .send()
                .await;
            let failure = match outcome {
                Ok(response) => match upload_result(response) {
                    Ok(param) => return Ok(param),
                    Err(failure) => failure,
                },
                Err(error) => UploadFailure {
                    error: transport_error(error),
                    retry: true,
                },
            };
            if !failure.retry || retries >= UPLOAD_RETRIES {
                return Err(failure.error);
            }
            retries += 1;
            tracing::warn!(
                target: "neha::channel::weixin",
                event = "weixin_media_upload_retry",
                retry = retries,
                "the media upload failed; retrying"
            );
            tokio::time::sleep(UPLOAD_BACKOFF * 2_u32.pow(retries - 1)).await;
        }
    }

    /// Sends one built message and checks its business result.
    async fn send_message(&self, body: &SendMessageRequest<'_>) -> Result<(), ChannelError> {
        let response = self
            .post_json("/ilink/bot/sendmessage", body, REQUEST_TIMEOUT)
            .await?;
        check_status(response.status())?;
        read_business(response, "message send").await
    }

    /// Converts one wire message into the caller's model.
    ///
    /// Group messages are dropped because the channel does not support group
    /// chats. Tool-call progress items, unknown items, and messages with
    /// nothing to deliver are ignored.
    fn inbound_message(&self, message: WeixinMessage, index: usize) -> Option<InboundMessage> {
        if message
            .group_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|group| !group.is_empty() && group != "0")
        {
            tracing::debug!(
                target: "neha::channel::weixin",
                event = "weixin_group_message_skipped",
                "a group message was dropped; group chats are not supported"
            );
            return None;
        }
        let sender_id = non_empty(message.from_user_id)?;
        // Keep an absent timestamp absent: the idempotent command id must not
        // change between two deliveries of the same protocol message.
        let received_at_ms = message.create_time_ms.unwrap_or(0);
        let external_message_id = non_empty(message.message_id)
            .or_else(|| non_empty(message.client_id))
            .or_else(|| non_empty(message.seq).map(|seq| format!("seq-{seq}")))
            .unwrap_or_else(|| {
                fallback_message_id(&sender_id, received_at_ms, &message.item_list, index)
            });
        let context_token = non_empty(message.context_token);
        let mut text = None;
        let mut files = Vec::new();
        let mut quoted_text = message.ref_msg.as_ref().and_then(quoted_from_ref);
        for item in &message.item_list {
            if quoted_text.is_none() {
                quoted_text = item.ref_msg.as_ref().and_then(quoted_from_ref);
            }
            match item.item_type {
                Some(1) => {
                    if text.is_none() {
                        text = item
                            .text_item
                            .as_ref()
                            .and_then(|text| non_empty(text.text.clone()));
                    }
                }
                Some(2) => {
                    if let Some(image) = &item.image_item
                        && let Some(media) = self.image_media(image)
                    {
                        files.push(media);
                    }
                }
                Some(3) => {
                    if let Some(voice) = &item.voice_item {
                        if text.is_none() {
                            text = non_empty(voice.text.clone());
                        }
                        // A transcript is the deliverable; the audio is the
                        // fallback when WeChat supplies no text.
                        if text.is_some() {
                            // The transcript already became this message's text.
                        } else if let Some(media) = self.voice_media(item) {
                            files.push(media);
                        }
                    }
                }
                Some(4) => {
                    if let Some(media) = self.file_media(item) {
                        files.push(media);
                    }
                }
                Some(5) => {
                    if let Some(media) = self.video_media(item) {
                        files.push(media);
                    }
                }
                // 11 and 12 are tool-call progress, which never becomes text;
                // every other value is an item this release does not know.
                _ => {}
            }
        }
        if text.is_none() && files.is_empty() && quoted_text.is_none() {
            return None;
        }
        Some(InboundMessage {
            external_message_id,
            sender_id,
            context_token,
            text,
            files,
            quoted_text,
            received_at_ms,
            callback: None,
            language_code: None,
        })
    }

    /// Builds one image attachment, when the item resolves to a URL.
    fn image_media(&self, image: &ImageItem) -> Option<InboundMedia> {
        let url = self.media_url(image.url.as_deref(), image.media.as_ref())?;
        Some(InboundMedia {
            kind: MediaKind::Image,
            name: None,
            url,
            aes_key: media_key(image.media.as_ref(), image.aeskey.as_deref()),
            encrypted_size: image.mid_size,
            plain_size: None,
            duration_secs: None,
        })
    }

    /// Builds one voice attachment, when the item resolves to a URL.
    fn voice_media(&self, item: &WeixinItem) -> Option<InboundMedia> {
        let voice = item.voice_item.as_ref()?;
        let url = self.media_url(None, voice.media.as_ref())?;
        Some(InboundMedia {
            kind: MediaKind::Voice,
            name: None,
            url,
            aes_key: media_key(voice.media.as_ref(), None),
            encrypted_size: None,
            plain_size: None,
            duration_secs: None,
        })
    }

    /// Builds one file attachment, when the item resolves to a URL.
    fn file_media(&self, item: &WeixinItem) -> Option<InboundMedia> {
        let file = item.file_item.as_ref()?;
        let url = self.media_url(None, file.media.as_ref())?;
        Some(InboundMedia {
            kind: MediaKind::File,
            name: non_empty(file.file_name.clone()),
            url,
            aes_key: media_key(file.media.as_ref(), None),
            encrypted_size: None,
            plain_size: file.len,
            duration_secs: None,
        })
    }

    /// Builds one video attachment, when the item resolves to a URL.
    fn video_media(&self, item: &WeixinItem) -> Option<InboundMedia> {
        let video = item.video_item.as_ref()?;
        let url = self.media_url(None, video.media.as_ref())?;
        Some(InboundMedia {
            kind: MediaKind::Video,
            name: None,
            url,
            aes_key: media_key(video.media.as_ref(), None),
            encrypted_size: video.video_size,
            plain_size: None,
            duration_secs: None,
        })
    }

    /// Resolves the download URL of one media item.
    ///
    /// A complete server URL wins, then a direct item URL, then a URL built
    /// from the encrypted query parameter. Every candidate must pass the host
    /// policy; an item without a permitted URL produces no media.
    fn media_url(&self, item_url: Option<&str>, media: Option<&CdnMedia>) -> Option<String> {
        if let Some(full_url) = media.and_then(|media| non_empty(media.full_url.clone()))
            && self.check_request_url(&full_url).is_ok()
        {
            return Some(full_url);
        }
        if let Some(item_url) = item_url.map(str::trim).filter(|url| !url.is_empty())
            && self.check_request_url(item_url).is_ok()
        {
            return Some(item_url.to_owned());
        }
        let param = media.and_then(|media| non_empty(media.encrypt_query_param.clone()))?;
        self.cdn_url("/download", &[("encrypted_query_param", param.as_str())])
            .ok()
            .map(|url| url.to_string())
    }
}

/// One failed CDN upload attempt, and whether another attempt may help.
struct UploadFailure {
    error: ChannelError,
    retry: bool,
}

/// Reads one CDN upload response.
fn upload_result(response: reqwest::Response) -> Result<String, UploadFailure> {
    let status = response.status();
    if status.is_success() {
        let param = response
            .headers()
            .get(HEADER_ENCRYPTED_PARAM)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        return param.ok_or_else(|| UploadFailure {
            error: ChannelError::Protocol(
                "the media upload response is missing x-encrypted-param".to_owned(),
            ),
            retry: false,
        });
    }
    Err(UploadFailure {
        error: cdn_http_error(status),
        retry: status.is_server_error(),
    })
}

impl WeixinClient {
    /// Maps a QR status response onto the caller's model.
    ///
    /// A non-zero `ret` or `errcode` fails the poll even when the response
    /// names a status, and a confirmed or redirected login is only accepted
    /// when its server-supplied URL passes the host policy.
    fn qr_status(&self, response: QrStatusResponse) -> Result<QrStatus, ChannelError> {
        check_business(
            response.ret,
            response.errcode,
            response.errmsg.as_deref(),
            "QR status",
        )?;
        let status = response
            .status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
            .map(|status| status.to_ascii_lowercase());
        let Some(status) = status else {
            return Err(ChannelError::Protocol(
                "the QR status response has no status".to_owned(),
            ));
        };
        Ok(match status.as_str() {
            "wait" => QrStatus::Wait,
            "scaned" | "scanned" => QrStatus::Scanned,
            "confirmed" => QrStatus::Confirmed(self.credentials(response)?),
            "expired" => QrStatus::Expired,
            "binded_redirect" => QrStatus::AlreadyBound,
            "scaned_but_redirect" => {
                QrStatus::Redirect(self.redirect_host(response.redirect_host)?)
            }
            "verify_code_blocked" => QrStatus::Blocked,
            status if status.contains("need_verifycode") => QrStatus::NeedsVerify,
            status => QrStatus::Unknown(status.to_owned()),
        })
    }

    /// Reads the credentials of a confirmed QR login.
    fn credentials(&self, response: QrStatusResponse) -> Result<WeixinCredentials, ChannelError> {
        let field = |value: Option<String>, name: &str| {
            non_empty(value).ok_or_else(|| {
                ChannelError::Protocol(format!("the confirmed QR login has no {name}"))
            })
        };
        Ok(WeixinCredentials {
            bot_token: field(response.bot_token, "bot_token")?,
            bot_id: field(response.ilink_bot_id, "ilink_bot_id")?,
            user_id: field(response.ilink_user_id, "ilink_user_id")?,
            base_url: self.confirmed_base_url(response.baseurl)?,
        })
    }

    /// Validates the base URL a confirmed login hands out.
    fn confirmed_base_url(&self, raw: Option<String>) -> Result<String, ChannelError> {
        let base = non_empty(raw).ok_or_else(|| {
            ChannelError::Protocol("the confirmed QR login has no baseurl".to_owned())
        })?;
        policy::check_origin(&base, self.allow_loopback).map_err(|error| {
            ChannelError::Protocol(format!(
                "the confirmed QR login base URL is not permitted: {error}"
            ))
        })?;
        Ok(base)
    }

    /// Validates the host a scanned login redirects later polls to.
    fn redirect_host(&self, raw: Option<String>) -> Result<String, ChannelError> {
        let host = non_empty(raw).ok_or_else(|| {
            ChannelError::Protocol("the QR status response names no redirect host".to_owned())
        })?;
        policy::check_redirect_host(&host, self.allow_loopback).map_err(|error| {
            ChannelError::Protocol(format!(
                "the QR status redirect host is not permitted: {error}"
            ))
        })?;
        Ok(host)
    }
}

/// Builds the outbound item that references one uploaded media file.
fn outgoing_media_item(
    media: &OutboundMedia,
    key: &[u8; 16],
    encrypt_query_param: &str,
    ciphertext_len: u64,
) -> OutgoingItem {
    let reference = OutgoingMediaRef {
        encrypt_query_param: encrypt_query_param.to_owned(),
        aes_key: STANDARD.encode(HEXLOWER.encode(key)),
        encrypt_type: 1,
    };
    match media.kind {
        MediaKind::Image => OutgoingItem {
            item_type: 2,
            image_item: Some(OutgoingMediaItem {
                media: reference,
                mid_size: Some(ciphertext_len),
                video_size: None,
            }),
            ..OutgoingItem::default()
        },
        MediaKind::Voice => OutgoingItem {
            item_type: 3,
            voice_item: Some(OutgoingMediaItem {
                media: reference,
                mid_size: None,
                video_size: None,
            }),
            ..OutgoingItem::default()
        },
        MediaKind::File => OutgoingItem {
            item_type: 4,
            file_item: Some(OutgoingFileItem {
                media: reference,
                file_name: media.name.clone(),
                len: media.bytes.len().to_string(),
            }),
            ..OutgoingItem::default()
        },
        MediaKind::Video => OutgoingItem {
            item_type: 5,
            video_item: Some(OutgoingMediaItem {
                media: reference,
                mid_size: None,
                video_size: Some(ciphertext_len),
            }),
            ..OutgoingItem::default()
        },
    }
}

/// Returns the upload media type of one attachment kind.
const fn upload_media_type(kind: MediaKind) -> u8 {
    match kind {
        MediaKind::Image => 1,
        MediaKind::Video => 2,
        MediaKind::File => 3,
        MediaKind::Voice => 4,
    }
}

/// Resolves the AES key of one media item.
///
/// The image item's hexadecimal `aeskey` wins over the media reference's
/// base64 `aes_key`, as the protocol specifies.
fn media_key(media: Option<&CdnMedia>, item_key: Option<&str>) -> Option<[u8; 16]> {
    item_key.and_then(crypto::parse_aes_key).or_else(|| {
        media
            .and_then(|media| media.aes_key.as_deref())
            .and_then(crypto::parse_aes_key)
    })
}

/// Reads the quoted text of one referenced message.
fn quoted_from_ref(reference: &RefMessage) -> Option<String> {
    non_empty(reference.title.clone())
        .or_else(|| reference.message_item.as_deref().and_then(text_item_text))
        .or_else(|| {
            reference
                .message_item
                .as_deref()
                .and_then(|item| item.file_item.as_ref())
                .and_then(|file| non_empty(file.file_name.clone()))
        })
}

/// Returns the text of one text item.
fn text_item_text(item: &WeixinItem) -> Option<String> {
    item.text_item
        .as_ref()
        .and_then(|text| non_empty(text.text.clone()))
}

/// Returns a stable identifier for a message that carries no server identifier.
///
/// The digest covers the sender, the send time, the whole item list, and the
/// item's position in this batch, so two different messages never share a
/// fallback id while a redelivered message keeps the one it had.
fn fallback_message_id(
    sender_id: &str,
    create_time_ms: u64,
    item_list: &[WeixinItem],
    index: usize,
) -> String {
    let items = serde_json::to_string(item_list).unwrap_or_default();
    let time = create_time_ms.to_be_bytes();
    let position = (index as u64).to_be_bytes();
    let mut hasher = Sha256::new();
    for part in [
        sender_id.as_bytes(),
        time.as_slice(),
        items.as_bytes(),
        position.as_slice(),
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    let digest = HEXLOWER.encode(hasher.finalize().as_slice());
    format!("fallback-{create_time_ms}-{}", &digest[..16])
}

/// Trims one value and treats an empty result as absent.
fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Returns the anti-replay user number of one request.
fn wechat_uin() -> String {
    STANDARD.encode(rand::random::<u32>().to_string())
}

/// Returns a request header value, or a configuration error.
fn header_value(value: &str) -> Result<HeaderValue, ChannelError> {
    HeaderValue::from_str(value).map_err(|_| {
        ChannelError::Config("the channel metadata cannot be sent as a request header".to_owned())
    })
}

/// Returns the next unique client-generated message identifier.
fn unique_client_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("neha-weixin-{sequence}-{:016x}", rand::random::<u64>())
}

/// Returns the next unique client-generated file key.
fn unique_filekey() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("neha-weixin-file-{sequence}-{:016x}", rand::random::<u64>())
}

/// Returns an empty update batch that keeps the cursor.
fn empty_updates(cursor: &str) -> Updates {
    Updates {
        messages: Vec::new(),
        cursor: cursor.to_owned(),
        longpolling_timeout_ms: None,
    }
}

/// Fails unless the response status is a success.
fn check_status(status: reqwest::StatusCode) -> Result<(), ChannelError> {
    if status.is_success() {
        Ok(())
    } else {
        Err(http_error(status))
    }
}

/// Maps a non-success status onto the caller's error.
fn http_error(status: reqwest::StatusCode) -> ChannelError {
    match status.as_u16() {
        401 => ChannelError::StaleToken,
        429 => ChannelError::RateLimited,
        code => ChannelError::Http(code),
    }
}

/// Maps a non-success CDN status onto the caller's error.
///
/// A CDN credential is scoped to one media item, so a CDN 401 must never
/// retire the bot token: it is a single failed media operation, not a stale
/// login.
/// Maps a QR-login status failure without retiring a bot token.
///
/// A QR login is not authenticated by a bot token; a 401 answers that this
/// login failed, not that a stored token is stale.
fn qr_http_error(status: reqwest::StatusCode) -> ChannelError {
    match status.as_u16() {
        401 => ChannelError::Http(401),
        429 => ChannelError::RateLimited,
        code => ChannelError::Http(code),
    }
}

fn cdn_http_error(status: reqwest::StatusCode) -> ChannelError {
    match status.as_u16() {
        401 => ChannelError::Http(401),
        429 => ChannelError::RateLimited,
        code => ChannelError::Http(code),
    }
}

/// Maps a business return code onto the caller's error.
fn check_business(
    ret: Option<i64>,
    errcode: Option<i64>,
    errmsg: Option<&str>,
    what: &str,
) -> Result<(), ChannelError> {
    if ret == Some(-14) || errcode == Some(-14) {
        return Err(ChannelError::StaleToken);
    }
    let code = match (ret.unwrap_or(0), errcode.unwrap_or(0)) {
        (0, 0) => return Ok(()),
        (0, errcode) => errcode,
        (ret, _) => ret,
    };
    let mut message = format!("the {what} request failed with code {code}");
    if let Some(errmsg) = errmsg.filter(|errmsg| !errmsg.is_empty()) {
        message.push_str(": ");
        message.push_str(errmsg);
    }
    Err(ChannelError::Protocol(message))
}

/// Reads a response that carries only return codes.
///
/// An empty body counts as success because the protocol treats an absent `ret`
/// as zero.
async fn read_business(response: reqwest::Response, what: &str) -> Result<(), ChannelError> {
    let bytes = response
        .bytes()
        .await
        .map_err(|_| ChannelError::Transport(format!("the {what} response could not be read")))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let response: SimpleResponse = serde_json::from_slice(&bytes)
        .map_err(|_| ChannelError::Protocol(format!("the {what} response is not valid JSON")))?;
    check_business(
        response.ret,
        response.errcode,
        response.errmsg.as_deref(),
        what,
    )
}

/// Reads and deserializes one JSON response body.
async fn json_body<T>(response: reqwest::Response, what: &str) -> Result<T, ChannelError>
where
    T: DeserializeOwned,
{
    let bytes = response
        .bytes()
        .await
        .map_err(|_| ChannelError::Transport(format!("the {what} response could not be read")))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ChannelError::Protocol(format!("the {what} response is not valid JSON")))
}

/// Classifies one transport failure without repeating the request URL.
fn transport_error(error: reqwest::Error) -> ChannelError {
    if error.is_timeout() {
        return ChannelError::Timeout;
    }
    let reason = if error.is_connect() {
        "the connection failed"
    } else if error.is_request() {
        "the request could not be built"
    } else if error.is_body() {
        "the request body could not be sent"
    } else {
        "the request failed"
    };
    ChannelError::Transport(reason.to_owned())
}

/// Validates one configured base URL and normalizes its trailing slash.
fn normalize_base(raw: &str, allow_loopback: bool, label: &str) -> Result<String, ChannelError> {
    let url = policy::check_base_url(raw.trim(), allow_loopback).map_err(|error| {
        ChannelError::Config(format!("the {label} URL is not permitted: {error}"))
    })?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Validates one metadata string of `base_info`.
fn validate_metadata(label: &str, value: &str) -> Result<(), ChannelError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ChannelError::Config(format!("{label} must not be empty")));
    }
    if value.len() > MAX_METADATA_BYTES {
        return Err(ChannelError::Config(format!(
            "{label} must be at most {MAX_METADATA_BYTES} bytes"
        )));
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_graphic() || character == ' ')
    {
        return Err(ChannelError::Config(format!(
            "{label} must be printable ASCII"
        )));
    }
    Ok(())
}

/// Validates one bot token before it can become a request header.
fn validate_token(token: &str) -> Result<(), ChannelError> {
    if token.is_empty() || !token.chars().all(|character| character.is_ascii_graphic()) {
        return Err(ChannelError::Config(
            "the bot token must be printable ASCII".to_owned(),
        ));
    }
    Ok(())
}
