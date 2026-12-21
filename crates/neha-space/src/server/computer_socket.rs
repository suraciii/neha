//! Computer control channels, screen attachment, and handshake policy.
//!
//! A Space accepts Worker channel versions 18 through 27. Every accepted
//! version supports screen capabilities, platform
//! permissions, `HostFrame::Cancel`, `secret_files`, managed process sessions,
//! and blind secret screen typing; version 17 adds optional `cwd` on
//! `HostFrame::ProcessStart` and `wait_for_exit` (plus waits up to five
//! minutes) on `HostFrame::ProcessRead`; version 18 adds persistent background
//! sessions, the rendered terminal screen, the one-shot silence watch, the
//! reconnect synchronization frames, and the cursor-free `HostFrame::ProcessPeek`;
//! version 19 makes a Local daemon native and stops it fencing folders;
//! version 20 adds unified control input: text submissions, the horizontal
//! wheel axis, the matching greeting capabilities, and one-event screen input
//! refusal; version 21 adds the Run's working directory to `HostFrame::Write`
//! so relative File deliveries resolve inside it, and the Hosted Computer screen
//! size: the acknowledged `SetScreenGeometry` request and the reconnect
//! `ScreenGeometry` restatement. Version 23 adds Computer-local MCP:
//! `HostFrame::McpList` and `HostFrame::McpCall`, answered by
//! `DeviceFrame::McpTools` and `DeviceFrame::McpResult`, and the configured
//! server names in `DeviceFrame::Hello`. A Space sends no MCP frame to a
//! version 22 or older Computer: that daemon would close the channel on the
//! unknown frame, so the request is refused with an upgrade message instead.
//! Version 24 adds the Hosted browser semantic commands and the horizontal
//! axis on a screen pointer scroll; a Space sends neither to a version 23 or
//! older Computer. Version 27 adds the owner-editable Computer MCP
//! configuration: `HostFrame::McpConfigGet` and `HostFrame::McpConfigSet`,
//! answered by `DeviceFrame::McpConfig`, and the `DeviceFrame::McpInventoryUpdated`
//! push after a hot reload; it also pre-reserves the one-way
//! `HostFrame::RemoveEmptyBotDir` notice. A Space sends none of those frames
//! to a version 26 or older Computer.
//! When an older Computer is connected during a rolling upgrade, the Space
//! refuses newer fields before approval or dispatch and caps plain
//! `process_read` waits to 30 seconds at the wire boundary. A relative File
//! write that needs a working directory is refused on a version 20 or older
//! Computer instead of silently landing in the Bot's folder.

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
use neha::record::ScreenGeometry;

use crate::computer_link::{self as computer_link, AccessCapabilities};
use crate::screens::control::screen_generation;
use neha_computer::channel::{
    CANCEL_VERSION, CHANNEL_VERSION, COMPUTER_MCP_CONFIG_VERSION, COMPUTER_MCP_VERSION,
    CONTROL_INPUT_VERSION, DeviceFrame, HostFrame, LOCAL_NATIVE_VERSION, MAX_CHANNEL_FRAME_BYTES,
    MAX_SCREEN_FRAME_BYTES, MIN_CHANNEL_VERSION, PROCESS_BACKGROUND_VERSION, PROCESS_PEEK_VERSION,
    REMOVE_EMPTY_BOT_DIR_VERSION, SCREEN_GEOMETRY_VERSION, SECRET_FILES_VERSION,
    WRITE_WORKING_DIR_VERSION,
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

/// Whether a Computer speaking `version` understands [`HostFrame::Cancel`].
///
/// Cancel arrived in channel version 12, so the writer gates on that number
/// rather than on [`CHANNEL_VERSION`]: the next protocol bump must not start
/// dropping a cancellation an accepted peer already understands.
fn cancel_reaches(version: u32) -> bool {
    version >= CANCEL_VERSION
}

/// Whether one Computer-local MCP frame may reach a Computer of `version`.
///
/// A daemon older than the frame's own version would close its whole channel
/// on the unknown frame, so the writer answers the request with an upgrade
/// refusal instead of serializing it. Never send a new frame to an old daemon.
fn mcp_frame_reaches(version: u32, frame: &HostFrame) -> bool {
    match frame {
        HostFrame::McpList { .. } | HostFrame::McpCall { .. } => version >= COMPUTER_MCP_VERSION,
        HostFrame::McpConfigGet { .. } | HostFrame::McpConfigSet { .. } => {
            version >= COMPUTER_MCP_CONFIG_VERSION
        }
        _ => true,
    }
}

/// Whether one one-way Bot-folder cleanup notice may reach a Computer of
/// `version`.
///
/// `RemoveEmptyBotDir` carries no request id, so an older daemon would close
/// its whole channel with no request to fail; the writer drops the frame
/// instead.
fn remove_empty_bot_dir_reaches(version: u32, frame: &HostFrame) -> bool {
    !matches!(frame, HostFrame::RemoveEmptyBotDir { .. }) || version >= REMOVE_EMPTY_BOT_DIR_VERSION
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
/// `version` is the current writer connection's own channel version, not the
/// published link's.
/// Returns the access a frame carries, when it carries one.
fn access_for_frame(frame: &mut HostFrame) -> Option<&mut neha_computer::channel::AccessFrame> {
    match frame {
        HostFrame::Action { access, .. }
        | HostFrame::ProcessStart { access, .. }
        | HostFrame::Read { access, .. }
        | HostFrame::Write { access, .. } => Some(access),
        _ => None,
    }
}

fn stamp_current_grants(
    server: &SpaceServer,
    computer: Id,
    version: u32,
    frame: &mut HostFrame,
) -> FrameStamp {
    // A frame that opens work on the machine; `executes` says whether an old
    // Local daemon should run it natively, and `stamps` whether the standing
    // folder lists travel on it. A file read or delivery carries its own pinned
    // access, and a terminal write carries none.
    let (executes, stamps) = match frame {
        HostFrame::Action {
            action:
                neha_computer::channel::WireAction::Shell { .. }
                | neha_computer::channel::WireAction::RunScript { .. },
            ..
        }
        | HostFrame::ProcessStart { .. } => (true, true),
        HostFrame::Action { .. } => (false, true),
        HostFrame::Read { .. } | HostFrame::Write { .. } => (false, false),
        // A Computer MCP call runs work on the machine.
        HostFrame::McpCall { .. } => (true, true),
        HostFrame::McpList { .. } => (false, false),
        // A terminal write, signal, stop, or session read is an action on the
        // machine.
        HostFrame::ProcessWrite { .. }
        | HostFrame::ProcessRead { .. }
        | HostFrame::ProcessPeek { .. }
        | HostFrame::ProcessStop { .. }
        | HostFrame::ProcessList { .. } => (false, false),
        _ => return FrameStamp::Send,
    };
    let bot = match frame {
        HostFrame::Action { bot, .. }
        | HostFrame::ProcessStart { bot, .. }
        | HostFrame::Read { bot, .. }
        | HostFrame::Write { bot, .. }
        | HostFrame::ProcessWrite { bot, .. }
        | HostFrame::ProcessRead { bot, .. }
        | HostFrame::ProcessPeek { bot, .. }
        | HostFrame::ProcessStop { bot, .. }
        | HostFrame::ProcessList { bot, .. }
        | HostFrame::McpCall { bot, .. } => bot.clone(),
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
    let legacy = version < LOCAL_NATIVE_VERSION;
    // A pre-19 Local daemon's full-access path skipped Neha's own
    // configuration guard. Its file tools keep their fence, so no
    // non-execution frame ever carries full access to it, even when the Run
    // pinned it.
    if legacy
        && !executes
        && let Some(access) = access_for_frame(frame)
    {
        access.full_access = false;
    }
    let Ok(bot) = bot.parse::<Id>() else {
        return FrameStamp::Close;
    };
    let Some(access) = (match frame {
        HostFrame::Action { access, .. }
        | HostFrame::ProcessStart { access, .. }
        | HostFrame::Read { access, .. }
        | HostFrame::Write { access, .. } => Some(access),
        _ => None,
    }) else {
        return FrameStamp::Send;
    };
    if !stamps {
        return FrameStamp::Send;
    }
    // A Local daemon older than this protocol still fences folders with its
    // host micro-sandbox, and its commands fail on `.rustup`, a deep tree, or
    // a symbolic link. Its execution frames ask for full access, the same
    // native conduct this protocol makes the only Local conduct. Its file
    // tools keep their fence: the old full-access path skipped the guard of
    // Neha's own configuration directories, and that guard is not negotiable
    // during a rolling upgrade.
    if executes && legacy {
        access.full_access = true;
        access.write_roots.clear();
        access.read_roots.clear();
        access.current_grants = Some(Vec::new());
        access.current_read_grants = Some(Vec::new());
        return FrameStamp::Send;
    }
    // A run may have pinned grants before a revoke or a Bot move. Only this
    // Bot's current binding can grant folders here.
    let binding = state.bots.get(&bot).filter(|bot| bot.computer == computer);
    access.current_grants = Some(binding.map(|bot| bot.grants.clone()).unwrap_or_default());
    access.current_read_grants = Some(
        binding
            .map(|bot| bot.read_grants.clone())
            .unwrap_or_default(),
    );
    FrameStamp::Send
}

/// Whether one background-era frame may reach a Computer of `version`.
///
/// A `ProcessStopScope` answers no request, so it is the one frame a version
/// check can only drop: an older daemon closes the whole channel on a frame
/// it does not know. Every other background field rides on a frame whose
/// request id lets the writer report the refusal instead.
fn process_frame_reaches(version: u32, frame: &HostFrame) -> bool {
    !matches!(frame, HostFrame::ProcessStopScope { .. }) || version >= PROCESS_BACKGROUND_VERSION
}

/// Whether one permission-guide request may reach a Computer of `version`.
///
/// The frame arrived in channel version 22; an older daemon closes its
/// channel on an unknown `HostFrame`. The permission command refuses an
/// older Computer before building the request, and this final guard keeps a
/// frame that bypassed that check off the wire.
fn permission_request_reaches(version: u32, frame: &HostFrame) -> bool {
    !matches!(frame, HostFrame::PermissionRequest { .. })
        || version >= neha_computer::channel::PERMISSION_REQUEST_VERSION
}

/// Whether one screen-size frame may reach a Computer of `version`.
///
/// A version 20 daemon closes the whole channel on a frame it does not know,
/// so a version gate can only drop these frames. The update command refuses a
/// size change while a version 20 Worker is connected or while one with a
/// recorded HD size reconnects, and this keeps a reconnect restatement from
/// reaching one.
fn screen_geometry_reaches(version: u32, frame: &HostFrame) -> bool {
    !matches!(
        frame,
        HostFrame::ScreenGeometry { .. } | HostFrame::SetScreenGeometry { .. }
    ) || version >= SCREEN_GEOMETRY_VERSION
}

/// What the final wire boundary does with one screen control frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlGate {
    /// The frame travels as written.
    Send,
    /// The frame has nothing an older daemon can use: drop it.
    Drop,
    /// The daemon cannot take text: drop the frame and tell its viewer.
    RefuseText,
}

/// Enforces the pre-`CONTROL_INPUT_VERSION` wire boundary on screen input.
///
/// A daemon older than version 20 rejects a `ControlEvent::Text` or a nonzero
/// `Wheel.dx` and drops its whole channel. The Space checks the daemon's
/// greeting earlier, and this final guard keeps a frame from a caller that
/// bypassed that check from reaching the wire: a wheel's horizontal axis is
/// zeroed (and a horizontal-only wheel is dropped), while text is refused
/// without closing the channel so the viewer keeps its watch.
fn guard_control_frame_for_version(frame: &mut HostFrame, version: u32) -> ControlGate {
    if version >= CONTROL_INPUT_VERSION {
        return ControlGate::Send;
    }
    let HostFrame::Control { event, .. } = frame else {
        return ControlGate::Send;
    };
    match event {
        neha_computer::channel::ControlEvent::Text { .. } => ControlGate::RefuseText,
        neha_computer::channel::ControlEvent::Wheel { delta, dx } => {
            *dx = 0;
            if *delta == 0 {
                ControlGate::Drop
            } else {
                ControlGate::Send
            }
        }
        _ => ControlGate::Send,
    }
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

/// Whether a Computer of `version` may run with the Hosted size the Space
/// recorded.
///
/// A version 20 Worker cannot apply a recorded HD tier and would keep running
/// standard desktops while the Space's UI and screen generations name HD, so
/// its connection is refused until it is updated. An unset or standard size
/// is the version 20 Worker's own default and connects normally.
fn version_accepts_recorded_geometry(version: u32, geometry: Option<ScreenGeometry>) -> bool {
    version >= SCREEN_GEOMETRY_VERSION || geometry != Some(ScreenGeometry::Hd)
}

/// Refuses `WireAction::AppendFile` to an older Computer that would close its
/// channel on the unknown variant.
fn guard_append_file_for_version(frame: &HostFrame, version: u32) -> Option<(u64, String)> {
    let HostFrame::Action {
        id,
        action: neha_computer::channel::WireAction::AppendFile { .. },
        ..
    } = frame
    else {
        return None;
    };
    crate::remote::append_file_version_refusal(version).map(|reason| (*id, reason))
}

/// Refuses Hosted browser commands and horizontal screen scrolls to an older
/// Computer that would close its channel on the unknown variant or ignore the
/// horizontal axis.
fn guard_browser_screen_for_version(frame: &HostFrame, version: u32) -> Option<(u64, String)> {
    let HostFrame::Action {
        id,
        action: neha_computer::channel::WireAction::Screen { command },
        ..
    } = frame
    else {
        return None;
    };
    let refusal = if command.is_browser() {
        crate::remote::browser_cdp_version_refusal(version)
    } else if command.has_horizontal_scroll() {
        crate::remote::horizontal_scroll_version_refusal(version)
    } else {
        None
    };
    refusal.map(|reason| (*id, reason))
}

/// Enforces the `< PROCESS_CWD_WAIT_VERSION` wire boundary on managed process
/// frames before serialization.
///
/// Refuses `cwd` on `ProcessStart` and `wait_for_exit` on `ProcessRead` with
/// the request id and refusal message, and caps plain `ProcessRead` waits to
/// the legacy 30-second ceiling.
fn guard_process_frame_for_version(frame: &mut HostFrame, version: u32) -> Option<(u64, String)> {
    match frame {
        // A background start, an owned lookup, a rendered screen, or a
        // silence watch reached the wire only in `PROCESS_BACKGROUND_VERSION`.
        // These checks come before the older-field checks: a version 16
        // Computer ignores the unknown fields and would answer a screen read
        // as a stream read, which is worse than a clear upgrade refusal.
        HostFrame::ProcessStart {
            id,
            background,
            owner_key,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            max_ttl_secs,
            unwatched_idle_ttl_secs,
            ..
        } if *background
            || owner_key.is_some()
            || label.is_some()
            || *notify_on_exit
            || watch_idle_secs.is_some()
            || watch_max_secs.is_some()
            || max_ttl_secs.is_some()
            || unwatched_idle_ttl_secs.is_some() =>
        {
            crate::remote::process_background_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessRead {
            id,
            owner_key,
            view,
            watch_idle_secs,
            ..
        } if owner_key.is_some() || !view.is_stream() || watch_idle_secs.is_some() => {
            crate::remote::process_background_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessWrite {
            id,
            owner_key,
            watch_idle_secs,
            ..
        } if owner_key.is_some() || watch_idle_secs.is_some() => {
            crate::remote::process_background_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessStop { id, owner_key, .. } if owner_key.is_some() => {
            crate::remote::process_background_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessList {
            id,
            owner_key,
            include_all_background,
            ..
        } if owner_key.is_some() || *include_all_background => {
            crate::remote::process_background_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessPeek { id, .. } if version < PROCESS_PEEK_VERSION => {
            crate::remote::process_peek_version_refusal(version).map(|reason| (*id, reason))
        }
        HostFrame::ProcessStart {
            id, cwd: Some(_), ..
        } => crate::remote::process_cwd_version_refusal(version).map(|reason| (*id, reason)),
        HostFrame::ProcessRead {
            id,
            wait_for_exit: true,
            ..
        } => crate::remote::process_wait_for_exit_version_refusal(version)
            .map(|reason| (*id, reason)),
        HostFrame::ProcessRead { wait_ms, .. }
            if version < neha_computer::channel::PROCESS_CWD_WAIT_VERSION =>
        {
            *wait_ms = (*wait_ms).min(crate::remote::LEGACY_PROCESS_READ_WAIT_MS);
            None
        }
        _ => None,
    }
}

/// Enforces the pre-`WRITE_WORKING_DIR_VERSION` wire boundary on File writes.
///
/// A version 20 or older daemon ignores `working_dir` and
/// `working_dir_fallback` on [`HostFrame::Write`], so a relative path would
/// resolve in the Bot's folder instead of the Run's working folder. Refuse that
/// request with the request id; an absolute path resolves the same way without
/// the fields, so strip them and let the older daemon serve the delivery.
fn guard_write_frame_for_version(
    frame: &mut HostFrame,
    version: u32,
    path_style: neha::folder::PathStyle,
) -> Option<(u64, String)> {
    if version >= WRITE_WORKING_DIR_VERSION {
        return None;
    }
    let HostFrame::Write {
        id,
        path,
        working_dir,
        working_dir_fallback,
        ..
    } = frame
    else {
        return None;
    };
    if working_dir.is_none() && !*working_dir_fallback {
        return None;
    }
    if working_dir.is_some() && !crate::remote::is_absolute_delivery_path(path, path_style) {
        return crate::remote::write_working_dir_version_refusal(version)
            .map(|reason| (*id, reason));
    }
    *working_dir = None;
    *working_dir_fallback = false;
    None
}
/// Removes file credentials an adjacent-version Computer cannot receive.
///
/// A version 12 Computer ignores the unknown field, so the action would run
/// without the credential its command reads. Stripping the field keeps the
/// frame valid and the log says the action lost it; the contents never reach a
/// log or an error message.
fn strip_unsupported_secret_files(frame: &mut HostFrame, version: u32) {
    if version >= SECRET_FILES_VERSION {
        return;
    }
    let HostFrame::Action {
        id, secret_files, ..
    } = frame
    else {
        return;
    };
    if secret_files.is_empty() {
        return;
    }
    let count = secret_files.len();
    secret_files.clear();
    tracing::warn!(
        target: "neha::computer",
        event = "computer.secret_files_unsupported",
        request_id = id,
        channel_version = version,
        files = count,
        "a Computer on channel version {version} cannot receive secret files, so this action runs without {count} file credential(s); update the Computer to version {SECRET_FILES_VERSION}"
    );
}

#[allow(clippy::too_many_arguments)]
fn screen_declaration(
    version: u32,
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
    // A daemon older than CONTROL_INPUT_VERSION cannot decode a text input
    // event or a nonzero horizontal wheel axis. Whatever its greeting claims,
    // never record or advertise those capabilities for it; the frame guard
    // still keeps such a frame off the wire.
    let control_input = version >= CONTROL_INPUT_VERSION;
    computer_link::ScreenDeclaration {
        available: supports_screen,
        local_viewing: supports_local_viewing,
        local_control: supports_local_control,
        apps: supports_app_control && has_app_driver,
        has_app_driver,
        supports_text_input: control_input && supports_text_input,
        supports_horizontal_wheel: control_input && supports_horizontal_wheel,
        supports_app_scroll_target,
        os,
        permissions,
    }
}

/// Serves one Computer's channel until it goes away.
///
/// The first frame must be a `Hello` naming the Computer the token belongs to,
/// speaking this Space's version or the preceding version, and stating that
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
                                version,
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
            // Adjacent versions are compatible. A wider gap needs an upgrade
            // on one side before the channel can carry either side's work.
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
    // records in the Space. A greeting from an older daemon carries none; the
    // Space mints one so the connection is still isolated and replaceable.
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
    // follows it. A Computer whose recorded size is HD cannot be served by a
    // Worker that predates the size frames: it would run standard desktops
    // while the Space names HD in its UI and screen generations. Standard and
    // an unset size are what that Worker already uses, so it connects normally.
    // The screen-geometry gate comes before the assignment lock: a resize
    // holds it across its request and commit, so this handshake reads and
    // restates only a size that has finished changing.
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
    if !version_accepts_recorded_geometry(version, recorded_geometry) {
        let rejection = "the Computer's recorded screen size is HD, which this channel version cannot apply, so update the Computer, then reconnect it";
        eprintln!("neha: this Computer speaks channel version {version}, but {rejection}");
        tracing::warn!(
            target: "neha::computer",
            event = "computer.reject",
            computer_id = %computer,
            version,
            sandbox,
            reason = "screen_geometry_requires_update",
            "{rejection}"
        );
        return;
    }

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
    if version >= SCREEN_GEOMETRY_VERSION
        && let Some(geometry) = recorded_geometry
    {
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
                        if matches!(frame, HostFrame::Cancel { .. }) && !cancel_reaches(version) {
                            // A version N - 1 Computer closes the channel on
                            // unknown frames; drop Cancel rather than breaking
                            // an adjacent-version rolling upgrade.
                            continue;
                        }
                        if !process_frame_reaches(version, &frame) {
                            // StopScope answers no request, so dropping it is
                            // the only safe choice: an older daemon would close
                            // the whole channel on the unknown frame. The
                            // cascade still deletes the Space-side rows.
                            continue;
                        }
                        if !screen_geometry_reaches(version, &frame) {
                            // A version N - 1 Computer closes the channel on an
                            // unknown frame; the resolution change itself is
                            // refused before it is recorded, so dropping a
                            // restatement loses nothing.
                            continue;
                        }
                        if !permission_request_reaches(version, &frame) {
                            // The permission command already refuses an older
                            // Computer; never let the new frame close a v21
                            // channel if a caller bypassed that check.
                            continue;
                        }
                        if !mcp_frame_reaches(version, &frame) {
                            // An old daemon closes the whole channel on an
                            // unknown frame; fail the request in place with
                            // the upgrade message instead of sending it.
                            if let Some(id) = frame.request_id() {
                                let reason = match &frame {
                                    HostFrame::McpConfigGet { .. }
                                    | HostFrame::McpConfigSet { .. } => {
                                        neha::computer::computer_mcp_config_version_refusal(version)
                                    }
                                    _ => neha::computer::computer_mcp_version_refusal(version),
                                }
                                    .unwrap_or_else(|| {
                                        "this Computer cannot serve Computer MCP tools".to_owned()
                                    });
                                link.deliver(
                                    id,
                                    crate::computer_link::Answer::Failed(reason),
                                );
                            }
                            continue;
                        }
                        if !remove_empty_bot_dir_reaches(version, &frame) {
                            // The notice has no answer to fail; a missing
                            // cleanup only leaves an empty folder behind.
                            continue;
                        }
                        // A version N - 1 Computer would silently ignore the
                        // field and run without the credential, so drop it and
                        // say so instead of pretending it arrived.
                        strip_unsupported_secret_files(&mut frame, version);
                        // Final wire-boundary guard: never serialize a blind
                        // secret screen command onto a `< SECRET_SCREEN_VERSION`
                        // channel even if a caller bypassed an earlier check.
                        if let HostFrame::Action {
                            id,
                            action:
                                neha_computer::channel::WireAction::Screen {
                                    command:
                                        neha_computer::screen_driver::ScreenCommand::TypeSecret { .. }
                                        | neha_computer::screen_driver::ScreenCommand::AppTypeSecret {
                                            ..
                                        },
                                },
                            ..
                        } = &frame
                            && let Some(reason) =
                                crate::remote::secret_screen_version_refusal(version)
                        {
                            link.deliver(*id, crate::computer_link::Answer::Failed(reason));
                            continue;
                        }
                        // Final wire-boundary guard: never serialize
                        // `WireAction::AppendFile` onto a `< APPEND_FILE_VERSION`
                        // channel that cannot decode it.
                        if let Some((id, reason)) = guard_append_file_for_version(&frame, version) {
                            link.deliver(id, crate::computer_link::Answer::Failed(reason));
                            continue;
                        }
                        // Final wire-boundary guard: never serialize the Hosted
                        // browser commands or the horizontal scroll axis onto
                        // a channel that cannot decode them.
                        if let Some((id, reason)) =
                            guard_browser_screen_for_version(&frame, version)
                        {
                            link.deliver(id, crate::computer_link::Answer::Failed(reason));
                            continue;
                        }
                        // Final wire-boundary guard: never serialize `cwd` or
                        // `wait_for_exit` onto a `< PROCESS_CWD_WAIT_VERSION`
                        // channel, and cap plain `process_read` waits to the
                        // legacy 30s ceiling.
                        if let Some((id, reason)) =
                            guard_process_frame_for_version(&mut frame, version)
                        {
                            link.deliver(id, crate::computer_link::Answer::Failed(reason));
                            continue;
                        }
                        // A version 20 or older daemon ignores the Write
                        // working-directory fields and would write a relative
                        // delivery into the Bot's folder; refuse it or strip
                        // the fields from an absolute path that does not need
                        // them.
                        if let Some((id, reason)) =
                            guard_write_frame_for_version(&mut frame, version, link.path_style())
                        {
                            link.deliver(id, crate::computer_link::Answer::Failed(reason));
                            continue;
                        }
                        // Final wire-boundary guard: an older daemon closes
                        // its channel on text or a horizontal wheel axis it
                        // cannot decode. Strip the axis, drop a no-op wheel,
                        // and refuse text to its viewer without dropping the
                        // channel.
                        match guard_control_frame_for_version(&mut frame, version) {
                            ControlGate::Send => {}
                            ControlGate::Drop => continue,
                            ControlGate::RefuseText => {
                                if let HostFrame::Control {
                                    session,
                                    event: neha_computer::channel::ControlEvent::Text { text },
                                    ..
                                } = &mut frame
                                {
                                    let session = session.clone();
                                    text.zeroize();
                                    writer_server.screens.report(
                                        &session,
                                        computer,
                                        crate::screens::ScreenEvent::InputRejected(
                                            "this Computer cannot type text; update the Computer to send text input"
                                                .to_owned(),
                                        ),
                                    );
                                }
                                continue;
                            }
                        }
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
                        match stamp_current_grants(&writer_server, computer, version, &mut frame)
                        {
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
    async fn a_legacy_local_frame_keeps_its_file_fence() {
        use super::{FrameStamp, stamp_current_grants};
        use crate::computer_link::ScreenDeclaration;
        use neha::record::{ComputerSharing, LocalExecutionPolicy};
        use neha_computer::channel::{AccessFrame, HostFrame, WireAction};

        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = server_for_test(&running);
        let (computer, bot) = (Id::new(), Id::new());
        {
            let mut state = server.state.write().expect("state");
            let view = neha_record::entities::recorded_computer(
                computer,
                bot,
                "local".to_owned(),
                "/home/ada/Neha".to_owned(),
                "Laptop".to_owned(),
                ComputerSharing::Shared,
                false,
                None,
                Some(LocalExecutionPolicy::Allow),
                None,
            )
            .expect("a Local Computer view");
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
        }
        let (frames, _incoming) = mpsc::channel(1);
        server.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            18,
            None,
        );
        let action = |action: WireAction, full_access: bool| HostFrame::Action {
            working_dir_fallback: false,
            id: 1,
            bot: bot.to_string(),
            action,
            working_dir: None,
            access: AccessFrame {
                full_access,
                ..AccessFrame::default()
            },
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        };

        // A pre-19 daemon runs a shell natively, but its file tools keep the
        // old fence even when the Run pinned full access.
        let mut shell = action(
            WireAction::Shell {
                command: "pwd".to_owned(),
            },
            false,
        );
        assert!(matches!(
            stamp_current_grants(server, computer, 18, &mut shell),
            FrameStamp::Send
        ));
        let HostFrame::Action { access, .. } = &shell else {
            panic!("a shell action");
        };
        assert!(access.full_access, "a legacy shell asks for full access");
        // The connection's own version decides legacy conduct, not the
        // version of whichever link happens to be published now.
        let mut native_shell = action(
            WireAction::Shell {
                command: "pwd".to_owned(),
            },
            false,
        );
        assert!(matches!(
            stamp_current_grants(server, computer, 19, &mut native_shell),
            FrameStamp::Send
        ));
        let HostFrame::Action { access, .. } = &native_shell else {
            panic!("a native shell action");
        };
        assert!(
            !access.full_access,
            "a version 19 connection is not treated as a legacy frame"
        );
        let mut read = action(
            WireAction::ReadFile {
                path: "notes.txt".to_owned(),
            },
            true,
        );
        assert!(matches!(
            stamp_current_grants(server, computer, 18, &mut read),
            FrameStamp::Send
        ));
        let HostFrame::Action { access, .. } = &read else {
            panic!("a read action");
        };
        assert!(
            !access.full_access,
            "a legacy file frame keeps the guard of Neha's configuration"
        );

        running.shutdown().await;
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
mod version_tests {
    use super::{
        ControlGate, PROCESS_BACKGROUND_VERSION, SECRET_FILES_VERSION, cancel_reaches,
        guard_append_file_for_version, guard_browser_screen_for_version,
        guard_control_frame_for_version, guard_process_frame_for_version,
        guard_write_frame_for_version, mcp_frame_reaches, permission_request_reaches,
        process_frame_reaches, remove_empty_bot_dir_reaches, screen_declaration,
        screen_geometry_reaches, serialize_host_frame, strip_unsupported_secret_files,
        supported_channel_version, version_accepts_recorded_geometry,
    };
    use neha::record::ScreenGeometry;
    use neha_computer::channel::{
        CANCEL_VERSION, CHANNEL_VERSION, COMPUTER_MCP_CONFIG_VERSION, COMPUTER_MCP_VERSION,
        CONTROL_INPUT_VERSION, ControlEvent, HostFrame, MIN_CHANNEL_VERSION,
        PROCESS_CWD_WAIT_VERSION, PROCESS_PEEK_VERSION, REMOVE_EMPTY_BOT_DIR_VERSION,
        SCREEN_GEOMETRY_VERSION, WRITE_WORKING_DIR_VERSION, WireAction,
    };

    fn action(secret_files: Vec<(String, String)>) -> HostFrame {
        HostFrame::Action {
            working_dir_fallback: false,
            id: 4,
            bot: "bot-1".to_owned(),
            action: WireAction::Shell {
                command: "cat \"$KEY_FILE\"".to_owned(),
            },
            working_dir: None,
            access: neha_computer::channel::AccessFrame::default(),
            env: vec![("TOKEN".to_owned(), "value".to_owned())],
            secret_files,
            traceparent: None,
            screen_generation: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        }
    }

    #[test]
    fn a_version_twelve_computer_gets_cancel() {
        assert!(
            cancel_reaches(CANCEL_VERSION),
            "version 12 introduced Cancel, so a version 12 Computer must receive it"
        );
        assert!(
            cancel_reaches(CANCEL_VERSION + 1),
            "a newer accepted version still receives Cancel"
        );
        assert!(
            !cancel_reaches(CANCEL_VERSION - 1),
            "a Computer older than the version that introduced Cancel never gets it"
        );
    }

    #[test]
    fn a_v19_computer_gets_no_text_or_horizontal_wheel_axis() {
        assert!(
            supported_channel_version(19),
            "the rolling-upgrade window still accepts a v19 daemon: {MIN_CHANNEL_VERSION}..={CHANNEL_VERSION}"
        );
        assert!(supported_channel_version(CONTROL_INPUT_VERSION - 1));

        // A v19 greeting that claims the newer input capabilities is clamped,
        // so the recorded link never advertises what its channel cannot decode.
        let old = screen_declaration(
            CONTROL_INPUT_VERSION - 1,
            Some(true),
            true,
            true,
            true,
            true,
            true,
            true,
            false,
            Some(neha_computer::channel::PlatformOs::Linux),
            vec![],
        );
        assert!(old.local_viewing && old.local_control);
        assert!(!old.supports_text_input);
        assert!(!old.supports_horizontal_wheel);
        assert!(!old.supports_app_scroll_target);
        let current = screen_declaration(
            CONTROL_INPUT_VERSION,
            Some(true),
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            Some(neha_computer::channel::PlatformOs::Linux),
            vec![],
        );
        assert!(current.supports_text_input);
        assert!(current.supports_horizontal_wheel);
        assert!(current.supports_app_scroll_target);

        let mut text = HostFrame::Control {
            session: "s".to_owned(),
            bot: "b".to_owned(),
            event: ControlEvent::Text {
                text: "secret".to_owned(),
            },
        };
        assert_eq!(
            guard_control_frame_for_version(&mut text, CONTROL_INPUT_VERSION - 1),
            ControlGate::RefuseText,
            "older daemons never receive a text event"
        );
        assert_eq!(
            guard_control_frame_for_version(&mut text, CONTROL_INPUT_VERSION),
            ControlGate::Send,
            "a v20 daemon accepts text"
        );

        let mut wheel = HostFrame::Control {
            session: "s".to_owned(),
            bot: "b".to_owned(),
            event: ControlEvent::Wheel { delta: 5, dx: 3 },
        };
        assert_eq!(
            guard_control_frame_for_version(&mut wheel, CONTROL_INPUT_VERSION - 1),
            ControlGate::Send
        );
        let HostFrame::Control {
            event: ControlEvent::Wheel { delta, dx },
            ..
        } = &wheel
        else {
            panic!("the frame stayed a wheel");
        };
        assert_eq!((*delta, *dx), (5, 0), "the horizontal axis is zeroed");
        let serialized = serde_json::to_value(&wheel).unwrap();
        assert!(
            serialized["event"].get("dx").is_none(),
            "the old daemon never sees the dx field: {serialized}"
        );

        let mut horizontal_only = HostFrame::Control {
            session: "s".to_owned(),
            bot: "b".to_owned(),
            event: ControlEvent::Wheel { delta: 0, dx: 4 },
        };
        assert_eq!(
            guard_control_frame_for_version(&mut horizontal_only, CONTROL_INPUT_VERSION - 1),
            ControlGate::Drop,
            "a horizontal-only wheel has nothing the old daemon can take"
        );
        let mut current_wheel = HostFrame::Control {
            session: "s".to_owned(),
            bot: "b".to_owned(),
            event: ControlEvent::Wheel { delta: 0, dx: 4 },
        };
        assert_eq!(
            guard_control_frame_for_version(&mut current_wheel, CONTROL_INPUT_VERSION),
            ControlGate::Send,
            "a v20 daemon keeps the horizontal wheel"
        );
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

    #[test]
    fn a_version_twenty_computer_gets_no_screen_geometry() {
        for geometry in [
            HostFrame::ScreenGeometry {
                geometry: ScreenGeometry::Hd,
            },
            HostFrame::SetScreenGeometry {
                id: 1,
                geometry: ScreenGeometry::Hd,
            },
        ] {
            assert!(
                screen_geometry_reaches(SCREEN_GEOMETRY_VERSION, &geometry),
                "version 21 introduced the screen size frames"
            );
            assert!(
                !screen_geometry_reaches(SCREEN_GEOMETRY_VERSION - 1, &geometry),
                "a version 20 Computer never receives a frame it cannot decode"
            );
        }
        assert!(
            screen_geometry_reaches(SCREEN_GEOMETRY_VERSION - 1, &HostFrame::Ping),
            "the gate drops only the resolution frame"
        );
        assert!(
            version_accepts_recorded_geometry(SCREEN_GEOMETRY_VERSION - 1, None)
                && version_accepts_recorded_geometry(
                    SCREEN_GEOMETRY_VERSION - 1,
                    Some(ScreenGeometry::Standard)
                ),
            "a version 20 Worker connects for an unset or standard size"
        );
        assert!(
            !version_accepts_recorded_geometry(
                SCREEN_GEOMETRY_VERSION - 1,
                Some(ScreenGeometry::Hd)
            ),
            "a version 20 Worker is refused while the Computer is recorded HD"
        );
        assert!(version_accepts_recorded_geometry(
            SCREEN_GEOMETRY_VERSION,
            Some(ScreenGeometry::Hd)
        ));
    }

    #[test]
    fn a_version_twenty_two_computer_never_receives_a_mcp_frame() {
        let list = HostFrame::McpList {
            id: 1,
            server: "chrome-devtools".to_owned(),
        };
        let call = HostFrame::McpCall {
            id: 2,
            bot: "bot-1".to_owned(),
            server: "chrome-devtools".to_owned(),
            tool: "take_screenshot".to_owned(),
            arguments: serde_json::json!({}),
        };
        assert_eq!(COMPUTER_MCP_VERSION, 23);
        assert_eq!(COMPUTER_MCP_CONFIG_VERSION, 27);
        assert_eq!(CHANNEL_VERSION, 27);
        assert!(mcp_frame_reaches(COMPUTER_MCP_VERSION, &list));
        assert!(mcp_frame_reaches(COMPUTER_MCP_VERSION, &call));
        assert!(!mcp_frame_reaches(COMPUTER_MCP_VERSION - 1, &list));
        assert!(!mcp_frame_reaches(COMPUTER_MCP_VERSION - 1, &call));
        // Every existing frame keeps reaching an older Computer.
        assert!(mcp_frame_reaches(MIN_CHANNEL_VERSION, &HostFrame::Ping));
        assert!(mcp_frame_reaches(
            MIN_CHANNEL_VERSION,
            &HostFrame::Cancel { id: 3 }
        ));
        assert!(supported_channel_version(COMPUTER_MCP_VERSION));
        assert!(!supported_channel_version(CHANNEL_VERSION + 1));

        // The v27 configuration frames reach no v26 Computer: that daemon
        // would close its channel on the unknown frame.
        let get = HostFrame::McpConfigGet { id: 4 };
        let set = HostFrame::McpConfigSet {
            id: 5,
            servers: Vec::new(),
        };
        assert!(mcp_frame_reaches(COMPUTER_MCP_CONFIG_VERSION, &get));
        assert!(mcp_frame_reaches(COMPUTER_MCP_CONFIG_VERSION, &set));
        assert!(!mcp_frame_reaches(COMPUTER_MCP_CONFIG_VERSION - 1, &get));
        assert!(!mcp_frame_reaches(COMPUTER_MCP_CONFIG_VERSION - 1, &set));
        assert!(mcp_frame_reaches(CHANNEL_VERSION, &get));
    }

    #[test]
    fn a_remove_empty_bot_dir_notice_reaches_only_version_27_and_newer() {
        let remove = HostFrame::RemoveEmptyBotDir {
            workspace_dir: "bot-1".to_owned(),
        };
        assert!(!remove_empty_bot_dir_reaches(
            REMOVE_EMPTY_BOT_DIR_VERSION - 1,
            &remove
        ));
        assert!(remove_empty_bot_dir_reaches(
            REMOVE_EMPTY_BOT_DIR_VERSION,
            &remove
        ));
        assert!(remove_empty_bot_dir_reaches(18, &HostFrame::Ping));
    }

    #[test]
    fn a_version_twelve_computer_gets_no_secret_files() {
        let mut frame = action(vec![(
            "KEY_FILE".to_owned(),
            "-----BEGIN OPENSSH PRIVATE KEY-----\n".to_owned(),
        )]);
        strip_unsupported_secret_files(&mut frame, SECRET_FILES_VERSION - 1);
        let HostFrame::Action {
            env, secret_files, ..
        } = &frame
        else {
            panic!("the frame stayed an action");
        };
        assert!(
            secret_files.is_empty(),
            "a version 12 Computer receives no secret file"
        );
        assert_eq!(
            env,
            &vec![("TOKEN".to_owned(), "value".to_owned())],
            "the single-line environment still arrives"
        );
    }

    #[test]
    fn a_current_computer_keeps_its_secret_files() {
        let files = vec![("KEY_FILE".to_owned(), "contents\n".to_owned())];
        let mut frame = action(files.clone());
        strip_unsupported_secret_files(&mut frame, SECRET_FILES_VERSION);
        let HostFrame::Action { secret_files, .. } = &frame else {
            panic!("the frame stayed an action");
        };
        assert_eq!(secret_files, &files);
    }

    #[test]
    fn a_v16_wire_guard_refuses_cwd_and_wait_for_exit_and_clamps_plain_read() {
        let mut start = HostFrame::ProcessStart {
            working_dir_fallback: false,
            id: 7,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            command: "pwd".to_owned(),
            pty: false,
            working_dir: None,
            cwd: Some("sub".to_owned()),
            access: neha_computer::channel::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms: 1_000,
            background: false,
            owner_key: None,
            label: None,
            notify_on_exit: false,
            watch_idle_secs: None,
            watch_max_secs: None,
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        };
        let refused = guard_process_frame_for_version(&mut start, PROCESS_CWD_WAIT_VERSION - 1);
        assert!(matches!(refused, Some((7, ref msg)) if msg.contains("cwd")));
        assert!(guard_process_frame_for_version(&mut start, PROCESS_CWD_WAIT_VERSION).is_none());

        let mut wait_read = HostFrame::ProcessRead {
            id: 8,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            session: "s1".to_owned(),
            stdout_cursor: 0,
            stderr_cursor: 0,
            wait_ms: 120_000,
            wait_for_exit: true,
            owner_key: None,
            view: neha_computer::channel::ProcessReadView::Stream,
            watch_idle_secs: None,
        };
        let refused = guard_process_frame_for_version(&mut wait_read, PROCESS_CWD_WAIT_VERSION - 1);
        assert!(matches!(refused, Some((8, ref msg)) if msg.contains("wait_for_exit")));
        assert!(
            guard_process_frame_for_version(&mut wait_read, PROCESS_CWD_WAIT_VERSION).is_none()
        );

        let mut plain_read = HostFrame::ProcessRead {
            id: 9,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            session: "s1".to_owned(),
            stdout_cursor: 0,
            stderr_cursor: 0,
            wait_ms: 180_000,
            wait_for_exit: false,
            owner_key: None,
            view: neha_computer::channel::ProcessReadView::Stream,
            watch_idle_secs: None,
        };
        assert!(
            guard_process_frame_for_version(&mut plain_read, PROCESS_CWD_WAIT_VERSION - 1)
                .is_none()
        );
        let HostFrame::ProcessRead { wait_ms, .. } = plain_read else {
            panic!("expected ProcessRead");
        };
        assert_eq!(wait_ms, crate::remote::LEGACY_PROCESS_READ_WAIT_MS);
    }

    #[test]
    fn a_v17_wire_guard_refuses_background_screen_and_watch_but_v18_accepts_them() {
        let v17 = PROCESS_BACKGROUND_VERSION - 1;
        let mut start = HostFrame::ProcessStart {
            working_dir_fallback: false,
            id: 1,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            command: "pwd".to_owned(),
            pty: false,
            working_dir: None,
            cwd: None,
            access: neha_computer::channel::AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            wait_ms: 1_000,
            background: true,
            owner_key: Some("owner".to_owned()),
            label: Some("dev server".to_owned()),
            notify_on_exit: true,
            watch_idle_secs: Some(30),
            watch_max_secs: Some(600),
            max_ttl_secs: None,
            unwatched_idle_ttl_secs: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        };
        assert!(
            guard_process_frame_for_version(&mut start, v17)
                .is_some_and(|(_, reason)| reason.contains("background")),
            "a v17 Computer refuses a background start"
        );
        assert!(guard_process_frame_for_version(&mut start, PROCESS_BACKGROUND_VERSION).is_none());

        let mut screen = HostFrame::ProcessRead {
            id: 2,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            session: "s1".to_owned(),
            stdout_cursor: 0,
            stderr_cursor: 0,
            wait_ms: 0,
            wait_for_exit: false,
            owner_key: None,
            view: neha_computer::channel::ProcessReadView::Screen,
            watch_idle_secs: None,
        };
        assert!(guard_process_frame_for_version(&mut screen, v17).is_some());
        assert!(guard_process_frame_for_version(&mut screen, PROCESS_BACKGROUND_VERSION).is_none());
        let mut peek = HostFrame::ProcessPeek {
            id: 4,
            bot: "b1".to_owned(),
            session: "s1".to_owned(),
            owner_key: "owner".to_owned(),
            view: neha_computer::channel::ProcessReadView::Screen,
        };
        assert!(
            guard_process_frame_for_version(&mut peek, v17)
                .is_some_and(|(_, reason)| reason.contains("inspect")),
            "a v17 Computer refuses the cursor-free inspect"
        );
        assert!(guard_process_frame_for_version(&mut peek, PROCESS_PEEK_VERSION).is_none());
        let mut watch = HostFrame::ProcessWrite {
            id: 3,
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
            session: "s1".to_owned(),
            input: Some("q".to_owned()),
            signal: None,
            owner_key: None,
            watch_idle_secs: Some(30),
        };
        assert!(guard_process_frame_for_version(&mut watch, v17).is_some());
        assert!(guard_process_frame_for_version(&mut watch, PROCESS_BACKGROUND_VERSION).is_none());

        // A stop scope has no request to refuse, so an older Computer must
        // simply never receive it, while a current one does.
        let stop_scope = HostFrame::ProcessStopScope {
            bot: "b1".to_owned(),
            owner_key: None,
            session: None,
        };
        assert!(!process_frame_reaches(v17, &stop_scope));
        assert!(process_frame_reaches(
            PROCESS_BACKGROUND_VERSION,
            &stop_scope
        ));
        let run_end = HostFrame::ProcessStopRun {
            bot: "b1".to_owned(),
            run: "r1".to_owned(),
        };
        assert!(process_frame_reaches(v17, &run_end));
    }

    #[test]
    fn the_supported_channel_window_includes_v18_through_v27() {
        assert_eq!(MIN_CHANNEL_VERSION, 18);
        assert_eq!(CHANNEL_VERSION, 27);
        assert!(supported_channel_version(MIN_CHANNEL_VERSION));
        assert!(supported_channel_version(CHANNEL_VERSION));
        assert!(!supported_channel_version(MIN_CHANNEL_VERSION - 1));
        assert!(!supported_channel_version(CHANNEL_VERSION + 1));
    }

    #[test]
    fn a_permission_request_frame_reaches_only_version_22_and_newer() {
        let request = HostFrame::PermissionRequest {
            id: 1,
            permission: "accessibility".to_owned(),
            open_settings: false,
        };
        assert!(!permission_request_reaches(21, &request));
        assert!(permission_request_reaches(22, &request));
        assert!(permission_request_reaches(18, &HostFrame::Ping));
    }

    fn write(path: &str, working_dir: Option<&str>, fallback: bool) -> HostFrame {
        HostFrame::Write {
            id: 9,
            bot: "bot-1".to_owned(),
            path: path.to_owned(),
            bytes: String::new(),
            working_dir: working_dir.map(ToOwned::to_owned),
            working_dir_fallback: fallback,
            access: neha_computer::channel::AccessFrame::default(),

            bot_folder: None,

            workspace: None,
        }
    }

    #[test]
    fn a_write_working_directory_is_refused_or_stripped_for_older_computers() {
        let old = WRITE_WORKING_DIR_VERSION - 1;
        let posix = neha::folder::PathStyle::Posix;
        let windows = neha::folder::PathStyle::Windows;

        // A relative File write needs the Run's working directory; an older
        // daemon would silently resolve it in the Bot's folder, so the writer
        // refuses the request before serialization.
        let mut relative = write("out/report.bin", Some("/data/work"), true);
        let refusal = guard_write_frame_for_version(&mut relative, old, posix)
            .expect("a relative write with a working directory is refused");
        assert_eq!(refusal.0, 9);
        assert!(refusal.1.contains("channel version"), "{}", refusal.1);
        assert!(refusal.1.contains("21"), "{}", refusal.1);
        assert!(
            refusal.1.contains("update the Local Computer daemon"),
            "{}",
            refusal.1
        );
        assert!(matches!(
            &relative,
            HostFrame::Write { working_dir, .. } if working_dir.is_some()
        ));

        // A v21 Computer receives the working directory and its fallback
        // marker unchanged.
        let mut current = write("out/report.bin", Some("/data/work"), true);
        assert!(
            guard_write_frame_for_version(&mut current, WRITE_WORKING_DIR_VERSION, posix).is_none()
        );
        assert!(matches!(
            current,
            HostFrame::Write {
                working_dir: Some(ref dir),
                working_dir_fallback: true,
                ..
            } if dir == "/data/work"
        ));

        // An existing Write to the Bot's folder carries no new fields and
        // reaches an older Computer unchanged.
        let mut bot_folder = write("out/report.bin", None, false);
        assert!(guard_write_frame_for_version(&mut bot_folder, old, posix).is_none());
        assert!(matches!(
            bot_folder,
            HostFrame::Write {
                working_dir: None,
                working_dir_fallback: false,
                ..
            }
        ));

        // An absolute path resolves the same way without the working
        // directory, so the older frame is safe once the new fields are
        // stripped.
        let mut absolute = write("/tmp/report.bin", Some("/data/work"), true);
        assert!(guard_write_frame_for_version(&mut absolute, old, posix).is_none());
        assert!(matches!(
            absolute,
            HostFrame::Write {
                working_dir: None,
                working_dir_fallback: false,
                ..
            }
        ));

        // The target's own path style decides what counts as absolute: a
        // drive-letter delivery is relative on a POSIX Computer and absolute
        // on a Windows one.
        let mut drive_on_posix = write("C:/out.txt", Some("/data/work"), true);
        assert!(
            guard_write_frame_for_version(&mut drive_on_posix, old, posix).is_some(),
            "a POSIX daemon must not resolve a drive-letter name in the Bot's folder"
        );
        let mut drive_on_windows = write("C:/out.txt", Some("C:/work"), true);
        assert!(
            guard_write_frame_for_version(&mut drive_on_windows, old, windows).is_none(),
            "a drive-letter delivery is absolute on a Windows Computer"
        );
    }

    #[test]
    fn browser_commands_and_horizontal_scrolls_stay_off_older_channels() {
        use neha_computer::channel::{AccessFrame, WireAction};
        use neha_computer::screen_driver::{Pointer, ScreenCommand};

        let action = |wire: WireAction| HostFrame::Action {
            id: 41,
            bot: "bot-1".to_owned(),
            action: wire,
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        };
        let old = neha_computer::channel::BROWSER_CDP_VERSION - 1;
        let navigate = action(WireAction::Screen {
            command: ScreenCommand::BrowserNavigate {
                url: "https://example.com".to_owned(),
            },
        });
        let refused = guard_browser_screen_for_version(&navigate, old)
            .expect("an old daemon cannot receive a browser command");
        assert_eq!(refused.0, 41);
        assert!(
            refused.1.contains(&format!("channel version {old}")),
            "{}",
            refused.1
        );
        assert!(
            refused
                .1
                .contains(&neha_computer::channel::BROWSER_CDP_VERSION.to_string()),
            "{}",
            refused.1
        );
        assert!(guard_browser_screen_for_version(&navigate, CHANNEL_VERSION).is_none());

        let snapshot = action(WireAction::Screen {
            command: ScreenCommand::BrowserSnapshot { query: None },
        });
        assert!(guard_browser_screen_for_version(&snapshot, old).is_some());
        assert!(guard_browser_screen_for_version(&snapshot, CHANNEL_VERSION).is_none());

        let horizontal = action(WireAction::Screen {
            command: ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: 0,
                    dx: 3,
                },
            },
        });
        let refused = guard_browser_screen_for_version(&horizontal, old)
            .expect("an old daemon ignores the horizontal axis");
        assert!(refused.1.contains("scroll horizontally"), "{}", refused.1);
        assert!(guard_browser_screen_for_version(&horizontal, CHANNEL_VERSION).is_none());

        let vertical = action(WireAction::Screen {
            command: ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: -2,
                    dx: 0,
                },
            },
        });
        assert!(guard_browser_screen_for_version(&vertical, old).is_none());

        let old_append = neha_computer::channel::APPEND_FILE_VERSION - 1;
        let append = action(WireAction::AppendFile {
            path: "notes.txt".to_owned(),
            content: "more".to_owned(),
        });
        let refused = guard_append_file_for_version(&append, old_append)
            .expect("an old daemon cannot receive AppendFile");
        assert_eq!(refused.0, 41);
        assert!(
            refused.1.contains(&format!("channel version {old_append}")),
            "{}",
            refused.1
        );
        assert!(guard_append_file_for_version(&append, CHANNEL_VERSION).is_none());
    }
}
