//! App entry that ends and calibrates managed process sessions.
//!
//! The session registry, session rules, and launch secrets live in
//! [`neha_bot::process_sessions`]; this module owns the event subscription,
//! periodic sweep, Computer calibration, and Run-end notification.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::computer::ProcessInfo;
use neha::id::Id;
use tokio::sync::broadcast;

use crate::commands::plane::CommandPlane;

/// How long the calibrate RPC listing phase or one process-event sweep pass
/// may run before it is abandoned so a stalled Computer RPC cannot pile up
/// overlapping tasks.
const BACKGROUND_TASK_DEADLINE: Duration = Duration::from_secs(30);

/// Maximum concurrent `ended_elsewhere` reconciliation tasks one calibration
/// pass may run at once.
const MAX_CALIBRATE_ENDED_TASKS: usize = 4;

struct FlightGuard(Arc<AtomicBool>);

impl Drop for FlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Runs `task` in a detached Tokio task if no earlier pass on `in_flight` is
/// still active, optionally cancelling the pass after `deadline` so a stalled
/// RPC cannot accumulate overlapping background work.
fn spawn_single_flight<F>(
    in_flight: &Arc<AtomicBool>,
    deadline: Option<Duration>,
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
        match deadline {
            Some(deadline) => {
                if tokio::time::timeout(deadline, task).await.is_err() {
                    tracing::warn!(
                        target: "neha::process",
                        task = label,
                        deadline_secs = deadline.as_secs(),
                        "background process session task timed out"
                    );
                }
            }
            None => task.await,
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
                    let mut stop_calibrate = stopping.resubscribe();
                    let plane_calibrate = Arc::clone(&plane);
                    spawn_single_flight(
                        &calibrate_flight,
                        None,
                        "calibrate",
                        async move {
                            tokio::select! {
                                biased;
                                _ = stop_calibrate.recv() => {}
                                _ = calibrate(plane_calibrate) => {}
                            }
                        },
                    );
                    // Hosted lifetimes and exited tombstones are enforced here
                    // as well as on the Computer: a Worker this Space failed to
                    // stop must not keep billing for a forgotten process.
                    let mut stop_sweep = stopping.resubscribe();
                    let holder_sweep = Arc::clone(&holder);
                    spawn_single_flight(
                        &sweep_flight,
                        Some(BACKGROUND_TASK_DEADLINE),
                        "process_events_sweep",
                        async move {
                            tokio::select! {
                                biased;
                                _ = stop_sweep.recv() => {}
                                _ = neha_bot::process_events::sweep(holder_sweep) => {}
                            }
                        },
                    );
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        if event.kind != neha::record::EventKind::RunFinished {
                            continue;
                        }
                        if let Ok(neha::record::EventData::RunFinished(finished)) =
                            event.kind.decode(&event.data)
                        {
                            neha_mcp::forget_session_scope(finished.run);
                            if let neha::record::Author::Bot(bot) = event.author {
                                end_run(&plane, bot, finished.run);
                            }
                        }
                    }
                    // A sweep catches every Run whose end the task missed.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        sweep_finished(&plane);
                        let mut stop_calibrate = stopping.resubscribe();
                        let plane_calibrate = Arc::clone(&plane);
                        spawn_single_flight(
                            &calibrate_flight,
                            None,
                            "calibrate",
                            async move {
                                tokio::select! {
                                    biased;
                                    _ = stop_calibrate.recv() => {}
                                    _ = calibrate(plane_calibrate) => {}
                                }
                            },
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
                neha_mcp::forget_session_scope(run);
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
    let background_results = collect_calibration(&plane).await;
    settle_calibration(&plane, background_results).await;
}

/// Lists each Computer's processes within the RPC deadline and returns the
/// background listings that succeeded before the deadline cut the pass.
async fn collect_calibration(
    plane: &Arc<CommandPlane>,
) -> Vec<(Id, String, Vec<String>, Vec<ProcessInfo>)> {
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
    let rpc_deadline = tokio::time::Instant::now() + BACKGROUND_TASK_DEADLINE;
    let mut rpc_timed_out = false;
    for ((computer, bot, run), checked) in groups {
        if plane.is_closed() {
            break;
        }
        if let Some(manager) = plane.local_process_manager_if_any(computer) {
            let listed = match tokio::time::timeout_at(
                rpc_deadline,
                manager.list(neha_computer::local::ProcessOwner {
                    bot: &bot.to_string(),
                    run: &run.to_string(),
                }),
            )
            .await
            {
                Ok(listed) => listed,
                Err(_) => {
                    rpc_timed_out = true;
                    break;
                }
            };
            sessions.reconcile(computer, run, &checked, &listed.sessions);
            continue;
        }
        let Some(channel) = plane.links.channel(computer) else {
            continue;
        };
        let listed = match tokio::time::timeout_at(
            rpc_deadline,
            channel.list_processes(&bot.to_string(), &run.to_string(), None, false),
        )
        .await
        {
            Ok(Some(listed)) => listed,
            Ok(None) => continue,
            Err(_) => {
                rpc_timed_out = true;
                break;
            }
        };
        sessions.reconcile(computer, run, &checked, &listed.sessions);
    }
    // Background sessions are grouped by their owner key instead of a Run:
    // the question to the Computer is "what does this Bot still run for this
    // owner", and a session the answer omits ended without its notice.
    let mut background_results: Vec<(Id, String, Vec<String>, Vec<ProcessInfo>)> = Vec::new();
    if !rpc_timed_out {
        let mut backgrounds: std::collections::HashMap<(Id, Id, String), Vec<String>> =
            std::collections::HashMap::new();
        for (computer, bot, owner, session) in sessions.active_background_processes() {
            backgrounds
                .entry((computer, bot, owner))
                .or_default()
                .push(session);
        }
        for ((computer, bot, owner), checked) in backgrounds {
            if plane.is_closed() {
                break;
            }
            let listed = if let Some(manager) = plane.local_process_manager_if_any(computer) {
                match tokio::time::timeout_at(
                    rpc_deadline,
                    manager.list_for(&bot.to_string(), "", Some(&owner), true),
                )
                .await
                {
                    Ok(listed) => listed,
                    Err(_) => {
                        rpc_timed_out = true;
                        break;
                    }
                }
            } else {
                let Some(channel) = plane.links.channel(computer) else {
                    continue;
                };
                match tokio::time::timeout_at(
                    rpc_deadline,
                    channel.list_processes(&bot.to_string(), "", Some(&owner), true),
                )
                .await
                {
                    Ok(Some(listed)) => listed,
                    Ok(None) => continue,
                    Err(_) => {
                        rpc_timed_out = true;
                        break;
                    }
                }
            };
            background_results.push((computer, owner, checked, listed.sessions));
        }
    }
    if rpc_timed_out {
        tracing::warn!(
            target: "neha::process",
            event = "process.calibrate_timeout",
            deadline_secs = BACKGROUND_TASK_DEADLINE.as_secs(),
            "background process session calibration timed out while listing Computer processes; unpolled sessions stay active for the next pass"
        );
    }
    background_results
}

/// Reconciles the background listings collected before the RPC deadline and
/// runs their `ended_elsewhere` tasks outside that deadline.
async fn settle_calibration(
    plane: &Arc<CommandPlane>,
    background_results: Vec<(Id, String, Vec<String>, Vec<ProcessInfo>)>,
) {
    let sessions = plane.process_sessions();
    let mut ended_tasks = tokio::task::JoinSet::new();
    for (computer, owner, checked, listed) in background_results {
        if plane.is_closed() {
            ended_tasks.abort_all();
            break;
        }
        let missing = sessions.reconcile_background(computer, &owner, &checked, &listed);
        for session in missing {
            if plane.is_closed() {
                ended_tasks.abort_all();
                return;
            }
            let Some(deps) = sessions.event_scope().and_then(|scope| scope.upgrade()) else {
                continue;
            };
            while ended_tasks.len() >= MAX_CALIBRATE_ENDED_TASKS {
                let _ = ended_tasks.join_next().await;
            }
            ended_tasks.spawn(crate::commands::command_root(async move {
                neha_bot::process_events::ended_elsewhere(
                    &deps,
                    computer,
                    session,
                    "the Computer no longer holds this process",
                )
                .await;
            }));
        }
    }
    while ended_tasks.join_next().await.is_some() {}
}

/// Tells every Computer one Run used to end the Run's sessions.
fn end_run(plane: &CommandPlane, bot: Id, run: Id) {
    neha_mcp::forget_session_scope(run);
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
            Some(Duration::from_secs(5)),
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
                Some(Duration::from_secs(5)),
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
            Some(Duration::from_secs(5)),
            "test_next",
            async move {
                started_next.fetch_add(1, Ordering::SeqCst);
                done_next.notify_one();
            },
        ));
        done.notified().await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn run_finished_event_forgets_mcp_session_scope() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let plane = std::sync::Arc::clone(&space.plane);
        let ended_run = Id::new();
        let active_run = Id::new();
        let bot = Id::new();
        let security = neha_mcp::SecurityPolicy {
            allow_private_endpoints: true,
            ..Default::default()
        };
        let headers = std::collections::BTreeMap::new();
        let url = "https://mcp.example.test/rpc";

        let ended_before = crate::mcp::session_client(
            ended_run,
            url,
            Some("secret-a"),
            &headers,
            security.clone(),
        )
        .expect("cache ended run MCP session");
        let active_before = crate::mcp::session_client(
            active_run,
            url,
            Some("secret-b"),
            &headers,
            security.clone(),
        )
        .expect("cache active run MCP session");

        let (stop_tx, _) = tokio::sync::broadcast::channel::<()>(1);
        let loop_handle = super::spawn(std::sync::Arc::clone(&plane), stop_tx.subscribe());
        // Yield once so the loop subscribes to `plane.events` before we publish.
        tokio::task::yield_now().await;

        let _ = plane.events.send(std::sync::Arc::new(neha::record::Event {
            seq: neha::seq::Seq::ZERO,
            at: neha::time::Timestamp::now(),
            kind: neha::record::EventKind::RunFinished,
            version: 1,
            author: neha::record::Author::Bot(bot),
            acting: None,
            command: None,
            data: serde_json::json!({
                "run": ended_run,
                "status": "succeeded",
            }),
        }));

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let probe = crate::mcp::session_client(
                    ended_run,
                    url,
                    Some("secret-a"),
                    &headers,
                    security.clone(),
                )
                .expect("re-probe ended run MCP session");
                if !std::sync::Arc::ptr_eq(&ended_before, &probe) {
                    neha_mcp::forget_session_scope(ended_run);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("RunFinished must evict the ended Run's cached MCP session");

        let active_after =
            crate::mcp::session_client(active_run, url, Some("secret-b"), &headers, security)
                .expect("active run MCP session must remain cached");
        assert!(
            std::sync::Arc::ptr_eq(&active_before, &active_after),
            "evicting an ended Run must not drop another Run's cached MCP session"
        );
        neha_mcp::forget_session_scope(active_run);
        let _ = stop_tx.send(());
        let _ = loop_handle.await;
    }

    #[tokio::test]
    async fn calibrate_settles_reconciled_backgrounds_after_the_rpc_deadline() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use neha_computer::channel::HostFrame;
        use neha_computer::{ActionResult, ActionStatus, ToolOutput};
        use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

        let space = crate::commands::fixtures::TestSpace::builder()
            .clock(Arc::new(neha_record::clock::ManualClock::default()))
            .open()
            .await;
        let plane = Arc::clone(&space.plane);
        let sessions = plane.process_sessions();
        sessions.set_reconcile_exit_grace(Duration::ZERO);
        sessions.install_event_scope(neha_bot::process_events::EventScope::from_deps(
            space.deps(),
        ));

        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let now = neha::time::Timestamp::now().as_microseconds() / 1_000;
        // Four listings answer immediately (so they are reconciled and must be
        // settled outside the deadline); the rest stay silent until the 30s
        // RPC deadline cuts the pass, leaving the unpolled groups active.
        const GROUPS: usize = 126;
        const ANSWERED: usize = 4;
        for index in 0..GROUPS {
            let owner = format!("owner-{index}");
            let session = format!("bg-{index}");
            plane
                .store
                .processes()
                .insert_background_process(BackgroundProcessRow {
                    computer_id: computer,
                    session_id: session.clone(),
                    bot_id: bot,
                    chat_id: chat,
                    thread_id: None,
                    origin_message_id: Id::new(),
                    origin_run_id: None,
                    externally_tainted: false,
                    acting_user_id: acting,
                    owner_key: owner.clone(),
                    label: String::new(),
                    command_summary: "sleep 5".to_owned(),
                    cwd: String::new(),
                    pty: false,
                    notify_on_exit: false,
                    watch_id: None,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                    consecutive_auto_wakes: 0,
                    status: BackgroundProcessStatus::Running,
                    exit_code: None,
                    created_at: now,
                    updated_at: now,
                    exited_at: None,
                    expires_at: None,
                    agent_tool: None,
                    agent_session_id: None,
                    conversation_snapshot: None,
                })
                .await
                .unwrap();
            sessions.opened_background(computer, bot, &owner, &session, None);
        }

        let (frames, mut outgoing) = tokio::sync::mpsc::channel(64);
        let link = plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let answered = Arc::new(AtomicUsize::new(0));
        let responder = {
            let link = Arc::clone(&link);
            let answered = Arc::clone(&answered);
            tokio::spawn(async move {
                let mut replied = 0;
                while let Some(frame) = outgoing.recv().await {
                    let HostFrame::ProcessList { id, .. } = frame else {
                        continue;
                    };
                    if replied >= ANSWERED {
                        continue;
                    }
                    replied += 1;
                    answered.fetch_add(1, Ordering::SeqCst);
                    link.deliver(
                        id,
                        crate::computer_link::Answer::ActionResult {
                            result: ActionResult {
                                status: ActionStatus::Succeeded,
                                output: ToolOutput::full(r#"{"sessions":[]}"#),
                                error: None,
                                usage: Box::new(neha::usage::Usage::default()),
                            },
                            picture: None,
                            ui_preview: None,
                        },
                    );
                }
            })
        };

        tokio::time::pause();
        let background_results = super::collect_calibration(&plane).await;
        tokio::time::resume();
        assert_eq!(
            answered.load(Ordering::SeqCst),
            ANSWERED,
            "the responder answered the first four listings"
        );
        assert_eq!(background_results.len(), ANSWERED);
        super::settle_calibration(&plane, background_results).await;
        assert_eq!(
            sessions.active_background_processes().len(),
            GROUPS - ANSWERED,
            "the reconciled sessions are no longer active"
        );
        tokio::time::timeout(
            Duration::from_secs(5),
            sessions.wait_for_reconcile_finished(ANSWERED),
        )
        .await
        .expect("the reconciled background ends complete after the RPC deadline");
        assert_eq!(answered.load(Ordering::SeqCst), ANSWERED);

        let mut exited = 0;
        for index in 0..GROUPS {
            let session = format!("bg-{index}");
            let row = plane
                .store
                .processes()
                .background_process(computer, session.clone())
                .await
                .unwrap()
                .expect("the row stays as a tombstone");
            if sessions.is_active_background(computer, &session) {
                assert_eq!(row.status, BackgroundProcessStatus::Running);
            } else {
                assert_eq!(row.status, BackgroundProcessStatus::Exited);
                exited += 1;
            }
        }
        assert_eq!(
            exited, ANSWERED,
            "every reconciled missing session leaves no Running row behind"
        );
        responder.abort();
        let _ = responder.await;
    }
}
