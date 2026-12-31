//! Screen WebSocket relay and viewer input.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::id::Id;
use neha_computer::channel::{
    HostFrame, MAX_CONTROL_TEXT_BYTES, MAX_CONTROL_TEXT_CHARS, MAX_SCREEN_FRAME_BYTES,
};
use neha_space_api::ScreenErrorCode;

use crate::screens::control::{
    ClaimOutcome, InheritOutcome, LostInputEnd, ReleaseOutcome, end_lost_input, end_session,
    release_control,
};
#[cfg(not(any(test, feature = "test-support")))]
use crate::screens::control::{claim_control, inherit_control};
#[cfg(any(test, feature = "test-support"))]
use crate::screens::control::{claim_control_with_pause, inherit_control_with_pause};
use neha::diagnostics::scrub_error;

use neha_record::wait_window::WaitWindow;

#[cfg(any(test, feature = "test-support"))]
use super::computer_socket::{pause_attach, pause_claim, pause_inherit};
use super::{
    AcceptedSocket, ApiError, Authed, SCREEN_ATTACH_LIMIT, SCREEN_WRITE_LIMIT, SpaceServer,
    broadcast,
};

/// How long a viewer waits for a Worker image's first pull.
///
/// A Local first start downloads the 1.83 GB Worker image in the background
/// before the container exists. The ordinary attach limit would end the watch
/// in the middle of that download, so a held pull may wait up to this overall
/// budget; once the pull finishes, the ordinary attach window starts from that
/// moment and this budget still caps it.
const PULL_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The most frames a viewer may send before its Computer's channel exists.
///
/// The startup wait buffers those frames so the watch loop still serves them
/// in order. A client that floods the socket instead is ended rather than
/// allowed to grow the buffer without bound.
const MAX_BUFFERED_VIEWER_FRAMES: usize = 64;

/// The most pre-link payload bytes one waiting viewer may buffer.
///
/// The frame count bound alone would admit 64 maximum-size screen frames;
/// this keeps a waiting socket's retained payload small. Transport heartbeats
/// spend none of it.
const MAX_BUFFERED_VIEWER_BYTES: usize = 256 * 1024;

/// How long the Space waits to tell a hard-lagged viewer to reconnect.
///
/// The socket is already lagging or stalled, so this notice uses a short
/// budget instead of holding the watch open for the ordinary ten-second write
/// limit before teardown.
const FLOW_RECONNECT_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a viewer waits after the Computer's picture socket closes for a
/// control-channel `ScreenFailed` or `ScreenStopped` frame before treating the
/// close as an unexpected disconnect.
const PICTURE_CLOSED_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

/// How long a viewer's wait has run, in milliseconds, for its lifecycle log.
fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Records a watch the Space refused or could not serve.
///
/// The event carries only diagnostic metadata: the Bot and Computer ids,
/// whether the screen is Local, the stable refusal code, and the elapsed
/// wait. Picture bytes, credentials, request headers, and viewer input never
/// enter a lifecycle log.
fn log_viewer_refused(
    bot: Id,
    computer: Id,
    is_local: bool,
    code: ScreenErrorCode,
    started: std::time::Instant,
) {
    tracing::warn!(
        target: "neha::screen",
        event = "screen.viewer.refused",
        bot_id = %bot,
        computer_id = %computer,
        is_local,
        code = code.as_str(),
        elapsed_ms = elapsed_ms(started),
        "a viewer watch was refused"
    );
}

/// Records the first non-empty picture bytes a watch received.
fn log_viewer_live(
    bot: Id,
    computer: Id,
    is_local: bool,
    started: std::time::Instant,
    first_chunk_bytes: usize,
) {
    tracing::info!(
        target: "neha::screen",
        event = "screen.viewer.live",
        bot_id = %bot,
        computer_id = %computer,
        is_local,
        elapsed_ms = elapsed_ms(started),
        first_chunk_bytes = u64::try_from(first_chunk_bytes).unwrap_or(u64::MAX),
        "a viewer watch received its first picture bytes"
    );
}

/// Returns whether one ended watch is a short abnormal close.
///
/// A computer-side stop or failure that ended before the viewer received a
/// usable picture (or before 128 bytes) is a handshake failure, not a normal
/// session close, so its closing log is promoted to WARN.
fn viewer_ended_is_warn(end_reason: &str, had_first_bytes: bool, bytes_to_viewer: u64) -> bool {
    matches!(
        end_reason,
        "computer_stopped" | "computer_link_closed" | "computer_failed" | "write_timeout"
    ) && (!had_first_bytes || bytes_to_viewer < 128)
}

/// Records the one closing event of every viewer watch.
#[allow(clippy::too_many_arguments)]
fn log_viewer_ended(
    bot: Id,
    computer: Id,
    is_local: bool,
    end_reason: &str,
    bytes_to_viewer: u64,
    bytes_to_computer: u64,
    duration_ms: u64,
    had_first_bytes: bool,
    had_control: bool,
) {
    let warn = viewer_ended_is_warn(end_reason, had_first_bytes, bytes_to_viewer);
    if warn {
        tracing::warn!(
            target: "neha::screen",
            event = "screen.viewer.ended",
            bot_id = %bot,
            computer_id = %computer,
            is_local,
            end_reason,
            bytes_to_viewer,
            bytes_to_computer,
            duration_ms,
            had_first_bytes,
            had_control,
            "a viewer watch ended"
        );
    } else {
        tracing::info!(
            target: "neha::screen",
            event = "screen.viewer.ended",
            bot_id = %bot,
            computer_id = %computer,
            is_local,
            end_reason,
            bytes_to_viewer,
            bytes_to_computer,
            duration_ms,
            had_first_bytes,
            had_control,
            "a viewer watch ended"
        );
    }
}

/// Builds one screen error JSON frame with a typed stable code.
fn screen_error_frame(reason: &str, code: ScreenErrorCode) -> String {
    serde_json::json!({
        "error": reason,
        "code": code,
    })
    .to_string()
}

/// The stable error frame for a screen that closed before its handshake
/// completed or during its first picture.
fn screen_disconnected_frame() -> String {
    screen_error_frame(
        "the screen connection closed unexpectedly",
        ScreenErrorCode::ScreenDisconnected,
    )
}

/// Whether an unexpected screen close must be reported to the viewer.
fn should_send_screen_disconnected(
    server_closed: bool,
    attaching: bool,
    bytes_to_viewer: u64,
) -> bool {
    !server_closed && (attaching || bytes_to_viewer < 128)
}

/// Logs one viewer watch's closing event exactly once.
struct ViewerEndLog {
    bot: Id,
    computer: Id,
    is_local: bool,
    started: std::time::Instant,
    end_reason: &'static str,
    bytes_to_viewer: u64,
    bytes_to_computer: u64,
    had_first_bytes: bool,
    had_control: bool,
    logged: bool,
}

impl ViewerEndLog {
    fn new(bot: Id, computer: Id, is_local: bool, started: std::time::Instant) -> Self {
        Self {
            bot,
            computer,
            is_local,
            started,
            end_reason: "client_closed",
            bytes_to_viewer: 0,
            bytes_to_computer: 0,
            had_first_bytes: false,
            had_control: false,
            logged: false,
        }
    }

    fn finish(&mut self, end_reason: &'static str) {
        self.end_reason = end_reason;
        self.log();
    }

    fn log(&mut self) {
        if self.logged {
            return;
        }
        self.logged = true;
        log_viewer_ended(
            self.bot,
            self.computer,
            self.is_local,
            self.end_reason,
            self.bytes_to_viewer,
            self.bytes_to_computer,
            elapsed_ms(self.started),
            self.had_first_bytes,
            self.had_control,
        );
    }
}

impl Drop for ViewerEndLog {
    fn drop(&mut self) {
        self.log();
    }
}

/// Records a watch whose screen did not start within the attach limit.
fn log_viewer_not_started(bot: Id, computer: Id, is_local: bool, started: std::time::Instant) {
    tracing::warn!(
        target: "neha::screen",
        event = "screen.viewer.not_started",
        bot_id = %bot,
        computer_id = %computer,
        is_local,
        elapsed_ms = elapsed_ms(started),
        "a viewer watch ended before the screen started"
    );
}

/// Records a watch whose Computer reported a failure.
fn log_viewer_failed(
    bot: Id,
    computer: Id,
    is_local: bool,
    reason: &str,
    started: std::time::Instant,
) {
    let error = scrub_error(reason);
    tracing::warn!(
        target: "neha::screen",
        event = "screen.viewer.failed",
        bot_id = %bot,
        computer_id = %computer,
        is_local,
        error_message = error.as_str(),
        elapsed_ms = elapsed_ms(started),
        "a viewer watch failed"
    );
}

/// Serves one Bot's screen to a viewer.
///
/// Only the Bot's owner watches it. The session exists for as long as this
/// connection does: the Space asks the Computer for the screen once its
/// channel is there, and relays the picture from the Computer's own
/// connection for the session. Watching and taking control are separate: the
/// watcher's text frames say which one they do.
pub(super) async fn screen(
    Authed { account, session }: Authed,
    State(server): State<Arc<SpaceServer>>,
    axum::extract::Path(bot): axum::extract::Path<String>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let Ok(bot) = bot.parse::<Id>() else {
        return Err(ApiError::not_found("no such Bot"));
    };
    let (computer, owner) = {
        let Ok(state) = server.state.read() else {
            // No viewer session is registered yet: the handshake refuses here.
            return Err(ApiError::internal("state lock"));
        };
        let Some(bot) = state.bots.get(&bot) else {
            return Err(ApiError::not_found("no such Bot"));
        };
        if state
            .computers
            .get(&bot.computer)
            .is_some_and(|machine| machine.kind == "local" && machine.owner != account.id)
        {
            return Err(ApiError::not_found("no such screen"));
        }
        (bot.computer, bot.owner)
    };
    if owner != account.id {
        return Err(ApiError::not_found("no such Bot"));
    }
    // The session belongs to the account that signed in for the watch: only
    // that account may take control through it, and the watch ends when that
    // sign-in ends, wherever the removal came from.
    let account_id = account.id;
    // Count the accepted watch before axum spawns its upgrade task, so a stop
    // waits for it even when the runtime has not polled it yet.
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
                crate::commands::command_root(attach_viewer(
                    server,
                    socket,
                    bot,
                    computer,
                    account_id,
                    session,
                    live_socket,
                ))
                .await;
            }
        }))
}

/// Registers one viewer under the assignment lock, then serves its screen.
#[allow(clippy::too_many_arguments)]
async fn attach_viewer(
    server: Arc<SpaceServer>,
    socket: WebSocket,
    bot: Id,
    computer: Id,
    account_id: Id,
    credential: crate::identity::Session,
    live_socket: Arc<AcceptedSocket>,
) {
    // A refusal decided before the watch's own wait begins is still timed
    // from the moment the viewer reached this handler.
    let attach_started = std::time::Instant::now();
    // Registration and a move cannot interleave: the move holds this lock
    // while it commits, so a watch either registered before the move (and ends
    // with it) or reads the new assignment here.
    let _assignment = server.locks.computer_assignments().await;
    let (current, kind) = {
        let Ok(state) = server.state.read() else {
            return;
        };
        (
            state.bots.get(&bot).map(|bot| bot.computer),
            state
                .computers
                .get(&computer)
                .map(|computer| computer.kind.clone()),
        )
    };
    // The refusals are decided under the assignment lock, but the frames are
    // written after it is dropped: a viewer that stopped reading must not hold
    // a Bot's move or a new watch behind it.
    let is_local = kind.as_deref() == Some("local");
    let watchable = if is_local {
        server.links.supports_local_viewing(computer)
    } else {
        server
            .links
            .offers_screen(computer, kind.as_deref().unwrap_or_default())
    };
    let refusal = if current != Some(computer) {
        Some((ScreenErrorCode::Moved, "the Bot moved"))
    } else if !watchable {
        Some((
            ScreenErrorCode::NoScreen,
            if kind.as_deref() == Some("local") {
                "remote viewing of this Local screen is unavailable"
            } else {
                "this Computer has no screen"
            },
        ))
    } else {
        None
    };
    if let Some((code, reason)) = refusal {
        drop(_assignment);
        log_viewer_refused(bot, computer, is_local, code, attach_started);
        let (mut sink, _) = socket.split();
        let text = screen_error_frame(reason, code);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
        return;
    }
    let worker_backed = !is_local && server.hosted_backend().is_worker();
    // A Worker whose Computer is draining must not accept a new watch: the
    // Space is about to stop it, so the viewer would see a desktop that
    // vanishes instead of the refusal that explains why.
    if worker_backed
        && server.links.online(computer)
        && let Some(workers) = &server.worker_runtime
        && let Some(drain) = workers.drain(computer)
    {
        drop(_assignment);
        log_viewer_refused(
            bot,
            computer,
            is_local,
            drain.code.screen_error_code(),
            attach_started,
        );
        let (mut sink, _) = socket.split();
        let text = draining_refusal(&drain);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
        return;
    }
    // Hosted Compute is checked before the watch registers and before the
    // Worker manager is told this screen is demand: a watch that cannot be
    // billed must not wake a Worker or open a screen session.
    if !is_local
        && let Some(meter) = server.compute_meter()
        && let Some(owner) = server
            .state
            .read()
            .ok()
            .and_then(|state| state.computers.get(&computer).map(|view| view.owner))
        && let Err(refusal) = meter.check_allowed(owner, account_id).await
    {
        drop(_assignment);
        let code = refusal_code(&refusal);
        log_viewer_refused(bot, computer, is_local, code, attach_started);
        let (mut sink, _) = socket.split();
        let text = screen_error_frame(&refusal.message(), code);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
        return;
    }
    // The watch is demand. A drained Computer whose policy now admits it
    // lifts its drain here, exactly like an explicit Wake, instead of leaving
    // the viewer to wait out the attach limit for a Worker the periodic
    // re-check would only start much later.
    if worker_backed
        && !server.links.online(computer)
        && let Some(workers) = &server.worker_runtime
    {
        workers.clear_draining(computer);
    }
    // The watch's start is recorded before it registers: a manager task that
    // observes the new watcher can record a pull failure before the wait
    // begins, and that failure belongs to this watch.
    let wait_started = std::time::Instant::now();
    // Subscribe to the queue refusal before telling the manager about this
    // watch's demand. A fast `503 capacity_exhausted` can be recorded before
    // the wait begins; a generation captured after that would mistake the
    // fresh refusal for an old one and leave the viewer waiting out its
    // attach limit.
    let queue_rejected = server.worker_runtime.as_ref().map(|workers| {
        (
            workers.queue_rejected_changes(),
            workers.queue_rejected_generation(computer),
        )
    });
    let viewer = server
        .screens
        .open_scoped(computer, bot, account_id, is_local);
    // A watch is demand for the Desktop it shows: the worker manager wakes a
    // sleeping Computer without waiting out its idle reconcile interval. A
    // Local Computer runs no worker, so its watch asks no worker to wake.
    if !is_local && let Some(workers) = &server.worker_runtime {
        // A person is looking at this Desktop: the watch earns the interactive
        // idle window, not the short one a silent check gets.
        workers.mark_interactive(computer);
        workers.notify_demand();
    }
    drop(_assignment);
    serve_viewer(
        server,
        bot,
        viewer,
        socket,
        credential,
        is_local,
        wait_started,
        queue_rejected,
    )
    .await;
    // The stop waits for this handler to end before it returns.
    drop(live_socket);
}

/// The stable viewer refusal code for one Hosted Compute refusal.
fn refusal_code(refusal: &neha_record::billing::ComputeRefusal) -> ScreenErrorCode {
    crate::workers::DrainCode::for_refusal(refusal).screen_error_code()
}

/// The refusal frame that ends a watch on a draining Computer.
fn draining_refusal(drain: &crate::workers::DrainView) -> String {
    screen_error_frame(&drain.reason, drain.code.screen_error_code())
}

/// Copies a viewer's screen both ways until either end stops.
///
/// The picture travels as binary frames and is relayed untouched. Text frames
/// are the control protocol ([`crate::screens::ViewerFrame`]): a claim or a
/// release changes who holds the screen, input reaches the Computer only from
/// the session that holds it, and a Vault fill types one field of the viewer's
/// own entry without the value ever returning to the viewer.
/// Drops one registered screen when the Hot state cannot be read.
///
/// Called on the poison paths: removing the registration keeps a later request
/// from joining a dead session without touching the poisoned projection.
fn discard_viewer_session(server: &SpaceServer, session: &str) {
    let _ = server.screens.close(session);
}

#[allow(clippy::too_many_arguments)]
async fn serve_viewer(
    server: Arc<SpaceServer>,
    bot: Id,
    viewer: crate::screens::Viewer,
    socket: WebSocket,
    credential: crate::identity::Session,
    is_local: bool,
    wait_started: std::time::Instant,
    queue_rejected: Option<(tokio::sync::watch::Receiver<u64>, Option<u64>)>,
) {
    let (mut sink, mut stream) = socket.split();
    let crate::screens::Viewer {
        session,
        computer,
        account,
        to_computer,
        mut to_viewer,
        mut control_events,
        mut cancelled,
        inherited_control,
        ..
    } = viewer;
    let mut end = ViewerEndLog::new(bot, computer, is_local, wait_started);
    // A Hosted worker may be asleep: watching it is the demand that wakes it,
    // so the Space waits for its channel rather than refusing the watch.
    let mut revocations = server.revocations.subscribe();
    // Subscribing first means a sign-in that ended before this point is
    // still caught, by the record rather than by the broadcast.
    if !server
        .session_is_live_with_source(account, &credential)
        .await
        .unwrap_or(false)
    {
        log_viewer_refused(
            bot,
            computer,
            is_local,
            ScreenErrorCode::Unauthorized,
            wait_started,
        );
        refuse_viewer(
            &mut sink,
            "this session was removed",
            Some(ScreenErrorCode::Unauthorized),
        )
        .await;
        end_session(&server, &session).await;
        end.finish("unauthorized");
        return;
    }
    #[cfg(any(test, feature = "test-support"))]
    pause_attach(bot).await;
    // A page can name the wait before the picture: a watch on a sleeping
    // worker is waking that worker, not yet starting its desktop.
    let worker_backed = !is_local && server.hosted_backend().is_worker();
    if worker_backed
        && !server.links.online(computer)
        && write_viewer(&mut sink, Message::Text(screen_phase("waking").into()))
            .await
            .is_err()
    {
        // A viewer that stopped reading ends its watch like any other failed
        // write; the session must not wait for a screen nobody sees.
        end_session(&server, &session).await;
        end.finish("write_timeout");
        return;
    }
    // Frames the viewer sends before its Computer's channel exists are not
    // lost: the wait buffers them and the watch loop serves them in order.
    let mut buffered = std::collections::VecDeque::new();
    let mut buffered_bytes = 0;
    let (mut queue_rejected_changes, queue_rejected_generation) = match queue_rejected {
        Some((changes, generation)) => (Some(changes), generation),
        None => (None, None),
    };
    let link = match wait_for_link(
        &server,
        computer,
        SCREEN_ATTACH_LIMIT,
        PULL_WAIT_LIMIT,
        &mut sink,
        &mut stream,
        &mut buffered,
        &mut buffered_bytes,
        &mut cancelled,
        account,
        &credential,
        &mut revocations,
        wait_started,
        &mut queue_rejected_changes,
        queue_rejected_generation,
    )
    .await
    {
        LinkWait::Linked(link) => link,
        LinkWait::Draining(drain) => {
            // The Worker will not start while the policy refuses it: say why
            // now instead of reporting the Computer as merely offline after
            // the attach limit.
            log_viewer_refused(
                bot,
                computer,
                is_local,
                drain.code.screen_error_code(),
                wait_started,
            );
            let text = draining_refusal(&drain);
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish(drain.code.as_str());
            return;
        }
        LinkWait::Removed => {
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::Unauthorized,
                wait_started,
            );
            refuse_viewer(
                &mut sink,
                "this session was removed",
                Some(ScreenErrorCode::Unauthorized),
            )
            .await;
            end_session(&server, &session).await;
            end.finish("unauthorized");
            return;
        }
        LinkWait::PullFailed => {
            // The image download is what the watch was waiting for, and it
            // stopped. Saying so ends the watch now instead of leaving the
            // viewer on a screen that cannot start until someone retries.
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::ImagePullFailed,
                wait_started,
            );
            let text = screen_error_frame(
                "the computer runtime image could not be downloaded",
                ScreenErrorCode::ImagePullFailed,
            );
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish("image_pull_failed");
            return;
        }
        LinkWait::QueueExhausted => {
            // The Hosted Worker queue refused the start or the wait for a
            // slot ran out: say the Desktop is busy instead of reporting the
            // Computer as merely offline after the attach limit.
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::QueueExhausted,
                wait_started,
            );
            let text = screen_error_frame(
                crate::workers::QUEUE_EXHAUSTED_MESSAGE,
                ScreenErrorCode::QueueExhausted,
            );
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish("queue_exhausted");
            return;
        }
        LinkWait::ClientClosed => {
            end_session(&server, &session).await;
            end.finish("client_closed");
            return;
        }
        LinkWait::WriteTimeout => {
            end_session(&server, &session).await;
            end.finish("write_timeout");
            return;
        }
        LinkWait::Unavailable => {
            if server.is_closed() && server.pod_draining() {
                // The Space closed for a drain while this watch still waits for
                // its Computer: answer the restart code so the page reconnects
                // to the new Owner instead of reporting an offline Computer.
                let _ = write_viewer(&mut sink, super::socket::stopping_close(true)).await;
                end_session(&server, &session).await;
                end.finish("server_stopping");
                return;
            }
            // The wait ends on a timeout, a stop, or a move that cancelled the
            // session. Only the Bot's assignment says which reason the viewer
            // gets: a Bot that left is not an offline Computer.
            let moved = {
                let Ok(state) = server.state.read() else {
                    discard_viewer_session(&server, &session);
                    end.finish("state_locked");
                    return;
                };
                state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
            };
            let (code, reason) = if moved {
                (ScreenErrorCode::Moved, "the Bot moved")
            } else {
                (ScreenErrorCode::Offline, "the Computer is offline")
            };
            log_viewer_refused(bot, computer, is_local, code, wait_started);
            let text = screen_error_frame(reason, code);
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish(code.as_str());
            return;
        }
    };
    // The Bot may have moved while this watch waited for its Computer: the
    // last word on that belongs to the move's own lock, so the assignment, the
    // session's cancel signal, and the request are settled in one step.
    {
        let _assignment = server.locks.computer_assignments().await;
        let current = {
            let Ok(state) = server.state.read() else {
                discard_viewer_session(&server, &session);
                end.finish("state_locked");
                return;
            };
            state.bots.get(&bot).map(|bot| bot.computer)
        };
        if current != Some(computer) || *cancelled.borrow() {
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::Moved,
                wait_started,
            );
            let text = screen_error_frame("the Bot moved", ScreenErrorCode::Moved);
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish("moved");
            return;
        }
        // An asleep worker's screen was a deployment default. The channel
        // that actually woke must offer the screen before it gets this request.
        if link.declared_screen() == Some(false) || (is_local && !link.supports_local_viewing()) {
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::NoScreen,
                wait_started,
            );
            end_session(&server, &session).await;
            refuse_viewer(
                &mut sink,
                "this Computer has no screen",
                Some(ScreenErrorCode::NoScreen),
            )
            .await;
            end.finish("no_screen");
            return;
        }
        if !link.notify(HostFrame::ScreenOpen {
            session: session.clone(),
            bot: bot.to_string(),
        }) {
            log_viewer_refused(
                bot,
                computer,
                is_local,
                ScreenErrorCode::NotTakingWork,
                wait_started,
            );
            let text = screen_error_frame(
                "the Computer is not taking new work",
                ScreenErrorCode::NotTakingWork,
            );
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            end.finish("not_taking_work");
            return;
        }
    }
    // Every viewer, read-only included, learns once what the daemon behind
    // its screen can receive before any control state arrives. The Computer
    // already has this session's ScreenOpen, so the capabilities describe the
    // channel that will serve it; a daemon that declared none reports false.
    let capabilities = viewer_capabilities(&link, is_local);
    if write_viewer(&mut sink, Message::Text(capabilities.into()))
        .await
        .is_err()
    {
        end_session(&server, &session).await;
        link.notify(HostFrame::ScreenClose {
            session: session.clone(),
        });
        end.finish("write_timeout");
        return;
    }
    // The channel is up and the Computer was asked for this screen: the wait
    // from here is the desktop and browser starting. The frame is written
    // after the assignment lock is dropped, so a viewer that stopped reading
    // cannot hold a Bot's move behind it.
    if worker_backed
        && write_viewer(
            &mut sink,
            Message::Text(screen_phase("starting_desktop").into()),
        )
        .await
        .is_err()
    {
        end_session(&server, &session).await;
        link.notify(HostFrame::ScreenClose {
            session: session.clone(),
        });
        end.finish("write_timeout");
        return;
    }
    let read_only = is_local && !link.supports_local_control();
    let local_viewer = is_local.then(|| server.links.local_viewer(&link));
    let mut link_closed = link.closed_signal();
    // A viewer that reconnected inside its account's grace keeps the screen:
    // its new session routes the input from the first event, and both ends
    // are told what the Space holds now. The control's guard is held from the
    // decision through the Computer's notice, so a release that raced the
    // reconnection is ordered before or after the whole step and the Computer
    // is never told about a hold that already ended. The grace deadline is
    // checked under the same guard: a grace that ended grants nothing.
    let mut had_control = false;
    if inherited_control && !read_only {
        #[cfg(any(test, feature = "test-support"))]
        let outcome = inherit_control_with_pause(&server, &session, pause_inherit).await;
        #[cfg(not(any(test, feature = "test-support")))]
        let outcome = inherit_control(&server, &session).await;
        let controls_now = matches!(outcome, InheritOutcome::Inherited);
        had_control = controls_now;
        let text = crate::screens::control_state(controls_now);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
    }
    // Everything the loop does with the viewer's identity goes through its
    // session; the loop itself only decides which event is next and owns the
    // timer that sends a coalesced pointer position.
    let mut watch = ViewerSession {
        server: Arc::clone(&server),
        link: Arc::clone(&link),
        session: session.clone(),
        login: credential,
        computer,
        bot,
        is_local,
        wait_started,
        sink,
        pointer: crate::screens::PointerThrottle::new(server.screens.pointer_interval()),
        flushing: false,
        had_control,
    };
    let flush = tokio::time::sleep(std::time::Duration::from_secs(3600));
    tokio::pin!(flush);
    // A viewer that never hears from its Computer says so instead of waiting
    // forever: starting a desktop is slow, but not this slow.
    let mut attaching = true;
    let deadline = tokio::time::sleep(SCREEN_ATTACH_LIMIT);
    tokio::pin!(deadline);
    let mut picture_closed_pending = false;
    let picture_closed_deadline = tokio::time::sleep(PICTURE_CLOSED_GRACE);
    tokio::pin!(picture_closed_deadline);
    // The picture's bytes are opaque RFB, so the Space cannot drop stale
    // frames or read frame boundaries. Its lag signal is how long each chunk
    // takes to write to the viewer; the policy turns that into a quality ask
    // or a reconnect request without touching the byte stream. Only Hosted
    // screens negotiate this quality: a Local daemon streams its own RFB,
    // which has no JPEG quality setting for the Space to ask it to lower.
    let mut flow = (!is_local).then(crate::screens::FlowPolicy::new);
    // A screen may outlive the Session that opened it. Its revocation
    // broadcast usually ends the watch first, but an absolute expiry has no
    // broadcast; this read-only check catches it.
    let mut liveness = tokio::time::interval(std::time::Duration::from_secs(30));
    // The unload path closes the runtime only after the Space's checkpoint is
    // durable; this stop then ends the watch with a 1012 below.
    let mut stopping = server.subscribe_stopping();
    let mut bytes_to_viewer: u64 = 0;
    let mut bytes_to_computer: u64 = 0;
    let mut had_first_bytes = false;
    let mut end_reason: &'static str = "client_closed";
    loop {
        if server.is_closed() {
            end_reason = "server_stopping";
            break;
        }
        tokio::select! {
            // Control events outrank pictures: a full picture queue must never
            // delay a takeover, refusal, error, or stop notice behind it.
            biased;
            event = control_events.recv() => match event {
                Some(crate::screens::ScreenEvent::Failed(reason)) => {
                    log_viewer_failed(bot, computer, is_local, &reason, wait_started);
                    let text = screen_error_frame(&reason, ScreenErrorCode::DesktopFailed);
                    let _ = watch.write_bounded(Message::Text(text.into())).await;
                    end_reason = "computer_failed";
                    break;
                }
                Some(crate::screens::ScreenEvent::InputRejected(reason)) => {
                    // One event the Computer refused leaves the screen and its
                    // control in place: the viewer reads the reason and keeps
                    // its watch.
                    let text = screen_error_frame(&reason, ScreenErrorCode::InputRejected);
                    let _ = watch.write_bounded(Message::Text(text.into())).await;
                }
                Some(crate::screens::ScreenEvent::Moved) => {
                    log_viewer_refused(bot, computer, is_local, ScreenErrorCode::Moved, wait_started);
                    let text = screen_error_frame("the Bot moved", ScreenErrorCode::Moved);
                    let _ = watch.write_bounded(Message::Text(text.into())).await;
                    end_reason = "moved";
                    break;
                }
                Some(crate::screens::ScreenEvent::PictureClosed) => {
                    if !picture_closed_pending {
                        picture_closed_pending = true;
                        picture_closed_deadline
                            .as_mut()
                            .reset(tokio::time::Instant::now() + PICTURE_CLOSED_GRACE);
                    }
                }
                Some(crate::screens::ScreenEvent::Stopped) | None => {
                    end_reason =
                        finish_computer_stopped(&mut watch, &server, attaching, bytes_to_viewer)
                            .await;
                    break;
                }
                Some(crate::screens::ScreenEvent::ControlReleased) => {
                    if watch.control_released().await.is_err() {
                        end_reason = "write_timeout";
                        break;
                    }
                }
            },
            _ = liveness.tick() => {
                if watch.refuse_if_ended(account).await {
                    end_reason = "unauthorized";
                    break;
                }
            }
            revoked = revocations.recv() => {
                let removed = super::sessions::revocation_ends_read_only(
                    &server,
                    account,
                    &watch.login,
                    revoked,
                )
                .await;
                if removed {
                    log_viewer_refused(
                        bot,
                        computer,
                        is_local,
                        ScreenErrorCode::Unauthorized,
                        wait_started,
                    );
                    watch
                        .refuse(
                            "this session was removed",
                            Some(ScreenErrorCode::Unauthorized),
                        )
                        .await;
                    // The cleanup below ends the session and tells the
                    // Computer, exactly as any other end of the watch does.
                    end_reason = "unauthorized";
                    break;
                }
                continue;
            }
            message = next_viewer_message(&mut stream, &mut buffered) => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    // Once the picture socket has closed, `from_viewer` is
                    // dropped: ignore trailing RFB frames during the grace
                    // window so `to_computer.send` does not turn an incoming
                    // `ScreenFailed` into a `write_timeout`.
                    if picture_closed_pending {
                        continue;
                    }
                    // A Computer that stopped reading must not stall the loop:
                    // the session ends instead, which is also what releases
                    // its worker.
                    match tokio::time::timeout(
                        SCREEN_WRITE_LIMIT,
                        to_computer.send(bytes.to_vec()),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            bytes_to_computer =
                                bytes_to_computer.saturating_add(bytes.len() as u64);
                        }
                        Ok(Err(_)) => {
                            // `serve_screen_line` dropped `from_viewer` concurrently
                            // on picture EOF before `PictureClosed` was polled: arm
                            // the grace window instead of turning an incoming
                            // `ScreenFailed` into a `write_timeout`.
                            if !picture_closed_pending {
                                picture_closed_pending = true;
                                picture_closed_deadline
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + PICTURE_CLOSED_GRACE);
                            }
                            continue;
                        }
                        Err(_) => {
                            end_reason = "write_timeout";
                            break;
                        }
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if picture_closed_pending {
                        continue;
                    }
                    let Ok(frame) =
                        serde_json::from_str::<crate::screens::ViewerFrame>(text.as_str())
                    else {
                        continue;
                    };
                    // A Session can reach its absolute end between heartbeats.
                    // Check without extending it before any frame can change
                    // control or reach the Computer.
                    if watch.refuse_if_ended(account).await {
                        end_reason = "unauthorized";
                        break;
                    }
                    if is_local && !link.supports_local_control() {
                        watch
                            .refuse(
                                "this Local screen is read-only",
                                Some(ScreenErrorCode::ReadOnly),
                            )
                            .await;
                        continue;
                    }
                    match frame {
                        crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Claim,
                        } => watch.claim(account).await,
                        crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Release,
                        } => watch.release().await,
                        crate::screens::ViewerFrame::Input { event } => {
                            if let Some(due) = watch.on_input(event).await {
                                flush.as_mut().reset(due);
                            }
                        }
                        crate::screens::ViewerFrame::VaultFill { entry, field } => {
                            watch.on_vault_fill(account, &entry, &field).await;
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    break;
                }
                Some(Err(_)) => {
                    break;
                }
                // A heartbeat or a control frame is not part of the picture;
                // the picture travels as bytes only.
                Some(Ok(_)) => {}
            },
            () = &mut flush, if watch.flushing => {
                match watch.on_flush(account).await {
                    FlushOutcome::Continue => {}
                    FlushOutcome::RetryAt(due) => flush.as_mut().reset(due),
                    FlushOutcome::Ended => {
                        end_reason = "unauthorized";
                        break;
                    }
                }
            }
            () = &mut deadline, if attaching && !picture_closed_pending => {
                log_viewer_not_started(bot, computer, is_local, wait_started);
                let text =
                    screen_error_frame("the screen did not start", ScreenErrorCode::NotStarted);
                let _ = watch.write_bounded(Message::Text(text.into())).await;
                end_reason = "not_started";
                break;
            }
            () = &mut picture_closed_deadline, if picture_closed_pending => {
                end_reason =
                    finish_computer_stopped(&mut watch, &server, attaching, bytes_to_viewer).await;
                break;
            }
            _ = link_closed.changed() => {
                end_reason = "computer_link_closed";
                if should_send_screen_disconnected(
                    server.is_closed(),
                    attaching,
                    bytes_to_viewer,
                ) {
                    let _ = watch
                        .write_bounded(Message::Text(screen_disconnected_frame().into()))
                        .await;
                }
                break;
            }
            _ = stopping.recv() => {
                end_reason = "server_stopping";
                break;
            }
            _ = cancelled.changed() => {
                // A move ends the session by cancelling it. Tell a viewer
                // that was already watching why, instead of dropping its
                // connection without a word. The `Moved` event and this
                // cancellation race, so either path sends the same frame.
                let moved = {
                    let Ok(state) = server.state.read() else {
                    discard_viewer_session(&server, &session);
                    end_reason = "state_locked";
                    break;
                };
                    state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
                };
                if moved {
                    log_viewer_refused(bot, computer, is_local, ScreenErrorCode::Moved, wait_started);
                    let text = screen_error_frame("the Bot moved", ScreenErrorCode::Moved);
                    let _ = watch.write_bounded(Message::Text(text.into())).await;
                    end_reason = "moved";
                } else {
                    end_reason = "session_cancelled";
                }
                break;
            }
            bytes = to_viewer.recv() => match bytes {
                Some(bytes) => {
                    // The first non-empty picture bytes are the one live
                    // milestone; `attaching` flips only once.
                    if attaching && !bytes.is_empty() {
                        log_viewer_live(bot, computer, is_local, wait_started, bytes.len());
                    }
                    if !bytes.is_empty() {
                        had_first_bytes = true;
                    }
                    attaching = false;
                    let bytes_len = bytes.len();
                    // Time the write to the viewer. A chunk the viewer's
                    // socket cannot take promptly is the Space's only lag
                    // signal, because the RFB bytes must be relayed whole and
                    // in order. The write is bounded: a viewer that stopped
                    // reading fails the write and leaves through the teardown
                    // below instead of holding its session forever.
                    // Pull any test-scripted write latency before sending the
                    // chunk on the socket so receiving the chunk on the viewer
                    // establishes happens-before against later test scripts.
                    let scripted_took = if flow.is_some() {
                        scripted_picture_write_latency(bot)
                    } else {
                        None
                    };
                    let took = match watch.send_picture(bytes).await {
                        Ok(took) => took,
                        Err(()) => {
                            end_reason = "write_timeout";
                            break;
                        }
                    };
                    bytes_to_viewer = bytes_to_viewer.saturating_add(bytes_len as u64);
                    if let Some(flow) = flow.as_mut() {
                        let took = scripted_took.unwrap_or(took);
                        match flow.observe_chunk(bytes_len, took) {
                            crate::screens::FlowAction::None => {}
                            crate::screens::FlowAction::LowerQuality { quality } => {
                                // The watch stays alive: the viewer lowers the
                                // picture it asks for while the Desktop keeps
                                // sending through this same watch.
                                let text = crate::screens::flow_lower_quality(quality);
                                if watch.write_bounded(Message::Text(text.into())).await.is_err()
                                {
                                    end_reason = "write_timeout";
                                    break;
                                }
                            }
                            crate::screens::FlowAction::Reconnect => {
                                // Tell the viewer why the picture ends, then
                                // leave through the ordinary teardown below,
                                // so control grace and ScreenClose are
                                // unchanged.
                                let text = crate::screens::flow_reconnect("lagging");
                                let _ = watch
                                    .write_bounded_within(
                                        FLOW_RECONNECT_WRITE_LIMIT,
                                        Message::Text(text.into()),
                                    )
                                    .await;
                                end_reason = "lagging";
                                break;
                            }
                        }
                    }
                }
                None => {
                    end_reason = "computer_stopped";
                    if should_send_screen_disconnected(
                        server.is_closed(),
                        attaching,
                        bytes_to_viewer,
                    ) {
                        let _ = watch
                            .write_bounded(Message::Text(screen_disconnected_frame().into()))
                            .await;
                    }
                    break;
                }
            },
        }
    }
    end.bytes_to_viewer = bytes_to_viewer;
    end.bytes_to_computer = bytes_to_computer;
    end.had_first_bytes = had_first_bytes;
    end.had_control = watch.had_control || server.screens.controls(&session);
    end.finish(end_reason);
    drop(local_viewer);
    #[cfg(any(test, feature = "test-support"))]
    pause_viewer_teardown(bot).await;
    // A Space that closed for a drain ends the watch with the standard 1012,
    // so the browser reconnects silently to the new Owner instead of showing a
    // drop. During the drain's safe-point wait (`!is_closed()`), ordinary
    // endings such as a Bot move still report their real reason.
    if server.is_closed() && server.pod_draining() {
        let _ = write_viewer(&mut watch.sink, super::socket::stopping_close(true)).await;
    }
    // The session leaves with the connection: nothing a viewer's watch
    // registered may outlive it. Control its account holds starts its grace
    // instead of ending: a reload or a network drop keeps the screen.
    end_session(&server, &session).await;
    // The Computer ends its own side when the screen's connection closes; the
    // close frame is for a Computer still starting a desktop for this session.
    link.notify(HostFrame::ScreenClose {
        session: session.clone(),
    });
}

/// Sends the terminal notice when the Computer stopped the screen (or its
/// picture socket closed without a follow-up `ScreenFailed` frame).
async fn finish_computer_stopped(
    watch: &mut ViewerSession,
    server: &SpaceServer,
    attaching: bool,
    bytes_to_viewer: u64,
) -> &'static str {
    if watch.is_local && !watch.link.supports_local_control() {
        log_viewer_refused(
            watch.bot,
            watch.computer,
            watch.is_local,
            ScreenErrorCode::NoScreen,
            watch.wait_started,
        );
        watch
            .refuse(
                "the Local screen is unavailable",
                Some(ScreenErrorCode::NoScreen),
            )
            .await;
        "no_screen"
    } else {
        if should_send_screen_disconnected(server.is_closed(), attaching, bytes_to_viewer) {
            let _ = watch
                .write_bounded(Message::Text(screen_disconnected_frame().into()))
                .await;
        }
        "computer_stopped"
    }
}

/// Forwards one viewer input event to a Computer.
///
/// Returns whether the frame entered the Computer's bounded queue: a queue
/// that cannot take a key or a button ends the input session instead of
/// pretending the event was delivered.
fn notify_control(
    link: &crate::computer_link::ComputerLink,
    session: &str,
    bot: Id,
    event: neha_computer::channel::ControlEvent,
) -> bool {
    link.notify(HostFrame::Control {
        session: session.to_owned(),
        bot: bot.to_string(),
        event,
    })
}

/// What forwarding one viewer input event did.
#[derive(Clone, Copy)]
enum Forwarded {
    /// The Computer's bounded queue took the frame.
    Sent,
    /// The session no longer controls its screen: the frame is not owed.
    NotControlling,
    /// The Computer's queue could not take the frame.
    Lost,
}

/// Forwards one input event while the session still holds its screen at the
/// moment the frame leaves.
///
/// The receive-time check alone is not enough: a coalesced pointer move waits
/// for its interval, and another client can release the screen in between.
/// The control guard orders this check and send with every control change, so
/// a delayed move never leaves after the control ended.
async fn forward_control(
    server: &Arc<SpaceServer>,
    link: &crate::computer_link::ComputerLink,
    session: &str,
    computer: Id,
    bot: Id,
    event: neha_computer::channel::ControlEvent,
) -> Forwarded {
    let Ok(ordering) = server.screens.lock_control(computer, bot).await else {
        // A poisoned projection has already closed the Space: forwarding input
        // would act on ownership the Space can no longer vouch for.
        return Forwarded::NotControlling;
    };
    if !server.screens.controls(session)
        || !crate::screens::control::session_can_control(server, session, computer)
    {
        return Forwarded::NotControlling;
    }
    let sent = notify_control(link, session, bot, event);
    drop(ordering);

    if sent {
        Forwarded::Sent
    } else {
        Forwarded::Lost
    }
}

/// Returns the one capabilities frame a viewer learns what its Computer's
/// daemon can receive.
///
/// The fields are the daemon's greeting, not a guess: a daemon that declared
/// no text input or horizontal axis reports false, and a daemon that named no
/// operating system leaves the field out. A Vault fill is typed as a text
/// event into a controlled screen, so it also needs the daemon's text
/// capability and, on a Local screen, local control.
fn viewer_capabilities(link: &crate::computer_link::ComputerLink, is_local: bool) -> String {
    let text = link.supports_text_input();
    // A Vault fill is typed as a text event into the controlled screen: it
    // needs a daemon that takes text input and a screen the viewer may
    // control. A read-only Local screen cannot be controlled, so it reports
    // no Vault fill even when its daemon accepts text.
    let vault_fill = (!is_local || link.supports_local_control()) && text;
    let mut frame = serde_json::json!({
        "type": "capabilities",
        "text": text,
        "wheel_x": link.supports_horizontal_wheel(),
        "vault_fill": vault_fill,
    });
    if let Some(os) = link.platform_os() {
        frame["os"] = serde_json::json!(os);
    }
    frame.to_string()
}

/// Returns why one text submission is invalid, or `None` when it may be sent.
///
/// A text submission is one event: an empty text, one over the character or
/// UTF-8 byte bound, or one carrying a control character other than newline or
/// tab is refused instead of being truncated or forwarded.
fn control_text_error(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        return Some("text input cannot be empty");
    }
    if text.chars().count() > MAX_CONTROL_TEXT_CHARS {
        return Some("text input is too long");
    }
    if text.len() > MAX_CONTROL_TEXT_BYTES {
        return Some("text input is too long");
    }
    if text
        .chars()
        .any(|character| character.is_control() && character != '\n' && character != '\t')
    {
        return Some("text input cannot contain control characters");
    }
    None
}

/// Returns the X keysyms an older daemon can type for `text`, or `None` when
/// some character needs a key it cannot type.
fn text_fallback_keysyms(text: &str) -> Option<Vec<u32>> {
    text.chars()
        .map(|character| match character {
            '\n' => Some(0xff0d),
            '\t' => Some(0xff09),
            ' '..='~' => Some(character as u32),
            _ => None,
        })
        .collect()
}

/// One viewer's watch of a screen: the session it opened, the Computer's
/// channel, the stream back to the page, and the pointer it coalesces.
///
/// The loop in [`serve_viewer`] decides which event is next and owns the
/// timer; every control transition and input event is one method here, so the
/// rules about who holds the screen and what may leave are read in one place.
struct ViewerSession {
    server: Arc<SpaceServer>,
    link: Arc<crate::computer_link::ComputerLink>,
    session: String,
    /// The sign-in that opened this watch, including its credential source.
    login: crate::identity::Session,
    computer: Id,
    bot: Id,
    /// Whether this watch shows a Local Computer's screen.
    is_local: bool,
    /// When the watch's wait began, for its lifecycle logs.
    wait_started: std::time::Instant,
    sink: futures_util::stream::SplitSink<WebSocket, Message>,
    /// Coalesces pointer motion: a timer sends the freshest waiting position
    /// once the interval passes, and every other event flushes it first.
    pointer: crate::screens::PointerThrottle,
    /// Whether a position waits for the loop's timer.
    flushing: bool,
    /// Whether this watch ever held control of its screen.
    had_control: bool,
}

/// What the loop does after its timer woke the session.
enum FlushOutcome {
    /// The due position left, or nothing waited: no new timer.
    Continue,
    /// The timer woke early: the position waits for the rest of its interval.
    RetryAt(tokio::time::Instant),
    /// The Session ended: the watch is over.
    Ended,
}

impl ViewerSession {
    /// Claims the screen for the viewer and answers on its stream.
    ///
    /// A viewer that holds the screen is told so and starts from a fresh
    /// pointer; every refusal says why, so the page can name what stands in
    /// its way.
    async fn claim(&mut self, account: Id) {
        #[cfg(any(test, feature = "test-support"))]
        let outcome =
            claim_control_with_pause(&self.server, &self.session, account, pause_claim).await;
        #[cfg(not(any(test, feature = "test-support")))]
        let outcome = claim_control(&self.server, &self.session, account).await;
        match outcome {
            ClaimOutcome::Claimed | ClaimOutcome::AlreadyHeld | ClaimOutcome::TakenOver => {
                self.pointer.reset();
                self.flushing = false;
                self.had_control = true;
                self.tell_control(true).await;
            }
            ClaimOutcome::Refused(refusal) => {
                self.refuse(&refusal.to_string(), Some(ScreenErrorCode::Taken))
                    .await;
            }
            ClaimOutcome::ReadOnly => {
                self.refuse(
                    "this Local screen is read-only",
                    Some(ScreenErrorCode::ReadOnly),
                )
                .await;
            }
            ClaimOutcome::Unrecorded => {
                self.refuse("the screen's control could not be recorded", None)
                    .await;
            }
        }
    }

    /// Releases the screen for the viewer and answers on its stream.
    async fn release(&mut self) {
        // A position the viewer moved to but did not send before leaving
        // control is not theirs to move.
        self.pointer.reset();
        self.flushing = false;
        match release_control(&self.server, &self.session).await {
            ReleaseOutcome::Released | ReleaseOutcome::AlreadyFree => {
                self.tell_control(false).await;
            }
            ReleaseOutcome::Unrecorded => {
                self.refuse("the screen's control could not be recorded", None)
                    .await;
            }
        }
    }

    /// Handles one input event and returns when the loop's timer must fire.
    async fn on_input(
        &mut self,
        event: neha_computer::channel::ControlEvent,
    ) -> Option<tokio::time::Instant> {
        // A viewer without control moves nothing: its input is dropped
        // silently.
        if !self.server.screens.controls(&self.session) {
            return None;
        }
        // Match by reference so a text event keeps ownership of its plaintext
        // until the event drops and clears it; moving the string out of a
        // ControlEvent would also be rejected once it clears its text on drop.
        match &event {
            neha_computer::channel::ControlEvent::Pointer { x, y } => {
                let now = std::time::Instant::now();
                return if let Some(position) = self.pointer.offer(*x, *y, now) {
                    let sent = matches!(
                        self.forward(neha_computer::channel::ControlEvent::Pointer {
                            x: position.0,
                            y: position.1,
                        })
                        .await,
                        Forwarded::Sent
                    );
                    if !sent {
                        self.pointer.reset();
                        self.flushing = false;
                    }
                    None
                } else if let Some(wait) = self.pointer.wait(now) {
                    self.flushing = true;
                    Some(tokio::time::Instant::now() + wait)
                } else {
                    None
                };
            }
            neha_computer::channel::ControlEvent::Text { text } => {
                return self.on_text(text).await;
            }
            neha_computer::channel::ControlEvent::Wheel { delta, dx } => {
                // The Space bounds one wheel event and never sends a horizontal
                // axis to a daemon that cannot take it. A wheel that turns
                // neither way is not forwarded at all.
                let delta = (*delta).clamp(-10, 10);
                let dx = if self.link.supports_horizontal_wheel() {
                    (*dx).clamp(-10, 10)
                } else {
                    0
                };
                if delta == 0 && dx == 0 {
                    return None;
                }
                self.forward_ordered(neha_computer::channel::ControlEvent::Wheel { delta, dx })
                    .await;
                return None;
            }
            _ => {}
        }
        self.forward_ordered(event).await;
        None
    }

    /// Validates and forwards one text submission.
    ///
    /// A daemon that accepts a text event gets the string as one event. An
    /// older daemon gets the keys it can type for each character, and a text
    /// with any character it cannot type is refused instead of silently
    /// dropping part of it.
    async fn on_text(&mut self, text: &str) -> Option<tokio::time::Instant> {
        if let Some(reason) = control_text_error(text) {
            self.refuse(reason, Some(ScreenErrorCode::InvalidInput))
                .await;
            return None;
        }
        if self.link.supports_text_input() {
            self.forward_ordered(neha_computer::channel::ControlEvent::Text {
                text: text.to_owned(),
            })
            .await;
            return None;
        }
        let Some(keysyms) = text_fallback_keysyms(text) else {
            self.refuse(
                "this Computer cannot type these characters; update the Computer to send text input",
                Some(ScreenErrorCode::TextUnsupported),
            )
            .await;
            return None;
        };
        // A text submission is one action behind the position the viewer had
        // moved to, so the waiting pointer move goes first, once.
        let mut forwarded = self.flush_pointer().await;
        if matches!(forwarded, Forwarded::Sent) {
            'keys: for keysym in keysyms {
                for pressed in [true, false] {
                    forwarded = self
                        .forward(neha_computer::channel::ControlEvent::Key { keysym, pressed })
                        .await;
                    if !matches!(forwarded, Forwarded::Sent) {
                        break 'keys;
                    }
                }
            }
        }
        self.settle_forward(forwarded).await;
        None
    }

    /// Types one field of the viewer's own Vault entry into its screen.
    ///
    /// The plaintext never returns to the viewer: it is resolved in the Space
    /// and forwarded as one text event through the same ordered path as viewer
    /// input. Every refusal keeps the watch and its control in place.
    async fn on_vault_fill(&mut self, account: Id, entry: &str, field: &str) {
        if !self.server.screens.controls(&self.session)
            || !crate::screens::control::session_can_control(
                &self.server,
                &self.session,
                self.computer,
            )
        {
            self.refuse(
                "this session does not control the screen",
                Some(ScreenErrorCode::NotControlling),
            )
            .await;
            return;
        }
        if !self.link.supports_text_input() {
            self.refuse(
                "this Computer cannot type text; update the Computer to send text input",
                Some(ScreenErrorCode::TextUnsupported),
            )
            .await;
            return;
        }
        let resolved = match crate::vault::resolve_owner_vault_field(
            self.server.store.backend(),
            &self.server.state,
            self.server.secrets.as_ref(),
            account,
            entry,
            field,
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(reason) => {
                self.refuse(&reason, Some(ScreenErrorCode::VaultFillFailed))
                    .await;
                return;
            }
        };
        let text = resolved.value;
        // The resolved field already fits the typing bound; the text input
        // rule stays the authority on what may leave as one text event.
        if let Some(reason) = control_text_error(&text) {
            self.refuse(reason, Some(ScreenErrorCode::VaultFillFailed))
                .await;
            return;
        }
        let forwarded = self
            .forward_ordered(neha_computer::channel::ControlEvent::Text {
                text: text.to_string(),
            })
            .await;
        if matches!(forwarded, Forwarded::NotControlling) {
            // Control ended while the Vault field was being read: the text was
            // never owed to the desktop, and the viewer learns why.
            self.refuse(
                "this session does not control the screen",
                Some(ScreenErrorCode::NotControlling),
            )
            .await;
        }
    }

    /// Forwards one non-pointer event behind the position it was made at.
    async fn forward_ordered(&mut self, event: neha_computer::channel::ControlEvent) -> Forwarded {
        // A click, a wheel turn, a key, or a text submission stays behind the
        // position it was made at. The flush is three-way: a queue that cannot
        // take the waiting move loses the ordered transition too, and a key or
        // button the desktop never hears must end the session instead of being
        // reported as delivered.
        let mut forwarded = self.flush_pointer().await;
        if matches!(&forwarded, Forwarded::Sent) {
            forwarded = self.forward(event).await;
        }
        self.settle_forward(forwarded).await;
        forwarded
    }

    /// Sends the pointer move the throttle was holding, if one waits.
    async fn flush_pointer(&mut self) -> Forwarded {
        let Some(position) = self.pointer.flush(std::time::Instant::now()) else {
            return Forwarded::Sent;
        };
        self.forward(neha_computer::channel::ControlEvent::Pointer {
            x: position.0,
            y: position.1,
        })
        .await
    }

    /// Settles what forwarding one or more input events did.
    async fn settle_forward(&mut self, forwarded: Forwarded) {
        match forwarded {
            Forwarded::Sent => {}
            Forwarded::NotControlling => {
                self.pointer.reset();
                self.flushing = false;
            }
            Forwarded::Lost => {
                // A key or button the bounded queue cannot take ends the input
                // session: the desktop may be left holding it, and reporting
                // success would hide that.
                self.pointer.reset();
                self.flushing = false;
                match self.end_lost_input().await {
                    // Ended or already free, the page hears the same: its
                    // keyboard and mouse no longer reach the desktop.
                    LostInputEnd::Ended | LostInputEnd::AlreadyFree => {
                        self.tell_control(false).await;
                    }
                    // The record refused the end: the viewer keeps the control
                    // the Space still holds.
                    LostInputEnd::Unrecorded => {}
                }
            }
        }
    }

    /// Sends the position the timer was waiting for, or waits out the rest.
    async fn on_flush(&mut self, account: Id) -> FlushOutcome {
        self.flushing = false;
        if !viewer_session_alive(&self.server, account, &self.login).await {
            log_viewer_refused(
                self.bot,
                self.computer,
                self.is_local,
                ScreenErrorCode::Unauthorized,
                self.wait_started,
            );
            self.refuse(
                "this session was removed",
                Some(ScreenErrorCode::Unauthorized),
            )
            .await;
            return FlushOutcome::Ended;
        }
        let now = std::time::Instant::now();
        if let Some(position) = self.pointer.take_due(now) {
            // The ownership check happens when the frame would leave, not
            // when it was coalesced: a release in between must drop the
            // pending move instead of moving the desktop.
            let sent = matches!(
                self.forward(neha_computer::channel::ControlEvent::Pointer {
                    x: position.0,
                    y: position.1,
                })
                .await,
                Forwarded::Sent
            );
            if !sent {
                self.pointer.reset();
            }
            FlushOutcome::Continue
        } else if let Some(wait) = self.pointer.wait(now) {
            // The timer woke early: the position waits for the rest of its
            // interval rather than arriving inside it.
            self.flushing = true;
            FlushOutcome::RetryAt(tokio::time::Instant::now() + wait)
        } else {
            FlushOutcome::Continue
        }
    }

    /// Another client gave the screen back: a move the viewer made just
    /// before is not theirs to send any more, and the panel learns its
    /// keyboard and mouse no longer reach the desktop.
    async fn control_released(&mut self) -> Result<(), ()> {
        self.pointer.reset();
        self.flushing = false;
        let text = crate::screens::control_state(false);
        self.write_bounded(Message::Text(text.into())).await
    }

    /// Forwards one input event while the session still holds its screen.
    async fn forward(&self, event: neha_computer::channel::ControlEvent) -> Forwarded {
        forward_control(
            &self.server,
            &self.link,
            &self.session,
            self.computer,
            self.bot,
            event,
        )
        .await
    }

    async fn end_lost_input(&self) -> LostInputEnd {
        end_lost_input(&self.server, &self.session, self.computer, self.bot).await
    }

    /// Refuses on the viewer's stream when its Session ended, and says so.
    ///
    /// The periodic liveness tick and every frame use the uncached check
    /// without extending `last_seen`: a watching viewer that is idle must not
    /// keep its Session alive, and the stop belongs to the revocation
    /// broadcast or the Session's own absolute end.
    async fn refuse_if_ended(&mut self, account: Id) -> bool {
        if viewer_session_exists(&self.server, account, &self.login).await {
            return false;
        }
        log_viewer_refused(
            self.bot,
            self.computer,
            self.is_local,
            ScreenErrorCode::Unauthorized,
            self.wait_started,
        );
        self.refuse(
            "this session was removed",
            Some(ScreenErrorCode::Unauthorized),
        )
        .await;
        true
    }

    /// Writes one message to the viewer within the bounded viewer write
    /// limit.
    ///
    /// A viewer that stopped reading fails the write when that limit passes
    /// instead of holding the watch (and its session, control, and Computer)
    /// open. The limit is the Space's 10-second write limit in production; a
    /// test may shorten one Bot's limit to prove the stalled-write teardown
    /// without waiting.
    async fn write_bounded(&mut self, message: Message) -> Result<(), ()> {
        let limit = viewer_write_limit(self.bot);
        self.write_bounded_within(limit, message).await
    }

    /// Writes one message to the viewer within `limit`.
    async fn write_bounded_within(
        &mut self,
        limit: std::time::Duration,
        message: Message,
    ) -> Result<(), ()> {
        let bot = self.bot;
        let sink = &mut self.sink;
        let send = async {
            #[cfg(any(test, feature = "test-support"))]
            pause_viewer_write(bot).await;
            sink.send(message).await
        };
        let _ = bot;
        match tokio::time::timeout(limit, send).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(()),
        }
    }

    /// Writes one picture chunk to the viewer and returns how long the
    /// bounded write took.
    ///
    /// A chunk that cannot be written within the write limit fails and ends
    /// the watch through its ordinary teardown; a chunk that does complete is
    /// relayed whole and in order, never split or merged.
    async fn send_picture(&mut self, bytes: Vec<u8>) -> Result<std::time::Duration, ()> {
        let started = std::time::Instant::now();
        self.write_bounded(Message::Binary(bytes.into())).await?;
        Ok(started.elapsed())
    }

    /// Tells the viewer who holds its screen.
    async fn tell_control(&mut self, controls: bool) {
        let text = crate::screens::control_state(controls);
        let _ = write_viewer(&mut self.sink, Message::Text(text.into())).await;
    }

    /// Tells the viewer that a control frame changed nothing, and why.
    async fn refuse(&mut self, reason: &str, code: Option<ScreenErrorCode>) {
        refuse_viewer(&mut self.sink, reason, code).await;
    }
}

/// Reads whether the Session still exists, reusing the bounded positive
/// liveness cache on the high-frequency pointer path and never marking the
/// Host Session seen.
///
/// Every revocation evicts the matching entry immediately, and the watch loop
/// also closes on the revocation broadcast and the periodic uncached check, so
/// a cached hit never extends a removed Session's watch.
async fn viewer_session_alive(
    server: &SpaceServer,
    account: Id,
    login: &crate::identity::Session,
) -> bool {
    server
        .session_exists_cached(account, login)
        .await
        .unwrap_or(false)
}

/// Reads whether the Session still exists for the periodic and per-frame
/// check, reusing no positive cache and never marking the Host Session seen.
async fn viewer_session_exists(
    server: &SpaceServer,
    account: Id,
    login: &crate::identity::Session,
) -> bool {
    server
        .session_exists_with_source(account, login)
        .await
        .unwrap_or(false)
}

/// Waits for a Computer's channel, so a watch can wake a sleeping worker.
///
/// A Local first start pulls the Worker image before its container exists.
/// While that pull runs the wait tells the viewer, keeps the longer budget,
/// and if the pull fails it ends at once instead of leaving the viewer on a
/// screen that cannot start. The read half of the socket is watched too: a
/// viewer that closes its panel ends the wait at once, so the watch stops
/// counting as Worker demand instead of holding the Computer for the whole
/// pull budget.
#[allow(clippy::too_many_arguments)]
async fn wait_for_link(
    server: &Arc<SpaceServer>,
    computer: Id,
    limit: std::time::Duration,
    pull_limit: std::time::Duration,
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    buffered: &mut std::collections::VecDeque<Message>,
    buffered_bytes: &mut usize,
    cancelled: &mut tokio::sync::watch::Receiver<bool>,
    account: Id,
    login: &crate::identity::Session,
    revocations: &mut broadcast::Receiver<Id>,
    wait_started: std::time::Instant,
    queue_rejected_changes: &mut Option<tokio::sync::watch::Receiver<u64>>,
    queue_rejected_generation: Option<u64>,
) -> LinkWait {
    // Subscribe before the first look: a channel that comes up between the
    // check and the wait would otherwise leave the viewer waiting for an
    // event that already happened.
    let mut link_changes = server.links.changes();
    // A stop ends a watch that has not seen its Computer yet. Without this,
    // an offline viewer would hold the Space through the whole attach limit.
    let mut stopping = server.subscribe_stopping();
    let worker_runtime = server.worker_runtime.clone();
    // Subscribe to pull and drain transitions before the first state read: a
    // transition between the read and the wait would otherwise be missed.
    let mut pull_changes = worker_runtime
        .as_ref()
        .map(|runtime| runtime.pull_changes());
    // A drain that starts while the watch waits is a refusal, not a slow
    // start: subscribe before the first read so it cannot land in between.
    let mut drain_changes = worker_runtime
        .as_ref()
        .map(|runtime| runtime.drain_changes());
    let started = tokio::time::Instant::now().into_std();
    // A restoring Workspace gets the relaxed five-minute restore budget, an
    // archiving one the archive timeout plus the restore budget; every
    // ordinary wake keeps the 60-second attach window.
    let attach = worker_runtime
        .as_ref()
        .and_then(|runtime| runtime.workspace_wake_timeout(computer))
        .map_or(limit, |budget| budget.max(limit));
    let mut window = WaitWindow::new(started, attach, pull_limit);
    let mut told_pulling = false;
    let mut told_queued = false;
    loop {
        if let Some(runtime) = &worker_runtime
            && let Some(drain) = runtime.drain(computer)
        {
            return LinkWait::Draining(drain);
        }
        if let Some(link) = server.links.link(computer) {
            return LinkWait::Linked(link);
        }
        if let Some(runtime) = &worker_runtime {
            // A failure observed before this watch opened is a cached answer
            // from an earlier attempt: the Supervisor may already be pulling
            // again. Only a failure this watch observed is terminal for it.
            if let Some((failure, at)) = runtime.pull_failure(computer)
                && at >= wait_started
            {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.image.pull_failed",
                    computer_id = %computer,
                    error_message = scrub_error(&failure).as_str(),
                    "a waiting viewer ended because the Worker image pull failed"
                );
                return LinkWait::PullFailed;
            }
            // A queue refusal recorded after this watch opened ends the wait
            // at once with the stable busy message instead of waiting out the
            // attach or queue budget.
            if let Some((_message, generation)) = runtime.queue_rejected(computer)
                && Some(generation) != queue_rejected_generation
            {
                return LinkWait::QueueExhausted;
            }
            let pulling = runtime.pulling(computer);
            let queued = runtime.phase(computer) == crate::workers::WorkerPhase::Queued;
            window.observe(pulling, queued, tokio::time::Instant::now().into_std());
            if pulling && !told_pulling {
                if write_viewer(sink, Message::Text(screen_phase("pulling_image").into()))
                    .await
                    .is_err()
                {
                    return LinkWait::WriteTimeout;
                }
                told_pulling = true;
            }
            if queued && !told_queued {
                if write_viewer(sink, Message::Text(screen_phase("queued").into()))
                    .await
                    .is_err()
                {
                    return LinkWait::WriteTimeout;
                }
                told_queued = true;
            } else if !queued && told_queued {
                // The Worker left the queue: the panel goes back to the
                // ordinary waking state while the attach window runs.
                if write_viewer(sink, Message::Text(screen_phase("waking").into()))
                    .await
                    .is_err()
                {
                    return LinkWait::WriteTimeout;
                }
                told_queued = false;
            }
        }
        let deadline = window.deadline();
        if server.is_closed() || *cancelled.borrow() {
            return LinkWait::Unavailable;
        }
        if tokio::time::Instant::now().into_std() >= deadline {
            return if window.is_queued() {
                LinkWait::QueueExhausted
            } else {
                LinkWait::Unavailable
            };
        }
        tokio::select! {
            _ = cancelled.changed() => return LinkWait::Unavailable,
            // The sign-in that opened the watch can end while the Computer is
            // still offline: the watch goes with it instead of waiting out
            // the attach limit for a screen nobody may see.
            revoked = revocations.recv() => {
                if super::sessions::revocation_ends_read_only(server, account, login, revoked).await
                {
                    return LinkWait::Removed;
                }
            }
            // A channel change re-checks at once; the link is looked up by
            // Computer, so a change for another Computer costs one cheap read.
            _ = link_changes.recv() => {}
            _ = stopping.recv() => return LinkWait::Unavailable,
            // A pull starts and finishes on a manager pass, not on a link
            // change; the runtime bumps this signal on every transition.
            _ = wait_pull_change(&mut pull_changes) => {}
            // A drain change re-reads the reason at the top of the loop.
            _ = wait_drain_change(&mut drain_changes) => {}
            // A queue refusal ends the wait with the busy message.
            _ = wait_queue_rejected_change(queue_rejected_changes) => {}
            // The viewer may close the panel while the Computer is offline:
            // read its half of the socket so the watch does not outlive it.
            // Frames it sent first are buffered for the watch loop.
            message = stream.next() => match message {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    return LinkWait::ClientClosed;
                }
                Some(Ok(message)) => {
                    if !buffer_viewer_frame(
                        buffered,
                        buffered_bytes,
                        message,
                        MAX_BUFFERED_VIEWER_BYTES,
                    ) {
                        return LinkWait::Unavailable;
                    }
                }
            },
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                // A transition can land together with the deadline; re-read
                // the pull and queue state before ending a wait it just
                // extended. Leaving the queue starts the full attach window.
                if let Some(runtime) = &worker_runtime {
                    window.observe(
                        runtime.pulling(computer),
                        runtime.phase(computer) == crate::workers::WorkerPhase::Queued,
                        tokio::time::Instant::now().into_std(),
                    );
                }
                if tokio::time::Instant::now().into_std() >= window.deadline() {
                    return if window.is_queued() {
                        LinkWait::QueueExhausted
                    } else {
                        LinkWait::Unavailable
                    };
                }
            }
        }
    }
}

/// Resolves when any pull-state transition is recorded.
async fn wait_pull_change(changes: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match changes {
        Some(changes) => {
            let _ = changes.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Resolves when any drain-state transition is recorded.
async fn wait_drain_change(changes: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match changes {
        Some(changes) => {
            let _ = changes.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Resolves when any queue-refusal transition is recorded.
async fn wait_queue_rejected_change(changes: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match changes {
        Some(changes) => {
            let _ = changes.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// How one viewer's wait for its Computer's channel ended.
enum LinkWait {
    /// The channel is there.
    Linked(Arc<crate::computer_link::ComputerLink>),
    /// Hosted Compute refused the Computer while the watch waited.
    Draining(crate::workers::DrainView),
    /// The sign-in that opened the watch ended.
    Removed,
    /// The Worker image pull failed before the channel could come.
    PullFailed,
    /// The Hosted Worker queue refused the start or the wait for a slot ran
    /// out.
    QueueExhausted,
    /// The viewer closed its connection while the watch was still waiting.
    ClientClosed,
    /// A write to the viewer timed out before its Computer came online.
    WriteTimeout,
    /// The channel did not come: a timeout, a stop, or a cancelled session.
    Unavailable,
}

/// Returns the next message the viewer sent, including frames the startup wait
/// buffered while the Computer was offline.
async fn next_viewer_message(
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    buffered: &mut std::collections::VecDeque<Message>,
) -> Option<Result<Message, axum::Error>> {
    if let Some(message) = buffered.pop_front() {
        return Some(Ok(message));
    }
    stream.next().await
}

/// Appends one frame the viewer sent before its Computer's channel exists.
///
/// Returns false when the frame would exceed the count or byte budget. A
/// transport heartbeat is discarded: the watch loop ignores it anyway, so it
/// must neither be replayed nor spend the buffer.
fn buffer_viewer_frame(
    buffered: &mut std::collections::VecDeque<Message>,
    buffered_bytes: &mut usize,
    message: Message,
    byte_limit: usize,
) -> bool {
    if is_viewer_heartbeat(&message) {
        return true;
    }
    let size = match &message {
        Message::Text(text) => text.len(),
        Message::Binary(bytes) => bytes.len(),
        _ => 0,
    };
    if buffered.len() >= MAX_BUFFERED_VIEWER_FRAMES
        || buffered_bytes.saturating_add(size) > byte_limit
    {
        return false;
    }
    *buffered_bytes += size;
    buffered.push_back(message);
    true
}

/// Whether a pre-link frame is a transport keepalive.
///
/// The screen protocol's own frames carry control or input. Native WebSocket
/// Ping/Pong frames and a page's JSON `heartbeat`/`ping` frames are keepalives
/// the watch loop drops.
fn is_viewer_heartbeat(message: &Message) -> bool {
    // Native keepalives are transport, not screen protocol: they must not
    // take a queue slot or a byte from the pre-link budget.
    let text = match message {
        Message::Ping(_) | Message::Pong(_) => return true,
        Message::Text(text) => text,
        _ => return false,
    };
    serde_json::from_str::<serde_json::Value>(text.as_str())
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(|kind| kind.as_str())
                .map(str::to_owned)
        })
        .is_some_and(|kind| kind == "heartbeat" || kind == "ping")
}

/// Writes one message to a viewer, giving up when the viewer stopped reading
/// so a stuck socket cannot hold the session open.
async fn write_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: Message,
) -> Result<(), ()> {
    write_viewer_within(SCREEN_WRITE_LIMIT, sink, message).await
}

/// Writes one message to a viewer within `limit`.
async fn write_viewer_within(
    limit: std::time::Duration,
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: Message,
) -> Result<(), ()> {
    match tokio::time::timeout(limit, sink.send(message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// A stalled write installed for one Bot, for a test of the bounded writer.
#[cfg(any(test, feature = "test-support"))]
type ViewerWriteStall = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static VIEWER_WRITE_STALLS: std::sync::Mutex<
    Option<std::collections::HashMap<Id, ViewerWriteStall>>,
> = std::sync::Mutex::new(None);

/// Stalls one Bot's next write to its viewer until the write limit drops it,
/// for a test that a viewer that stopped reading still tears down.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn stall_viewer_write_for_test(bot: Id) -> ViewerWriteStall {
    let stall = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    VIEWER_WRITE_STALLS
        .lock()
        .expect("viewer write stall lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, stall.clone());
    stall
}

/// Waits before one viewer write when a test installed a stall there.
#[cfg(any(test, feature = "test-support"))]
async fn pause_viewer_write(bot: Id) {
    let stall = VIEWER_WRITE_STALLS
        .lock()
        .expect("viewer write stall lock")
        .as_mut()
        .and_then(|stalls| stalls.remove(&bot));
    if let Some((reached, release)) = stall {
        reached.notify_one();
        release.notified().await;
    }
}

/// Shortens one Bot's viewer write limit for a test of a stalled write.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn set_viewer_write_limit_for_test(bot: Id, limit: std::time::Duration) {
    VIEWER_WRITE_LIMITS
        .lock()
        .expect("viewer write limit lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, limit);
}

#[cfg(any(test, feature = "test-support"))]
static VIEWER_WRITE_LIMITS: std::sync::Mutex<
    Option<std::collections::HashMap<Id, std::time::Duration>>,
> = std::sync::Mutex::new(None);

/// The longest one write to one Bot's viewer may take.
fn viewer_write_limit(bot: Id) -> std::time::Duration {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(limit) = VIEWER_WRITE_LIMITS
        .lock()
        .ok()
        .and_then(|limits| limits.as_ref().and_then(|limits| limits.get(&bot).copied()))
    {
        return limit;
    }
    let _ = bot;
    SCREEN_WRITE_LIMIT
}

#[cfg(any(test, feature = "test-support"))]
static VIEWER_TEARDOWN_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause after a watch's loop ends and before its teardown starts.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_viewer_teardown_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    VIEWER_TEARDOWN_PAUSES.arm(bot)
}

/// Waits before one watch's teardown when a test installed a pause there.
#[cfg(any(test, feature = "test-support"))]
async fn pause_viewer_teardown(bot: Id) {
    VIEWER_TEARDOWN_PAUSES.hit(&bot).await;
}

/// Returns one test-scripted picture write duration for this Bot, when set.
///
/// Consumed before writing the chunk to the viewer socket so a test that
/// awaits the chunk and then scripts a new run cannot race against the
/// previous chunk's flow-policy observation.
fn scripted_picture_write_latency(bot: Id) -> Option<std::time::Duration> {
    #[cfg(any(test, feature = "test-support"))]
    {
        crate::screens::take_flow_latency_for_test(bot)
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        let _ = bot;
        None
    }
}

/// Tells one viewer that a control frame changed nothing, and why.
async fn refuse_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    reason: &str,
    code: Option<ScreenErrorCode>,
) {
    let text = match code {
        Some(code) => screen_error_frame(reason, code),
        None => serde_json::json!({ "error": reason }).to_string(),
    };
    let _ = write_viewer(sink, Message::Text(text.into())).await;
}

/// One startup stage a worker-backed viewer can be told while it waits.
///
/// The frame is additive: a page that does not know it ignores it, and an
/// older Space sends none, so the wait is explained without changing the
/// screen protocol.
fn screen_phase(phase: &str) -> String {
    serde_json::json!({ "type": "phase", "phase": phase }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    /// Captures structured lifecycle events for the assertions below.
    #[derive(Clone, Default)]
    struct CapturedEvents(Arc<Mutex<Vec<Vec<String>>>>);

    struct RecordedFields(Vec<String>);

    impl Visit for RecordedFields {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_bool(&mut self, field: &Field, value: bool) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }

    impl<S: Subscriber> Layer<S> for CapturedEvents {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = RecordedFields(vec![
                format!("level={}", event.metadata().level()),
                format!("target={}", event.metadata().target()),
            ]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    fn capture_events() -> (CapturedEvents, tracing::subscriber::DefaultGuard) {
        let events = CapturedEvents::default();
        let subscriber = tracing_subscriber::registry().with(events.clone());
        let guard = tracing::subscriber::set_default(subscriber);
        (events, guard)
    }

    fn recorded<'a>(record: &'a [String], name: &str) -> Option<&'a str> {
        record
            .iter()
            .find_map(|field| field.strip_prefix(&format!("{name}=")))
    }

    fn field_names(record: &[String]) -> Vec<&str> {
        let mut names: Vec<&str> = record
            .iter()
            .filter_map(|field| field.split_once('=').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        names
    }

    /// Lifecycle events carry only the catalog's diagnostic fields: a refusal
    /// names its code, and a watch going live or never starting carries no
    /// viewer content.
    #[test]
    fn screen_viewer_lifecycle_events_carry_only_diagnostic_fields() {
        let (events, _guard) = capture_events();
        let bot = Id::new();
        let computer = Id::new();
        let bot_id = bot.to_string();
        let computer_id = computer.to_string();
        let started = std::time::Instant::now();

        log_viewer_refused(bot, computer, false, ScreenErrorCode::Moved, started);
        log_viewer_refused(bot, computer, true, ScreenErrorCode::QuotaExceeded, started);
        log_viewer_live(bot, computer, false, started, 46);
        log_viewer_not_started(bot, computer, true, started);

        let events = events.0.lock().unwrap();
        assert_eq!(events.len(), 4, "{events:?}");
        let refused_fields = vec![
            "bot_id",
            "code",
            "computer_id",
            "elapsed_ms",
            "event",
            "is_local",
            "level",
            "message",
            "target",
        ];
        let watch_fields = vec![
            "bot_id",
            "computer_id",
            "elapsed_ms",
            "event",
            "is_local",
            "level",
            "message",
            "target",
        ];
        let live_fields = vec![
            "bot_id",
            "computer_id",
            "elapsed_ms",
            "event",
            "first_chunk_bytes",
            "is_local",
            "level",
            "message",
            "target",
        ];

        let moved = &events[0];
        assert_eq!(field_names(moved), refused_fields, "{moved:?}");
        assert_eq!(recorded(moved, "level"), Some("WARN"));
        assert_eq!(recorded(moved, "target"), Some("neha::screen"));
        assert_eq!(recorded(moved, "event"), Some("screen.viewer.refused"));
        assert_eq!(recorded(moved, "bot_id"), Some(bot_id.as_str()));
        assert_eq!(recorded(moved, "computer_id"), Some(computer_id.as_str()));
        assert_eq!(recorded(moved, "is_local"), Some("false"));
        assert_eq!(recorded(moved, "code"), Some("moved"));
        assert!(recorded(moved, "elapsed_ms").is_some_and(|value| value.parse::<u64>().is_ok()));

        let billing = &events[1];
        assert_eq!(field_names(billing), refused_fields, "{billing:?}");
        assert_eq!(recorded(billing, "is_local"), Some("true"));
        assert_eq!(recorded(billing, "code"), Some("quota_exceeded"));

        let live = &events[2];
        assert_eq!(field_names(live), live_fields, "{live:?}");
        assert_eq!(recorded(live, "level"), Some("INFO"));
        assert_eq!(recorded(live, "target"), Some("neha::screen"));
        assert_eq!(recorded(live, "event"), Some("screen.viewer.live"));
        assert_eq!(recorded(live, "bot_id"), Some(bot_id.as_str()));
        assert_eq!(recorded(live, "computer_id"), Some(computer_id.as_str()));
        assert_eq!(recorded(live, "is_local"), Some("false"));
        assert_eq!(recorded(live, "first_chunk_bytes"), Some("46"));
        assert!(recorded(live, "elapsed_ms").is_some_and(|value| value.parse::<u64>().is_ok()));

        let not_started = &events[3];
        assert_eq!(field_names(not_started), watch_fields, "{not_started:?}");
        assert_eq!(recorded(not_started, "level"), Some("WARN"));
        assert_eq!(
            recorded(not_started, "event"),
            Some("screen.viewer.not_started")
        );
        assert_eq!(recorded(not_started, "is_local"), Some("true"));
        assert!(
            recorded(not_started, "elapsed_ms").is_some_and(|value| value.parse::<u64>().is_ok())
        );
    }

    /// A short abnormal stop logs WARN with the closing fields and tells the
    /// viewer the connection closed unexpectedly.
    #[test]
    fn a_short_stopped_watch_logs_warn_and_sends_screen_disconnected() {
        let (events, _guard) = capture_events();
        let bot = Id::new();
        let computer = Id::new();
        let bot_id = bot.to_string();
        let computer_id = computer.to_string();

        log_viewer_ended(
            bot,
            computer,
            false,
            "computer_stopped",
            46,
            0,
            9,
            true,
            false,
        );
        log_viewer_ended(
            bot,
            computer,
            false,
            "client_closed",
            4096,
            12,
            5000,
            true,
            true,
        );

        let events = events.0.lock().unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        let stopped = &events[0];
        assert_eq!(
            field_names(stopped),
            vec![
                "bot_id",
                "bytes_to_computer",
                "bytes_to_viewer",
                "computer_id",
                "duration_ms",
                "end_reason",
                "event",
                "had_control",
                "had_first_bytes",
                "is_local",
                "level",
                "message",
                "target",
            ],
            "{stopped:?}"
        );
        assert_eq!(recorded(stopped, "level"), Some("WARN"));
        assert_eq!(recorded(stopped, "target"), Some("neha::screen"));
        assert_eq!(recorded(stopped, "event"), Some("screen.viewer.ended"));
        assert_eq!(recorded(stopped, "bot_id"), Some(bot_id.as_str()));
        assert_eq!(recorded(stopped, "computer_id"), Some(computer_id.as_str()));
        assert_eq!(recorded(stopped, "is_local"), Some("false"));
        assert_eq!(recorded(stopped, "end_reason"), Some("computer_stopped"));
        assert_eq!(recorded(stopped, "bytes_to_viewer"), Some("46"));
        assert_eq!(recorded(stopped, "bytes_to_computer"), Some("0"));
        assert_eq!(recorded(stopped, "had_first_bytes"), Some("true"));
        assert_eq!(recorded(stopped, "had_control"), Some("false"));
        assert!(recorded(stopped, "duration_ms").is_some_and(|value| value.parse::<u64>().is_ok()));

        let normal = &events[1];
        assert_eq!(recorded(normal, "level"), Some("INFO"));
        assert_eq!(recorded(normal, "end_reason"), Some("client_closed"));
        assert_eq!(recorded(normal, "bytes_to_viewer"), Some("4096"));
        assert_eq!(recorded(normal, "bytes_to_computer"), Some("12"));
        assert_eq!(recorded(normal, "had_control"), Some("true"));

        assert!(viewer_ended_is_warn("computer_stopped", false, 0));
        assert!(viewer_ended_is_warn("computer_failed", true, 127));
        assert!(viewer_ended_is_warn("computer_link_closed", false, 1024));
        assert!(viewer_ended_is_warn("write_timeout", true, 46));
        assert!(!viewer_ended_is_warn("computer_stopped", true, 128));
        assert!(!viewer_ended_is_warn("client_closed", false, 0));

        let frame: serde_json::Value = serde_json::from_str(&screen_disconnected_frame()).unwrap();
        assert_eq!(
            frame,
            serde_json::json!({
                "error": "the screen connection closed unexpectedly",
                "code": "screen_disconnected",
            })
        );
        assert!(should_send_screen_disconnected(false, false, 46));
        assert!(should_send_screen_disconnected(false, true, 4096));
        assert!(!should_send_screen_disconnected(true, false, 46));
        assert!(!should_send_screen_disconnected(false, false, 128));
    }

    /// A failed watch logs the scrubbed error, never the raw Computer reason.
    #[test]
    fn a_failed_watch_logs_a_scrubbed_reason() {
        let (events, _guard) = capture_events();
        let bot = Id::new();
        let computer = Id::new();
        let started = std::time::Instant::now();
        let reason =
            "https://user:pass@example.com/screen?token=CANARY_SECRET password=CANARY_PASSWORD";

        log_viewer_failed(bot, computer, true, reason, started);

        let events = events.0.lock().unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        let failed = &events[0];
        assert_eq!(recorded(failed, "level"), Some("WARN"));
        assert_eq!(recorded(failed, "target"), Some("neha::screen"));
        assert_eq!(recorded(failed, "event"), Some("screen.viewer.failed"));
        assert_eq!(recorded(failed, "is_local"), Some("true"));
        assert_eq!(
            recorded(failed, "error_message"),
            Some("https://example.com/[redacted] password=[redacted]")
        );
        assert!(
            !failed.iter().any(|field| field.contains("CANARY")),
            "a raw Computer reason must not enter the log: {failed:?}"
        );
        assert_eq!(
            field_names(failed),
            vec![
                "bot_id",
                "computer_id",
                "elapsed_ms",
                "error_message",
                "event",
                "is_local",
                "level",
                "message",
                "target",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_pull_extends_past_the_attach_limit_and_then_restarts_the_window() {
        let attach = std::time::Duration::from_secs(30);
        let pull_limit = std::time::Duration::from_secs(600);
        let started = tokio::time::Instant::now().into_std();
        let mut window = WaitWindow::new(started, attach, pull_limit);

        window.observe(true, false, tokio::time::Instant::now().into_std());
        tokio::time::advance(attach + std::time::Duration::from_secs(1)).await;
        assert!(
            tokio::time::Instant::now().into_std() < window.deadline(),
            "a held pull must outlive the ordinary attach limit"
        );

        // The pull finishes with no link yet: the ordinary attach window
        // starts from that moment, not from the wait's start.
        let finished = tokio::time::Instant::now().into_std();
        window.observe(false, false, finished);
        assert_eq!(
            window.deadline(),
            finished + attach,
            "the ordinary window must restart when the pull finishes"
        );
        tokio::time::advance(attach + std::time::Duration::from_secs(1)).await;
        assert!(tokio::time::Instant::now().into_std() >= window.deadline());
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_pull_finish_keeps_the_overall_pull_cap() {
        let attach = std::time::Duration::from_secs(30);
        let pull_limit = std::time::Duration::from_secs(600);
        let started = tokio::time::Instant::now().into_std();
        let mut window = WaitWindow::new(started, attach, pull_limit);
        window.observe(true, false, started);
        tokio::time::advance(pull_limit - std::time::Duration::from_secs(10)).await;
        window.observe(false, false, tokio::time::Instant::now().into_std());
        assert_eq!(
            window.deadline(),
            started + pull_limit,
            "the restarted window is capped by the overall pull budget"
        );
    }

    #[test]
    fn a_wait_without_a_pull_uses_the_attach_limit() {
        let attach = std::time::Duration::from_secs(30);
        let started = std::time::Instant::now();
        let mut window = WaitWindow::new(started, attach, std::time::Duration::from_secs(600));
        window.observe(false, false, started);
        assert_eq!(window.deadline(), started + attach);
    }

    #[test]
    fn pre_link_payloads_respect_a_small_byte_cap_and_heartbeats_are_free() {
        let mut buffered = std::collections::VecDeque::new();
        let mut buffered_bytes = 0;
        let cap = 16;

        // Heartbeats are discarded, not buffered and not counted.
        for heartbeat in [r#"{"type":"heartbeat"}"#, r#"{"type":"ping"}"#] {
            assert!(buffer_viewer_frame(
                &mut buffered,
                &mut buffered_bytes,
                Message::Text(heartbeat.into()),
                cap,
            ));
        }
        // Native WebSocket keepalives are free too, including the frame slots.
        for _ in 0..MAX_BUFFERED_VIEWER_FRAMES {
            assert!(buffer_viewer_frame(
                &mut buffered,
                &mut buffered_bytes,
                Message::Ping(vec![0_u8; 8].into()),
                cap,
            ));
            assert!(buffer_viewer_frame(
                &mut buffered,
                &mut buffered_bytes,
                Message::Pong(vec![0_u8; 8].into()),
                cap,
            ));
        }
        assert!(buffered.is_empty());
        assert_eq!(buffered_bytes, 0);

        // Payloads share one byte budget; the frame that would cross it ends
        // the wait.
        assert!(buffer_viewer_frame(
            &mut buffered,
            &mut buffered_bytes,
            Message::Binary(vec![0_u8; 10].into()),
            cap,
        ));
        assert_eq!(buffered_bytes, 10);
        assert!(!buffer_viewer_frame(
            &mut buffered,
            &mut buffered_bytes,
            Message::Binary(vec![0_u8; 7].into()),
            cap,
        ));
        assert_eq!(buffered.len(), 1);
        assert_eq!(buffered_bytes, 10);
    }

    /// A refused watch names the kind of Hosted Compute refusal instead of a
    /// single generic quota code.
    #[test]
    fn hosted_compute_refusals_carry_their_three_client_codes() {
        use crate::workers::{DrainCode, DrainView};
        use neha_record::billing::ComputeRefusal;

        let resets_at = neha::time::Timestamp::now();
        for (refusal, code) in [
            (ComputeRefusal::Paused, ScreenErrorCode::ComputePaused),
            (
                ComputeRefusal::AccountCreditExhausted {
                    granted_micro_usd: 1_000,
                    spent_micro_usd: 1_000,
                    for_owner: true,
                },
                ScreenErrorCode::CreditSuspended,
            ),
            (
                ComputeRefusal::OwnerLimitExceeded {
                    spent_micro_usd: 1_000,
                    limit_micro_usd: 1_000,
                    resets_at,
                    for_owner: true,
                },
                ScreenErrorCode::QuotaExceeded,
            ),
        ] {
            assert_eq!(refusal_code(&refusal), code, "{refusal:?}");
        }

        // A drain reports the same code next to its privacy-safe reason.
        for (code, expected) in [
            (DrainCode::ComputePaused, "compute_paused"),
            (DrainCode::CreditSuspended, "credit_suspended"),
            (DrainCode::QuotaExceeded, "quota_exceeded"),
        ] {
            let drain = DrainView {
                reason: "why the Computer stopped".to_owned(),
                code,
            };
            let frame: serde_json::Value = serde_json::from_str(&draining_refusal(&drain)).unwrap();
            assert_eq!(frame["error"], "why the Computer stopped");
            assert_eq!(frame["code"], expected);
        }
    }

    /// A Session authority that counts authority reads and `last_seen` touches.
    #[derive(Default)]
    struct CountingAuthority {
        active: std::sync::atomic::AtomicBool,
        reads: std::sync::atomic::AtomicUsize,
        touches: std::sync::atomic::AtomicUsize,
    }

    impl CountingAuthority {
        fn set_active(&self, active: bool) {
            self.active
                .store(active, std::sync::atomic::Ordering::Relaxed);
        }

        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::Relaxed)
        }

        fn touches(&self) -> usize {
            self.touches.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl crate::seam::SessionAuthority for CountingAuthority {
        fn session_cookie_name(&self, _space_id: &str) -> String {
            "neha_test_session".to_owned()
        }

        fn resolve_token<'a>(
            &'a self,
            _space_id: &'a str,
            _token: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Option<crate::seam::DelegatedIdentity>, String>>
        {
            Box::pin(async { Ok(None) })
        }

        fn exchange_handoff<'a>(
            &'a self,
            _space_id: &'a str,
            _code: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Option<crate::seam::DelegatedSignIn>, String>>
        {
            Box::pin(async { Ok(None) })
        }

        fn live_sessions<'a>(
            &'a self,
            _space_id: &'a str,
            _subject: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Vec<Id>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn all_live_sessions<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Vec<Id>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn space_session_active<'a>(
            &'a self,
            _space_id: &'a str,
            _subject: &'a str,
            _host_session_id: Id,
            _source: crate::seam::DelegatedCredentialSource,
        ) -> crate::seam::BoxFuture<'a, Result<bool, String>> {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let active = self.active.load(std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move { Ok(active) })
        }

        fn member_active<'a>(
            &'a self,
            _space_id: &'a str,
            _subject: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<bool, String>> {
            Box::pin(async { Ok(true) })
        }

        fn touch_session<'a>(
            &'a self,
            _session: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), String>> {
            self.touches
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async { Ok(()) })
        }

        fn root_origin<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn space_name<'a>(
            &'a self,
            _space_id: &'a str,
        ) -> crate::seam::BoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn revoke_session<'a>(
            &'a self,
            _session: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn revoke_space_session<'a>(
            &'a self,
            _space_id: &'a str,
            _host_session_id: Id,
        ) -> crate::seam::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn revoke_all<'a>(
            &'a self,
            _subject: &'a str,
            _caller: Id,
        ) -> crate::seam::BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
            Box::pin(async { Ok(None) })
        }
    }

    #[tokio::test]
    async fn viewer_liveness_never_touches_last_seen_and_caches_only_the_pointer_path() {
        let directory = tempfile::tempdir().expect("temporary home");
        let home = crate::home::Home::open(directory.path()).expect("home");
        let authority = Arc::new(CountingAuthority::default());
        authority.set_active(true);
        let proxy = neha_net::proxy::ProxyConfig::local_for_test();
        let policy = crate::config::DeploymentPolicy::resolve(
            crate::config::DeploymentMode::Standalone,
            false,
            None,
            false,
            false,
            Some(1),
        )
        .expect("single-origin policy");
        let mut options = crate::server::SpaceOptions::from_env(home).expect("Space options");
        options.public_url = None;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.proxy = proxy;
        options.delegated = Some(crate::server::DelegatedSpaceOptions {
            authority: Arc::clone(&authority) as Arc<dyn crate::seam::SessionAuthority>,
            directory: Arc::new(crate::server::test_support::TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        let opening = crate::OpeningSpace::open(options)
            .await
            .expect("open test space");
        let server = opening.server();
        let account = server
            .identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "viewer-liveness-subject",
                "Ada",
                neha::role::Role::Member,
            )
            .await
            .expect("delegated account")
            .id;
        let login = crate::identity::Session {
            id: Id::new(),
            kind: "browser".to_owned(),
            name: "test".to_owned(),
            created_at: 0,
            last_seen: 0,
            credential_source: Some(crate::identity::DelegatedCredentialSource::HostSession),
            channel_kind: None,
        };

        // The high-frequency pointer path reuses one positive authority answer
        // for 60 checks and never extends the Session's `last_seen`.
        for _ in 0..60 {
            assert!(viewer_session_alive(server, account, &login).await);
        }
        assert_eq!(
            authority.reads(),
            1,
            "60 pointer checks must read the authority once"
        );
        assert_eq!(
            authority.touches(),
            0,
            "the pointer path must never touch the Host Session"
        );

        // The periodic and per-frame check used by `refuse_if_ended` bypasses
        // the positive cache and still never extends the Session.
        for _ in 0..3 {
            assert!(viewer_session_exists(server, account, &login).await);
        }
        assert_eq!(
            authority.reads(),
            4,
            "every periodic check reads the authority"
        );
        assert_eq!(
            authority.touches(),
            0,
            "the periodic check must never touch the Host Session"
        );

        // A lagged revocation broadcast on the viewer loop also stays
        // read-only and never extends `last_seen`.
        assert!(
            !crate::server::sessions::revocation_ends_read_only(
                server,
                account,
                &login,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(1)),
            )
            .await,
            "an active Session survives a lagged revocation check"
        );
        assert_eq!(authority.reads(), 5);
        assert_eq!(
            authority.touches(),
            0,
            "a lagged viewer revocation check must never touch the Host Session"
        );

        // Once the authority ends the Session, the refusal check sees it
        // immediately instead of reusing the pointer path's positive cache.
        authority.set_active(false);
        assert!(
            !viewer_session_exists(server, account, &login).await,
            "the refusal check observes a removed Session without the cache"
        );
        assert!(
            crate::server::sessions::revocation_ends_read_only(
                server,
                account,
                &login,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(1)),
            )
            .await,
            "a lagged revocation check closes a removed Session"
        );
        assert_eq!(
            authority.touches(),
            0,
            "refusing never touches the ended Session"
        );
        drop(opening);
    }
}
