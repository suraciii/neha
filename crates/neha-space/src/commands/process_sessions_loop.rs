//! App entry that ends and calibrates managed process sessions.
//!
//! The session registry, session rules, and launch secrets live in
//! [`neha_bot::process_sessions`]; this module owns the event subscription,
//! periodic sweep, Computer calibration, and Run-end notification.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::id::Id;
use tokio::sync::broadcast;

use crate::commands::plane::CommandPlane;

/// How long one background calibrate or process-event sweep pass may run
/// before the single-flight guard cancels it so a stalled Computer RPC cannot
/// pile up overlapping tasks.
const BACKGROUND_TASK_DEADLINE: Duration = Duration::from_secs(30);

struct FlightGuard(Arc<AtomicBool>);

impl Drop for FlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Runs `task` in a detached Tokio task if no earlier pass on `in_flight` is
/// still active, cancelling the pass after `deadline` so a stalled RPC cannot
/// accumulate overlapping background work.
fn spawn_single_flight<F>(
    in_flight: &Arc<AtomicBool>,
    deadline: Duration,
    label: &'static str,
    task: F,
) -> bool
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if in_flight.swap(true, Ordering::SeqCst) {
        return false;
    }
    let guard = FlightGuard(Arc::clone(in_flight));
    tokio::spawn(async move {
        let _guard = guard;
        if tokio::time::timeout(deadline, task).await.is_err() {
            tracing::warn!(
                target: "neha::process",
                task = label,
                deadline_secs = deadline.as_secs(),
                "background process session task timed out"
            );
        }
    });
    true
}

/// Ends the sessions of every Run that has finished.
///
/// A Run's terminal event is the one place every path meets: a stop, a
/// cancellation, a failure, and a normal end all record it. The task follows
/// that stream instead of each caller, so a session cannot outlive its Run
/// because one end path forgot it. A periodic sweep covers a broadcast the
/// task was too far behind to receive.
pub(crate) fn spawn(
    plane: Arc<CommandPlane>,
    mut stopping: broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let holder = plane.plane_holder();
        let calibrate_flight = Arc::new(AtomicBool::new(false));
        let sweep_flight = Arc::new(AtomicBool::new(false));
        let mut events = plane.events.subscribe();
        let mut sweep_intervals = plane.links.process_session_sweep_interval();
        let initial = *sweep_intervals.borrow_and_update();
        let mut sweep = tokio::time::interval_at(tokio::time::Instant::now() + initial, initial);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                changed = sweep_intervals.changed() => {
                    if changed.is_ok() {
                        let next = *sweep_intervals.borrow_and_update();
                        sweep = tokio::time::interval_at(tokio::time::Instant::now() + next, next);
                        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    }
                }
                _ = sweep.tick() => {
                    sweep_finished(&plane);
                    // An in-process Computer has no daemon loop of its own, so
                    // this sweep also reclaims its exited background sessions.
                    plane.process_sessions().reclaim_in_process_background();
                    // A notice can be lost only if the Computer's channel
                    // breaks, and a broken channel is corrected on disconnect;
                    // the sweep still asks every Computer that has active
                    // sessions what it really runs, so a missed notice cannot
                    // keep a Worker awake for the rest of the Run.
                    spawn_single_flight(
                        &calibrate_flight,
                        BACKGROUND_TASK_DEADLINE,
                        "calibrate",
                        calibrate(Arc::clone(&plane)),
                    );
                    // Hosted lifetimes and exited tombstones are enforced here
                    // as well as on the Computer: a Worker this Space failed to
                    // stop must not keep billing for a forgotten process.
                    spawn_single_flight(
                        &sweep_flight,
                        BACKGROUND_TASK_DEADLINE,
                        "process_events_sweep",
                        neha_bot::process_events::sweep(Arc::clone(&holder)),
                    );
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        if event.kind != neha::record::EventKind::RunFinished {
                            continue;
                        }
                        if let Ok(neha::record::EventData::RunFinished(finished)) =
                            event.kind.decode(&event.data)
                            && let neha::record::Author::Bot(bot) = event.author
                        {
                            end_run(&plane, bot, finished.run);
                        }
                    }
                    // A sweep catches every Run whose end the task missed.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        sweep_finished(&plane);
                        spawn_single_flight(
                            &calibrate_flight,
                            BACKGROUND_TASK_DEADLINE,
                            "calibrate",
                            calibrate(Arc::clone(&plane)),
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    })
}

/// Ends the sessions of every Run the record no longer calls active.
fn sweep_finished(plane: &CommandPlane) {
    let runs = plane.process_sessions().known_runs();
    if runs.is_empty() {
        return;
    }
    let mut finished: Vec<(Option<Id>, Id)> = Vec::new();
    {
        let Ok(state) = plane.state.read() else {
            return;
        };
        for (run, tracked_bot) in runs {
            match state.runs.get(&run) {
                Some(view) if view.status.is_active() => continue,
                Some(view) => finished.push((Some(view.bot), run)),
                // Absent from `state.runs`: the Run was evicted from the
                // bounded run map or its Bot was deleted. End its sessions so
                // neither the registry nor the Computer leaks them forever.
                None => finished.push((tracked_bot, run)),
            }
        }
    }
    for (bot, run) in finished {
        match bot {
            Some(bot) => end_run(plane, bot, run),
            None => {
                // Only `opening()` was called before the Run vanished from
                // `state.runs`; drop its stale tracking entry.
                let _ = plane.process_sessions().run_ended(run);
            }
        }
    }
}

/// Asks every Computer with active sessions what it really runs.
///
/// A session's natural-end notice can be lost only with the channel that
/// carried it, and a disconnect corrects all of that channel's sessions. This
/// sweep is the belt to that braces: a Computer still connected answers its
/// own list, and a session it no longer runs stops counting as work.
async fn calibrate(plane: Arc<CommandPlane>) {
    let sessions = plane.process_sessions();
    let active = sessions.active_sessions();
    let mut groups: std::collections::HashMap<(Id, Id, Id), Vec<String>> =
        std::collections::HashMap::new();
    for (computer, bot, run, session) in active {
        groups
            .entry((computer, bot, run))
            .or_default()
            .push(session);
    }
    for ((computer, bot, run), checked) in groups {
        if let Some(manager) = plane.local_process_manager_if_any(computer) {
            let listed = manager
                .list(neha_computer::local::ProcessOwner {
                    bot: &bot.to_string(),
                    run: &run.to_string(),
                })
                .await;
            sessions.reconcile(computer, run, &checked, &listed.sessions);
            continue;
        }
        let Some(channel) = plane.links.channel(computer) else {
            continue;
        };
        let Some(listed) = channel
            .list_processes(&bot.to_string(), &run.to_string(), None, false)
            .await
        else {
            continue;
        };
        sessions.reconcile(computer, run, &checked, &listed.sessions);
    }
    // Background sessions are grouped by their owner key instead of a Run:
    // the question to the Computer is "what does this Bot still run for this
    // owner", and a session the answer omits ended without its notice.
    let mut backgrounds: std::collections::HashMap<(Id, Id, String), Vec<String>> =
        std::collections::HashMap::new();
    for (computer, bot, owner, session) in sessions.active_background_processes() {
        backgrounds
            .entry((computer, bot, owner))
            .or_default()
            .push(session);
    }
    for ((computer, bot, owner), checked) in backgrounds {
        if let Some(manager) = plane.local_process_manager_if_any(computer) {
            let listed = manager
                .list_for(&bot.to_string(), "", Some(&owner), true)
                .await;
            for session in
                sessions.reconcile_background(computer, &owner, &checked, &listed.sessions)
            {
                let Some(deps) = sessions.event_scope().and_then(|scope| scope.upgrade()) else {
                    continue;
                };
                tokio::spawn(async move {
                    neha_bot::process_events::ended_elsewhere(
                        &deps,
                        computer,
                        session,
                        "the Computer no longer holds this process",
                    )
                    .await;
                });
            }
            continue;
        }
        let Some(channel) = plane.links.channel(computer) else {
            continue;
        };
        let Some(listed) = channel
            .list_processes(&bot.to_string(), "", Some(&owner), true)
            .await
        else {
            continue;
        };
        for session in sessions.reconcile_background(computer, &owner, &checked, &listed.sessions) {
            let Some(deps) = sessions.event_scope().and_then(|scope| scope.upgrade()) else {
                continue;
            };
            tokio::spawn(async move {
                neha_bot::process_events::ended_elsewhere(
                    &deps,
                    computer,
                    session,
                    "the Computer no longer holds this process",
                )
                .await;
            });
        }
    }
}

/// Tells every Computer one Run used to end the Run's sessions.
fn end_run(plane: &CommandPlane, bot: Id, run: Id) {
    let sessions = plane.process_sessions();
    for computer in sessions.run_ended(run) {
        if let Some(manager) = plane.local_process_manager_if_any(computer) {
            manager.cancel_run(neha_computer::local::ProcessOwner {
                bot: &bot.to_string(),
                run: &run.to_string(),
            });
            continue;
        }
        let Some(channel) = plane.links.channel(computer) else {
            continue;
        };
        // The notice must arrive: a Run's sessions must not outlive it, and a
        // bounded queue that refuses it closes the channel instead, which makes
        // the Computer end everything it started.
        channel.stop_process_run(&bot.to_string(), &run.to_string());
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha_bot::process_sessions::LaunchSecrets;

    /// The empty startup rule set one registry test names.
    fn no_secrets() -> std::sync::Arc<LaunchSecrets> {
        std::sync::Arc::new(LaunchSecrets::default())
    }

    #[tokio::test]
    async fn sweep_finished_cleans_evicted_deleted_and_multiple_finished_runs_in_one_pass() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let plane = std::sync::Arc::clone(&space.plane);
        let sessions = plane.process_sessions();

        let computer = Id::new();
        let active_bot = Id::new();
        let active_run = Id::new();
        let finished_bot_1 = Id::new();
        let finished_run_1 = Id::new();
        let finished_bot_2 = Id::new();
        let finished_run_2 = Id::new();
        let evicted_bot = Id::new();
        let evicted_run = Id::new();
        let opening_only_run = Id::new();

        // Populate `state.runs` with one active Run and two finished Runs;
        // `evicted_run` and `opening_only_run` are deliberately absent (evicted
        // or BotDeleted).
        let make_run =
            |id: Id, bot: Id, status: neha_record::state::RunStatus| neha_record::state::RunView {
                queued_at: None,
                cwd_configured: false,
                id,
                chat: Id::new(),
                bot,
                acting: Id::new(),
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                origin_attended: false,
                origin_automation: None,
                automation: None,
                quiet: false,
                automation_command: None,
                automation_interval: None,
                automation_generation: None,
                automation_scheduled_at: None,
                automation_manual: false,
                automation_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                allow_silent: false,
                message: Id::new(),
                thread_id: None,
                seq: neha::seq::Seq::ZERO,
                started: None,
                started_at: None,
                finished_at: None,
                status,
                reply: None,
                usage: None,
                usage_seq: neha::seq::Seq::ZERO,
                error: None,
                error_code: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                result: None,
                delivered: false,
                tainted: None,
                external_taint: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                locale: None,
            };
        {
            let mut state = plane.state.write().unwrap();
            state.runs.insert(
                active_run,
                make_run(
                    active_run,
                    active_bot,
                    neha_record::state::RunStatus::Running,
                ),
            );
            state.runs.insert(
                finished_run_1,
                make_run(
                    finished_run_1,
                    finished_bot_1,
                    neha_record::state::RunStatus::Succeeded,
                ),
            );
            state.runs.insert(
                finished_run_2,
                make_run(
                    finished_run_2,
                    finished_bot_2,
                    neha_record::state::RunStatus::Failed,
                ),
            );
        }

        sessions.opened(
            computer,
            active_bot,
            active_run,
            "s-active",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            finished_bot_1,
            finished_run_1,
            "s-fin-1",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            finished_bot_2,
            finished_run_2,
            "s-fin-2",
            no_secrets(),
            None,
        );
        sessions.opened(
            computer,
            evicted_bot,
            evicted_run,
            "s-evicted",
            no_secrets(),
            None,
        );
        sessions.opening(computer, evicted_bot, opening_only_run);
        assert_eq!(sessions.active(computer), 4);
        assert_eq!(sessions.known_runs().len(), 5);

        // One single sweep must end BOTH finished Runs AND the evicted Run AND
        // drop the opening-only Run, while keeping the active Run untouched.
        super::sweep_finished(&plane);

        assert_eq!(
            sessions.active(computer),
            1,
            "only the still-active Run's session should remain"
        );
        let remaining: Vec<Id> = sessions
            .known_runs()
            .into_iter()
            .map(|(run, _)| run)
            .collect();
        assert_eq!(
            remaining,
            vec![active_run],
            "every finished and evicted/deleted Run must be swept in one pass"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn single_flight_suppresses_overlap_and_releases_after_deadline() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;

        let in_flight = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(tokio::sync::Notify::new());

        let entered_first = Arc::clone(&entered);
        let started_first = Arc::clone(&started);
        assert!(super::spawn_single_flight(
            &in_flight,
            Duration::from_secs(5),
            "test_first",
            async move {
                started_first.fetch_add(1, Ordering::SeqCst);
                entered_first.notify_one();
                std::future::pending::<()>().await;
            },
        ));
        entered.notified().await;

        let started_overlap = Arc::clone(&started);
        assert!(
            !super::spawn_single_flight(
                &in_flight,
                Duration::from_secs(5),
                "test_overlap",
                async move {
                    started_overlap.fetch_add(1, Ordering::SeqCst);
                },
            ),
            "a second spawn must be skipped while the first pass is still in flight"
        );
        assert_eq!(started.load(Ordering::SeqCst), 1);

        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::task::yield_now().await;
        assert!(
            !in_flight.load(Ordering::SeqCst),
            "expiring the deadline must release the single-flight guard"
        );

        let done = Arc::new(tokio::sync::Notify::new());
        let done_next = Arc::clone(&done);
        let started_next = Arc::clone(&started);
        assert!(super::spawn_single_flight(
            &in_flight,
            Duration::from_secs(5),
            "test_next",
            async move {
                started_next.fetch_add(1, Ordering::SeqCst);
                done_next.notify_one();
            },
        ));
        done.notified().await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }
}
