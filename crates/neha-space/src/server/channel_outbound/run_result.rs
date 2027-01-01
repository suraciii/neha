//! Finished-Run delivery: resolving the channel-bound connection, then
//! delivering a Run's text, Files, Pages, invitations, and action links.

use super::*;

use neha::record::ViewCardAction;

/// The Run fields one finished result reads from the projection.
pub(super) struct FinishedRun {
    pub(super) chat: Id,
    pub(super) bot: Id,
    acting: Id,
    started_at: Option<Timestamp>,
    /// Automation or Automation started the Run.
    automation: bool,
    /// Optional BCP-47 locale captured on the Run.
    locale: Option<String>,
    reply_text: Option<String>,
    /// Every File attached to the final reply, sent mid-Run via `neha file
    /// send`, or embedded in one of the Run's view Cards.
    pub(super) reply_files: Vec<FileView>,
    /// The last Page Card the Run's reply Messages carried, when one did.
    page: Option<FinishedRunPage>,
    /// The last action Card the Run's reply Messages carried, when one did.
    action: Option<ActionCardInput>,
    /// The last invitation Card the Run's reply Messages carried, when one did.
    invitation: Option<Id>,
    /// Any declarative view Cards the Run's reply Messages carried, in order.
    view_cards: Vec<ViewCardInput>,
    /// Any inline interactive widget Cards the Run's reply Messages carried, in order.
    widget_cards: Vec<WidgetCardInput>,
    /// Any MCP app Cards emitted during the Run (including `message.run = None`).
    app_cards: Vec<AppCardSummary>,
}

/// One Page Card a finished Run's reply showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinishedRunPage {
    pub(crate) page: Id,
    pub(crate) title: String,
    pub(crate) version: u32,
}

/// Chooses the connection that answers one notice.
///
/// A Run the channel started answers through the connection that started it,
/// even after the target Bot changed. A Run the channel did not start may use
/// the acting User's connection only while that connection targets the Run's
/// Bot; a proactive message must never carry an unrelated Bot's work into a
/// WeChat conversation.
#[cfg(test)]
pub(super) fn reply_connection_id(
    origin: Option<Id>,
    acting_connection: Option<(Id, Option<Id>)>,
    bot: Id,
) -> Option<Id> {
    match origin {
        Some(origin) => Some(origin),
        None => acting_connection
            .filter(|(_, target)| *target == Some(bot))
            .map(|(connection, _)| connection),
    }
}

/// The prefix that marks a reply whose Run used another Bot than the target.
pub(crate) fn cross_bot_prefix(name: Option<&str>) -> String {
    format!("[{}] ", name.unwrap_or("Bot"))
}

/// Returns the display name of one Bot, when it still exists.
pub(super) fn bot_display_name(server: &SpaceServer, bot: Id) -> Option<String> {
    server
        .state
        .read()
        .ok()
        .and_then(|state| state.bots.get(&bot).map(|view| view.name.clone()))
}

pub(super) async fn deliver_run_finished(
    server: &Arc<SpaceServer>,
    event: &Event,
    deliveries: &mut DeliveryPool,
) {
    let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) else {
        return;
    };
    let origin = server
        .store
        .channels()
        .channel_run_origin(data.run)
        .await
        .ok()
        .flatten();
    // Every terminal status ends the Run, but only a succeeded or failed one
    // sends a result. The origin row ends in all of them; a cancelled Run
    // otherwise leaks it forever.
    if matches!(data.status, RunStatus::Succeeded | RunStatus::Failed) {
        deliver_finished_result(server, event, &data, origin, deliveries).await;
    }
    if origin.is_some()
        && let Err(error) = server
            .store
            .channels()
            .delete_channel_run_origin(data.run)
            .await
    {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.origin_cleanup_failed",
            error = %error,
            "a finished Run's channel origin could not be removed"
        );
    }
    // The Run is over: a later reply can no longer be suppressed by a
    // takeover it no longer has.
    server.presence.clear_run_ui_interacted(data.run);
}

/// One finished Run's delivery facts, rechecked after any asynchronous wait.
#[derive(Clone)]
pub(super) struct ResultDelivery {
    pub(super) origin: Option<Id>,
    pub(super) run: Id,
    pub(super) acting: Id,
    pub(super) bot: Id,
    pub(super) chat: Id,
    pub(super) long_run: bool,
    pub(super) automation: bool,
    pub(super) locale: Option<String>,
    pub(super) text: String,
    pub(super) files: Vec<FileView>,
    pub(super) page: Option<FinishedRunPage>,
    pub(super) invitation: Option<Id>,
}

/// Returns the connection when its cached row is still the same live binding.
///
/// A reconnect changes the token generation and a disconnect removes the row;
/// work cloned before an asynchronous wait must not reach a replaced or gone
/// WeChat account.
pub(super) async fn current_connection(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
) -> Option<ChannelConnection> {
    server.channels.refresh_connection(expected.id).await.ok()?;
    let current = server.channels.connection(expected.id)?;
    (current.user_id == expected.user_id
        && current.token_generation == expected.token_generation
        && current.external_user_id == expected.external_user_id
        && !matches!(
            current.status,
            ChannelStatus::ReauthRequired | ChannelStatus::Disabled
        ))
    .then_some(current)
}

/// Revalidates one result's connection and delivery matrix before sending.
///
/// A channel-started Chat Run answers through its origin connection even after
/// a target switch; a proactive result needs the current connection, its
/// target Bot, an open window, and no mute or desktop lease.
pub(super) async fn result_connection(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    delivery: &ResultDelivery,
) -> Option<ChannelConnection> {
    let current = current_connection(server, expected).await?;
    if current.user_id != delivery.acting {
        return None;
    }
    let Ok(state) = server.state.read() else {
        return None;
    };
    if delivery.origin == Some(current.id) {
        if server
            .presence
            .suppresses_channel_run(delivery.run, delivery.acting, delivery.chat)
        {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = "ui_taken_over",
                "a channel-started Run was taken over in Neha"
            );
            return None;
        }
        if current.kind == ChannelKind::Weixin && current.last_context_token.trim().is_empty() {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = "no_context_token",
                "a channel-started Run has no context token to answer with"
            );
            return None;
        }
        return Some(current);
    }
    if current.target_bot(&state) != Some(delivery.bot) {
        return None;
    }
    let suppressed = server
        .presence
        .suppresses(delivery.acting, NoticeKind::Result, delivery.chat);
    let muted = state.notification_muted(
        delivery.acting,
        NotificationScope::Bot { bot: delivery.bot },
        Some(delivery.bot),
    );
    let decision = delivery_decision(DeliveryInput {
        origin: false,
        kind: DeliveryKind::Result {
            long_run: delivery.long_run,
            automation: delivery.automation,
        },
        suppressed,
        muted,
        mode: current.sync_mode,
        window_open: current.proactive_window_open(now_micros()),
        active: current.status == ChannelStatus::Active,
    });
    (decision != Delivery::Skip).then_some(current)
}

/// Sends one result off the outbound loop, rechecking its connection first.
async fn deliver_result_task(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    mut delivery: ResultDelivery,
) {
    // One result's text, File, and Page image stay one contiguous run in the
    // WeChat conversation, serialized against every other message to this
    // connection.
    let _send = server.channels.lock_send(expected.id).await;
    let Some(connection) = result_connection(server, expected, &delivery).await else {
        return;
    };
    if let Err(error) = send_text_inner(server, &connection, &delivery.text).await {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "result",
            error = %error,
            "a finished Run result could not be sent"
        );
        deliver_invitation(server, &connection, &mut delivery).await;
        return;
    }
    tracing::debug!(
        target: "neha::channel",
        event = "channel.delivery_sent",
        notice = "result",
        "a finished Run result reached the phone"
    );
    for file in &delivery.files {
        deliver_file(server, &connection, file, &delivery).await;
    }
    if let Some(page) = &delivery.page {
        deliver_page(server, &connection, page, &delivery).await;
    }
    deliver_invitation(server, &connection, &mut delivery).await;
}

/// Delivers one finished Run's result to every qualifying bound channel of the
/// acting User (or exclusively to the origin connection if channel-started).
async fn deliver_finished_result(
    server: &Arc<SpaceServer>,
    event: &Event,
    data: &RunFinished,
    origin: Option<Id>,
    deliveries: &mut DeliveryPool,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(run) = finished_run(server, data, Some(event.seq)).await else {
        return;
    };
    let candidate_ids: Vec<Id> = match origin {
        Some(connection_id) => vec![connection_id],
        None => server
            .state
            .read()
            .ok()
            .map(|state| {
                server
                    .channels
                    .connections_for(run.acting)
                    .into_iter()
                    .filter(|connection| connection.target_bot(&state) == Some(run.bot))
                    .map(|connection| connection.id)
                    .collect()
            })
            .unwrap_or_default(),
    };
    if candidate_ids.is_empty() {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = "target_bot",
            "a finished Run has no channel connection bound to its Bot"
        );
        return;
    }
    let suppressed = server
        .presence
        .suppresses(run.acting, NoticeKind::Result, run.chat);
    let long_run = run.started_at.is_some_and(|started| {
        event
            .at
            .as_microseconds()
            .saturating_sub(started.as_microseconds())
            > LONG_RUN_US
    });
    let origin_url = deep_link_origin(server);

    for connection_id in candidate_ids {
        if server
            .channels
            .refresh_connection(connection_id)
            .await
            .is_err()
        {
            continue;
        }
        let Some(connection) = server.channels.connection(connection_id) else {
            continue;
        };
        let (target_bot, muted) = {
            let Ok(state) = server.state.read() else {
                continue;
            };
            (
                connection.target_bot(&state),
                state.notification_muted(
                    run.acting,
                    NotificationScope::Bot { bot: run.bot },
                    Some(run.bot),
                ),
            )
        };
        if origin.is_none() && target_bot != Some(run.bot) {
            continue;
        }
        if origin == Some(connection.id)
            && server
                .presence
                .suppresses_channel_run(data.run, run.acting, run.chat)
        {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = "ui_taken_over",
                "a channel-started Run was taken over in Neha"
            );
            continue;
        }
        let window_open = connection.proactive_window_open(now_micros());
        let decision = delivery_decision(DeliveryInput {
            origin: origin == Some(connection.id),
            kind: DeliveryKind::Result {
                long_run,
                automation: run.automation,
            },
            suppressed,
            muted,
            mode: connection.sync_mode,
            window_open,
            active: connection.status == ChannelStatus::Active,
        });
        if decision == Delivery::Skip {
            if connection.kind == ChannelKind::Weixin
                && connection.status == ChannelStatus::Active
                && connection.sync_mode == SyncMode::Smart
                && !muted
                && !suppressed
                && !window_open
                && (long_run || run.automation || origin == Some(connection.id))
            {
                let locale = server
                    .channels
                    .resolve_locale(&connection, run.locale.as_deref())
                    .await;
                let bot_label =
                    bot_display_name(server, run.bot).unwrap_or_else(|| "Bot".to_owned());
                let (kind, summary) = if data.status == RunStatus::Failed {
                    let msg = match locale {
                        ChannelLocale::Zh => format!("[{bot_label}] 运行失败"),
                        ChannelLocale::En => format!("[{bot_label}] Run failed"),
                    };
                    ("error", msg)
                } else {
                    let msg = match locale {
                        ChannelLocale::Zh => format!("[{bot_label}] 运行已完成"),
                        ChannelLocale::En => format!("[{bot_label}] Run finished"),
                    };
                    ("result", msg)
                };
                server
                    .channels
                    .record_missed_notice(connection.id, kind, summary)
                    .await;
            }
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = skip_reason(muted, &connection, suppressed),
                "a finished Run did not reach the phone"
            );
            continue;
        }
        if origin == Some(connection.id)
            && connection.kind == ChannelKind::Weixin
            && connection.last_context_token.trim().is_empty()
        {
            tracing::warn!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "result",
                reason = "no_context_token",
                "a channel-started Run has no context token to answer with"
            );
            continue;
        }
        let locale = server
            .channels
            .resolve_locale(&connection, run.locale.as_deref())
            .await;
        let text = if data.status == RunStatus::Failed {
            let raw_error = data.error.as_deref().unwrap_or_default();
            let error_code = data
                .error_code
                .as_deref()
                .or_else(|| neha_record::state::runs::legacy_error_code(raw_error));
            copy::localized_run_failure(locale, error_code, raw_error)
        } else {
            compose_finished_reply_text_with_widgets(
                run.reply_text.as_deref(),
                &run.view_cards,
                &run.widget_cards,
                &run.app_cards,
                origin_url.as_deref(),
                locale,
            )
        };
        let text = if target_bot != Some(run.bot) {
            format!(
                "{}{text}",
                cross_bot_prefix(bot_display_name(server, run.bot).as_deref())
            )
        } else {
            text
        };
        let text = match &run.action {
            Some(action) => {
                let hint = action_delivery_text_for(origin_url.as_deref(), &action.target, locale);
                format!("{text}\n\n{hint}")
            }
            None => text,
        };
        let delivery = ResultDelivery {
            origin,
            run: data.run,
            acting: run.acting,
            bot: run.bot,
            chat: run.chat,
            long_run,
            automation: run.automation,
            locale: run.locale.clone(),
            text,
            files: run.reply_files.clone(),
            page: run.page.clone(),
            invitation: run.invitation,
        };
        let server = Arc::clone(server);
        let connection = connection.clone();
        deliveries
            .spawn(async move {
                deliver_result_task(&server, &connection, delivery).await;
            })
            .await;
    }
}

/// Whether one Conversation is the private Chat a 1:1 channel carries.
///
/// A Group, a standalone Board, or a legacy Board never reaches the phone: the
/// channel's contract is one User's Chat with one Bot.
pub(super) fn private_chat(state: &neha_record::state::State, conversation: Id) -> bool {
    state.chats.contains_key(&conversation)
}

/// Whether the 1:1 channel carries work from one Conversation.
///
/// The channel carries one User's private Chat with one Bot; a Group, a
/// standalone Board, and a legacy Board all fail closed.
fn channel_container_allowed(server: &SpaceServer, chat: Id) -> bool {
    server
        .state
        .read()
        .is_ok_and(|state| private_chat(&state, chat))
}

/// Reads the Run and its reply from the projection.
///
/// The reducer moves a terminal Run, its Questions, and the cold Message and
/// File history out of Hot state, so the projection is the only source still
/// holding them when the event is delivered.
pub(super) async fn finished_run(
    server: &SpaceServer,
    data: &RunFinished,
    upper: Option<Seq>,
) -> Option<FinishedRun> {
    let reader = server.store.reader();
    let run = reader.run_by_id(data.run).await.ok().flatten()?;
    // A quiet Watcher check and a Subagent's own Run are not User-facing work.
    if run.quiet || run.subagent.is_some() {
        return None;
    }
    // The channel is one User's private Chat with one Bot. Nothing shared or
    // Board-shaped may leak into it.
    if !channel_container_allowed(server, run.chat) {
        return None;
    }
    let reply = data.reply.or(run.reply);
    let message = match reply {
        Some(reply) => reader.message_by_id(reply).await.ok().flatten(),
        None => None,
    };
    let FinishedRunCards {
        page,
        action,
        invitation,
        view_cards,
        widget_cards,
        app_cards,
        files: scanned_files,
    } = finished_run_cards(server, &run, upper).await;
    // Collect intermediate Run files (e.g. `neha file send`) plus every file on
    // the final reply (`message.file` and `message.files`), deduplicated in order.
    let mut file_ids = Vec::new();
    for file_id in scanned_files {
        if !file_ids.contains(&file_id) {
            file_ids.push(file_id);
        }
    }
    if let Some(msg) = &message {
        for file_id in msg.file.into_iter().chain(msg.files.iter().copied()) {
            if !file_ids.contains(&file_id) {
                file_ids.push(file_id);
            }
        }
    }
    let mut reply_files = Vec::new();
    for file_id in file_ids.into_iter().take(MAX_MESSAGE_FILES) {
        if let Ok(Some(file)) = reader.file_by_id(file_id).await
            && !reply_files
                .iter()
                .any(|existing: &FileView| existing.id == file.id)
        {
            reply_files.push(file);
        }
    }
    // Images a view Card embeds are part of the Run's result: resolve them
    // strictly inside the Run's own Conversation, keep only safe raster
    // images, and deduplicate them against the Files already on the reply.
    let mut card_image_ids = Vec::new();
    for card in &view_cards {
        for file_id in card.image_ids() {
            if !card_image_ids.contains(&file_id) {
                card_image_ids.push(file_id);
            }
        }
    }
    if !card_image_ids.is_empty() && reply_files.len() < MAX_MESSAGE_FILES {
        let scoped = match reader
            .files_in_scope(run.chat, card_image_ids.clone())
            .await
        {
            Ok(scoped) => scoped,
            Err(error) => {
                // The reply text already carries the Card's links; a read
                // failure only costs the pictures, never the whole answer.
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.card_image_scope_fail",
                    error = %error,
                    "a failed Card image lookup leaves the pictures out of the reply"
                );
                Default::default()
            }
        };
        for file_id in card_image_ids {
            if reply_files.len() >= MAX_MESSAGE_FILES {
                break;
            }
            let Some(file) = scoped.get(&file_id) else {
                continue;
            };
            if !neha::file::is_safe_raster_image_media_type(&file.media_type)
                || reply_files.iter().any(|existing| existing.id == file.id)
            {
                continue;
            }
            reply_files.push(file.clone());
        }
    }
    // A silent Automation Run that chose NO_REPLY has no Message, File, or
    // Card to send. It must not compose the fallback text for an empty result.
    if run.origin == RunOrigin::Automation
        && data.status == RunStatus::Succeeded
        && reply.is_none()
        && reply_files.is_empty()
        && page.is_none()
        && action.is_none()
        && invitation.is_none()
        && view_cards.is_empty()
        && widget_cards.is_empty()
        && app_cards.is_empty()
    {
        return None;
    }
    Some(FinishedRun {
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        started_at: run.started_at,
        automation: run.origin == RunOrigin::Automation || run.automation.is_some(),
        locale: run.locale,
        reply_text: message.map(|message| message.text),
        reply_files,
        page,
        action,
        invitation,
        view_cards,
        widget_cards,
        app_cards,
    })
}

#[cfg(test)]
pub(super) fn compose_finished_reply_text(
    reply_text: Option<&str>,
    view_cards: &[ViewCardInput],
) -> String {
    compose_finished_reply_text_for(reply_text, view_cards, &[], None, ChannelLocale::Zh)
}

/// Composes one succeeded Run's outbound channel text from its prose reply,
/// declarative view Cards, and MCP app Cards.
#[cfg(test)]
pub(super) fn compose_finished_reply_text_for(
    reply_text: Option<&str>,
    view_cards: &[ViewCardInput],
    app_cards: &[AppCardSummary],
    origin: Option<&str>,
    locale: ChannelLocale,
) -> String {
    compose_finished_reply_text_with_widgets(reply_text, view_cards, &[], app_cards, origin, locale)
}

/// Composes one succeeded Run's outbound channel text from its prose reply,
/// declarative view Cards, interactive widget Cards, and MCP app Cards.
pub(super) fn compose_finished_reply_text_with_widgets(
    reply_text: Option<&str>,
    view_cards: &[ViewCardInput],
    widget_cards: &[WidgetCardInput],
    app_cards: &[AppCardSummary],
    origin: Option<&str>,
    locale: ChannelLocale,
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(reply) = reply_text.map(str::trim).filter(|text| !text.is_empty()) {
        blocks.push(reply.to_owned());
    }
    let mut any_interactive_view = false;
    let mut link_lines: Vec<String> = Vec::new();
    for card in view_cards {
        if view_card_is_interactive(card) {
            any_interactive_view = true;
        }
        let plain = card.plain_text();
        if !plain.trim().is_empty() {
            blocks.push(plain);
        }
        for line in view_card_link_lines(card) {
            if !link_lines.contains(&line) {
                link_lines.push(line);
            }
        }
    }
    if !link_lines.is_empty() {
        blocks.push(link_lines.join("\n"));
    }
    if any_interactive_view {
        blocks.push(copy::interactive_view_card_hint(locale, origin));
    }
    for widget in widget_cards {
        blocks.push(copy::widget_card_summary(
            locale,
            &widget.title,
            widget.description.as_deref(),
            origin,
        ));
    }
    for app in app_cards {
        blocks.push(copy::app_card_summary(locale, &app.title, origin));
    }
    if blocks.is_empty() {
        copy::run_completed_fallback(locale).to_owned()
    } else {
        blocks.join("\n\n")
    }
}

/// Returns the footer link actions of one view Card as `label: url` lines.
fn view_card_link_lines(card: &ViewCardInput) -> Vec<String> {
    card.actions
        .iter()
        .filter_map(|action| match action {
            ViewCardAction::Link { label, url } => Some(format!("{label}: {url}")),
            ViewCardAction::Prompt { .. } | ViewCardAction::Copy { .. } => None,
        })
        .collect()
}
