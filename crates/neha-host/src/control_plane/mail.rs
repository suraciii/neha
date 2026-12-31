//! Account email: the HTTP gateway client and native SMTP transport, the
//! delivery path with diagnostics, and the localized text and HTML templates
//! every Account message uses.
//!
//! Everything that can fail records the same `hosting.email.failed` event shape
//! from [`log_failure`], and no diagnostic may carry a full recipient address, a
//! Session token, or a code.

use std::time::Duration;

use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::Error as SmtpError;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport as _, Message, Tokio1Executor};
use serde_json::json;

use super::{MailTransport, SmtpScheme, SmtpUrl};

/// How long one send waits for the gateway.
const MAIL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the one retry of a transient failure waits.
const RETRY_DELAY: Duration = Duration::from_millis(300);
/// How much of a failed answer's body is read for the diagnostic.
const ERROR_BODY_BYTES: usize = 512;
/// The longest diagnostic kept from an answer or a transport error.
const MAX_DETAIL_CHARS: usize = 200;

/// The single HTTP client every Account email delivery uses.
///
/// A User-Agent is required because Resend-style gateways behind Cloudflare
/// answer 403 without one. Redirects stay unfollowed so a gateway cannot replay
/// a message, its bearer token, or a recipient to another host.
pub fn build_http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("neha/", env!("CARGO_PKG_VERSION")))
        .timeout(MAIL_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// Why one delivery attempt sequence failed.
pub enum MailFailure {
    /// No answered reply arrived: DNS, connect, TLS, timeout, or local setup.
    Transport {
        /// A one-line diagnostic.
        detail: String,
        /// Whether retrying the same message could succeed.
        transient: bool,
    },
    /// The gateway answered a non-2xx status, or the relay a negative reply.
    Status {
        /// The answered HTTP status or SMTP reply code.
        status: u16,
        /// A one-line diagnostic, with the status repeated for self-contained logs.
        detail: String,
        /// Whether the protocol treats this status as transient (HTTP 5xx, SMTP 4xx).
        transient: bool,
    },
}

impl MailFailure {
    /// The answered status or reply code, or `None` when none arrived.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Transport { .. } => None,
            Self::Status { status, .. } => Some(*status),
        }
    }

    /// The diagnostic fit for a log line or an Operator's test answer.
    pub fn detail(&self) -> &str {
        match self {
            Self::Transport { detail, .. } | Self::Status { detail, .. } => detail,
        }
    }

    /// Returns whether retrying the same message could succeed.
    fn is_transient(&self) -> bool {
        match self {
            Self::Transport { transient, .. } | Self::Status { transient, .. } => *transient,
        }
    }
}

/// Why an Operator's mail-delivery test failed.
#[derive(Debug)]
pub enum MailTestError {
    /// No mail gateway is configured.
    Unconfigured,
    /// The gateway or the network failed one delivery.
    Gateway {
        /// The answered status, or `None` when no HTTP answer arrived.
        status: Option<u16>,
        /// The sanitized one-line diagnostic.
        detail: String,
    },
    /// The request itself was refused: rate limit, invalid address, or authority.
    Hosting(super::HostingError),
}

impl From<super::HostingError> for MailTestError {
    fn from(error: super::HostingError) -> Self {
        Self::Hosting(error)
    }
}

impl std::fmt::Display for MailTestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unconfigured => formatter.write_str("email delivery is not configured"),
            Self::Gateway { status, detail } => match status {
                Some(_) => formatter.write_str(detail),
                None => write!(formatter, "{detail} (the gateway never answered)"),
            },
            Self::Hosting(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for MailTestError {}

/// Delivers one rendered message and retries a transient failure once.
///
/// A network transport failure or a transient protocol reply (HTTP 5xx, SMTP
/// 4xx) is retried once after a short delay; terminal replies (HTTP 3xx/4xx,
/// SMTP 5xx) and local setup errors are not retried. The caller owns logging,
/// so the same failure is recorded exactly once whichever path raised it.
pub async fn deliver(
    http: &reqwest::Client,
    mailer: &super::Mailer,
    to: &str,
    message: &MailMessage,
) -> Result<(), MailFailure> {
    let mut attempt = 0;
    loop {
        let failure = match &mailer.transport {
            MailTransport::Http { url, token } => {
                deliver_http(http, url, token.as_deref(), &mailer.from, to, message).await
            }
            MailTransport::Smtp(relay) => deliver_smtp(relay, &mailer.from, to, message).await,
        };
        let Some(failure) = failure else {
            return Ok(());
        };
        if attempt > 0 || !failure.is_transient() {
            return Err(failure);
        }
        attempt += 1;
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Posts one rendered message to the JSON gateway.
async fn deliver_http(
    http: &reqwest::Client,
    url: &str,
    token: Option<&str>,
    from: &str,
    to: &str,
    message: &MailMessage,
) -> Option<MailFailure> {
    let payload = json!({
        "from": from,
        "to": to,
        "subject": message.subject,
        "text": message.text,
        "html": message.html,
    });
    let mut request = http.post(url).json(&payload);
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        request = request.bearer_auth(token);
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => None,
        Ok(response) => {
            let status = response.status().as_u16();
            let summary = provider_summary(response).await;
            let detail = if summary.is_empty() {
                format!("mail gateway returned HTTP {status}")
            } else {
                format!("mail gateway returned HTTP {status}: {summary}")
            };
            Some(MailFailure::Status {
                status,
                detail: truncate_detail(&detail),
                transient: (500..=599).contains(&status),
            })
        }
        Err(error) => Some(MailFailure::Transport {
            detail: clean_detail(&error.without_url().to_string()),
            transient: true,
        }),
    }
}

/// Sends one rendered message through the parsed relay.
///
/// Follows RFC 5321 retry semantics: a transient 4xx deferral or a connection,
/// DNS, or TLS failure is retried once; a permanent 5xx rejection or local
/// message/transport setup error is terminal. Building the transport and the
/// message first keeps a configuration error out of the wire conversation.
async fn deliver_smtp(
    relay: &SmtpUrl,
    from: &str,
    to: &str,
    message: &MailMessage,
) -> Option<MailFailure> {
    let envelope = match smtp_message(from, to, message) {
        Ok(envelope) => envelope,
        Err(detail) => {
            return Some(MailFailure::Transport {
                detail,
                transient: false,
            });
        }
    };
    let transport = match smtp_transport(relay) {
        Ok(transport) => transport,
        Err(detail) => {
            return Some(MailFailure::Transport {
                detail,
                transient: false,
            });
        }
    };
    let result = transport.send(envelope).await;
    // One delivery owns its transport: close the pooled connection so the relay
    // reads a completed conversation instead of a dropped socket.
    transport.shutdown().await;
    match result {
        Ok(_) => None,
        Err(error) => Some(smtp_failure(&error)),
    }
}

/// Parses one configured From value the way the SMTP transport needs it.
///
/// The HTTP gateway accepts the raw string; SMTP needs one mailbox, so a
/// display name, an address, and no CR/LF character are required.
pub fn smtp_from(from: &str) -> Result<Mailbox, String> {
    let from = from.trim();
    if from.is_empty()
        || from
            .chars()
            .any(|character| matches!(character, '\r' | '\n'))
    {
        return Err("the email From address is not valid".to_owned());
    }
    from.parse::<Mailbox>()
        .map_err(|_| "the email From address is not valid".to_owned())
}

/// Renders the same subject and text and HTML parts the JSON gateway receives
/// as one alternative MIME message with a generated Message-ID.
fn smtp_message(from: &str, to: &str, message: &MailMessage) -> Result<Message, String> {
    let from = smtp_from(from)?;
    let to: Mailbox = to
        .parse()
        .map_err(|_| "the email recipient is not valid".to_owned())?;
    let body = MultiPart::alternative()
        .singlepart(SinglePart::plain(message.text.clone()))
        .singlepart(SinglePart::html(message.html.clone()));
    // lettre adds `Date`; the generated `Message-ID` names `localhost` because
    // the `hostname` feature is off, which relays accept as informational.
    Message::builder()
        .from(from)
        .to(to)
        .subject(message.subject.clone())
        .message_id(None)
        .multipart(body)
        .map_err(|_| "the email message is not valid".to_owned())
}

/// Builds the relay client for one delivery.
fn smtp_transport(relay: &SmtpUrl) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
    let builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&relay.host)
        .port(relay.port)
        .timeout(Some(MAIL_TIMEOUT));
    let builder = match relay.scheme {
        SmtpScheme::ImplicitTls => builder.tls(Tls::Wrapper(smtp_tls_parameters(&relay.host)?)),
        // Required, never opportunistic: a relay that cannot upgrade must fail
        // before it sees any credential or message.
        SmtpScheme::StartTls => builder.tls(Tls::Required(smtp_tls_parameters(&relay.host)?)),
        SmtpScheme::Plaintext => builder.tls(Tls::None),
    };
    let builder = match (&relay.username, &relay.password) {
        (Some(username), Some(password)) => {
            builder.credentials(Credentials::new(username.clone(), password.clone()))
        }
        _ => builder,
    };
    Ok(builder.build())
}

/// Validates the relay host against the webpki roots the transport trusts.
fn smtp_tls_parameters(host: &str) -> Result<TlsParameters, String> {
    TlsParameters::new(host.to_owned()).map_err(|_| "the SMTP TLS setup is not valid".to_owned())
}

/// Maps one lettre failure onto the delivery failure shape.
///
/// A relay reply keeps only its numeric code and an outcome this module picks:
/// the reply's own text may echo the recipient, the code, or a credential, so
/// no part of it survives. A failure without a reply names a local class drawn
/// from the error chain and never the upstream sentence, the relay URL, the
/// credentials, or the recipient.
fn smtp_failure(error: &SmtpError) -> MailFailure {
    let Some(code) = error.status() else {
        return MailFailure::Transport {
            detail: format!(
                "the mail relay could not be reached ({})",
                smtp_failure_class(error)
            ),
            transient: true,
        };
    };
    let status = u16::from(code);
    let transient = error.is_transient();
    let outcome = if transient { "deferred" } else { "rejected" };
    MailFailure::Status {
        status,
        detail: format!("mail relay {outcome} the message with SMTP {status}"),
        transient,
    }
}

/// The local class of an SMTP failure that arrived without a reply.
///
/// The class is the only thing a diagnostic may say about such a failure:
/// `dns`, `connection`, `tls`, `timeout`, or `other`. A resolution failure has
/// no stable `std::io::ErrorKind`, so it is recognized by the resolver's own
/// wording; that wording is never kept.
fn smtp_failure_class(error: &SmtpError) -> &'static str {
    if error.is_timeout() {
        return "timeout";
    }
    if error.is_tls() {
        return "tls";
    }
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::TimedOut => return "timeout",
                std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::AddrNotAvailable => return "connection",
                _ => {}
            }
        }
        let text = cause.to_string().to_ascii_lowercase();
        if text.contains("lookup address") || text.contains("resolve") || text.contains("dns") {
            return "dns";
        }
        source = cause.source();
    }
    "other"
}

/// Records one failed delivery in the one shape every purpose shares.
///
/// `code` and `token` are the request's own secrets: a gateway that echoes the
/// rejected request must not put them into a log line. For SMTP, `token` is the
/// relay password (`Mailer::secret`).
pub fn log_failure(
    purpose: MailPurpose,
    to: &str,
    code: Option<&str>,
    token: Option<&str>,
    failure: &MailFailure,
) {
    tracing::warn!(
        target: "neha::hosting",
        event = "hosting.email.failed",
        purpose = purpose.tag(),
        status = failure.status().unwrap_or(0),
        detail = %redact_secrets(failure.detail(), to, code, token),
        recipient_domain = recipient_domain(to),
        "an Account email could not be delivered"
    );
}

/// The domain of a recipient, the only part of an address a log may carry.
fn recipient_domain(to: &str) -> &str {
    to.rsplit_once('@').map_or("", |(_, domain)| domain)
}

/// Removes the request's secrets from a diagnostic, longest first so a token
/// that contains the code cannot leave the token's tail behind.
pub fn redact_secrets(detail: &str, to: &str, code: Option<&str>, token: Option<&str>) -> String {
    let mut secrets: Vec<(&str, &str)> = Vec::new();
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        secrets.push((token, "[token]"));
    }
    if let Some(code) = code.filter(|code| code.len() >= 6) {
        secrets.push((code, "[code]"));
    }
    if !to.is_empty() {
        secrets.push((to, "[recipient]"));
    }
    secrets.sort_by_key(|(secret, _)| std::cmp::Reverse(secret.len()));
    let mut detail = detail.to_owned();
    for (secret, replacement) in secrets {
        detail = redact_case_insensitive(&detail, secret, replacement);
    }
    detail
}

/// Replaces `secret` however it is capitalised, because a gateway may echo the
/// address in a different case than the one the deployment sent.
fn redact_case_insensitive(detail: &str, secret: &str, replacement: &str) -> String {
    if secret.is_empty() {
        return detail.to_owned();
    }
    let lower = detail.to_ascii_lowercase();
    let needle = secret.to_ascii_lowercase();
    let mut redacted = String::with_capacity(detail.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(&needle) {
        let start = cursor + found;
        redacted.push_str(&detail[cursor..start]);
        redacted.push_str(replacement);
        cursor = start + needle.len();
    }
    redacted.push_str(&detail[cursor..]);
    redacted
}

/// Reads at most [`ERROR_BODY_BYTES`] of a failed answer and keeps only the
/// provider error fields a diagnostic may name.
///
/// Arbitrary body text never reaches a log or an Operator answer: a proxy that
/// echoes the rejected request would otherwise carry its recipient, code, or
/// token past the known-secret scrub.
async fn provider_summary(mut response: reqwest::Response) -> String {
    let mut body = Vec::new();
    while body.len() < ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let take = (ERROR_BODY_BYTES - body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    provider_fields(&String::from_utf8_lossy(&body))
}

/// Extracts the provider's own error names and message from a JSON answer.
fn provider_fields(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(object) = value.as_object() {
        for key in ["name", "code", "type"] {
            if let Some(text) = object.get(key).and_then(serde_json::Value::as_str) {
                parts.push(format!("{key}={}", clean_detail(text)));
            }
        }
        if let Some(text) = object.get("message").and_then(serde_json::Value::as_str) {
            parts.push(clean_detail(text));
        }
        if let Some(error) = object.get("error").and_then(serde_json::Value::as_object) {
            for key in ["code", "type", "message"] {
                if let Some(text) = error.get(key).and_then(serde_json::Value::as_str) {
                    parts.push(format!("error.{key}={}", clean_detail(text)));
                }
            }
        }
    }
    truncate_detail(&parts.join(" "))
}

/// Collapses one diagnostic to a single short line with no control characters.
fn clean_detail(value: &str) -> String {
    let mut detail = String::with_capacity(value.len());
    let mut space = false;
    for ch in value.chars() {
        if ch.is_ascii_control() || ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !detail.is_empty() {
            detail.push(' ');
        }
        space = false;
        detail.push(ch);
    }
    truncate_detail(&detail)
}

/// Keeps one diagnostic within the log-friendly length.
fn truncate_detail(detail: &str) -> String {
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

/// The language one Account email is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailLocale {
    /// English.
    En,
    /// Simplified Chinese.
    Zh,
}

impl MailLocale {
    /// Reads the first Accept-Language tag; a tag starting with `zh` selects Chinese.
    pub fn from_accept_language(value: Option<&str>) -> Self {
        let tag = value
            .and_then(|value| value.split(',').next())
            .map(|tag| tag.split(';').next().unwrap_or_default().trim())
            .unwrap_or_default();
        if tag.to_ascii_lowercase().starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }
}

/// Which Account ceremony one code message serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailPurpose {
    /// Passwordless sign-in or open-registration code.
    EmailOtp,
    /// Account invitation code.
    Invite,
    /// Space invitation code.
    SpaceInvite,
    /// Account email verification code.
    Account,
    /// The code that confirms a new Account email address.
    EmailChange,
    /// Password reset code.
    Reset,
    /// The notice an Account's previous address receives after a change.
    EmailChangeNotice,
    /// The Operator connectivity test; only [`test_message`] renders it.
    Test,
}

impl MailPurpose {
    /// The stable tag every delivery log records.
    pub fn tag(self) -> &'static str {
        match self {
            Self::EmailOtp => "email_otp",
            Self::Invite => "invite",
            Self::SpaceInvite => "space_invite",
            Self::Account => "account",
            Self::EmailChange => "email_change",
            Self::Reset => "reset",
            Self::EmailChangeNotice => "email_change_notice",
            Self::Test => "test",
        }
    }
}

/// One rendered message ready for the gateway.
pub struct MailMessage {
    /// The subject line.
    pub subject: String,
    /// The plain-text part.
    pub text: String,
    /// The HTML part.
    pub html: String,
}

/// The wording one code purpose carries in both languages.
struct PurposeCopy {
    english_subject: &'static str,
    chinese_subject: &'static str,
    english_intent: &'static str,
    chinese_intent: &'static str,
}

/// Renders one 6-digit-code message.
///
/// [`MailPurpose::Test`] and [`MailPurpose::EmailChangeNotice`] are not code
/// purposes; [`test_message`] and [`notice_message`] render them.
pub fn code_message(
    purpose: MailPurpose,
    locale: MailLocale,
    domain: &str,
    code: &str,
) -> MailMessage {
    let copy = match purpose {
        MailPurpose::EmailOtp => PurposeCopy {
            english_subject: "Your Neha sign-in code",
            chinese_subject: "你的 Neha 登录验证码",
            english_intent: "sign in to Neha",
            chinese_intent: "登录 Neha",
        },
        MailPurpose::Invite => PurposeCopy {
            english_subject: "Your Neha invitation code",
            chinese_subject: "你的 Neha 邀请验证码",
            english_intent: "verify your email address for your Neha invitation",
            chinese_intent: "验证你的 Neha 邀请邮箱",
        },
        MailPurpose::SpaceInvite => PurposeCopy {
            english_subject: "Space invitation code",
            chinese_subject: "Neha Space 邀请验证码",
            english_intent: "join this Neha Space with your email address",
            chinese_intent: "使用你的邮箱地址加入这个 Neha Space",
        },
        MailPurpose::Account => PurposeCopy {
            english_subject: "Your Neha email verification code",
            chinese_subject: "你的 Neha 邮箱验证码",
            english_intent: "verify your Neha Account email address",
            chinese_intent: "验证你的 Neha 账号邮箱",
        },
        MailPurpose::EmailChange => PurposeCopy {
            english_subject: "Your Neha email change code",
            chinese_subject: "你的 Neha 邮箱变更验证码",
            english_intent: "confirm this new email address for your Neha Account",
            chinese_intent: "确认这个 Neha 账号的新邮箱地址",
        },
        MailPurpose::Reset => PurposeCopy {
            english_subject: "Your Neha password reset code",
            chinese_subject: "你的 Neha 密码重置验证码",
            english_intent: "reset your Neha password",
            chinese_intent: "重置你的 Neha 密码",
        },
        // The connectivity test has no code; its only renderer is `test_message`.
        MailPurpose::Test => unreachable!("the Operator connectivity test has no code"),
        // The old-address notice has no code either; `notice_message` renders it.
        MailPurpose::EmailChangeNotice => {
            unreachable!("the email address change notice has no code")
        }
    };
    let (subject, text, html) = match locale {
        MailLocale::En => (
            copy.english_subject.to_owned(),
            format!(
                "{code}\n\nUse this code to {} ({domain}).\n\nThe code expires in 10 minutes. If you did not request this, you can safely ignore this email.",
                copy.english_intent
            ),
            code_html(&copy, locale, domain, code),
        ),
        MailLocale::Zh => (
            copy.chinese_subject.to_owned(),
            format!(
                "{code}\n\n使用此验证码{}（{domain}）。\n\n验证码 10 分钟内有效。如果这不是你发起的请求，你可以放心忽略这封邮件。",
                copy.chinese_intent
            ),
            code_html(&copy, locale, domain, code),
        ),
    };
    MailMessage {
        subject,
        text,
        html,
    }
}

/// Renders the notice an Account's previous address receives after a change.
///
/// The message names the Deployment and the address it reached, and it carries
/// no code and no link: it only tells a reader who did not make the change whom
/// to contact. `address` is the previous address, omitted when the caller has
/// none.
pub fn notice_message(locale: MailLocale, domain: &str, address: Option<&str>) -> MailMessage {
    let previous = address.filter(|address| !address.is_empty());
    let (subject, lang, text, lead, previous_html, advice) = match locale {
        MailLocale::En => {
            let previous_text = previous
                .map(|address| {
                    format!(
                        "\n\nThis message went to {address}, the address the Account used before the change."
                    )
                })
                .unwrap_or_default();
            (
                "Your Neha email address changed".to_owned(),
                "en",
                format!(
                    "The sign-in email address for your Neha Account on {domain} changed.{previous_text}\n\nIf you did not change this address, contact the Operator of {domain} now."
                ),
                format!(
                    "The sign-in email address for your Neha Account on {} changed.",
                    escape_html(domain)
                ),
                previous.map(|address| {
                    format!(
                        "This message went to {}, the address the Account used before the change.",
                        escape_html(address)
                    )
                }),
                format!(
                    "If you did not change this address, contact the Operator of {} now.",
                    escape_html(domain)
                ),
            )
        }
        MailLocale::Zh => {
            let previous_text = previous
                .map(|address| {
                    format!("\n\n这封邮件发送到变更前的地址 {address}，该账号此前用它登录。")
                })
                .unwrap_or_default();
            (
                "你的 Neha 邮箱地址已变更".to_owned(),
                "zh-CN",
                format!(
                    "你在 {domain} 上的 Neha 账号的登录邮箱地址已变更。{previous_text}\n\n如果这不是你发起的变更，请立即联系 {domain} 的部署管理员。"
                ),
                format!(
                    "你在 {} 上的 Neha 账号的登录邮箱地址已变更。",
                    escape_html(domain)
                ),
                previous.map(|address| {
                    format!(
                        "这封邮件发送到变更前的地址 {}，该账号此前用它登录。",
                        escape_html(address)
                    )
                }),
                format!(
                    "如果这不是你发起的变更，请立即联系 {} 的部署管理员。",
                    escape_html(domain)
                ),
            )
        }
    };
    let mut paragraphs: Vec<(&str, &str)> = vec![(LEAD_STYLE, &lead)];
    if let Some(previous_html) = previous_html.as_deref() {
        paragraphs.push((NOTE_STYLE, previous_html));
    }
    paragraphs.push((MUTED_STYLE, &advice));
    let html = html_page(lang, &escape_html(&subject), &paragraphs);
    MailMessage {
        subject,
        text,
        html,
    }
}

/// Renders the Operator connectivity test whose subject is
/// `Neha mail delivery test (<domain>)`.
pub fn test_message(locale: MailLocale, domain: &str) -> MailMessage {
    let subject = format!("Neha mail delivery test ({domain})");
    let escaped_domain = escape_html(domain);
    let (lang, text, lead, note) = match locale {
        MailLocale::En => (
            "en",
            format!(
                "This test message proves that {domain} can deliver Neha Account email through its configured mail gateway, Bearer token, and From address. Receiving it means mail delivery works."
            ),
            format!(
                "This test message proves that {escaped_domain} can deliver Neha Account email through its configured mail gateway, Bearer token, and From address."
            ),
            "Receiving it means mail delivery works. This is an Operator connectivity test."
                .to_owned(),
        ),
        MailLocale::Zh => (
            "zh-CN",
            format!(
                "这封测试邮件说明 {domain} 已经配置好邮件网关、Bearer 令牌和发件地址，可以投递 Neha 账号邮件。收到它就表示邮件投递正常。"
            ),
            format!(
                "这封测试邮件说明 {escaped_domain} 已经配置好邮件网关、Bearer 令牌和发件地址，可以投递 Neha 账号邮件。"
            ),
            "收到它就表示邮件投递正常。这是部署管理员的连通性测试。".to_owned(),
        ),
    };
    let html = html_page(
        lang,
        &escape_html(&subject),
        &[(LEAD_STYLE, &lead), (MUTED_STYLE, &escape_html(&note))],
    );
    MailMessage {
        subject,
        text,
        html,
    }
}

/// One paragraph's inline style.
const LEAD_STYLE: &str = "margin:0 0 16px;font-size:16px;line-height:1.5";
/// The code block's inline style.
const CODE_STYLE: &str = "margin:0 0 24px;padding:16px;border-radius:8px;background:#f0fdf4;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:30px;font-weight:600;letter-spacing:0.16em;color:#14532d";
/// A smaller paragraph's inline style.
const NOTE_STYLE: &str = "margin:0 0 8px;font-size:14px;line-height:1.5";
/// A muted paragraph's inline style.
const MUTED_STYLE: &str = "margin:0;font-size:14px;line-height:1.5;color:#57534e";

/// Renders the code layout for one locale; every dynamic value is escaped here.
fn code_html(copy: &PurposeCopy, locale: MailLocale, domain: &str, code: &str) -> String {
    let (lang, subject, intent, expiry, ignore) = match locale {
        MailLocale::En => (
            "en",
            copy.english_subject,
            copy.english_intent,
            "The code expires in 10 minutes.",
            "If you did not request this, you can safely ignore this email.",
        ),
        MailLocale::Zh => (
            "zh-CN",
            copy.chinese_subject,
            copy.chinese_intent,
            "验证码 10 分钟内有效。",
            "如果这不是你发起的请求，你可以放心忽略这封邮件。",
        ),
    };
    let lead = match locale {
        MailLocale::En => format!(
            "Use this code to {} ({}):",
            escape_html(intent),
            escape_html(domain)
        ),
        MailLocale::Zh => format!(
            "使用此验证码{}（{}）：",
            escape_html(intent),
            escape_html(domain)
        ),
    };
    html_page(
        lang,
        &escape_html(subject),
        &[
            (LEAD_STYLE, &lead),
            (CODE_STYLE, &escape_html(code)),
            (NOTE_STYLE, &escape_html(expiry)),
            (MUTED_STYLE, &escape_html(ignore)),
        ],
    )
}

/// Wraps already-escaped paragraphs in one self-contained inline-styled document.
fn html_page(lang: &str, title: &str, paragraphs: &[(&str, &str)]) -> String {
    let mut body = String::new();
    for (style, text) in paragraphs {
        body.push_str("<p style=\"");
        body.push_str(style);
        body.push_str("\">");
        body.push_str(text);
        body.push_str("</p>\n");
    }
    format!(
        "<!doctype html>\n<html lang=\"{lang}\">\n<head><meta charset=\"utf-8\"><title>{title}</title></head>\n<body style=\"margin:0;padding:24px;background:#f5f5f4;color:#1c1917;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;line-height:1.5\">\n{body}</body>\n</html>\n"
    )
}

/// Escapes one value for HTML text and quoted attributes.
fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE_PURPOSES: [MailPurpose; 6] = [
        MailPurpose::EmailOtp,
        MailPurpose::Invite,
        MailPurpose::SpaceInvite,
        MailPurpose::Account,
        MailPurpose::EmailChange,
        MailPurpose::Reset,
    ];

    #[test]
    fn english_subjects_stay_byte_identical_to_the_existing_contract() {
        let subjects = [
            (MailPurpose::EmailOtp, "Your Neha sign-in code"),
            (MailPurpose::Invite, "Your Neha invitation code"),
            (MailPurpose::SpaceInvite, "Space invitation code"),
            (MailPurpose::Account, "Your Neha email verification code"),
            (MailPurpose::EmailChange, "Your Neha email change code"),
            (MailPurpose::Reset, "Your Neha password reset code"),
        ];
        for (purpose, subject) in subjects {
            let message = code_message(purpose, MailLocale::En, "neha.test", "123456");
            assert_eq!(message.subject, subject);
        }
    }

    #[test]
    fn locale_selection_and_rendering_keep_the_six_digit_code() {
        assert_eq!(
            MailLocale::from_accept_language(Some("zh-CN,zh;q=0.9")),
            MailLocale::Zh
        );
        assert_eq!(
            MailLocale::from_accept_language(Some("ZH-cn")),
            MailLocale::Zh
        );
        assert_eq!(
            MailLocale::from_accept_language(Some("en-US,en;q=0.9")),
            MailLocale::En
        );
        assert_eq!(
            MailLocale::from_accept_language(Some("fr-FR,zh;q=0.9")),
            MailLocale::En,
            "only the first tag decides"
        );
        assert_eq!(MailLocale::from_accept_language(None), MailLocale::En);

        for purpose in CODE_PURPOSES {
            let english = code_message(purpose, MailLocale::En, "neha.test", "123456");
            let chinese = code_message(purpose, MailLocale::Zh, "neha.test", "123456");
            assert_ne!(english.subject, chinese.subject);
            for message in [&english, &chinese] {
                assert!(
                    message.text.split('\n').any(|line| line == "123456"),
                    "the code stays a standalone line"
                );
                assert!(
                    message.text.starts_with("123456\n"),
                    "the code leads the plain-text preview"
                );
                assert!(message.text.contains("neha.test"), "the domain is named");
                assert!(message.text.contains("10 minutes") || message.text.contains("10 分钟"));
                assert!(message.html.contains("123456"));
                assert!(message.html.contains("letter-spacing:0.16em"));
            }
        }
    }

    #[test]
    fn dynamic_values_are_escaped_in_html() {
        assert_eq!(escape_html("& < > \" '"), "&amp; &lt; &gt; &quot; &#39;");
        let message = code_message(MailPurpose::Account, MailLocale::En, "a&b<c>.test", "1<2>&");
        assert!(message.html.contains("a&amp;b&lt;c&gt;.test"));
        assert!(message.html.contains("1&lt;2&gt;&amp;"));
        assert!(!message.html.contains("a&b<c>.test"));
    }

    #[test]
    fn the_logged_recipient_part_is_only_the_domain() {
        assert_eq!(recipient_domain("owner@example.com"), "example.com");
        assert_eq!(recipient_domain("not-an-address"), "");
    }

    #[test]
    fn only_provider_error_fields_survive_a_failed_answer() {
        let body = "{\"statusCode\":422,\"name\":\"validation_error\",\
                    \"message\":\"The domain is not verified.\",\
                    \"to\":\"owner@example.com\",\"text\":\"Use code 123456\"}";
        let summary = provider_fields(body);
        assert!(summary.contains("validation_error"), "{summary}");
        assert!(summary.contains("domain is not verified"), "{summary}");
        assert!(!summary.contains("owner@example.com"), "{summary}");
        assert!(!summary.contains("123456"), "{summary}");
        assert_eq!(provider_fields("<html>Forbidden</html>"), "");
        assert_eq!(provider_fields("not json"), "");
    }

    #[test]
    fn an_echoed_request_cannot_put_its_secrets_into_a_log() {
        let redacted = redact_secrets(
            "Bearer 123456mail-token and Owner@Example.com used 123456",
            "owner@example.com",
            Some("123456"),
            Some("123456mail-token"),
        );
        assert!(!redacted.contains("123456"), "{redacted}");
        assert!(!redacted.contains("mail-token"), "{redacted}");
        assert!(
            !redacted.to_ascii_lowercase().contains("owner@example.com"),
            "{redacted}"
        );
        assert!(redacted.contains("[token]"), "{redacted}");
        assert!(redacted.contains("[recipient]"), "{redacted}");
        assert_eq!(
            redact_secrets("no secret here", "owner@example.com", None, None),
            "no secret here"
        );
        // The gateway token is whatever the deployment configured; a short one
        // is still a secret an echoed body must not carry.
        let short = redact_secrets(
            "refused Bearer short",
            "owner@example.com",
            Some("123456"),
            Some("short"),
        );
        assert!(!short.contains("short"), "{short}");
        assert!(short.contains("[token]"), "{short}");
    }

    #[test]
    fn the_connectivity_test_names_the_deployment_in_both_languages() {
        for locale in [MailLocale::En, MailLocale::Zh] {
            let message = test_message(locale, "neha.test");
            assert_eq!(message.subject, "Neha mail delivery test (neha.test)");
            assert!(message.text.contains("neha.test"));
            assert!(message.text.contains("Bearer") || message.html.contains("Bearer"));
            assert!(message.html.contains("neha.test"));
        }
        let escaped = test_message(MailLocale::En, "neha&co.test");
        assert!(escaped.html.contains("neha&amp;co.test"));
    }

    #[test]
    fn the_old_address_notice_names_the_deployment_and_carries_no_code_or_link() {
        for locale in [MailLocale::En, MailLocale::Zh] {
            let message = notice_message(locale, "neha.test", Some("old@example.com"));
            assert!(message.text.contains("neha.test"), "{}", message.text);
            assert!(message.text.contains("old@example.com"), "{}", message.text);
            assert!(
                !message.text.contains("http://") && !message.text.contains("https://"),
                "{}",
                message.text
            );
            assert!(
                !message
                    .text
                    .split(|character: char| !character.is_ascii_digit())
                    .any(|digits| digits.len() == 6),
                "the notice must carry no code: {}",
                message.text
            );
            assert!(message.html.contains("neha.test"));
            assert!(message.html.contains("old@example.com"));
        }
        assert_eq!(
            notice_message(MailLocale::En, "neha.test", Some("old@example.com")).subject,
            "Your Neha email address changed"
        );
        // The renderer accepts a caller that knows no previous address, and it
        // still names the deployment without inventing an address.
        let without = notice_message(MailLocale::En, "neha.test", None);
        assert!(without.text.contains("neha.test"));
        assert!(!without.text.contains("This message went to"));
        let escaped = notice_message(MailLocale::En, "neha&co.test", Some("a<b>@example.com"));
        assert!(escaped.html.contains("neha&amp;co.test"));
        assert!(escaped.html.contains("a&lt;b&gt;@example.com"));
    }

    #[test]
    fn terminology_hygiene() {
        let mut messages = Vec::new();
        for purpose in CODE_PURPOSES {
            messages.push(code_message(purpose, MailLocale::Zh, "neha.test", "123456"));
        }
        messages.push(notice_message(
            MailLocale::Zh,
            "neha.test",
            Some("old@example.com"),
        ));
        messages.push(notice_message(MailLocale::Zh, "neha.test", None));
        messages.push(test_message(MailLocale::Zh, "neha.test"));
        for forbidden in [
            "账户",
            "Neha 空间",
            "空间邀请",
            "Operator",
            "\u{51ED}\u{636E}",
            "接管",
            "子智能体",
        ] {
            for message in &messages {
                for body in [&message.subject, &message.text, &message.html] {
                    assert!(!body.contains(forbidden), "{forbidden} in {body}");
                }
            }
        }
    }
}
