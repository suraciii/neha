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
    AUTOMATION_WORKDAYS_CAPABILITY, BACKGROUND_PROCESSES_CAPABILITY, COMPUTER_CHANGES_CAPABILITY,
    ClientFrame, DEFERRED_WAKES_CAPABILITY, FEATURE_FLAGS_CAPABILITY, LABS_CAPABILITY,
    MAX_FRAME_BYTES, MESSAGE_FILES_CAPABILITY, MIN_PROTOCOL_VERSION, OUTGOING_DRAFT_CAPABILITY,
    PROTOCOL_VERSION, READ_STATE_CAPABILITY, SPACE_LIMITS_CAPABILITY, SUBSCRIBE_TAIL_CAPABILITY,
    ServerFrame, VOICE_INPUT_CAPABILITY, VOICE_SESSION_CAPABILITY, VOICE_SPEECH_CAPABILITY,
    WINDOW_PREVIEWS_CAPABILITY, parse_client_frame, protocol_version_supported,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::commands;
use crate::identity::Account;
use neha_record::state::StateAccess as _;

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
                    Box::pin(handle_socket(
                        socket,
                        server,
                        account,
                        session,
                        browser_origin,
                    ))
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

/// How the writer handles a frame that outgrew [`MAX_FRAME_BYTES`].
#[derive(Debug, PartialEq, Eq)]
enum OversizedFrame {
    /// A command answer: fail that command and keep the socket serving.
    RefuseCommand(neha::id::Id),
    /// Any other frame: report the protocol error and close the connection.
    Close,
}

/// Decides what an oversized frame does from the command id a `Confirmed`
/// answer carries. Only a command answer can be refused on its own; a
/// broadcast or protocol frame that big is a fault the peer must reconnect
/// from.
fn oversized_frame_action(confirmed_id: Option<neha::id::Id>) -> OversizedFrame {
    match confirmed_id {
        Some(id) => OversizedFrame::RefuseCommand(id),
        None => OversizedFrame::Close,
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
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: axum::extract::ws::close_code::POLICY,
                    reason: "unsupported protocol version".into(),
                })))
                .await;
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
    // device changes nothing. The offer is a write, so a Member who left
    // refuses it the same way a command is refused; the connection itself
    // stays open.
    let context = server.command_context();
    match commands::admit_write_gate(&context, account.id, true).await {
        Ok(()) => match commands::ensure_primary_bot(&context.workspace_env(), &account).await {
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

    // Register fanout and subscribe to live broadcast channels BEFORE sending
    // the Hello frame: as soon as the client receives Hello it may trigger or
    // expect ComputerChanged, BackgroundProcessesChanged, ReadStateChanged, or
    // session fanout events. If `send_raw` fails, `connection_guard` unregisters
    // fanout on drop.
    server.fanout.register(connection, account.id, session.id);
    connection_guard.registered_fanout = true;
    let mut computer_changes = server.links.changes();
    let wants_computer_changes = capabilities.contains(COMPUTER_CHANGES_CAPABILITY);
    let mut background_changes = server.links.background_changes();
    let wants_background_changes = capabilities.contains(BACKGROUND_PROCESSES_CAPABILITY);
    let mut deferred_wake_changes = server.plane.deferred_wake_changes();
    let wants_deferred_wake_changes = capabilities.contains(DEFERRED_WAKES_CAPABILITY);
    let mut read_state_changes = server.presence.read_state_changes();
    let wants_read_state_changes = capabilities.contains(READ_STATE_CAPABILITY);
    let mut window_preview_changes = match server.plane.runtime.lock() {
        Ok(runtime) => runtime.window_previews.changes(),
        Err(_) => return,
    };
    let wants_window_previews = capabilities.contains(WINDOW_PREVIEWS_CAPABILITY);

    if send_raw(&mut socket, hello_frame).await.is_err() {
        return;
    }

    let (mut sink, mut stream) = socket.split();
    let (out, mut pending) = mpsc::channel::<OutboundFrame>(128);
    let close_server = Arc::clone(&server);
    let writer = tokio::spawn(async move {
        while let Some(frame) = pending.recv().await {
            let (text, confirmed_id): (Arc<str>, Option<neha::id::Id>) = match frame {
                OutboundFrame::Encoded(text) => (text, None),
                OutboundFrame::Frame(frame) => {
                    let confirmed_id = match &frame {
                        ServerFrame::Confirmed { id, .. } => Some(*id),
                        _ => None,
                    };
                    match serde_json::to_string(&frame) {
                        Ok(text) => (Arc::from(text), confirmed_id),
                        Err(_) => break,
                    }
                }
            };
            if text.len() > MAX_FRAME_BYTES {
                match oversized_frame_action(confirmed_id) {
                    OversizedFrame::RefuseCommand(id) => {
                        tracing::warn!(
                            target: "neha::ws",
                            event = "ws.frame.oversized",
                            command_id = %id,
                            bytes = text.len(),
                            "a command answer exceeded the frame limit and was refused"
                        );
                        let notice = ServerFrame::Error {
                            id: Some(id),
                            code: ErrorCode::Unavailable,
                            message: "the answer is too large to send; read a smaller page"
                                .to_owned(),
                        };
                        if let Ok(text) = serde_json::to_string(&notice)
                            && sink.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    OversizedFrame::Close => {
                        tracing::warn!(
                            target: "neha::ws",
                            event = "ws.frame.oversized",
                            bytes = text.len(),
                            "a frame exceeded the 1 MiB limit; closing the connection"
                        );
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
                }
            }
            if sink
                .send(Message::Text(text.as_ref().into()))
                .await
                .is_err()
            {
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
    // Outbound HTTP/SSH/LLM/MCP/remote probes run in this bounded JoinSet so
    // they never starve heartbeats, fast reads, or mutations on the socket.
    // Every task is aborted and joined before the socket handler returns so no
    // `SpaceServer` handle outlives it.
    const MAX_CONCURRENT_PROBE_COMMANDS: usize = 4;
    let mut bg_commands: tokio::task::JoinSet<ReadTaskOutcome> = tokio::task::JoinSet::new();
    let mut read_commands: tokio::task::JoinSet<ReadTaskOutcome> = tokio::task::JoinSet::new();
    // At most one `Serial` command waits here while in-flight `FastRead` tasks
    // drain, preserving `R -> W` causal ordering without blocking heartbeats,
    // revocations, forwarders, or background probes.
    let mut pending_serial: Option<(neha::id::Id, neha::surface::CommandCall, tracing::Span)> =
        None;
    let mut drain_close = false;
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
            Some(joined) = bg_commands.join_next(), if !bg_commands.is_empty() => {
                match classify_read_task_outcome(joined) {
                    TaskExit::Continue => {}
                    TaskExit::Close => break,
                    TaskExit::DrainClose => {
                        drain_close = true;
                        break;
                    }
                }
            }
            Some(joined) = read_commands.join_next(), if !read_commands.is_empty() => {
                match classify_read_task_outcome(joined) {
                    TaskExit::Continue => {
                        if read_commands.is_empty()
                            && let Some((id, command, command_span)) = pending_serial.take()
                        {
                            match Box::pin(run_serial_command(
                                &server,
                                &account,
                                &session,
                                &browser_origin,
                                &out,
                                connection.id(),
                                id,
                                command,
                                command_span,
                            ))
                            .await
                            {
                                TaskExit::Continue => {}
                                TaskExit::Close => break,
                                TaskExit::DrainClose => {
                                    drain_close = true;
                                    break;
                                }
                            }
                        }
                    }
                    TaskExit::Close => break,
                    TaskExit::DrainClose => {
                        drain_close = true;
                        break;
                    }
                }
            }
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
            changed = window_preview_changes.recv(), if wants_window_previews => {
                // A lagged preview stream cannot be reconstructed from the
                // record. Close so the client reconnects and run_show restores
                // the complete current list instead of applying stale deltas.
                let Ok(run) = changed else { break; };
                let readable = {
                    let Ok(state) = server.state.read() else { break; };
                    window_preview_change_is_readable(&state, account.id, run)
                };
                if readable {
                    if !server.session_is_live_with_source(account.id, &session).await.unwrap_or(false) {
                        break;
                    }
                    let previews = match server.plane.runtime.lock() {
                        Ok(runtime) => runtime.window_previews.list(run),
                        Err(_) => break,
                    };
                    if send(
                        &out,
                        ServerFrame::WindowPreviewsChanged {
                            run,
                            window_previews: previews,
                        },
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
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
            changed = deferred_wake_changes.recv(), if wants_deferred_wake_changes => {
                // A lagged wake stream cannot be reconstructed from the record.
                // Close so the client reconnects and reloads its wake lists.
                let (chat, thread) = match changed {
                    Ok(value) => value,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let readable = {
                    let Ok(state) = server.state.read() else { break; };
                    state.reads_conversation(chat, account.id)
                };
                if readable {
                    if !server.session_is_live_with_source(account.id, &session).await.unwrap_or(false) {
                        break;
                    }
                    if send(&out, ServerFrame::DeferredWakeChanged { chat, thread }).await.is_err() { break; }
                }
            }
            changed = read_state_changes.recv(), if wants_read_state_changes => {
                // A lagged read-state stream would leave unread badges out of
                // sync across tabs; close so the client reconnects and reloads.
                let change = match changed {
                    Ok(change) => change,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if change.user == account.id && change.source_connection != connection.id() {
                    if !server.session_is_live_with_source(account.id, &session).await.unwrap_or(false) {
                        break;
                    }
                    if send(
                        &out,
                        ServerFrame::ReadStateChanged {
                            conversation: change.conversation,
                            thread: change.thread,
                            read_seq: change.read_seq,
                            manual_unread: change.manual_unread,
                        },
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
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
            message = stream.next(), if pending_serial.is_none() && read_commands.len() < MAX_CONCURRENT_READ_COMMANDS => {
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
                        let Some(queue) = server.fanout.subscribe(connection) else {
                            break;
                        };
                        forwarder = Some(spawn_forwarder(
                            queue,
                            server.clone(),
                            out.clone(),
                            SubscriptionRequest {
                                cursor,
                                tail,
                                limit,
                                supports_space_limits: capabilities
                                    .contains(SPACE_LIMITS_CAPABILITY),
                            },
                            (account.id, session.clone()),
                        ));
                    }
                    Ok(ClientFrame::Command { id, command }) => {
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
                            drain_close = true;
                            break;
                        }
                        if send(&out, ServerFrame::Accepted { id }).await.is_err() {
                            break;
                        }
                        let command_span = tracing::info_span!(
                            target: "neha::command",
                            "command",
                            command_id = %id,
                            otel.kind = "internal",
                        );
                        command_span.in_scope(|| {
                            tracing::debug!(target: "neha::command", event = "command.start", command_id = %id, "a command started");
                        });
                        match commands::dispatch_class(&command) {
                            commands::DispatchClass::FastRead => {
                                read_commands.spawn(crate::commands::command_root(
                                    Box::pin(run_read_command(
                                        server.clone(),
                                        account.clone(),
                                        session.clone(),
                                        browser_origin.clone(),
                                        out.clone(),
                                        connection.id(),
                                        id,
                                        command,
                                        command_span,
                                    ))
                                    .instrument(tracing::Span::current()),
                                ));
                            }
                            commands::DispatchClass::SlowProbe => {
                                let mut bg_exit = TaskExit::Continue;
                                while let Some(joined) = bg_commands.try_join_next() {
                                    match classify_read_task_outcome(joined) {
                                        TaskExit::Continue => {}
                                        other => {
                                            bg_exit = other;
                                            break;
                                        }
                                    }
                                }
                                match bg_exit {
                                    TaskExit::Continue => {}
                                    TaskExit::Close => break,
                                    TaskExit::DrainClose => {
                                        drain_close = true;
                                        break;
                                    }
                                }
                                if bg_commands.len() >= MAX_CONCURRENT_PROBE_COMMANDS {
                                    let message = if matches!(
                                        command,
                                        neha::surface::CommandCall::ComputerMcpTest { .. }
                                    ) {
                                        "too many Computer MCP connection tests are already running; wait for one to finish"
                                    } else {
                                        "too many probe commands are already running; wait for one to finish"
                                    };
                                    command_span.in_scope(|| {
                                        tracing::warn!(
                                            target: "neha::command",
                                            event = "command.fail",
                                            command_id = %id,
                                            code = ?ErrorCode::Unavailable,
                                            "a command failed"
                                        );
                                    });
                                    crate::metrics::install()
                                        .ws_command_error(&format!("{:?}", ErrorCode::Unavailable));
                                    if send(
                                        &out,
                                        ServerFrame::Error {
                                            id: Some(id),
                                            code: ErrorCode::Unavailable,
                                            message: message.to_owned(),
                                        },
                                    )
                                    .await
                                    .is_err()
                                    {
                                        break;
                                    }
                                    continue;
                                }
                                bg_commands.spawn(crate::commands::command_root(
                                    Box::pin(run_read_command(
                                        server.clone(),
                                        account.clone(),
                                        session.clone(),
                                        browser_origin.clone(),
                                        out.clone(),
                                        connection.id(),
                                        id,
                                        command,
                                        command_span,
                                    ))
                                    .instrument(tracing::Span::current()),
                                ));
                            }
                            commands::DispatchClass::Serial => {
                                if !read_commands.is_empty() {
                                    pending_serial = Some((id, command, command_span));
                                    continue;
                                }
                                match Box::pin(run_serial_command(
                                    &server,
                                    &account,
                                    &session,
                                    &browser_origin,
                                    &out,
                                    connection.id(),
                                    id,
                                    command,
                                    command_span,
                                ))
                                .await
                                {
                                    TaskExit::Continue => {}
                                    TaskExit::Close => break,
                                    TaskExit::DrainClose => {
                                        drain_close = true;
                                        break;
                                    }
                                }
                            }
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
    read_commands.abort_all();
    while read_commands.join_next().await.is_some() {}
    bg_commands.abort_all();
    while bg_commands.join_next().await.is_some() {}
    if let Some(task) = forwarder.take() {
        // Await the abort so the forwarder's server handle is dropped before
        // this handler ends: the home lock lives as long as the last handle.
        task.abort();
        let _ = task.await;
    }
    if drain_close {
        wait_for_drain_close(&server, &mut stopping).await;
    }
    drop(out);
    let _ = writer.await;
}

/// Fast local read-only commands run concurrently up to this per-connection
/// cap while `Serial` commands drain in-flight fast reads before executing
/// inline, preserving `W1 -> W2`, `W -> R`, and `R -> W` causal ordering.
const MAX_CONCURRENT_READ_COMMANDS: usize = 16;

/// Outcome of a concurrent read-only WebSocket command task.
enum ReadTaskOutcome {
    /// The command answered (Confirmed or Error) and the connection stays open.
    Done,
    /// Session liveness check reported the session was revoked.
    SessionGone,
    /// The Space store closed during a Pod drain; close cleanly with `1012`.
    DrainClose,
    /// Writing a frame failed or an internal liveness error closed the socket.
    WriteFailed,
}

/// Socket-loop transition after completing a command task or serial command.
enum TaskExit {
    Continue,
    Close,
    DrainClose,
}

/// Classifies a finished read-only or slow-probe command task.
fn classify_read_task_outcome(joined: Result<ReadTaskOutcome, tokio::task::JoinError>) -> TaskExit {
    match joined {
        Ok(ReadTaskOutcome::Done) => TaskExit::Continue,
        Ok(ReadTaskOutcome::DrainClose) => TaskExit::DrainClose,
        Ok(ReadTaskOutcome::SessionGone | ReadTaskOutcome::WriteFailed) => TaskExit::Close,
        Err(error) if error.is_cancelled() => TaskExit::Continue,
        Err(_) => TaskExit::Close,
    }
}

/// Runs one `Serial` command inline on the WebSocket loop after any in-flight
/// `FastRead` tasks have drained.
#[allow(clippy::too_many_arguments)]
async fn run_serial_command(
    server: &Arc<SpaceServer>,
    account: &Account,
    session: &crate::identity::Session,
    browser_origin: &str,
    out: &mpsc::Sender<OutboundFrame>,
    connection_id: neha::id::Id,
    id: neha::id::Id,
    command: neha::surface::CommandCall,
    command_span: tracing::Span,
) -> TaskExit {
    // A session a command ended must not act again even if the broadcast of
    // its removal was lost.
    match server
        .session_is_live_with_source(account.id, session)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            let _ = send(
                out,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Unauthorized,
                    message: "this session was removed".to_owned(),
                },
            )
            .await;
            return TaskExit::Close;
        }
        Err(error) => {
            if server.pod_draining() && (server.is_closed() || server.store.is_closed()) {
                return TaskExit::DrainClose;
            }
            let _ = send(
                out,
                ServerFrame::Error {
                    id: Some(id),
                    code: ErrorCode::Internal,
                    message: error.to_string(),
                },
            )
            .await;
            return TaskExit::Close;
        }
    }
    let context = server
        .command_context_builder_for_connection(connection_id)
        .browser_origin(browser_origin.to_owned())
        .build();
    let outcome = Box::pin(commands::execute(&context, account, session, id, command))
        .instrument(command_span.clone())
        .await;
    let result = match outcome {
        Ok(outcome) => {
            // The pump is woken before any frame whose failure ends this loop:
            // a lost answer must not lose the run.
            for bot in outcome.queued {
                server.runs.enqueue_deps(&server.run_deps(), bot);
            }
            if let Some(seq) = outcome.committed
                && send(out, ServerFrame::Committed { id, seq }).await.is_err()
            {
                return TaskExit::Close;
            }
            outcome.result
        }
        Err(error) => {
            if server.pod_draining()
                && error.code() == ErrorCode::Unavailable
                && (server.is_closed() || server.store.is_closed())
            {
                // The Space store closed for a Pod drain before this command
                // could commit. Omit `ServerFrame::Error` and close with 1012
                // once the lease is released so the client keeps the command
                // pending and replays it with the same `command_id` on the new
                // Owner.
                return TaskExit::DrainClose;
            }
            command_span.in_scope(|| {
                tracing::warn!(
                    target: "neha::command",
                    event = "command.fail",
                    command_id = %id,
                    code = ?error.code(),
                    cause = error.cause(),
                    "a command failed"
                );
            });
            crate::metrics::install().ws_command_error(&format!("{:?}", error.code()));
            if send(
                out,
                ServerFrame::Error {
                    id: Some(id),
                    code: error.code(),
                    message: error.to_string(),
                },
            )
            .await
            .is_err()
            {
                return TaskExit::Close;
            }
            return TaskExit::Continue;
        }
    };
    if send(out, ServerFrame::Confirmed { id, result })
        .await
        .is_err()
    {
        return TaskExit::Close;
    }
    TaskExit::Continue
}

/// Runs one read-only WebSocket command in its own task so `handle_socket`'s
/// future does not inline `commands::execute` into the connection stack frame.
#[allow(clippy::too_many_arguments)]
async fn run_read_command(
    server: Arc<SpaceServer>,
    account: Account,
    session: crate::identity::Session,
    browser_origin: String,
    out: mpsc::Sender<OutboundFrame>,
    connection_id: neha::id::Id,
    id: neha::id::Id,
    command: neha::surface::CommandCall,
    command_span: tracing::Span,
) -> ReadTaskOutcome {
    use tracing::Instrument as _;

    match server
        .session_is_live_with_source(account.id, &session)
        .await
    {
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
            return ReadTaskOutcome::SessionGone;
        }
        Err(error) => {
            if server.pod_draining() && (server.is_closed() || server.store.is_closed()) {
                return ReadTaskOutcome::DrainClose;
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
            return ReadTaskOutcome::WriteFailed;
        }
    }
    let context = server
        .command_context_builder_for_connection(connection_id)
        .browser_origin(browser_origin)
        .build();
    let outcome = commands::execute(&context, &account, &session, id, command)
        .instrument(command_span.clone())
        .await;
    match outcome {
        Ok(outcome) => {
            debug_assert!(
                outcome.committed.is_none() && outcome.queued.is_empty(),
                "read-only command must not commit events or queue runs"
            );
            if send(
                &out,
                ServerFrame::Confirmed {
                    id,
                    result: outcome.result,
                },
            )
            .await
            .is_err()
            {
                return ReadTaskOutcome::WriteFailed;
            }
            ReadTaskOutcome::Done
        }
        Err(error) => {
            if server.pod_draining()
                && error.code() == ErrorCode::Unavailable
                && (server.is_closed() || server.store.is_closed())
            {
                return ReadTaskOutcome::DrainClose;
            }
            command_span.in_scope(|| {
                tracing::warn!(
                    target: "neha::command",
                    event = "command.fail",
                    command_id = %id,
                    code = ?error.code(),
                    cause = error.cause(),
                    "a command failed"
                );
            });
            crate::metrics::install().ws_command_error(&format!("{:?}", error.code()));
            if send(
                &out,
                ServerFrame::Error {
                    id: Some(id),
                    code: error.code(),
                    message: error.to_string(),
                },
            )
            .await
            .is_err()
            {
                return ReadTaskOutcome::WriteFailed;
            }
            ReadTaskOutcome::Done
        }
    }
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
            OUTGOING_DRAFT_CAPABILITY.to_owned(),
            AUTOMATION_WORKDAYS_CAPABILITY.to_owned(),
            FEATURE_FLAGS_CAPABILITY.to_owned(),
            LABS_CAPABILITY.to_owned(),
            VOICE_INPUT_CAPABILITY.to_owned(),
            VOICE_SPEECH_CAPABILITY.to_owned(),
            VOICE_SESSION_CAPABILITY.to_owned(),
            READ_STATE_CAPABILITY.to_owned(),
            SPACE_LIMITS_CAPABILITY.to_owned(),
            WINDOW_PREVIEWS_CAPABILITY.to_owned(),
            DEFERRED_WAKES_CAPABILITY.to_owned(),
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

/// One frame queued for the socket writer.
///
/// `Encoded` frames were serialized once by the producer, so the writer sends
/// them without a second serialization. Only frames whose bytes are not
/// viewer-specific may be encoded this way; a per-viewer projection always
/// serializes its own frame.
#[derive(Clone, Debug)]
pub(super) enum OutboundFrame {
    Encoded(Arc<str>),
    Frame(ServerFrame),
}

async fn send(out: &mpsc::Sender<OutboundFrame>, frame: ServerFrame) -> Result<(), ()> {
    out.send(OutboundFrame::Frame(frame)).await.map_err(|_| ())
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

/// Whether one account may receive one Run's window-preview metadata.
///
/// A Group observer can read the Conversation but is not the User the Bot acts
/// for, so previews stay private to that acting User. Computer ownership alone
/// does not widen this audience.
fn window_preview_change_is_readable(
    state: &neha_record::state::State,
    account: neha::id::Id,
    run: neha::id::Id,
) -> bool {
    state
        .runs
        .get(&run)
        .is_some_and(|run| run.acting == account && state.reads_container(run.chat, account))
}

#[cfg(test)]
mod tests {
    use super::{
        AUTOMATION_WORKDAYS_CAPABILITY, ErrorCode, OversizedFrame, PROTOCOL_VERSION,
        SERVICE_RESTART, ServerFrame, WINDOW_PREVIEWS_CAPABILITY, background_change_is_readable,
        negotiate_hello, oversized_frame_action, stopping_close, window_preview_change_is_readable,
    };
    use axum::extract::ws::Message;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record::state::StateAccess as _;
    use serde_json::json;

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

    #[tokio::test(flavor = "multi_thread")]
    async fn window_preview_changes_reach_only_the_acting_user_who_can_read_the_run() {
        use crate::commands::fixtures::{TestSpace, run_view};

        let space = TestSpace::open().await;
        let owner = neha::id::Id::new();
        let observer = neha::id::Id::new();
        let stranger = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let computer = neha::id::Id::new();
        let group = neha::id::Id::new();
        space
            .record(
                neha::id::Id::new(),
                "window-preview-audience",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(observer),
                        json!({"display_name": "Observer", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(stranger),
                        json!({"display_name": "Stranger", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner,
                               "kind": "local", "workspace": "/home/owner"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Shared bot",
                               "computer": computer, "chat": neha::id::Id::new()}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Preview group"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({"group": group,
                               "principal": {"kind": "user", "id": observer},
                               "role": "read"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({"group": group,
                               "principal": {"kind": "bot", "id": bot},
                               "role": "post"}),
                    ),
                ],
                json!({}),
            )
            .await;
        let mut run = run_view(None);
        let run_id = run.id;
        run.chat = group;
        run.bot = bot;
        run.acting = owner;
        space.state.write().unwrap().runs.insert(run_id, run);
        let state = space.state.read().unwrap();
        assert!(state.reads_container(group, observer));
        assert!(window_preview_change_is_readable(&state, owner, run_id));
        assert!(
            !window_preview_change_is_readable(&state, observer, run_id),
            "a Group observer never receives another User's window previews"
        );
        assert!(!window_preview_change_is_readable(&state, stranger, run_id));
        assert!(!window_preview_change_is_readable(
            &state,
            owner,
            neha::id::Id::new()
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
    fn an_oversized_command_answer_is_refused_while_any_other_frame_closes() {
        let id = neha::id::Id::new();
        assert_eq!(
            oversized_frame_action(Some(id)),
            OversizedFrame::RefuseCommand(id)
        );
        assert_eq!(oversized_frame_action(None), OversizedFrame::Close);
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
                super::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                super::MESSAGE_FILES_CAPABILITY.to_owned(),
                super::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                AUTOMATION_WORKDAYS_CAPABILITY.to_owned(),
                super::FEATURE_FLAGS_CAPABILITY.to_owned(),
                super::LABS_CAPABILITY.to_owned(),
                super::VOICE_INPUT_CAPABILITY.to_owned(),
                super::VOICE_SPEECH_CAPABILITY.to_owned(),
                super::VOICE_SESSION_CAPABILITY.to_owned(),
                super::READ_STATE_CAPABILITY.to_owned(),
                super::SPACE_LIMITS_CAPABILITY.to_owned(),
                WINDOW_PREVIEWS_CAPABILITY.to_owned(),
                super::DEFERRED_WAKES_CAPABILITY.to_owned(),
            ],
            "the hello advertises every capability, including voice and window previews"
        );
        assert!(
            capabilities.contains(&AUTOMATION_WORKDAYS_CAPABILITY.to_owned()),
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
    fn dispatch_class_isolates_slow_probes_fast_reads_and_serial_commands() {
        use crate::commands::{DispatchClass, dispatch_class};
        use neha::id::Id;
        use neha::surface::{
            BackgroundProcessInspect, BotCreate, BotTemplateExport, BotTemplatePreview,
            CommandCall, ComputerSshProbe, ProviderPreview, ProviderProtocol, ProviderTest,
        };

        let id = Id::new();
        // All 17 outbound/remote probe commands belong in SlowProbe.
        let slow_probes = [
            CommandCall::ComputerMcpTest {
                computer: id,
                server: "s".to_owned(),
            },
            CommandCall::ProviderPreview(ProviderPreview {
                protocol: Some(ProviderProtocol::ChatCompletions),
                base_url: "https://example.com".to_owned(),
                api_key: Some("k".to_owned()),
                vendor: None,
                metadata_vendor: None,
                discover: false,
                models: Vec::new(),
            }),
            CommandCall::ProviderTest(ProviderTest {
                protocol: Some(ProviderProtocol::ChatCompletions),
                base_url: Some("https://example.com".to_owned()),
                api_key: "k".to_owned(),
                provider: None,
                vendor: None,
                model: None,
            }),
            CommandCall::ComputerSshProbe(ComputerSshProbe {
                computer: None,
                host: "127.0.0.1".to_owned(),
                port: 22,
                username: "u".to_owned(),
                auth: None,
                host_key_fingerprint: None,
            }),
            CommandCall::ChatSuggestions {
                bot: id,
                locale: None,
            },
            CommandCall::ChatNextPrompt(neha::surface::ChatNextPrompt {
                chat: id,
                thread: None,
                last_message_id: id,
                locale: None,
            }),
            CommandCall::DigestSnapshot { locale: None },
            CommandCall::WebSearchTest { personal: false },
            CommandCall::McpPreviewUrl(
                serde_json::from_value(json!({"url": "https://example.com"})).unwrap(),
            ),
            CommandCall::McpTools { server: id },
            CommandCall::McpOAuthInfo { server: id },
            CommandCall::PluginPreview {
                source: "p".to_owned(),
            },
            CommandCall::PluginBrowse { refresh: false },
            CommandCall::PluginPreviewIndex {
                index: "i".to_owned(),
                name: "p".to_owned(),
            },
            CommandCall::PluginPreviewUrl(
                serde_json::from_value(json!({"url": "https://example.com"})).unwrap(),
            ),
            CommandCall::PublicDirectorySearch {
                query: "query".to_owned(),
            },
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: id,
                session_id: "s".to_owned(),
                view: Default::default(),
            }),
        ];
        for cmd in slow_probes {
            assert_eq!(
                dispatch_class(&cmd),
                DispatchClass::SlowProbe,
                "expected SlowProbe for {cmd:?}"
            );
        }

        // Fast local DB/state reads belong in FastRead.
        for cmd in [
            CommandCall::BotList,
            CommandCall::ChatList,
            CommandCall::SpaceSettings,
            CommandCall::SpaceInfo,
            CommandCall::ProviderList,
            CommandCall::ModelList,
            CommandCall::ChatNextPromptCancel(neha::surface::ChatNextPromptCancel {
                chat: id,
                thread: None,
                last_message_id: id,
            }),
        ] {
            assert_eq!(
                dispatch_class(&cmd),
                DispatchClass::FastRead,
                "expected FastRead for {cmd:?}"
            );
        }

        // Mutations and ordered/side-channel commands stay Serial.
        for cmd in [
            CommandCall::PresenceReport {
                active: true,
                conversation: None,
                thread: None,
            },
            CommandCall::DigestAck { up_to_seq: None },
            CommandCall::BotTemplatePreview(BotTemplatePreview {
                file: Some("abc".to_owned()),
                url: None,
            }),
            CommandCall::BotTemplateExport(BotTemplateExport {
                bot: id,
                raw: true,
                file: None,
            }),
            CommandCall::BotCreate(BotCreate {
                name: "Scout".to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
                description: None,
            }),
        ] {
            assert_eq!(
                dispatch_class(&cmd),
                DispatchClass::Serial,
                "expected Serial for {cmd:?}"
            );
        }
    }
}
