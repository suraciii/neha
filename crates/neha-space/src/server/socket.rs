//! Browser command sockets and command dispatch.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::error::ErrorCode;
use neha::surface::{
    ClientFrame, CommandCall, MAX_FRAME_BYTES, PROTOCOL_VERSION, STANDING_WORK_CAPABILITY,
    SUBSCRIBE_TAIL_CAPABILITY, ServerFrame,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::commands;
use crate::identity::Account;

use super::fanout::ConnectionId;
use super::{AcceptedSocket, ApiError, Authed, SpaceServer, publish};

mod subscription;

use subscription::{HEARTBEAT, SubscriptionRequest, send_heartbeat, spawn_forwarder};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use subscription::{StreamError, Visibility, catch_up};
#[cfg(test)]
pub(crate) use subscription::{event_for_account, project_event, visible_to};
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
    State(server): State<Arc<SpaceServer>>,
) -> Response {
    use tracing::Instrument as _;

    let connection_id = crate::diagnostics::request_id();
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
                handle_socket(socket, server, account, session)
                    .instrument(span.clone())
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

async fn handle_socket(
    mut socket: WebSocket,
    server: Arc<SpaceServer>,
    account: Account,
    session: crate::identity::Session,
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
        let _ = socket.close().await;
        return;
    }
    let text = loop {
        tokio::select! {
            // The Space is stopping before the handshake finished.
            _ = stopping.recv() => {
                let _ = socket.close().await;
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
    let (hello, capabilities, time_zone, client_release) =
        match serde_json::from_str::<ClientFrame>(text.as_str()) {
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
    if hello != PROTOCOL_VERSION {
        let _ = send_raw(
            &mut socket,
            ServerFrame::ProtocolError {
                message: format!(
                    "protocol version mismatch: client speaks {hello}, Space speaks {PROTOCOL_VERSION}"
                ),
                code: Some(ErrorCode::UnsupportedVersion),
                release: release.clone(),
            },
        )
        .await;
        tracing::warn!(
            target: "neha::ws",
            event = "hello.rejected",
            client_version = hello,
            space_version = PROTOCOL_VERSION,
            client_release = client_release.as_deref(),
            space_release = release.as_deref(),
            "the client and Space speak different protocol versions"
        );
        return;
    }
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
    if send_raw(
        &mut socket,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: vec![SUBSCRIBE_TAIL_CAPABILITY.to_owned()],
            release,
        },
    )
    .await
    .is_err()
    {
        return;
    }
    server.fanout.register(
        connection,
        account.id,
        session.id,
        Arc::new(capabilities.clone()),
    );
    connection_guard.registered_fanout = true;

    // A User who existed before the initial-Bot offer reaches it here: the
    // first connection after the upgrade is enough. The offer is recorded
    // once per account, so a reconnect or a second device changes nothing.
    match commands::ensure_primary_bot(&server.command_context(), &account).await {
        Ok(Some(outcome)) => publish(&server, &outcome.events),
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                target: "neha::ws",
                event = "primary_bot.offer_failed",
                "the initial Bot offer failed: {error}"
            );
        }
    }

    let (mut sink, mut stream) = socket.split();
    let mut computer_changes = server.links.changes();
    let wants_computer_changes = capabilities.contains(neha::surface::COMPUTER_CHANGES_CAPABILITY);
    let (out, mut pending) = mpsc::channel::<ServerFrame>(128);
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
        // connection, so a client can tell the Space closed it.
        let _ = sink.send(Message::Close(None)).await;
    });

    let mut forwarder: Option<JoinHandle<()>> = None;
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.tick().await;

    loop {
        if server.is_closed() {
            break;
        }
        tokio::select! {
            // The Space is stopping: end this socket so its handler can drop
            // the server handle that keeps the home lock.
            _ = stopping.recv() => break,
            changed = computer_changes.recv(), if wants_computer_changes => {
                // A lagged connection reconnects and reloads all its views.
                let Ok(computer) = changed else { break; };
                let readable = {
                    let state = server.state.read().expect("state lock");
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
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                let Message::Text(text) = message else { continue; };
                match serde_json::from_str::<ClientFrame>(text.as_str()) {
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
                    Ok(ClientFrame::Command { id, command }) => {
                        if server.is_closed() {
                            let _ = send(&out, ServerFrame::Error { id: Some(id), code: ErrorCode::Unavailable, message: "the Space is stopping".to_owned() }).await;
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
                        let required = match &command {
                            CommandCall::NotificationList | CommandCall::NotificationMute { .. } => {
                                Some(neha::surface::NOTIFICATION_MUTE_CAPABILITY)
                            }
                            CommandCall::PresenceReport { .. } => {
                                Some(neha::surface::PRESENCE_CAPABILITY)
                            }
                            CommandCall::StandingWorkList { .. }
                            | CommandCall::StandingWorkUpdate(_)
                            | CommandCall::StandingWorkRemove { .. }
                            | CommandCall::StandingWorkRun { .. }
                            | CommandCall::StandingWorkHistory { .. } => {
                                Some(STANDING_WORK_CAPABILITY)
                            }
                            _ => None,
                        };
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
                        // A recorded command answers from the record; it must not
                        // hold the Bot's place while it waits for the run's result.
                        let replayed = match &command {
                            CommandCall::BotMove { .. } => {
                                matches!(server.store.command(id).await, Ok(Some(_)))
                            }
                            _ => false,
                        };
                        // Taking the next place and recording it happen under the
                        // Bot's admit lock, so concurrent Messages confirm places
                        // that are unique and in the record's order. Two first
                        // submissions of one id may both miss the record and take
                        // the lock; the second then finds the record and waits for
                        // its result. That tiny race settles on the same answer.
                        //
                        // A move takes the same lock for its whole command: its
                        // check of the Bot's Computer and the event it appends must
                        // not interleave with another move, or the record would
                        // hold an event the projection refuses. The Computer the
                        // command saw before waiting is compared under the lock: a
                        // move that waited behind another move is refused instead
                        // of silently becoming a second, different move.
                        // Global lock order: Bot admit, then Computer
                        // assignments inside the command.
                        let admit = match &command {
                            CommandCall::BotMove { bot, .. } if !replayed => {
                                let observed = server.state.read().ok().and_then(|state| {
                                    state.bots.get(bot).map(|bot| bot.computer)
                                });
                                let guard = server.runs.admit(*bot).await;
                                let current = server.state.read().ok().and_then(|state| {
                                    state.bots.get(bot).map(|bot| bot.computer)
                                });
                                if current != observed {
                                    drop(guard);
                                    let moved = ApiError::invalid_argument(
                                        "the Bot moved while the command was waiting; show it and try again",
                                    );
                                    let _ = send(
                                        &out,
                                        ServerFrame::Error {
                                            id: Some(id),
                                            code: moved.code(),
                                            message: moved.to_string(),
                                        },
                                    )
                                    .await;
                                    continue;
                                }
                                Some(guard)
                            }
                            _ => None,
                        };
                        let context = server.command_context_for_connection(connection.id());
                        let reset = matches!(command, CommandCall::ComputerReset { .. });
                        let command_span = tracing::info_span!(
                            target: "neha::command",
                            "command",
                            command_id = %id,
                            otel.kind = "internal",
                        );
                        command_span.in_scope(|| {
                            tracing::debug!(target: "neha::command", event = "command.start", command_id = %id, "a command started");
                        });
                        let outcome = commands::execute(&context, &account, &session, id, command)
                            .instrument(command_span.clone())
                            .await;
                        // A Message that arrived during a reset queued a run
                        // whose pump saw the reset mark and stopped. Wake the
                        // pumps whether the reset succeeded or failed: the mark
                        // is gone either way.
                        if reset {
                            server.runs.wake_all_deps(&server.run_deps());
                        }
                        let result = match outcome {
                            Ok(outcome) => {
                                publish(&server, &outcome.events);
                                // The pump is woken before any frame whose failure
                                // ends this loop: a lost answer must not lose the run.
                                for bot in outcome.queued {
                                    server.runs.enqueue_deps(&server.run_deps(), bot);
                                }
                                drop(admit);
                                if let Some(seq) = outcome.committed
                                    && send(&out, ServerFrame::Committed { id, seq }).await.is_err()
                                {
                                    break;
                                }
                                outcome.result
                            }
                            Err(error) => {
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
            _ = heartbeat.tick() => {
                if send_heartbeat(&server, account.id, &session, &out)
                    .await
                    .is_err()
                {
                    break;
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
