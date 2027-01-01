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
    automation: bool,
    now: i64,
) -> bool {
    if !matches!(
        status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    ) {
        return false;
    }
    automation || started_at_us.is_some_and(|started| now.saturating_sub(started) > LONG_RUN_US)
}

/// Whether one Automation is an upcoming Schedule due in the next day.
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
        let automation = run.origin == RunOrigin::Automation || run.automation.is_some();
        let started = run.started_at.map(Timestamp::as_microseconds).or_else(|| {
            state
                .run_activity
                .get(&run.id)
                .map(|at| at.as_microseconds())
        });
        keepalive_run_qualifies(run.status, started, automation, now)
    });
    if runs {
        return true;
    }
    state.automation.values().any(|work| {
        if work.creator != user || work.paused || work.done {
            return false;
        }
        match work.trigger {
            AutomationTrigger::Schedule(_) => keepalive_schedule_qualifies(
                true,
                false,
                false,
                true,
                work.next_due.map(Timestamp::as_microseconds),
                now,
            ),
            // An active Watch or Webhook can fire proactively at any time in
            // the next 24h.
            AutomationTrigger::Watch(_) | AutomationTrigger::Webhook(_) => true,
        }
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
    deliveries: &mut DeliveryPool,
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
            // Only WeChat enforces a 24-hour proactive messaging window.
            if connection.kind != ChannelKind::Weixin {
                continue;
            }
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
        let mut reminder_guard = KeepaliveReminderGuard {
            reminded: Arc::clone(reminded),
            connection: connection.id,
            last,
            sent: false,
        };
        deliveries
            .spawn(async move {
                let Some(current) = current_connection(&server, &connection).await else {
                    return;
                };
                let still_due = {
                    let Ok(state) = server.state.read() else {
                        return;
                    };
                    let bot = current.target_bot(&state);
                    let muted = match bot {
                        Some(bot) => state.notification_muted(
                            current.user_id,
                            NotificationScope::Bot { bot },
                            Some(bot),
                        ),
                        None => state.notification_muted(
                            current.user_id,
                            NotificationScope::Space,
                            None,
                        ),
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
                    return;
                }
                let locale = server.channels.resolve_locale(&current, None).await;
                match send_text(&server, &current, copy::keepalive_text(locale)).await {
                    Ok(()) => {
                        reminder_guard.mark_sent();
                        tracing::debug!(
                            target: "neha::channel",
                            event = "channel.keepalive_sent",
                            "a nearly expired WeChat window reminder reached the phone"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.keepalive_failed",
                            error = %error,
                            "a 24-hour window reminder could not be sent"
                        );
                    }
                }
            })
            .await;
    }
}

/// Ensures a `reminded` entry inserted before spawning a keepalive delivery is
/// cleared if the task fails, returns early, panics, or is aborted on shutdown.
struct KeepaliveReminderGuard {
    reminded: Arc<std::sync::Mutex<HashMap<Id, i64>>>,
    connection: Id,
    last: i64,
    sent: bool,
}

impl KeepaliveReminderGuard {
    fn mark_sent(&mut self) {
        self.sent = true;
    }
}

impl Drop for KeepaliveReminderGuard {
    fn drop(&mut self) {
        if !self.sent {
            forget_reminder(&self.reminded, self.connection, self.last);
        }
    }
}

/// Clears a reminder mark when this window's send did not happen.
fn forget_reminder(reminded: &Arc<std::sync::Mutex<HashMap<Id, i64>>>, connection: Id, last: i64) {
    let mut guard = reminded
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.get(&connection) == Some(&last) {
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
    /// The last instant a typing heartbeat was sent to each connection, so
    /// WeChat stays on a 10-second cadence while Telegram refreshes every 4s.
    last_sent: HashMap<Id, std::time::Instant>,
}

/// Returns whether one connection may report a typing indicator now.
pub(crate) fn typing_ready(connection: &ChannelConnection) -> bool {
    if connection.status != ChannelStatus::Active
        || connection
            .token
            .as_deref()
            .is_none_or(|token| token.is_empty())
    {
        return false;
    }
    match connection.kind {
        ChannelKind::Weixin => !connection.last_context_token.trim().is_empty(),
        ChannelKind::Telegram => !connection.external_user_id.trim().is_empty(),
    }
}

/// Reports the typing indicator once, in the background, after an inbound
/// message started work.
pub(crate) fn trigger_typing(server: &Arc<SpaceServer>, connection: &ChannelConnection) {
    if !typing_ready(connection) || server.is_closed() {
        return;
    }
    let mut stopping = server.subscribe_channel_stopping();
    let Some(flight) = TypingFlightGuard::acquire(connection.id) else {
        return;
    };
    let server = Arc::clone(server);
    let connection = connection.clone();
    tokio::spawn(async move {
        let _flight = flight;
        let report = async {
            match connection.kind {
                ChannelKind::Weixin => {
                    let Some(ticket) = server.channels.typing_ticket(&connection).await else {
                        return;
                    };
                    let Ok(client) = server.channels.client(&connection) else {
                        return;
                    };
                    let _ = client
                        .set_typing(&connection.external_user_id, &ticket, true)
                        .await;
                }
                ChannelKind::Telegram => {
                    let Ok(client) = server.channels.telegram_client(&connection) else {
                        return;
                    };
                    let _ = client
                        .send_chat_action(&connection.external_user_id, "typing")
                        .await;
                }
            }
        };
        tokio::select! {
            biased;
            _ = stopping.recv() => {}
            _ = report => {}
        }
    });
}

/// One connection's in-flight typing request, keyed by connection id.
static TYPING_FLIGHTS: std::sync::LazyLock<std::sync::Mutex<HashSet<Id>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

/// Clears a connection's typing single-flight when its task ends or aborts.
pub(super) struct TypingFlightGuard(Id);

impl TypingFlightGuard {
    pub(super) fn acquire(connection: Id) -> Option<Self> {
        let inserted = {
            let mut flights = TYPING_FLIGHTS
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            flights.insert(connection)
        };
        inserted.then_some(Self(connection))
    }
}

impl Drop for TypingFlightGuard {
    fn drop(&mut self) {
        let mut flights = TYPING_FLIGHTS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        flights.remove(&self.0);
    }
}

/// Reports the typing indicator for the active Runs this channel started.
pub(super) async fn typing_tick(server: &Arc<SpaceServer>, state: &mut TypingState) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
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
            None => match server.store.channels().channel_run_origin(run).await {
                Ok(origin) => {
                    state.origins.insert(run, origin);
                    origin
                }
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
        state.last_sent.remove(&connection);
    }
    let now_instant = std::time::Instant::now();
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
        let cadence = match connection.kind {
            ChannelKind::Weixin => TYPING_INTERVAL,
            ChannelKind::Telegram => TELEGRAM_TYPING_INTERVAL,
        };
        if state
            .last_sent
            .get(connection_id)
            .is_some_and(|last| now_instant.saturating_duration_since(*last) < cadence)
        {
            continue;
        }
        let sent = match connection.kind {
            ChannelKind::Weixin => {
                if let Some(ticket) = server.channels.typing_ticket(&connection).await
                    && let Ok(client) = server.channels.client(&connection)
                {
                    client
                        .set_typing(&connection.external_user_id, &ticket, true)
                        .await
                        .is_ok()
                } else {
                    false
                }
            }
            ChannelKind::Telegram => {
                if let Ok(client) = server.channels.telegram_client(&connection) {
                    client
                        .send_chat_action(&connection.external_user_id, "typing")
                        .await
                        .is_ok()
                } else {
                    false
                }
            }
        };
        if sent {
            state.typed.insert(*connection_id);
            state.last_sent.insert(*connection_id, now_instant);
        }
    }
}

/// Best-effort cancels the indicator of one connection whose Runs ended.
async fn stop_typing(server: &Arc<SpaceServer>, connection: Id) {
    let Some(connection) = server.channels.connection(connection) else {
        return;
    };
    if connection.kind != ChannelKind::Weixin || !typing_ready(&connection) {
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
