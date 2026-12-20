//! The 24-hour window reminder and WeChat typing heartbeat.

use super::*;

/// Whether a connection's 24-hour window is near enough to expiry to remind.
pub(crate) fn keepalive_window_due(now: i64, last_inbound_at: Option<i64>) -> bool {
    let Some(last) = last_inbound_at else {
        return false;
    };
    let remaining = last.saturating_add(PROACTIVE_WINDOW_US).saturating_sub(now);
    (KEEPALIVE_REMIND_MIN_US..=KEEPALIVE_REMIND_MAX_US).contains(&remaining)
}

/// Whether one unfinished Run keeps the User's window worth reminding.
pub(crate) fn keepalive_run_qualifies(
    status: RunStatus,
    started_at_us: Option<i64>,
    standing: bool,
    now: i64,
) -> bool {
    if !matches!(
        status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    ) {
        return false;
    }
    standing || started_at_us.is_some_and(|started| now.saturating_sub(started) > LONG_RUN_US)
}

/// Whether one Standing Work item is an upcoming Schedule due in the next day.
pub(crate) fn keepalive_schedule_qualifies(
    owner_matches: bool,
    paused: bool,
    done: bool,
    is_schedule: bool,
    next_due_us: Option<i64>,
    now: i64,
) -> bool {
    owner_matches
        && !paused
        && !done
        && is_schedule
        && next_due_us
            .is_some_and(|due| due >= now && due <= now.saturating_add(PROACTIVE_WINDOW_US))
}

/// Returns whether the User has work that justifies a reminder.
///
/// Only the User's own Runs and Automations count: a Schedule another Member
/// created on a shared Bot is their work, not this User's.
pub(super) fn keepalive_has_work(state: &State, user: Id, now: i64) -> bool {
    let runs = state.runs.values().any(|run| {
        if run.acting != user || run.quiet || run.subagent.is_some() {
            return false;
        }
        let standing = run.origin == RunOrigin::StandingWork || run.standing_work.is_some();
        let started = run.started_at.map(Timestamp::as_microseconds).or_else(|| {
            state
                .run_activity
                .get(&run.id)
                .map(|at| at.as_microseconds())
        });
        keepalive_run_qualifies(run.status, started, standing, now)
    });
    if runs {
        return true;
    }
    state.standing_work.values().any(|work| {
        keepalive_schedule_qualifies(
            work.creator == user,
            work.paused,
            work.done,
            matches!(work.trigger, StandingTrigger::Schedule(_)),
            work.next_due.map(Timestamp::as_microseconds),
            now,
        )
    })
}

/// Returns whether this exact 24-hour window was already reminded.
pub(super) fn keepalive_already_reminded(
    reminded: &HashMap<Id, i64>,
    connection: Id,
    last_inbound_at: i64,
) -> bool {
    reminded.get(&connection) == Some(&last_inbound_at)
}

/// Sends at most one calm reminder per 24-hour window and connection.
pub(super) async fn keepalive_tick(
    server: &Arc<SpaceServer>,
    reminded: &Arc<std::sync::Mutex<HashMap<Id, i64>>>,
    now: i64,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let connections = server.channels.connections();
    let live: HashSet<Id> = connections.iter().map(|connection| connection.id).collect();
    let mut due = Vec::new();
    {
        let Ok(mut guard) = reminded.lock() else {
            return;
        };
        guard.retain(|connection, _| live.contains(connection));
        for connection in connections {
            if connection.status != ChannelStatus::Active || connection.sync_mode != SyncMode::Smart
            {
                continue;
            }
            // Without a context token every send would fail; skip it instead
            // of warning once a minute for the whole 24-hour window.
            if connection.last_context_token.trim().is_empty() {
                continue;
            }
            let Some(last) = connection.last_inbound_at else {
                continue;
            };
            if !keepalive_window_due(now, Some(last)) {
                continue;
            }
            if keepalive_already_reminded(&guard, connection.id, last) {
                continue;
            }
            let (has_work, muted) = {
                let Ok(state) = server.state.read() else {
                    continue;
                };
                let bot = connection.target_bot(&state);
                let muted = match bot {
                    Some(bot) => state.notification_muted(
                        connection.user_id,
                        NotificationScope::Bot { bot },
                        Some(bot),
                    ),
                    None => {
                        state.notification_muted(connection.user_id, NotificationScope::Space, None)
                    }
                };
                (keepalive_has_work(&state, connection.user_id, now), muted)
            };
            if !has_work || muted {
                continue;
            }
            // Mark before spawning so the next tick cannot send a second copy
            // while this one is in flight; a failure clears the mark again.
            guard.insert(connection.id, last);
            due.push((connection, last));
        }
    }
    for (connection, last) in due {
        let server = Arc::clone(server);
        let reminded = Arc::clone(reminded);
        tokio::spawn(async move {
            let Some(current) = current_connection(&server, &connection).await else {
                forget_reminder(&reminded, connection.id, last);
                return;
            };
            let still_due = {
                let Ok(state) = server.state.read() else {
                    forget_reminder(&reminded, connection.id, last);
                    return;
                };
                let bot = current.target_bot(&state);
                let muted = match bot {
                    Some(bot) => state.notification_muted(
                        current.user_id,
                        NotificationScope::Bot { bot },
                        Some(bot),
                    ),
                    None => {
                        state.notification_muted(current.user_id, NotificationScope::Space, None)
                    }
                };
                current.user_id == connection.user_id
                    && current.status == ChannelStatus::Active
                    && current.sync_mode == SyncMode::Smart
                    && !current.last_context_token.trim().is_empty()
                    && keepalive_window_due(now_micros(), current.last_inbound_at)
                    && !muted
                    && keepalive_has_work(&state, current.user_id, now_micros())
            };
            if !still_due {
                forget_reminder(&reminded, connection.id, last);
                return;
            }
            match send_text(&server, &current, KEEPALIVE_TEXT).await {
                Ok(()) => tracing::debug!(
                    target: "neha::channel",
                    event = "channel.keepalive_sent",
                    "a nearly expired WeChat window reminder reached the phone"
                ),
                Err(error) => {
                    forget_reminder(&reminded, connection.id, last);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.keepalive_failed",
                        error = %error,
                        "a 24-hour window reminder could not be sent"
                    );
                }
            }
        });
    }
}

/// Clears a reminder mark when this window's send did not happen.
fn forget_reminder(reminded: &Arc<std::sync::Mutex<HashMap<Id, i64>>>, connection: Id, last: i64) {
    if let Ok(mut guard) = reminded.lock()
        && guard.get(&connection) == Some(&last)
    {
        guard.remove(&connection);
    }
}

/// The typing state one channel task keeps across heartbeats.
#[derive(Default)]
pub(super) struct TypingState {
    /// Each Run's channel origin, cached for as long as the Run appears in the
    /// live state. `None` says the Run was not started by a channel.
    origins: HashMap<Id, Option<Id>>,
    /// The connections whose indicator is currently on.
    typed: HashSet<Id>,
}

/// Returns whether one connection may report a typing indicator now.
pub(crate) fn typing_ready(connection: &ChannelConnection) -> bool {
    connection.status == ChannelStatus::Active
        && !connection.last_context_token.trim().is_empty()
        && connection
            .token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
}

/// Reports the typing indicator once, in the background, after an inbound
/// message started work.
///
/// The User just wrote, so the indicator must appear within a second rather
/// than on the next ten-second heartbeat. Every failure is silent and the
/// inbound path never waits for it.
pub(crate) fn trigger_typing(server: &Arc<SpaceServer>, connection: &ChannelConnection) {
    if !typing_ready(connection) {
        return;
    }
    let server = Arc::clone(server);
    let connection = connection.clone();
    tokio::spawn(async move {
        let Some(ticket) = server.channels.typing_ticket(&connection).await else {
            return;
        };
        let Ok(client) = server.channels.client(&connection) else {
            return;
        };
        let _ = client
            .set_typing(&connection.external_user_id, &ticket, true)
            .await;
    });
}

/// Reports the typing indicator for the active Runs this channel started.
///
/// Every failure is silent: a typing indicator is cosmetic and must never
/// disturb delivery. Tickets stay in memory for as long as their connection.
pub(super) async fn typing_tick(server: &Arc<SpaceServer>, state: &mut TypingState) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    // Only a Run that is working and User-facing may type. Keeping the origin
    // of non-channel Runs as `None` avoids one store read per heartbeat.
    let running: Vec<Id> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        state
            .runs
            .values()
            .filter(|run| run.status == RunStatus::Running && !run.quiet && run.subagent.is_none())
            .map(|run| run.id)
            .collect()
    };
    let running_ids: HashSet<Id> = running.iter().copied().collect();
    state.origins.retain(|run, _| running_ids.contains(run));
    let mut current = HashMap::new();
    for run in running {
        let origin = match state.origins.get(&run) {
            Some(origin) => *origin,
            None => match server.store.channel_run_origin(run).await {
                Ok(origin) => {
                    state.origins.insert(run, origin);
                    origin
                }
                // A failed read retries on the next heartbeat.
                Err(_) => continue,
            },
        };
        if let Some(connection) = typing_due(RunStatus::Running, origin) {
            current.insert(run, connection);
        }
    }
    let active_connections: HashSet<Id> = current.values().copied().collect();
    let stopped: Vec<Id> = state
        .typed
        .iter()
        .copied()
        .filter(|connection| !active_connections.contains(connection))
        .collect();
    for connection in stopped {
        stop_typing(server, connection).await;
        state.typed.remove(&connection);
    }
    let mut reported = HashSet::new();
    for connection_id in current.values() {
        if !reported.insert(*connection_id) {
            continue;
        }
        let Some(connection) = server.channels.connection(*connection_id) else {
            continue;
        };
        if !typing_ready(&connection) {
            continue;
        }
        let Some(ticket) = server.channels.typing_ticket(&connection).await else {
            continue;
        };
        let Ok(client) = server.channels.client(&connection) else {
            continue;
        };
        if client
            .set_typing(&connection.external_user_id, &ticket, true)
            .await
            .is_ok()
        {
            state.typed.insert(*connection_id);
        }
    }
}

/// Best-effort cancels the indicator of one connection whose Runs ended.
async fn stop_typing(server: &Arc<SpaceServer>, connection: Id) {
    let Some(connection) = server.channels.connection(connection) else {
        return;
    };
    if !typing_ready(&connection) {
        return;
    }
    let Some(ticket) = server.channels.typing_ticket(&connection).await else {
        return;
    };
    let Ok(client) = server.channels.client(&connection) else {
        return;
    };
    let _ = client
        .set_typing(&connection.external_user_id, &ticket, false)
        .await;
}
