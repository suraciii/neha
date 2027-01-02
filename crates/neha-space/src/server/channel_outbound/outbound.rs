//! The background outbound task: it follows the Record cursor, flushes
//! buffered cards on shutdown, and sends one plain-text message to WeChat.

use super::*;

use futures_util::future::BoxFuture;
use neha::entity_ref::EntityRefKind;
use neha::surface::{EntityResolveQuery, MAX_ENTITY_RESOLVE_ITEMS};
use neha_channel::format::{EntityRefTitles, collect_entity_ref_tokens};

/// A sink that applies Record batches to the channel outbound state.
struct OutboundSink<'a> {
    server: &'a Arc<SpaceServer>,
    outbound: &'a mut OutboundState,
}

impl RecordFollowerSink for OutboundSink<'_> {
    fn process_batch<'a>(
        &'a mut self,
        events: Vec<Arc<Event>>,
        mode: FollowerMode,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            process_batch(self.server, events, self.outbound, mode).await;
        })
    }
}

/// Begins following the Record after `cursor` and delivering channel notices.
///
/// `cursor` is the last sequence the caller counted before starting work the
/// task must see; on the first run it initializes the persisted cursor, while
/// a restart resumes from the persisted cursor.
pub fn spawn(server: Arc<SpaceServer>, cursor: Seq) -> JoinHandle<()> {
    // A deployment that disabled the channel follows nothing. The task still
    // exists so its owner can track and stop it, but it ends at once: no
    // catch-up, no delivery, and no typing heartbeat.
    let any_channel_enabled = server.channels.enabled()
        && (server
            .plane
            .flag_enabled(neha::flags::FeatureFlag::ChannelWeixin)
            || server
                .plane
                .flag_enabled(neha::flags::FeatureFlag::ChannelTelegram));
    if !any_channel_enabled {
        return tokio::spawn(async {});
    }
    server.begin_outbound_flush();
    let flush_guard = OutboundFlushGuard(Arc::clone(&server));
    let mut channel_stopping = server.subscribe_channel_stopping();
    let mut outbound = OutboundState::new(
        server.channels.waiting_batch_window_us(),
        server.subscribe_channel_stopping(),
    );
    tokio::spawn(async move {
        let _flush_guard = flush_guard;
        let start = RecordFollower::resolve_cursor(&server.store, FOLLOWER_NAME, cursor).await;
        let resume_tail = cursor.max(start.cursor);
        let mut follower = RecordFollower::new(
            Arc::clone(&server.store),
            &server.events,
            &start,
            resume_tail,
            FOLLOWER_NAME,
            "channel.cursor_expired",
        );
        if start.resumed {
            let mut sink = OutboundSink {
                server: &server,
                outbound: &mut outbound,
            };
            follower
                .catch_up_on_restart(&mut sink, server.clock().now())
                .await;
        } else {
            let mut sink = OutboundSink {
                server: &server,
                outbound: &mut outbound,
            };
            follower.catch_up(&mut sink, FollowerMode::Normal).await;
        }
        // Re-enqueue still-pending waiting cards from the record so a card
        // held in the escalation window when the last process stopped can
        // still escalate once the User leaves.
        enqueue_pending_cards(&server, &mut outbound.waiting, &mut outbound.escalating).await;
        let mut typing = TypingState::default();
        let mut heartbeat = tokio::time::interval(TELEGRAM_TYPING_INTERVAL);
        let mut batch_tick = tokio::time::interval(BATCH_TICK);
        let mut keepalive_interval = tokio::time::interval(KEEPALIVE_TICK);
        loop {
            enum Wake {
                DeliveryDone,
                Input(FollowerInput),
                Heartbeat,
                BatchTick,
                Keepalive,
                Stopping,
            }
            let wake = tokio::select! {
                Some(_) = outbound.deliveries.join_next(), if !outbound.deliveries.is_empty() => {
                    Wake::DeliveryDone
                }
                input = follower.next() => Wake::Input(input),
                _ = heartbeat.tick() => Wake::Heartbeat,
                _ = batch_tick.tick() => Wake::BatchTick,
                _ = keepalive_interval.tick() => Wake::Keepalive,
                _ = channel_stopping.recv() => Wake::Stopping,
            };
            match wake {
                Wake::DeliveryDone => outbound.deliveries.reap_completed(),
                Wake::Input(FollowerInput::Batch(events)) => {
                    let mut sink = OutboundSink {
                        server: &server,
                        outbound: &mut outbound,
                    };
                    follower
                        .process_batch(&mut sink, events, FollowerMode::Normal)
                        .await;
                }
                Wake::Input(FollowerInput::BatchThenCatchUp(events)) => {
                    let mut sink = OutboundSink {
                        server: &server,
                        outbound: &mut outbound,
                    };
                    follower
                        .process_batch(&mut sink, events, FollowerMode::Normal)
                        .await;
                    follower.catch_up(&mut sink, FollowerMode::Normal).await;
                }
                Wake::Input(FollowerInput::CatchUp) => {
                    let mut sink = OutboundSink {
                        server: &server,
                        outbound: &mut outbound,
                    };
                    follower.catch_up(&mut sink, FollowerMode::Normal).await;
                }
                Wake::Input(FollowerInput::Closed) => {
                    outbound.deliveries.abort_all();
                    outbound.deliveries.drain().await;
                    follower.persist().await;
                    break;
                }
                Wake::Heartbeat => typing_tick(&server, &mut typing).await,
                Wake::BatchTick => {
                    let now = now_micros();
                    outbound
                        .waiting
                        .set_window_us(server.channels.waiting_batch_window_us());
                    flush_waiting(
                        &server,
                        &mut outbound.waiting,
                        now,
                        &mut outbound.deliveries,
                    )
                    .await;
                    flush_escalating(
                        &server,
                        &mut outbound.escalating,
                        now,
                        &mut outbound.deliveries,
                    )
                    .await;
                    flush_terminal(
                        &server,
                        &mut outbound.terminal,
                        now,
                        &mut outbound.deliveries,
                    )
                    .await;
                }
                Wake::Keepalive => {
                    keepalive_tick(
                        &server,
                        &outbound.keepalive,
                        now_micros(),
                        &mut outbound.deliveries,
                    )
                    .await;
                }
                Wake::Stopping => {
                    // The Space is closing: flush the buffered cards and wait
                    // for in-flight outbound deliveries within the shutdown
                    // budget, then abort anything still lingering before
                    // `OutboundFlushGuard` marks the loop flushed.
                    let _ = tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, async {
                        flush_on_shutdown(&server, &mut outbound).await;
                        outbound.deliveries.drain().await;
                    })
                    .await;
                    outbound.deliveries.abort_all();
                    outbound.deliveries.drain().await;
                    follower.persist().await;
                    break;
                }
            }
        }
    })
}

/// Marks the outbound loop drained when it ends for any reason.
struct OutboundFlushGuard(Arc<SpaceServer>);

impl Drop for OutboundFlushGuard {
    fn drop(&mut self) {
        self.0.mark_outbound_flushed();
    }
}

/// Flushes every buffered waiting and terminal card while the Space stops.
///
/// The escalation batch flushes only windows that already expired or entries
/// whose User holds no active lease. A card held for a User who still has a
/// desktop lease is not pushed to the phone just because the process stops;
/// it stays pending in the record and the next process re-enqueues it from
/// the startup pending-card scan, so it escalates once the User leaves.
async fn flush_on_shutdown(server: &Arc<SpaceServer>, outbound: &mut OutboundState) {
    let now = now_micros();
    for (connection_id, entries) in outbound.waiting.drain_all() {
        deliver_waiting_connection_waited(server, connection_id, entries, now).await;
    }
    for (connection_id, entries) in outbound
        .escalating
        .drain_due_or(now, |entry| !server.presence.has_active_lease(entry.user()))
    {
        deliver_waiting_connection_waited(server, connection_id, entries, now).await;
    }
    for (connection_id, entries) in outbound.terminal.drain_all() {
        deliver_terminal_connection_waited(server, connection_id, entries, now).await;
    }
}

/// The buffered work one outbound task keeps across events.
struct OutboundState {
    waiting: WaitingBatch<WaitingEntry>,
    escalating: WaitingBatch<WaitingEntry>,
    terminal: TerminalBatch<TerminalEntry>,
    /// The `last_inbound_at` window each connection was last reminded in.
    keepalive: Arc<std::sync::Mutex<HashMap<Id, i64>>>,
    /// In-flight outbound delivery tasks owned by this loop; reaped on
    /// completion and drained/aborted on shutdown before `OutboundFlushGuard`
    /// drops.
    deliveries: DeliveryPool,
}

impl OutboundState {
    fn new(waiting_window_us: i64, channel_stopping: tokio::sync::broadcast::Receiver<()>) -> Self {
        Self {
            waiting: WaitingBatch::new(waiting_window_us),
            escalating: WaitingBatch::new(WAITING_ESCALATION_WINDOW_US),
            terminal: TerminalBatch::default(),
            keepalive: Arc::default(),
            deliveries: DeliveryPool::new(channel_stopping),
        }
    }
}

async fn process_batch(
    server: &Arc<SpaceServer>,
    events: Vec<Arc<Event>>,
    outbound: &mut OutboundState,
    mode: FollowerMode,
) {
    if events.is_empty() {
        return;
    }
    for event in &events {
        match mode {
            FollowerMode::Normal => deliver_event(server, event, outbound).await,
            FollowerMode::RestartReplay => deliver_event_on_restart(server, event, outbound).await,
        }
    }
}

/// Restart replay handles only recent terminal replies, card-settlement
/// cleanup, and pending SkillSave cards. Still-pending waiting cards are
/// re-enqueued once by the startup scan that follows catch-up, with
/// `channel_delivered_cards` deduplication; everything else is old
/// notification material that must not replay after a restart.
async fn deliver_event_on_restart(
    server: &Arc<SpaceServer>,
    event: &Event,
    outbound: &mut OutboundState,
) {
    match event.kind {
        EventKind::RunFinished
        | EventKind::TaskStateChanged
        | EventKind::ApprovalDecided
        | EventKind::ApprovalExpired
        | EventKind::QuestionDecided
        | EventKind::QuestionExpired
        | EventKind::VaultSaved
        | EventKind::VaultRequestGranted
        | EventKind::VaultDeclined
        | EventKind::CredentialExpired => deliver_event(server, event, outbound).await,
        EventKind::RunWaiting => {
            if server.channels.ensure_loaded().await.is_ok()
                && !server.channels.connections().is_empty()
            {
                settle_takeover_wait(server, event, &mut outbound.deliveries).await;
            }
        }
        EventKind::MessageAdded if is_pending_skill_save_event(event) => {
            deliver_event(server, event, outbound).await;
        }
        _ => {}
    }
}

async fn deliver_event(server: &Arc<SpaceServer>, event: &Event, outbound: &mut OutboundState) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    // A Space without a channel binding has nothing to deliver; skip the
    // projection reads for its whole event stream.
    if server.channels.connections().is_empty() {
        return;
    }
    match event.kind {
        EventKind::RunFinished => {
            settle_run_finished_cards(server, event, &mut outbound.deliveries).await;
            deliver_run_finished(server, event, &mut outbound.deliveries).await;
        }
        EventKind::ApprovalRequested | EventKind::QuestionRequested | EventKind::VaultRequested => {
            let now = now_micros();
            flush_waiting(server, &mut outbound.waiting, now, &mut outbound.deliveries).await;
            flush_escalating(
                server,
                &mut outbound.escalating,
                now,
                &mut outbound.deliveries,
            )
            .await;
            enqueue_waiting(
                server,
                event,
                &mut outbound.waiting,
                &mut outbound.escalating,
            )
            .await;
        }
        EventKind::RunWaiting => {
            settle_takeover_wait(server, event, &mut outbound.deliveries).await;
            let now = now_micros();
            flush_waiting(server, &mut outbound.waiting, now, &mut outbound.deliveries).await;
            flush_escalating(
                server,
                &mut outbound.escalating,
                now,
                &mut outbound.deliveries,
            )
            .await;
            enqueue_waiting(
                server,
                event,
                &mut outbound.waiting,
                &mut outbound.escalating,
            )
            .await;
        }
        EventKind::ApprovalDecided
        | EventKind::ApprovalExpired
        | EventKind::QuestionDecided
        | EventKind::QuestionExpired
        | EventKind::VaultSaved
        | EventKind::VaultRequestGranted
        | EventKind::VaultDeclined
        | EventKind::CredentialExpired => {
            settle_card_event(server, event, &mut outbound.deliveries).await;
        }
        EventKind::TaskStateChanged => {
            let now = now_micros();
            flush_terminal(
                server,
                &mut outbound.terminal,
                now,
                &mut outbound.deliveries,
            )
            .await;
            enqueue_terminal(server, event, &mut outbound.terminal).await;
        }
        // A pending skill_save Card waits for its owner's confirmation by
        // `#S` tag; every other Message never reaches the phone.
        EventKind::MessageAdded if is_pending_skill_save_event(event) => {
            let now = now_micros();
            flush_waiting(server, &mut outbound.waiting, now, &mut outbound.deliveries).await;
            flush_escalating(
                server,
                &mut outbound.escalating,
                now,
                &mut outbound.deliveries,
            )
            .await;
            enqueue_waiting(
                server,
                event,
                &mut outbound.waiting,
                &mut outbound.escalating,
            )
            .await;
        }
        // Bot progress, tool calls, and reasoning never reach the phone.
        _ => {}
    }
}

/// Clears persisted delivered-card rows for a settled or expired card and, for
/// active Telegram connections that stored an `external_message_id`, calls
/// `editMessageText` in place to remove stale Inline Keyboard buttons.
///
/// Rows whose Telegram edit fails stay persisted so a later settle or restart
/// can retry instead of losing the card; rows with nothing to edit settle at
/// once.
pub(super) async fn settle_delivered_cards<F>(
    server: &Arc<SpaceServer>,
    kind: DeliveredCardKind,
    card_id: Id,
    deliveries: &mut DeliveryPool,
    status_for: F,
) where
    F: Fn(ChannelLocale) -> String + Send + Sync + 'static,
{
    let rows = server
        .channels
        .delivered_cards_for_card(kind, card_id)
        .await;
    if rows.is_empty() {
        return;
    }
    let status_for = Arc::new(status_for);
    for row in rows {
        let Some(message_id) = row
            .external_message_id
            .as_deref()
            .and_then(|raw| raw.parse::<i64>().ok())
        else {
            server.channels.delete_delivered_card(&row).await;
            continue;
        };
        let Some(connection) = server.channels.connection(row.connection_id) else {
            server.channels.delete_delivered_card(&row).await;
            continue;
        };
        if connection.kind != ChannelKind::Telegram
            || matches!(
                connection.status,
                ChannelStatus::ReauthRequired | ChannelStatus::Disabled
            )
        {
            server.channels.delete_delivered_card(&row).await;
            continue;
        }
        if connection.status != ChannelStatus::Active {
            // A temporary pause keeps the row so a later settle can still
            // clear the Telegram keyboard after the connection resumes.
            continue;
        }
        let server = Arc::clone(server);
        let status_for = Arc::clone(&status_for);
        deliveries
            .spawn(async move {
                let _send = server.channels.lock_send(connection.id).await;
                let Some(current) = server.channels.connection(connection.id) else {
                    server.channels.delete_delivered_card(&row).await;
                    return;
                };
                if current.kind != ChannelKind::Telegram
                    || matches!(
                        current.status,
                        ChannelStatus::ReauthRequired | ChannelStatus::Disabled
                    )
                {
                    server.channels.delete_delivered_card(&row).await;
                    return;
                }
                if current.status != ChannelStatus::Active {
                    return;
                }
                let Ok(client) = server.channels.telegram_client(&current) else {
                    return;
                };
                let locale = server.channels.resolve_locale(&current, None).await;
                let text = status_for(locale);
                if client
                    .edit_message_text(
                        &current.external_user_id,
                        message_id,
                        &text,
                        Some(&InlineKeyboard::empty()),
                    )
                    .await
                    .is_ok()
                {
                    server.channels.delete_delivered_card(&row).await;
                }
            })
            .await;
    }
}

async fn settle_card_event(
    server: &Arc<SpaceServer>,
    event: &Event,
    deliveries: &mut DeliveryPool,
) {
    match event.kind {
        EventKind::ApprovalDecided => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::ApprovalDecided>(event.data.clone())
            {
                let allow = data.allow;
                let lasting = data.lasting;
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Approval,
                    data.approval,
                    deliveries,
                    move |l| copy::settled_approval_elsewhere(l, allow, lasting).to_owned(),
                )
                .await;
            }
        }
        EventKind::ApprovalExpired => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::ApprovalExpired>(event.data.clone())
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Approval,
                    data.approval,
                    deliveries,
                    |l| copy::settled_expired(l).to_owned(),
                )
                .await;
            }
        }
        EventKind::QuestionDecided => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::QuestionDecided>(event.data.clone())
            {
                let (skipped, answer) = match data.decision {
                    neha::record::QuestionDecision::Skipped => (true, None),
                    neha::record::QuestionDecision::Answered { text, .. } => (false, Some(text)),
                };
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Question,
                    data.question,
                    deliveries,
                    move |l| copy::settled_question_elsewhere(l, skipped, answer.as_deref()),
                )
                .await;
            }
        }
        EventKind::QuestionExpired => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::QuestionExpired>(event.data.clone())
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Question,
                    data.question,
                    deliveries,
                    |l| copy::settled_expired(l).to_owned(),
                )
                .await;
            }
        }
        EventKind::VaultSaved => {
            if let Ok(data) = serde_json::from_value::<neha::record::VaultSaved>(event.data.clone())
                && let Some(request) = data.request
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Vault,
                    request,
                    deliveries,
                    |l| copy::settled_vault_elsewhere(l, true).to_owned(),
                )
                .await;
            }
        }
        EventKind::VaultRequestGranted => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::VaultRequestGranted>(event.data.clone())
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Vault,
                    data.request,
                    deliveries,
                    |l| copy::settled_vault_elsewhere(l, true).to_owned(),
                )
                .await;
            }
        }
        EventKind::VaultDeclined => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::VaultDeclined>(event.data.clone())
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Vault,
                    data.request,
                    deliveries,
                    |l| copy::settled_vault_elsewhere(l, false).to_owned(),
                )
                .await;
            }
        }
        EventKind::CredentialExpired => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::CredentialExpired>(event.data.clone())
            {
                settle_delivered_cards(
                    server,
                    DeliveredCardKind::Vault,
                    data.request,
                    deliveries,
                    |l| copy::settled_expired(l).to_owned(),
                )
                .await;
            }
        }
        _ => {}
    }
}

async fn settle_takeover_wait(
    server: &Arc<SpaceServer>,
    event: &Event,
    deliveries: &mut DeliveryPool,
) {
    let Ok(data) = serde_json::from_value::<RunWaiting>(event.data.clone()) else {
        return;
    };
    if data.reason != RunWaitReason::ControlRequest {
        return;
    }
    let Some(request) = data.request else {
        return;
    };
    let Some(answer) = data.answer else {
        return;
    };
    let taken = matches!(answer, neha::record::ControlAnswer::TakeControl);
    settle_delivered_cards(
        server,
        DeliveredCardKind::ControlRequest,
        request,
        deliveries,
        move |l| copy::settled_control_request_elsewhere(l, taken).to_owned(),
    )
    .await;
}

async fn delivered_card_is_still_pending(
    server: &Arc<SpaceServer>,
    kind: DeliveredCardKind,
    card_id: Id,
) -> bool {
    match kind {
        DeliveredCardKind::Approval => server
            .store
            .reader()
            .approval_by_id(card_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|view| view.decided.is_none() && !view.expired),
        DeliveredCardKind::Question => server.state.read().ok().is_some_and(|state| {
            state.questions.get(&card_id).is_some_and(|view| {
                view.pending()
                    && state.runs.get(&view.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.question == Some(view.question)
                    })
            })
        }),
        DeliveredCardKind::Vault => server
            .store
            .reader()
            .vault_request(card_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|view| view.pending()),
        DeliveredCardKind::ControlRequest => server.state.read().ok().is_some_and(|state| {
            state.runs.values().any(|run| {
                run.status == RunStatus::Waiting
                    && run.waiting.as_ref().is_some_and(|w| {
                        w.reason == RunWaitReason::ControlRequest
                            && w.answer.is_none()
                            && w.request == Some(card_id)
                    })
            })
        }),
    }
}

async fn settle_run_finished_cards(
    server: &Arc<SpaceServer>,
    event: &Event,
    deliveries: &mut DeliveryPool,
) {
    let Ok(data) = serde_json::from_value::<RunFinished>(event.data.clone()) else {
        return;
    };
    // `apply_finished` retires the terminal Run from Hot `state.runs` before
    // this event arrives, so look up `(acting, chat)` from the projected SQL
    // store and sweep any delivered cards in that Chat that are no longer
    // pending (e.g. a Question or Takeover closed by Run termination).
    let Some(run) = server
        .store
        .reader()
        .runs_by_ids(&[data.run])
        .await
        .ok()
        .and_then(|batch| batch.runs.into_iter().next())
        .map(|snapshot| snapshot.run)
    else {
        return;
    };
    let connections = server.channels.connections();
    let mut candidates = std::collections::BTreeSet::new();
    for conn in connections {
        let rows = server
            .channels
            .stored_delivered_cards_for_connection(conn.id)
            .await;
        for row in rows {
            if row.chat_id == run.chat
                && let Some(kind) = DeliveredCardKind::parse(&row.card_kind)
            {
                candidates.insert((kind, row.card_id));
            }
        }
    }
    for (kind, id) in candidates {
        if !delivered_card_is_still_pending(server, kind, id).await {
            settle_delivered_cards(server, kind, id, deliveries, |l| {
                copy::callback_already_settled(l).to_owned()
            })
            .await;
        }
    }
}

/// Sends one text reply, paginated to the channel's limit.
///
/// A stale token retires the connection so the User scans again; a rate limit
/// and every other failure stay retryable. The token itself never enters a log
/// or an error message.
pub(crate) async fn send_text(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    text: &str,
) -> Result<(), ApiError> {
    let _send = server.channels.lock_send(connection.id).await;
    send_text_inner(server, connection, text).await
}

/// Sends one text reply while the caller already holds the connection's send
/// guard, so a multi-part result stays in order.
pub(crate) async fn send_text_inner(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    text: &str,
) -> Result<(), ApiError> {
    if !server.channels.kind_enabled(connection.kind) {
        return Err(ApiError::unavailable(
            "this deployment disabled this channel",
        ));
    }
    if matches!(
        connection.status,
        ChannelStatus::ReauthRequired | ChannelStatus::Disabled
    ) {
        return Err(ApiError::forbidden(
            "the channel login expired; reconnect the channel",
        ));
    }
    if connection
        .token
        .as_deref()
        .is_none_or(|token| token.trim().is_empty())
    {
        return Err(ApiError::unavailable(
            "the channel connection has no usable bot token",
        ));
    }
    let pages = resolved_paginate(server, connection, text).await;
    match connection.kind {
        ChannelKind::Weixin => {
            if connection.last_context_token.trim().is_empty() {
                return Err(ApiError::unavailable(
                    "the WeChat connection has no context token to answer with",
                ));
            }
            let client = server
                .channels
                .client(connection)
                .map_err(|_| ApiError::unavailable("the WeChat channel client is unavailable"))?;
            for page in &pages {
                match client
                    .send_text(
                        &connection.external_user_id,
                        &connection.last_context_token,
                        page,
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(error) => return Err(handle_send_error(server, connection, error).await),
                }
            }
            Ok(())
        }
        ChannelKind::Telegram => {
            let client = server
                .channels
                .telegram_client(connection)
                .map_err(|_| ApiError::unavailable("the Telegram channel client is unavailable"))?;
            for page in &pages {
                match client
                    .send_message(&connection.external_user_id, page, None)
                    .await
                {
                    Ok(_) => {}
                    Err(error) => return Err(handle_send_error(server, connection, error).await),
                }
            }
            Ok(())
        }
    }
}

/// Sends one Telegram message with an Inline Keyboard while the caller holds
/// the connection's send guard, returning Telegram's `message_id`.
pub(super) async fn send_telegram_card_inner(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    text: &str,
    keyboard: &InlineKeyboard,
) -> Result<i64, ApiError> {
    if !server.channels.kind_enabled(ChannelKind::Telegram) {
        return Err(ApiError::unavailable(
            "this deployment disabled the Telegram channel",
        ));
    }
    if matches!(
        connection.status,
        ChannelStatus::ReauthRequired | ChannelStatus::Disabled
    ) {
        return Err(ApiError::forbidden(
            "the Telegram connection expired; reconnect with a valid token",
        ));
    }
    let client = server
        .channels
        .telegram_client(connection)
        .map_err(|_| ApiError::unavailable("the Telegram channel client is unavailable"))?;
    let pages = resolved_paginate(server, connection, text).await;
    let last_idx = pages.len().saturating_sub(1);
    let mut last_id = 0_i64;
    for (idx, page) in pages.iter().enumerate() {
        let markup = (idx == last_idx && !keyboard.rows.is_empty()).then_some(keyboard);
        match client
            .send_message(&connection.external_user_id, page, markup)
            .await
        {
            Ok(id) => last_id = id,
            Err(error) => return Err(handle_send_error(server, connection, error).await),
        }
    }
    Ok(last_id)
}

/// Downgrades `text` to plain channel pages after resolving internal entity
/// references for the connection's owning User.
///
/// A message without any `neha:` target or bare UUIDv7 skips the store lookup
/// and paginates directly. Explicit targets and bare UUIDs are authorized and
/// resolved through the same `entity_resolve` implementation the command uses;
/// an unresolved, unauthorized, or external bare UUID stays verbatim.
async fn resolved_paginate(
    server: &Arc<SpaceServer>,
    connection: &ChannelConnection,
    text: &str,
) -> Vec<String> {
    let tokens = collect_entity_ref_tokens(text);
    if tokens.is_empty() {
        return neha_channel::format::paginate(text);
    }
    let locale = server.channels.resolve_locale(connection, None).await;
    let mut queries = Vec::with_capacity(tokens.explicit.len() + tokens.bare.len());
    for (kind, id) in &tokens.explicit {
        queries.push(EntityResolveQuery {
            id: *id,
            kind: Some(*kind),
        });
    }
    for id in &tokens.bare {
        queries.push(EntityResolveQuery {
            id: *id,
            kind: None,
        });
    }
    let mut resolved = Vec::new();
    for chunk in queries.chunks(MAX_ENTITY_RESOLVE_ITEMS) {
        match crate::commands::entity_resolve::resolve_query_items(
            &server.store,
            &server.state,
            connection.user_id,
            chunk.to_vec(),
        )
        .await
        {
            Ok(items) => resolved.extend(items),
            Err(error) => {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.entity_title_resolve_failed",
                    error = %error,
                    "internal entity titles could not be resolved for a channel message"
                );
                break;
            }
        }
    }
    let titles = ChannelEntityRefTitles::new(locale, resolved);
    neha_channel::format::paginate_with_titles(text, &titles)
}

/// The live titles resolved for one outbound channel message.
struct ChannelEntityRefTitles {
    locale: ChannelLocale,
    entity: HashMap<(EntityRefKind, Id), String>,
    bare: HashMap<Id, String>,
}

impl ChannelEntityRefTitles {
    fn new(locale: ChannelLocale, resolved: Vec<neha::surface::ResolvedEntity>) -> Self {
        let mut entity = HashMap::new();
        let mut bare = HashMap::new();
        for item in resolved {
            let title = item.title.trim().to_owned();
            if title.is_empty() {
                continue;
            }
            entity.insert((item.kind, item.id), title.clone());
            bare.insert(item.id, title);
        }
        Self {
            locale,
            entity,
            bare,
        }
    }
}

impl EntityRefTitles for ChannelEntityRefTitles {
    fn entity(&self, kind: EntityRefKind, id: Id) -> Option<String> {
        self.entity.get(&(kind, id)).cloned()
    }

    fn bare(&self, id: Id) -> Option<String> {
        self.bare.get(&id).cloned()
    }

    fn fallback_label(&self, kind: EntityRefKind) -> String {
        match self.locale {
            ChannelLocale::Zh => kind.default_label().to_owned(),
            ChannelLocale::En => kind.english_label().to_owned(),
        }
    }
}

async fn handle_send_error(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    error: ChannelError,
) -> ApiError {
    match error {
        ChannelError::StaleToken => {
            server
                .channels
                .mark_reauthorization(
                    connection.id,
                    connection.token_generation,
                    crate::channel::ERROR_STALE_TOKEN,
                )
                .await;
            ApiError::forbidden("the channel login expired; reconnect the channel")
        }
        ChannelError::RateLimited => {
            let until =
                crate::channel::now_micros().saturating_add(crate::channel::RATE_LIMIT_PAUSE_US);
            server
                .channels
                .mark_paused(
                    connection.id,
                    connection.token_generation,
                    crate::channel::ERROR_RATE_LIMITED,
                    until,
                )
                .await;
            ApiError::unavailable("the channel is rate limiting messages")
        }
        _ => ApiError::unavailable("the channel did not accept the message"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_entity_ref_titles_map_live_titles_and_localized_fallbacks() {
        let id = Id::new();
        let missing = Id::new();
        let resolved = vec![neha::surface::ResolvedEntity {
            id,
            kind: EntityRefKind::Thread,
            title: "Design thread".to_owned(),
            subtitle: None,
            container_id: None,
            container_kind: None,
            thread_id: None,
            bound_task_id: None,
            media_type: None,
            bot_picture: None,
            archived: false,
            navigable: true,
        }];
        let en = ChannelEntityRefTitles::new(ChannelLocale::En, resolved);
        assert_eq!(
            en.entity(EntityRefKind::Thread, id).as_deref(),
            Some("Design thread")
        );
        assert_eq!(en.bare(id).as_deref(), Some("Design thread"));
        assert_eq!(en.bare(missing), None);
        assert_eq!(en.fallback_label(EntityRefKind::Page), "Page");

        let zh = ChannelEntityRefTitles::new(ChannelLocale::Zh, Vec::new());
        assert_eq!(zh.fallback_label(EntityRefKind::Thread), "话题");
        assert_eq!(zh.bare(missing), None);
    }
}
