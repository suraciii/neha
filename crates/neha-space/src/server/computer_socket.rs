//! Computer control channels, screen attachment, and handshake policy.
//!
//! A Space accepts only the current Computer channel version
//! ([`neha_computer::channel::CHANNEL_VERSION`]) and refuses every other
//! version during the handshake with an upgrade message, so every frame on a
//! live channel is understood by both ends.

#[cfg(any(test, feature = "test-support"))]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::error::ErrorCode;
use neha::id::Id;

use crate::computer_link::{self as computer_link, AccessCapabilities};
use crate::screens::control::screen_generation;
use neha_computer::channel::{
    CHANNEL_VERSION, DeviceFrame, HostFrame, MAX_CHANNEL_FRAME_BYTES, MAX_SCREEN_FRAME_BYTES,
    MIN_CHANNEL_VERSION,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::Instrument as _;
use zeroize::{Zeroize, Zeroizing};

use super::proxy::computer_origin;
use super::{AcceptedSocket, ApiError, SpaceServer, bearer, computer_is_recorded, identity_error};

/// How long a Computer may take to send its Hello.
///
/// Ten seconds in a release build; the test build uses a short limit so the
/// timeout is asserted without slowing the suite.
const COMPUTER_HELLO: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(10)
};
/// How often the Space pings a Computer's channel.
const COMPUTER_PING: Duration = Duration::from_secs(15);
/// How long a Computer may stay silent before the channel is dropped.
const COMPUTER_IDLE: Duration = Duration::from_secs(60);

/// Upgrades a paired Computer's control connection.
pub(super) async fn computer_socket(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token = bearer(&headers)
        .ok_or_else(unauthorized_computer)?
        .to_owned();
    // A token only opens a channel for a Computer the record holds: until the
    // append commits, the token may still be rolled back by the start-up
    // reconciliation, and the hung-up handshake is refused exactly like an
    // unknown Computer's.
    let computer = authenticate_computer(&server, &headers).await?;

    let span = tracing::info_span!(
        target: "neha::computer",
        "computer.channel",
        computer_id = %computer,
        otel.kind = "internal",
    );
    // Count the accepted channel before axum spawns its upgrade task, so a
    // stop waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(super::socket::limit_frames(ws, MAX_CHANNEL_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            let span = span.clone();
            let token = token.to_owned();
            async move {
                span.in_scope(|| {
                    tracing::debug!(target: "neha::computer", event = "computer.connected", computer_id = %computer, "a Computer connected");
                });
                // The upgrade callback runs in a new task; task-locals do not
                // cross the spawn, so this task enters its own command root.
                crate::commands::command_root(
                    handle_computer_socket(socket, server, computer, token)
                        .instrument(span.clone()),
                )
                .await;
                span.in_scope(|| {
                    tracing::debug!(target: "neha::computer", event = "computer.disconnected", computer_id = %computer, "a Computer disconnected");
                });
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// The Computer's own connection for one screen session.
///
/// The Computer opens it after the Space asks for a screen on the control
/// channel, so it is authenticated as that Computer and may attach only to its
/// own sessions.
pub(super) async fn computer_screen(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<ScreenQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let computer = authenticate_computer(&server, &headers).await?;
    // Count the accepted picture line before axum spawns its upgrade task, so
    // a stop waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(super::socket::limit_frames(ws, MAX_SCREEN_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                // The upgrade callback runs in a new task; task-locals do not
                // cross the spawn, so this task enters its own command root.
                crate::commands::command_root(serve_screen_line(
                    server,
                    computer,
                    query.session,
                    socket,
                ))
                .await;
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// The query a Computer's screen connection carries.
#[derive(Deserialize)]
pub(super) struct ScreenQuery {
    session: String,
}

/// The Computer whose next greeting fails the check its link's publication
/// is gated on, for a test.
#[cfg(any(test, feature = "test-support"))]
static REFUSED_FINAL_CHECKS: Mutex<Option<Id>> = Mutex::new(None);

/// Makes the next connection of one Computer fail the check its link's
/// publication is gated on, after the greeting itself passed; returns
/// nothing. A test uses it to show that such a connection takes nothing from
/// the one it found.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn refuse_next_final_check_for_test(computer: Id) {
    *REFUSED_FINAL_CHECKS
        .lock()
        .expect("refused final checks lock") = Some(computer);
}

/// Whether one Computer's greeting fails the publication check for a test.
#[cfg(any(test, feature = "test-support"))]
fn final_check_refused_for_test(computer: Id) -> bool {
    let mut next = REFUSED_FINAL_CHECKS
        .lock()
        .expect("refused final checks lock");
    if *next == Some(computer) {
        *next = None;
        true
    } else {
        false
    }
}

/// Copies a Computer's screen to the viewer waiting for it.
async fn serve_screen_line(
    server: Arc<SpaceServer>,
    computer: Id,
    session: String,
    socket: WebSocket,
) {
    let Some(crate::screens::ScreenRelay {
        bytes_tx,
        control_tx,
        mut from_viewer,
    }) = server.screens.attach(&session, computer)
    else {
        // No viewer waits for this session, or it belongs to another Computer.
        return;
    };
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if bytes_tx.send(bytes.to_vec()).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    let _ = control_tx.send(crate::screens::ScreenEvent::Stopped);
                    break;
                }
                Some(Err(_)) => {
                    let _ = control_tx.send(crate::screens::ScreenEvent::Stopped);
                    break;
                }
                Some(Ok(_)) => {}
            },
            bytes = from_viewer.recv() => match bytes {
                Some(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
}

/// Returns the Computer a Bearer token authenticates, or the refusal to send.
async fn authenticate_computer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<Id, ApiError> {
    let token = bearer(headers)
        .ok_or_else(unauthorized_computer)?
        .to_owned();
    let computer = server
        .identity
        .authenticate_computer(&token)
        .await
        .map_err(identity_error)?
        .ok_or_else(unauthorized_computer)?;
    if !computer_is_recorded(server, computer)? {
        return Err(unauthorized_computer());
    }
    let owner = recorded_computer_owner(server, computer).ok_or_else(unauthorized_computer)?;
    if !server.delegated_member_active(owner).await? {
        return Err(unauthorized_computer());
    }
    Ok(computer)
}

fn recorded_computer_owner(server: &SpaceServer, computer: Id) -> Option<Id> {
    server
        .state
        .read()
        .ok()?
        .computers
        .get(&computer)
        .map(|view| view.owner)
}

async fn computer_member_active(server: &SpaceServer, computer: Id) -> bool {
    match recorded_computer_owner(server, computer) {
        Some(owner) => server.delegated_member_active(owner).await.unwrap_or(false),
        None => false,
    }
}

fn unauthorized_computer() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "a Computer token is required",
    )
}

fn supported_channel_version(version: u32) -> bool {
    (MIN_CHANNEL_VERSION..=CHANNEL_VERSION).contains(&version)
}

/// Applies one hot-reload MCP inventory push to the live link.
///
/// The push refreshes the greeting snapshot (names, state, and tool counts
/// only) and invalidates open views, so Settings and Bot tools follow a save
/// without a reconnect.
fn apply_mcp_inventory(
    server: &super::SpaceServer,
    computer: Id,
    link: &computer_link::ComputerLink,
    servers: Vec<neha_computer::channel::McpServerInfo>,
    error: Option<String>,
) {
    link.set_mcp_servers(servers);
    link.set_mcp_error(crate::computer_link::bounded_mcp_error(error));
    server.links.notify_change(computer);
}

/// What stamping current grants decided for one outgoing frame.
enum FrameStamp {
    /// The frame may be sent as stamped.
    Send,
    /// The Space state cannot answer: the channel cannot continue.
    Close,
}

/// Stamps the final access state on a frame that opens work on a Local
/// Computer.
///
/// A Run pins its access when it starts, so a folder the owner revoked while
/// the Run works would still travel in `write_roots` and `read_roots`. Every
/// frame that opens work on a Local Computer carries the Bot's complete
/// current lists too, and the daemon separates a standing grant from a one-off
/// answer with them: only a folder in the current list becomes a lasting
/// capability. `Close` is reserved for a state that cannot answer at all.
fn stamp_current_grants(server: &SpaceServer, computer: Id, frame: &mut HostFrame) -> FrameStamp {
    let bot = match frame {
        HostFrame::Action { bot, .. } | HostFrame::ProcessStart { bot, .. } => bot.clone(),
        _ => return FrameStamp::Send,
    };
    let Ok(state) = server.state.read() else {
        return FrameStamp::Close;
    };
    if !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "local")
    {
        return FrameStamp::Send;
    }
    let Ok(bot) = bot.parse::<Id>() else {
        return FrameStamp::Close;
    };
    // A run may have pinned grants before a revoke or a Bot move. Only this
    // Bot's current binding can grant folders here.
    let binding = state.bots.get(&bot).filter(|bot| bot.computer == computer);
    let current_grants = binding.map(|bot| bot.grants.clone()).unwrap_or_default();
    let current_read_grants = binding
        .map(|bot| bot.read_grants.clone())
        .unwrap_or_default();
    let Some(access) = (match frame {
        HostFrame::Action { access, .. } | HostFrame::ProcessStart { access, .. } => Some(access),
        _ => None,
    }) else {
        return FrameStamp::Send;
    };
    access.current_grants = Some(current_grants);
    access.current_read_grants = Some(current_read_grants);
    FrameStamp::Send
}

/// Serializes one Host Frame for a Computer.
///
/// A text control event can carry typed text or a Vault fill's plaintext, so
/// the serialization buffer is cleared on drop and the frame's own text is
/// cleared as soon as it has been serialized. The socket keeps a copy until it
/// is sent; no Space-side buffer holds the plaintext past this call.
fn serialize_host_frame(frame: &mut HostFrame) -> Option<Message> {
    let control_text = matches!(
        frame,
        HostFrame::Control {
            event: neha_computer::channel::ControlEvent::Text { .. },
            ..
        }
    );
    let screen_secret = matches!(
        frame,
        HostFrame::Action {
            action: neha_computer::channel::WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::TypeSecret { .. }
                    | neha_computer::screen_driver::ScreenCommand::AppTypeSecret { .. }
                    | neha_computer::screen_driver::ScreenCommand::BrowserAct {
                        action: neha::computer::BrowserAction::FillSecret { .. }
                    },
            },
            ..
        }
    );
    if !control_text && !screen_secret {
        return serde_json::to_string(frame)
            .ok()
            .map(|text| Message::Text(text.into()));
    }
    let serialized = serde_json::to_string(frame);
    if let HostFrame::Control {
        event: neha_computer::channel::ControlEvent::Text { text },
        ..
    } = frame
    {
        text.zeroize();
    }
    if let HostFrame::Action {
        action:
            neha_computer::channel::WireAction::Screen {
                command:
                    neha_computer::screen_driver::ScreenCommand::TypeSecret { text }
                    | neha_computer::screen_driver::ScreenCommand::AppTypeSecret { text, .. }
                    | neha_computer::screen_driver::ScreenCommand::BrowserAct {
                        action: neha::computer::BrowserAction::FillSecret { text, .. },
                    },
            },
        ..
    } = frame
    {
        text.zeroize();
    }
    let serialized = Zeroizing::new(serialized.ok()?);
    Some(Message::Text(serialized.as_str().into()))
}

#[allow(clippy::too_many_arguments)]
fn screen_declaration(
    supports_screen: Option<bool>,
    supports_local_viewing: bool,
    supports_local_control: bool,
    supports_app_control: bool,
    has_app_driver: bool,
    supports_text_input: bool,
    supports_horizontal_wheel: bool,
    supports_app_scroll_target: bool,
    os: Option<neha_computer::channel::PlatformOs>,
    permissions: Vec<neha_computer::channel::PlatformPermission>,
) -> computer_link::ScreenDeclaration {
    computer_link::ScreenDeclaration {
        available: supports_screen,
        local_viewing: supports_local_viewing,
        local_control: supports_local_control,
        apps: supports_app_control && has_app_driver,
        has_app_driver,
        supports_text_input,
        supports_horizontal_wheel,
        supports_app_scroll_target,
        os,
        permissions,
    }
}

/// Serves one Computer's channel until it goes away.
///
/// The first frame must be a `Hello` naming the Computer the token belongs to,
/// speaking this Space's channel version, and stating that
/// the machine fences its Bots. The channel then registers, the run queue
/// wakes, and frames flow both ways until the connection drops, the Computer
/// stays silent for too long, or the Computer breaks the protocol.
/// Returns the access a Computer's greeting declares.
///
/// A greeting written before the capability fields takes them from its
/// `sandbox` flag: a sandboxed machine declared the folder-grant model. A
/// newer Local daemon states its capabilities explicitly, and a Hosted one
/// always declares its container fence.
pub(super) fn hello_access(
    sandbox: bool,
    supports_grants: Option<bool>,
    supports_full_access: Option<bool>,
    supports_cwd: Option<bool>,
    path_style: Option<neha::folder::PathStyle>,
) -> AccessCapabilities {
    AccessCapabilities {
        grants: supports_grants.unwrap_or(sandbox),
        full_access: supports_full_access.unwrap_or(sandbox),
        supports_cwd: supports_cwd.unwrap_or_else(|| supports_grants.unwrap_or(sandbox)),
        path_style: path_style.unwrap_or_default(),
        sandboxed: sandbox,
    }
}

/// What the Computer writer does with its socket when the channel ends.
enum WriterTeardown {
    /// A revoke or replacement closed the channel: drop buffered bytes.
    DropUnflushed,
    /// The socket may say goodbye with this frame.
    Close(Message),
}

/// Returns whether the Space's stop ends this channel.
///
/// The reader may observe the stop and close the link before the writer polls
/// its subscription. Reading the Space's own stop state as well keeps the 1012
/// from being missed by that ordering.
fn writer_saw_stop(subscribed: bool, closed: bool, restart: bool) -> bool {
    subscribed || (closed && restart)
}

/// Chooses the writer's last act, so a Space stop outranks a cancelled send.
///
/// A cancelled send drops the sink so a buffered Action cannot leave after a
/// revoke reports success. A drain must still deliver the standard 1012 so the
/// Computer reconnects to the new Owner, which is safe after the safe point.
fn writer_teardown(cancelled_mid_send: bool, stopping: bool, restart: bool) -> WriterTeardown {
    if cancelled_mid_send && !(stopping && restart) {
        WriterTeardown::DropUnflushed
    } else {
        WriterTeardown::Close(super::socket::stopping_close(restart))
    }
}

async fn handle_computer_socket(
    mut socket: WebSocket,
    server: Arc<SpaceServer>,
    computer: Id,
    token: String,
) {
    // A connection that never greets is not the Computer we paired: it must
    // not hold a task open while waiting for a frame that may never come, and
    // a stop must end that wait so its handler drops the home lock.
    let mut stopping = server.stopping.subscribe();
    if server.is_closed() {
        let _ = socket
            .send(super::socket::stopping_close(server.pod_draining()))
            .await;
        return;
    }
    let hello = tokio::select! {
        biased;
        _ = stopping.recv() => {
            // A Computer that connected while the Space drains gets the same
            // 1012 as one already connected: it reconnects to the new Owner.
            let _ = socket
                .send(super::socket::stopping_close(server.pod_draining()))
                .await;
            return;
        }
        received = tokio::time::timeout(COMPUTER_HELLO, socket.recv()) => {
            match received {
                Ok(Some(Ok(Message::Text(text)))) => {
                    match serde_json::from_str::<DeviceFrame>(text.as_str()) {
                        Ok(DeviceFrame::Hello {
                            version,
                            computer: named,
                            workspace,
                            sandbox,
                            supports_grants,
                            supports_full_access,
                            supports_cwd,
                            path_style,
                            supports_screen,
                            supports_app_control,
                            supports_local_viewing,
                            supports_local_control,
                            supports_text_input,
                            supports_horizontal_wheel,
                            supports_app_scroll_target,
                            os,
                            read_isolation,
                            permissions,
                            origin,
                            connection,
                            app_control_driver,
                            mcp_servers,
                            mcp_error,
                            office_python,
                        }) => Some((
                            version,
                            named,
                            sandbox,
                            hello_access(
                                sandbox,
                                supports_grants,
                                supports_full_access,
                                supports_cwd,
                                path_style,
                            ),
                            origin,
                            read_isolation,
                            screen_declaration(
                                supports_screen,
                                supports_local_viewing,
                                supports_local_control,
                                supports_app_control,
                                !app_control_driver.is_some_and(|driver| driver.is_none()),
                                supports_text_input,
                                supports_horizontal_wheel,
                                supports_app_scroll_target,
                                os,
                                permissions,
                            ),
                            connection,
                            workspace,
                            mcp_servers,
                            mcp_error,
                            office_python,
                        )),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    };
    // A connection that names another Computer would act as that Computer, so
    // it is refused; a Hosted daemon that cannot fence its machine is refused
    // below, while a Local one states its native conduct by design.
    let Some((
        version,
        named,
        sandbox,
        access,
        origin,
        read_isolation,
        screen,
        connection,
        workspace,
        mcp_servers,
        mcp_error,
        office_python,
    )) = hello
    else {
        return;
    };
    // A Hosted Computer must still declare its container fence: it is what
    // keeps an untrusted repository away from the machine. A Local Computer
    // runs natively as the machine's own user by design, so its greeting
    // states `sandbox: false` and the owner's execution policy, not a fence,
    // is what governs it.
    let kind = server
        .state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).map(|view| view.kind.clone()));
    let hosted = kind.as_deref().is_none_or(|kind| kind == "hosted");
    let local = kind.as_deref() == Some("local");
    if !supported_channel_version(version) || named != computer.to_string() || (hosted && !sandbox)
    {
        let reason = if !supported_channel_version(version) {
            "version_mismatch"
        } else if named != computer.to_string() {
            "name_mismatch"
        } else {
            "sandbox_not_allowed"
        };
        let version_rejection = if version < MIN_CHANNEL_VERSION {
            Some(
                "this Computer's channel version is older than the oldest version this Space supports",
            )
        } else if version > CHANNEL_VERSION {
            Some("this Computer requires a newer Space")
        } else {
            None
        };
        if let Some(rejection) = version_rejection {
            // Only the current channel version is accepted. Any other version
            // needs an upgrade on one side before the channel can carry work.
            eprintln!(
                "neha: this Computer speaks channel version {version}, but this Space speaks {CHANNEL_VERSION}; {rejection}, so update the Computer (or the Space), then reconnect it"
            );
        }
        let rejection = version_rejection.unwrap_or("handshake rejected");
        tracing::warn!(
            target: "neha::computer",
            event = "computer.reject",
            computer_id = %computer,
            version,
            sandbox,
            reason,
            "{rejection}"
        );
        return;
    }
    // The origin reaches a Bot's shell environment; a malformed one would put
    // a different host in front of the run token, so the handshake is refused.
    let origin = match origin {
        Some(value) => match computer_origin(&value) {
            Some(origin) => Some(origin),
            None => {
                eprintln!("computer handshake rejected: the reported origin is not an origin");
                return;
            }
        },
        None => None,
    };
    // The connection generation scopes this channel's session ids and its
    // records in the Space. A greeting without one gets a minted generation so
    // the connection is still isolated and replaceable.
    let generation = connection
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));

    // A revoke may have deleted the token after the HTTP check and before this
    // Hello passed its checks. The gate makes the final authentication and the
    // link publication one step: a revoked token cannot register a channel.
    let revoking = server.links.lock_revocations().await;
    let still_allowed = match server.identity.authenticate_computer(&token).await {
        Ok(Some(found)) => {
            found == computer
                && computer_is_recorded(&server, computer).unwrap_or(false)
                && match recorded_computer_owner(&server, computer) {
                    Some(owner) => server.delegated_member_active(owner).await.unwrap_or(false),
                    None => false,
                }
        }
        Ok(None) | Err(_) => false,
    };
    #[cfg(any(test, feature = "test-support"))]
    let still_allowed = still_allowed && !final_check_refused_for_test(computer);
    if !still_allowed {
        // Nothing was switched: a greeting that fails here, as one whose token
        // a revoke deleted after the HTTP check, leaves the previous
        // connection's sessions, windows, and startup rules as they are.
        return;
    }

    // Serialize the recorded-size read and the link publication with a size
    // update, so a change an older link acknowledged cannot be contradicted by
    // a restatement queued for this one. The restatement is queued before the
    // link is published, so every Action or command this channel carries
    // follows it. The screen-geometry gate comes before the assignment lock: a
    // resize holds it across its request and commit, so this handshake reads
    // and restates only a size that has finished changing.
    let geometry_guard = if hosted {
        Some(server.locks.screen_geometry(computer).await)
    } else {
        None
    };
    let assignments = server.locks.computer_assignments().await;
    let recorded_geometry = if hosted {
        server.state.read().ok().and_then(|state| {
            state
                .computers
                .get(&computer)
                .and_then(|view| view.screen_geometry)
        })
    } else {
        None
    };
    let (mut sink, mut stream) = socket.split();
    let (frames, mut outgoing) = mpsc::channel::<HostFrame>(computer_link::FRAME_QUEUE);
    // The daemon waits for this acknowledgement before it calls the channel
    // connected and resets its retry delay. Queue it before the link is
    // published, so a request that obtains the link cannot put an Action ahead
    // of the greeting answer.
    frames
        .send(HostFrame::Welcome)
        .await
        .expect("the fresh channel queue accepts its first frame");
    if let Some(geometry) = recorded_geometry {
        // Restate the Hosted desktop size before any work can reach the new
        // link, so an early screenshot sees the recorded tier.
        frames
            .send(HostFrame::ScreenGeometry { geometry })
            .await
            .expect("the fresh channel queue accepts its restatement");
    }
    let refresh_permissions = !screen.permissions.is_empty();
    // A greeting's workspace is a path the machine reports. Strip Windows'
    // verbatim prefix and refuse anything that cannot be a recorded workspace
    // before the Space shows or pins it.
    let reported_workspace = neha::folder::normalize_recorded_workspace_for(
        workspace.strip_prefix(r"\\?\").unwrap_or(&workspace),
        access.path_style,
    )
    .ok()
    .filter(|workspace| !workspace.trim().is_empty());
    let link = server.links.connect_with_version(
        computer,
        frames.clone(),
        access,
        origin,
        read_isolation.map(|report| *report),
        screen,
        version,
        Some(generation.clone()),
    );
    link.set_mcp_servers(mcp_servers);
    link.set_mcp_error(crate::computer_link::bounded_mcp_error(mcp_error));
    // Only a Local Computer serves its owner's machine; a Hosted Worker or
    // any other kind reports no managed office Python. A greeting without the
    // field clears any value an earlier link carried.
    link.set_office_python(if local { office_python } else { None });
    link.set_reported_workspace(reported_workspace);
    // The connection generation switches with the published link and under
    // the gate the final authentication passed: everything the previous
    // connection left counted is dropped exactly when a new one takes its
    // place, and not for a greeting that was refused above.
    server
        .process_sessions()
        .connected(computer, generation.clone());
    drop(assignments);
    drop(geometry_guard);
    drop(revoking);
    // When a Computer reconnects, it replaces its old link and this handler
    // must stop: the Space already failed the old link's requests, and two
    // readers acting as one Computer would race each other.
    let mut closing = link.closed_signal();
    // Hosted Compute opens one billing session per worker-backed Hosted
    // Computer channel. A Computer this Space is already draining is stopped
    // instead: a Worker that reconnects after its credit ran out must not keep
    // running as an unbilled orphan.
    let mut compute_session: Option<String> = None;
    if server.links.hosted_workers() {
        let hosted = server.state.read().is_ok_and(|state| {
            state
                .computers
                .get(&computer)
                .is_some_and(|view| view.kind == "hosted")
        });
        if hosted && let Some(runtime) = &server.worker_runtime {
            if let Some(drain) = runtime.drain(computer) {
                // A drained Computer's Worker is stopped and its queued Runs
                // already ended. Admitting this channel would wake those deps
                // and bill time the policy refuses; close it now instead.
                refuse_reconnecting_compute(
                    &server,
                    runtime,
                    &link,
                    computer,
                    &drain.reason,
                    drain.code,
                    None,
                )
                .await;
                link.mark_writer_stopped();
                return;
            }
            if let Some(meter) = server.compute_meter()
                && let Some(owner) = recorded_computer_owner(&server, computer)
            {
                let (name, is_default) = server
                    .state
                    .read()
                    .map(|state| {
                        state.computers.get(&computer).map_or_else(
                            || (String::new(), false),
                            |view| (view.name.clone(), view.space),
                        )
                    })
                    .unwrap_or_default();
                let connected = meter
                    .on_connected(computer, owner, name, is_default, {
                        let server = Arc::clone(&server);
                        let link = Arc::clone(&link);
                        move || {
                            server
                                .links
                                .link(computer)
                                .is_some_and(|current| Arc::ptr_eq(&current, &link))
                        }
                    })
                    .await;
                // A channel the Computer already replaced must not touch the
                // live session; its own handler ends on the link's close
                // signal, so this handshake simply stops here. When a Pod drain
                // closed meter admission before `server.close()`, answer `1012`
                // so the Computer reconnects cleanly to the new Owner.
                let Some(connected) = connected else {
                    let still_current = server
                        .links
                        .link(computer)
                        .is_some_and(|current| Arc::ptr_eq(&current, &link));
                    server.links.disconnect(&link);
                    link.mark_writer_stopped();
                    if still_current && server.pod_draining() {
                        if !server.is_closed() {
                            let _ =
                                tokio::time::timeout(computer_link::FRAME_TIMEOUT, stopping.recv())
                                    .await;
                        }
                        let _ = tokio::time::timeout(
                            computer_link::FRAME_TIMEOUT,
                            sink.send(super::socket::stopping_close(true)),
                        )
                        .await;
                    }
                    return;
                };
                compute_session = Some(connected.session_id);
                let current_link = server
                    .links
                    .link(computer)
                    .is_some_and(|current| Arc::ptr_eq(&current, &link));
                if current_link && let Some(refusal) = connected.refusal {
                    // The first connection check after a crash or a policy
                    // change stops the Worker now instead of letting it run
                    // until its next slice. A store outage is not evidence
                    // that the Space lost eligibility, so it keeps running
                    // and the next settlement retries the check.
                    if !matches!(
                        refusal,
                        neha_record::billing::ComputeRefusal::StoreUnavailable
                    ) {
                        let code = crate::workers::DrainCode::for_refusal(&refusal);
                        let reason = crate::workers::compute_drain_reason(&refusal);
                        refuse_reconnecting_compute(
                            &server,
                            runtime,
                            &link,
                            computer,
                            &reason,
                            code,
                            compute_session.as_deref(),
                        )
                        .await;
                        link.mark_writer_stopped();
                        return;
                    }
                }
                if current_link {
                    // `awake_since` was written after the link change the
                    // handshake already broadcast; send one more so a client
                    // that refetched early sees the billed session.
                    server.links.notify_change(computer);
                }
            }
        }
    }
    server.runs.wake_all_deps(&server.run_deps());
    // The writer owns the sending half, so this reader never blocks on a
    // Computer that stopped reading. Every frame has a deadline; one that
    // misses it closes the link, which fails its request and wakes this loop.
    let writer_server = Arc::clone(&server);
    // A Space stop must outrank a mid-send cancellation: the Computer still
    // needs the standard 1012 so it reconnects to the new Owner.
    let mut writer_stopping = server.subscribe_stopping();
    let mut writer = tokio::spawn({
        let link = Arc::clone(&link);
        let mut closing = link.closed_signal();
        let mut sink = sink;
        async move {
            let mut cancelled_mid_send = false;
            let mut stopping = false;
            loop {
                if !computer_member_active(&writer_server, link.computer).await {
                    link.close();
                    break;
                }
                // A revoke can land between publishing the link and this
                // writer subscribing; the close signal already recorded then
                // would not wake `changed`, so read the current value too.
                if *closing.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = writer_stopping.recv() => {
                        stopping = true;
                        break;
                    }
                    _ = closing.changed() => break,
                    frame = outgoing.recv() => {
                        let Some(mut frame) = frame else { break; };
                        if !computer_member_active(&writer_server, link.computer).await {
                            link.close();
                            break;
                        }
                        #[cfg(feature = "test-support")]
                        let is_action = matches!(frame, HostFrame::Action { .. });
                        #[cfg(feature = "test-support")]
                        if is_action {
                            crate::computer_link::pause_writer(link.computer).await;
                        }
                        // Every frame that opens work on a Local Computer
                        // carries the Bot's complete standing grant lists, so
                        // a revocation that landed after the Run pinned its
                        // access is still honoured.
                        match stamp_current_grants(&writer_server, computer, &mut frame) {
                            FrameStamp::Send => {}
                            FrameStamp::Close => {
                                link.close();
                                break;
                            }
                        }
                        let Some(message) = serialize_host_frame(&mut frame) else {
                            break;
                        };
                        let deadline =
                            tokio::time::Instant::now() + computer_link::FRAME_TIMEOUT;
                        // `feed` accepts the frame into the sink's buffer but
                        // does not flush it. A close arriving while it waits
                        // must drop the socket without flushing: a buffered
                        // Action must not leave after a revoke reports success.
                        let fed = {
                            let feed = sink.feed(message);
                            tokio::pin!(feed);
                            tokio::select! {
                                biased;
                                _ = writer_stopping.recv() => {
                                    stopping = true;
                                    cancelled_mid_send = true;
                                    break;
                                }
                                _ = closing.changed() => {
                                    cancelled_mid_send = true;
                                    break;
                                }
                                fed = tokio::time::timeout_at(deadline, &mut feed) => fed,
                            }
                        };
                        if !matches!(fed, Ok(Ok(()))) {
                            cancelled_mid_send = true;
                            link.close();
                            break;
                        }
                        #[cfg(feature = "test-support")]
                        if is_action {
                            crate::computer_link::pause_writer_after_feed(link.computer).await;
                            crate::computer_link::stall_writer_after_feed(link.computer).await;
                        }
                        if *closing.borrow() {
                            cancelled_mid_send = true;
                            break;
                        }
                        if !computer_member_active(&writer_server, link.computer).await {
                            cancelled_mid_send = true;
                            link.close();
                            break;
                        }
                        let flushed = tokio::select! {
                            biased;
                            _ = writer_stopping.recv() => {
                                stopping = true;
                                cancelled_mid_send = true;
                                break;
                            }
                            _ = closing.changed() => {
                                cancelled_mid_send = true;
                                break;
                            }
                            flushed = tokio::time::timeout_at(deadline, sink.flush()) => flushed,
                        };
                        if !matches!(flushed, Ok(Ok(()))) {
                            cancelled_mid_send = true;
                            link.close();
                            break;
                        }
                    }
                }
            }
            let restart = writer_server.pod_draining();
            let stopping = writer_saw_stop(stopping, writer_server.is_closed(), restart);
            match writer_teardown(cancelled_mid_send, stopping, restart) {
                WriterTeardown::DropUnflushed => {
                    // The sink may hold a partially sent or buffered frame.
                    // Drop it without flushing, then tell the revoke it can
                    // answer.
                    drop(sink);
                    link.mark_writer_stopped();
                }
                WriterTeardown::Close(frame) => {
                    if cancelled_mid_send {
                        // The stop overrode a cancelled send, so a partially
                        // sent or buffered frame still occupies the sink. Flush
                        // it and the close before publishing writer completion:
                        // a revoke waiting on that signal must not acknowledge a
                        // channel whose buffered Action has not left.
                        let _ =
                            tokio::time::timeout(computer_link::FRAME_TIMEOUT, sink.send(frame))
                                .await;
                        link.mark_writer_stopped();
                    } else {
                        // Nothing is buffered: the revoke may answer before the
                        // courtesy Close is sent.
                        link.mark_writer_stopped();
                        let _ =
                            tokio::time::timeout(computer_link::FRAME_TIMEOUT, sink.send(frame))
                                .await;
                    }
                }
            }
        }
    });
    link.set_writer_abort(writer.abort_handle());
    // A Computer that comes back lost the control state with its old channel.
    // The writer is running now, so it is told every screen a User still
    // holds; each notice is sent under its screen's control guard.
    restate_controls(&server, &link, computer).await;
    // Session events leave this read loop through one bounded queue per
    // Computer. The worker is the only place that touches the record or the
    // Vault, so a slow write can never delay a Pong or an action result; a
    // full queue drops soft observations and reports the loss.
    let (session_events, session_receiver) = mpsc::channel::<neha_bot::process_events::PendingEvent>(
        neha_bot::process_events::EVENT_QUEUE,
    );
    let mut session_worker = tokio::spawn({
        let scope = neha_bot::process_events::EventScope::from_deps(&server.run_deps());
        let generation = generation.clone();
        async move {
            neha_bot::process_events::run_computer_worker(
                scope,
                computer,
                generation,
                session_receiver,
            )
            .await;
        }
    });
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + COMPUTER_PING, COMPUTER_PING);
    let mut last_pong = Instant::now();
    loop {
        if *closing.borrow()
            || server.is_closed()
            || !computer_member_active(&server, computer).await
        {
            break;
        }
        tokio::select! {
            biased;
            // The Space is stopping: end this channel so its handler can drop
            // the server handle that keeps the home lock.
            _ = stopping.recv() => break,
            changed = closing.changed() => {
                let _ = changed;
                break;
            }
            _ = ping.tick() => {
                if last_pong.elapsed() >= COMPUTER_IDLE {
                    break;
                }
                // A heartbeat must never block the reader: when the queue is
                // full the Computer is already wedged, and its requests will
                // fail on their own deadline.
                let _ = frames.try_send(HostFrame::Ping);
                if refresh_permissions {
                    let _ = frames.try_send(HostFrame::QueryPermissions);
                }
            }
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                if !computer_member_active(&server, computer).await {
                    break;
                }
                let text = match message {
                    Message::Text(text) => text,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    // The channel speaks JSON text, nothing else.
                    Message::Binary(_) => break,
                };
                if text.len() > MAX_CHANNEL_FRAME_BYTES {
                    break;
                }
                match serde_json::from_str::<DeviceFrame>(text.as_str()) {
                    Ok(DeviceFrame::Pong) => last_pong = Instant::now(),
                    Ok(DeviceFrame::Permissions { permissions }) => {
                        if let Err(error) = crate::screens::control::update_permissions(
                            &server,
                            &link,
                            permissions,
                        )
                        .await
                        {
                            tracing::warn!(%error, "cannot settle a permission change");
                            break;
                        }
                    }
                    // A second Hello is a protocol error, not a heartbeat.
                    Ok(DeviceFrame::Hello { .. }) => break,
                    // A screen says why it stopped on the control channel;
                    // the viewer waiting on it reads that here.
                    Ok(DeviceFrame::ScreenFailed { session, reason }) => {
                        server.screens.report(
                            &session,
                            computer,
                            crate::screens::ScreenEvent::Failed(reason),
                        );
                    }
                    // A screen refuses one input event without ending its
                    // session; the controlling viewer reads the reason here.
                    Ok(DeviceFrame::ControlRejected { session, reason }) => {
                        server.screens.report(
                            &session,
                            computer,
                            crate::screens::ScreenEvent::InputRejected(reason),
                        );
                    }
                    Ok(DeviceFrame::ScreenStopped { session }) => {
                        server
                            .screens
                            .report(&session, computer, crate::screens::ScreenEvent::Stopped);
                    }
                    // A managed session may end while nothing is reading it.
                    // The Space stops counting it as active work at once, so it
                    // cannot keep a Worker awake for the rest of the Run. A
                    // Run-bound end is registry-only work and stays inline; a
                    // background end owns a durable row and a wake, so it goes
                    // through the serial worker.
                    Ok(DeviceFrame::ProcessEnded {
                        bot,
                        run,
                        session,
                        owner_key,
                        exit_code,
                        signal,
                        stop_reason,
                        snapshot,
                    }) => {
                        if owner_key.is_none() {
                            if let Ok(run) = run.parse::<Id>() {
                                // The report belongs to this connection: one
                                // that arrives after a replacement is stale and
                                // the registry ignores it.
                                server.process_sessions().ended(
                                    computer,
                                    run,
                                    &session,
                                    Some(&generation),
                                );
                            }
                            continue;
                        }
                        let ended = neha_computer::SessionEnded {
                            bot,
                            run,
                            session,
                            owner_key,
                            exit_code,
                            signal,
                            stop_reason,
                            snapshot,
                        };
                        if session_events
                            .try_send(neha_bot::process_events::PendingEvent::Ended(
                                ended.clone(),
                            ))
                            .is_err()
                        {
                            // An exit is the one event whose loss would strand a
                            // durable row as running. The read loop must still
                            // not await a write, so the exit is applied by a
                            // spawned task instead of being dropped: the socket
                            // stays responsive, and the durable state is not
                            // left waiting for the next calibration sweep.
                            tracing::warn!(
                                target: "neha::process",
                                event = "process.event_queue_full",
                                computer = %computer,
                                "a Computer's session event queue is full; applying the exit off-queue"
                            );
                            let scope = neha_bot::process_events::EventScope::from_deps(
                                &server.run_deps(),
                            );
                            tokio::spawn(async move {
                                neha_bot::process_events::apply_exit_off_queue(
                                    scope, computer, ended,
                                )
                                .await;
                            });
                        }
                    }
                    Ok(DeviceFrame::ProcessWatchFired {
                        bot,
                        owner_key,
                        session,
                        watch_id,
                        reason,
                        snapshot,
                    }) => {
                        let event = neha_bot::process_events::PendingEvent::WatchFired(
                            neha_computer::WatchFired {
                                bot,
                                owner_key,
                                session,
                                watch_id,
                                reason,
                                snapshot,
                            },
                        );
                        if session_events.try_send(event).is_err() {
                            tracing::warn!(
                                target: "neha::process",
                                event = "process.event_dropped",
                                computer = %computer,
                                kind = "watch",
                                "a Computer's session event queue is full; a soft watch observation was dropped"
                            );
                        }
                    }
                    Ok(DeviceFrame::ProcessSync { sessions }) => {
                        if session_events
                            .try_send(neha_bot::process_events::PendingEvent::Sync(sessions))
                            .is_err()
                        {
                            tracing::warn!(
                                target: "neha::process",
                                event = "process.event_dropped",
                                computer = %computer,
                                kind = "sync",
                                "a Computer's session event queue is full; a reconnect sync was dropped and the calibration sweep will reconcile"
                            );
                        }
                    }
                    // A hot reload replaced the owner's local MCP servers:
                    // the inventory the greeting reported is refreshed without
                    // a reconnect, so Settings and Bot tools follow at once.
                    Ok(DeviceFrame::McpInventoryUpdated { servers, error }) => {
                        apply_mcp_inventory(&server, computer, &link, servers, error);
                    }
                    Ok(frame) => {
                        if let Some((id, answer)) = computer_link::answer(frame) {
                            link.deliver(id, answer);
                            // A draining Computer's last Action just ended:
                            // wake the manager so it stops the Worker now
                            // instead of waiting out the reconcile interval.
                            if let Some(runtime) = &server.worker_runtime {
                                runtime.notify_demand();
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    // The session worker drains what the read loop already queued. Waiting for
    // it here keeps a Computer's final exit or sync in the durable state before
    // the handler reports the disconnect that reconciliation keys on.
    drop(session_events);
    if tokio::time::timeout(computer_link::FRAME_TIMEOUT, &mut session_worker)
        .await
        .is_err()
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.worker_timeout",
            computer = %computer,
            "a Computer's session event worker did not drain before the channel ended"
        );
        session_worker.abort();
        let _ = session_worker.await;
    }

    // The Computer ends every session it started when its channel ends.
    // Clearing is keyed by generation, not by the Computer: a replaced
    // connection's records were already dropped when its successor greeted,
    // and this disconnect must never clear the successor's sessions.
    server.links.disconnect(&link);
    server
        .process_sessions()
        .disconnected(computer, &generation);
    // A handler that opened a session always settles its own token. The meter
    // ignores a token another connection already replaced, so a replaced link
    // can neither lose its last slice nor close the new session.
    if let Some(session_id) = &compute_session
        && let Some(meter) = server.compute_meter()
    {
        let refusal = meter.on_disconnected(computer, Some(session_id)).await;
        // The disconnect's change event went out before this final settlement;
        // send one more so `awake_since` clears for subscribed clients.
        server.links.notify_change(computer);
        if let Some(refusal) = refusal
            && let Some(runtime) = &server.worker_runtime
        {
            let reason = crate::workers::compute_drain_reason(&refusal);
            runtime.mark_draining_with_code(
                computer,
                &reason,
                crate::workers::DrainCode::for_refusal(&refusal),
            );
            // The Worker is going away, so the processes it ran can never be
            // resumed. Reap their rows and wake each owner once, after the
            // channel's own disconnect.
            let deps = server.run_deps();
            neha_bot::process_events::reap_computer(&deps, computer, &reason).await;
            runtime.notify_demand();
        }
    }
    server.runs.wake_all_deps(&server.run_deps());
    // The writer stops on the link's close signal; give it its deadline, then
    // abort it if the socket refuses to finish. A revoke may already have
    // aborted it, but this handler alone joins it and publishes completion.
    if tokio::time::timeout(computer_link::FRAME_TIMEOUT, &mut writer)
        .await
        .is_err()
    {
        writer.abort();
        let _ = writer.await;
    }
    link.mark_writer_stopped();
}

/// Closes one reconnecting channel whose Computer may not run.
///
/// The drain mark is recorded with the privacy-safe reason, queued Runs end,
/// the channel closes at once, and the Worker stops under its lifecycle lock
/// through `stop_worker` so an `always_on` Computer keeps its drain mark.
/// A session that opened before the refusal settles now.
async fn refuse_reconnecting_compute(
    server: &Arc<SpaceServer>,
    runtime: &Arc<crate::workers::WorkerRuntime>,
    link: &Arc<computer_link::ComputerLink>,
    computer: Id,
    reason: &str,
    code: crate::workers::DrainCode,
    session_id: Option<&str>,
) {
    runtime.mark_draining_with_code(computer, reason, code);
    // The refused Worker stops, and its background processes stop with it.
    // The notice is queued while the new channel still exists; the rows are
    // deleted even if the channel closes before the frame flushes.
    let deps = server.run_deps();
    neha_bot::process_events::reap_computer(&deps, computer, reason).await;
    // Close the channel before the stop: no Action can leave after the refusal
    // and every pending request fails instead of waiting for a Worker that is
    // about to go away.
    server.links.disconnect(link);
    link.close();
    if let Some(session_id) = session_id
        && let Some(meter) = server.compute_meter()
    {
        let _ = meter.on_disconnected(computer, Some(session_id)).await;
        server.links.notify_change(computer);
    }
    // The manager may be reconciling this Computer; the drain's stop belongs
    // after its operation. `stop_worker` leaves an `always_on` Computer's
    // drain mark in place, so the next tick cannot retry admission.
    let _lifecycle = runtime.lock_lifecycle(computer).await;
    // A top-up can lift the drain and start a new Worker while this refusal
    // waited for the lifecycle lock. A stale handshake must not kill the
    // Worker the Operator just funded, so stop only a Computer that is still
    // draining.
    if runtime.is_draining(computer) {
        let _ = runtime.stop_worker(computer).await;
    }
    drop(_lifecycle);
    runtime.notify_demand();
}

/// Tells a reconnected Computer which screens a User still holds.
///
/// Each control notice is sent under its screen's control guard, after the
/// state was read under that same guard: a release that races the reconnection
/// is ordered before or after this notice and the notice reads the state after
/// it, so the Computer never learns a hold that already ended. The Hosted
/// desktop size was already queued before the link was published, so a desktop
/// a Worker starts for a held screen has that size before these notices arrive.
async fn restate_controls(
    server: &Arc<SpaceServer>,
    link: &crate::computer_link::ComputerLink,
    computer: Id,
) {
    // The pairs are a snapshot of what the Space held when the channel came
    // up; a claim that lands later tells the new channel itself.
    for held in server.screens.held_on(computer) {
        #[cfg(any(test, feature = "test-support"))]
        pause_restate(computer).await;
        let Ok(ordering) = server.screens.lock_control(computer, held.bot).await else {
            // A poisoned projection has already closed the Space: a ControlMode
            // it cannot vouch for must never reach the Computer.
            break;
        };
        let Some(now) = server.screens.held_screen(computer, held.bot) else {
            continue;
        };
        let generation = screen_generation(&server.state, computer, held.bot);
        let sent = link.notify_control(HostFrame::ControlMode {
            session: now.session,
            bot: held.bot.to_string(),
            controlled: now.controlled,
            held: true,
            generation,
        });
        drop(ordering);
        if !sent {
            break;
        }
    }
}

/// A pause installed before a reconnection reads one screen's control state,
/// for a reconnect-versus-release test.
#[cfg(any(test, feature = "test-support"))]
type RestatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static RESTATE_PAUSES: Mutex<Option<HashMap<Id, RestatePause>>> = Mutex::new(None);

/// Installs a pause before a reconnection restates one Computer's screens;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_restate_for_test(computer: Id) -> RestatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    RESTATE_PAUSES
        .lock()
        .expect("restate pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits before a reconnection reads one screen's control state, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_restate(computer: Id) {
    let pause = RESTATE_PAUSES
        .lock()
        .expect("restate pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// A pause installed right before a watch waits for its Computer's channel,
/// for a test that ends the sign-in while the wait is the only thing running.
#[cfg(any(test, feature = "test-support"))]
type AttachPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static ATTACH_PAUSES: Mutex<Option<HashMap<Id, AttachPause>>> = Mutex::new(None);

/// Installs a pause before the attach wait; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_attach_for_test(bot: Id) -> AttachPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    ATTACH_PAUSES
        .lock()
        .expect("attach pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(bot, pause.clone());
    pause
}

/// Waits at the attach boundary when a test installed a pause there.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_attach(bot: Id) {
    let pause = ATTACH_PAUSES
        .lock()
        .expect("attach pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// A pause installed after a viewer reconnection inherited one screen's
/// control, before the Computer is told, for a reconnect-versus-release test.
#[cfg(any(test, feature = "test-support"))]
type InheritPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static INHERIT_PAUSES: Mutex<Option<HashMap<Id, InheritPause>>> = Mutex::new(None);

/// Installs a pause after a reconnection inherits one screen's control;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_inherit_for_test(computer: Id) -> InheritPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    INHERIT_PAUSES
        .lock()
        .expect("inherit pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// A pause installed after a claim took one screen and before it records
/// what the claim binds, for a claim-versus-withdrawal test.
#[cfg(any(test, feature = "test-support"))]
type ClaimPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static CLAIM_PAUSES: Mutex<Option<HashMap<Id, ClaimPause>>> = Mutex::new(None);

/// Installs a pause after a claim took one screen; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_claim_for_test(computer: Id) -> ClaimPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    CLAIM_PAUSES
        .lock()
        .expect("claim pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits after a claim took one screen, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_claim(computer: Id) {
    let pause = CLAIM_PAUSES
        .lock()
        .expect("claim pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Waits after a reconnection inherited one screen's control, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_inherit(computer: Id) {
    let pause = INHERIT_PAUSES
        .lock()
        .expect("inherit pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::sync::Arc;

    use axum::extract::ws::Message;
    use neha::id::Id;
    use tokio::sync::mpsc;

    use super::{WriterTeardown, restate_controls, writer_saw_stop, writer_teardown};
    use crate::computer_link::{AccessCapabilities, ComputerLinks};
    use crate::home::Home;
    use crate::server::{start_with_clock, test_support::server_for_test};
    use neha_record::clock::ManualClock;

    #[test]
    fn a_stopping_space_outranks_a_cancelled_computer_send() {
        // A revoke mid-send keeps the no-flush semantics.
        assert!(matches!(
            writer_teardown(true, writer_saw_stop(false, false, false), false),
            WriterTeardown::DropUnflushed
        ));
        // A fatal close (stopping, but not a drain) keeps them too.
        assert!(matches!(
            writer_teardown(true, writer_saw_stop(false, true, false), false),
            WriterTeardown::DropUnflushed
        ));
        // The reader may close the link before the writer polls the stopping
        // subscription; the Space's own state still identifies the drain.
        let closed_stop = writer_saw_stop(false, true, true);
        assert!(closed_stop, "a drain's closed Space is still a stop");
        let WriterTeardown::Close(Message::Close(Some(frame))) =
            writer_teardown(true, closed_stop, true)
        else {
            panic!("a draining Space sends a close frame");
        };
        assert_eq!(frame.code, 1012);
        // An idle writer keeps the historical plain close for other stops.
        assert!(matches!(
            writer_teardown(false, writer_saw_stop(false, false, false), false),
            WriterTeardown::Close(Message::Close(None))
        ));
    }

    #[tokio::test]
    async fn a_mcp_inventory_push_refreshes_the_live_link_snapshot() {
        use super::apply_mcp_inventory;
        use crate::computer_link::ScreenDeclaration;
        use neha_computer::channel::{McpServerInfo, McpServerState};

        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = server_for_test(&running);
        let computer = Id::new();
        let (frames, _incoming) = mpsc::channel(1);
        let link = server.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        link.set_mcp_servers(vec![McpServerInfo {
            name: "old".to_owned(),
            state: McpServerState::Idle,
            tool_count: None,
        }]);
        link.set_mcp_error(Some("the Computer's mcp.json is not usable".to_owned()));
        apply_mcp_inventory(
            server,
            computer,
            &link,
            vec![McpServerInfo {
                name: "new".to_owned(),
                state: McpServerState::Running,
                tool_count: Some(2),
            }],
            None,
        );
        assert_eq!(
            server.links.mcp_servers(computer),
            vec![McpServerInfo {
                name: "new".to_owned(),
                state: McpServerState::Running,
                tool_count: Some(2),
            }]
        );
        assert_eq!(
            server.links.mcp_error(computer),
            None,
            "a healthy push clears the previous configuration error"
        );
        running.shutdown().await;
    }

    #[tokio::test]
    async fn a_poisoned_state_restates_no_control_mode() {
        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = server_for_test(&running);
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());
        let viewer = server.screens.open(computer, bot, account);
        server
            .screens
            .claim(&viewer.session)
            .expect("the screen is free");

        // The reconnection's notices leave on this channel, under the screen's
        // control guard.
        let (frames, mut sent) = mpsc::channel(8);
        let link = ComputerLinks::new().connect(computer, frames, AccessCapabilities::UNSUPPORTED);

        let poisoner = server.state.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the Hot state");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");

        restate_controls(server, &link, computer).await;
        assert!(
            sent.try_recv().is_err(),
            "a poisoned projection must restate no ControlMode"
        );
        assert!(
            !link.is_closed(),
            "no notice was attempted, so the refusal did not close the channel"
        );

        running.shutdown().await;
    }
}

#[cfg(test)]
mod wire_tests {
    use super::{serialize_host_frame, supported_channel_version};
    use neha_computer::channel::{
        CHANNEL_VERSION, ControlEvent, HostFrame, MIN_CHANNEL_VERSION, WireAction,
    };

    #[test]
    fn only_version_27_is_accepted_in_the_channel_window() {
        assert_eq!(MIN_CHANNEL_VERSION, 27);
        assert_eq!(CHANNEL_VERSION, 27);
        assert!(supported_channel_version(CHANNEL_VERSION));
        assert!(!supported_channel_version(26));
        assert!(!supported_channel_version(CHANNEL_VERSION + 1));
    }

    #[test]
    fn a_text_control_frame_serializes_then_clears_its_plaintext() {
        let mut frame = HostFrame::Control {
            session: "s".to_owned(),
            bot: "b".to_owned(),
            event: ControlEvent::Text {
                text: "vault-secret".to_owned(),
            },
        };
        let message = serialize_host_frame(&mut frame).expect("the frame serializes");
        let axum::extract::ws::Message::Text(text) = message else {
            panic!("a Host Frame serializes as a text message");
        };
        assert!(
            text.as_str().contains("vault-secret"),
            "the wire frame carries the typed text"
        );
        let HostFrame::Control {
            event: ControlEvent::Text { text },
            ..
        } = &frame
        else {
            panic!("the frame stayed a text control");
        };
        assert!(
            text.is_empty(),
            "the source plaintext is cleared once the frame is serialized"
        );
    }

    #[test]
    fn a_browser_secret_frame_serializes_then_clears_its_plaintext() {
        let mut frame = HostFrame::Action {
            id: 7,
            bot: "b".to_owned(),
            action: WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::BrowserAct {
                    action: neha::computer::BrowserAction::FillSecret {
                        target: "@e1".to_owned(),
                        text: "vault-secret".into(),
                    },
                },
            },
            working_dir: None,
            working_dir_fallback: false,
            access: neha_computer::channel::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        };
        let message = serialize_host_frame(&mut frame).expect("the frame serializes");
        let axum::extract::ws::Message::Text(text) = message else {
            panic!("a Host Frame serializes as a text message");
        };
        assert!(text.as_str().contains("vault-secret"));
        let HostFrame::Action {
            action:
                WireAction::Screen {
                    command:
                        neha_computer::screen_driver::ScreenCommand::BrowserAct {
                            action: neha::computer::BrowserAction::FillSecret { text, .. },
                        },
                },
            ..
        } = &frame
        else {
            panic!("the frame stayed a browser secret action");
        };
        assert!(
            text.is_empty(),
            "the source secret is cleared after serialization"
        );
    }
}
