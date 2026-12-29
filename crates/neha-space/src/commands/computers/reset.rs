//! Computer reset: the claim protocol, durable reset runs, and local clearing.

use neha_space_api::responses::ComputerResetResult;

use super::*;

/// Clears a Hosted Computer's Workspace.
///
/// The reset changes the Workspace through its owning runtime; it writes no
/// event. The command identifier is claimed in the record before the clear, so
/// two deliveries cannot both clear it. The id stays usable while the reset is
/// in doubt:
///
/// - A same-id delivery that arrives while this process runs the reset waits
///   for that delivery and repeats its answer, so a lost answer is recovered
///   without a new command id.
/// - A definite failure (the Supervisor answered a failure, the local clear
///   failed, or the delivery stopped before any unknown outcome) leaves the
///   claimed row NULL and releases the Computer, so a later same-id retry takes
///   the row over and runs the reset again.
/// - An unknown Supervisor outcome is different: the reset mark stays held
///   until the worker manager confirms it, and a same-id retry is a transient
///   Conflict for exactly as long as that doubt lasts. Only after the manager
///   clears the mark without settling the row may a retry take it over.
#[cfg(test)]
static FAIL_ARCHIVED_RESET_SETTLE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<Id>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Makes the next archived-reset settle transaction for this Computer fail
/// before touching the ledger, for the atomic-settle retry test.
#[cfg(test)]
pub(crate) fn fail_archived_reset_settle_for_test(computer: Id) {
    FAIL_ARCHIVED_RESET_SETTLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(computer);
}

#[cfg(test)]
fn take_archived_reset_settle_failure(computer: Id) -> bool {
    FAIL_ARCHIVED_RESET_SETTLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&computer)
}

pub(crate) async fn computer_reset(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Answer a recorded reset before the busy check: a client that lost the
    // first answer must get it even when the Bot has since started new work.
    {
        let state = context
            .core
            .state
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
                "only a Hosted Computer can be reset; a Local or SSH Computer belongs to its machine",
            ));
        }
    }
    if let Some(record) = existing(context.core.store, command_id, &fingerprint).await?
        && record.result.is_some()
    {
        return reset_replayed(record, account, computer);
    }
    if let Some(row) = context
        .core
        .store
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
    // Only one delivery in this Space process may run one command id. A
    // duplicate waits instead of racing the owner, and takes the id over once a
    // definite failure released it. The guard is held until this delivery
    // answers (or, for a local clear, until its owned completion task finishes),
    // so the guard's own notification is the only wake a duplicate sees.
    // A single monotonic deadline bounds the entire wait loop across turnovers.
    let wait_deadline = tokio::time::Instant::now() + RESET_ANSWER_WAIT;
    let owned = loop {
        match ResetClaim::acquire(context.computers.runtime, command_id) {
            ResetClaim::Owned(guard) => break guard,
            ResetClaim::Busy(notify) => {
                // Register for the wake before re-reading the claim map, so a
                // release between taking the notification and awaiting it is
                // never missed.
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !ResetClaim::is_current(context.computers.runtime, command_id, &notify) {
                    if tokio::time::Instant::now() >= wait_deadline {
                        return Err(ApiError::conflict(
                            "the reset this command started is still running; retry the same command",
                        ));
                    }
                    continue;
                }
                if tokio::time::timeout_at(wait_deadline, notified)
                    .await
                    .is_err()
                {
                    // No answer yet: report a retryable Conflict rather than
                    // the permanent one the claimed row used to produce.
                    return Err(ApiError::conflict(
                        "the reset this command started is still running; retry the same command",
                    ));
                }
                if let Some(record) = existing(context.core.store, command_id, &fingerprint).await?
                    && record.result.is_some()
                {
                    return reset_replayed(record, account, computer);
                }
            }
        }
    };
    // The owner may have settled the row between the read above and this
    // delivery acquiring the id.
    if let Some(record) = existing(context.core.store, command_id, &fingerprint).await?
        && record.result.is_some()
    {
        return reset_replayed(record, account, computer);
    }
    let (workspace, bots, shared) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runtime = context
            .computers
            .runtime
            .lock()
            .map_err(|_| ApiError::internal("runtime state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "hosted" {
            return Err(ApiError::invalid_argument(
                "only a Hosted Computer can be reset; a Local Computer belongs to its machine",
            ));
        }
        // The mark and the unknown-outcome marker are read under the same lock
        // that begins a reset, so a retry cannot decide the previous outcome is
        // known while the manager is still deciding.
        if runtime.is_unknown_reset(computer) {
            return Err(ApiError::conflict(
                "the previous reset's result is not confirmed yet; retry the same command once \
                 the Space confirms it",
            ));
        }
        if runtime.is_resetting(computer) {
            return Err(ApiError::conflict("this Computer is already being reset"));
        }
        // A started run stays on the Computer it started on, even after its
        // Bot moved. A queued run has no Computer yet, so its Bot's current
        // Computer decides. Both cases must block the reset.
        let busy = state.runs.values().any(|run| {
            run.status.is_active()
                && (run.computer == Some(computer)
                    || (run.computer.is_none()
                        && state
                            .bots
                            .get(&run.bot)
                            .is_some_and(|bot| bot.computer == computer))
                    || run
                        .actions
                        .iter()
                        .any(|action| action.computer == Some(computer)))
        });
        if busy {
            return Err(ApiError::conflict(
                "this Computer has a run in progress; wait for it to finish and reset again",
            ));
        }
        let bots: Vec<Id> = state
            .bots
            .values()
            .filter(|bot| bot.computer == computer)
            .map(|bot| bot.id)
            .collect();
        let shared = view.sharing == ComputerSharing::Shared;
        // From here the pump must not start a run on this Computer: the clear
        // would race the run's first write. The mark is dropped before return.
        // The runtime and the reset both derive the folder from the Computer,
        // not from a recorded path a stale or edited record could redirect at
        // the Space's own data.
        let workspace = if let Some(workspace) = runtime.hosted_workspace(computer) {
            workspace.clone()
        } else {
            derived_hosted_workspace(&context.workspace(), computer)?
        };
        runtime.begin_reset(computer);
        (workspace, bots, shared)
    };
    // The mark keeps Run pumps off this Computer until the clear finished or
    // failed. Every exit below, success or error, must clear it and wake the
    // pumps a Message queued during the reset, because no `Outcome` reaches
    // the caller on an error path.
    let mut reset = ResetRun::new(context, computer);
    // The record is the cross-process single flight: only the delivery that
    // claimed the id may run the clear. A row left NULL by a definite failure
    // (no reset mark and no unknown outcome in this process) is exactly the
    // retryable state, so a retry takes it over instead of claiming again.
    match existing(context.core.store, command_id, &fingerprint).await? {
        Some(record) if record.result.is_some() => {
            // Another delivery settled the id while this one began the reset
            // mark: answer its result without clearing anything.
            reset.settle();
            return reset_replayed(record, account, computer);
        }
        Some(_) => {
            // An unsettled row this process did not mark as a local definite
            // failure may belong to another Space replica that is still running
            // the same reset, e.g. after a reconnect sent the retry to a
            // different Pod. Give that delivery a short bounded moment to
            // record its answer before taking the row over. Cross-Pod safety
            // rests on single-owner Space lease fencing, graceful drain handoff,
            // and settling the command row before releasing the reset mark (the
            // Supervisor's reset generation serializes concurrent resets, not a
            // completed reset followed by a later clear). When this process
            // itself observed the definite failure, no remote owner can exist
            // and we skip the grace sleep immediately.
            let locally_failed = context
                .computers
                .runtime
                .lock()
                .ok()
                .is_some_and(|mut runtime| runtime.take_reset_failed(command_id));
            if !locally_failed
                && let Some(outcome) = recorded_reset_within(
                    context,
                    command_id,
                    account,
                    computer,
                    RESET_TAKEOVER_GRACE,
                )
                .await?
            {
                reset.settle();
                return Ok(outcome);
            }
        }
        None => match context
            .core
            .store
            .claim_command(command_id, &fingerprint, account.id)
            .await
        {
            Ok(None) => {}
            Ok(Some(record)) => {
                if record.result.is_some() {
                    reset.settle();
                    return reset_replayed(record, account, computer);
                }
                // Another process claimed the id between the read and the
                // claim: wait for its answer instead of clearing a second
                // time. The local mark stays until the answer, so a Run on
                // this process cannot write into a Workspace another delivery
                // may still be clearing.
                let waited = recorded_reset_within(
                    context,
                    command_id,
                    account,
                    computer,
                    RESET_ANSWER_WAIT,
                )
                .await;
                reset.settle();
                return match waited? {
                    Some(outcome) => Ok(outcome),
                    None => Err(ApiError::conflict(
                        "another delivery of this reset is still running; retry the same command",
                    )),
                };
            }
            Err(error) => {
                reset.settle();
                return Err(store_error(error));
            }
        },
    }

    reset.mark_claimed(command_id);
    // A reset clears the Workspace every background process on it still
    // writes to. End them before the clear, and delete their rows and sealed
    // launch rules so no hydration can resume a process whose files are gone.
    context.cleanup.computer(computer).await;

    // The result this command records once the clear is confirmed. The Worker
    // path hands it to the manager's recovery before the clear runs, because a
    // lost answer must still settle the row when the Supervisor later confirms
    // the reset; otherwise the row would stay NULL and a same-id retry could
    // clear the Workspace again after Runs resumed.
    let result = serde_json::to_value(ComputerResetResult {
        computer,
        bots,
        kind: "hosted".to_owned(),
        user: account.id,
    })
    .map_err(json_error)?;
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        // Leave `owned` in the outer scope so `reset` always drops before
        // `owned` releases `reset_claims`, even if cancelled while waiting on
        // `lock_lifecycle`.
        // A manager reconcile for this Computer may be in flight; a reset must
        // not interleave with its create/start/stop on the Supervisor.
        // Bind `_lifecycle` before moving `reset` into this scope so on any
        // drop/cancellation `ResetRun::drop` marks `unknown_resets` while
        // `_lifecycle` is still held, before `reconcile_reset` can run and call
        // `end_reset`.
        let _lifecycle = worker.lock_lifecycle(computer).await;
        let mut reset = reset;
        // Clear any background queue seat under `_lifecycle` once this delivery
        // holds exclusive lifecycle control, so a racing send cannot re-insert
        // a wake while the reset clears the Workspace.
        worker.clear_background_wakes(computer);
        // `archived` means the Workspace is an S3 object and the Computer has
        // no PVC: a reset clears the object and the ledger directly, seconds
        // on the happy path. A transfer in flight conflicts so a reset can
        // never race the volume or the archive object.
        let mut stale_active_archive: Option<WorkspaceArchiveRow> = None;
        if let Some(row) = context
            .core
            .store
            .archives()
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?
        {
            match row.state {
                WorkspaceArchiveState::Archived => {
                    // Order matters for crash consistency:
                    // 1. clear a residual PVC first and fail closed (503) when
                    //    the Supervisor cannot confirm it gone (404/422 mean
                    //    there is none); no ledger or S3 state changes yet;
                    // 2. delete the ledger row so no archived pointer can ever
                    //    outlive the object;
                    // 3. delete the S3 object best effort, queueing it for
                    //    retry/purge; a failure is an orphan, never a dead
                    //    Pointer.
                    let key = row.object_key.ok_or_else(|| {
                        ApiError::internal("the archived Workspace has no object record")
                    })?;
                    if let Err(error) = worker.delete_supervisor_worker(computer).await {
                        tracing::warn!(
                            target: "neha::worker",
                            event = "worker.reset.residual_cleanup_failed",
                            computer_id = %computer,
                            error_message = scrub_error(&error).as_str(),
                            "an archived reset could not clear the residual Worker volume"
                        );
                        return Err(ApiError::unavailable(format!(
                            "the archived Workspace's residual Worker volume could not be \
                             cleared: {error}"
                        )));
                    }
                    // A crash or store failure after the ledger delete but
                    // before settling the command would leave the same
                    // command's retry unable to see the archived row and its
                    // Supervisor DELETE already done. The Store transaction
                    // deletes the ledger row and settles the command atomically.
                    #[cfg(test)]
                    if take_archived_reset_settle_failure(computer) {
                        return Err(ApiError::internal("injected archived reset settle failure"));
                    }
                    let _ = context
                        .core
                        .store
                        .archives()
                        .settle_archived_reset(computer, command_id, result.clone())
                        .await
                        .map_err(store_error)?;
                    worker.forget_workspace_archive(computer);
                    // The ledger row is gone; the obsolete nonce object is
                    // queued for the manager's background delete retry and
                    // sweep so reset never waits on S3.
                    worker.queue_orphan_object(&key);
                    reset.settle();
                    context.computers.links.notify_change(computer);
                    return Ok(Outcome {
                        committed: None,
                        result,
                        queued: Vec::new(),
                        events: Vec::new(),
                    });
                }
                WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring => {
                    return Err(ApiError::conflict(
                        "this Computer's working directory is being archived or restored; retry \
                         once it finishes",
                    ));
                }
                WorkspaceArchiveState::Active => {
                    // Active rows never carry archive metadata through this
                    // Space's transitions; keep the reset from silently
                    // leaving an orphaned object if one ever appears.
                    if row.object_key.is_some() || row.sha256.is_some() || row.bytes.is_some() {
                        stale_active_archive = Some(row);
                    }
                }
            }
        }
        // Until the Supervisor registers its tracker, a cancelled caller owns
        // cleanup; afterwards recovery owns the mark.
        let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        reset.track(Arc::clone(&registered));
        let lease = match worker
            .reset(
                computer,
                Arc::clone(&registered),
                command_id,
                result.clone(),
            )
            .await
        {
            Ok(lease) => lease,
            Err(error) => {
                if error.is_unknown() {
                    // The Supervisor may still be clearing the Workspace, so the
                    // mark stays until its result is known, and the manager wakes
                    // the pumps when it recovers the result.
                    reset.handoff();
                } else {
                    reset.settle_failed();
                }
                return Err(ApiError::unavailable(format!(
                    "cannot reset the Computer workspace: {}",
                    error.message()
                )));
            }
        };
        // Settle the command row BEFORE releasing the reset mark or forgetting
        // the tracking entry: if settlement fails or this task is cancelled
        // here, recovery keeps the confirmed tracking entry, retries
        // settlement, and releases the Computer only once the row is durable.
        if let Err(error) =
            settle_reset_command(context.core.store.backend(), command_id, result.clone()).await
        {
            lease.handoff();
            reset.handoff();
            return Err(store_error(error));
        }
        lease.complete();
        reset.settle();
        // A defensive cleanup for an impossible-but-dangerous active row that
        // still names an archive object: the reset already cleared the PVC,
        // so the recorded object is stale and must not be left addressable.
        if let Some(row) = stale_active_archive {
            // Clear the ledger pointer before the object: a crash in between
            // leaves an orphan object, never an archived row without bytes.
            let cleared = match context
                .core
                .store
                .archives()
                .delete_computer_workspace_archive(computer)
                .await
            {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::worker",
                        event = "worker.reset.stale_archive_forget_failed",
                        computer_id = %computer,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "a stale archive row could not be cleared after a reset"
                    );
                    false
                }
            };
            worker.forget_workspace_archive(computer);
            if cleared && let Some(key) = row.object_key.as_deref() {
                worker.queue_orphan_object(key);
            }
        }
        crate::workers::archive::record_workspace_awake(context.core.store, Some(worker), computer)
            .await;
        Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        })
    } else {
        let root = context
            .computers
            .local_hosted
            .ok_or_else(|| ApiError::internal("this Space has no local sandbox root"))?
            .root()
            .to_path_buf();
        let expected = Path::new("workspaces").join(computer.to_string());
        let requested = workspace.clone();
        // Hand the clear, command settlement, reset mark, and claim guard to an
        // owned task so cancelling the awaiting connection cannot leave a
        // cleared Workspace released to Runs while `commands.result` stays NULL.
        let clear = reset.into_local(command_id);
        let store = context.core.store.record();
        let settle_value = result.clone();
        let finished = tokio::spawn(async move {
            let _owned = owned;
            let clear = clear;
            let cleared = tokio::task::spawn_blocking(move || {
                let workspace = std::fs::canonicalize(&requested)?;
                if workspace != requested
                    || workspace == root
                    || !workspace.starts_with(&root)
                    || !workspace.ends_with(&expected)
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "the Workspace is not this Computer's folder under the Space home",
                    ));
                }
                #[cfg(test)]
                tests::maybe_pause_local_reset(computer);
                clear_workspace(&workspace)?;
                // A reset clears every entry, so the one directory a Shared
                // Hosted Computer promises is recreated empty before any run
                // lands here.
                if shared {
                    std::fs::create_dir_all(workspace.join("shared"))?;
                }
                Ok::<_, std::io::Error>(workspace)
            })
            .await;
            let failed = match cleared {
                Ok(Ok(_)) => None,
                Ok(Err(error)) => Some(error.to_string()),
                Err(error) => Some(error.to_string()),
            };
            if let Some(error) = failed {
                clear.complete_failed();
                return Err(LocalResetFailure::Clear(error));
            }
            // Settle the command row BEFORE releasing `resetting_computers` and
            // waking Runs: if settlement fails, keep the mark and record doubt
            // so a same-id retry cannot wipe new Run work.
            match settle_reset_command(store.as_ref(), command_id, settle_value).await {
                Ok(()) => {
                    clear.complete();
                    Ok(())
                }
                Err(error) => {
                    clear.mark_unknown();
                    Err(LocalResetFailure::Settle(error))
                }
            }
        })
        .await;
        match finished {
            Ok(Ok(())) => Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            }),
            Ok(Err(LocalResetFailure::Clear(error))) => Err(ApiError::internal(format!(
                "cannot reset the Computer workspace: {error}"
            ))),
            Ok(Err(LocalResetFailure::Settle(error))) => Err(store_error(error)),
            Err(error) => Err(ApiError::internal(format!(
                "cannot reset the Computer workspace: {error}"
            ))),
        }
    }
}

/// Failure outcome of the owned local Hosted Computer reset task.
enum LocalResetFailure {
    Clear(String),
    Settle(neha_record_sql::store::StoreError),
}

/// Settles one `ComputerReset` command row, honoring test-only failure hooks.
async fn settle_reset_command(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    result: Value,
) -> Result<(), neha_record_sql::store::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if crate::workers::take_fail_reset_settle_for_test(command_id) {
        return Err(neha_record_sql::store::StoreError::WriterGone);
    }
    store.settle_command(command_id, result).await
}

/// How long a repeat of one reset command waits for the delivery that owns it.
///
/// The wait is bounded so a wedged delivery can never hold a client forever;
/// an expired wait answers a transient Conflict that the client may retry with
/// the same command id. It stays below the client's own command wait, so a
/// duplicate gets that clean answer instead of a bare timeout.
const RESET_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a takeover of an unsettled row waits for a possible remote owner.
///
/// The row may belong to another Space replica that is still running the same
/// reset after a reconnect. A brief poll catches the common case (its answer
/// lands) without stalling a genuine retry for long; cross-Pod safety rests on
/// single-owner Space lease fencing, drain handoff, and settling the command
/// row before releasing the reset mark.
const RESET_TAKEOVER_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The longest a claimed row with no owner in this process is polled before a
/// delivery answers a transient Conflict instead of clearing twice.
const RESET_CLAIM_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What taking a reset command id in this Space process decided.
pub(super) enum ResetClaim {
    /// This delivery owns the id until its guard drops.
    Owned(ResetClaimGuard),
    /// Another delivery in this Space owns the id; wake on this notification.
    Busy(Arc<tokio::sync::Notify>),
}

impl ResetClaim {
    /// Takes per-Space ownership of one reset command id, if free.
    pub(super) fn acquire(runtime: &crate::state::SharedRuntime, command_id: Id) -> Self {
        let mut guard = runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.reset_claims.get(&command_id) {
            Some(notify) => ResetClaim::Busy(Arc::clone(notify)),
            None => {
                guard
                    .reset_claims
                    .insert(command_id, Arc::new(tokio::sync::Notify::new()));
                ResetClaim::Owned(ResetClaimGuard {
                    runtime: Arc::clone(runtime),
                    command_id,
                })
            }
        }
    }

    /// Returns whether this delivery still holds the id's current notification.
    ///
    /// A released id can be taken over by a new delivery with a new
    /// notification, so the wait must not use a notification that no longer
    /// belongs to the map: that wait would never be woken.
    fn is_current(
        runtime: &crate::state::SharedRuntime,
        command_id: Id,
        notify: &Arc<tokio::sync::Notify>,
    ) -> bool {
        let guard = runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .reset_claims
            .get(&command_id)
            .is_some_and(|current| Arc::ptr_eq(current, notify))
    }
}

/// Releases one per-Space reset claim and wakes a waiting duplicate.
pub(super) struct ResetClaimGuard {
    runtime: crate::state::SharedRuntime,
    command_id: Id,
}

impl Drop for ResetClaimGuard {
    fn drop(&mut self) {
        let notify = {
            let mut guard = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.reset_claims.remove(&self.command_id)
        };
        if let Some(notify) = notify {
            // Wake every duplicate waiting on this id, not just one: each
            // re-reads the settled row (or takes the released id over) itself.
            notify.notify_waiters();
        }
    }
}

/// Polls a claimed reset command for its recorded answer, up to `budget`.
///
/// Returns `Ok(None)` when the budget expires with the row still unsettled.
/// Callers decide what that means: a delivery that lost the claim race answers
/// a retryable Conflict, while a takeover first gives another possible owner a
/// short grace period and then runs the reset itself.
async fn recorded_reset_within(
    context: &ComputersEnv<'_>,
    command_id: Id,
    account: &Account,
    computer: Id,
    budget: std::time::Duration,
) -> Result<Option<Outcome>, ApiError> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let record = context
            .core
            .store
            .command(command_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::internal("the claimed reset command vanished"))?;
        if record.result.is_some() {
            return reset_replayed(record, account, computer).map(Some);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(RESET_CLAIM_POLL).await;
    }
}

/// Why a reset operation still holds its Computer's mark.
pub(super) enum ResetOwner {
    /// The caller owns cleanup; dropping before any side effect releases the
    /// mark and wakes the pumps.
    Caller,
    /// The local blocking clear owns both the clear and the wake.
    Local,
    /// The Supervisor tracker owns the mark; `true` once it is registered.
    Tracker(Arc<std::sync::atomic::AtomicBool>),
    /// The worker manager owns recovery: the mark stays until it settles.
    Handoff,
    /// The operation is settled: the mark was cleared and the pumps woken.
    Settled,
}

/// Owns a Computer's reset mark and the wake that follows its clear.
///
/// Cleanup follows ownership: a caller cancelled before any side effect
/// releases the mark; a dispatched local clear owns both steps and finishes
/// them even if the waiter is gone; a registered Supervisor tracker hands the
/// mark to the worker manager. A clear always happens before the wake so a
/// woken pump cannot observe the old mark.
pub(super) struct ResetRun {
    pub(super) runtime: crate::state::SharedRuntime,
    pub(super) computer: Id,
    pub(super) wake: Option<Arc<neha_bot::run::RunDeps>>,
    pub(super) claimed_command: Option<Id>,
    pub(super) owner: ResetOwner,
}

impl ResetRun {
    fn new(context: &ComputersEnv<'_>, computer: Id) -> Self {
        Self {
            runtime: context.computers.runtime.clone(),
            computer,
            wake: context.run_wake.cloned(),
            claimed_command: None,
            owner: ResetOwner::Caller,
        }
    }

    /// Notes that this delivery owns the claimed command row so a local
    /// definite failure or pre-effect cancel records a local retry hint.
    fn mark_claimed(&mut self, command_id: Id) {
        self.claimed_command = Some(command_id);
    }

    /// Clears the mark and then wakes the pumps.
    pub(super) fn settle(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
        self.owner = ResetOwner::Settled;
    }

    /// Records a local definite failure, clears the mark, and wakes the pumps.
    fn settle_failed(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(command_id) = self.claimed_command {
                runtime.mark_reset_failed(command_id);
            }
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
        self.owner = ResetOwner::Settled;
    }

    /// Leaves the mark for the worker manager, and wakes now so a queued run
    /// can be scheduled again; recovery wakes it once more after the clear.
    ///
    /// The unknown-outcome marker is what tells a same-id retry that the
    /// unsettled record row is in doubt, not a failed attempt: the retry must
    /// answer a transient Conflict until the manager resolves the doubt.
    fn handoff(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_unknown_reset(self.computer);
        }
        self.owner = ResetOwner::Handoff;
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Transfers clear, settlement, and wake to a non-cancellable owned task.
    pub(super) fn into_local(mut self, command_id: Id) -> LocalReset {
        self.owner = ResetOwner::Local;
        LocalReset {
            runtime: self.runtime.clone(),
            computer: self.computer,
            command_id,
            wake: self.wake.clone(),
            done: false,
        }
    }

    /// Marks the Supervisor tracker as registered, so cancellation hands the
    /// mark to recovery instead of releasing it.
    pub(super) fn track(&mut self, registered: Arc<std::sync::atomic::AtomicBool>) {
        self.owner = ResetOwner::Tracker(registered);
    }
}

impl Drop for ResetRun {
    fn drop(&mut self) {
        let release = match &self.owner {
            ResetOwner::Caller => true,
            ResetOwner::Tracker(registered) => {
                let registered = registered.load(std::sync::atomic::Ordering::SeqCst);
                if registered {
                    // A cancelled delivery whose Supervisor request may still
                    // run leaves an in-doubt result, exactly like an unknown
                    // answer: the manager owns the mark, and a same-id retry
                    // must not take the row over until it resolves.
                    if let Ok(mut runtime) = self.runtime.lock() {
                        runtime.mark_unknown_reset(self.computer);
                    }
                }
                !registered
            }
            ResetOwner::Local | ResetOwner::Handoff | ResetOwner::Settled => false,
        };
        if release {
            if let Ok(mut runtime) = self.runtime.lock() {
                if let Some(command_id) = self.claimed_command {
                    runtime.mark_reset_failed(command_id);
                }
                runtime.end_reset(self.computer);
            }
            if let Some(deps) = &self.wake {
                deps.plane.runs.wake_all_deps(deps);
            }
        }
    }
}

/// The owned local clear task's control of its Computer's reset mark.
pub(super) struct LocalReset {
    runtime: crate::state::SharedRuntime,
    computer: Id,
    command_id: Id,
    wake: Option<Arc<neha_bot::run::RunDeps>>,
    done: bool,
}

impl LocalReset {
    /// Clears the mark and then wakes the pumps after the clear and settlement
    /// both succeeded.
    pub(super) fn complete(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Records a definite local clear failure, clears the mark, and wakes the
    /// pumps so a same-id retry can run immediately.
    fn complete_failed(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_reset_failed(self.command_id);
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Keeps the reset mark and records doubt when settlement failed after the
    /// Workspace was cleared, so Runs stay out and retries answer Conflict.
    fn mark_unknown(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_unknown_reset(self.computer);
        }
    }
}

impl Drop for LocalReset {
    fn drop(&mut self) {
        if !self.done
            && let Ok(mut runtime) = self.runtime.lock()
        {
            runtime.mark_unknown_reset(self.computer);
        }
    }
}

/// Returns the result of a reset this command id already recorded.
fn reset_replayed(
    record: neha_record_sql::store::CommandRecord,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Callers answer a settled record before reaching here. A NULL result that
    // arrives anyway belongs to a reset that is still running or was
    // interrupted, so the id stays usable and the answer says to retry.
    let actor = recorded_actor(&record, |_| None)?;
    let Some(recorded) = record.result else {
        return Err(ApiError::conflict(
            "the reset this command started has no recorded answer yet; retry the same command",
        ));
    };
    if actor != Some(account.id) || recorded.get("computer") != Some(&json!(computer)) {
        return Err(ApiError::forbidden(
            "a recorded reset belongs to another User or Computer",
        ));
    }
    Ok(Outcome {
        committed: None,
        result: recorded,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes every entry of a Workspace without following a symlink.
fn clear_workspace(path: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = entry.path();
        if file_type.is_dir() {
            std::fs::remove_dir_all(target)?;
        } else {
            std::fs::remove_file(target)?;
        }
    }

    Ok(())
}
