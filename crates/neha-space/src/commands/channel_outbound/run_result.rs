//! Finished-Run delivery: resolving the channel-bound connection, then
//! delivering a Run's text, Files, Pages, invitations, and action links.

use super::*;

/// The Run fields one finished result reads from the projection.
pub(super) struct FinishedRun {
    pub(super) chat: Id,
    pub(super) bot: Id,
    acting: Id,
    started_at: Option<Timestamp>,
    /// Standing Work or Automation started the Run.
    automation: bool,
    reply_text: Option<String>,
    reply_file: Option<FileView>,
    /// The last Page Card the Run's reply Messages carried, when one did.
    page: Option<FinishedRunPage>,
    /// The last action Card the Run's reply Messages carried, when one did.
    action: Option<ActionCardInput>,
    /// The last invitation Card the Run's reply Messages carried, when one did.
    invitation: Option<Id>,
    /// Any declarative view Cards the Run's reply Messages carried, in order.
    view_cards: Vec<ViewCardInput>,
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

pub(super) async fn deliver_run_finished(server: &Arc<SpaceServer>, event: &Event) {
    let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) else {
        return;
    };
    let origin = server
        .store
        .channel_run_origin(data.run)
        .await
        .ok()
        .flatten();
    // Every terminal status ends the Run, but only a succeeded or failed one
    // sends a result. The origin row ends in all of them; a cancelled Run
    // otherwise leaks it forever.
    if matches!(data.status, RunStatus::Succeeded | RunStatus::Failed) {
        deliver_finished_result(server, event, &data, origin).await;
    }
    if origin.is_some()
        && let Err(error) = server.store.delete_channel_run_origin(data.run).await
    {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.origin_cleanup_failed",
            error = %error,
            "a finished Run's channel origin could not be removed"
        );
    }
}

/// One finished Run's delivery facts, rechecked after any asynchronous wait.
#[derive(Clone)]
pub(super) struct ResultDelivery {
    pub(super) origin: Option<Id>,
    pub(super) acting: Id,
    pub(super) bot: Id,
    pub(super) chat: Id,
    pub(super) long_run: bool,
    pub(super) automation: bool,
    pub(super) text: String,
    pub(super) file: Option<FileView>,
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
        if current.last_context_token.trim().is_empty() {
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
    if let Some(file) = &delivery.file {
        // The text send can block for seconds; deliver_file rechecks again
        // after its own asynchronous blob read.
        deliver_file(server, &connection, file, &delivery).await;
    }
    if let Some(page) = &delivery.page {
        deliver_page(server, &connection, page, &delivery).await;
    }
    deliver_invitation(server, &connection, &mut delivery).await;
}

/// Delivers one finished Run's result, when the delivery matrix admits it.
async fn deliver_finished_result(
    server: &Arc<SpaceServer>,
    event: &Event,
    data: &RunFinished,
    origin: Option<Id>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(run) = finished_run(server, data, Some(event.seq)).await else {
        return;
    };
    let acting_connection = server.state.read().ok().and_then(|state| {
        server
            .channels
            .connection_for(run.acting)
            .map(|connection| {
                let target = connection.target_bot(&state);
                (connection.id, target)
            })
    });
    let Some(connection_id) = reply_connection_id(origin, acting_connection, run.bot) else {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = "target_bot",
            "a finished Run has no channel connection bound to its Bot"
        );
        return;
    };
    if server
        .channels
        .refresh_connection(connection_id)
        .await
        .is_err()
    {
        return;
    }
    let Some(connection) = server.channels.connection(connection_id) else {
        return;
    };
    let (target_bot, muted) = {
        let Ok(state) = server.state.read() else {
            return;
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
    // The refresh may have observed a target change made while the earlier
    // lookup was in flight. Re-check the refreshed row, not the stale one.
    if origin.is_none() && target_bot != Some(run.bot) {
        return;
    }
    let suppressed = server
        .presence
        .suppresses(run.acting, NoticeKind::Result, run.chat);
    // A desktop User Run follows the long-run rule; an Automation Run is
    // pushed however short it ran, and a Run this channel started skips the
    // matrix entirely.
    let long_run = run.started_at.is_some_and(|started| {
        event
            .at
            .as_microseconds()
            .saturating_sub(started.as_microseconds())
            > LONG_RUN_US
    });
    let decision = delivery_decision(DeliveryInput {
        origin: origin.is_some(),
        kind: DeliveryKind::Result {
            long_run,
            automation: run.automation,
        },
        suppressed,
        muted,
        mode: connection.sync_mode,
        window_open: connection.proactive_window_open(now_micros()),
        active: connection.status == ChannelStatus::Active,
    });
    if decision == Delivery::Skip {
        tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = skip_reason(muted, &connection, suppressed),
            "a finished Run did not reach the phone"
        );
        return;
    }
    if origin.is_some() && connection.last_context_token.trim().is_empty() {
        tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_skipped",
            notice = "result",
            reason = "no_context_token",
            "a channel-started Run has no context token to answer with"
        );
        return;
    }
    let text = if data.status == RunStatus::Failed {
        format!(
            "任务失败：{}",
            truncate_error(data.error.as_deref().unwrap_or_default())
        )
    } else {
        compose_finished_reply_text(run.reply_text.as_deref(), &run.view_cards)
    };
    // A Run whose Bot is not the connection's target still answers, marked so
    // the User knows which Bot replied after a target switch.
    let text = if target_bot != Some(run.bot) {
        format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, run.bot).as_deref())
        )
    } else {
        text
    };
    // A navigation-only action Card appends its Hosted link or an honest
    // Local path hint to the reply the phone reads.
    let text = match &run.action {
        Some(action) => {
            let hint = action_delivery_text(deep_link_origin(server).as_deref(), &action.target);
            format!("{text}\n\n{hint}")
        }
        None => text,
    };
    // The WeChat send, File upload, and Page preview can each take seconds, so
    // the whole delivery leaves the outbound loop. The task revalidates the
    // connection and matrix before every part it sends.
    let delivery = ResultDelivery {
        origin,
        acting: run.acting,
        bot: run.bot,
        chat: run.chat,
        long_run,
        automation: run.automation,
        text,
        file: run.reply_file,
        page: run.page,
        invitation: run.invitation,
    };
    let server = Arc::clone(server);
    let connection = connection.clone();
    tokio::spawn(async move {
        deliver_result_task(&server, &connection, delivery).await;
    });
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
    let reply_file = match message.as_ref().and_then(|message| message.file) {
        Some(file) => reader.file_by_id(file).await.ok().flatten(),
        None => None,
    };
    let FinishedRunCards {
        page,
        action,
        invitation,
        view_cards,
    } = finished_run_cards(server, &run, upper).await;
    // A silent Standing Work Run that chose NO_REPLY has no Message, File, or
    // Card to send. It must not compose the fallback text for an empty result.
    if run.origin == RunOrigin::StandingWork
        && data.status == RunStatus::Succeeded
        && reply.is_none()
        && page.is_none()
        && action.is_none()
        && invitation.is_none()
        && view_cards.is_empty()
    {
        return None;
    }
    Some(FinishedRun {
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        started_at: run.started_at,
        automation: run.origin == RunOrigin::StandingWork || run.standing_work.is_some(),
        reply_text: message.map(|message| message.text),
        reply_file,
        page,
        action,
        invitation,
        view_cards,
    })
}

/// Composes one succeeded Run's outbound channel text from its prose reply and
/// any declarative view Cards it presented.
pub(super) fn compose_finished_reply_text(
    reply_text: Option<&str>,
    view_cards: &[ViewCardInput],
) -> String {
    let card_blocks: Vec<String> = view_cards
        .iter()
        .map(ViewCardInput::plain_text)
        .filter(|block| !block.trim().is_empty())
        .collect();
    match (
        reply_text.map(str::trim).filter(|text| !text.is_empty()),
        card_blocks.is_empty(),
    ) {
        (Some(reply), true) => reply.to_owned(),
        (Some(reply), false) => format!("{reply}\n\n{}", card_blocks.join("\n\n")),
        (None, false) => card_blocks.join("\n\n"),
        (None, true) => "任务已完成。".to_owned(),
    }
}
