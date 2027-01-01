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
    if !server.channels.kind_enabled(connection.kind) {
        return;
    }
    let max_bytes = max_media_bytes_for(connection.kind);
    let max_mib = max_bytes / (1024 * 1024);
    let locale = server
        .channels
        .resolve_locale(&connection, delivery.locale.as_deref())
        .await;
    if file.size > max_bytes {
        let hint = copy::file_too_large(locale, &file.name, max_mib);
        let _ = send_text_inner(server, &connection, &hint).await;
        return;
    }
    let bytes = match read_file(server, &file.sha256, file.size, max_bytes).await {
        FileBody::Bytes(bytes) => bytes,
        FileBody::TooLarge => {
            let Some(current) = result_connection(server, &connection, delivery).await else {
                return;
            };
            let hint = copy::file_too_large(locale, &file.name, max_mib);
            let _ = send_text_inner(server, &current, &hint).await;
            return;
        }
        FileBody::Failed => return,
    };
    let Some(current) = result_connection(server, &connection, delivery).await else {
        return;
    };
    if current.kind == ChannelKind::Weixin && current.last_context_token.trim().is_empty() {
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

fn max_media_bytes_for(kind: ChannelKind) -> u64 {
    match kind {
        ChannelKind::Weixin => MAX_MEDIA_BYTES,
        ChannelKind::Telegram => MAX_TELEGRAM_MEDIA_BYTES,
    }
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
    let result = match connection.kind {
        ChannelKind::Weixin => {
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
            client
                .send_media(
                    &connection.external_user_id,
                    &connection.last_context_token,
                    media,
                )
                .await
        }
        ChannelKind::Telegram => {
            let Ok(client) = server.channels.telegram_client(connection) else {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_failed",
                    notice = notice,
                    error_kind = "token",
                    "an outbound Telegram media message has no usable bot token"
                );
                return false;
            };
            client
                .send_media(&connection.external_user_id, media, None)
                .await
                .map(|_| ())
        }
    };
    match result {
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
                .mark_reauthorization(
                    connection.id,
                    connection.token_generation,
                    crate::channel::ERROR_STALE_TOKEN,
                )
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

/// One MCP App Card summary extracted from a Run's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AppCardSummary {
    pub(super) title: String,
}

/// Extracts an MCP App Card summary from one Message.
fn app_card_summary(message: &MessageView) -> Option<AppCardSummary> {
    let card = message.card.as_ref()?;
    if card.kind != APP_CARD_KIND {
        return None;
    }
    let title = short_field(&message.text, PAGE_TITLE_LIMIT)
        .or_else(|| {
            card.input
                .as_ref()
                .and_then(|v| v.get("title").or_else(|| v.get("name")))
                .and_then(|v| v.as_str())
                .and_then(|s| short_field(s, PAGE_TITLE_LIMIT))
        })
        .unwrap_or_else(|| "App".to_owned());
    Some(AppCardSummary { title })
}

/// Returns whether a declarative `ViewCardInput` offers an action a chat
/// channel cannot reproduce, so its plain-text fallback needs a hint to open
/// Neha.
///
/// Only a prompt draft fill or a copy button needs the client: a link action
/// travels as `label: url` in the reply text, so a Card whose only actions are
/// links stays quiet on the channel.
pub(super) fn view_card_is_interactive(card: &ViewCardInput) -> bool {
    card.actions.iter().any(|action| match action {
        neha::record::ViewCardAction::Prompt { .. } | neha::record::ViewCardAction::Copy { .. } => {
            true
        }
        neha::record::ViewCardAction::Link { .. } => false,
    })
}

/// The Cards and intermediate Files one finished Run carried for external
/// channel delivery.
pub(super) struct FinishedRunCards {
    pub(super) page: Option<FinishedRunPage>,
    pub(super) action: Option<ActionCardInput>,
    pub(super) invitation: Option<Id>,
    pub(super) view_cards: Vec<ViewCardInput>,
    pub(super) task_status_cards: Vec<FinishedTaskStatusCard>,
    pub(super) widget_cards: Vec<WidgetCardInput>,
    pub(super) app_cards: Vec<AppCardSummary>,
    pub(super) files: Vec<Id>,
}

/// The latest Card of each kind and every intermediate File one Run's Messages
/// carried.
#[derive(Default)]
pub(super) struct RunCardScan {
    page: Option<(Seq, PageCardReference)>,
    action: Option<(Seq, ActionCardInput)>,
    invitation: Option<(Seq, InvitationCardReference)>,
    pub(super) view_cards: Vec<(Seq, ViewCardInput)>,
    pub(super) task_status_cards: Vec<(Seq, FinishedTaskStatusCard)>,
    pub(super) widget_cards: Vec<(Seq, WidgetCardInput)>,
    pub(super) app_cards: Vec<(Seq, AppCardSummary)>,
    pub(super) files: Vec<(Seq, Id)>,
}

impl RunCardScan {
    /// Records the Cards one Message of the Run carries when it is newer.
    ///
    /// Legacy helper preserved for unit tests that pass only `run: Id`.
    #[cfg(test)]
    pub(super) fn observe(&mut self, message: &MessageView, run: Id) {
        self.observe_for_run(message, run, None, None);
    }

    /// Records the Cards and Files one Message in the Run window carries.
    ///
    /// MCP App Cards written via `MessageDraft::bot_action_card` store
    /// `message.run = None`; matching `(bot, acting)` inside the Run's seq
    /// window ensures those App Cards are still surfaced on chat channels.
    pub(super) fn observe_for_run(
        &mut self,
        message: &MessageView,
        run: Id,
        bot: Option<Id>,
        acting: Option<Id>,
    ) {
        let belongs_to_run = message.run == Some(run);
        let is_unattached_app_card = message.run.is_none()
            && message
                .card
                .as_ref()
                .is_some_and(|card| card.kind == APP_CARD_KIND)
            && bot.is_some_and(|b| message.author == Author::Bot(b))
            && acting.is_some_and(|a| message.acting == Some(a));

        if !belongs_to_run && !is_unattached_app_card {
            return;
        }
        if let Some(app) = app_card_summary(message)
            && !self.app_cards.iter().any(|(seq, _)| *seq == message.seq)
        {
            self.app_cards.push((message.seq, app));
        }
        if !belongs_to_run {
            return;
        }
        for file_id in message
            .file
            .into_iter()
            .chain(message.files.iter().copied())
        {
            if !self.files.iter().any(|(_, existing)| *existing == file_id) {
                self.files.push((message.seq, file_id));
            }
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
        if let Some(card) = task_status_card(message)
            && !self
                .task_status_cards
                .iter()
                .any(|(seq, _)| *seq == message.seq)
        {
            self.task_status_cards.push((message.seq, card));
        }
        if let Some(card) = widget_card_input(message)
            && !self.widget_cards.iter().any(|(seq, _)| *seq == message.seq)
        {
            self.widget_cards.push((message.seq, card));
        }
    }
}

fn widget_card_input(message: &MessageView) -> Option<WidgetCardInput> {
    let card = message.card.as_ref()?;
    if card.kind != WIDGET_CARD_KIND {
        return None;
    }
    WidgetCardInput::from_json_value(card.input.as_ref()?).ok()
}

/// One Task Status Card collected from a finished Run's Messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FinishedTaskStatusCard {
    /// A single cross-container Task reference.
    Ref {
        /// The persisted Card input.
        reference: neha::record::TaskCardReference,
        /// The live hydration entry, when the read path attached one.
        hydration: Option<neha::surface::TaskStatusEntryHydration>,
    },
    /// A Task/Thread list.
    List {
        /// The persisted Card input.
        input: neha::record::TaskListCardInput,
        /// The live hydration, when the read path attached one.
        hydration: Option<neha::surface::TaskStatusHydration>,
    },
    /// A bound Task's multi-item status.
    Detail {
        /// The persisted Card input.
        input: neha::record::TaskDetailCardInput,
        /// The live hydration entry, when the read path attached one.
        hydration: Option<neha::surface::TaskStatusEntryHydration>,
    },
}

fn task_status_card(message: &MessageView) -> Option<FinishedTaskStatusCard> {
    let card = message.card.as_ref()?;
    let input = card.input.as_ref()?;
    let hydration = message.task_status.as_ref();
    match card.kind.as_str() {
        neha::record::TASK_CARD_KIND => {
            let reference = neha::record::TaskCardReference::from_json_value(input).ok()?;
            Some(FinishedTaskStatusCard::Ref {
                reference,
                hydration: hydration.and_then(|value| value.items.first().cloned()),
            })
        }
        neha::record::TASK_LIST_CARD_KIND => {
            let input = neha::record::TaskListCardInput::from_json_value(input).ok()?;
            Some(FinishedTaskStatusCard::List {
                input,
                hydration: hydration.cloned(),
            })
        }
        neha::record::TASK_DETAIL_CARD_KIND => {
            let input = neha::record::TaskDetailCardInput::from_json_value(input).ok()?;
            Some(FinishedTaskStatusCard::Detail {
                input,
                hydration: hydration.and_then(|value| value.items.first().cloned()),
            })
        }
        _ => None,
    }
}

/// Builds a hydrated Task Status Card for channel delivery. A pruned
/// `task_list` may have one visible item, which the write-time parser refuses;
/// keep the original list input and let the hydration carry the visible rows.
/// A fully pruned (hidden) list renders nothing.
fn hydrated_task_status_card(
    message: &MessageView,
    original_list: Option<&neha::record::TaskListCardInput>,
) -> Option<FinishedTaskStatusCard> {
    let card = message.card.as_ref()?;
    if card.kind == neha::record::TASK_LIST_CARD_KIND {
        let hydration = message.task_status.as_ref();
        if hydration.is_some_and(|value| value.hidden) {
            return None;
        }
        let input = original_list.cloned().or_else(|| {
            card.input
                .as_ref()
                .and_then(|input| neha::record::TaskListCardInput::from_json_value(input).ok())
        })?;
        return Some(FinishedTaskStatusCard::List {
            input,
            hydration: hydration.cloned(),
        });
    }
    task_status_card(message)
}

/// Finds the last Page, action, and invitation Card and every view Card, app
/// Card, and intermediate File one finished Run carried.
pub(super) async fn finished_run_cards(
    server: &SpaceServer,
    run: &RunView,
    upper: Option<Seq>,
) -> FinishedRunCards {
    let mut scan = RunCardScan::default();
    let mut task_status_messages: Vec<MessageView> = Vec::new();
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
            if message.run == Some(run.id)
                && message.card.as_ref().is_some_and(|card| {
                    matches!(
                        card.kind.as_str(),
                        neha::record::TASK_CARD_KIND
                            | neha::record::TASK_LIST_CARD_KIND
                            | neha::record::TASK_DETAIL_CARD_KIND
                    )
                })
                && !task_status_messages
                    .iter()
                    .any(|existing| existing.seq == message.seq)
            {
                task_status_messages.push(message.clone());
            }
            scan.observe_for_run(message, run.id, Some(run.bot), Some(run.acting));
        }
        if !page.has_more || last <= cursor {
            break;
        }
        cursor = last;
    }
    if !task_status_messages.is_empty() {
        let original_lists: std::collections::HashMap<
            neha::seq::Seq,
            neha::record::TaskListCardInput,
        > = task_status_messages
            .iter()
            .filter_map(|message| {
                let card = message.card.as_ref()?;
                if card.kind != neha::record::TASK_LIST_CARD_KIND {
                    return None;
                }
                let input =
                    neha::record::TaskListCardInput::from_json_value(card.input.as_ref()?).ok()?;
                Some((message.seq, input))
            })
            .collect();
        if let Err(error) = crate::commands::task_status::enrich_task_status_cards(
            &server.store,
            &server.state,
            run.acting,
            &mut task_status_messages,
        )
        .await
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.task_status_enrich_failed",
                error = %error,
                "a finished Run's Task Status Cards could not be hydrated"
            );
        }
        scan.task_status_cards.clear();
        for message in &task_status_messages {
            if let Some(card) = hydrated_task_status_card(message, original_lists.get(&message.seq))
            {
                scan.task_status_cards.push((message.seq, card));
            }
        }
    }
    scan.view_cards.sort_by_key(|(seq, _)| *seq);
    scan.task_status_cards.sort_by_key(|(seq, _)| *seq);
    scan.widget_cards.sort_by_key(|(seq, _)| *seq);
    scan.app_cards.sort_by_key(|(seq, _)| *seq);
    scan.files.sort_by_key(|(seq, _)| *seq);
    let view_cards: Vec<ViewCardInput> =
        scan.view_cards.into_iter().map(|(_, card)| card).collect();
    let task_status_cards: Vec<FinishedTaskStatusCard> = scan
        .task_status_cards
        .into_iter()
        .map(|(_, card)| card)
        .collect();
    let widget_cards: Vec<WidgetCardInput> = scan
        .widget_cards
        .into_iter()
        .map(|(_, card)| card)
        .collect();
    let app_cards: Vec<AppCardSummary> = scan.app_cards.into_iter().map(|(_, card)| card).collect();
    let files: Vec<Id> = scan.files.into_iter().map(|(_, file)| file).collect();
    let action = scan.action.map(|(_, card)| card);
    let invitation = scan.invitation.map(|(_, card)| card.invitation_id);
    let Some((_, reference)) = scan.page else {
        return FinishedRunCards {
            page: None,
            action,
            invitation,
            view_cards,
            task_status_cards,
            widget_cards,
            app_cards,
            files,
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
        task_status_cards,
        widget_cards,
        app_cards,
        files,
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
    if !server.channels.kind_enabled(connection.kind)
        || !page_readable(server, page.page, delivery.acting).await
    {
        return;
    }
    let locale = server
        .channels
        .resolve_locale(&connection, delivery.locale.as_deref())
        .await;
    if let Some(origin) = deep_link_origin(server) {
        let text = page_link_text_for(origin.trim_end_matches('/'), page, locale);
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
    let text = page_fallback_text_for(&page.title, summary.as_deref(), locale);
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

#[cfg(test)]
pub(crate) fn page_link_text(origin: &str, page: &FinishedRunPage) -> String {
    page_link_text_for(origin, page, ChannelLocale::Zh)
}

/// Returns the text that opens one Page by its public HTTPS origin.
pub(crate) fn page_link_text_for(
    origin: &str,
    page: &FinishedRunPage,
    locale: ChannelLocale,
) -> String {
    copy::page_link(locale, origin, &page.title, page.page, page.version)
}

#[cfg(test)]
pub(crate) fn page_fallback_text(title: &str, summary: Option<&str>) -> String {
    page_fallback_text_for(title, summary, ChannelLocale::Zh)
}

/// Returns the plain-text fallback line for one Page.
pub(crate) fn page_fallback_text_for(
    title: &str,
    summary: Option<&str>,
    locale: ChannelLocale,
) -> String {
    copy::page_fallback(locale, title, summary)
}

#[cfg(test)]
pub(crate) fn invitation_delivery_text(url: &str) -> String {
    copy::invitation_link(ChannelLocale::Zh, url)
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
    let locale = server
        .channels
        .resolve_locale(&current, delivery.locale.as_deref())
        .await;
    let text = copy::invitation_link(locale, &url);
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

#[cfg(test)]
pub(crate) fn action_guidance_text(target: &ActionTarget) -> String {
    copy::action_guidance(ChannelLocale::Zh, target)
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

#[cfg(test)]
pub(crate) fn action_link_text(origin: &str, target: &ActionTarget) -> String {
    copy::action_link(
        ChannelLocale::Zh,
        origin,
        &encode_query_value(&target.dsl()),
    )
}

#[cfg(test)]
pub(crate) fn action_delivery_text(origin: Option<&str>, target: &ActionTarget) -> String {
    action_delivery_text_for(origin, target, ChannelLocale::Zh)
}

/// Returns the channel line appended for one finished Run's action Card.
pub(crate) fn action_delivery_text_for(
    origin: Option<&str>,
    target: &ActionTarget,
    locale: ChannelLocale,
) -> String {
    // The action DSL cannot carry an Add URL target's destination, so that
    // target always shows its guidance instead of a deep link.
    if let Some(origin) = origin
        && !matches!(target, ActionTarget::PluginAddUrl { .. })
    {
        return copy::action_link(locale, origin, &encode_query_value(&target.dsl()));
    }
    copy::action_guidance(locale, target)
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

async fn read_file(
    server: &Arc<SpaceServer>,
    sha256: &str,
    declared: u64,
    max_bytes: u64,
) -> FileBody {
    if declared > max_bytes {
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
    if length > max_bytes {
        return FileBody::TooLarge;
    }
    let mut bytes = Vec::with_capacity(length.min(max_bytes) as usize);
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
        if (bytes.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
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
