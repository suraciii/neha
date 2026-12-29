//! The idle Auto update scheduler.
//!
//! When an owner sets a Local Computer to `Auto`, the Space may update that
//! machine without asking once it has been eligible for a while: behind the
//! Space, able to replace itself, served by the distributor, idle, and not
//! failed on this target before. The scheduler is one bounded periodic task
//! per Space that reads the live views, decides with the pure
//! [`auto_update_decision`], and dispatches through the very path the owner's
//! one-click command uses. It owns no update state beyond the debounce clock
//! and a backoff for a Computer whose last dispatch was refused.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use super::update_apply::{
    AUTO_UPDATE_DEBOUNCE, AUTO_UPDATE_TICK, AutoUpdateDecision, AutoUpdateFacts, apply_update,
    auto_update_decision,
};
use super::viewed_computer;
use crate::commands::plane::CommandPlane;
use neha::computer::UpdateStage;
use neha::id::Id;
use neha::record::ComputerUpdatePolicy;
use neha_record::state::ComputerView;

/// Base delay before the first pass after a Space opens, so a Space that just
/// started does not update every eligible machine before its owner's clients
/// reconnect.
const INITIAL_DELAY: Duration = Duration::from_secs(60);

/// How long the scheduler skips a Computer whose last dispatch was refused.
///
/// A refusal means the Space or the daemon could not take the update right
/// now; retrying every tick would only repeat it.
const REFUSAL_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// The debounce and backoff clocks the scheduler keeps between passes.
#[derive(Default)]
pub(crate) struct AutoUpdateClocks {
    /// When each Computer first became eligible in the current stretch.
    eligible_since: HashMap<Id, Instant>,
    /// Until when the scheduler skips a Computer whose dispatch was refused.
    refused_until: HashMap<Id, Instant>,
    /// Targets that already failed, keyed by Computer, version, and build so a
    /// repaired build of the same version remains eligible.
    failed_targets: HashSet<(Id, String, Option<String>)>,
}

impl AutoUpdateClocks {
    fn record_failure(&mut self, computer: Id, version: String, build_id: Option<String>) {
        self.failed_targets.insert((computer, version, build_id));
    }

    fn failed_before(&self, computer: Id, version: &str, build_id: Option<&str>) -> bool {
        let version = version.to_owned();
        self.failed_targets
            .contains(&(computer, version.clone(), build_id.map(str::to_owned)))
            || (build_id.is_some() && self.failed_targets.contains(&(computer, version, None)))
    }

    /// Drops debounce entries for Computers that are no longer Auto candidates,
    /// expired refusal backoffs, and failure memory for deleted Computers.
    fn prune(&mut self, live_computers: &HashSet<Id>, candidate_ids: &HashSet<Id>, now: Instant) {
        self.eligible_since
            .retain(|computer, _| candidate_ids.contains(computer));
        self.refused_until
            .retain(|computer, until| live_computers.contains(computer) && now < *until);
        self.failed_targets
            .retain(|(computer, _, _)| live_computers.contains(computer));
    }
}

/// Spawns the Auto update scheduler for one live Space.
pub(crate) fn spawn(
    plane: Arc<CommandPlane>,
    mut stopping: broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut clocks = AutoUpdateClocks::default();
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + INITIAL_DELAY,
            AUTO_UPDATE_TICK,
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                _ = ticker.tick() => {
                    if plane.is_closed() {
                        break;
                    }
                    run_once(&plane, &mut clocks, Instant::now()).await;
                }
            }
        }
    })
}

/// The platform triple a Computer's channel reported, when one is up.
fn platform_of(plane: &CommandPlane, computer: Id) -> Option<String> {
    plane
        .links
        .link(computer)
        .and_then(|channel| channel.target_triple().map(str::to_owned))
        .or_else(|| {
            plane
                .links
                .maintenance_link(computer)
                .and_then(|channel| channel.target_triple().map(str::to_owned))
        })
        .filter(|triple| !triple.trim().is_empty())
}

/// Returns whether any active Run currently touches `computer`.
///
/// A `Queued` Run has `run.computer == None` until `RunStarted` pins it, so
/// fall back to its Bot's assigned Computer to avoid dispatching an Auto
/// update while work is queued for that machine.
fn computer_has_active_run(state: &neha_record::state::State, computer: Id) -> bool {
    state.runs.values().any(|run| {
        if !run.status.is_active() {
            return false;
        }
        let home = run
            .computer
            .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer));
        home == Some(computer)
            || run
                .actions
                .iter()
                .any(|action| action.computer == Some(computer))
    })
}

/// Runs one pass over every Local Computer set to Auto and dispatches the
/// updates that stayed eligible for [`AUTO_UPDATE_DEBOUNCE`].
///
/// A Computer that stops being eligible leaves the debounce table, so a Run
/// that starts, or a channel that drops, restarts the wait. A dispatch that is
/// refused backs the Computer off instead of retrying every tick.
pub(crate) async fn run_once(plane: &CommandPlane, clocks: &mut AutoUpdateClocks, now: Instant) {
    // Settle expired update deadlines on every pass so `Ask`-policy Computers
    // also surface timed-out updates without waiting for a manual refresh.
    plane.links.sweep_update_timeouts();
    let (candidates, live_computers) = {
        let Ok(state) = plane.state.read() else {
            return;
        };
        let live_computers: HashSet<Id> = state.computers.keys().copied().collect();
        let candidates: Vec<(ComputerView, bool)> = state
            .computers
            .values()
            .filter(|computer| {
                computer.kind == "local"
                    && computer.update_policy == Some(ComputerUpdatePolicy::Auto)
            })
            .map(|computer| {
                let view = viewed_computer(
                    computer,
                    &plane.runtime,
                    &plane.links,
                    &plane.ssh,
                    plane.worker_runtime.as_deref(),
                    plane.compute_meter.as_ref(),
                );
                let active_run = computer_has_active_run(&state, computer.id);
                (view, active_run)
            })
            .collect();
        (candidates, live_computers)
    };
    let candidate_ids: HashSet<Id> = candidates.iter().map(|(view, _)| view.id).collect();
    clocks.prune(&live_computers, &candidate_ids, now);
    if candidates.is_empty() {
        return;
    }
    // One release read serves every candidate's platform question for this
    // pass; a Space with no distribution source answers false for all.
    let release = match plane.computer_updates.as_ref() {
        Some(updates) => updates.manifest_response().await.ok(),
        None => None,
    };
    for (view, active_run) in candidates {
        let computer = view.id;
        if clocks
            .refused_until
            .get(&computer)
            .is_some_and(|until| now < *until)
        {
            continue;
        }
        if let Some(tracked) = plane.links.tracked_update(computer)
            && tracked.is_settled()
            && matches!(
                tracked.progress.stage,
                UpdateStage::RolledBack | UpdateStage::Failed
            )
        {
            clocks.record_failure(
                computer,
                tracked.target_version.clone(),
                tracked.target_build_id.clone(),
            );
        }
        let failed_before = if let Some(release) = release.as_ref() {
            clocks.failed_before(
                computer,
                &release.manifest.version,
                Some(release.manifest.build_id.as_str()),
            )
        } else {
            view.update_target_version.as_ref().is_some_and(|version| {
                clocks.failed_before(computer, version, view.update_target_build_id.as_deref())
            })
        };
        let source_available = release.as_ref().is_some_and(|release| {
            platform_of(plane, computer)
                .is_some_and(|triple| release.artifacts.contains_key(&format!("{triple}/cli")))
        });
        let decision = auto_update_decision(
            &view,
            &AutoUpdateFacts {
                source_available,
                active_run,
                failed_before,
            },
        );
        if decision != AutoUpdateDecision::Apply {
            clocks.eligible_since.remove(&computer);
            continue;
        }
        let since = *clocks.eligible_since.entry(computer).or_insert(now);
        if now.duration_since(since) < AUTO_UPDATE_DEBOUNCE {
            continue;
        }
        clocks.eligible_since.remove(&computer);
        let context = plane.context(Id::new());
        if let Err(error) = apply_update(&context.computers_env(), computer).await {
            tracing::info!(
                target: "neha::computer",
                event = "computer.update.auto_refused",
                computer = %computer,
                error = %error,
                "the automatic update was not dispatched; retrying later"
            );
            clocks.refused_until.insert(computer, now + REFUSAL_BACKOFF);
        } else {
            tracing::info!(
                target: "neha::computer",
                event = "computer.update.auto_dispatched",
                computer = %computer,
                "the automatic update was dispatched"
            );
            clocks.refused_until.remove(&computer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_cooldown_is_keyed_by_computer_version_and_build() {
        let computer = Id::new();
        let other = Id::new();
        let mut clocks = AutoUpdateClocks::default();
        clocks.record_failure(computer, "2026.12.1".to_owned(), Some("build-a".to_owned()));

        assert!(clocks.failed_before(computer, "2026.12.1", Some("build-a")));
        assert!(
            !clocks.failed_before(computer, "2026.12.1", Some("build-b")),
            "a repaired build of the same version is a new target"
        );
        assert!(
            !clocks.failed_before(computer, "2026.12.2", Some("build-a")),
            "a new version is a new target"
        );
        assert!(
            !clocks.failed_before(other, "2026.12.1", Some("build-a")),
            "one Computer's failure does not block another"
        );

        // An untracked rollback recorded without a build_id still blocks
        // retrying that version's release.
        let untracked = Id::new();
        clocks.record_failure(untracked, "2026.12.1".to_owned(), None);
        assert!(clocks.failed_before(untracked, "2026.12.1", Some("build-a")));
        assert!(!clocks.failed_before(untracked, "2026.12.2", Some("build-a")));
    }

    #[test]
    fn prune_resets_debounce_for_non_candidates_and_drops_deleted_computers() {
        let now = Instant::now();
        let kept = Id::new();
        let switched_to_ask = Id::new();
        let deleted = Id::new();
        let mut clocks = AutoUpdateClocks::default();
        clocks
            .eligible_since
            .insert(kept, now - Duration::from_secs(30));
        clocks
            .eligible_since
            .insert(switched_to_ask, now - Duration::from_secs(50));
        clocks
            .refused_until
            .insert(switched_to_ask, now - Duration::from_secs(1));
        clocks
            .refused_until
            .insert(kept, now + Duration::from_secs(60));
        clocks.record_failure(deleted, "2026.12.1".to_owned(), Some("b".to_owned()));
        clocks.record_failure(kept, "2026.12.1".to_owned(), Some("b".to_owned()));

        let live = HashSet::from([kept, switched_to_ask]);
        let candidates = HashSet::from([kept]);
        clocks.prune(&live, &candidates, now);

        assert!(clocks.eligible_since.contains_key(&kept));
        assert!(
            !clocks.eligible_since.contains_key(&switched_to_ask),
            "switching Auto -> Ask clears the debounce clock"
        );
        assert!(
            !clocks.refused_until.contains_key(&switched_to_ask),
            "expired refusal backoff is pruned"
        );
        assert!(clocks.refused_until.contains_key(&kept));
        assert!(!clocks.failed_before(deleted, "2026.12.1", Some("b")));
        assert!(clocks.failed_before(kept, "2026.12.1", Some("b")));
    }

    #[test]
    fn computer_has_active_run_is_scoped_per_computer() {
        let mut state = neha_record::state::State::default();
        let busy = Id::new();
        let idle = Id::new();
        let run_id = Id::new();
        let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
            "id": run_id,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": neha::seq::Seq::ZERO,
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "cwd": null,
            "once_grant": null,
            "once_read_grant": null,
            "steps": [],
            "actions": [],
        }))
        .unwrap();
        run.computer = Some(busy);
        state.runs.insert(run_id, run);

        assert!(computer_has_active_run(&state, busy));
        assert!(
            !computer_has_active_run(&state, idle),
            "an active Run on another Computer does not block an idle machine"
        );

        // A Queued Run has `run.computer == None` until it starts; its Bot's
        // assigned Computer must still count as busy.
        let queued_computer = Id::new();
        let queued_bot_id = Id::new();
        let owner = Id::new();
        let queued_bot: neha_record::state::BotView = serde_json::from_value(serde_json::json!({
            "id": queued_bot_id,
            "owner": owner,
            "name": "Helper",
            "computer": queued_computer,
            "chat": Id::new(),
        }))
        .unwrap();
        state.bots.insert(queued_bot_id, queued_bot);
        let queued_run_id = Id::new();
        let queued_run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
            "id": queued_run_id,
            "chat": Id::new(),
            "bot": queued_bot_id,
            "acting": owner,
            "command": Id::new(),
            "message": Id::new(),
            "seq": neha::seq::Seq::ZERO,
            "status": "queued",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "cwd": null,
            "once_grant": null,
            "once_read_grant": null,
            "steps": [],
            "actions": [],
        }))
        .unwrap();
        assert_eq!(queued_run.computer, None);
        state.runs.insert(queued_run_id, queued_run);

        assert!(
            computer_has_active_run(&state, queued_computer),
            "a Queued Run for a Bot on this Computer blocks Auto updates"
        );
        assert!(!computer_has_active_run(&state, idle));
    }
}
