//! Browser command sockets and command dispatch.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::extract::ws::{CloseCode, CloseFrame, Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::error::ErrorCode;
use neha::surface::{
    BOT_PICTURE_GUMMY_CAPABILITY, ClientFrame, CommandCall, MAX_FRAME_BYTES,
    MAX_MESSAGE_PAGE_LIMIT, MESSAGE_FILES_CAPABILITY, MESSAGE_PAGINATION_CAPABILITY,
    MIN_PROTOCOL_VERSION, PROCESS_EVENTS_CAPABILITY, PROTOCOL_VERSION,
    STANDING_WORK_WORKDAYS_CAPABILITY, SUBSCRIBE_TAIL_CAPABILITY, ServerFrame,
    VAULT_SECURE_FORMS_CAPABILITY, parse_client_frame, protocol_version_supported,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::commands;
use crate::identity::Account;

use super::{AcceptedSocket, Authed, SpaceServer, request_origin};
use crate::fanout::ConnectionId;

mod subscription;

#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_record::audience::Visibility;
#[cfg(test)]
pub(crate) use neha_record::audience::project_event;
use subscription::{ForwarderEnd, HEARTBEAT, SubscriptionRequest, send_heartbeat, spawn_forwarder};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use subscription::{StreamError, catch_up};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use subscription::{pause_live_for_test, pause_recovery_for_test};

/// Releases live Presence and Fanout registrations even if the WebSocket task
/// is cancelled or exits early before the normal teardown tail runs.
struct ConnectionGuard {
    server: Arc<SpaceServer>,
    account: neha::id::Id,
    session: neha::id::Id,
    connection: ConnectionId,
    registered_fanout: bool,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        if self.registered_fanout {
            self.server.fanout.unregister(self.connection);
        }
        self.server
            .presence
            .disconnect(self.account, self.session, self.connection.id());
    }
}

pub(super) async fn socket(
    Authed { account, session }: Authed,
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(server): State<Arc<SpaceServer>>,
) -> Response {
    use tracing::Instrument as _;

    let connection_id = neha_telemetry::diagnostics::request_id();
    let span = tracing::info_span!(
        target: "neha::ws",
        "ws.connection",
        connection_id = %connection_id,
        otel.kind = "internal",
    );
    // Count the accepted socket before axum spawns its upgrade task: under
    // load the task may not run before a stop begins, and the stop must still
    // wait for the server handle and home lock it owns.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    // The origin this connection's commands address: the command plane's
    // configured browser origin is only the fallback when the upgrade names
    // no served origin.
    let browser_origin = request_origin(&server, &headers);
    limit_frames(ws, MAX_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            let span = span.clone();
            async move {
                let clients = Arc::clone(&server);
                clients.ws_clients.fetch_add(1, Ordering::Relaxed);
                span.in_scope(|| {
                    tracing::debug!(target: "neha::ws", event = "ws.connect", connection_id = %connection_id, "a client connected");
                });
                // The upgrade callback runs in a new task; task-locals do not
                // cross the spawn, so this task enters its own command root.
                crate::commands::command_root(
                    handle_socket(socket, server, account, session, browser_origin)
                        .instrument(span.clone()),
                )
                .await;
                span.in_scope(|| {
                    tracing::debug!(target: "neha::ws", event = "ws.disconnect", connection_id = %connection_id, "a client disconnected");
                });
                clients.ws_clients.fetch_sub(1, Ordering::Relaxed);
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        })
}
/// Sends one Error frame and closes the socket.
///
/// Every refusal in the handshake answers the same way, so a removed session
/// and a failed read cannot answer differently.
async fn close_with(socket: &mut WebSocket, code: ErrorCode, message: String) {
    let _ = send_raw(
        socket,
        ServerFrame::Error {
            id: None,
            code,
            message,
        },
    )
    .await;
    let _ = socket.close().await;
}

/// Returns the close frame that tells a client why the Space is ending.
///
/// A draining Space answers `1012` (Service Restart), so the client reconnects
/// silently to the new Owner; any other stop keeps the historical empty close.
const SERVICE_RESTART: CloseCode = 1012;

pub(super) fn stopping_close(restart: bool) -> Message {
    if restart {
        Message::Close(Some(CloseFrame {
            code: SERVICE_RESTART,
            reason: "the Space is restarting".into(),
        }))
    } else {
        Message::Close(None)
    }
}

async fn handle_socket(
    mut socket: WebSocket,
    server: Arc<SpaceServer>,
    account: Account,
    session: crate::identity::Session,
    browser_origin: String,
) {
    let connection = ConnectionId::new();
    // The handshake and the record subscription are two waits; a removal that
    // lands between the request's authentication and this point must still
    // end the socket. Subscribe first, and state the session is live.
    let mut revocations = server.revocations.subscribe();
    match server
        .session_is_live_with_source(account.id, &session)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            close_with(
                &mut socket,
                ErrorCode::Unauthorized,
                "this session was removed".to_owned(),
            )
            .await;
            return;
        }
        Err(error) => {
            close_with(&mut socket, ErrorCode::Internal, error.to_string()).await;
            return;
        }
    }
    let mut handshake_heartbeat = tokio::time::interval(HEARTBEAT);
    handshake_heartbeat.tick().await;
    // The greeting wait must end with the Space: a client that connects and
    // never sends `hello` holds this handler, and with it a server handle that
    // keeps the home lock. Subscribe before the wait and check the flag, so a
    // stop that landed just before the subscription is still seen.
    let mut stopping = server.stopping.subscribe();
    if server.is_closed() {
        let _ = socket.send(stopping_close(server.pod_draining())).await;
        return;
    }
    let text = loop {
        tokio::select! {
            biased;
            // The Space is stopping before the handshake finished.
            _ = stopping.recv() => {
                let _ = socket.send(stopping_close(server.pod_draining())).await;
                return;
            }
            revoked = revocations.recv() => {
                let removed =
                    super::sessions::revocation_ends(&server, account.id, &session, revoked).await;
                if removed {
                    close_with(
                        &mut socket,
                        ErrorCode::Unauthorized,
                        "this session was removed".to_owned(),
                    )
                    .await;
                    return;
                }
            }
            _ = handshake_heartbeat.tick() => {
                if !server
                    .session_is_live_with_source(account.id, &session)
                    .await
                    .unwrap_or(false)
                {
                    close_with(
                        &mut socket,
                        ErrorCode::Unauthorized,
                        "this session was removed".to_owned(),
                    )
                    .await;
                    return;
                }
            }
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) => break text,
                _ => return,
            },
        }
    };
    let (hello, capabilities, time_zone, client_release) = match parse_client_frame(text.as_str()) {
        Ok(ClientFrame::Hello {
            version,
            capabilities,
            time_zone,
            release,
        }) => (
            version,
            capabilities.into_iter().collect::<HashSet<String>>(),
            time_zone,
            release,
        ),
        _ => {
            let _ = send_raw(
                &mut socket,
                ServerFrame::ProtocolError {
                    message: "the first frame must be hello".to_owned(),
                    code: None,
                    release: None,
                },
            )
            .await;
            return;
        }
    };
    let release = server.client_release().await;
    // A client's own release is untrusted and bounded with the frame; keep the
    // log line short even when the greeting names a huge string.
    let client_release =
        client_release.map(|release| release.chars().take(120).collect::<String>());
    let hello_frame = match negotiate_hello(
        hello,
        MIN_PROTOCOL_VERSION,
        PROTOCOL_VERSION,
        release.clone(),
    ) {
        Ok(frame) => frame,
        Err(frame) => {
            let _ = send_raw(&mut socket, frame).await;
            tracing::warn!(
                target: "neha::ws",
                event = "hello.rejected",
                client_version = hello,
                min_version = MIN_PROTOCOL_VERSION,
                space_version = PROTOCOL_VERSION,
                client_release = client_release.as_deref(),
                space_release = release.as_deref(),
                "the client speaks a protocol version outside the Space's window"
            );
            return;
        }
    };
    server.presence.connect(
        account.id,
        session.id,
        connection.id(),
        time_zone.as_deref(),
    );
    let mut connection_guard = ConnectionGuard {
        server: Arc::clone(&server),
        account: account.id,
        session: session.id,
        connection,
        registered_fanout: false,
    };
    // A User who existed before the initial-Bot offer reaches it here: the
    // first connection after the upgrade is enough. Run the offer before the
    // hello frame so the client's first bot/chat reads already observe Neha.
    // The offer is recorded once per account, so a reconnect or a second
    // device changes nothing. The offer is a write, so a frozen Space or a
    // Member who left refuses it the same way a command is refused; the
    // connection itself stays open.
    let context = server.command_context();
    match commands::admit_write_gate(&context, account.id, true, true).await {
        Ok(()) => match commands::ensure_primary_bot(&context, &account).await {
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    target: "neha::ws",
                    event = "primary_bot.offer_failed",
                    "the initial Bot offer failed: {error}"
                );
            }
        },
        Err(error) => {
            tracing::warn!(
                target: "neha::ws",
                event = "primary_bot.offer_refused",
                "the initial Bot offer was not admitted: {error}"
            );
        }
    }

    if send_raw(&mut socket, hello_frame).await.is_err() {
        return;
    }
    server.fanout.register(
        connection,
        account.id,
        session.id,
        Arc::new(capabilities.clone()),
    );
    connection_guard.registered_fanout = true;

    let (mut sink, mut stream) = socket.split();
    let mut computer_changes = server.links.changes();
    let wants_computer_changes = capabilities.contains(neha::surface::COMPUTER_CHANGES_CAPABILITY);
    let mut background_changes = server.links.background_changes();
    let wants_background_changes =
        capabilities.contains(neha::surface::BACKGROUND_PROCESSES_CAPABILITY);
    let (out, mut pending) = mpsc::channel::<ServerFrame>(128);
    let close_server = Arc::clone(&server);
    let writer = tokio::spawn(async move {
        while let Some(frame) = pending.recv().await {
            let Ok(text) = serde_json::to_string(&frame) else {
                break;
            };
            if text.len() > MAX_FRAME_BYTES {
                let notice = ServerFrame::ProtocolError {
                    message: "a frame exceeded the 1 MiB limit".to_owned(),
                    code: None,
                    release: None,
                };
                if let Ok(text) = serde_json::to_string(&notice) {
                    let _ = sink.send(Message::Text(text.into())).await;
                }
                break;
            }
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        // A socket the Space ends says goodbye instead of resetting the
        // connection, so a client can tell the Space closed it. A draining
        // Space answers 1012 only once its drain stop/store-close reached this
        // Space, so non-drain closes during the safe-point wait stay normal.
        let draining_close = close_server.pod_draining()
            && (close_server.is_closed() || close_server.store.is_closed());
        let _ = sink.send(stopping_close(draining_close)).await;
    });

    let mut forwarder: Option<JoinHandle<ForwarderEnd>> = None;
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.tick().await;

    loop {
        if server.is_closed() {
            break;
        }
        tokio::select! {
            biased;
            // The Space is stopping: end this socket so its handler can drop
            // the server handle that keeps the home lock.
            _ = stopping.recv() => break,
            // A subscription forwarder that hit a record or liveness failure
            // ends the connection instead of leaving it heartbeating without
            // an active subscription. Queue closure and a replaced queue keep
            // the socket open for commands and a later Subscribe.
            end = async {
                match forwarder.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            }, if forwarder.is_some() => {
                forwarder = None;
                match end {
                    Ok(ForwarderEnd::QueueClosed | ForwarderEnd::Completed) => {}
                    Ok(ForwarderEnd::StoreFailed) => {
                        let _ = send(
                            &out,
                            ServerFrame::Error {
                                id: None,
                                code: ErrorCode::Internal,
                                message: "the record could not be read".to_owned(),
                            },
                        )
                        .await;
                        break;
                    }
                    Ok(ForwarderEnd::SessionGone) => {
                        let _ = send(
                            &out,
                            ServerFrame::Error {
                                id: None,
                                code: ErrorCode::Unauthorized,
                                message: "this session was removed".to_owned(),
                            },
                        )
                        .await;
                        break;
                    }
                    Ok(ForwarderEnd::SessionCheckFailed | ForwarderEnd::Failed) => break,
                    Err(error) if error.is_cancelled() => {}
                    Err(_) => break,
                }
            }
            changed = computer_changes.recv(), if wants_computer_changes => {
                // A lagged connection reconnects and reloads all its views.
                let Ok(computer) = changed else { break; };
                let readable = {
                    let Ok(state) = server.state.read() else { break; };
                    state.computers.get(&computer).is_some_and(|c| c.owner == account.id)
                        || state.bots.values().any(|bot| bot.computer == computer && state.can_use_bot(bot.id, account.id).is_some())
                };
                if readable {
                    if !server.session_is_live_with_source(account.id, &session).await.unwrap_or(false) {
                        break;
                    }
                    if send(&out, ServerFrame::ComputerChanged { computer }).await.is_err() { break; }
                }
            }
            changed = background_changes.recv(), if wants_background_changes => {
                let Ok((computer, acting)) = changed else { break; };
                let readable = {
                    let Ok(state) = server.state.read() else { break; };
                    background_change_is_readable(&state, account.id, computer, acting)
                };
                if readable {
                    if !server.session_is_live_with_source(account.id, &session).await.unwrap_or(false) {
                        break;
                    }
                    if send(&out, ServerFrame::BackgroundProcessesChanged { computer }).await.is_err() { break; }
                }
            }
            revoked = revocations.recv() => {
                // A command or a sign-out ended this session; finish the frames
                // already queued and tell the client why its next request will
                // fail, rather than letting a removed session act.
                let removed =
                    super::sessions::revocation_ends(&server, account.id, &session, revoked).await;
                if removed {
                    let _ = send(
                        &out,
                        ServerFrame::Error {
                            id: None,
                            code: ErrorCode::Unauthorized,
                            message: "this session was removed".to_owned(),
                        },
                    )
                    .await;
                    break;
                }
            }
            _ = heartbeat.tick() => {
                if send_heartbeat(&server, account.id, &session, &out)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                let Message::Text(text) = message else { continue; };
                match parse_client_frame(text.as_str()) {
                    Ok(ClientFrame::Hello { .. }) => {
                        if send(
                            &out,
                            ServerFrame::ProtocolError {
                                message: "hello was already sent".to_owned(),
                                code: None,
                                release: None,
                            },
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Ok(ClientFrame::Subscribe {
                        id: _,
                        cursor,
                        tail,
                        limit,
                    }) => {
                        // A removed session must read no snapshots and no live
                        // events, whether its broadcast arrived or not.
                        match server.session_is_live_with_source(account.id, &session).await {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: None,
                                        code: ErrorCode::Unauthorized,
                                        message: "this session was removed".to_owned(),
                                    },
                                )
                                .await;
                                break;
                            }
                            Err(error) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: None,
                                        code: ErrorCode::Internal,
                                        message: error.to_string(),
                                    },
                                )
                                .await;
                                break;
                            }
                        }
                        if let Some(task) = forwarder.take() {
                            // Await the abort: a replaced forwarder owns a
                            // server handle, and the home lock lives as long
                            // as the last one. Abort alone only schedules the
                            // teardown, so a stop could still miss the handle.
                            task.abort();
                            let _ = task.await;
                        }
                        let Some(queue) = server.fanout.subscribe(
                            connection,
                            Arc::new(capabilities.clone()),
                        ) else {
                            break;
                        };
                        forwarder = Some(spawn_forwarder(
                            queue,
                            server.clone(),
                            out.clone(),
                            SubscriptionRequest { cursor, tail, limit },
                            (account.id, session.clone()),
                            capabilities.clone(),
                        ));
                    }
                    Ok(ClientFrame::Command { id, mut command }) => {
                        if server.is_closed() {
                            if !server.pod_draining() {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: Some(id),
                                        code: ErrorCode::Unavailable,
                                        message: "the Space is stopping".to_owned(),
                                    },
                                )
                                .await;
                            }
                            break;
                        }
                        if server.pod_draining() && server.store.is_closed() {
                            wait_for_drain_close(&server, &mut stopping).await;
                            break;
                        }
                        if send(&out, ServerFrame::Accepted { id }).await.is_err() {
                            break;
                        }
                        // A session a command ended must not act again even if
                        // the broadcast of its removal was lost.
                        match server.session_is_live_with_source(account.id, &session).await {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: None,
                                        code: ErrorCode::Unauthorized,
                                        message: "this session was removed".to_owned(),
                                    },
                                )
                                .await;
                                break;
                            }
                            Err(error) => {
                                if server.pod_draining()
                                    && (server.is_closed() || server.store.is_closed())
                                {
                                    wait_for_drain_close(&server, &mut stopping).await;
                                    break;
                                }
                                let _ = send(
                                    &out,
                                    ServerFrame::Error {
                                        id: Some(id),
                                        code: ErrorCode::Internal,
                                        message: error.to_string(),
                                    },
                                )
                                .await;
                                break;
                            }
                        }
                        let required = commands::spec(&command).capability;
                        if let Some(capability) = required
                            && !capabilities.contains(capability)
                        {
                            let _ = send(
                                &out,
                                ServerFrame::Error {
                                    id: Some(id),
                                    code: ErrorCode::Forbidden,
                                    message: format!(
                                        "this command requires the {capability} capability"
                                    ),
                                },
                            )
                            .await;
                            continue;
                        }
                        // Sending several Files is only safe to a caller that
                        // declared the capability (and was told the Space
                        // advertises it). A client that does not would lose
                        // every File after the first if an older Space
                        // ignored the additive `files` field.
                        if let CommandCall::MessageSend(message) = &command
                            && neha::record::canonical_message_files(message.file, &message.files).len()
                                > 1
                            && !capabilities.contains(MESSAGE_FILES_CAPABILITY)
                        {
                            let _ = send(
                                &out,
                                ServerFrame::Error {
                                    id: Some(id),
                                    code: ErrorCode::Forbidden,
                                    message: format!(
                                        "sending several Files requires the {MESSAGE_FILES_CAPABILITY} capability"
                                    ),
                                },
                            )
                            .await;
                            continue;
                        }
                        // Changing a Standing Work trigger is refused unless the
                        // client knows workday schedules: an older client would
                        // replace a `workdays` trigger with the `daily` one it
                        // understands and silently lose the statutory calendar.
                        // Pausing, renaming, or editing the prompt still works.
                        // The trigger kind is inspected only for a caller who
                        // may manage the target, so an unrelated client cannot
                        // probe across Users by naming a guessed identifier.
                        let replaces_workdays = match &command {
                            CommandCall::StandingWorkUpdate(update) if update.trigger.is_some() => {
                                server
                                    .plane
                                    .state
                                    .read()
                                    .map(|state| {
                                        standing_work_update_replaces_workdays(
                                            &state,
                                            account.id,
                                            update,
                                        )
                                    })
                                    .unwrap_or(false)
                            }
                            _ => false,
                        };
                        if let Some(message) = legacy_standing_work_trigger_refusal(
                            &capabilities,
                            &command,
                            replaces_workdays,
                        ) {
                            let _ = send(
                                &out,
                                ServerFrame::Error {
                                    id: Some(id),
                                    code: ErrorCode::Forbidden,
                                    message,
                                },
                            )
                            .await;
                            continue;
                        }
                        let mut context = server.command_context_for_connection(connection.id());
                        context.browser_origin = browser_origin.clone();
                        let command_span = tracing::info_span!(
                            target: "neha::command",
                            "command",
                            command_id = %id,
                            otel.kind = "internal",
                        );
                        command_span.in_scope(|| {
                            tracing::debug!(target: "neha::command", event = "command.start", command_id = %id, "a command started");
                        });
                        let secure_forms_projection = if capabilities
                            .contains(VAULT_SECURE_FORMS_CAPABILITY)
                        {
                            None
                        } else {
                            match &command {
                                CommandCall::VaultList { .. } => {
                                    Some(VaultSecureFormsProjection::VaultList)
                                }
                                CommandCall::AttentionList => {
                                    Some(VaultSecureFormsProjection::AttentionList)
                                }
                                _ => None,
                            }
                        };
                        // A client that predates process wakes reads them as
                        // the ordinary unattended Run its vocabulary knows.
                        let process_events_projection =
                            projects_process_event_origins(&capabilities, &command);
                        // A client that predates voice input or read-aloud
                        // reads the newer call kinds as the Auto review kind
                        // its closed vocabulary knows.
                        let voice_usage_projection = projects_voice_usage(&capabilities, &command);
                        // A client that predates gummy Bot pictures reads them
                        // as compatible dice pictures on wire answers.
                        let gummy_bot_picture_projection =
                            projects_gummy_bot_pictures(&capabilities, &command);
                        // A client that predates workday schedules reads them
                        // as the ordinary daily schedule its vocabulary knows.
                        let standing_work_workdays_projection =
                            projects_standing_work_workdays(&capabilities, &command);
                        // A client that does not declare `message_pagination_v1`
                        // still receives a bare `Array<MessageView>` safely
                        // capped to the newest `MAX_MESSAGE_PAGE_LIMIT` entries.
                        let legacy_message_list =
                            !capabilities.contains(MESSAGE_PAGINATION_CAPABILITY)
                                && matches!(
                                    &command,
                                    CommandCall::ChatRead { .. }
                                        | CommandCall::ConversationRead { .. }
                                );
                        if legacy_message_list {
                            match &mut command {
                                CommandCall::ChatRead { limit, message, .. }
                                | CommandCall::ConversationRead { limit, message, .. }
                                    if limit.is_none() && message.is_none() =>
                                {
                                    *limit = Some(MAX_MESSAGE_PAGE_LIMIT);
                                }
                                _ => {}
                            }
                        }
                        let outcome = commands::execute(&context, &account, &session, id, command)
                            .instrument(command_span.clone())
                            .await;
                        let mut result = match outcome {
                            Ok(outcome) => {
                                // The pump is woken before any frame whose failure
                                // ends this loop: a lost answer must not lose the run.
                                for bot in outcome.queued {
                                    server.runs.enqueue_deps(&server.run_deps(), bot);
                                }
                                if let Some(seq) = outcome.committed
                                    && send(&out, ServerFrame::Committed { id, seq }).await.is_err()
                                {
                                    break;
                                }
                                outcome.result
                            }
                            Err(error) => {
                                if server.pod_draining()
                                    && error.code() == ErrorCode::Unavailable
                                    && (server.is_closed() || server.store.is_closed())
                                {
                                    // The Space store closed for a Pod drain before this
                                    // command could commit. Omit `ServerFrame::Error` and
                                    // close with 1012 once the lease is released so the
                                    // client keeps the command pending and replays it with
                                    // the same `command_id` on the new Owner.
                                    wait_for_drain_close(&server, &mut stopping).await;
                                    break;
                                }
                                command_span.in_scope(|| {
                                    tracing::warn!(
                                        target: "neha::command",
                                        event = "command.fail",
                                        command_id = %id,
                                        code = ?error.code(),
                                        "a command failed"
                                    );
                                });
                                crate::metrics::install().ws_command_error(&format!("{:?}", error.code()));
                                let _ = send(&out, ServerFrame::Error { id: Some(id), code: error.code(), message: error.to_string() }).await;
                                continue;
                            }
                        };
                        if let Some(projection) = secure_forms_projection {
                            project_vault_secure_forms_response(projection, &mut result);
                        }
                        if process_events_projection {
                            degrade_process_event_origins(&mut result);
                        }
                        if let Some(kinds) = &voice_usage_projection {
                            project_voice_usage_response(&mut result, kinds);
                        }
                        if gummy_bot_picture_projection {
                            neha_record::audience::degrade_gummy_bot_pictures(&mut result);
                        }
                        if let Some(projection) = standing_work_workdays_projection {
                            project_standing_work_workdays_response(projection, &mut result);
                        }
                        if legacy_message_list
                            && let Some(messages) =
                                result.get_mut("messages").map(serde_json::Value::take)
                        {
                            result = messages;
                        }
                        if send(&out, ServerFrame::Confirmed { id, result }).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        if send(
                            &out,
                            ServerFrame::ProtocolError {
                                message: "the frame is not valid JSON".to_owned(),
                                code: None,
                                release: None,
                            },
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    }

    drop(connection_guard);
    if let Some(task) = forwarder.take() {
        // Await the abort so the forwarder's server handle is dropped before
        // this handler ends: the home lock lives as long as the last handle.
        task.abort();
        let _ = task.await;
    }
    drop(out);
    let _ = writer.await;
}

/// Builds the handshake answer for a client's `hello` version against one
/// supported protocol window.
///
/// The Space answers inside `min..=current` by echoing the caller's version,
/// and refuses anything outside with `UnsupportedVersion`.
fn negotiate_hello(
    hello: u16,
    min: u16,
    current: u16,
    release: Option<String>,
) -> Result<ServerFrame, ServerFrame> {
    if !protocol_version_supported(hello, min, current) {
        return Err(ServerFrame::ProtocolError {
            message: format!(
                "protocol version mismatch: client speaks {hello}, Space supports {min}..={current}"
            ),
            code: Some(ErrorCode::UnsupportedVersion),
            release,
        });
    }
    Ok(ServerFrame::Hello {
        // Echo the caller's negotiated version: a client asserts that the
        // Space answers in the protocol it sent, so the window stays
        // usable when a later release widens it.
        version: hello,
        capabilities: vec![
            SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
            MESSAGE_FILES_CAPABILITY.to_owned(),
            neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
            STANDING_WORK_WORKDAYS_CAPABILITY.to_owned(),
            neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
            neha::surface::LABS_CAPABILITY.to_owned(),
            neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
            neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
            neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
        ],
        release,
    })
}

/// Waits briefly for a draining Space's close signal so the socket flushes
/// `1012` only after the drain checkpoint released the lease and removed the
/// runtime from the serving map.
async fn wait_for_drain_close(
    server: &SpaceServer,
    stopping: &mut tokio::sync::broadcast::Receiver<()>,
) {
    if !server.is_closed() {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), stopping.recv()).await;
    }
}

/// Applies one frame limit to a WebSocket upgrade.
///
/// A message may carry several frames, so both limits name the same number: a
/// frame limit below it would let one message assemble from more frames than a
/// single read allows, and a message limit below it would refuse what the Space
/// itself can send.
pub(super) fn limit_frames(
    upgrade: axum::extract::WebSocketUpgrade,
    bytes: usize,
) -> axum::extract::WebSocketUpgrade {
    upgrade.max_message_size(bytes).max_frame_size(bytes)
}

async fn send_raw(socket: &mut WebSocket, frame: ServerFrame) -> Result<(), ()> {
    let text = serde_json::to_string(&frame).map_err(|_| ())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}

async fn send(out: &mpsc::Sender<ServerFrame>, frame: ServerFrame) -> Result<(), ()> {
    out.send(frame).await.map_err(|_| ())
}

#[derive(Clone, Copy)]
enum VaultSecureFormsProjection {
    VaultList,
    AttentionList,
}

/// Which Standing Work command answer needs the workdays trigger projection.
#[derive(Clone, Copy)]
enum StandingWorkWorkdaysProjection {
    List,
    Update,
}

/// Whether `account` may manage `update.work` and it replaces a `workdays`
/// trigger.
///
/// A legacy-client refusal is only safe once the caller is known to be the
/// Standing Work's creator or its Bot's owner. Otherwise a client could tell
/// whether an arbitrary identifier exists and holds a workday trigger by the
/// capability refusal, learning another User's task type. The command handler
/// still answers the ordinary ownership refusal for an unrelated caller.
fn standing_work_update_replaces_workdays(
    state: &neha_record::state::State,
    account: neha::id::Id,
    update: &neha::record::StandingWorkUpdate,
) -> bool {
    if update.trigger.is_none() {
        return false;
    }
    let Some(work) = state.standing_work.get(&update.work) else {
        return false;
    };
    let manageable = work.creator == account
        || state
            .bots
            .get(&work.bot)
            .is_some_and(|bot| bot.owner == account);
    manageable
        && matches!(
            &work.trigger,
            neha::record::StandingTrigger::Schedule(schedule) if schedule.workdays.is_some()
        )
}

/// Refuses a Standing Work update that changes the trigger from a client
/// without [`STANDING_WORK_WORKDAYS_CAPABILITY`].
///
/// Such a client cannot name or read the `workdays` schedule, so letting its
/// update through would replace a workday trigger with a weekday one. Updates
/// that only pause, rename, or change the prompt keep working. The caller is
/// told this only after [`standing_work_update_replaces_workdays`] confirms
/// the caller may manage the work.
fn legacy_standing_work_trigger_refusal(
    capabilities: &HashSet<String>,
    command: &CommandCall,
    replaces_workdays: bool,
) -> Option<String> {
    match command {
        CommandCall::StandingWorkUpdate(update)
            if update.trigger.is_some()
                && replaces_workdays
                && !capabilities.contains(STANDING_WORK_WORKDAYS_CAPABILITY) =>
        {
            Some(format!(
                "changing a Standing Work trigger requires the {STANDING_WORK_WORKDAYS_CAPABILITY} capability"
            ))
        }
        _ => None,
    }
}

/// Whether this command's answer carries a Standing Work trigger a client
/// without [`STANDING_WORK_WORKDAYS_CAPABILITY`] cannot decode.
fn projects_standing_work_workdays(
    capabilities: &HashSet<String>,
    command: &CommandCall,
) -> Option<StandingWorkWorkdaysProjection> {
    if capabilities.contains(STANDING_WORK_WORKDAYS_CAPABILITY) {
        return None;
    }
    match command {
        CommandCall::StandingWorkList { .. } => Some(StandingWorkWorkdaysProjection::List),
        CommandCall::StandingWorkUpdate(_) => Some(StandingWorkWorkdaysProjection::Update),
        _ => None,
    }
}

/// Rewrites workday schedules in a Standing Work command answer to the daily
/// schedule an older client decodes.
fn project_standing_work_workdays_response(
    projection: StandingWorkWorkdaysProjection,
    result: &mut serde_json::Value,
) {
    match projection {
        StandingWorkWorkdaysProjection::List => {
            if let Some(works) = result.as_array_mut() {
                for work in works {
                    neha_record::audience::degrade_standing_work_view(work);
                }
            }
        }
        StandingWorkWorkdaysProjection::Update => {
            if let Some(work) = result.get_mut("work") {
                neha_record::audience::degrade_standing_work_view(work);
            }
        }
    }
}

/// Strips `ephemeral_only` and degrades `format: "one_time_code"` from Vault
/// and attention command answers for clients that do not advertise
/// [`VAULT_SECURE_FORMS_CAPABILITY`], keeping older closed `VaultFieldFormat`
/// decoders working during a rolling upgrade.
fn project_vault_secure_forms_response(
    projection: VaultSecureFormsProjection,
    result: &mut serde_json::Value,
) {
    match projection {
        VaultSecureFormsProjection::VaultList => {
            if let Some(entries) = result
                .get_mut("entries")
                .and_then(serde_json::Value::as_array_mut)
            {
                for entry in entries {
                    if let Some(schema) = entry.get_mut("schema") {
                        neha_record::audience::degrade_vault_secure_forms_schema(schema);
                    }
                }
            }
            if let Some(requests) = result
                .get_mut("requests")
                .and_then(serde_json::Value::as_array_mut)
            {
                for request in requests {
                    if let Some(object) = request.as_object_mut() {
                        object.remove("ephemeral_only");
                        if let Some(schema) = object.get_mut("schema") {
                            neha_record::audience::degrade_vault_secure_forms_schema(schema);
                        }
                    }
                }
            }
        }
        VaultSecureFormsProjection::AttentionList => {
            if let Some(items) = result
                .get_mut("items")
                .and_then(serde_json::Value::as_array_mut)
            {
                for item in items {
                    if let Some(request) = item
                        .get_mut("request")
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        request.remove("ephemeral_only");
                        if let Some(schema) = request.get_mut("schema") {
                            neha_record::audience::degrade_vault_secure_forms_schema(schema);
                        }
                    }
                }
            }
        }
    }
}

/// Rewrites a process-woken Run's origin for a client that cannot decode it.
///
/// The closed `RunOrigin` of an older client has no `process_event` value, so
/// a listing or a trace would fail to parse. The older vocabulary's
/// `subagent_delivery` names an ordinary unattended Run there, which keeps
/// every other field meaningful. The record keeps the real origin.
fn degrade_process_event_origins(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            if object
                .get("origin")
                .is_some_and(|origin| origin == "process_event")
            {
                object.insert(
                    "origin".to_owned(),
                    serde_json::Value::String("subagent_delivery".to_owned()),
                );
            }
            for child in object.values_mut() {
                degrade_process_event_origins(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                degrade_process_event_origins(item);
            }
        }
        _ => {}
    }
}

/// Whether one connection must re-read after a background-process change.
///
/// A change caused by one User's process is that User's conversation with a
/// shared Bot: only the acting User and the Computer's Owner may learn that
/// something changed. A machine-wide change (`acting` is `None`, such as a
/// reset or a drain) still reaches every User of a Bot on that Computer.
fn background_change_is_readable(
    state: &neha_record::state::State,
    account: neha::id::Id,
    computer: neha::id::Id,
    acting: Option<neha::id::Id>,
) -> bool {
    let owner = state
        .computers
        .get(&computer)
        .is_some_and(|view| view.owner == account);
    match acting {
        Some(acting) => owner || acting == account,
        None => {
            owner
                || state.bots.values().any(|bot| {
                    bot.computer == computer && state.can_use_bot(bot.id, account).is_some()
                })
        }
    }
}

/// Whether this command's answer carries Run origins an older client cannot
/// decode.
///
/// A client that predates process wakes reads them as the ordinary unattended
/// Run its closed vocabulary knows; the record keeps the real origin.
fn projects_process_event_origins(capabilities: &HashSet<String>, command: &CommandCall) -> bool {
    !capabilities.contains(PROCESS_EVENTS_CAPABILITY)
        && matches!(
            command,
            CommandCall::RunShow { .. } | CommandCall::RunList(_) | CommandCall::RunTrace(_)
        )
}

/// The usage call kinds a client reads as the Auto review origin until it
/// names the capability that introduced the kind.
const VOICE_USAGE_KINDS: [(&str, &str); 2] = [
    (neha::surface::VOICE_INPUT_CAPABILITY, "transcribe"),
    (neha::surface::VOICE_SPEECH_CAPABILITY, "speech"),
];

/// The usage call kinds in this command's answer that an older client cannot
/// decode, when it carries any.
///
/// A client that predates voice input reads `transcribe` as the Auto review
/// origin its closed vocabulary knows, and one that predates read-aloud reads
/// `speech` the same way; a client that names the capability keeps the real
/// kind, and the ledger row always does.
fn projects_voice_usage(
    capabilities: &HashSet<String>,
    command: &CommandCall,
) -> Option<Vec<&'static str>> {
    if !matches!(command, CommandCall::UsageSummary(_)) {
        return None;
    }
    let kinds: Vec<&'static str> = VOICE_USAGE_KINDS
        .iter()
        .filter(|(capability, _)| !capabilities.contains(*capability))
        .map(|(_, kind)| *kind)
        .collect();
    (!kinds.is_empty()).then_some(kinds)
}

/// Rewrites transcription usage origins in one `usage_summary` answer to the
/// Auto review origin an older client decodes.
fn project_voice_usage_response(result: &mut serde_json::Value, kinds: &[&str]) {
    let Some(rows) = result
        .get_mut("by_origin")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for row in rows {
        if row
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kinds.contains(&kind))
        {
            row["kind"] = serde_json::Value::String("review".to_owned());
        }
    }
}

/// Whether this command's answer may carry a `BotPicture::Gummy` that a client
/// without [`BOT_PICTURE_GUMMY_CAPABILITY`] cannot decode.
fn projects_gummy_bot_pictures(capabilities: &HashSet<String>, command: &CommandCall) -> bool {
    !capabilities.contains(BOT_PICTURE_GUMMY_CAPABILITY)
        && matches!(
            command,
            CommandCall::BotCreate(_)
                | CommandCall::BotUpdate(_)
                | CommandCall::BotMove { .. }
                | CommandCall::BotSharing(_)
                | CommandCall::BotList
                | CommandCall::BotShow { .. }
                | CommandCall::BotMcpEnable { .. }
                | CommandCall::BotMcpDisable { .. }
                | CommandCall::BotSkillEnable { .. }
                | CommandCall::BotSkillDisable { .. }
                | CommandCall::ChatList
                | CommandCall::ChatOpen { .. }
                | CommandCall::GroupList
                | CommandCall::GroupShow { .. }
                | CommandCall::GroupCreate(_)
                | CommandCall::GroupUpdate(_)
                | CommandCall::Search(_)
        )
}

#[cfg(test)]
mod tests {
    use super::{
        BOT_PICTURE_GUMMY_CAPABILITY, ErrorCode, PROCESS_EVENTS_CAPABILITY, PROTOCOL_VERSION,
        SERVICE_RESTART, STANDING_WORK_WORKDAYS_CAPABILITY, ServerFrame,
        StandingWorkWorkdaysProjection, VaultSecureFormsProjection, background_change_is_readable,
        degrade_process_event_origins, legacy_standing_work_trigger_refusal, negotiate_hello,
        project_standing_work_workdays_response, project_vault_secure_forms_response,
        project_voice_usage_response, projects_gummy_bot_pictures, projects_process_event_origins,
        projects_standing_work_workdays, projects_voice_usage,
        standing_work_update_replaces_workdays, stopping_close,
    };
    use axum::extract::ws::Message;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::surface::CommandCall;
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn an_older_client_reads_a_process_wake_as_a_delivery() {
        // The listing and trace answers carry the Run's origin; an older
        // client's closed enum cannot decode `process_event`, so the answer
        // rewrites it for that reader alone.
        let mut result = json!({
            "runs": [
                {"run": "r1", "origin": "process_event"},
                {"run": "r2", "origin": "user"},
            ],
            "run": {"origin": "process_event"},
        });
        degrade_process_event_origins(&mut result);
        assert_eq!(result["runs"][0]["origin"], json!("subagent_delivery"));
        assert_eq!(result["runs"][1]["origin"], json!("user"));
        assert_eq!(result["run"]["origin"], json!("subagent_delivery"));
    }

    #[test]
    fn an_older_client_reads_voice_origins_as_review() {
        // `usage_summary.by_origin` carries the closed call-kind vocabulary;
        // a client that predates voice input cannot decode `transcribe`, and
        // one that predates read-aloud cannot decode `speech`. Each kind sits
        // behind its own capability, so a dictation-era client keeps its real
        // transcription rows while speech rows are folded.
        let summary = CommandCall::UsageSummary(neha::surface::UsageSummaryRequest::default());
        let legacy = HashSet::new();
        let dictation = HashSet::from([neha::surface::VOICE_INPUT_CAPABILITY.to_owned()]);
        let read_aloud = HashSet::from([neha::surface::VOICE_SPEECH_CAPABILITY.to_owned()]);
        let current = HashSet::from([
            neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
            neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
        ]);
        assert_eq!(
            projects_voice_usage(&legacy, &summary).as_deref(),
            Some(&["transcribe", "speech"][..])
        );
        assert_eq!(
            projects_voice_usage(&dictation, &summary).as_deref(),
            Some(&["speech"][..])
        );
        assert_eq!(
            projects_voice_usage(&read_aloud, &summary).as_deref(),
            Some(&["transcribe"][..])
        );
        assert_eq!(projects_voice_usage(&current, &summary), None);
        assert_eq!(
            projects_voice_usage(&legacy, &CommandCall::PreferenceList),
            None
        );

        let mut result = json!({
            "by_origin": [
                {"kind": "transcribe", "calls": 2},
                {"kind": "speech", "calls": 5},
                {"kind": "chat", "calls": 3},
                {"kind": "review", "calls": 1},
            ],
        });
        let kinds = projects_voice_usage(&dictation, &summary).expect("speech is folded");
        project_voice_usage_response(&mut result, &kinds);
        assert_eq!(result["by_origin"][0]["kind"], json!("transcribe"));
        assert_eq!(result["by_origin"][1]["kind"], json!("review"));
        assert_eq!(result["by_origin"][2]["kind"], json!("chat"));
        assert_eq!(result["by_origin"][3]["kind"], json!("review"));
    }

    #[test]
    fn an_older_client_reads_a_process_wake_show_as_a_delivery() {
        // `RunShow` carries the same origin field inside its Run view, so the
        // same projection must cover it; a capable client keeps the real one.
        let show = CommandCall::RunShow {
            run: neha::id::Id::new(),
        };
        assert!(projects_process_event_origins(&HashSet::new(), &show));
        let capable = HashSet::from([PROCESS_EVENTS_CAPABILITY.to_owned()]);
        assert!(!projects_process_event_origins(&capable, &show));
        assert!(projects_process_event_origins(
            &HashSet::new(),
            &CommandCall::RunList(Default::default())
        ));
        assert!(!projects_process_event_origins(
            &HashSet::new(),
            &CommandCall::ProcessSessionList(Default::default())
        ));
    }

    #[test]
    fn an_older_client_reads_gummy_bot_pictures_as_dice_on_command_answers() {
        assert!(projects_gummy_bot_pictures(
            &HashSet::new(),
            &CommandCall::BotList
        ));
        assert!(projects_gummy_bot_pictures(
            &HashSet::new(),
            &CommandCall::ChatList
        ));
        let capable = HashSet::from([BOT_PICTURE_GUMMY_CAPABILITY.to_owned()]);
        assert!(!projects_gummy_bot_pictures(
            &capable,
            &CommandCall::BotList
        ));
        assert!(!projects_gummy_bot_pictures(
            &capable,
            &CommandCall::ChatList
        ));

        let mut result = json!({
            "bot": {"picture": {"engine": "gummy", "material": "sea_salt"}},
            "chats": [{"bot_picture": {"engine": "gummy", "material": "amber"}}],
        });
        neha_record::audience::degrade_gummy_bot_pictures(&mut result);
        assert_eq!(
            result["bot"]["picture"],
            json!({"engine": "dice", "colour": "blue", "value": 1})
        );
        assert_eq!(
            result["chats"][0]["bot_picture"],
            json!({"engine": "dice", "colour": "orange", "value": 1})
        );
    }

    #[test]
    fn an_older_client_reads_a_workdays_schedule_as_daily_and_cannot_change_a_trigger() {
        use neha::record::{
            StandingDaily, StandingSchedule, StandingTrigger, StandingWorkUpdate, StandingWorkdays,
        };

        let daily = StandingTrigger::Schedule(StandingSchedule {
            daily: Some(StandingDaily {
                time: "09:00".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        let workdays = StandingTrigger::Schedule(StandingSchedule {
            workdays: Some(StandingWorkdays {
                calendar: "CN".to_owned(),
                time: "07:30".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        let update_with_trigger = CommandCall::StandingWorkUpdate(StandingWorkUpdate {
            work: neha::id::Id::new(),
            trigger: Some(workdays),
            ..StandingWorkUpdate::default()
        });
        let update_paused = CommandCall::StandingWorkUpdate(StandingWorkUpdate {
            work: neha::id::Id::new(),
            paused: Some(true),
            ..StandingWorkUpdate::default()
        });

        let baseline = HashSet::new();
        let capable = HashSet::from([STANDING_WORK_WORKDAYS_CAPABILITY.to_owned()]);
        // A trigger rewrite from a client without the capability is refused
        // with the capability name; a pause-only update and a capable
        // client's update keep working.
        let refusal = legacy_standing_work_trigger_refusal(&baseline, &update_with_trigger, true)
            .expect("a legacy trigger update is refused");
        assert!(
            refusal.contains(STANDING_WORK_WORKDAYS_CAPABILITY),
            "{refusal}"
        );
        assert!(legacy_standing_work_trigger_refusal(&baseline, &update_paused, true).is_none());
        assert!(
            legacy_standing_work_trigger_refusal(&capable, &update_with_trigger, true).is_none()
        );
        // A legacy client still edits the trigger of a work that has no
        // workday schedule; only a workdays trigger would be silently lost.
        assert!(
            legacy_standing_work_trigger_refusal(&baseline, &update_with_trigger, false).is_none()
        );
        // Even a daily trigger rewrite is refused for a legacy client because
        // it could overwrite a workdays trigger it cannot see.
        let daily_update = CommandCall::StandingWorkUpdate(StandingWorkUpdate {
            work: neha::id::Id::new(),
            trigger: Some(daily),
            ..StandingWorkUpdate::default()
        });
        assert!(legacy_standing_work_trigger_refusal(&baseline, &daily_update, true).is_some());

        // The listing answer is an array; the update answer carries `work`.
        let list = CommandCall::StandingWorkList { bot: None };
        assert!(matches!(
            projects_standing_work_workdays(&baseline, &list),
            Some(StandingWorkWorkdaysProjection::List)
        ));
        assert!(projects_standing_work_workdays(&capable, &list).is_none());
        assert!(matches!(
            projects_standing_work_workdays(&baseline, &update_with_trigger),
            Some(StandingWorkWorkdaysProjection::Update)
        ));
        assert!(projects_standing_work_workdays(&capable, &update_with_trigger).is_none());
        assert!(
            projects_standing_work_workdays(
                &baseline,
                &CommandCall::StandingWorkRemove {
                    work: neha::id::Id::new(),
                },
            )
            .is_none()
        );

        let mut list_result = json!([
            {
                "work": neha::id::Id::new(),
                "trigger": {"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30"}},
                "next_due": "2026-02-13T23:30:00Z"
            },
            {
                "work": neha::id::Id::new(),
                "trigger": {"kind": "schedule", "daily": {"time": "09:00"}}
            }
        ]);
        project_standing_work_workdays_response(
            StandingWorkWorkdaysProjection::List,
            &mut list_result,
        );
        assert_eq!(
            list_result[0]["trigger"],
            json!({"kind": "schedule", "daily": {"time": "07:30"}})
        );
        assert_eq!(list_result[0]["next_due"], json!("2026-02-13T23:30:00Z"));
        assert_eq!(
            list_result[1]["trigger"],
            json!({"kind": "schedule", "daily": {"time": "09:00"}})
        );

        let mut update_result = json!({
            "user": neha::id::Id::new(),
            "work": {
                "work": neha::id::Id::new(),
                "trigger": {"kind": "schedule", "workdays": {"calendar": "CN", "time": "08:00"}}
            }
        });
        project_standing_work_workdays_response(
            StandingWorkWorkdaysProjection::Update,
            &mut update_result,
        );
        assert_eq!(
            update_result["work"]["trigger"],
            json!({"kind": "schedule", "daily": {"time": "08:00"}})
        );
    }

    /// A background change caused by one User's process never pings another
    /// User of the same shared Computer or Bot; a machine-wide change still
    /// reaches its Owner.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_background_change_reaches_only_its_author_and_the_owner() {
        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let owner = neha::id::Id::new();
        let acting = neha::id::Id::new();
        let stranger = neha::id::Id::new();
        let computer = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        space
            .record(
                neha::id::Id::new(),
                "background-change-privacy",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(acting),
                        json!({"display_name": "Acting", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(stranger),
                        json!({"display_name": "Stranger", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/home/owner",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Shared bot",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let state = space.state.read().unwrap();
        // The acting User and the Computer's Owner re-read their own change.
        assert!(background_change_is_readable(
            &state,
            acting,
            computer,
            Some(acting)
        ));
        assert!(background_change_is_readable(
            &state,
            owner,
            computer,
            Some(acting)
        ));
        // Another User of the same shared machine does not.
        assert!(!background_change_is_readable(
            &state,
            stranger,
            computer,
            Some(acting)
        ));
        // A machine-wide change reaches the Owner, never a stranger.
        assert!(background_change_is_readable(&state, owner, computer, None));
        assert!(!background_change_is_readable(
            &state, stranger, computer, None
        ));
    }

    #[test]
    fn a_draining_space_answers_the_restart_close_code() {
        let Message::Close(Some(frame)) = stopping_close(true) else {
            panic!("a draining Space sends a close frame");
        };
        assert_eq!(frame.code, SERVICE_RESTART);
        assert_eq!(SERVICE_RESTART, 1012);
        // Every other stop keeps the historical empty close.
        assert!(matches!(stopping_close(false), Message::Close(None)));
    }

    #[test]
    fn a_protocol_window_echoes_the_callers_version_and_rejects_outside_bounds() {
        let current = PROTOCOL_VERSION;
        let min = current - 1;
        let release = Some("v0.99.0".to_owned());

        let Ok(ServerFrame::Hello {
            version: older_echo,
            ..
        }) = negotiate_hello(min, min, current, release.clone())
        else {
            panic!("the older bound inside min..=current is accepted");
        };
        assert_eq!(
            older_echo, min,
            "Hello.version must echo the caller's version, not PROTOCOL_VERSION"
        );

        let Ok(ServerFrame::Hello {
            version: current_echo,
            capabilities,
            ..
        }) = negotiate_hello(current, min, current, release.clone())
        else {
            panic!("the current bound inside min..=current is accepted");
        };
        assert_eq!(current_echo, current);
        assert_eq!(
            capabilities,
            vec![
                neha::surface::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                neha::surface::MESSAGE_FILES_CAPABILITY.to_owned(),
                neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                STANDING_WORK_WORKDAYS_CAPABILITY.to_owned(),
                neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
                neha::surface::LABS_CAPABILITY.to_owned(),
                neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
                neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
                neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
            ],
            "the hello keeps the protocol-44 capabilities, adds workdays, feature_flags, labs, voice input, read-aloud, and the voice conversation, and advertises no direct staging"
        );
        assert!(
            capabilities.contains(&STANDING_WORK_WORKDAYS_CAPABILITY.to_owned()),
            "the hello advertises the workday-schedule capability: {capabilities:?}"
        );

        for rejected in [min - 1, current + 1] {
            let Err(ServerFrame::ProtocolError {
                code,
                release: error_release,
                ..
            }) = negotiate_hello(rejected, min, current, release.clone())
            else {
                panic!("version {rejected} outside {min}..={current} must be rejected");
            };
            assert_eq!(code, Some(ErrorCode::UnsupportedVersion));
            assert_eq!(error_release, release);
        }
    }

    #[test]
    fn vault_secure_forms_command_projection_degrades_for_older_clients() {
        let schema = json!({
            "type": "object",
            "fields": [
                {"key": "code", "title": "Code", "type": "string", "format": "one_time_code", "x-secret": true},
                {"key": "url", "title": "URL", "type": "string", "format": "uri"}
            ],
            "required": ["code"]
        });
        let mut vault_list = json!({
            "entries": [{"schema": schema.clone()}],
            "requests": [{"ephemeral_only": true, "schema": schema.clone()}]
        });
        project_vault_secure_forms_response(VaultSecureFormsProjection::VaultList, &mut vault_list);
        assert!(
            vault_list["entries"][0]["schema"]["fields"][0]
                .get("format")
                .is_none()
        );
        assert_eq!(
            vault_list["entries"][0]["schema"]["fields"][1]["format"],
            json!("uri")
        );
        assert!(vault_list["requests"][0].get("ephemeral_only").is_none());
        assert!(
            vault_list["requests"][0]["schema"]["fields"][0]
                .get("format")
                .is_none()
        );

        let mut attention = json!({
            "items": [{"kind": "credential", "request": {"ephemeral_only": true, "schema": schema}}]
        });
        project_vault_secure_forms_response(
            VaultSecureFormsProjection::AttentionList,
            &mut attention,
        );
        assert!(
            attention["items"][0]["request"]
                .get("ephemeral_only")
                .is_none()
        );
        assert!(
            attention["items"][0]["request"]["schema"]["fields"][0]
                .get("format")
                .is_none()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_legacy_workdays_refusal_inspects_only_a_manageable_work() {
        use crate::commands::fixtures::TestSpace;
        use neha::id::Id;
        use neha::record::StandingWorkUpdate;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let creator = Id::new();
        let stranger = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let workdays = Id::new();
        let daily = Id::new();
        space
            .record(
                Id::new(),
                "legacy-workdays-ownership",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(creator),
                        json!({"display_name": "Creator", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(stranger),
                        json!({"display_name": "Stranger", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": {"kind": "user", "id": creator},
                            "added_by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": {"kind": "bot", "id": bot},
                            "added_by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::StandingWorkAdded,
                        Author::Bot(bot),
                        json!({
                            "work": workdays,
                            "bot": bot,
                            "conversation": group,
                            "creator": creator,
                            "name": "Workdays",
                            "trigger": {
                                "kind": "schedule",
                                "workdays": {"calendar": "CN", "time": "07:30"},
                            },
                            "prompt": "prepare the lesson",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(creator)
                    .at_version(2),
                    EventDraft::new(
                        EventKind::StandingWorkAdded,
                        Author::Bot(bot),
                        json!({
                            "work": daily,
                            "bot": bot,
                            "conversation": group,
                            "creator": creator,
                            "name": "Daily",
                            "trigger": {
                                "kind": "schedule",
                                "daily": {"time": "09:00"},
                            },
                            "prompt": "prepare the lesson",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(creator),
                ],
                json!({}),
            )
            .await;
        let trigger: neha::record::StandingTrigger = serde_json::from_value(json!({
            "kind": "schedule",
            "workdays": {"calendar": "CN", "time": "07:30"},
        }))
        .unwrap();
        let update = |work| StandingWorkUpdate {
            work,
            trigger: Some(trigger.clone()),
            ..StandingWorkUpdate::default()
        };
        let state = space.state.read().unwrap();
        // Both managers may trigger the capability refusal.
        assert!(standing_work_update_replaces_workdays(
            &state,
            creator,
            &update(workdays)
        ));
        assert!(standing_work_update_replaces_workdays(
            &state,
            owner,
            &update(workdays)
        ));
        // A stranger learns nothing about an unowned workdays task, a daily
        // task, or a missing identifier from the legacy guard.
        assert!(!standing_work_update_replaces_workdays(
            &state,
            stranger,
            &update(workdays)
        ));
        assert!(!standing_work_update_replaces_workdays(
            &state,
            creator,
            &update(daily)
        ));
        assert!(!standing_work_update_replaces_workdays(
            &state,
            stranger,
            &update(Id::new())
        ));
    }
}
