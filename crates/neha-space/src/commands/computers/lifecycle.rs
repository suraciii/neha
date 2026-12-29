//! Computer lifecycle: revoke, grants, wake, stop, admin inventory, and delete.

use neha_space_api::responses::{ComputerDeleteResult, ComputerGrantResult, ComputerMachineResult};

use super::*;

/// Revokes a Local Computer's credential and disconnects its daemon.
///
/// The Computer record stays: its Bots wait for it like any offline Computer.
/// Only the owner may revoke, and only a Local Computer; a Hosted worker's
/// credential is provisioned and withdrawn by the worker manager.
pub(crate) async fn computer_revoke(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let mut view = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "local" {
            let message = if view.kind == "ssh" {
                "only a Local Computer can be revoked; delete an SSH Computer to remove its credential"
            } else {
                "only a Local Computer can be revoked; a Hosted Computer is withdrawn by its worker"
            };
            return Err(ApiError::invalid_argument(message));
        }
        view
    };
    // Withdraw transport authority before any fallible step below. Even if a
    // wedged channel link makes `links.forget` refuse this attempt, the P2P
    // listener filters the Computer out of its active set immediately.
    crate::transport::note_revoked_computer(computer);
    // A Hello that passed authentication may still be about to publish its
    // link. The same gate orders that handshake's final check with this
    // revocation, so no channel survives behind the answer.
    let _revoking = context.links().lock_revocations().await;
    // Flush the stop scope before the channel is forgotten: a background
    // process outliving the credential revocation is exactly the orphan the
    // cascade exists to prevent.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    context
        .identity()
        .revoke_computer(computer)
        .await
        .map_err(identity_error)?;
    if !context.links().forget(computer).await {
        return Err(ApiError::internal(
            "the Computer's channel did not stop; try revoking it again",
        ));
    }
    if let Err(error) = context
        .store()
        .revoke_p2p_peers_for_computer(computer, neha::time::Timestamp::now())
        .await
    {
        tracing::warn!(
            target: "neha::p2p",
            event = "p2p.peers.revoke_computer.failed",
            error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
            "a revoked Computer could not stamp its direct peers"
        );
    }
    // The revoke withdrew every credential for this Computer while the
    // revocation gate was held, so this answer describes the unpaired state
    // the command just produced. The record stays: the Computer is offline,
    // not erased from history or the list.
    view.paired = Some(false);

    Outcome::read(viewed_computer(
        &view,
        context.runtime(),
        context.links(),
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    ))
}

/// Adds one Computer Grant from the owner.
///
/// `settle_first_use` is `true` only for explicit human grants (Settings / Bot
/// panel) so they emit v2 `ComputerGrantAdded` and settle the Bot's Local
/// first-use consent. Bot-initiated `space_grant_computer` calls pass `false`
/// so they emit v1 and preserve `binding_shortcut`'s invariant that `AskFirst`
/// Local Computers still require human approval on first use.
pub(crate) async fn computer_grant_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
    settle_first_use: bool,
) -> Result<Outcome, ApiError> {
    computer_grant(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        bot,
        true,
        settle_first_use,
    )
    .await
}

/// Revokes one of the caller's Bots' use of one of their Computers.
pub(crate) async fn computer_grant_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
) -> Result<Outcome, ApiError> {
    computer_grant(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        bot,
        false,
        true,
    )
    .await
}

/// Adds or removes one Computer Grant, idempotently.
#[allow(clippy::too_many_arguments)]
async fn computer_grant(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
    granted: bool,
    settle_first_use: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store(), command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A grant changes who may act on a Computer, which is the assignment the
    // Computer-assignment lock already orders against Bot creation and moves.
    let _assignment = context.locks().computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store(), command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (view, present) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        // A Grant can only be added on a Local or SSH Computer; a legacy or
        // corrupt Hosted Grant must still be removable.
        if granted && !matches!(view.kind.as_str(), "local" | "ssh") {
            return Err(ApiError::invalid_argument(
                "only a Local Computer or an SSH Computer can be granted to a Bot in this version",
            ));
        }
        let owned = state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if owned.computer == view.id {
            return Err(ApiError::invalid_argument(
                "a Bot's Home Computer needs no grant",
            ));
        }
        let present = state.has_computer_grant(view.id, bot);
        // A grant makes the Bot a user of the Computer, so an exclusive
        // Computer stays limited to one Bot across Home and granted Bots.
        if granted
            && !present
            && view.sharing == ComputerSharing::Exclusive
            && (state.bots.values().any(|other| other.computer == view.id)
                || state
                    .granted_bots(view.id)
                    .iter()
                    .any(|known| *known != bot))
        {
            return Err(ApiError::invalid_argument(
                "an exclusive Computer cannot be used by more than one Bot; set it to shared first",
            ));
        }
        drop(state);
        (view, present)
    };
    let changed = granted != present;
    let result = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut view = viewed_computer(
            &view,
            context.runtime(),
            context.links(),
            context.ssh(),
            context.worker(),
            context.compute_meter(),
        );
        fill_computer_roster(&state, &mut view, account.id);
        if granted && !view.granted_bots.contains(&bot) {
            view.granted_bots.push(bot);
            view.granted_bots.sort_by_key(|id| id.to_string());
        } else if !granted {
            view.granted_bots.retain(|known| *known != bot);
        }
        serde_json::to_value(ComputerGrantResult {
            computer: view,
            bot,
            owner: account.id,
        })
        .map_err(json_error)?
    };
    if !changed {
        context
            .store()
            .record_command_result(command_id, fingerprint.clone(), account.id, result.clone())
            .await
            .map_err(store_error)?;
        return replay_owned_computer(context.store(), command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::not_found("no such Computer"));
    }
    let kind = if granted {
        EventKind::ComputerGrantAdded
    } else {
        EventKind::ComputerGrantRemoved
    };
    let mut draft = EventDraft::new(
        kind,
        Author::User(account.id),
        json!({"computer": computer, "bot": bot}),
    );
    if (!granted || settle_first_use)
        && context
            .store()
            .schema_75_events_writable()
            .await
            .map_err(store_error)?
    {
        draft = draft.at_version(2);
    }
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    // A revoked Grant withdraws the Bot's standing on that Computer, so every
    // background process it started there ends before the command answers.
    if !granted && let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.bot_on_computer(bot, computer).await;
    }
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.first().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Ends the background processes a Conversation keeps on Granted Computers.
///
/// A Computer Grant applies only inside the owner's solo container. When a
/// Group or Board gains a second human member or Everyone access, processes
/// that outlived their Run on a granted machine must end at that transition;
/// processes on a Bot's own Home Computer keep running.
pub(crate) async fn stop_granted_computer_background_processes(
    context: &CommandContext<'_>,
    conversation: Id,
) {
    let Some(cleanup) = crate::commands::bots::background_cleanup(context) else {
        return;
    };
    let Ok(rows) = context.store().processes().background_processes_all().await else {
        return;
    };
    let rows: Vec<_> = {
        let Ok(state) = context.state().read() else {
            return;
        };
        rows.into_iter()
            .filter(|row| {
                row.chat_id == conversation
                    && state
                        .bots
                        .get(&row.bot_id)
                        .is_some_and(|bot| bot.computer != row.computer_id)
                    && state.has_computer_grant(row.computer_id, row.bot_id)
            })
            .collect()
    };
    cleanup.cascade(rows).await;
}

/// Returns one of the caller's Hosted Computers, or the refusal every Desktop
/// action shares.
fn owned_hosted_computer(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<ComputerView, ApiError> {
    let state = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let view = state
        .computers
        .get(&computer)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Computer"))?;
    if view.owner != account.id {
        return Err(ApiError::not_found("no such Computer"));
    }
    if view.kind != "hosted" {
        return Err(ApiError::invalid_argument(
            "only a Hosted Computer has a Desktop",
        ));
    }
    Ok(view)
}

/// Wakes a worker-backed Desktop.
pub(crate) async fn computer_wake(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let view = owned_hosted_computer(context, account, computer)?;
    let worker = context
        .worker()
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Desktops"))?;
    // A Wake asks the manager to start a billed Worker. Hosted Compute is
    // checked before the hold is taken: a policy that refuses must leave no
    // demand behind for the next manager pass to honour.
    if let Some(meter) = context.compute_meter()
        && let Err(refusal) = meter.check_allowed(view.owner, account.id).await
    {
        return Err(ApiError::invalid_argument(refusal.message()));
    }
    // A User who wakes a Computer the Operator has funded again lifts the
    // drain immediately instead of waiting for the periodic re-check.
    worker.clear_draining(computer);
    worker.clear_workspace_archive_backoff(computer);
    worker.clear_workspace_restore_backoff(computer);
    worker
        .wake(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not start: {error}")))?;
    crate::workers::archive::record_workspace_awake(context.store(), Some(worker), computer).await;
    // The drain may just have lifted: subscribed clients refresh now instead
    // of waiting for the manager's next recorded change.
    context.links().notify_change(computer);

    Outcome::read(ComputerMachineResult {
        computer: viewed_computer(
            &view,
            context.runtime(),
            context.links(),
            context.ssh(),
            context.worker(),
            context.compute_meter(),
        ),
    })
}

/// Stops a worker-backed Desktop that has no work or watcher.
pub(crate) async fn computer_stop(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let view = owned_hosted_computer(context, account, computer)?;
    let worker = context
        .worker()
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Desktops"))?;
    if worker.always_on() {
        return Err(ApiError::invalid_argument(
            "this Space keeps Desktops awake",
        ));
    }
    // A manager reconcile may be starting this Desktop right now. Wait for it
    // before deciding whether the Desktop is still idle: a Run or a viewer
    // that appears while this command waits must refuse the Stop.
    let _lifecycle = worker.lock_lifecycle(computer).await;
    if worker.has_run_demand(computer) {
        return Err(ApiError::invalid_argument(
            "a Desktop with work or a watcher cannot sleep",
        ));
    }
    let watched = context
        .screens()
        .watched_bots()
        .iter()
        .any(|(known, _)| *known == computer)
        || context
            .screens()
            .held()
            .iter()
            .any(|(known, _)| *known == computer);
    if watched {
        return Err(ApiError::invalid_argument(
            "a Desktop with work or a watcher cannot sleep",
        ));
    }
    // A background queue seat is demand the manager honours, so a Stop that
    // left one behind would wake the Desktop straight back up. The Chat that
    // yielded the seat asked for silence here: it is not coming online.
    worker.clear_background_wakes(computer);
    // A sleeping Desktop takes its background processes with it. Ending them
    // through the cascade keeps the durable rows in step with what the
    // Computer will no longer hold once its channel closes.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    worker
        .stop(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not stop: {error}")))?;
    crate::workers::archive::record_workspace_stop(context.store(), Some(worker), computer).await;
    context.links().notify_change(computer);

    Outcome::read(ComputerMachineResult {
        computer: viewed_computer(
            &view,
            context.runtime(),
            context.links(),
            context.ssh(),
            context.worker(),
            context.compute_meter(),
        ),
    })
}

/// Lists every Hosted Computer for a Space Owner or Admin.
///
/// The answer is read-only and carries no Workspace path, Chat, or file
/// content: it supports oversight, not operation of another User's Desktop.
pub(crate) fn computer_admin_inventory(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin lists managed Computers",
        ));
    }
    let Some(_worker) = context.worker() else {
        return Ok(Outcome {
            committed: None,
            result: json!({"computers": []}),
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    let state = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let owner_name = |owner: Id| {
        state
            .users
            .get(&owner)
            .map_or_else(String::new, |user| user.display_name.clone())
    };
    let mut computers: Vec<&ComputerView> = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .collect();
    computers.sort_by(|left, right| {
        owner_name(left.owner)
            .cmp(&owner_name(right.owner))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
    });
    let rows = computers
        .into_iter()
        .map(|computer| {
            let viewed = viewed_computer(
                computer,
                context.runtime(),
                context.links(),
                context.ssh(),
                context.worker(),
                context.compute_meter(),
            );
            let mut bots: Vec<&BotView> = state
                .bots
                .values()
                .filter(|bot| bot.computer == computer.id)
                .collect();
            bots.sort_by(|left, right| {
                left.name
                    .cmp(&right.name)
                    .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
            });
            let mut row = json!({
                "id": computer.id,
                "owner": computer.owner,
                "owner_name": owner_name(computer.owner),
                "name": computer.name,
                "space": computer.space,
                "online": viewed.online,
                "screen": viewed.screen,
                "asleep": viewed.asleep,
                "starting": viewed.starting,
                "bots": bots
                    .into_iter()
                    .map(|bot| json!({"id": bot.id, "name": bot.name}))
                    .collect::<Vec<Value>>(),
            });
            if let Some(start_failed) = viewed.start_failed {
                row["start_failed"] = json!(start_failed);
            }
            if let Some(restoring) = viewed.restoring {
                row["restoring"] = json!(restoring);
            }
            row
        })
        .collect::<Vec<Value>>();

    Ok(Outcome {
        committed: None,
        result: json!({"computers": rows}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Whether a forced stop of one Computer ends this Run.
///
/// A Run that works the Computer holds the Worker's demand: it started there,
/// or it is using the Computer through a Computer Grant and its Action has not
/// finished. A Run that waits for the Computer's screen is the wait the stop
/// releases: no lease will settle it once the screen is gone, so it ends with
/// the screen. Every other wait (an answer, a Vault request) holds no demand and
/// resumes on its own, so the stop leaves it alone.
fn force_stop_ends_run(run: &neha_record::state::RunView, computer: Id) -> bool {
    match run.status {
        neha_record::state::RunStatus::Running => {
            run.computer == Some(computer)
                || run
                    .actions
                    .iter()
                    .any(|action| !action.finished && action.computer == Some(computer))
        }
        neha_record::state::RunStatus::Waiting => run
            .waiting
            .as_ref()
            .is_some_and(|waiting| waiting.computer == Some(computer)),
        neha_record::state::RunStatus::Queued
        | neha_record::state::RunStatus::Succeeded
        | neha_record::state::RunStatus::Failed
        | neha_record::state::RunStatus::Cancelled => false,
    }
}

/// Reads the Runs a forced stop of one Computer ends, in record order.
///
/// The projection names a Run's Computer and its unfinished Actions, but a Run
/// keeps the Worker's demand for a whole turn: after its last Action finished
/// it still holds the guard that would wake the Worker again, and a Run using
/// the Computer through a Computer Grant never names it at all. The runtime's
/// demand table is the only evidence of that hold, so its Runs are added by id.
/// A Run with no live projection is already gone, and a waiting Run has
/// released its demand, so neither is added.
fn runs_a_force_stop_ends(
    context: &CommandContext<'_>,
    state: &neha_record::state::State,
    computer: Id,
) -> Vec<neha_record::state::RunView> {
    let mut runs = state
        .runs
        .values()
        .filter(|run| force_stop_ends_run(run, computer))
        .cloned()
        .collect::<Vec<_>>();
    if let Some(worker) = context.worker() {
        for run in worker.demanding_runs(computer) {
            let Some(view) = state.runs.get(&run) else {
                continue;
            };
            if view.status != neha_record::state::RunStatus::Running
                || runs.iter().any(|known| known.id == run)
            {
                continue;
            }
            runs.push(view.clone());
        }
    }
    runs.sort_by_key(|run| run.seq);
    runs
}

/// Ends the Runs a forced stop of one Computer ends, before the stop.
///
/// It follows the Run stop path the departure cleanup uses, scoped to one
/// Computer. It takes the Runs' admission and gate locks, so it must run before
/// the caller takes the Computer's lifecycle lock: holding that lock while a
/// Run's admission is awaited would nest the two lock families in the reverse
/// of the documented order.
///
/// The Runs are re-read under their gates, so a Run that ended or stopped
/// using this Computer while this waited is not ended again. Returns the Bots
/// whose pumps must wake to observe the end.
async fn stop_computer_runs(
    context: &CommandContext<'_>,
    computer: Id,
) -> Result<Vec<Id>, ApiError> {
    // A caller that spawned a task must have entered a command root: admits
    // and gates are ranked, and a task outside a root would take them
    // unchecked.
    #[cfg(all(debug_assertions, any(test, feature = "test-support")))]
    debug_assert!(
        crate::commands::in_lock_order_root(),
        "the Computer stop path must enter a command root before taking admits"
    );
    let (runs, bots) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let runs = runs_a_force_stop_ends(context, &state, computer);
        let mut bots = runs.iter().map(|run| run.bot).collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        (runs, bots)
    };
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let mut admits = Vec::with_capacity(bots.len());
    for bot in &bots {
        admits.push(context.runs().admit(*bot).await);
    }
    let mut gates = Vec::with_capacity(bots.len());
    for bot in &bots {
        gates.push(context.runs().gate(*bot).await);
    }
    let runs = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        runs_a_force_stop_ends(context, &state, computer)
            .into_iter()
            .filter(|run| bots.contains(&run.bot))
            .collect::<Vec<_>>()
    };
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    // The cancelled ends commit together, so a retry of this stop reads one
    // end rather than a half-stopped set.
    let mut drafts = Vec::new();
    for run in &runs {
        drafts.extend(stop_end_events(context, run).await?);
    }
    let mut identity = Vec::new();
    for run in &runs {
        identity.extend_from_slice(run.id.as_uuid().as_bytes());
    }
    // The key names the final set: a second force stop of the same Runs is the
    // same write, and one whose set changed is a different write.
    let command = Id::from_deterministic(
        0,
        &[
            b"computer-force-stop-runs",
            computer.as_uuid().as_bytes(),
            &identity,
        ],
    );
    let stopped = runs.iter().map(|run| run.id).collect::<Vec<_>>();
    // A force stop is the Space's own sweep, not a User's command: it names
    // no actor, so its receipt can never be replayed as one.
    let appended = append_request(
        context.store(),
        neha_record_sql::store::AppendRequest::new(
            command,
            format!("computer-force-stop-runs:{computer}"),
            drafts,
        )
        .with_result(json!({"computer": computer, "runs": stopped})),
    )
    .await?;
    let mut bots = runs.iter().map(|run| run.bot).collect::<Vec<_>>();
    bots.sort_unstable();
    bots.dedup();
    super::super::runs::release_ended_executions(context, &appended.events);
    Ok(bots)
}

/// Stops any Hosted Computer's worker for a Space Owner or Admin.
///
/// This is the escape hatch for a worker that must go down even while a run or
/// a watcher still holds it. The active Runs on the Computer end first, then
/// the screens and the reconnect grace a User holds, then its background
/// processes; the Worker stops only once nothing keeps it demanded, so the
/// force stop cannot be undone by its own demand. The lifecycle manager owns
/// the Worker's later state.
pub(crate) async fn computer_admin_stop(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin stops managed Computers",
        ));
    }
    let view = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?
    };
    if view.kind != "hosted" {
        return Err(ApiError::invalid_argument(
            "only a Hosted Computer runs a worker",
        ));
    }
    let worker = context
        .worker()
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Computers"))?;
    if worker.always_on() {
        return Err(ApiError::invalid_argument(
            "this Space keeps Desktops awake",
        ));
    }
    // The Run cancel path takes the Run queue's admission and gate locks, so
    // it runs before the Computer's lifecycle lock is held: the two lock
    // families must never be nested the other way round.
    let queued = stop_computer_runs(context, computer).await?;
    let _lifecycle = worker.lock_lifecycle(computer).await;
    // A forced stop ends the work that kept the Desktop up, including the
    // background seat of a Run that yielded to its Chat: clearing under the
    // lifecycle lock prevents a racing send from re-inserting a seat before
    // `worker.stop()` runs.
    worker.clear_background_wakes(computer);
    // A viewer or a reconnect grace still holding this Computer's screen is
    // demand the manager would read as work; the desktop is going away, so the
    // screen goes with it. No Run waits on it: they ended above.
    context.screens().release_computer(computer);
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    worker
        .stop(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not stop: {error}")))?;
    crate::workers::archive::record_workspace_stop(context.store(), Some(worker), computer).await;
    context.links().notify_change(computer);

    Outcome::typed(
        None,
        ComputerMachineResult {
            computer: viewed_computer(
                &view,
                context.runtime(),
                context.links(),
                context.ssh(),
                context.worker(),
                context.compute_meter(),
            ),
        },
        // The pumps wake after the command answers, so a cancelled Run
        // observes its end without the stop holding the lifecycle lock while
        // it waits.
        queued,
        Vec::new(),
    )
}

/// Deletes an empty Desktop and its Workspace.
pub(crate) async fn computer_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    computer_delete_with_space(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        false,
        false,
    )
    .await
}

/// Deletes an empty Computer during a Member's trusted Space leave. The
/// ordinary command keeps the Space Computer undeletable; once its owner
/// leaves and their Bots are gone, the leave path recycles it like any other
/// Hosted Computer.
pub(crate) async fn computer_delete_for_member_leave(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    computer_delete_with_space(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        true,
        true,
    )
    .await
}

async fn computer_delete_with_space(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    allow_space: bool,
    remove_workspace_first: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store(), command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Rule removals land in the same append as the deletion, so serialize
    // with the rule writers before taking the Computer-assignment lock
    // (`approvals` ranks above `computer_assignments`).
    let _decisions = context.locks().approvals().await;
    // A Bot create or move takes this lock too, so a Bot cannot join the
    // Desktop between the emptiness check and the deletion.
    let _assignment = context.locks().computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store(), command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let kind = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        let kind = view.kind.clone();
        if !matches!(kind.as_str(), "hosted" | "ssh") {
            return Err(ApiError::invalid_argument(
                "only a Hosted or SSH Computer can be deleted",
            ));
        }
        if view.space && !allow_space {
            return Err(ApiError::invalid_argument(
                "the Space Computer cannot be deleted",
            ));
        }
        if bots_on(&state, computer) > 0 {
            let message = if kind == "ssh" {
                "move its Bots off the Computer before deleting it"
            } else {
                "move its Bots off the Desktop before deleting it"
            };
            return Err(ApiError::invalid_argument(message));
        }
        // An SSH Computer's credential is reached through a Grant too, so the
        // deletion waits until no Bot may still use it.
        if kind == "ssh" && !state.granted_bots(computer).is_empty() {
            return Err(ApiError::invalid_argument(
                "revoke the Bot's Computer Grant before deleting it",
            ));
        }
        kind
    };
    let pending_approvals = context
        .store()
        .reader()
        .pending_approvals(None, false)
        .await
        .map_err(store_error)?;
    {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let active_run = state.runs.values().any(|run| {
            run.status.is_active()
                && (run.computer == Some(computer)
                    || run
                        .actions
                        .iter()
                        .any(|action| action.computer == Some(computer)))
        });
        let pending_approval = pending_approvals.iter().any(|approval| {
            (approval.computer == computer || approval.transfer_from == Some(computer))
                && approval.decided.is_none()
                && !approval.expired
                && state
                    .runs
                    .get(&approval.run)
                    .is_some_and(|run| run.status.is_active())
        });
        if active_run || pending_approval {
            let message = if kind == "ssh" {
                "a Run is acting on this Computer; wait for it to finish and delete again"
            } else {
                "a granted Run is acting on this Desktop; wait for it to finish and delete again"
            };
            return Err(ApiError::invalid_argument(message));
        }
    }
    // A Hosted Computer's Workspace lives in its backend: a worker container's
    // volume or this process's sandbox. When neither is available the deletion
    // would skip the Supervisor, leave its Docker volume behind, and could
    // resolve a host directory that only shares the identifier. Refuse before
    // any side effect and let the operator retry once the backend returns.
    if kind == "hosted" && context.hosted() == crate::computer::HostedBackend::Missing {
        return Err(ApiError::unavailable(
            "the container backend is offline; retry once it returns",
        ));
    }
    if let Some(row) = context
        .store()
        .archives()
        .computer_workspace_archive(computer)
        .await
        .map_err(store_error)?
        && matches!(
            row.state,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
        )
    {
        return Err(ApiError::conflict(
            "this Computer's working directory is being archived or restored; retry once it finishes",
        ));
    }
    let secret_write = if kind == "ssh" {
        context
            .secrets()
            .delete_ssh_credential_write(computer)
            .map_err(|_| ApiError::internal("cannot remove the SSH credential"))?
    } else {
        context
            .secrets()
            .delete_worker_token_write(computer)
            .map_err(|_| ApiError::internal("cannot remove the Worker token"))?
    };
    // The Computer's Workspace is about to disappear, so its background
    // processes end first. The cascade stops them while the channel still
    // exists, then removes the rows and the sealed launch rules.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    // The manager may have queued a reconcile for this Computer behind this
    // lock. Keep it until the deletion is committed: a task that acquires it
    // afterwards must read the record, find no Computer, and create nothing.
    let mut deleted_archive: Option<WorkspaceArchiveRow> = None;
    let _lifecycle = if kind == "hosted"
        && let Some(worker) = context.worker()
    {
        let lifecycle = worker.lock_lifecycle(computer).await;
        let current = context
            .store()
            .archives()
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?;
        match current {
            Some(row) if row.state == WorkspaceArchiveState::Archived => {
                // The deletion ends this Computer's place in every queue: clear
                // under `_lifecycle` once archive preflight has passed.
                worker.clear_background_wakes(computer);
                // An archived Computer's PVC is already gone (or residual);
                // the Supervisor delete is idempotent and clears a residual
                // volume. It is best effort: the record and archive object
                // are what the User asked to delete, and a stopped Supervisor
                // must not make an archived Workspace undeletable.
                if let Err(error) = worker.delete(computer, context.runtime()).await {
                    tracing::warn!(
                        target: "neha::worker",
                        event = "worker.archive.delete_worker_failed",
                        computer_id = %computer,
                        error_message = scrub_error(&error).as_str(),
                        "a residual Worker volume could not be deleted with its archived Computer"
                    );
                }
                deleted_archive = Some(row);
            }
            Some(row)
                if matches!(
                    row.state,
                    WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
                ) =>
            {
                return Err(ApiError::conflict(
                    "this Computer's working directory is being archived or restored; retry \
                     once it finishes",
                ));
            }
            _ => {
                worker.clear_background_wakes(computer);
                worker
                    .delete(computer, context.runtime())
                    .await
                    .map_err(|error| {
                        ApiError::unavailable(format!("the Desktop could not be deleted: {error}"))
                    })?;
            }
        }
        Some(lifecycle)
    } else {
        None
    };
    if kind == "hosted" && deleted_archive.is_none() {
        deleted_archive = context
            .store()
            .archives()
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?
            .filter(|row| row.state == WorkspaceArchiveState::Archived || row.object_key.is_some());
    }
    let workspace = if kind == "hosted" {
        let workspace = hosted_workspace(context, computer)?;
        if !context.hosted().is_worker() && remove_workspace_first {
            remove_computer_workspace(&workspace).map_err(|error| {
                ApiError::internal(format!(
                    "the departed Member's Computer Workspace could not be removed: {error}"
                ))
            })?;
        }
        Some(workspace)
    } else {
        None
    };
    // An SSH Computer's connection is forgotten before the deletion is
    // appended, so no action keeps a connection whose credential this command
    // is about to drop; a failed append costs only a redial. The change barrier
    // is held until the append has landed, so a probe or runtime snapshot
    // taken meanwhile waits instead of reading settings and a credential that
    // belong to a Computer halfway through being deleted.
    let _changing = if kind == "ssh" {
        Some(context.ssh().changing(computer).await)
    } else {
        None
    };
    if kind == "ssh" {
        context.ssh().evict(computer);
    }
    // A rule that names this Computer or its app-control consent can never
    // match again once the Computer is gone. Remove it in the same append,
    // ahead of the deletion: the reducer requires the rule's remover as both
    // author and acting User.
    let rule_drafts = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .rules
            .iter()
            .filter(|rule| rule.computer == Some(computer) || rule.app_computer == Some(computer))
            .map(|rule| {
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(account.id),
                    json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                )
                .acting(account.id)
            })
            .collect::<Vec<_>>()
    };
    let draft = EventDraft::new(
        EventKind::ComputerDeleted,
        Author::User(account.id),
        json!({"computer": computer}),
    );
    let result = serde_json::to_value(ComputerDeleteResult {
        computer,
        owner: account.id,
    })
    .map_err(json_error)?;
    let mut drafts = Vec::with_capacity(1 + rule_drafts.len());
    drafts.extend(rule_drafts);
    drafts.push(draft);
    let appended = append_with_secrets(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        vec![secret_write],
    )
    .await?;
    // The append committed the deletion. Withdraw transport authority before
    // either replay or first-run result handling, so a process that died
    // between the append and this point still revokes its P2P peers when the
    // command is retried (both steps are idempotent).
    crate::transport::note_revoked_computer(computer);
    if let Err(error) = context
        .store()
        .revoke_p2p_peers_for_computer(computer, neha::time::Timestamp::now())
        .await
    {
        tracing::warn!(
            target: "neha::p2p",
            event = "p2p.peers.revoke_computer.failed",
            error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
            "a deleted Computer could not stamp its direct peers"
        );
    }
    if appended.existing {
        context.links().clear_metadata(computer);
        finish_hosted_delete(context, computer, deleted_archive).await;
        return recorded_outcome(context.store(), command_id).await;
    }
    context.links().clear_metadata(computer);
    if kind == "hosted" {
        finish_hosted_delete(context, computer, deleted_archive).await;
    }
    if let Some(workspace) = workspace {
        if let Ok(mut runtime) = context.runtime().lock() {
            runtime.remove_hosted_workspace(computer);
        }
        // The worker is gone and the record no longer names the Desktop, so
        // its Workspace is a leftover. A failure to remove it leaves a
        // directory but must not undo the deletion.
        if !context.hosted().is_worker() && !remove_workspace_first {
            let _ = remove_computer_workspace(&workspace);
        }
    } else {
        // The credential is gone with the record; refresh the answer that
        // names the Computer.
        context.links().notify_change(computer);
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

fn remove_computer_workspace(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes a deleted Hosted Computer's archive object and ledger row.
///
/// The ComputerDeleted event is already durable when this runs: a failed S3
/// delete leaves only an unreferenced object under the Space prefix, which
/// the Space purge removes, and never resurrects Workspace data.
async fn finish_hosted_delete(
    context: &CommandContext<'_>,
    computer: Id,
    archived: Option<WorkspaceArchiveRow>,
) {
    // Order matters: clear the ledger row first, then delete the object best
    // effort. A failed object delete becomes an orphan cleaned by the retry
    // queue and Space purge, never an archived pointer to missing bytes. If
    // the ledger delete itself fails, keep the object so the pair stays
    // consistent for a later purge/retry.
    let ledger_cleared = match context
        .store()
        .archives()
        .delete_computer_workspace_archive(computer)
        .await
    {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.forget_failed",
                computer_id = %computer,
                error_message = scrub_error(&error.to_string()).as_str(),
                "a deleted Computer's archive row could not be removed"
            );
            false
        }
    };
    if let Some(worker) = context.worker() {
        worker.forget_workspace_archive(computer);
    }
    if ledger_cleared
        && let Some(key) = archived.and_then(|row| row.object_key)
        && let Some(worker) = context.worker()
    {
        // Delete later in the manager's background retry/sweep; the delete
        // command never waits on S3 after its ledger row is gone.
        worker.queue_orphan_object(&key);
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
    use serde_json::json;

    use super::stop_granted_computer_background_processes;
    use crate::commands::fixtures::TestSpace;
    use crate::commands::*;

    fn row(computer: Id, bot: Id, chat: Id, acting: Id, session: &str) -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: acting,
            owner_key: "owner".to_owned(),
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
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        }
    }

    #[tokio::test]
    async fn sharing_a_solo_container_stops_only_its_granted_computer_processes() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let home = Id::new();
        let granted = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "granted-background-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": home,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/home",
                            "name": "Home",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": granted,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/granted",
                            "name": "Laptop",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": home,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerGrantAdded,
                        Author::User(owner),
                        json!({"computer": granted, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let store = &space.plane.store;
        store
            .processes()
            .insert_background_process(row(granted, bot, chat, owner, "granted-process"))
            .await
            .unwrap();
        store
            .processes()
            .insert_background_process(row(home, bot, chat, owner, "home-process"))
            .await
            .unwrap();
        store
            .processes()
            .insert_background_process(row(granted, Id::new(), chat, owner, "other-bot-process"))
            .await
            .unwrap();

        stop_granted_computer_background_processes(&space.context(), chat).await;

        assert!(
            store
                .processes()
                .background_process(granted, "granted-process".to_owned())
                .await
                .unwrap()
                .is_none(),
            "the granted Computer's process ended with the solo container"
        );
        assert!(
            store
                .processes()
                .background_process(home, "home-process".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a process on the Bot's Home Computer keeps running"
        );
        assert!(
            store
                .processes()
                .background_process(granted, "other-bot-process".to_owned())
                .await
                .unwrap()
                .is_some(),
            "another Bot's process on the same Computer keeps running"
        );
    }
}
