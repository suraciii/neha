//! App entry that ends and calibrates managed process sessions.
//!
//! The session registry, session rules, and launch secrets live in
//! [`neha_bot::process_sessions`]; this module owns the event subscription,
//! periodic sweep, Computer calibration, and Run-end notification.

use std::sync::Arc;

use neha::id::Id;
use tokio::sync::broadcast;

use crate::commands::plane::CommandPlane;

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
        let mut events = plane.events.subscribe();
        let interval = if cfg!(any(test, feature = "test-support")) {
            std::time::Duration::from_millis(250)
        } else {
            std::time::Duration::from_secs(30)
        };
        let mut sweep = tokio::time::interval(interval);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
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
                    tokio::spawn(calibrate(Arc::clone(&plane)));
                    // Hosted lifetimes and exited tombstones are enforced here
                    // as well as on the Computer: a Worker this Space failed to
                    // stop must not keep billing for a forgotten process.
                    tokio::spawn(neha_bot::process_events::sweep(Arc::clone(&holder)));
                }
                event = events.recv() => match event {
                    Ok(event) => {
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
                        tokio::spawn(calibrate(Arc::clone(&plane)));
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
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_VERSION {
            continue;
        }
        let id = plane
            .links
            .ids()
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = link.request(
            id,
            neha_computer::HostFrame::ProcessList {
                id,
                bot: bot.to_string(),
                run: run.to_string(),
                owner_key: None,
                include_all_background: false,
            },
        );
        let Ok(crate::computer_link::Answer::ActionResult { result, .. }) =
            tokio::time::timeout(crate::computer_link::FRAME_TIMEOUT, request).await
        else {
            continue;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            continue;
        }
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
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
    for (computer, bot, owner, session) in sessions.active_background_sessions() {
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
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_BACKGROUND_VERSION {
            continue;
        }
        let id = plane
            .links
            .ids()
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = link.request(
            id,
            neha_computer::HostFrame::ProcessList {
                id,
                bot: bot.to_string(),
                run: String::new(),
                owner_key: Some(owner.clone()),
                include_all_background: true,
            },
        );
        let Ok(crate::computer_link::Answer::ActionResult { result, .. }) =
            tokio::time::timeout(crate::computer_link::FRAME_TIMEOUT, request).await
        else {
            continue;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            continue;
        }
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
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
        let Some(link) = plane.links.link(computer) else {
            continue;
        };
        if link.channel_version() < neha_computer::PROCESS_VERSION {
            continue;
        }
        // The notice must arrive: a Run's sessions must not outlive it, and a
        // bounded queue that refuses it closes the channel instead, which makes
        // the Computer end everything it started.
        link.notify_reliably(neha_computer::HostFrame::ProcessStopRun {
            bot: bot.to_string(),
            run: run.to_string(),
        });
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

    #[tokio::test(flavor = "multi_thread")]
    async fn sweep_finished_cleans_evicted_deleted_and_multiple_finished_runs_in_one_pass() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
        let plane = std::sync::Arc::clone(&running.server.plane);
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
                cwd_configured: false,
                id,
                chat: Id::new(),
                bot,
                acting: Id::new(),
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                origin_attended: false,
                origin_standing_work: None,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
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
        running.shutdown().await;
    }
}
