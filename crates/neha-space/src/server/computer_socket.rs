//! Computer control channels, screen attachment, and handshake policy.
//!
//! A Space accepts Worker channel versions `N` and `N - 1` (currently 13 and
//! 12). Both accepted versions declare screen capabilities and platform
//! permissions; version 12 adds `HostFrame::Cancel`, which the writer never
//! sends to a version 11 Computer. Every `ControlEvent` variant predates
//! version 11, so control events need no version gate. Version 13 adds
//! `HostFrame::Action`'s `secret_files`, which the writer never sends to a
//! version 12 Computer: the run refuses such an action before it records the
//! Vault use, and the writer still strips the field as a last guard instead of
//! letting an action quietly miss the credential its command reads.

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
use neha_computer::channel::{
    CANCEL_VERSION, CHANNEL_VERSION, DeviceFrame, HostFrame, MAX_CHANNEL_FRAME_BYTES,
    MAX_SCREEN_FRAME_BYTES, SECRET_FILES_VERSION,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::Instrument as _;

use super::proxy::computer_origin;
use super::{
    AcceptedSocket, ApiError, SpaceServer, bearer, computer_is_recorded, identity_error,
    screen_generation,
};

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
    let Some((to_viewer, mut from_viewer)) = server.screens.attach(&session, computer) else {
        // No viewer waits for this session, or it belongs to another Computer.
        return;
    };
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if to_viewer
                        .send(crate::screens::ScreenEvent::Bytes(bytes.to_vec()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    let _ = to_viewer
                        .send(crate::screens::ScreenEvent::Stopped)
                        .await;
                    break;
                }
                Some(Err(_)) => {
                    let _ = to_viewer
                        .send(crate::screens::ScreenEvent::Stopped)
                        .await;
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
    (CHANNEL_VERSION - 1..=CHANNEL_VERSION).contains(&version)
}

/// Whether a Computer speaking `version` understands [`HostFrame::Cancel`].
///
/// Cancel arrived in channel version 12, so the writer gates on that number
/// rather than on [`CHANNEL_VERSION`]: the next protocol bump must not start
/// dropping a cancellation an accepted peer already understands.
fn cancel_reaches(version: u32) -> bool {
    version >= CANCEL_VERSION
}

/// Stamps this Bot's current standing grants on a frame that carries access.
///
/// A Run pins its access when it starts, so a folder the owner revoked while
/// the Run works would still travel in `write_roots` and `read_roots`. Every
/// frame that opens work on a Local Computer carries the Bot's complete
/// current lists too, and the daemon separates a standing grant from a one-off
/// answer with them: only a folder in the current list becomes a lasting
/// capability. `false` means the Space state cannot answer, so the caller
/// closes the channel instead of sending a frame the daemon would read as
/// "every root is standing".
fn stamp_current_grants(server: &SpaceServer, computer: Id, frame: &mut HostFrame) -> bool {
    let (bot, access) = match frame {
        HostFrame::Action { bot, access, .. } | HostFrame::ProcessStart { bot, access, .. } => {
            (bot, access)
        }
        _ => return true,
    };
    let Ok(state) = server.state.read() else {
        return false;
    };
    if !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "local")
    {
        return true;
    }
    let Ok(bot) = bot.parse::<Id>() else {
        return false;
    };
    // A run may have pinned grants before a revoke or a Bot move. Only this
    // Bot's current binding can grant folders here.
    let binding = state.bots.get(&bot).filter(|bot| bot.computer == computer);
    access.current_grants = Some(binding.map(|bot| bot.grants.clone()).unwrap_or_default());
    access.current_read_grants = Some(
        binding
            .map(|bot| bot.read_grants.clone())
            .unwrap_or_default(),
    );
    // A bridge is an owner decision, not a snapshot: a bridge the owner
    // removed while the Run works must stop being staged on the next frame.
    // The config lives on the Computer's own access entry, and a Computer the
    // Bot neither lives on nor holds a grant for gets none.
    access.cli_bridges = if binding.is_some() || state.has_computer_grant(computer, bot) {
        state
            .bots
            .get(&bot)
            .and_then(|bot| bot.computer_access.get(&computer))
            .map(|access| access.cli_bridges.clone())
            .unwrap_or_default()
    } else {
        std::collections::BTreeSet::new()
    };
    true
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

/// Removes CLI login bridges an adjacent-version Computer cannot receive.
///
/// A version 14 Computer ignores the unknown field, so the shell would run
/// without the login its Owner enabled. Stripping the field keeps the frame
/// valid and the log says the bridge was dropped; no credential or path ever
/// reaches a log.
fn strip_unsupported_cli_bridges(frame: &mut HostFrame, version: u32) {
    if version >= neha_computer::channel::CLI_BRIDGES_VERSION {
        return;
    }
    let (id, access) = match frame {
        HostFrame::Action { id, access, .. } | HostFrame::ProcessStart { id, access, .. } => {
            (*id, access)
        }
        _ => return,
    };
    if access.cli_bridges.is_empty() {
        return;
    }
    let count = access.cli_bridges.len();
    access.cli_bridges.clear();
    tracing::warn!(
        target: "neha::computer",
        event = "computer.cli_bridges_unsupported",
        request_id = id,
        channel_version = version,
        bridges = count,
        "a Computer on channel version {version} cannot receive CLI login bridges, so this action runs without {count} bridge(s); update the Computer to version {}",
        neha_computer::channel::CLI_BRIDGES_VERSION
    );
}

fn screen_declaration(
    supports_screen: Option<bool>,
    supports_local_viewing: bool,
    supports_local_control: bool,
    supports_app_control: bool,
    permissions: Vec<neha_computer::channel::PlatformPermission>,
) -> computer_link::ScreenDeclaration {
    computer_link::ScreenDeclaration {
        available: supports_screen,
        local_viewing: supports_local_viewing,
        local_control: supports_local_control,
        apps: supports_app_control,
        permissions,
    }
}

/// Whether the Space operator explicitly opted in to an unsandboxed Local
/// Computer via `NEHA_ALLOW_UNSANDBOXED_COMPUTERS`. Kept only as an explicit
/// operator escape hatch for legacy binaries without an OS sandbox.
fn unsandboxed_computers_allowed() -> bool {
    std::env::var("NEHA_ALLOW_UNSANDBOXED_COMPUTERS")
        .ok()
        .is_some_and(|value| allows_unsandboxed(Some(value.as_str())))
}

pub(super) fn allows_unsandboxed(value: Option<&str>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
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
/// `sandbox` flag: a sandboxed machine had the access model, and an
/// unsandboxed machine (an opted-in Windows daemon) had none of it. The
/// explicit fields win when a newer daemon sends them.
pub(super) fn hello_access(
    version: u32,
    sandbox: bool,
    supports_grants: Option<bool>,
    supports_full_access: Option<bool>,
    supports_cwd: Option<bool>,
    path_style: Option<neha::folder::PathStyle>,
) -> AccessCapabilities {
    AccessCapabilities {
        grants: supports_grants.unwrap_or(sandbox),
        full_access: supports_full_access.unwrap_or(sandbox),
        // The bridge arrived with channel version 15; a daemon that greets as
        // an older version ignores the field, so the Space offers no control
        // it would silently drop. A Windows Computer speaks the version but
        // its restricted-token fence cannot stage a login config directory, so
        // it declares no bridge capability either.
        cli_bridges: version >= neha_computer::channel::CLI_BRIDGES_VERSION
            && path_style != Some(neha::folder::PathStyle::Windows),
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
                            workspace: _,
                            sandbox,
                            supports_grants,
                            supports_full_access,
                            supports_cwd,
                            path_style,
                            supports_screen,
                            supports_app_control,
                            supports_local_viewing,
                            supports_local_control,
                            read_isolation,
                            permissions,
                            origin,
                            connection,
                        }) => Some((
                            version,
                            named,
                            sandbox,
                            hello_access(
                                version,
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
                                permissions,
                            ),
                            connection,
                        )),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    };
    // A daemon that cannot fence its machine never runs unless the Space
    // operator explicitly opted in to unsandboxed Local Computers. A connection
    // that names another Computer would act as that Computer: both are refused.
    let Some((version, named, sandbox, access, origin, read_isolation, screen, connection)) = hello
    else {
        return;
    };
    if !supported_channel_version(version)
        || named != computer.to_string()
        || (!sandbox && !unsandboxed_computers_allowed())
    {
        let unsandboxed_allowed = unsandboxed_computers_allowed();
        let reason = if !supported_channel_version(version) {
            "version_mismatch"
        } else if named != computer.to_string() {
            "name_mismatch"
        } else {
            "sandbox_not_allowed"
        };
        let version_rejection = if version < CHANNEL_VERSION - 1 {
            Some("channel versions differ by more than one release")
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
            unsandboxed_allowed,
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
    let refresh_permissions = !screen.permissions.is_empty();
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
    // The connection generation switches with the published link and under
    // the gate the final authentication passed: everything the previous
    // connection left counted is dropped exactly when a new one takes its
    // place, and not for a greeting that was refused above.
    server
        .process_sessions()
        .connected(computer, generation.clone());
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
                    if !matches!(refusal, crate::billing::ComputeRefusal::StoreUnavailable) {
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
                        if !stamp_current_grants(&writer_server, computer, &mut frame) {
                            break;
                        }
                        // The bridge gate runs after the stamp: the stamp
                        // restores the owner's current presets, and a version
                        // that cannot stage them must never receive the field.
                        // The strip is the last mutation before the frame is
                        // serialized, so no later step can put it back.
                        strip_unsupported_cli_bridges(&mut frame, version);
                        let Ok(text) = serde_json::to_string(&frame) else { break; };
                        let deadline =
                            tokio::time::Instant::now() + computer_link::FRAME_TIMEOUT;
                        // `feed` accepts the frame into the sink's buffer but
                        // does not flush it. A close arriving while it waits
                        // must drop the socket without flushing: a buffered
                        // Action must not leave after a revoke reports success.
                        let fed = {
                            let feed = sink.feed(Message::Text(text.into()));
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
                    Ok(DeviceFrame::ScreenStopped { session }) => {
                        server
                            .screens
                            .report(&session, computer, crate::screens::ScreenEvent::Stopped);
                    }
                    // A managed session may end while nothing is reading it.
                    // The Space stops counting it as active work at once, so it
                    // cannot keep a Worker awake for the rest of the Run.
                    Ok(DeviceFrame::ProcessEnded { bot: _, run, session }) => {
                        let run = run.parse::<Id>().ok();
                        if let Some(run) = run {
                            // The report belongs to this connection: one that
                            // arrives after a replacement is stale and the
                            // registry ignores it.
                            server
                                .process_sessions()
                                .ended(computer, run, &session, Some(&generation));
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
            runtime.mark_draining_with_code(
                computer,
                &crate::workers::compute_drain_reason(&refusal),
                crate::workers::DrainCode::for_refusal(&refusal),
            );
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
/// Each notice is sent under its screen's control guard, after the state was
/// read under that same guard: a release that races the reconnection is
/// ordered before or after this notice and the notice reads the state after
/// it, so the Computer never learns a hold that already ended.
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
    use crate::clock::ManualClock;
    use crate::computer_link::{AccessCapabilities, ComputerLinks};
    use crate::home::Home;
    use crate::server::{start_with_clock, test_support::server_for_test};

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

        restate_controls(&server, &link, computer).await;
        assert!(
            sent.try_recv().is_err(),
            "a poisoned projection must restate no ControlMode"
        );
        assert!(
            !link.is_closed(),
            "no notice was attempted, so the refusal did not close the channel"
        );

        drop(server);
        running.shutdown().await;
    }
}

#[cfg(test)]
mod version_tests {
    use super::{
        SECRET_FILES_VERSION, cancel_reaches, strip_unsupported_cli_bridges,
        strip_unsupported_secret_files,
    };
    use neha_computer::channel::{CANCEL_VERSION, CLI_BRIDGES_VERSION, HostFrame, WireAction};

    fn action(secret_files: Vec<(String, String)>) -> HostFrame {
        HostFrame::Action {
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
    fn a_version_fourteen_computer_gets_no_cli_bridges() {
        let mut frame = action(Vec::new());
        {
            let HostFrame::Action { access, .. } = &mut frame else {
                panic!("the frame stayed an action");
            };
            access.cli_bridges =
                std::collections::BTreeSet::from([neha::surface::CliBridge::Codex]);
        }
        strip_unsupported_cli_bridges(&mut frame, CLI_BRIDGES_VERSION - 1);
        let HostFrame::Action { access, .. } = &frame else {
            panic!("the frame stayed an action");
        };
        assert!(
            access.cli_bridges.is_empty(),
            "a version 14 Computer receives no bridge it would ignore"
        );
    }

    #[test]
    fn a_current_computer_keeps_its_cli_bridges() {
        let mut frame = action(Vec::new());
        let bridges = std::collections::BTreeSet::from([
            neha::surface::CliBridge::Codex,
            neha::surface::CliBridge::Pi,
        ]);
        {
            let HostFrame::Action { access, .. } = &mut frame else {
                panic!("the frame stayed an action");
            };
            access.cli_bridges = bridges.clone();
        }
        strip_unsupported_cli_bridges(&mut frame, CLI_BRIDGES_VERSION);
        let HostFrame::Action { access, .. } = &frame else {
            panic!("the frame stayed an action");
        };
        assert_eq!(access.cli_bridges, bridges);
    }
}
