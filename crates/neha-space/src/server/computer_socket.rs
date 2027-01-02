//! Computer control channels, screen attachment, and handshake policy.
//!
//! A Space accepts every Computer channel version in
//! `MIN_CHANNEL_VERSION..=CHANNEL_VERSION` on a working channel. A Local
//! Computer below that window but speaking the maintenance protocol is placed
//! on the permanent `update_only` channel; every other version is refused
//! with a structured rejection or a readable close. A Hosted Worker never
//! enters the maintenance channel.

use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::build_info;
use neha::computer::{
    ComputerUpdateCapability, ComputerUpdateStatus, DesktopPowerState, UpdateUnavailableReason,
};
use neha::error::ErrorCode;
use neha::id::Id;

use crate::computer_link::{self as computer_link, AccessCapabilities};
use crate::screens::control::screen_generation;
use neha_computer::channel::{
    CHANNEL_VERSION, ChannelCapabilities, ChannelMode, DeviceFrame, HelloRejectReason, HostFrame,
    MAINTENANCE_PROTOCOL_MIN_VERSION, MAX_CHANNEL_FRAME_BYTES, MAX_SCREEN_FRAME_BYTES,
    MIN_CHANNEL_VERSION,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::Instrument as _;
use zeroize::{Zeroize, Zeroizing};

use super::proxy::computer_origin;
use super::{AcceptedSocket, ApiError, SpaceServer, bearer, computer_is_recorded, identity_error};

/// How often the Space pings a Computer's channel.
const COMPUTER_PING: Duration = Duration::from_secs(15);
/// How long a Computer may stay silent before the channel is dropped.
const COMPUTER_IDLE: Duration = Duration::from_secs(60);
/// How long an on-demand liveness probe waits for a Pong or any frame after an
/// in-flight request timed out before treating the channel as half-open dead.
const COMPUTER_LIVENESS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// The most off-queue background exit tasks one Computer channel may run.
const MAX_OFF_QUEUE_EXIT_TASKS: usize = 16;

/// Spawns one off-queue background exit task within the channel's bound,
/// reaping finished handles first so completed tasks never hold a slot.
fn spawn_off_queue_exit<F>(off_queue_exits: &mut tokio::task::JoinSet<()>, task: F) -> bool
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    while off_queue_exits.try_join_next().is_some() {}
    if off_queue_exits.len() >= MAX_OFF_QUEUE_EXIT_TASKS {
        return false;
    }
    off_queue_exits.spawn(task);
    true
}

/// Waits for the channel's off-queue background exit tasks within the
/// disconnect deadline, aborting and joining any that outlive it.
async fn drain_off_queue_exits(
    off_queue_exits: &mut tokio::task::JoinSet<()>,
    deadline: tokio::time::Instant,
    computer: Id,
) {
    while off_queue_exits.try_join_next().is_some() {}
    if off_queue_exits.is_empty() {
        return;
    }
    if tokio::time::timeout_at(deadline, async {
        while off_queue_exits.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.off_queue_timeout",
            computer = %computer,
            "a Computer's off-queue exit tasks did not drain before the channel ended"
        );
        off_queue_exits.abort_all();
        while off_queue_exits.join_next().await.is_some() {}
    }
}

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

/// Computers whose next greeting fails the check their link's publication
/// is gated on, keyed by Computer id, for tests.
#[cfg(any(test, feature = "test-support"))]
static REFUSED_FINAL_CHECKS: std::sync::LazyLock<Mutex<std::collections::HashSet<Id>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Makes the next connection of one Computer fail the check its link's
/// publication is gated on, after the greeting itself passed; returns
/// nothing. A test uses it to show that such a connection takes nothing from
/// the one it found.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn refuse_next_final_check_for_test(computer: Id) {
    REFUSED_FINAL_CHECKS
        .lock()
        .expect("refused final checks lock")
        .insert(computer);
}

/// Whether one Computer's greeting fails the publication check for a test.
#[cfg(any(test, feature = "test-support"))]
fn final_check_refused_for_test(computer: Id) -> bool {
    REFUSED_FINAL_CHECKS
        .lock()
        .expect("refused final checks lock")
        .remove(&computer)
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
                    let _ = control_tx.send(crate::screens::ScreenEvent::PictureClosed);
                    break;
                }
                Some(Err(_)) => {
                    let _ = control_tx.send(crate::screens::ScreenEvent::PictureClosed);
                    break;
                }
                Some(Ok(_)) => {}
            },
            bytes = from_viewer.recv() => match bytes {
                Some(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        let _ = control_tx.send(crate::screens::ScreenEvent::PictureClosed);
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

/// The verified Account behind one Computer channel.
///
/// Resolved once while the channel's final authentication check holds the
/// revocation gate: the Computer's recorded owner and that owner's immutable
/// delegated subject (`None` when this Space's authority checks no delegated
/// Membership). Every later check compares the recorded owner and asks the
/// authority about the subject alone, instead of re-reading `account_identities`
/// on every frame and heartbeat.
#[derive(Clone)]
struct ChannelOwner {
    owner: Id,
    subject: Option<String>,
}

impl ChannelOwner {
    /// Returns whether the same Account still owns the Computer and belongs
    /// to this Space.
    async fn is_active(&self, server: &SpaceServer, computer: Id) -> bool {
        if recorded_computer_owner(server, computer) != Some(self.owner) {
            return false;
        }
        if !server.authority.requires_delegated_subject() {
            return true;
        }
        let Some(subject) = self.subject.as_deref() else {
            return false;
        };
        server
            .authority
            .member_active(&server.space_id, subject)
            .await
            .unwrap_or(false)
    }
}

fn unauthorized_computer() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "a Computer token is required",
    )
}

/// How the Space should treat a Computer whose Hello declared a channel
/// version range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandshakeRoute {
    /// Both ends share a working channel version (the highest version in the
    /// overlap).
    Full { negotiated: u32 },
    /// The Computer is below the working window but speaks the permanent
    /// `update_only` maintenance protocol.
    UpdateOnly { negotiated: u32 },
    /// The Computer is too old even for maintenance.
    TooOld,
    /// Even the Computer's oldest supported version is newer than this Space.
    SpaceOutdated,
}

/// Picks the handshake route for one Computer channel version range.
///
/// A Computer without `min_version` passes `client_min == client_max`. When
/// the Computer's `client_min..=client_max` overlaps `min_channel_version..=CHANNEL_VERSION`,
/// both ends negotiate the highest version in that overlap in one round trip.
fn handshake_route(client_min: u32, client_max: u32, min_channel_version: u32) -> HandshakeRoute {
    if client_min > CHANNEL_VERSION {
        HandshakeRoute::SpaceOutdated
    } else if client_max >= min_channel_version {
        HandshakeRoute::Full {
            negotiated: client_max.min(CHANNEL_VERSION),
        }
    } else if client_max >= MAINTENANCE_PROTOCOL_MIN_VERSION {
        HandshakeRoute::UpdateOnly {
            negotiated: client_max,
        }
    } else {
        HandshakeRoute::TooOld
    }
}

/// Applies the Hosted Worker rules to a handshake route.
///
/// A Hosted Worker never enters `update_only` and does not negotiate down from
/// a newer channel: its Supervisor replaces its container to match the Space.
fn handshake_route_for(
    client_min: u32,
    client_max: u32,
    min_channel_version: u32,
    hosted: bool,
) -> HandshakeRoute {
    let effective_min = if hosted { client_max } else { client_min };
    let route = handshake_route(effective_min, client_max, min_channel_version);
    if hosted && matches!(route, HandshakeRoute::UpdateOnly { .. }) {
        HandshakeRoute::TooOld
    } else {
        route
    }
}

/// The Welcome frame one Computer receives for its negotiated version.
///
/// A Computer speaking a channel older than
/// [`METADATA_HANDSHAKE_MIN_VERSION`] gets the bare `{"type":"welcome"}` those
/// daemons already expect; every newer Computer gets the Space metadata, the
/// negotiated channel version, the channel mode, and the Space's capabilities.
fn welcome_frame(negotiated_version: u32, mode: ChannelMode) -> HostFrame {
    if negotiated_version < METADATA_HANDSHAKE_MIN_VERSION {
        HostFrame::Welcome {
            mode: None,
            space_version: None,
            space_build_id: None,
            space_channel_version: None,
            min_channel_version: None,
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        }
    } else {
        HostFrame::Welcome {
            mode: Some(mode),
            space_version: Some(build_info::APP_VERSION.to_owned()),
            space_build_id: build_info::build_id().map(str::to_owned),
            space_channel_version: Some(CHANNEL_VERSION),
            min_channel_version: Some(MIN_CHANNEL_VERSION),
            negotiated_channel_version: Some(negotiated_version),
            capabilities: ChannelCapabilities::space_advertised(),
        }
    }
}

/// The structured refusal sent to a Computer that decodes
/// [`METADATA_HANDSHAKE_MIN_VERSION`]'s frames.
fn hello_rejected_frame(reason: HelloRejectReason) -> HostFrame {
    HostFrame::HelloRejected {
        reason,
        space_version: build_info::APP_VERSION.to_owned(),
        space_channel_version: CHANNEL_VERSION,
        min_channel_version: MIN_CHANNEL_VERSION,
    }
}

/// The readable close reason for a Computer speaking a channel older than
/// this Space accepts.
const COMPUTER_VERSION_CLOSE_REASON: &str =
    "this Computer's Neha is too old for this Space; update Neha on this computer, then reconnect";

/// The readable close reason for a Computer speaking a channel newer than
/// this Space accepts.
const SPACE_OUTDATED_CLOSE_REASON: &str =
    "this Computer's Neha is newer than this Space; update this Space, then reconnect";

/// The oldest channel version that decodes the `Welcome` metadata and the
/// `HelloRejected` refusal.
///
/// This is a fact of the wire format, not of which version this Space can
/// update remotely: the maintenance baseline moves with the update protocol,
/// while a version 28 daemon keeps decoding these frames forever.
const METADATA_HANDSHAKE_MIN_VERSION: u32 = 28;

/// The readable close reason when a maintenance connection meets a live
/// working channel for the same Computer.
const MAINTENANCE_BUSY_CLOSE_REASON: &str =
    "this Computer already has a working channel on this Space";

/// The WebSocket close code for a policy refusal.
const CLOSE_POLICY: u16 = 1008;

/// A WebSocket close frame carrying a policy refusal and a readable reason.
fn policy_close(reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CLOSE_POLICY,
        reason: reason.into(),
    }))
}

/// Chooses the readable close reason for an unsupported version.
fn version_close_frame(route: HandshakeRoute) -> Message {
    match route {
        HandshakeRoute::SpaceOutdated => policy_close(SPACE_OUTDATED_CLOSE_REASON),
        _ => policy_close(COMPUTER_VERSION_CLOSE_REASON),
    }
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

/// Records one stage of a Computer's remote update.
///
/// A detail the daemon reports is bounded before it reaches a view: it is
/// shown to the owner verbatim, and a daemon must not be able to push an
/// unbounded string through the channel into every open view.
fn apply_update_progress(
    server: &super::SpaceServer,
    computer: Id,
    request_id: String,
    stage: neha::computer::UpdateStage,
    progress_pct: Option<u8>,
    message: Option<String>,
) {
    let progress = neha::computer::ComputerUpdateProgress {
        stage,
        progress_pct,
        message: message
            .map(|message| crate::computer_link::truncate_utf8_bytes(&message, 512).to_owned()),
    };
    server
        .links
        .report_update_progress(computer, &request_id, progress);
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
                command: neha::computer::ScreenCommand::TypeSecret { .. }
                    | neha::computer::ScreenCommand::AppTypeSecret { .. }
                    | neha::computer::ScreenCommand::BrowserAct {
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
                    neha::computer::ScreenCommand::TypeSecret { text }
                    | neha::computer::ScreenCommand::AppTypeSecret { text, .. }
                    | neha::computer::ScreenCommand::BrowserAct {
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

/// Whether a live connection should ask the daemon to re-probe its desktop
/// permissions on each heartbeat.
///
/// A Windows daemon can start with a locked desktop and report an empty
/// permission list while its app driver is present; the driver flag keeps
/// that connection polling so unlocking restores readiness without a
/// reconnect.
fn permission_refresh_due(screen: &computer_link::ScreenDeclaration) -> bool {
    !screen.permissions.is_empty() || screen.has_app_driver
}

/// Whether a greeting's machine has an application-control driver.
///
/// A current daemon names its driver explicitly: `Some(None)` means neither
/// `dsh-cua` nor `agent-desktop` is usable. A legacy daemon omits the field
/// and only says whether it supports app control; for that protocol the
/// support flag is the readiness proxy.
fn greeting_has_app_driver(
    driver: Option<neha::computer::AppControlDriver>,
    supports_app_control: bool,
) -> bool {
    match driver {
        Some(driver) => !driver.is_none(),
        None => supports_app_control,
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

/// One Computer's decoded Hello with its derived access and screen facts.
struct Greeting {
    version: u32,
    min_version: Option<u32>,
    named: String,
    sandbox: bool,
    access: AccessCapabilities,
    origin: Option<String>,
    read_isolation: Option<Box<neha_computer::channel::ReadIsolationReport>>,
    screen: computer_link::ScreenDeclaration,
    connection: Option<String>,
    workspace: String,
    mcp_servers: Vec<neha_computer::channel::McpServerInfo>,
    mcp_error: Option<String>,
    office_python: Option<String>,
    app_version: Option<String>,
    build_id: Option<String>,
    target_triple: Option<String>,
    update_capability: Option<ComputerUpdateCapability>,
    capabilities: Vec<String>,
    max_background_processes: Option<usize>,
    max_background_processes_pinned: Option<bool>,
    desktop_auto_install: Option<bool>,
    desktop_power: Option<DesktopPowerState>,
}

/// Verifies under the revocation gate that a token still authorizes one
/// Computer and that its owner is active.
///
/// Returns the verified owner the channel holds for its lifetime, or `None`
/// when the handshake must be refused.
async fn still_authorized(server: &SpaceServer, computer: Id, token: &str) -> Option<ChannelOwner> {
    if server.identity.authenticate_computer(token).await.ok()? != Some(computer) {
        return None;
    }
    let owner = recorded_computer_owner(server, computer)?;
    let subject = if server.authority.requires_delegated_subject() {
        server.identity.delegated_subject(owner).await.ok()?
    } else {
        None
    };
    let owner = ChannelOwner { owner, subject };
    if !owner.is_active(server, computer).await {
        return None;
    }
    #[cfg(any(test, feature = "test-support"))]
    if final_check_refused_for_test(computer) {
        return None;
    }
    Some(owner)
}

/// The update capability recorded with a refusal.
fn refusal_capability(
    version: u32,
    reported: Option<ComputerUpdateCapability>,
) -> Option<ComputerUpdateCapability> {
    Some(if version < MAINTENANCE_PROTOCOL_MIN_VERSION {
        ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::LegacyDaemon,
        }
    } else {
        reported.unwrap_or(ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::LegacyDaemon,
        })
    })
}

/// Spawns the one owner push for a Local Computer blocked on an update.
///
/// The caller must have dropped the revocation gate first, so the push never
/// holds registration still.
fn spawn_update_notice(
    server: &Arc<SpaceServer>,
    computer: Id,
    target_version: String,
    target_build_id: Option<String>,
) {
    let Some(owner) = recorded_computer_owner(server, computer) else {
        server
            .links
            .release_update_notice(computer, &target_version, target_build_id.as_deref());
        return;
    };
    let name = server
        .state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).map(|view| view.name.clone()))
        .unwrap_or_default();
    let server = Arc::clone(server);
    tokio::spawn(async move {
        let delivered = server
            .notify_computer_update(
                owner,
                computer,
                &name,
                &target_version,
                target_build_id.as_deref(),
            )
            .await;
        if !delivered {
            server.links.release_update_notice(
                computer,
                &target_version,
                target_build_id.as_deref(),
            );
        }
    });
}

/// Refuses one Computer's unsupported channel version and closes its socket.
///
/// Only a Local Computer records the refusal, under the revocation gate and
/// after a second authentication; a Hosted Worker is rejected without
/// leaving any update state behind.
#[allow(clippy::too_many_arguments)]
async fn reject_computer_version(
    socket: &mut WebSocket,
    server: &Arc<SpaceServer>,
    computer: Id,
    token: &str,
    local: bool,
    route: HandshakeRoute,
    version: u32,
    metadata: &computer_link::HelloMetadata,
) {
    let reason = match route {
        HandshakeRoute::SpaceOutdated => HelloRejectReason::SpaceOutdated,
        _ => HelloRejectReason::VersionMismatch,
    };
    let guidance = match route {
        HandshakeRoute::SpaceOutdated => "this Computer requires a newer Space",
        _ => "this Computer's channel version is not supported by this Space",
    };
    eprintln!(
        "neha: this Computer speaks channel version {version}, but this Space speaks {CHANNEL_VERSION}; {guidance}, so update the Computer (or the Space), then reconnect it"
    );
    tracing::warn!(
        target: "neha::computer",
        event = "computer.reject",
        computer_id = %computer,
        version,
        reason = match reason {
            HelloRejectReason::VersionMismatch => "version_mismatch",
            HelloRejectReason::SpaceOutdated => "space_outdated",
        },
        "{guidance}"
    );
    if local {
        let revoking = server.links.lock_revocations().await;
        if still_authorized(server, computer, token).await.is_none() {
            return;
        }
        let rejection = match route {
            HandshakeRoute::SpaceOutdated => computer_link::ComputerRejection {
                status: ComputerUpdateStatus::SpaceOutdated,
                channel_version: version,
                app_version: metadata.app_version.clone(),
                build_id: metadata.build_id.clone(),
                update_capability: metadata.update_capability.clone(),
            },
            _ => computer_link::ComputerRejection {
                status: ComputerUpdateStatus::UpdateRequired,
                channel_version: version,
                app_version: metadata.app_version.clone(),
                build_id: metadata.build_id.clone(),
                update_capability: refusal_capability(version, metadata.update_capability.clone()),
            },
        };
        server.links.record_rejection(computer, rejection);
        let notice = server.links.claim_update_notice(computer);
        drop(revoking);
        if let Some((target_version, target_build_id)) = notice {
            spawn_update_notice(server, computer, target_version, target_build_id);
        }
    }
    if version >= METADATA_HANDSHAKE_MIN_VERSION {
        let rejected = hello_rejected_frame(reason);
        let text = serde_json::to_string(&rejected).expect("a refusal frame serializes");
        let _ = socket.send(Message::Text(text.into())).await;
    }
    let _ = socket.send(version_close_frame(route)).await;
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
        received = tokio::time::timeout(server.links.hello_timeout(), socket.recv()) => {
            match received {
                Ok(Some(Ok(Message::Text(text)))) => {
                    match serde_json::from_str::<DeviceFrame>(text.as_str()) {
                        Ok(DeviceFrame::Hello {
                            version,
                            min_version,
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
                            app_version,
                            build_id,
                            target_triple,
                            update_capability,
                            capabilities,
                            max_background_processes,
                            max_background_processes_pinned,
                            desktop_auto_install,
                            desktop_power,
                        }) => Some(Greeting {
                            version,
                            min_version,
                            named,
                            sandbox,
                            access: hello_access(
                                sandbox,
                                supports_grants,
                                supports_full_access,
                                supports_cwd,
                                path_style,
                            ),
                            origin,
                            read_isolation,
                            screen: screen_declaration(
                                supports_screen,
                                supports_local_viewing,
                                supports_local_control,
                                supports_app_control,
                                greeting_has_app_driver(app_control_driver, supports_app_control),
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
                            app_version,
                            build_id,
                            target_triple,
                            update_capability,
                            capabilities,
                            max_background_processes,
                            max_background_processes_pinned,
                            desktop_auto_install,
                            desktop_power,
                        }),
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
    let Some(hello) = hello else {
        return;
    };
    let Greeting {
        version,
        min_version,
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
        app_version,
        build_id,
        target_triple,
        update_capability,
        capabilities,
        max_background_processes,
        max_background_processes_pinned,
        desktop_auto_install,
        desktop_power,
    } = hello;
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
    let invalid_range = min_version.is_some_and(|min| min > version);
    if named != computer.to_string() || (hosted && !sandbox) || invalid_range {
        let reason = if named != computer.to_string() {
            "name_mismatch"
        } else if invalid_range {
            "invalid_version_range"
        } else {
            "sandbox_not_allowed"
        };
        tracing::warn!(
            target: "neha::computer",
            event = "computer.reject",
            computer_id = %computer,
            version,
            sandbox,
            reason,
            "handshake rejected"
        );
        return;
    }
    let client_min = min_version.unwrap_or(version);
    let metadata = computer_link::HelloMetadata {
        app_version,
        build_id,
        target_triple: local
            .then_some(target_triple)
            .flatten()
            .filter(|triple| !triple.trim().is_empty()),
        update_capability: if local { update_capability } else { None },
        reported_channel_version: Some(version),
        capabilities,
        max_background_processes: max_background_processes.filter(|limit| {
            (neha::computer::MIN_MAX_BACKGROUND_PROCESSES
                ..=neha::computer::MAX_MAX_BACKGROUND_PROCESSES)
                .contains(limit)
        }),
        max_background_processes_pinned,
        desktop_auto_install: local.then_some(desktop_auto_install).flatten(),
        desktop_power: local.then_some(desktop_power).flatten(),
    };
    let mut route = handshake_route_for(client_min, version, MIN_CHANNEL_VERSION, hosted);
    if !local && matches!(route, HandshakeRoute::UpdateOnly { .. }) {
        // Only a Local Computer may use the maintenance channel.
        route = HandshakeRoute::TooOld;
    }
    let negotiated = match route {
        HandshakeRoute::Full { negotiated } | HandshakeRoute::UpdateOnly { negotiated } => {
            negotiated
        }
        HandshakeRoute::TooOld | HandshakeRoute::SpaceOutdated => {
            reject_computer_version(
                &mut socket,
                &server,
                computer,
                &token,
                local,
                route,
                version,
                &metadata,
            )
            .await;
            return;
        }
    };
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
    let Some(channel_owner) = still_authorized(&server, computer, &token).await else {
        // Nothing was switched: a greeting that fails here, as one whose token
        // a revoke deleted after the HTTP check, leaves the previous
        // connection's sessions, windows, and startup rules as they are.
        return;
    };
    if matches!(route, HandshakeRoute::UpdateOnly { .. }) {
        let (frames, outgoing) = mpsc::channel::<HostFrame>(computer_link::FRAME_QUEUE);
        // Queue the maintenance Welcome before publishing the link, so an
        // immediate `ApplyUpdate` dispatch cannot overtake `Welcome` on the
        // wire.
        let welcome = welcome_frame(negotiated, ChannelMode::UpdateOnly);
        frames
            .send(welcome)
            .await
            .expect("the fresh maintenance channel queue accepts its first frame");
        let Some(link) = server
            .links
            .register_maintenance(computer, negotiated, metadata, frames)
        else {
            // A maintenance connection must never evict an active working
            // channel for the same Computer.
            drop(revoking);
            let _ = socket
                .send(policy_close(MAINTENANCE_BUSY_CLOSE_REASON))
                .await;
            return;
        };
        // The Computer is now blocked on an update: push once per target
        // after the revocation gate is released.
        let notice = server.links.claim_update_notice(computer);
        drop(revoking);
        if let Some((target_version, target_build_id)) = notice {
            spawn_update_notice(&server, computer, target_version, target_build_id);
        }
        serve_maintenance(socket, server, computer, link, outgoing, channel_owner).await;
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
        .send(welcome_frame(negotiated, ChannelMode::Full))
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
    let refresh_permissions = permission_refresh_due(&screen);
    // A greeting's workspace is a path the machine reports. Strip Windows'
    // verbatim prefix and refuse anything that cannot be a recorded workspace
    // before the Space shows or pins it.
    let reported_workspace = neha::folder::normalize_recorded_workspace_for(
        workspace.strip_prefix(r"\\?\").unwrap_or(&workspace),
        access.path_style,
    )
    .ok()
    .filter(|workspace| !workspace.trim().is_empty());
    let link = server.links.connect_with_hello(
        computer,
        frames.clone(),
        access,
        origin,
        read_isolation.map(|report| *report),
        screen,
        negotiated,
        Some(generation.clone()),
        metadata,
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
                        let frame_timeout = server.links.frame_timeout();
                        if !server.is_closed() {
                            let _ = tokio::time::timeout(frame_timeout, stopping.recv()).await;
                        }
                        let _ = tokio::time::timeout(
                            frame_timeout,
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
        let channel_owner = channel_owner.clone();
        async move {
            let mut cancelled_mid_send = false;
            let mut stopping = false;
            loop {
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
                        if !channel_owner
                            .is_active(&writer_server, link.computer)
                            .await
                        {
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
                        let deadline = tokio::time::Instant::now() + link.frame_timeout();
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
                        if !channel_owner
                            .is_active(&writer_server, link.computer)
                            .await
                        {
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
                        let _ = tokio::time::timeout(link.frame_timeout(), sink.send(frame)).await;
                        link.mark_writer_stopped();
                    } else {
                        // Nothing is buffered: the revoke may answer before the
                        // courtesy Close is sent.
                        link.mark_writer_stopped();
                        let _ = tokio::time::timeout(link.frame_timeout(), sink.send(frame)).await;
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
    let mut off_queue_exits = tokio::task::JoinSet::new();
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
    let mut probe_deadline: Option<tokio::time::Instant> = None;
    loop {
        // An Account freeze or departure closes the link itself, so the close
        // signal ends this idle loop without a per-tick Membership read.
        if *closing.borrow() || server.is_closed() {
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
            _ = async {
                match probe_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                // An on-demand probe sent after a request timeout received no
                // Pong or other traffic in time: reap the half-open channel.
                break;
            }
            _ = link.liveness_probe_notified() => {
                if probe_deadline.is_none() {
                    let probe_timeout = link
                        .frame_timeout()
                        .min(COMPUTER_LIVENESS_PROBE_TIMEOUT);
                    if frames.try_send(HostFrame::Ping).is_ok() {
                        probe_deadline = Some(tokio::time::Instant::now() + probe_timeout);
                    } else {
                        // A full outbound queue after a request timeout means
                        // the writer is already wedged on a dead peer.
                        break;
                    }
                }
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
            Some(_) = off_queue_exits.join_next(), if !off_queue_exits.is_empty() => {}
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
                probe_deadline = None;
                if !channel_owner.is_active(&server, computer).await {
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
                    Ok(DeviceFrame::Permissions {
                        permissions,
                        desktop_power,
                    }) => {
                        if let Err(error) = crate::screens::control::update_permissions(
                            &server,
                            &link,
                            permissions,
                            desktop_power,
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
                            // bounded off-queue task instead of being dropped;
                            // if all off-queue tasks are busy, the calibration
                            // sweep reconciles without unbounded fan-out.
                            let scope = neha_bot::process_events::EventScope::from_deps(
                                &server.run_deps(),
                            );
                            if spawn_off_queue_exit(&mut off_queue_exits, async move {
                                neha_bot::process_events::apply_exit_off_queue(
                                    scope, computer, ended,
                                )
                                .await;
                            }) {
                                tracing::warn!(
                                    target: "neha::process",
                                    event = "process.event_queue_full",
                                    computer = %computer,
                                    "a Computer's session event queue is full; applying the exit off-queue"
                                );
                            } else {
                                tracing::warn!(
                                    target: "neha::process",
                                    event = "process.event_off_queue_saturated",
                                    computer = %computer,
                                    limit = MAX_OFF_QUEUE_EXIT_TASKS,
                                    "a Computer's off-queue exit tasks are saturated; deferring reconciliation to the calibration sweep"
                                );
                            }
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
                    // The Computer reports how far its remote update has come.
                    // The links own the record: the outcome may arrive on the
                    // replacement channel after the daemon restarts.
                    Ok(DeviceFrame::UpdateProgress {
                        request_id,
                        stage,
                        progress_pct,
                        message,
                    }) => {
                        apply_update_progress(
                            &server,
                            computer,
                            request_id,
                            stage,
                            progress_pct,
                            message,
                        );
                    }
                    // A successful live limit change is the Computer's new
                    // declared limit; cache it before resolving the waiting
                    // request so the command's view already names it.
                    Ok(DeviceFrame::MaxBackgroundProcessesUpdated { id, limit, error }) => {
                        if error.is_none()
                            && let Some(limit) = limit
                            && (neha::computer::MIN_MAX_BACKGROUND_PROCESSES
                                ..=neha::computer::MAX_MAX_BACKGROUND_PROCESSES)
                                .contains(&limit)
                        {
                            server.links.set_max_background_processes(computer, limit);
                        }
                        if let Some((id, answer)) = computer_link::answer(
                            DeviceFrame::MaxBackgroundProcessesUpdated { id, limit, error },
                        ) {
                            link.deliver(id, answer);
                            if let Some(runtime) = &server.worker_runtime {
                                runtime.notify_demand();
                            }
                        }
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
    let drain_deadline = tokio::time::Instant::now() + server.links.frame_timeout();
    if tokio::time::timeout_at(drain_deadline, &mut session_worker)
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
    drain_off_queue_exits(&mut off_queue_exits, drain_deadline, computer).await;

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
    if tokio::time::timeout(server.links.frame_timeout(), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
        let _ = writer.await;
    }
    link.mark_writer_stopped();
}

/// Serves one Local Computer's permanent `update_only` maintenance channel.
///
/// The channel carries no work: it answers heartbeats, forwards any update
/// frames queued for it, and ends when the Space stops, the Computer closes or
/// misbehaves, its owner's membership ends, or the link is closed by a
/// revoke, delete, replacement, or working-channel registration.
async fn serve_maintenance(
    socket: WebSocket,
    server: Arc<SpaceServer>,
    computer: Id,
    link: Arc<computer_link::MaintenanceLink>,
    mut outgoing: mpsc::Receiver<HostFrame>,
    channel_owner: ChannelOwner,
) {
    struct MaintenanceWriterGuard<'a>(&'a computer_link::MaintenanceLink);
    impl Drop for MaintenanceWriterGuard<'_> {
        fn drop(&mut self) {
            self.0.mark_writer_stopped();
        }
    }

    link.mark_writer_running();
    let _writer_guard = MaintenanceWriterGuard(&link);
    let (mut sink, mut stream) = socket.split();
    let mut stopping = server.stopping.subscribe();
    let mut closing = link.closed_signal();
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + COMPUTER_PING, COMPUTER_PING);
    let mut last_pong = Instant::now();
    loop {
        if link.is_closed()
            || server.is_closed()
            || !channel_owner.is_active(&server, computer).await
        {
            break;
        }
        tokio::select! {
            biased;
            _ = stopping.recv() => {
                let _ = tokio::time::timeout(
                    server.links.frame_timeout(),
                    sink.send(super::socket::stopping_close(server.pod_draining())),
                )
                .await;
                break;
            }
            changed = closing.changed() => {
                let _ = changed;
                break;
            }
            _ = ping.tick() => {
                if last_pong.elapsed() >= COMPUTER_IDLE {
                    break;
                }
                if !link.notify(HostFrame::Ping) {
                    break;
                }
            }
            frame = outgoing.recv() => {
                let Some(mut frame) = frame else { break; };
                let Some(message) = serialize_host_frame(&mut frame) else {
                    break;
                };
                let sent = tokio::select! {
                    biased;
                    _ = stopping.recv() => {
                        let _ = tokio::time::timeout(
                            server.links.frame_timeout(),
                            sink.send(super::socket::stopping_close(server.pod_draining())),
                        )
                        .await;
                        break;
                    }
                    changed = closing.changed() => {
                        let _ = changed;
                        break;
                    }
                    sent = tokio::time::timeout(
                        server.links.frame_timeout(),
                        sink.send(message),
                    ) => sent,
                };
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
            message = stream.next() => {
                let Some(Ok(message)) = message else { break; };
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
                    // The maintenance channel carries the update's progress
                    // and nothing else.
                    Ok(DeviceFrame::UpdateProgress {
                        request_id,
                        stage,
                        progress_pct,
                        message,
                    }) => {
                        apply_update_progress(
                            &server,
                            computer,
                            request_id,
                            stage,
                            progress_pct,
                            message,
                        );
                    }
                    // A second Hello ends the maintenance channel. Any other
                    // frame from a daemon that should not send work here is
                    // ignored: the Space holds no working link for it.
                    Ok(DeviceFrame::Hello { .. }) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
    }
    // Drop the socket before marking the writer stopped so `forget()` never
    // observes completion while a frame is still buffered in the sink, then
    // drop `_writer_guard` before `remove_maintenance` so any timed-out
    // `stopping_maintenance` entry for this link is cleared immediately.
    drop(sink);
    drop(stream);
    drop(_writer_guard);
    server.links.remove_maintenance(&link);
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

#[cfg(any(test, feature = "test-support"))]
static RESTATE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before a reconnection restates one Computer's screens.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_restate_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    RESTATE_PAUSES.arm(computer)
}

/// Waits before a reconnection reads one screen's control state, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_restate(computer: Id) {
    RESTATE_PAUSES.hit(&computer).await;
}

#[cfg(any(test, feature = "test-support"))]
static ATTACH_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before the attach wait.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_attach_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    ATTACH_PAUSES.arm(bot)
}

/// Waits at the attach boundary when a test installed a pause there.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_attach(bot: Id) {
    ATTACH_PAUSES.hit(&bot).await;
}

#[cfg(any(test, feature = "test-support"))]
static INHERIT_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause after a reconnection inherits one screen's control.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_inherit_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    INHERIT_PAUSES.arm(computer)
}

#[cfg(any(test, feature = "test-support"))]
static CLAIM_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause after a claim took one screen.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_claim_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    CLAIM_PAUSES.arm(computer)
}

/// Waits after a claim took one screen, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_claim(computer: Id) {
    CLAIM_PAUSES.hit(&computer).await;
}

/// Waits after a reconnection inherited one screen's control, when a test
/// installed a pause.
#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_inherit(computer: Id) {
    INHERIT_PAUSES.hit(&computer).await;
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
    use crate::server::test_support::server_for_test;
    use crate::space::start::start_with_clock;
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

    #[derive(Clone)]
    struct MaintenanceTestState {
        server: Arc<crate::server::SpaceServer>,
        computer: Id,
        owner: Id,
    }

    async fn maintenance_test_ws(
        axum::extract::State(state): axum::extract::State<MaintenanceTestState>,
        socket: axum::extract::ws::WebSocketUpgrade,
    ) -> axum::response::Response {
        socket.on_upgrade(move |socket| async move {
            let (frames, outgoing) = mpsc::channel(8);
            let Some(link) = state.server.links.register_maintenance(
                state.computer,
                neha_computer::channel::MAINTENANCE_PROTOCOL_MIN_VERSION,
                crate::computer_link::HelloMetadata {
                    app_version: Some(neha::build_info::APP_VERSION.to_owned()),
                    build_id: None,
                    target_triple: None,
                    update_capability: Some(neha_computer::ComputerUpdateCapability::OneClick),
                    reported_channel_version: None,
                    capabilities: Vec::new(),
                    max_background_processes: None,
                    max_background_processes_pinned: None,
                    desktop_auto_install: None,
                    desktop_power: None,
                },
                frames.clone(),
            ) else {
                return;
            };
            let _ = frames.try_send(super::welcome_frame(
                neha_computer::channel::MAINTENANCE_PROTOCOL_MIN_VERSION,
                neha_computer::channel::ChannelMode::UpdateOnly,
            ));
            let owner = super::ChannelOwner {
                owner: state.owner,
                subject: None,
            };
            super::serve_maintenance(socket, state.server, state.computer, link, outgoing, owner)
                .await;
        })
    }

    async fn next_maintenance_text(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> String {
        use futures_util::StreamExt as _;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            match socket
                .next()
                .await
                .expect("the socket stays open")
                .expect("a frame")
            {
                Message::Text(text) => return text.to_string(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                other => panic!("unexpected maintenance frame {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_maintenance_channel_answers_pings_and_removes_its_link() {
        use axum::Router;
        use axum::routing::get;
        use futures_util::{SinkExt as _, StreamExt as _};
        use neha_computer::channel::{ChannelMode, DeviceFrame, HostFrame};
        use std::time::Duration;
        use tokio_tungstenite::tungstenite::Message;

        let directory = tempfile::tempdir().expect("temporary home");
        let home =
            Home::open_with_ticket_directory(directory.path(), directory.path().join("tickets"))
                .expect("home");
        let running = start_with_clock(home, 0, Arc::new(ManualClock::default()))
            .await
            .expect("Space");
        let server = Arc::clone(server_for_test(&running));
        let computer = Id::new();
        let owner = Id::new();
        let draft = neha::record::EventDraft::new(
            neha::record::EventKind::ComputerCreated,
            neha::record::Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/neha-maintenance-test",
            }),
        );
        crate::server::test_support::append_for_test(
            server.as_ref(),
            crate::AppendRequest::new(
                Id::new(),
                format!("test:maintenance:{computer}"),
                vec![draft],
            ),
        )
        .await
        .expect("the test Computer is recorded");
        let app = Router::new()
            .route("/ws", get(maintenance_test_ws))
            .with_state(MaintenanceTestState {
                server: Arc::clone(&server),
                computer,
                owner,
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .expect("connect");

        // The maintenance greeting is `update_only`, and a Space Ping earns a
        // Device Pong.
        let text = next_maintenance_text(&mut client).await;
        assert!(matches!(
            serde_json::from_str::<HostFrame>(&text).unwrap(),
            HostFrame::Welcome {
                mode: Some(ChannelMode::UpdateOnly),
                ..
            }
        ));
        let link = server
            .links
            .maintenance_link(computer)
            .expect("maintenance registered");
        assert!(link.notify(HostFrame::Ping));
        let text = next_maintenance_text(&mut client).await;
        assert_eq!(
            serde_json::from_str::<HostFrame>(&text).unwrap(),
            HostFrame::Ping
        );
        client
            .send(Message::Text(
                serde_json::to_string(&DeviceFrame::Pong).unwrap().into(),
            ))
            .await
            .unwrap();

        // Revoking/deleting clears the maintenance link and the loop drops
        // the socket.
        server.links.clear_metadata(computer);
        assert!(link.is_closed());
        assert!(server.links.maintenance_link(computer).is_none());
        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match client.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break true,
                    Some(Ok(_)) => continue,
                }
            }
        })
        .await
        .expect("the maintenance socket ends after revocation");
        assert!(closed);

        // A Computer that closes the maintenance socket removes its own link.
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .expect("connect again");
        let text = next_maintenance_text(&mut client).await;
        assert!(matches!(
            serde_json::from_str::<HostFrame>(&text).unwrap(),
            HostFrame::Welcome { .. }
        ));
        assert!(server.links.maintenance_link(computer).is_some());
        client.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while server.links.maintenance_link(computer).is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the maintenance loop removes its link when the Computer closes");

        drop(client);
        drop(link);
        drop(server);
        serving.abort();
        let _ = serving.await;
        running.shutdown().await;
    }

    #[tokio::test]
    async fn off_queue_exit_cap_reclaims_finished_tasks() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::{MAX_OFF_QUEUE_EXIT_TASKS, spawn_off_queue_exit};

        let mut exits = tokio::task::JoinSet::new();
        let completed = Arc::new(AtomicUsize::new(0));
        let mut releases = Vec::new();
        for _ in 0..MAX_OFF_QUEUE_EXIT_TASKS {
            let (release, wait) = tokio::sync::oneshot::channel::<()>();
            releases.push(release);
            let completed = Arc::clone(&completed);
            assert!(spawn_off_queue_exit(&mut exits, async move {
                let _ = wait.await;
                completed.fetch_add(1, Ordering::SeqCst);
            }));
        }
        assert_eq!(exits.len(), MAX_OFF_QUEUE_EXIT_TASKS);
        assert!(
            !spawn_off_queue_exit(&mut exits, std::future::pending::<()>()),
            "the cap refuses one more task while every slot is busy"
        );

        releases.remove(0).send(()).unwrap();
        while completed.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        assert!(
            spawn_off_queue_exit(&mut exits, std::future::ready(())),
            "a finished handle is reclaimed before the cap is checked"
        );
        assert_eq!(exits.len(), MAX_OFF_QUEUE_EXIT_TASKS);
    }

    #[tokio::test(start_paused = true)]
    async fn off_queue_exit_drain_waits_for_tasks_and_aborts_stuck_ones() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        use super::drain_off_queue_exits;

        let computer = Id::new();
        let mut exits = tokio::task::JoinSet::new();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let finished = Arc::clone(&finished);
            exits.spawn(async move {
                started.notify_one();
                release.notified().await;
                finished.store(true, Ordering::SeqCst);
            });
        }
        started.notified().await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut drain = Box::pin(drain_off_queue_exits(&mut exits, deadline, computer));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut drain)
                .await
                .is_err(),
            "the disconnect drain waits for an in-flight off-queue exit"
        );
        release.notify_one();
        drain.await;
        assert!(finished.load(Ordering::SeqCst));
        assert!(exits.is_empty());

        exits.spawn(std::future::pending::<()>());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        tokio::time::timeout(
            Duration::from_secs(2),
            drain_off_queue_exits(&mut exits, deadline, computer),
        )
        .await
        .expect("a stuck off-queue exit is aborted at the drain deadline");
        assert!(exits.is_empty());
    }
}

#[cfg(test)]
mod wire_tests {
    use super::{
        CLOSE_POLICY, COMPUTER_VERSION_CLOSE_REASON, HandshakeRoute, MAINTENANCE_BUSY_CLOSE_REASON,
        SPACE_OUTDATED_CLOSE_REASON, greeting_has_app_driver, handshake_route, handshake_route_for,
        hello_rejected_frame, permission_refresh_due, screen_declaration, serialize_host_frame,
        version_close_frame, welcome_frame,
    };
    use neha::computer::AppControlDriver;
    use neha_computer::channel::{
        CHANNEL_VERSION, ChannelMode, ControlEvent, HelloRejectReason, HostFrame,
        MAINTENANCE_PROTOCOL_MIN_VERSION, MIN_CHANNEL_VERSION, WireAction,
    };

    #[test]
    fn the_channel_window_accepts_min_through_current() {
        assert_eq!(MIN_CHANNEL_VERSION, 27);
        assert_eq!(CHANNEL_VERSION, 32);
        assert_eq!(MAINTENANCE_PROTOCOL_MIN_VERSION, 29);
        for version in MIN_CHANNEL_VERSION..=CHANNEL_VERSION {
            assert_eq!(
                handshake_route(version, version, MIN_CHANNEL_VERSION),
                HandshakeRoute::Full {
                    negotiated: version
                },
                "version {version} is inside the working window"
            );
        }
        assert_eq!(
            handshake_route(
                MIN_CHANNEL_VERSION - 1,
                MIN_CHANNEL_VERSION - 1,
                MIN_CHANNEL_VERSION
            ),
            HandshakeRoute::TooOld
        );
        assert_eq!(
            handshake_route(
                CHANNEL_VERSION + 1,
                CHANNEL_VERSION + 1,
                MIN_CHANNEL_VERSION
            ),
            HandshakeRoute::SpaceOutdated
        );
        // A newer Local Computer whose range overlaps this Space negotiates
        // down to this Space's newest channel in one round trip.
        assert_eq!(
            handshake_route(28, CHANNEL_VERSION + 1, MIN_CHANNEL_VERSION),
            HandshakeRoute::Full {
                negotiated: CHANNEL_VERSION
            }
        );
        // A newer Local Computer whose floor is already past this Space is
        // still refused fail-closed.
        assert_eq!(
            handshake_route(
                CHANNEL_VERSION + 1,
                CHANNEL_VERSION + 3,
                MIN_CHANNEL_VERSION
            ),
            HandshakeRoute::SpaceOutdated
        );
    }

    #[test]
    fn the_four_local_handshake_routes_are_decided_by_synthetic_windows() {
        // Path 1: inside the working window.
        assert_eq!(
            handshake_route(29, 29, 29),
            HandshakeRoute::Full { negotiated: 29 }
        );
        assert_eq!(
            handshake_route(28, 28, 28),
            HandshakeRoute::Full { negotiated: 28 }
        );
        assert_eq!(
            handshake_route(27, 27, 27),
            HandshakeRoute::Full { negotiated: 27 }
        );
        // Path 2: below the working window but on the maintenance protocol.
        assert_eq!(
            handshake_route(29, 29, 30),
            HandshakeRoute::UpdateOnly { negotiated: 29 }
        );
        // Path 3: too old even for maintenance.
        assert_eq!(handshake_route(28, 28, 30), HandshakeRoute::TooOld);
        // Path 4: newer than this Space with no overlap.
        assert_eq!(
            handshake_route(CHANNEL_VERSION + 1, CHANNEL_VERSION + 1, 29),
            HandshakeRoute::SpaceOutdated
        );
        // With today's constants the maintenance path is unreachable.
        assert!(
            (0..=64).all(|version| {
                !matches!(
                    handshake_route(version, version, MIN_CHANNEL_VERSION),
                    HandshakeRoute::UpdateOnly { .. }
                )
            }),
            "MIN_CHANNEL_VERSION <= MAINTENANCE_PROTOCOL_MIN_VERSION leaves no maintenance version"
        );
        // A Hosted Worker is excluded from both the maintenance route and
        // downward negotiation from a newer channel.
        assert_eq!(
            handshake_route_for(29, 29, 30, false),
            HandshakeRoute::UpdateOnly { negotiated: 29 }
        );
        assert_eq!(
            handshake_route_for(29, 29, 30, true),
            HandshakeRoute::TooOld
        );
        assert_eq!(
            handshake_route_for(28, CHANNEL_VERSION + 1, 29, false),
            HandshakeRoute::Full {
                negotiated: CHANNEL_VERSION
            }
        );
        assert_eq!(
            handshake_route_for(28, CHANNEL_VERSION + 1, 29, true),
            HandshakeRoute::SpaceOutdated
        );
    }

    #[test]
    fn version_27_gets_the_bare_welcome_and_version_28_on_get_metadata() {
        let legacy = welcome_frame(27, ChannelMode::Full);
        assert_eq!(
            serde_json::to_value(&legacy).unwrap(),
            serde_json::json!({"type": "welcome"}),
            "a version 27 Computer must receive only the bare acknowledgement"
        );
        // The metadata welcome is a wire-format fact of version 28, not of
        // the maintenance baseline: a version 28 daemon decodes it while it
        // cannot yet receive a remote update.
        let version_28 = serde_json::to_value(welcome_frame(28, ChannelMode::Full)).unwrap();
        assert_eq!(version_28["mode"], "full");
        assert_eq!(version_28["space_channel_version"], CHANNEL_VERSION);
        let full = welcome_frame(CHANNEL_VERSION, ChannelMode::Full);
        let value = serde_json::to_value(&full).unwrap();
        assert_eq!(value["mode"], "full");
        assert_eq!(value["space_channel_version"], CHANNEL_VERSION);
        assert_eq!(value["min_channel_version"], MIN_CHANNEL_VERSION);
        assert!(value["space_version"].is_string());
        let update_only = serde_json::to_value(welcome_frame(
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            ChannelMode::UpdateOnly,
        ))
        .unwrap();
        assert_eq!(update_only["mode"], "update_only");
        assert_eq!(update_only["space_channel_version"], CHANNEL_VERSION);

        let rejected = hello_rejected_frame(HelloRejectReason::SpaceOutdated);
        let value = serde_json::to_value(&rejected).unwrap();
        assert_eq!(value["type"], "hello_rejected");
        assert_eq!(value["reason"], "space_outdated");
        assert_eq!(value["space_channel_version"], CHANNEL_VERSION);
        assert_eq!(value["min_channel_version"], MIN_CHANNEL_VERSION);
    }

    #[test]
    fn readable_version_closes_fit_the_websocket_reason_limit() {
        assert!(
            COMPUTER_VERSION_CLOSE_REASON.len() <= 123,
            "a close reason is bounded to 123 UTF-8 bytes"
        );
        assert!(SPACE_OUTDATED_CLOSE_REASON.len() <= 123);
        assert!(MAINTENANCE_BUSY_CLOSE_REASON.len() <= 123);
        let axum::extract::ws::Message::Close(Some(frame)) =
            version_close_frame(HandshakeRoute::TooOld)
        else {
            panic!("an unsupported version closes with a frame");
        };
        assert_eq!(frame.code, CLOSE_POLICY);
        assert_eq!(frame.reason.as_str(), COMPUTER_VERSION_CLOSE_REASON);

        let axum::extract::ws::Message::Close(Some(frame)) =
            version_close_frame(HandshakeRoute::SpaceOutdated)
        else {
            panic!("a newer computer closes with a frame");
        };
        assert_eq!(frame.code, CLOSE_POLICY);
        assert_eq!(frame.reason.as_str(), SPACE_OUTDATED_CLOSE_REASON);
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
                command: neha::computer::ScreenCommand::BrowserAct {
                    action: neha::computer::BrowserAction::FillSecret {
                        target: "@e1".to_owned(),
                        text: "vault-secret".into(),
                        allow_http: false,
                        expected_origin: None,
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
                        neha::computer::ScreenCommand::BrowserAct {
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
    fn a_greeting_without_a_driver_field_uses_its_app_control_support_as_proxy() {
        let declaration = |supports_app_control: bool, driver: Option<AppControlDriver>| {
            screen_declaration(
                Some(true),
                false,
                false,
                supports_app_control,
                greeting_has_app_driver(driver, supports_app_control),
                false,
                false,
                false,
                None,
                Vec::new(),
            )
        };

        // Legacy daemons omit `app_control_driver`: the support flag is the
        // only readiness signal they have.
        let legacy_supported = declaration(true, None);
        assert!(legacy_supported.has_app_driver);
        assert!(legacy_supported.apps);
        let legacy_unsupported = declaration(false, None);
        assert!(!legacy_unsupported.has_app_driver);
        assert!(!legacy_unsupported.apps);

        // Current daemons name the driver explicitly; `Some(None)` is an
        // explicit "no driver", and `apps` still requires support.
        let current_driver_unsupported = declaration(false, Some(AppControlDriver::DshCua));
        assert!(current_driver_unsupported.has_app_driver);
        assert!(!current_driver_unsupported.apps);
        let current_no_driver = declaration(true, Some(AppControlDriver::None));
        assert!(!current_no_driver.has_app_driver);
        assert!(!current_no_driver.apps);
    }

    #[test]
    fn a_driven_windows_greeting_with_empty_permissions_keeps_polling() {
        let windows_locked = screen_declaration(
            Some(false),
            true,
            true,
            false,
            true,
            false,
            false,
            false,
            Some(neha_computer::channel::PlatformOs::Windows),
            Vec::new(),
        );
        assert!(
            permission_refresh_due(&windows_locked),
            "a Windows connection with a driver but no observed permission must re-probe"
        );

        let no_driver = screen_declaration(
            Some(true),
            true,
            true,
            false,
            false,
            false,
            false,
            false,
            Some(neha_computer::channel::PlatformOs::Macos),
            Vec::new(),
        );
        assert!(!permission_refresh_due(&no_driver));

        let observed_without_driver = screen_declaration(
            Some(true),
            true,
            true,
            false,
            false,
            false,
            false,
            false,
            None,
            vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
        );
        assert!(permission_refresh_due(&observed_without_driver));
    }
}
