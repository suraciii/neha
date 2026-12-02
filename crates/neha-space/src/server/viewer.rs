//! Screen viewing, control handoff, reconnect grace, and viewer input.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_computer::channel::{HostFrame, MAX_SCREEN_FRAME_BYTES};

use crate::commands;
use crate::store::{AppendRequest, Projection, StoreError};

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
                let refusal = if current != Some(computer) {
                    Some(
                        serde_json::json!({
                            "error": "the Bot moved",
                            "code": "moved",
                        })
                        .to_string(),
                    )
                } else if kind.as_deref() == Some("hosted") && !server.links.hosted_workers() {
                    // A process-local Hosted Computer has no channel that
                    // could carry a screen: waiting out the attach limit
                    // cannot produce a picture, and a viewer told it was
                    // offline would be told the wrong reason. This asks
                    // whether the channel can exist, not whether the Chat
                    // offers the screen (the view's `screen` is that separate,
                    // user-visible capability). A Local Computer is not
                    // refused here: its channel answers for its own screen,
                    // so a future desktop capability needs no change to this
                    // route.
                    Some(
                        serde_json::json!({
                            "error": "this Computer has no screen",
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
                let viewer = server.screens.open(computer, bot, account_id);
                drop(_assignment);
                serve_viewer(server, bot, viewer, socket, login).await;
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
        .identity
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
    let mut link_closed = link.closed_signal();
    // A viewer that reconnected inside its account's grace keeps the screen:
    // its new session routes the input from the first event, and both ends
    // are told what the Space holds now. The control's guard is held from the
    // decision through the Computer's notice, so a release that raced the
    // reconnection is ordered before or after the whole step and the Computer
    // is never told about a hold that already ended. The grace deadline is
    // checked under the same guard: a grace that ended grants nothing.
    if inherited_control {
        let controls_now = match server.screens.control_target(&session) {
            Some((held_computer, held_bot)) => {
                let ordering = server.screens.lock_control(held_computer, held_bot).await;
                let controls_now = server.screens.inherit(&session);
                // The inheritance, the notice the Computer hears, and the
                // answer the viewer reads are one step under the guard.
                #[cfg(any(test, feature = "test-support"))]
                pause_inherit(held_computer).await;
                if controls_now && let Some(link) = server.links.link(computer) {
                    let generation = screen_generation(&server.state, held_computer, bot);
                    notify_control_mode(&link, &session, bot, true, true, generation);
                }
                drop(ordering);
                controls_now
            }
            None => false,
        };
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
    loop {
        tokio::select! {
            revoked = revocations.recv() => {
                let removed = match revoked {
                    Ok(id) => id == login,
                    // A burst can drop a message, so the record answers.
                    Err(broadcast::error::RecvError::Lagged(_)) => !server
                        .identity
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
                    match serde_json::from_str::<crate::screens::ViewerFrame>(text.as_str()) {
                        Ok(crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Claim,
                        }) => {
                            let Some((held_computer, held_bot)) =
                                server.screens.control_target(&session)
                            else {
                                let text = serde_json::json!({
                                    "error": crate::screens::ControlRefusal::Taken.to_string(),
                                    "code": "taken",
                                })
                                .to_string();
                                let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                                continue;
                            };
                            // Every change of one screen's control and the
                            // Computer notice it sends happen under the same
                            // guard, so a reconnect's restatement can never be
                            // overwritten by a change it raced.
                            let ordering = server
                                .screens
                                .lock_control(held_computer, held_bot)
                                .await;
                            // The claim is planned, recorded, and only then
                            // applied: the record takes the change and the
                            // waits it settles before the Space holds the
                            // screen or the Computer hears it. A store failure
                            // then leaves a retry exactly one transition to
                            // make.
                            let intent = match server.screens.claim_intent(&session) {
                                Ok(intent) => intent,
                                Err(refusal) => {
                                    drop(ordering);
                                    refuse_viewer(&mut sink, &refusal.to_string(), Some("taken"))
                                        .await;
                                    continue;
                                }
                            };
                            // The claim's plan is ordered with everything that
                            // converts or answers an accepted takeover on this
                            // screen: a test can hold it here to race one.
                            #[cfg(any(test, feature = "test-support"))]
                            pause_claim(held_computer).await;
                            // The claim takes the screen a User accepted a
                            // takeover request for: their wait becomes a wait
                            // for control, in the same append as the control
                            // change that made it true.
                            let settled = commands::claim_takeover_drafts(
                                &server.state,
                                held_computer,
                                held_bot,
                                account,
                            );
                            match intent {
                                crate::screens::ControlClaim::Claimed(change) => {
                                    if let Err(error) =
                                        record_control_change(&server, &change, settled).await
                                    {
                                        eprintln!(
                                            "neha: cannot record a screen claim: {error}"
                                        );
                                        drop(ordering);
                                        refuse_viewer(
                                            &mut sink,
                                            "the screen's control could not be recorded",
                                            None,
                                        )
                                        .await;
                                        continue;
                                    }
                                    // The record holds the change: the live
                                    // lease moves now, and only now does the
                                    // Computer hear the hold.
                                    let claimed = server.screens.claim(&session);
                                    debug_assert!(
                                        claimed.is_ok(),
                                        "the screen's guard holds the claim it planned on"
                                    );
                                    notify_control_change(&server.links, &server.state, &change);
                                    drop(ordering);
                                    pointer.reset();
                                    flushing = false;
                                    let text = crate::screens::control_state(true);
                                    let _ =
                                        write_viewer(&mut sink, Message::Text(text.into())).await;
                                }
                                crate::screens::ControlClaim::AlreadyHeld => {
                                    // A second claim still confirms who controls,
                                    // and it binds a takeover request this account
                                    // accepted while the screen was already held:
                                    // the acceptance becomes the wait for control
                                    // the release then answers.
                                    if !settled.is_empty()
                                        && let Err(error) = record_events(
                                            &server,
                                            format!("screen.control:claim:{}", session),
                                            settled,
                                        )
                                        .await
                                    {
                                        eprintln!(
                                            "neha: cannot record a screen claim: {error}"
                                        );
                                        drop(ordering);
                                        refuse_viewer(
                                            &mut sink,
                                            "the screen's control could not be recorded",
                                            None,
                                        )
                                        .await;
                                        continue;
                                    }
                                    // The claim takes back a control that waited
                                    // inside its grace only after the record
                                    // took what it binds.
                                    let held = server.screens.claim(&session);
                                    debug_assert!(
                                        held.is_ok(),
                                        "the screen's guard holds the claim it planned on"
                                    );
                                    if server.screens.controls(&session)
                                        && let Some(link) = server.links.link(held_computer)
                                    {
                                        let generation =
                                            screen_generation(&server.state, held_computer, held_bot);
                                        notify_control_mode(
                                            &link,
                                            &session,
                                            held_bot,
                                            true,
                                            true,
                                            generation,
                                        );
                                    }
                                    drop(ordering);
                                    pointer.reset();
                                    flushing = false;
                                    let text = crate::screens::control_state(true);
                                    let _ =
                                        write_viewer(&mut sink, Message::Text(text.into())).await;
                                }
                            }
                        }
                        Ok(crate::screens::ViewerFrame::Control {
                            action: crate::screens::ViewerAction::Release,
                        }) => {
                            // A position the viewer moved to but did not send
                            // before leaving control is not theirs to move.
                            pointer.reset();
                            flushing = false;
                            let mut resumed_bot = None;
                            if let Some((held_computer, held_bot)) =
                                server.screens.control_target(&session)
                            {
                                let ordering = server
                                    .screens
                                    .lock_control(held_computer, held_bot)
                                    .await;
                                if let Some(change) = server.screens.release_intent(&session) {
                                    // The record takes the release and the
                                    // resumes it settles before the live lease
                                    // gives the screen back or the Computer
                                    // hears it. A store failure leaves the
                                    // screen held, so the retry records one
                                    // release and wakes the waiting run.
                                    let settled = crate::screens::control_resume_drafts(
                                        &server.state,
                                        change.computer(),
                                        change.bot(),
                                    );
                                    match record_control_change(&server, &change, settled).await {
                                        Ok(resumed) => {
                                            let applied = server.screens.release(&session);
                                            debug_assert!(
                                                applied.is_some(),
                                                "the screen's guard holds the control it planned on"
                                            );
                                            notify_control_change(&server.links, &server.state, &change);
                                            if resumed {
                                                resumed_bot = Some(change.bot());
                                            }
                                        }
                                        Err(error) => {
                                            eprintln!(
                                                "neha: cannot record a screen release: {error}"
                                            );
                                            drop(ordering);
                                            refuse_viewer(
                                                &mut sink,
                                                "the screen's control could not be recorded",
                                                None,
                                            )
                                            .await;
                                            continue;
                                        }
                                    }
                                }
                                drop(ordering);
                            }
                            if let Some(bot) = resumed_bot {
                                server.runs.enqueue(&server, bot);
                            }
                            let text = crate::screens::control_state(false);
                            let _ = write_viewer(&mut sink, Message::Text(text.into())).await;
                        }
                        Ok(crate::screens::ViewerFrame::Input { event }) => {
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
                                                    LostInputEnd::Ended(resumed_bot) => {
                                                        if let Some(bot) = resumed_bot {
                                                            server.runs.enqueue(&server, bot);
                                                        }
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
                        // A text frame that is not part of the control
                        // protocol is not part of the picture either.
                        Err(_) => {}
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
                Some(crate::screens::ScreenEvent::Stopped) | None => break,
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

/// Ends one screen session, and starts the grace over the control it held.
///
/// The state machine owns no timer: the Space waits out the grace in
/// [`wait_out_grace`], so a screen whose User never comes back goes to its
/// Bots without any other request arriving.
async fn end_session(server: &Arc<SpaceServer>, session: &str) {
    let Some((computer, bot)) = server.screens.control_target(session) else {
        return;
    };
    let ordering = server.screens.lock_control(computer, bot).await;
    let Some(closed) = server.screens.close(session) else {
        return;
    };
    let grace = closed.grace.inspect(|grace| {
        // The control the session held waits for its account: the Computer is
        // told the screen is held, so its desktop stays up through the grace.
        notify_control_grace(
            &server.links,
            &server.state,
            grace.computer,
            &grace.session,
            grace.bot,
        );
    });
    drop(ordering);
    let Some(grace) = grace else {
        return;
    };
    let server = Arc::downgrade(server);
    tokio::spawn(async move { wait_out_grace(server, grace).await });
}

/// The wait before a failed expiry append is tried again; each later attempt
/// waits twice as long, up to [`GRACE_EXPIRY_MAX_BACKOFF`].
const GRACE_EXPIRY_BACKOFF: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(5)
} else {
    Duration::from_millis(100)
};

/// The longest wait between two attempts to record an ended grace.
///
/// A store that is down must not busy-loop the timer, and a store that comes
/// back must still heal the lease: the retry never gives up, it only slows
/// down.
const GRACE_EXPIRY_MAX_BACKOFF: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(3)
};

/// Waits out one screen's reconnect grace and gives the screen back when its
/// account did not return.
///
/// One loss starts one timer, and the timer re-reads the deadline: a viewer
/// that reconnects clears it, and a later loss sets a new one.
///
/// A record that refuses the end leaves the control held in both places: the
/// timer tries again under the screen's guard, re-reading the lease so it
/// records one end even when another path settled it meanwhile. It keeps
/// trying with a capped backoff until the lease is settled, so a store that
/// recovers after an outage still records the one end; there is one timer per
/// grace, and it ends when the lease does.
///
/// The timer holds no reference across its wait, so a Space that stops is not
/// kept alive by a grace it will not serve: the wait is in the record and the
/// next process recovers it.
async fn wait_out_grace(server: std::sync::Weak<SpaceServer>, grace: crate::screens::ControlGrace) {
    let mut backoff = GRACE_EXPIRY_BACKOFF;
    'grace: loop {
        let deadline = match server.upgrade() {
            Some(server) => server.screens.grace_deadline(grace.computer, grace.bot),
            None => return,
        };
        let Some(deadline) = deadline else {
            return;
        };
        let now = std::time::Instant::now();
        if let Some(wait) = deadline.checked_duration_since(now) {
            tokio::time::sleep(wait).await;
        }
        loop {
            // Each attempt upgrades the timer's weak reference, so the timer
            // never keeps a stopped Space alive across its wait.
            let Some(active) = server.upgrade() else {
                return;
            };
            let ordering = active.screens.lock_control(grace.computer, grace.bot).await;
            let now = std::time::Instant::now();
            let Some(change) =
                active
                    .screens
                    .expire_intent(grace.computer, grace.bot, grace.controller, now)
            else {
                // Either the grace was extended by a reconnection or the
                // control ended some other way; both leave nothing to do.
                let again = active
                    .screens
                    .grace_deadline(grace.computer, grace.bot)
                    .is_some();
                drop(ordering);
                if !again {
                    return;
                }
                backoff = GRACE_EXPIRY_BACKOFF;
                continue 'grace;
            };
            // The record takes the end and the resumes it settles before the
            // live grace ends or the Computer hears it: a store failure leaves
            // the control held, and a retry records one end.
            let settled = crate::screens::control_resume_drafts(
                &active.state,
                change.computer(),
                change.bot(),
            );
            match record_control_change(&active, &change, settled).await {
                Ok(resumed) => {
                    let expired =
                        active
                            .screens
                            .expire(grace.computer, grace.bot, grace.controller, now);
                    debug_assert!(
                        expired.is_some(),
                        "the screen's guard holds the grace it planned on"
                    );
                    notify_control_change(&active.links, &active.state, &change);
                    drop(ordering);
                    if resumed {
                        active.runs.enqueue(&active, change.bot());
                    }
                    return;
                }
                Err(error) => {
                    drop(ordering);
                    eprintln!(
                        "neha: cannot record an ended screen grace; the screen stays held until the record takes it: {error}"
                    );
                    drop(active);
                    tokio::time::sleep(backoff).await;
                    backoff = backoff.saturating_mul(2).min(GRACE_EXPIRY_MAX_BACKOFF);
                    // The retry re-reads the lease under the guard: a release or
                    // a reconnection in between ends its work here.
                }
            }
        }
    }
}

/// Tells one Computer who holds a screen after a control change.
///
/// The Computer that serves the screen now hears it, not the channel the
/// viewer attached to: a reconnect replaces a channel, and the new one must
/// learn the change too.
pub(crate) fn notify_control_change(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    change: &crate::screens::ControlChange,
) {
    let Some(link) = links.link(change.computer()) else {
        return;
    };
    // The record took the change before this notice, so the generation it
    // carries is the one the action's dispatch is judged against.
    let generation = screen_generation(state, change.computer(), change.bot());
    // A claim holds the screen; a release or an expired grace frees it.
    notify_control_mode(
        &link,
        change.session(),
        change.bot(),
        change.controlled(),
        change.controlled(),
        generation,
    );
}

/// Returns one screen's handoff generation as the record holds it.
pub(super) fn screen_generation(state: &Mutex<crate::state::State>, computer: Id, bot: Id) -> u64 {
    state
        .lock()
        .map(|state| state.screen_generation(computer, bot))
        .unwrap_or(0)
}

/// Tells one Computer that a Bot's move ended the control of the screen it
/// left.
pub(crate) fn notify_control_moved(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    control: &crate::screens::EndedControl,
    bot: Id,
) {
    let Some(link) = links.link(control.computer) else {
        return;
    };
    let generation = screen_generation(state, control.computer, bot);
    notify_control_mode(&link, &control.session, bot, false, false, generation);
}

/// Tells one Computer that a screen is held for its User inside the reconnect
/// grace.
///
/// No session is connected, so nothing routes input, but the screen still
/// belongs to the User: its desktop must stay up and the Bot's screen actions
/// stay paused until the release or the end of the grace.
pub(crate) fn notify_control_grace(
    links: &crate::computer_link::ComputerLinks,
    state: &Mutex<crate::state::State>,
    computer: Id,
    session: &str,
    bot: Id,
) {
    let Some(link) = links.link(computer) else {
        return;
    };
    let generation = screen_generation(state, computer, bot);
    notify_control_mode(&link, session, bot, false, true, generation);
}

/// Tells one Computer that a session holds, or no longer holds, its screen.
///
/// The notice is reliable: a queue that cannot take it closes the channel, and
/// the reconnect restates the Space's state. An acknowledgement to a viewer
/// must never outlive the truth the Computer was told.
fn notify_control_mode(
    link: &crate::computer_link::ComputerLink,
    session: &str,
    bot: Id,
    controlled: bool,
    held: bool,
    generation: u64,
) {
    let _ = link.notify_control(HostFrame::ControlMode {
        session: session.to_owned(),
        bot: bot.to_string(),
        controlled,
        held,
        generation,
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
    if !server.screens.controls(session) {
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

/// What ending a lost input session found.
enum LostInputEnd {
    /// The control ended; the value names the Bot whose queue to wake.
    Ended(Option<Id>),
    /// The session no longer controlled the screen, so nothing was recorded.
    AlreadyFree,
    /// The record refused the end: control is unchanged and unacknowledged.
    Unrecorded,
}

/// Ends the control of a session whose key or button the bounded queue could
/// not take.
///
/// A dropped key-up would leave the desktop holding a key the User released,
/// and a dropped press would make one they hold invisible to the desktop. The
/// Space gives the screen back instead: the record takes the end, the Computer
/// hears it and releases what that session still holds down, the runs the
/// screen paused resume, and the viewer is told its keyboard and mouse no
/// longer reach the desktop. A store failure records nothing and tells
/// nothing: a control the record does not hold is not acknowledged.
async fn end_lost_input(
    server: &Arc<SpaceServer>,
    session: &str,
    computer: Id,
    bot: Id,
) -> LostInputEnd {
    let ordering = server.screens.lock_control(computer, bot).await;
    let Some(change) = server.screens.release_intent(session) else {
        drop(ordering);
        return LostInputEnd::AlreadyFree;
    };
    // The record takes the end and the resumes it settles before the live
    // control ends or the Computer hears it.
    let settled =
        crate::screens::control_resume_drafts(&server.state, change.computer(), change.bot());
    let resumed = match record_control_change(server, &change, settled).await {
        Ok(resumed) => resumed,
        Err(error) => {
            eprintln!("neha: cannot record a lost input session: {error}");
            drop(ordering);
            return LostInputEnd::Unrecorded;
        }
    };
    let released = server.screens.release(session);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the loss planned on"
    );
    notify_control_change(&server.links, &server.state, &change);
    drop(ordering);

    LostInputEnd::Ended(resumed.then_some(change.bot()))
}

/// The record event one screen control change writes.
///
/// One shape for every path that ends a control: a viewer's release, the end
/// of the grace, a command that releases the screen by name, and a Bot that
/// moves.
pub(crate) fn control_change_draft(change: &crate::screens::ControlChange) -> EventDraft {
    control_draft(
        change.session(),
        change.bot(),
        change.controller(),
        change.action(),
    )
}

/// The record event a Bot's move writes for the control its old screen lost.
pub(crate) fn control_moved_draft(control: &crate::screens::EndedControl, bot: Id) -> EventDraft {
    control_draft(&control.session, bot, control.controller, "moved")
}

/// The record event one control change writes, under its action's name.
fn control_draft(session: &str, bot: Id, controller: Id, action: &str) -> EventDraft {
    EventDraft::new(
        EventKind::ScreenControl,
        Author::User(controller),
        serde_json::json!({
            "session": session,
            "bot": bot,
            "controller": controller,
            "action": action,
        }),
    )
}

/// Records one screen control change and the waits it settles, for readers of
/// the record.
///
/// The change and the resumes or conversions it causes commit together: a
/// restart either reads both or neither. The caller persists before it applies
/// the live change or tells the Computer, so a store failure leaves the lease
/// and the runs' waits as they were and a retry records exactly one
/// transition. Returns whether the append resumed any run, so the caller wakes
/// its Bot's queue.
async fn record_control_change(
    server: &Arc<SpaceServer>,
    change: &crate::screens::ControlChange,
    settled: Vec<EventDraft>,
) -> Result<bool, StoreError> {
    let resumed = !settled.is_empty();
    let mut drafts = vec![control_change_draft(change)];
    drafts.extend(settled);
    record_events(
        server,
        format!("screen.control:{}:{}", change.session(), change.action()),
        drafts,
    )
    .await?;

    Ok(resumed)
}

/// Appends and applies events that are not a command's answer, and streams
/// them.
async fn record_events(
    server: &Arc<SpaceServer>,
    key: String,
    drafts: Vec<EventDraft>,
) -> Result<(), StoreError> {
    if drafts.is_empty() {
        return Ok(());
    }
    let appended = server
        .store
        .append(AppendRequest::new(Id::new(), key, drafts))
        .await?;
    if let Ok(mut state) = server.state.lock() {
        for event in &appended.events {
            if let Err(error) = state.apply(event) {
                eprintln!("neha: cannot project a screen change: {error}");
            }
        }
    }
    broadcast(server, &appended.events);

    Ok(())
}

/// Waits for a Computer's channel, so a watch can wake a sleeping worker.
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
                        .identity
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
