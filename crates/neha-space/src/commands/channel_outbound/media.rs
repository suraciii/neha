//! Channel attachments and cards: File media, Page previews, invitation
//! links, action links, and the HTML summary they fall back to.

use super::*;

/// Sends one Reply File after its text, if the channel can carry it.
///
/// A File larger than the channel's limit leaves the text in place and sends a
/// short hint instead. A media failure never rolls the text back.
pub(super) async fn deliver_file(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    file: &FileView,
    delivery: &ResultDelivery,
) {
    let Some(connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    if !server.channels.enabled() {
        return;
    }
    if file.size > MAX_MEDIA_BYTES {
        let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
        let _ = send_text_inner(server, &connection, &hint).await;
        return;
    }
    let bytes = match read_file(server, &file.sha256, file.size).await {
        FileBody::Bytes(bytes) => bytes,
        FileBody::TooLarge => {
            // Reading the body is asynchronous; the connection may have been
            // reconnected or disconnected while the blob was fetched.
            let Some(current) = result_connection(server, &connection, delivery).await else {
                return;
            };
            let hint = format!("文件「{}」超过 32 MiB，请打开 Neha 客户端查看。", file.name);
            let _ = send_text_inner(server, &current, &hint).await;
            return;
        }
        FileBody::Failed => return,
    };
    // A 32 MiB blob read can take seconds: never upload with a replaced or
    // disconnected account's token.
    let Some(current) = result_connection(server, &connection, delivery).await else {
        return;
    };
    if current.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "file",
            error_kind = "context_token",
            "a Reply File has no context token to answer with"
        );
        return;
    }
    let media = OutboundMedia {
        kind: media_kind(&file.media_type),
        name: file.name.clone(),
        media_type: file.media_type.clone(),
        bytes,
    };
    let _ = send_media_message(server, &current, &media, "file").await;
}

/// Sends one outbound media item through the protocol client.
///
/// A stale token retires the connection; every failure is logged and returns
/// `false` so the caller can fall back or leave earlier delivery untouched.
async fn send_media_message(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    media: &OutboundMedia,
    notice: &'static str,
) -> bool {
    if connection.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = notice,
            error_kind = "context_token",
            "an outbound media message has no context token to answer with"
        );
        return false;
    }
    let Ok(client) = server.channels.client(connection) else {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = notice,
            error_kind = "token",
            "an outbound media message has no usable bot token"
        );
        return false;
    };
    match client
        .send_media(
            &connection.external_user_id,
            &connection.last_context_token,
            media,
        )
        .await
    {
        Ok(()) => {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_sent",
                notice = notice,
                "an outbound media message reached the phone"
            );
            true
        }
        Err(ChannelError::StaleToken) => {
            server
                .channels
                .mark_reauthorization(connection.id, connection.token_generation, "stale token")
                .await;
            false
        }
        Err(_) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = notice,
                error_kind = "protocol",
                "an outbound media message could not be sent"
            );
            false
        }
    }
}

/// Reads one strictly-typed Card input of a kind from a Message.
fn card_input<T: serde::de::DeserializeOwned>(message: &MessageView, kind: &str) -> Option<T> {
    let card = message.card.as_ref()?;
    if card.kind != kind {
        return None;
    }
    serde_json::from_value(card.input.clone()?).ok()
}

/// Returns the Page Card reference of one Message, when it carries one.
pub(super) fn page_card_reference(message: &MessageView) -> Option<PageCardReference> {
    card_input(message, PAGE_CARD_KIND)
}

/// Returns the action Card input of one Message, when it carries one.
fn action_card_input(message: &MessageView) -> Option<ActionCardInput> {
    card_input(message, ACTION_CARD_KIND)
}

/// Returns the invitation Card reference of one Message, when it carries one.
fn invitation_card_reference(message: &MessageView) -> Option<InvitationCardReference> {
    card_input(message, INVITATION_CARD_KIND)
}

/// Returns the declarative view Card input of one Message, when it carries one.
fn view_card_input(message: &MessageView) -> Option<ViewCardInput> {
    let card = message.card.as_ref()?;
    if card.kind != VIEW_CARD_KIND {
        return None;
    }
    ViewCardInput::from_json_value(card.input.as_ref()?).ok()
}

/// The Cards one finished Run carried for external channel delivery.
pub(super) struct FinishedRunCards {
    pub(super) page: Option<FinishedRunPage>,
    pub(super) action: Option<ActionCardInput>,
    pub(super) invitation: Option<Id>,
    pub(super) view_cards: Vec<ViewCardInput>,
}

/// The latest Card of each kind one Run's Messages carried.
#[derive(Default)]
pub(super) struct RunCardScan {
    page: Option<(Seq, PageCardReference)>,
    action: Option<(Seq, ActionCardInput)>,
    invitation: Option<(Seq, InvitationCardReference)>,
    pub(super) view_cards: Vec<(Seq, ViewCardInput)>,
}

impl RunCardScan {
    /// Records the Cards one Message of the Run carries when it is newer.
    pub(super) fn observe(&mut self, message: &MessageView, run: Id) {
        if message.run != Some(run) {
            return;
        }
        if let Some(card) = page_card_reference(message)
            && self.page.as_ref().is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.page = Some((message.seq, card));
        }
        if let Some(card) = action_card_input(message)
            && self
                .action
                .as_ref()
                .is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.action = Some((message.seq, card));
        }
        if let Some(card) = invitation_card_reference(message)
            && self
                .invitation
                .as_ref()
                .is_none_or(|(seq, _)| message.seq > *seq)
        {
            self.invitation = Some((message.seq, card));
        }
        if let Some(card) = view_card_input(message)
            && !self.view_cards.iter().any(|(seq, _)| *seq == message.seq)
        {
            self.view_cards.push((message.seq, card));
        }
    }
}

/// Finds the last Page, action, and invitation Card and every view Card one
/// finished Run carried.
///
/// The projection is paged after the Run's queue cursor up to the terminal
/// event.
pub(super) async fn finished_run_cards(
    server: &SpaceServer,
    run: &RunView,
    upper: Option<Seq>,
) -> FinishedRunCards {
    let mut scan = RunCardScan::default();
    let reader = server.store.reader();
    let mut cursor = run.seq;
    'pages: loop {
        let Ok(page) = reader
            .message_page(neha_record_sql::store::read::MessagePageQuery {
                chat: run.chat,
                thread: None,
                roots_only: false,
                after: Some(cursor),
                before: None,
                message: None,
                limit: 256,
            })
            .await
        else {
            break;
        };
        if page.messages.is_empty() {
            break;
        }
        let mut last = cursor;
        for message in &page.messages {
            if upper.is_some_and(|upper| message.seq >= upper) {
                break 'pages;
            }
            last = message.seq;
            scan.observe(message, run.id);
        }
        if !page.has_more || last <= cursor {
            break;
        }
        cursor = last;
    }
    scan.view_cards.sort_by_key(|(seq, _)| *seq);
    let view_cards: Vec<ViewCardInput> =
        scan.view_cards.into_iter().map(|(_, card)| card).collect();
    let action = scan.action.map(|(_, card)| card);
    let invitation = scan.invitation.map(|(_, card)| card.invitation_id);
    let Some((_, reference)) = scan.page else {
        return FinishedRunCards {
            page: None,
            action,
            invitation,
            view_cards,
        };
    };
    let title = server
        .store
        .reader()
        .page_by_id(reference.page)
        .await
        .ok()
        .flatten()
        .map(|view| view.title);
    let page = FinishedRunPage {
        page: reference.page,
        title: title
            .and_then(|title| short_field(&title, PAGE_TITLE_LIMIT))
            .unwrap_or_else(|| "页面".to_owned()),
        version: reference.version,
    };
    FinishedRunCards {
        page: Some(page),
        action,
        invitation,
        view_cards,
    }
}

/// Delivers one Run Page Card after its text and File.
///
/// A public HTTPS origin gets a short link; otherwise the Space asks the
/// Desktop shell for a PNG preview and sends it as an image, falling back to a
/// plain text line with an HTML-derived summary. Every failure only warns.
pub(super) async fn deliver_page(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    page: &FinishedRunPage,
    delivery: &ResultDelivery,
) {
    let Some(connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    if !server.channels.enabled() || !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    if let Some(origin) = deep_link_origin(server) {
        let text = page_link_text(origin.trim_end_matches('/'), page);
        if let Err(error) = send_text_inner(server, &connection, &text).await {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "page",
                error = %error,
                "a Page link could not be sent"
            );
        }
        return;
    }
    if let Some(bytes) = server
        .page_previews
        .preview(server, page.page, connection.user_id)
        .await
        && !bytes.is_empty()
        && bytes.len() as u64 <= PAGE_PREVIEW_LIMIT
    {
        // The preview wait can be several seconds: revalidate the connection
        // and the Page access before using the rendered bytes.
        let Some(current) = result_connection(server, &connection, delivery).await else {
            return;
        };
        if !page_readable(server, page.page, delivery.acting).await {
            return;
        }
        let media = OutboundMedia {
            kind: MediaKind::Image,
            name: format!("page-{}.png", page.page),
            media_type: "image/png".to_owned(),
            bytes: bytes.to_vec(),
        };
        if send_media_message(server, &current, &media, "page").await {
            return;
        }
    }
    if result_connection(server, &connection, delivery)
        .await
        .is_none()
    {
        return;
    }
    if !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    let summary = page_summary(server, page.page, delivery.acting).await;
    // The summary read is another wait: recheck both the connection and the
    // Page before the fallback text leaves.
    let Some(current) = result_connection(server, &connection, delivery).await else {
        return;
    };
    if !page_readable(server, page.page, delivery.acting).await {
        return;
    }
    let text = page_fallback_text(&page.title, summary.as_deref());
    if let Err(error) = send_text_inner(server, &current, &text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "page",
            error = %error,
            "a Page fallback line could not be sent"
        );
    }
}

/// Whether the acting User may read the Page right now.
async fn page_readable(server: &SpaceServer, page: Id, acting: Id) -> bool {
    let Ok(Some(view)) = server.store.reader().page_by_id(page).await else {
        return false;
    };
    server
        .state
        .read()
        .is_ok_and(|state| state.can_read_page(&view.access, view.owner, view.chat, acting))
}

/// Returns the text that opens one Page by its public HTTPS origin.
pub(crate) fn page_link_text(origin: &str, page: &FinishedRunPage) -> String {
    format!(
        "页面：{}\n{}/api/pages/{}/content?v={}",
        page.title,
        origin.trim_end_matches('/'),
        page.page,
        page.version
    )
}

/// Returns the plain-text fallback line for one Page.
pub(crate) fn page_fallback_text(title: &str, summary: Option<&str>) -> String {
    match summary.map(str::trim).filter(|summary| !summary.is_empty()) {
        Some(summary) => format!("已生成页面：{title}（{summary}），请打开 Neha 客户端查看。"),
        None => format!("已生成页面：{title}，请打开 Neha 客户端查看。"),
    }
}

/// Returns the text one directly delivered invitation link carries.
pub(crate) fn invitation_delivery_text(url: &str) -> String {
    format!("空间邀请链接：{url}")
}

/// Resolves one invitation's derived link for the acting User's subject.
///
/// The subject comes from the delegated identity bound to the acting User;
/// every failure only warns and returns no link so a channel delivery never
/// feeds a URL back into the Model or the record.
pub(crate) async fn resolve_invitation_url(
    identity: &crate::identity::Identity,
    directory: &dyn crate::seam::SpaceDirectory,
    space_id: &str,
    acting: Id,
    invitation_id: Id,
) -> Option<String> {
    let subject = match identity.delegated_subject(acting).await {
        Ok(Some(subject)) => subject,
        Ok(None) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error_kind = "subject",
                "the acting User has no delegated subject for an invitation link"
            );
            return None;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error_kind = "identity",
                error = %error,
                "the acting User's delegated subject could not be read"
            );
            return None;
        }
    };
    match directory
        .invitation_url_for_subject(space_id, &subject, invitation_id)
        .await
    {
        Ok(url) => Some(url),
        Err(error) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "invitation",
                error = %error.message,
                "an invitation link could not be derived for the phone"
            );
            None
        }
    }
}

/// Sends one invitation Card's derived link once to the acting admin's WeChat.
pub(super) fn take_invitation_id(delivery: &mut ResultDelivery) -> Option<Id> {
    delivery.invitation.take()
}

pub(super) async fn deliver_invitation(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    delivery: &mut ResultDelivery,
) {
    let Some(invitation_id) = take_invitation_id(delivery) else {
        return;
    };
    let Some(_connection) = result_connection(server, expected, delivery).await else {
        return;
    };
    let Some(url) = resolve_invitation_url(
        &server.identity,
        server.directory.as_ref(),
        &server.space_id,
        delivery.acting,
        invitation_id,
    )
    .await
    else {
        return;
    };
    let Some(current) = result_connection(server, expected, delivery).await else {
        return;
    };
    let text = invitation_delivery_text(&url);
    if let Err(error) = send_text_inner(server, &current, &text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "invitation",
            error = %error,
            "an invitation link could not be sent to the phone"
        );
    }
}

/// Returns the honest Local path guidance for one action target.
pub(crate) fn action_guidance_text(target: &ActionTarget) -> String {
    let path = match target {
        ActionTarget::Settings { section, add } => {
            let label = match section {
                SettingsSection::Preferences => "偏好设置",
                SettingsSection::Models => "模型",
                SettingsSection::Computers => "个人电脑",
                SettingsSection::Channels => "消息通道",
                SettingsSection::Approvals => "审批",
                SettingsSection::Usage => "我的用量",
                SettingsSection::Vault => "凭证库",
                SettingsSection::Account => "账号与安全",
                SettingsSection::General => "常规",
                SettingsSection::Members => "成员",
            };
            if *section == SettingsSection::Computers && *add {
                format!("设置 → {label} → 添加电脑")
            } else {
                format!("设置 → {label}")
            }
        }
        ActionTarget::RemoteAccess => {
            return "请在电脑上的 Neha 桌面端中打开「远程访问」设置".to_owned();
        }
        ActionTarget::PluginsTab { tab } => format!(
            "插件 → {}",
            match tab {
                PluginsTab::Discover => "发现",
                PluginsTab::Added => "已添加",
            }
        ),
        ActionTarget::Plugin { plugin } => format!("插件 → {plugin}"),
        ActionTarget::Automations => "自动化".to_owned(),
        ActionTarget::Board { board_id, open } => match open {
            BoardOpen::View => format!("看板 {board_id}"),
            BoardOpen::Share => format!("看板 {board_id} 的看板设置"),
        },
        ActionTarget::Group { group_id, open } => match open {
            GroupOpen::View => format!("群聊 {group_id}"),
            GroupOpen::Members => format!("群聊 {group_id} 的成员"),
        },
    };
    format!("请在电脑上的 Neha 中打开「{path}」")
}

/// Percent-encodes one query value, keeping only RFC 3986 unreserved bytes.
fn encode_query_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Returns the Hosted link line for one action target.
pub(crate) fn action_link_text(origin: &str, target: &ActionTarget) -> String {
    format!(
        "点开可在 Neha 中打开对应入口：{}/?action={}",
        origin.trim_end_matches('/'),
        encode_query_value(&target.dsl())
    )
}

/// Returns the channel line appended for one finished Run's action Card.
pub(crate) fn action_delivery_text(origin: Option<&str>, target: &ActionTarget) -> String {
    match origin {
        Some(origin) => action_link_text(origin, target),
        None => action_guidance_text(target),
    }
}

/// Reads a short plain-text summary of the Page's current HTML body.
async fn page_summary(server: &SpaceServer, page: Id, acting: Id) -> Option<String> {
    if !page_readable(server, page, acting).await {
        return None;
    }
    let sha256 = server
        .store
        .reader()
        .page_by_id(page)
        .await
        .ok()
        .flatten()?
        .sha256;
    let bytes = server.blobs.get(&sha256).await.ok()?;
    // Access can be revoked while the blob read is in flight; never derive or
    // return a summary for a Page the acting User no longer reads.
    if !page_readable(server, page, acting).await {
        return None;
    }
    let html = std::str::from_utf8(&bytes).ok()?;
    html_summary(html, PAGE_SUMMARY_LIMIT)
}

/// Strips tags and script/style bodies from one HTML document, collapses
/// whitespace, and returns at most `limit` characters of readable text.
pub(crate) fn html_summary(html: &str, limit: usize) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut text = String::new();
    let mut index = 0;
    while index < html.len() {
        let Some(relative) = html[index..].find('<') else {
            text.push_str(&html[index..]);
            break;
        };
        let tag_start = index + relative;
        text.push_str(&html[index..tag_start]);
        // One tag boundary separates adjacent block text such as
        // `</h1><p>`; whitespace collapsing trims the extra space later.
        text.push(' ');
        if lower[tag_start..].starts_with("<!--") {
            match html[tag_start + 4..].find("-->") {
                Some(end) => {
                    index = tag_start + 4 + end + 3;
                    continue;
                }
                None => break,
            }
        }
        let Some(relative_end) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + relative_end;
        let inner = lower[tag_start + 1..tag_end].trim_start();
        let closes_tag = inner.starts_with('/');
        let name = inner
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '/')
            .next()
            .unwrap_or_default();
        // A closing tag is never an opening body: `</script>` must not start a
        // second script scan that swallows the text after it.
        if !closes_tag && (name == "script" || name == "style") {
            let closing = format!("</{name}");
            let Some(end_relative) = lower[tag_end + 1..].find(&closing) else {
                break;
            };
            let closing_start = tag_end + 1 + end_relative;
            match html[closing_start..].find('>') {
                Some(close_end) => {
                    index = closing_start + close_end + 1;
                    continue;
                }
                None => break,
            }
        }
        index = tag_end + 1;
    }
    let decoded = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let collapsed = one_line(&decoded);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_chars(&collapsed, limit))
    }
}

/// One File body read for a channel message.
enum FileBody {
    /// The complete plaintext bytes.
    Bytes(Vec<u8>),
    /// The File exceeds what the channel carries.
    TooLarge,
    /// The read failed; the text already delivered stands.
    Failed,
}

async fn read_file(server: &Arc<SpaceServer>, sha256: &str, declared: u64) -> FileBody {
    if declared > MAX_MEDIA_BYTES {
        return FileBody::TooLarge;
    }
    let stream = match server.blobs.get_stream(sha256).await {
        Ok(stream) => stream,
        Err(_) => {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_failed",
                notice = "file",
                error_kind = "blob",
                "a Reply File could not be opened"
            );
            return FileBody::Failed;
        }
    };
    let BlobStream::Read { length, mut stream } = stream else {
        return FileBody::Failed;
    };
    if length > MAX_MEDIA_BYTES {
        return FileBody::TooLarge;
    }
    let mut bytes = Vec::with_capacity(length.min(MAX_MEDIA_BYTES) as usize);
    use futures_util::StreamExt as _;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_failed",
                    notice = "file",
                    error_kind = "blob",
                    "a Reply File body could not be read"
                );
                return FileBody::Failed;
            }
        };
        if (bytes.len() as u64).saturating_add(chunk.len() as u64) > MAX_MEDIA_BYTES {
            return FileBody::TooLarge;
        }
        bytes.extend_from_slice(&chunk);
    }
    FileBody::Bytes(bytes)
}

/// Infers what the channel calls a File from its media type.
pub(super) fn media_kind(media_type: &str) -> MediaKind {
    let media_type = media_type.to_ascii_lowercase();
    if media_type.starts_with("image/") {
        MediaKind::Image
    } else if media_type.starts_with("audio/") || media_type.starts_with("voice/") {
        MediaKind::Voice
    } else if media_type.starts_with("video/") {
        MediaKind::Video
    } else {
        MediaKind::File
    }
}

/// A short reason for one skipped delivery, for the log only.
pub(super) fn skip_reason(
    muted: bool,
    connection: &ChannelConnection,
    suppressed: bool,
) -> &'static str {
    if muted {
        "muted"
    } else if suppressed {
        "presence"
    } else if connection.sync_mode == SyncMode::WechatOnly {
        "wechat_only"
    } else if connection.status != ChannelStatus::Active {
        "inactive"
    } else if !connection.proactive_window_open(now_micros()) {
        "window_closed"
    } else {
        "short_run"
    }
}

/// Refuses an origin a phone must not open.
///
/// Only an HTTPS origin reaches WeChat, and a loopback name or IP never does:
/// it would name the phone itself, not the Space.
pub(crate) fn phone_origin(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let trimmed = host.trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.to_ascii_lowercase().ends_with(".localhost")
    {
        return None;
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        let is_loopback = match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        };
        if is_loopback {
            return None;
        }
    }
    Some(origin.to_owned())
}

/// Returns the HTTPS origin a waiting card links to, when it has one.
pub(super) fn deep_link_origin(server: &SpaceServer) -> Option<String> {
    server
        .external_origin
        .as_deref()
        .and_then(phone_origin)
        .or_else(|| phone_origin(&server.browser_origin()))
}
