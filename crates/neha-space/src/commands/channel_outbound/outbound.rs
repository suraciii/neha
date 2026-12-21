//! The background outbound task: it follows the Record cursor, flushes
//! buffered cards on shutdown, and sends one plain-text message to WeChat.

use super::*;

/// Begins following the Record after `cursor` and delivering channel notices.
///
/// `cursor` is the last sequence the caller counted before starting work the
/// task must see. The task subscribes first, then catches up through the
/// store, because an event recorded between the capture and the subscription
/// is in neither the channel nor before the cursor.
pub fn spawn(server: Arc<SpaceServer>, mut cursor: Seq) -> JoinHandle<()> {
    // A deployment that disabled the channel follows nothing. The task still
    // exists so its owner can track and stop it, but it ends at once: no
    // catch-up, no delivery, and no typing heartbeat.
    let any_channel_enabled = server.channels.enabled()
        && (server
            .plane
            .flag_enabled(neha::flags::FeatureFlag::ChannelWeixin)
            || server.channels.kind_enabled(ChannelKind::Telegram));
    if !any_channel_enabled {
        return tokio::spawn(async {});
    }
    server.begin_outbound_flush();
    tokio::spawn(async move {
        let _flush_guard = OutboundFlushGuard(Arc::clone(&server));
        let mut receiver = server.events.subscribe();
        let mut channel_stopping = server.subscribe_channel_stopping();
        let mut outbound = OutboundState::default();
        catch_up(&server, &mut cursor, &mut outbound).await;
        let mut typing = TypingState::default();
        let mut heartbeat = tokio::time::interval(TELEGRAM_TYPING_INTERVAL);
        let mut batch_tick = tokio::time::interval(BATCH_TICK);
        let mut keepalive_interval = tokio::time::interval(KEEPALIVE_TICK);
        loop {
            tokio::select! {
                received = receiver.recv() => match received {
                    Ok(event) => {
                        if event.seq <= cursor {
                            continue;
                        }
                        // Publishers append and then broadcast independently, so a
                        // later sequence may arrive first. Drain the ordered record
                        // instead of advancing the cursor over the missing event.
                        if cursor.next() != Some(event.seq) {
                            catch_up(&server, &mut cursor, &mut outbound).await;
                            continue;
                        }
                        let mut batch = vec![event];
                        let mut recover = false;
                        while batch.len() < 256 {
                            match receiver.try_recv() {
                                Ok(next) if next.seq <= cursor => {}
                                Ok(next) => {
                                    if batch.last().and_then(|last| last.seq.next())
                                        == Some(next.seq)
                                    {
                                        batch.push(next);
                                    } else {
                                        // This buffered event stays in the record;
                                        // catch-up reads it after the contiguous batch.
                                        recover = true;
                                        break;
                                    }
                                }
                                Err(TryRecvError::Lagged(_)) => {
                                    recover = true;
                                    break;
                                }
                                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                            }
                        }
                        process_batch(&server, batch, &mut cursor, &mut outbound).await;
                        if recover {
                            catch_up(&server, &mut cursor, &mut outbound).await;
                        }
                    }
                    Err(RecvError::Lagged(_)) => catch_up(&server, &mut cursor, &mut outbound).await,
                    Err(RecvError::Closed) => break,
                },
                _ = heartbeat.tick() => typing_tick(&server, &mut typing).await,
                _ = batch_tick.tick() => {
                    let now = now_micros();
                    flush_waiting(&server, &mut outbound.waiting, now).await;
                    flush_terminal(&server, &mut outbound.terminal, now).await;
                }
                _ = keepalive_interval.tick() => {
                    keepalive_tick(&server, &outbound.keepalive, now_micros()).await;
                }
                _ = channel_stopping.recv() => {
                    // The Space is closing: flush the buffered cards once
                    // within a short budget before the task is torn down.
                    let _ = tokio::time::timeout(
                        SHUTDOWN_FLUSH_TIMEOUT,
                        flush_on_shutdown(&server, &mut outbound),
                    )
                    .await;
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
async fn flush_on_shutdown(server: &Arc<SpaceServer>, outbound: &mut OutboundState) {
    let now = now_micros();
    for (connection_id, entries) in outbound.waiting.drain_all() {
        deliver_waiting_connection_waited(server, connection_id, entries, now).await;
    }
    for (connection_id, entries) in outbound.terminal.drain_all() {
        deliver_terminal_connection_waited(server, connection_id, entries, now).await;
    }
}

/// The buffered work one outbound task keeps across events.
#[derive(Default)]
struct OutboundState {
    waiting: WaitingBatch<WaitingEntry>,
    terminal: TerminalBatch<TerminalEntry>,
    /// The `last_inbound_at` window each connection was last reminded in.
    keepalive: Arc<std::sync::Mutex<HashMap<Id, i64>>>,
}

async fn process_batch(
    server: &Arc<SpaceServer>,
    events: Vec<Event>,
    cursor: &mut Seq,
    outbound: &mut OutboundState,
) {
    let Some(last) = events.last().map(|event| event.seq) else {
        return;
    };
    if last <= *cursor {
        return;
    }
    *cursor = last;
    for event in &events {
        deliver_event(server, event, outbound).await;
    }
}

async fn catch_up(server: &Arc<SpaceServer>, cursor: &mut Seq, outbound: &mut OutboundState) {
    let reader = server.store.reader();
    loop {
        let before = *cursor;
        let page = match reader.events_from(before, 256).await {
            Ok(page) => page,
            Err(neha_record_sql::store::StoreError::CursorExpired { floor_seq, .. }) => {
                if floor_seq <= before {
                    return;
                }
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.cursor_expired",
                    cursor = before.as_i64(),
                    floor_seq = floor_seq.as_i64(),
                    "channel outbound follower cursor fell behind pruned events floor; advancing to floor_seq"
                );
                *cursor = floor_seq;
                continue;
            }
            Err(_) => return,
        };
        if !page.events.is_empty() {
            process_batch(server, page.events, cursor, outbound).await;
        }
        if page.next <= before {
            return;
        }
        *cursor = page.next;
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
        EventKind::RunFinished => deliver_run_finished(server, event).await,
        EventKind::ApprovalRequested
        | EventKind::QuestionRequested
        | EventKind::VaultRequested
        | EventKind::RunWaiting => {
            let now = now_micros();
            flush_waiting(server, &mut outbound.waiting, now).await;
            enqueue_waiting(server, event, &mut outbound.waiting).await;
        }
        EventKind::TaskStateChanged => {
            let now = now_micros();
            flush_terminal(server, &mut outbound.terminal, now).await;
            enqueue_terminal(server, event, &mut outbound.terminal).await;
        }
        // Bot progress, tool calls, and reasoning never reach the phone.
        _ => {}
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
pub(super) async fn send_text_inner(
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
            for page in neha_channel::format::paginate(text) {
                match client
                    .send_text(
                        &connection.external_user_id,
                        &connection.last_context_token,
                        &page,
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
            for page in neha_channel::format::paginate(text) {
                match client
                    .send_message(&connection.external_user_id, &page, None)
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
    let pages = neha_channel::format::paginate(text);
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

async fn handle_send_error(
    server: &std::sync::Arc<SpaceServer>,
    connection: &crate::channel::service::ChannelConnection,
    error: ChannelError,
) -> ApiError {
    match error {
        ChannelError::StaleToken => {
            server
                .channels
                .mark_reauthorization(connection.id, connection.token_generation, "stale token")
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
                    "rate limited",
                    until,
                )
                .await;
            ApiError::unavailable("the channel is rate limiting messages")
        }
        _ => ApiError::unavailable("the channel did not accept the message"),
    }
}
