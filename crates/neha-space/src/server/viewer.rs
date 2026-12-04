//! Screen WebSocket relay and viewer input.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::id::Id;
use neha_computer::channel::{HostFrame, MAX_SCREEN_FRAME_BYTES};

use crate::screens::control::{
    ClaimOutcome, InheritOutcome, LostInputEnd, ReleaseOutcome, end_lost_input, end_session,
    release_control,
};
#[cfg(not(any(test, feature = "test-support")))]
use crate::screens::control::{claim_control, inherit_control};
#[cfg(any(test, feature = "test-support"))]
use crate::screens::control::{claim_control_with_pause, inherit_control_with_pause};

pub(crate) use crate::screens::control::{
    control_change_draft, control_moved_draft, notify_control_change, notify_control_moved,
    screen_generation,
};

#[cfg(any(test, feature = "test-support"))]
use super::computer_socket::{pause_attach, pause_claim, pause_inherit};
use super::{
    AcceptedSocket, ApiError, Authed, SCREEN_ATTACH_LIMIT, SCREEN_WRITE_LIMIT, SpaceServer,
    broadcast,
};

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
        let state = server.state.lock().expect("the state is not poisoned");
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
    let login = session.id;
    // Count the accepted watch before axum spawns its upgrade task, so a stop
    // waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(ws
        .max_message_size(MAX_SCREEN_FRAME_BYTES)
        .max_frame_size(MAX_SCREEN_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count ends with the failed upgrade.
            drop(failed_upgrade);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                // Registration and a move cannot interleave: the move holds
                // this lock while it commits, so a watch either registered
                // before the move (and ends with it) or reads the new
                // assignment here.
                let _assignment = server.computer_assignments.lock().await;
                let (current, kind) = {
                    let state = server.state.lock().expect("the state is not poisoned");
                    (
                        state.bots.get(&bot).map(|bot| bot.computer),
                        state
                            .computers
                            .get(&computer)
                            .map(|computer| computer.kind.clone()),
                    )
                };
                // The refusals are decided under the assignment lock, but the
                // frames are written after it is dropped: a viewer that stopped
                // reading must not hold a Bot's move or a new watch behind it.
                let is_local = kind.as_deref() == Some("local");
                let watchable = if is_local {
                    server.links.supports_local_viewing(computer)
                } else {
                    server
                        .links
                        .offers_screen(computer, kind.as_deref().unwrap_or_default())
                };
                let refusal = if current != Some(computer) {
                    Some(
                        serde_json::json!({
                            "error": "the Bot moved",
                            "code": "moved",
                        })
                        .to_string(),
                    )
                } else if !watchable {
                    Some(
                        serde_json::json!({
                            "error": if kind.as_deref() == Some("local") {
                                "remote viewing of this Local screen is unavailable"
                            } else { "this Computer has no screen" },
                            "code": "no_screen",
                        })
                        .to_string(),
                    )
                } else {
                    None
                };
                if let Some(text) = refusal {
                    drop(_assignment);
                    let (mut sink, _) = socket.split();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    return;
                }
                let viewer = server
                    .screens
                    .open_scoped(computer, bot, account_id, is_local);
                drop(_assignment);
                serve_viewer(server, bot, viewer, socket, login, is_local).await;
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// Copies a viewer's screen both ways until either end stops.
///
/// The picture travels as binary frames and is relayed untouched. Text frames
/// are the control protocol ([`crate::screens::ViewerFrame`]): a claim or a
/// release changes who holds the screen, and input reaches the Computer only
/// from the session that holds it.
async fn serve_viewer(
    server: Arc<SpaceServer>,
    bot: Id,
    viewer: crate::screens::Viewer,
    socket: WebSocket,
    login: Id,
    is_local: bool,
) {
    let (mut sink, mut stream) = socket.split();
    let crate::screens::Viewer {
        session,
        computer,
        account,
        to_computer,
        mut to_viewer,
        mut cancelled,
        inherited_control,
        ..
    } = viewer;
    // A Hosted worker may be asleep: watching it is the demand that wakes it,
    // so the Space waits for its channel rather than refusing the watch.
    let mut revocations = server.revocations.subscribe();
    // Subscribing first means a sign-in that ended before this point is
    // still caught, by the record rather than by the broadcast.
    if !server
        .session_is_live(account, login)
        .await
        .unwrap_or(false)
    {
        refuse_viewer(&mut sink, "this session was removed", Some("unauthorized")).await;
        end_session(&server, &session).await;
        return;
    }
    #[cfg(any(test, feature = "test-support"))]
    pause_attach(bot).await;
    let link = match wait_for_link(
        &server,
        computer,
        SCREEN_ATTACH_LIMIT,
        &mut cancelled,
        account,
        login,
        &mut revocations,
    )
    .await
    {
        LinkWait::Linked(link) => link,
        LinkWait::Removed => {
            refuse_viewer(&mut sink, "this session was removed", Some("unauthorized")).await;
            end_session(&server, &session).await;
            return;
        }
        LinkWait::Unavailable => {
            // The wait ends on a timeout, a stop, or a move that cancelled the
            // session. Only the Bot's assignment says which reason the viewer
            // gets: a Bot that left is not an offline Computer.
            let moved = {
                let state = server.state.lock().expect("the state is not poisoned");
                state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
            };
            let text = if moved {
                serde_json::json!({
                    "error": "the Bot moved",
                    "code": "moved",
                })
            } else {
                serde_json::json!({
                    "error": "the Computer is offline",
                    "code": "offline",
                })
            }
            .to_string();
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            return;
        }
    };
    // The Bot may have moved while this watch waited for its Computer: the
    // last word on that belongs to the move's own lock, so the assignment, the
    // session's cancel signal, and the request are settled in one step.
    {
        let _assignment = server.computer_assignments.lock().await;
        let current = {
            let state = server.state.lock().expect("the state is not poisoned");
            state.bots.get(&bot).map(|bot| bot.computer)
        };
        if current != Some(computer) || *cancelled.borrow() {
            let text = serde_json::json!({
                "error": "the Bot moved",
                "code": "moved",
            })
            .to_string();
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            return;
        }
        // An asleep worker's screen was a deployment default. The channel
        // that actually woke must offer the screen before it gets this request.
        if link.declared_screen() == Some(false) || (is_local && !link.supports_local_viewing()) {
            end_session(&server, &session).await;
            refuse_viewer(&mut sink, "this Computer has no screen", Some("no_screen")).await;
            return;
        }
        if !link.notify(HostFrame::ScreenOpen {
            session: session.clone(),
            bot: bot.to_string(),
        }) {
            let text = serde_json::json!({
                "error": "the Computer is not taking new work",
                "code": "not_taking_work",
            })
            .to_string();
            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
            end_session(&server, &session).await;
            return;
        }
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
    if inherited_control && !read_only {
        #[cfg(any(test, feature = "test-support"))]
        let outcome = inherit_control_with_pause(&server, &session, pause_inherit).await;
        #[cfg(not(any(test, feature = "test-support")))]
        let outcome = inherit_control(&server, &session).await;
        let controls_now = matches!(outcome, InheritOutcome::Inherited);
        let text = crate::screens::control_state(controls_now);
        let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
    }
    // Pointer motion is coalesced: a timer sends the freshest waiting position
    // once the interval passes, and every other event flushes it first.
    let mut pointer = crate::screens::PointerThrottle::new(server.screens.pointer_interval());
    let flush = tokio::time::sleep(std::time::Duration::from_secs(3600));
    tokio::pin!(flush);
    let mut flushing = false;
    // A viewer that never hears from its Computer says so instead of waiting
    // forever: starting a desktop is slow, but not this slow.
    let mut attaching = true;
    let deadline = tokio::time::sleep(SCREEN_ATTACH_LIMIT);
    tokio::pin!(deadline);
    // A screen may outlive the Session that opened it. Its revocation
    // broadcast usually ends the watch first, but an absolute expiry has no
    // broadcast; this read-only check catches it.
    let mut liveness = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        tokio::select! {
            _ = liveness.tick() => {
                if !viewer_session_alive(&server, account, login).await {
                    refuse_viewer(&mut sink, "this session was removed", Some("unauthorized")).await;
                    break;
                }
            }
            revoked = revocations.recv() => {
                let removed = match revoked {
                    Ok(id) => id == login,
                    // A burst can drop a message, so the record answers.
                    Err(broadcast::error::RecvError::Lagged(_)) => !server
                        .session_is_live(account, login)
                        .await
                        .unwrap_or(false),
                    Err(broadcast::error::RecvError::Closed) => false,
                };
                if removed {
                    refuse_viewer(&mut sink, "this session was removed", Some("unauthorized"))
                        .await;
                    // The cleanup below ends the session and tells the
                    // Computer, exactly as any other end of the watch does.
                    break;
                }
                continue;
            }
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    // A Computer that stopped reading must not stall the loop:
                    // the session ends instead, which is also what releases
                    // its worker.
                    match tokio::time::timeout(
                        SCREEN_WRITE_LIMIT,
                        to_computer.send(bytes.to_vec()),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => break,
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    let Ok(frame) =
                        serde_json::from_str::<crate::screens::ViewerFrame>(text.as_str())
                    else {
                        continue;
                    };
                    // A Session can reach its absolute end between heartbeats.
                    // Check without extending it before any frame can change
                    // control or reach the Computer.
                    if !viewer_session_alive(&server, account, login).await {
                        refuse_viewer(&mut sink, "this session was removed", Some("unauthorized"))
                            .await;
                        break;
                    }
                    if is_local && !link.supports_local_control() {
                        refuse_viewer(&mut sink, "this Local screen is read-only", Some("read_only")).await;
                        continue;
                    }
                    match frame {
                        crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Claim,
                        } => {
                            #[cfg(any(test, feature = "test-support"))]
                            let outcome = claim_control_with_pause(
                                &server,
                                &session,
                                account,
                                pause_claim,
                            )
                            .await;
                            #[cfg(not(any(test, feature = "test-support")))]
                            let outcome = claim_control(&server, &session, account).await;
                            match outcome {
                                ClaimOutcome::Claimed | ClaimOutcome::AlreadyHeld => {
                                    pointer.reset();
                                    flushing = false;
                                    let text = crate::screens::control_state(true);
                                    let _ = write_viewer(
                                        &mut sink,
                                        Message::Text(text.into()),
                                    )
                                    .await;
                                }
                                ClaimOutcome::Refused(refusal) => {
                                    refuse_viewer(
                                        &mut sink,
                                        &refusal.to_string(),
                                        Some("taken"),
                                    )
                                    .await;
                                }
                                ClaimOutcome::ReadOnly => {
                                    refuse_viewer(&mut sink, "this Local screen is read-only", Some("read_only")).await;
                                }
                                ClaimOutcome::Unrecorded => {
                                    refuse_viewer(
                                        &mut sink,
                                        "the screen's control could not be recorded",
                                        None,
                                    )
                                    .await;
                                }
                            }
                        }
                        crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Release,
                        } => {
                            // A position the viewer moved to but did not send
                            // before leaving control is not theirs to move.
                            pointer.reset();
                            flushing = false;
                            match release_control(&server, &session).await {
                                ReleaseOutcome::Released | ReleaseOutcome::AlreadyFree => {
                                    let text = crate::screens::control_state(false);
                                    let _ = write_viewer(
                                        &mut sink,
                                        Message::Text(text.into()),
                                    )
                                    .await;
                                }
                                ReleaseOutcome::Unrecorded => {
                                    refuse_viewer(
                                        &mut sink,
                                        "the screen's control could not be recorded",
                                        None,
                                    )
                                    .await;
                                }
                            }
                        }
                        crate::screens::ViewerFrame::Input { event } => {
                            // A viewer without control moves nothing: its
                            // input is dropped silently.
                            if server.screens.controls(&session) {
                                match event {
                                    neha_computer::channel::ControlEvent::Pointer { x, y } => {
                                        let now = std::time::Instant::now();
                                        if let Some(position) = pointer.offer(x, y, now) {
                                            let sent = matches!(
                                                forward_control(
                                                    &server,
                                                    &link,
                                                    &session,
                                                    computer,
                                                    bot,
                                                    neha_computer::channel::ControlEvent::Pointer {
                                                        x: position.0,
                                                        y: position.1,
                                                    },
                                                )
                                                .await,
                                                Forwarded::Sent
                                            );
                                            if !sent {
                                                pointer.reset();
                                                flushing = false;
                                            }
                                        } else if let Some(wait) = pointer.wait(now) {
                                            flush.as_mut().reset(tokio::time::Instant::now() + wait);
                                            flushing = true;
                                        }
                                    }
                                    event => {
                                        // A click, a wheel turn, or a key stays
                                        // behind the position it was made at.
                                        // The flush is three-way: a queue that
                                        // cannot take the waiting move loses
                                        // the ordered transition too, and a key
                                        // or button the desktop never hears must
                                        // end the session instead of being
                                        // reported as delivered.
                                        let mut forwarded = Forwarded::Sent;
                                        if let Some(position) =
                                            pointer.flush(std::time::Instant::now())
                                        {
                                            forwarded = forward_control(
                                                &server,
                                                &link,
                                                &session,
                                                computer,
                                                bot,
                                                neha_computer::channel::ControlEvent::Pointer {
                                                    x: position.0,
                                                    y: position.1,
                                                },
                                            )
                                            .await;
                                        }
                                        if matches!(&forwarded, Forwarded::Sent) {
                                            forwarded = forward_control(
                                                &server, &link, &session, computer, bot, event,
                                            )
                                            .await;
                                        }
                                        match forwarded {
                                            Forwarded::Sent => {}
                                            Forwarded::NotControlling => {
                                                pointer.reset();
                                                flushing = false;
                                            }
                                            Forwarded::Lost => {
                                                // A key or button the bounded
                                                // queue cannot take ends the
                                                // input session: the desktop
                                                // may be left holding it, and
                                                // reporting success would hide
                                                // that.
                                                pointer.reset();
                                                flushing = false;
                                                match end_lost_input(
                                                    &server, &session, computer, bot,
                                                )
                                                .await
                                                {
                                                    LostInputEnd::Ended => {
                                                        let text = crate::screens::control_state(
                                                            false,
                                                        );
                                                        let _ = write_viewer(
                                                            &mut sink,
                                                            Message::Text(text.into()),
                                                        )
                                                        .await;
                                                    }
                                                    LostInputEnd::AlreadyFree => {
                                                        let text = crate::screens::control_state(
                                                            false,
                                                        );
                                                        let _ = write_viewer(
                                                            &mut sink,
                                                            Message::Text(text.into()),
                                                        )
                                                        .await;
                                                    }
                                                    // The record refused the end:
                                                    // the viewer keeps the control
                                                    // the Space still holds.
                                                    LostInputEnd::Unrecorded => {}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                // A heartbeat or a control frame is not part of the picture;
                // the picture travels as bytes only.
                Some(Ok(_)) => {}
            },
            () = &mut flush, if flushing => {
                flushing = false;
                if !viewer_session_alive(&server, account, login).await {
                    refuse_viewer(&mut sink, "this session was removed", Some("unauthorized"))
                        .await;
                    break;
                }
                let now = std::time::Instant::now();
                if let Some(position) = pointer.take_due(now) {
                    // The ownership check happens when the frame would leave,
                    // not when it was coalesced: a release in between must
                    // drop the pending move instead of moving the desktop.
                    let sent = matches!(
                        forward_control(
                            &server,
                            &link,
                            &session,
                            computer,
                            bot,
                            neha_computer::channel::ControlEvent::Pointer {
                                x: position.0,
                                y: position.1,
                            },
                        )
                        .await,
                        Forwarded::Sent
                    );
                    if !sent {
                        pointer.reset();
                    }
                } else if let Some(wait) = pointer.wait(now) {
                    // The timer woke early: the position waits for the rest
                    // of its interval rather than arriving inside it.
                    flush.as_mut().reset(tokio::time::Instant::now() + wait);
                    flushing = true;
                }
            }
            () = &mut deadline, if attaching => {
                let text = serde_json::json!({
                    "error": "the screen did not start",
                    "code": "not_started",
                })
                .to_string();
                let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                break;
            }
            _ = link_closed.changed() => break,
            _ = cancelled.changed() => {
                // A move ends the session by cancelling it. Tell a viewer
                // that was already watching why, instead of dropping its
                // connection without a word. The `Moved` event and this
                // cancellation race, so either path sends the same frame.
                let moved = {
                    let state = server.state.lock().expect("the state is not poisoned");
                    state.bots.get(&bot).map(|bot| bot.computer) != Some(computer)
                };
                if moved {
                    let text = serde_json::json!({
                        "error": "the Bot moved",
                        "code": "moved",
                    })
                    .to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                }
                break;
            }
            event = to_viewer.recv() => match event {
                Some(crate::screens::ScreenEvent::Bytes(bytes)) => {
                    attaching = false;
                    if write_viewer(&mut sink, Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Some(crate::screens::ScreenEvent::Failed(reason)) => {
                    let text = serde_json::json!({ "error": reason }).to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    break;
                }
                Some(crate::screens::ScreenEvent::Moved) => {
                    let text = serde_json::json!({
                        "error": "the Bot moved",
                        "code": "moved",
                    })
                    .to_string();
                    let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                    break;
                }
                Some(crate::screens::ScreenEvent::Stopped) | None => {
                    if is_local && !link.supports_local_control() { refuse_viewer(&mut sink, "the Local screen is unavailable", Some("no_screen")).await; }
                    break;
                },
                Some(crate::screens::ScreenEvent::ControlReleased) => {
                    // Another client gave the screen back: a move the viewer
                    // made just before is not theirs to send any more, and
                    // the panel learns its keyboard and mouse no longer reach
                    // the desktop.
                    pointer.reset();
                    flushing = false;
                    let text = crate::screens::control_state(false);
                    if write_viewer(&mut sink, Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
            },
        }
    }
    drop(local_viewer);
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
    let ordering = server.screens.lock_control(computer, bot).await;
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

/// Waits for a Computer's channel, so a watch can wake a sleeping worker.
/// Reads whether the Session still exists without extending it.
async fn viewer_session_alive(server: &SpaceServer, account: Id, login: Id) -> bool {
    server.session_exists(account, login).await.unwrap_or(false)
}

async fn wait_for_link(
    server: &Arc<SpaceServer>,
    computer: Id,
    limit: std::time::Duration,
    cancelled: &mut tokio::sync::watch::Receiver<bool>,
    account: Id,
    login: Id,
    revocations: &mut broadcast::Receiver<Id>,
) -> LinkWait {
    let started = std::time::Instant::now();
    loop {
        if let Some(link) = server.links.link(computer) {
            return LinkWait::Linked(link);
        }
        if server.is_closed() || started.elapsed() > limit || *cancelled.borrow() {
            return LinkWait::Unavailable;
        }
        tokio::select! {
            _ = cancelled.changed() => return LinkWait::Unavailable,
            // The sign-in that opened the watch can end while the Computer is
            // still offline: the watch goes with it instead of waiting out
            // the attach limit for a screen nobody may see.
            revoked = revocations.recv() => {
                let removed = match revoked {
                    Ok(id) => id == login,
                    Err(broadcast::error::RecvError::Lagged(_)) => !server
                        .session_is_live(account, login)
                        .await
                        .unwrap_or(false),
                    Err(broadcast::error::RecvError::Closed) => false,
                };
                if removed {
                    return LinkWait::Removed;
                }
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
        }
    }
}

/// How one viewer's wait for its Computer's channel ended.
enum LinkWait {
    /// The channel is there.
    Linked(Arc<crate::computer_link::ComputerLink>),
    /// The sign-in that opened the watch ended.
    Removed,
    /// The channel did not come: a timeout, a stop, or a cancelled session.
    Unavailable,
}

/// Writes one message to a viewer, giving up when the viewer stopped reading
/// so a stuck socket cannot hold the session open.
async fn write_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: Message,
) -> Result<(), ()> {
    match tokio::time::timeout(SCREEN_WRITE_LIMIT, sink.send(message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// Tells one viewer that a control frame changed nothing, and why.
async fn refuse_viewer(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    reason: &str,
    code: Option<&str>,
) {
    let text = match code {
        Some(code) => serde_json::json!({ "error": reason, "code": code }).to_string(),
        None => serde_json::json!({ "error": reason }).to_string(),
    };
    let _ = write_viewer(sink, Message::Text(text.into())).await;
}
