//! Record-driven Standing Work scheduling, limits, and Watcher checks.
//!
//! One injected clock owns every deadline. The projection derives `next_due`;
//! this module only watches those instants, writes idempotent firings, and wakes
//! the existing per-Bot run queue. Startup scans the same projection, so a
//! restart catches up latest-only and expires work that never left its queue.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    Author, Event, EventDraft, EventKind, RunFinished, RunOrigin, RunQueued, StandingOutcome,
    StandingSchedule, StandingSkipReason, StandingTrigger, StandingWorkAdded,
    StandingWorkFingerprint, StandingWorkFired, StandingWorkRemoved, StandingWorkUpdate,
    parse_standing_time,
};
use neha::time::{Timestamp, time_zone};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::commands::apply;
use crate::config::LimitsConfig;
use crate::expiry::Expiry;
use crate::server::{ApiError, SpaceServer};
use crate::state::{RunStatus, StandingWorkView, State};
use crate::store::{AppendRequest, Store};

/// The Standing Work limits and the lock that serializes every firing decision.
pub(crate) struct StandingControl {
    /// The configured numerical limits.
    pub limits: LimitsConfig,
    /// Serializes create, update, remove, Run now, and scheduler decisions.
    pub lock: tokio::sync::Mutex<()>,
}

impl StandingControl {
    /// Builds the control from a Space's limits.
    pub(crate) fn new(limits: LimitsConfig) -> Self {
        Self {
            limits,
            lock: tokio::sync::Mutex::new(()),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
type CheckHandoffPause = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

#[cfg(any(test, feature = "test-support"))]
static CHECK_HANDOFF_PAUSES: Mutex<Option<std::collections::HashMap<Id, CheckHandoffPause>>> =
    Mutex::new(None);

/// Pauses one Watcher after admission and before its handoff append.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_check_handoff_for_test(
    check: Id,
) -> (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>) {
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    CHECK_HANDOFF_PAUSES
        .lock()
        .expect("check handoff pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(check, (reached.clone(), release.clone()));
    (reached, release)
}

#[cfg(any(test, feature = "test-support"))]
async fn check_handoff_pause(check: Id) {
    let pause = CHECK_HANDOFF_PAUSES
        .lock()
        .expect("check handoff pauses")
        .as_ref()
        .and_then(|pauses| pauses.get(&check))
        .cloned();
    if let Some((reached, release)) = pause {
        reached.wait().await;
        release.wait().await;
    }
}

/// The record seams Standing Work operations share.
pub(crate) struct StandingOps<'a> {
    /// The append-only record.
    pub store: &'a Store,
    /// The projection.
    pub state: &'a Mutex<State>,
    /// The live event stream.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// The run queue whose Bot gates serialize a stale end with a start.
    pub runs: &'a crate::runs::RunQueue,
    /// The live Computer channels, used to distinguish offline from a busy Bot.
    pub links: &'a crate::computer_link::ComputerLinks,
    /// The injected clock.
    pub expiry: &'a Expiry,
    /// Limits and decision lock.
    pub control: &'a StandingControl,
    /// The Space whose delegated Account status gates Firing.
    pub server: Option<&'a SpaceServer>,
}

impl<'a> StandingOps<'a> {
    /// Creates Standing Work for the acting User.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        command: Id,
        fingerprint: String,
        bot: Id,
        conversation: Id,
        creator: Id,
        name: String,
        trigger: StandingTrigger,
        prompt: String,
        time_zone: String,
    ) -> Result<StandingWorkView, ApiError> {
        let _decision = self.control.lock.lock().await;
        let data = StandingWorkAdded {
            work: Id::new(),
            bot,
            conversation,
            creator,
            name,
            trigger,
            prompt,
            time_zone,
        };
        // Active means not completed or removed; paused items still occupy a
        // slot, so pausing cannot be used to bypass the cap.
        let count = self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .standing_work
            .values()
            .filter(|work| work.bot == bot && !work.done)
            .count();
        if count >= self.control.limits.standing_work_per_bot as usize {
            return Err(ApiError::invalid_argument(format!(
                "a Bot holds at most {} Standing Work items",
                self.control.limits.standing_work_per_bot
            )));
        }
        let draft = EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            serde_json::to_value(&data).map_err(crate::commands::json_error)?,
        )
        .acting(creator);
        draft.validate().map_err(invalid_event)?;
        let next_due = match &data.trigger {
            StandingTrigger::Schedule(schedule) => match schedule.at {
                Some(at) => Some(at),
                None => crate::standing::next_due(
                    &data.trigger,
                    self.expiry.clock().now(),
                    &data.time_zone,
                ),
            },
            StandingTrigger::Watch(_) => {
                crate::standing::next_due(&data.trigger, self.expiry.clock().now(), &data.time_zone)
            }
        };
        self.append_with_result(
            command,
            fingerprint,
            vec![draft],
            Some(json!({
                "user": creator,
                "work": data.work,
                "next_due": next_due
            })),
        )
        .await?;
        self.view(data.work)
    }

    /// Changes Standing Work after the entry point checked permission.
    pub async fn update(
        &self,
        account: Id,
        command: Id,
        fingerprint: String,
        data: StandingWorkUpdate,
    ) -> Result<StandingWorkView, ApiError> {
        let _decision = self.control.lock.lock().await;
        let work = self.manageable(account, data.work)?;
        if work.done {
            return Err(ApiError::invalid_argument(
                "a completed one-time Standing Work cannot be paused or changed",
            ));
        }
        let draft = EventDraft::new(
            EventKind::StandingWorkUpdated,
            Author::Bot(work.bot),
            serde_json::to_value(&data).map_err(crate::commands::json_error)?,
        )
        .acting(account);
        draft.validate().map_err(invalid_event)?;
        let at = self.expiry.clock().now();
        let next = work.updated(&data, at);
        self.append_with_result_at(
            command,
            fingerprint,
            vec![draft],
            Some(json!({"user": account, "work": next})),
            at,
        )
        .await?;
        self.view(data.work)
    }

    /// Removes Standing Work after the entry point checked permission.
    pub async fn remove(
        &self,
        account: Id,
        command: Id,
        fingerprint: String,
        work: Id,
    ) -> Result<(), ApiError> {
        let _decision = self.control.lock.lock().await;
        let view = self.manageable(account, work)?;
        let _gate = self.runs.gate(view.bot).await;
        let queued: Vec<crate::state::RunView> = self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .standing_active_runs(work)
            .into_iter()
            .filter(|run| run.status == RunStatus::Queued && run.started.is_none())
            .cloned()
            .collect();
        let mut drafts = Vec::new();
        for run in queued {
            let message = Id::new();
            drafts.push(
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(view.bot),
                    json!({
                        "message": message,
                        "chat": view.conversation,
                        "text": "I did not run this Standing Work because it was removed before the run started.",
                        "run": run.id,
                        "mentions": [],
                    }),
                )
                .acting(view.creator),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(view.bot),
                    json!({
                        "run": run.id,
                        "status": RunStatus::Cancelled,
                        "reply": message,
                        "usage": neha::usage::Usage::default(),
                        "error": "Standing Work was removed before the run started",
                    }),
                )
                .acting(run.acting),
            );
        }
        drafts.push(
            EventDraft::new(
                EventKind::StandingWorkRemoved,
                Author::Bot(view.bot),
                serde_json::to_value(&StandingWorkRemoved { work })
                    .map_err(crate::commands::json_error)?,
            )
            .acting(account),
        );
        self.append_with_result(
            command,
            fingerprint,
            drafts,
            Some(json!({"user": account, "work": work, "removed": true})),
        )
        .await?;
        Ok(())
    }

    /// Runs one occurrence now under the ordinary no-overlap and rate limits.
    pub async fn run_now(
        &self,
        account: Id,
        command: Id,
        fingerprint: String,
        work: Id,
    ) -> Result<Value, ApiError> {
        let _decision = self.control.lock.lock().await;
        self.manageable(account, work)?;
        let now = self.expiry.clock().now();
        let result = self
            .fire(work, now, true, command, Some(fingerprint), Some(account))
            .await?;
        Ok(match result {
            FireResult::Fired(outcome) => {
                json!({"user": account, "work": work, "outcome": outcome})
            }
            FireResult::Check(run) => {
                json!({"user": account, "work": work, "run": run, "status": "checking"})
            }
        })
    }

    /// Returns a view after an append.
    pub fn view(&self, work: Id) -> Result<StandingWorkView, ApiError> {
        self.state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .standing_work
            .get(&work)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Standing Work"))
    }

    /// Checks the creator-or-Bot-owner permission shared by mutations.
    pub fn manageable(&self, account: Id, work: Id) -> Result<StandingWorkView, ApiError> {
        let state = self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .standing_work
            .get(&work)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Standing Work"))?;
        let owner = state.bots.get(&view.bot).map(|bot| bot.owner);
        if view.creator != account && owner != Some(account) {
            return Err(ApiError::forbidden(
                "only the Standing Work creator or the Bot owner may change it",
            ));
        }
        Ok(view)
    }

    /// Applies and broadcasts one idempotent command.
    pub async fn append(
        &self,
        command: Id,
        fingerprint: String,
        drafts: Vec<EventDraft>,
    ) -> Result<(), ApiError> {
        self.append_with_result(command, fingerprint, drafts, None)
            .await
    }

    /// Commits a command's events and result in the same transaction.
    pub async fn append_with_result(
        &self,
        command: Id,
        fingerprint: String,
        drafts: Vec<EventDraft>,
        result: Option<Value>,
    ) -> Result<(), ApiError> {
        self.append_with_result_at(
            command,
            fingerprint,
            drafts,
            result,
            self.expiry.clock().now(),
        )
        .await
    }

    /// Commits events and result at one injected instant.
    pub async fn append_with_result_at(
        &self,
        command: Id,
        fingerprint: String,
        drafts: Vec<EventDraft>,
        result: Option<Value>,
        at: Timestamp,
    ) -> Result<(), ApiError> {
        let mut request = AppendRequest::new(command, fingerprint, drafts).with_at(at);
        if let Some(result) = result {
            request = request.with_result(result);
        }
        let appended = self
            .store
            .append(request)
            .await
            .map_err(crate::commands::store_error)?;
        if !appended.existing {
            apply(self.state, &appended.events)?;
        }
        for event in appended.events {
            let _ = self.events.send(event);
        }
        Ok(())
    }

    /// Handles one due or manual occurrence. The caller holds the decision lock.
    pub async fn fire(
        &self,
        work_id: Id,
        scheduled_at: Timestamp,
        manual: bool,
        command: Id,
        fingerprint: Option<String>,
        result_user: Option<Id>,
    ) -> Result<FireResult, ApiError> {
        let fingerprint = fingerprint.unwrap_or_else(|| format!("standing-fire:{command}"));
        let (work, existing_check) = {
            let state = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let work = state
                .standing_work
                .get(&work_id)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Standing Work"))?;
            let existing_check = state
                .runs
                .values()
                .find(|run| {
                    run.quiet
                        && run.standing_work == Some(work_id)
                        && run.standing_scheduled_at == Some(scheduled_at)
                })
                .cloned();
            (work, existing_check)
        };
        if work.done {
            return Err(ApiError::invalid_argument(
                "the Standing Work already finished",
            ));
        }
        if let Some(check) = existing_check {
            return Ok(FireResult::Check(check.id));
        }
        if state_has_firing(self.state, work_id, scheduled_at)? {
            return Ok(FireResult::Fired(
                self.firing_outcome(work_id, scheduled_at)?,
            ));
        }
        // Group member removal takes this same Bot gate. Keep it from the
        // admission decision through the append so a revoked creator can never
        // be followed by an unreplayable RunQueued event.
        let _gate = self.runs.gate(work.bot).await;
        let work = self.view(work_id)?;
        if let Some(server) = self.server {
            let owner = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .bots
                .get(&work.bot)
                .map(|bot| bot.owner);
            for user in std::iter::once(work.creator).chain(owner) {
                if !server.delegated_member_active(user).await? {
                    return self
                        .skip(
                            work_id,
                            scheduled_at,
                            manual,
                            StandingSkipReason::AccountDisabled,
                            command,
                            fingerprint.clone(),
                            result_user,
                        )
                        .await;
                }
            }
        }
        let now = self.expiry.clock().now();
        if !manual && is_stale(now, scheduled_at) {
            return self
                .skip(
                    work_id,
                    scheduled_at,
                    manual,
                    StandingSkipReason::Stale,
                    command,
                    fingerprint.clone(),
                    result_user,
                )
                .await;
        }
        let bot_online = {
            let state = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            crate::runs::bot_computer_online(&state, self.links, work.bot)
        };
        let superseded = if manual {
            None
        } else {
            self.state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .standing_active_runs(work_id)
                .into_iter()
                .find(|run| {
                    run.status == RunStatus::Queued
                        && run
                            .standing_scheduled_at
                            .is_some_and(|at| at < scheduled_at)
                        && !bot_online
                })
                .cloned()
        };
        if let Some(run) = superseded {
            self.cancel_superseded(&run).await?;
        }
        let admission = self.admission(&work, true, None).await?;
        if !matches!(admission, Admission::Ready) {
            return self
                .skip_admission(
                    &work,
                    scheduled_at,
                    manual,
                    command,
                    fingerprint,
                    result_user,
                    admission,
                )
                .await;
        }
        if matches!(work.trigger, StandingTrigger::Watch(_)) {
            let run = standing_check_run_id(work_id, scheduled_at);
            let queue_command = if manual {
                command
            } else {
                check_command(work_id, scheduled_at)
            };
            let queue_fingerprint = if manual {
                fingerprint
            } else {
                format!("standing-check:{queue_command}")
            };
            let drafts =
                vec![self.queued_draft(&work, run, scheduled_at, manual, true, queue_command)?];
            let result = result_user.map(
                |user| json!({"user": user, "work": work_id, "run": run, "status": "checking"}),
            );
            self.append_with_result(queue_command, queue_fingerprint, drafts, result)
                .await?;
            return Ok(FireResult::Check(run));
        }
        let run = standing_run_id(work_id, scheduled_at, false);
        let mut drafts =
            vec![self.queued_draft(&work, run, scheduled_at, manual, false, command)?];
        drafts.push(self.fired_draft(
            &work,
            scheduled_at,
            manual,
            StandingOutcome::Started { run, check: None },
        )?);
        let outcome = StandingOutcome::Started { run, check: None };
        let result =
            result_user.map(|user| json!({"user": user, "work": work_id, "outcome": outcome}));
        self.append_with_result(command, fingerprint, drafts, result)
            .await?;
        Ok(FireResult::Fired(outcome))
    }

    /// Cancels an older queued occurrence before admitting a newer one.
    async fn cancel_superseded(&self, run: &crate::state::RunView) -> Result<(), ApiError> {
        if !self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .runs
            .get(&run.id)
            .is_some_and(|current| current.status == RunStatus::Queued && current.started.is_none())
        {
            return Ok(());
        }
        let draft = EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Cancelled,
                "reply": null,
                "usage": neha::usage::Usage::default(),
                "error": "superseded by a newer Standing Work occurrence",
            }),
        )
        .acting(run.acting);
        self.append(
            Id::from_deterministic(0, &[b"standing-supersede", run.id.as_uuid().as_bytes()]),
            format!("standing-supersede:{}", run.id),
            vec![draft],
        )
        .await
    }

    /// Writes a skipped firing. Throttling and Run now leave a recurring due intact.
    #[allow(clippy::too_many_arguments)]
    async fn skip(
        &self,
        work_id: Id,
        scheduled_at: Timestamp,
        manual: bool,
        reason: StandingSkipReason,
        command: Id,
        fingerprint: String,
        result_user: Option<Id>,
    ) -> Result<FireResult, ApiError> {
        let work = self.view(work_id)?;
        let outcome = StandingOutcome::Skipped { reason };
        let result =
            result_user.map(|user| json!({"user": user, "work": work_id, "outcome": outcome}));
        self.append_with_result(
            command,
            fingerprint,
            vec![self.fired_draft(&work, scheduled_at, manual, outcome.clone())?],
            result,
        )
        .await?;
        Ok(FireResult::Fired(outcome))
    }

    /// The shared admission decision for a due occurrence or a Watcher handoff.
    async fn admission(
        &self,
        work: &StandingWorkView,
        check_active: bool,
        excluded: Option<Id>,
    ) -> Result<Admission, ApiError> {
        let state = self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.standing_work_paused
            || state
                .standing_work
                .get(&work.work)
                .is_some_and(|current| current.paused)
        {
            return Ok(Admission::Skip(StandingSkipReason::Paused));
        }
        if !state.can_act_in_conversation(work.conversation, work.bot, work.creator) {
            return Ok(Admission::PauseAndSkip);
        }
        if check_active && !state.standing_active_runs(work.work).is_empty() {
            return Ok(Admission::Skip(StandingSkipReason::Active));
        }
        if state.standing_active_count() >= self.control.limits.standing_work_concurrent as usize
            || state.standing_admitted_in_hour_excluding(self.expiry.clock().now(), excluded)
                >= self.control.limits.standing_work_per_hour as usize
        {
            return Ok(Admission::Skip(StandingSkipReason::Throttled));
        }
        Ok(Admission::Ready)
    }

    /// Records an admission refusal without changing a valid baseline.
    #[allow(clippy::too_many_arguments)]
    async fn skip_admission(
        &self,
        work: &StandingWorkView,
        scheduled_at: Timestamp,
        manual: bool,
        command: Id,
        fingerprint: String,
        result_user: Option<Id>,
        admission: Admission,
    ) -> Result<FireResult, ApiError> {
        let (reason, pause) = match admission {
            Admission::Ready => {
                return Ok(FireResult::Fired(
                    self.firing_outcome(work.work, scheduled_at)?,
                ));
            }
            Admission::Skip(reason) => (reason, false),
            Admission::PauseAndSkip => (StandingSkipReason::Paused, true),
        };
        if pause {
            let outcome = StandingOutcome::Skipped { reason };
            let drafts = vec![
                EventDraft::new(
                    EventKind::StandingWorkUpdated,
                    Author::Bot(work.bot),
                    json!({"work": work.work, "paused": true}),
                )
                .acting(work.creator),
                self.fired_draft(work, scheduled_at, manual, outcome.clone())?,
            ];
            let result = result_user
                .map(|user| json!({"user": user, "work": work.work, "outcome": outcome}));
            self.append_with_result(command, fingerprint, drafts, result)
                .await?;
            return Ok(FireResult::Fired(outcome));
        }
        self.skip(
            work.work,
            scheduled_at,
            manual,
            reason,
            command,
            fingerprint,
            result_user,
        )
        .await
    }

    /// Builds the fingerprint event for a normally returned shell command.
    fn fingerprint_draft(&self, work: &StandingWorkView, digest: String) -> EventDraft {
        EventDraft::new(
            EventKind::StandingWorkFingerprint,
            Author::Bot(work.bot),
            serde_json::to_value(&StandingWorkFingerprint {
                work: work.work,
                fingerprint: digest,
            })
            .expect("a fingerprint digest serializes"),
        )
        .acting(work.creator)
    }

    /// Builds the firing event with the injected clock's display time.
    fn fired_draft(
        &self,
        work: &StandingWorkView,
        scheduled_at: Timestamp,
        manual: bool,
        outcome: StandingOutcome,
    ) -> Result<EventDraft, ApiError> {
        Ok(EventDraft::new(
            EventKind::StandingWorkFired,
            Author::Bot(work.bot),
            serde_json::to_value(&StandingWorkFired {
                work: work.work,
                scheduled_at,
                manual,
                outcome,
            })
            .map_err(crate::commands::json_error)?,
        )
        .acting(work.creator))
    }

    /// Builds a quiet check or normal Standing Work run.
    #[allow(clippy::too_many_arguments)]
    fn queued_draft(
        &self,
        work: &StandingWorkView,
        run: Id,
        scheduled_at: Timestamp,
        manual: bool,
        quiet: bool,
        command: Id,
    ) -> Result<EventDraft, ApiError> {
        let instruction = standing_instruction(
            work,
            scheduled_at,
            self.expiry.clock().now(),
            None,
            None,
            None,
            None,
            quiet,
        );
        let data = RunQueued {
            run,
            chat: work.conversation,
            bot: work.bot,
            command,
            message: standing_run_id(work.work, scheduled_at, true),
            settles_command: false,
            allow_silent: quiet,
            origin: RunOrigin::StandingWork,
            standing_work: Some(work.work),
            quiet,
            standing_command: if quiet {
                match &work.trigger {
                    StandingTrigger::Watch(watch) => Some(watch.command.clone()),
                    StandingTrigger::Schedule(_) => None,
                }
            } else {
                None
            },
            standing_interval: if quiet {
                match &work.trigger {
                    StandingTrigger::Watch(watch) => Some(watch.every_seconds),
                    StandingTrigger::Schedule(_) => None,
                }
            } else {
                None
            },
            standing_generation: quiet.then_some(work.trigger_generation),
            standing_scheduled_at: Some(scheduled_at),
            standing_manual: manual,
            standing_instruction: Some(instruction),
            session_time_zone: Some(work.time_zone.clone()),
        };
        Ok(EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(work.bot),
            serde_json::to_value(data).map_err(crate::commands::json_error)?,
        )
        .acting(work.creator))
    }

    /// Returns the recorded outcome of an existing firing.
    fn firing_outcome(
        &self,
        work: Id,
        scheduled_at: Timestamp,
    ) -> Result<StandingOutcome, ApiError> {
        self.state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .standing_firings
            .get(&work)
            .and_then(|history| {
                history
                    .iter()
                    .find(|firing| firing.scheduled_at == scheduled_at)
                    .map(|firing| firing.outcome.clone())
            })
            .ok_or_else(|| ApiError::internal("the Standing Work firing vanished"))
    }

    /// Completes a quiet check from its recorded Action output.
    ///
    /// The previous quiet run, not the mutable fingerprint field, is the
    /// comparison baseline. A crash between the fingerprint append and the
    /// firing append therefore cannot turn a real change into a silent check.
    pub async fn complete_check(&self, check: Id) -> Result<(), ApiError> {
        let (work_id, bot, scheduled_at, manual, current, previous) = {
            let state = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let run = state
                .runs
                .get(&check)
                .cloned()
                .ok_or_else(|| ApiError::internal("the Standing Work check is gone"))?;
            let work_id = run
                .standing_work
                .ok_or_else(|| ApiError::internal("the check has no Standing Work"))?;
            let scheduled_at = run
                .standing_scheduled_at
                .ok_or_else(|| ApiError::internal("the check has no scheduled time"))?;
            if state.standing_fired(work_id, scheduled_at) {
                return Ok(());
            }
            if !state.standing_work.contains_key(&work_id) {
                return Ok(());
            }
            let current = state.standing_run_shell(check).cloned();
            let previous = state
                .runs
                .values()
                .filter(|other| {
                    other.id != check
                        && other.quiet
                        && other.standing_work == Some(work_id)
                        && other.standing_command == run.standing_command
                        && other.standing_interval == run.standing_interval
                        && other.standing_generation == run.standing_generation
                        && matches!(other.status, RunStatus::Succeeded | RunStatus::Failed)
                        && state.standing_run_shell(other.id).is_some()
                        && state.standing_check_is_baseline(work_id, other.id)
                })
                .filter(|other| {
                    other.standing_scheduled_at < Some(scheduled_at)
                        || (other.standing_scheduled_at == Some(scheduled_at)
                            && other.seq < run.seq)
                })
                .max_by_key(|other| other.standing_scheduled_at)
                .and_then(|other| state.standing_run_shell(other.id))
                .cloned();
            (
                work_id,
                run.bot,
                scheduled_at,
                run.standing_manual,
                current,
                previous,
            )
        };
        // This is the same Bot gate GroupMemberRemoved takes. Admission and
        // every append below are one serial boundary for membership changes.
        let _gate = self.runs.gate(bot).await;
        let work = self.view(work_id)?;
        if let Some(server) = self.server {
            let owner = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .bots
                .get(&work.bot)
                .map(|bot| bot.owner);
            for user in std::iter::once(work.creator).chain(owner) {
                if !server.delegated_member_active(user).await? {
                    self.skip(
                        work_id,
                        scheduled_at,
                        manual,
                        StandingSkipReason::AccountDisabled,
                        fire_command(work_id, scheduled_at),
                        format!("standing-fire:{work_id}:{scheduled_at}"),
                        None,
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
        let Some(current) = current else {
            // The process did not return normally (timeout, spawn failure,
            // kill). History shows the failed check, but the baseline stays put.
            self.append(
                fire_command(work_id, scheduled_at),
                format!("standing-fire:{work_id}:{scheduled_at}"),
                vec![self.fired_draft(
                    &work,
                    scheduled_at,
                    manual,
                    StandingOutcome::Checked { run: check },
                )?],
            )
            .await?;
            return Ok(());
        };
        let digest = shell_fingerprint(&current);
        let fingerprint = self.fingerprint_draft(&work, digest.clone());
        if previous
            .as_ref()
            .is_some_and(|old| shell_fingerprint(old) == digest)
        {
            self.append(
                fire_command(work_id, scheduled_at),
                format!("standing-fire:{work_id}:{scheduled_at}"),
                vec![
                    fingerprint,
                    self.fired_draft(
                        &work,
                        scheduled_at,
                        manual,
                        StandingOutcome::Checked { run: check },
                    )?,
                ],
            )
            .await?;
            return Ok(());
        }
        let Some(before) = previous else {
            self.append(
                fire_command(work_id, scheduled_at),
                format!("standing-fire:{work_id}:{scheduled_at}"),
                vec![
                    fingerprint,
                    self.fired_draft(
                        &work,
                        scheduled_at,
                        manual,
                        StandingOutcome::Checked { run: check },
                    )?,
                ],
            )
            .await?;
            return Ok(());
        };
        let admission = self.admission(&work, true, Some(check)).await?;
        if !matches!(admission, Admission::Ready) {
            self.skip_admission(
                &work,
                scheduled_at,
                manual,
                fire_command(work_id, scheduled_at),
                format!("standing-fire:{work_id}:{scheduled_at}"),
                None,
                admission,
            )
            .await?;
            return Ok(());
        }
        #[cfg(any(test, feature = "test-support"))]
        check_handoff_pause(check).await;
        let run = standing_run_id(work_id, scheduled_at, false);
        let drafts = vec![
            self.queued_draft_with_instruction(
                &work,
                run,
                scheduled_at,
                manual,
                standing_instruction(
                    &work,
                    scheduled_at,
                    self.expiry.clock().now(),
                    Some(&before.stdout),
                    Some(&current.stdout),
                    before.exit_code,
                    current.exit_code,
                    false,
                ),
                command_for_check(check),
            )?,
            fingerprint,
            self.fired_draft(
                &work,
                scheduled_at,
                manual,
                StandingOutcome::Started {
                    run,
                    check: Some(check),
                },
            )?,
        ];
        self.append(
            fire_command(work_id, scheduled_at),
            format!("standing-fire:{work_id}:{scheduled_at}"),
            drafts,
        )
        .await
    }

    /// Builds a normal run whose instruction carries the Watcher diff.
    fn queued_draft_with_instruction(
        &self,
        work: &StandingWorkView,
        run: Id,
        scheduled_at: Timestamp,
        manual: bool,
        instruction: String,
        command: Id,
    ) -> Result<EventDraft, ApiError> {
        let data = RunQueued {
            run,
            chat: work.conversation,
            bot: work.bot,
            command,
            message: standing_run_id(work.work, scheduled_at, true),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::StandingWork,
            standing_work: Some(work.work),
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: Some(scheduled_at),
            standing_manual: manual,
            standing_instruction: Some(instruction),
            session_time_zone: Some(work.time_zone.clone()),
        };
        Ok(EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(work.bot),
            serde_json::to_value(data).map_err(crate::commands::json_error)?,
        )
        .acting(work.creator))
    }

    /// Ends queued Standing Work that never started within 24 hours.
    pub async fn scan_stale(&self) -> Result<(), ApiError> {
        let now = self.expiry.clock().now();
        let stale: Vec<(Id, Id, Id, Option<Timestamp>, bool)> = {
            let state = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .runs
                .values()
                .filter(|run| {
                    run.origin == RunOrigin::StandingWork
                        && run.status == RunStatus::Queued
                        && run.started.is_none()
                        && run
                            .standing_scheduled_at
                            .is_some_and(|at| is_stale(now, at))
                })
                .filter_map(|run| {
                    let work = state.standing_work.get(&run.standing_work?)?;
                    Some((
                        run.id,
                        run.bot,
                        work.work,
                        run.standing_scheduled_at,
                        run.standing_manual,
                    ))
                })
                .collect()
        };
        for (run, bot, work_id, scheduled_at, manual) in stale {
            let _gate = self.runs.gate(bot).await;
            // A start may have won while this scan waited for the Bot gate.
            if !self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .runs
                .get(&run)
                .is_some_and(|run| run.status == RunStatus::Queued && run.started.is_none())
            {
                continue;
            }
            let work = self.view(work_id)?;
            let mut drafts = Vec::new();
            if let Some(at) = scheduled_at
                && !state_has_firing(self.state, work_id, at)?
            {
                drafts.push(self.fired_draft(
                    &work,
                    at,
                    manual,
                    StandingOutcome::Skipped {
                        reason: StandingSkipReason::Stale,
                    },
                )?);
            }
            let message = Id::new();
            drafts.push(
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": message,
                        "chat": work.conversation,
                        "text": "I did not run this Standing Work because its Computer was offline for more than 24 hours.",
                        "run": run,
                        "mentions": [],
                    }),
                )
                .acting(work.creator),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": RunStatus::Cancelled,
                        "reply": message,
                        "usage": neha::usage::Usage::default(),
                        "error": "Computer 离线超过 24 小时",
                    }),
                )
                .acting(work.creator),
            );
            self.append(
                Id::from_deterministic(0, &[b"standing-stale", run.as_uuid().as_bytes()]),
                format!("standing-stale:{run}"),
                drafts,
            )
            .await?;
        }
        Ok(())
    }

    /// Writes the five-failure auto-pause and its Conversation explanation.
    pub async fn maybe_auto_pause(&self, work_id: Id) -> Result<(), ApiError> {
        let work = {
            let state = self
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let Some(work) = state.standing_work.get(&work_id).cloned() else {
                return Ok(());
            };
            work
        };
        if work.paused || work.failures < self.control.limits.standing_work_auto_pause_failures {
            return Ok(());
        }
        let message = Id::new();
        let drafts = vec![
            EventDraft::new(
                EventKind::StandingWorkAutoPaused,
                Author::Bot(work.bot),
                serde_json::to_value(&neha::record::StandingWorkAutoPaused {
                    work: work_id,
                    failures: work.failures,
                })
                .map_err(crate::commands::json_error)?,
            )
            .acting(work.creator),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(work.bot),
                json!({
                    "message": message,
                    "chat": work.conversation,
                    "text": format!("I paused Standing Work \"{}\" after {} consecutive failed runs. Resume it when you want me to try again.", work.name, work.failures),
                    "mentions": [],
                }),
            )
            .acting(work.creator),
        ];
        let failed_run = work.last_failed_run.unwrap_or(work.work);
        self.append(
            Id::from_deterministic(
                0,
                &[
                    b"standing-auto-pause",
                    work_id.as_uuid().as_bytes(),
                    failed_run.as_uuid().as_bytes(),
                ],
            ),
            format!("standing-auto-pause:{work_id}:{failed_run}"),
            drafts,
        )
        .await?;
        Ok(())
    }
}

/// The result of admitting one occurrence.
#[derive(Debug)]
pub(crate) enum FireResult {
    /// A firing was recorded.
    Fired(StandingOutcome),
    /// A quiet check is queued or already exists.
    Check(Id),
}

/// The shared decision made before a Standing Work run is queued.
#[derive(Debug)]
enum Admission {
    /// The occurrence may proceed.
    Ready,
    /// The occurrence is skipped for the named reason.
    Skip(StandingSkipReason),
    /// Membership was revoked; persist a pause with the skipped firing.
    PauseAndSkip,
}

fn invalid_event(error: neha::record::EventDataError) -> ApiError {
    ApiError::invalid_argument(error.to_string())
}

fn state_has_firing(
    state: &Mutex<State>,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<bool, ApiError> {
    Ok(state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .standing_fired(work, scheduled_at))
}

fn shell_fingerprint(shell: &neha::record::ShellOutput) -> String {
    crate::blobs::digest(
        format!(
            "{}:{}",
            shell
                .exit_code
                .map_or_else(|| "none".to_owned(), |code| code.to_string()),
            shell.stdout_sha256
        )
        .as_bytes(),
    )
}

fn fire_command(work: Id, at: Timestamp) -> Id {
    standing_command_id(b"standing-fire", work, at)
}

fn check_command(work: Id, at: Timestamp) -> Id {
    standing_command_id(b"standing-check", work, at)
}

fn command_for_check(check: Id) -> Id {
    Id::from_deterministic(0, &[b"standing-check-work", check.as_uuid().as_bytes()])
}

fn standing_run_id(work: Id, at: Timestamp, message: bool) -> Id {
    standing_command_id(
        if message {
            b"standing-message"
        } else {
            b"standing-run"
        },
        work,
        at,
    )
}

fn standing_check_run_id(work: Id, at: Timestamp) -> Id {
    standing_command_id(b"standing-check-run", work, at)
}

fn standing_command_id(domain: &[u8], work: Id, at: Timestamp) -> Id {
    Id::from_deterministic(
        (at.as_microseconds().max(0) as u64) / 1_000,
        &[
            domain,
            work.as_uuid().as_bytes(),
            &at.as_microseconds().to_le_bytes(),
        ],
    )
}

/// The Space-assembled instruction kept in the run record for replay.
#[allow(clippy::too_many_arguments)]
fn standing_instruction(
    work: &StandingWorkView,
    scheduled_at: Timestamp,
    now: Timestamp,
    before: Option<&str>,
    after: Option<&str>,
    before_exit: Option<i32>,
    after_exit: Option<i32>,
    quiet: bool,
) -> String {
    if quiet {
        return format!(
            "Standing Work Watcher check for {}. Original scheduled time: {}. Check time: {}. Run the configured command once and do not start any other work.",
            work.name, scheduled_at, now
        );
    }
    let mut text = format!(
        "Standing Work {} was triggered. Original scheduled time: {}. Current time: {}. Work on this without asking for attendance; requests expire under the unattended policy.\n\nStanding Work instruction:\n{}",
        work.name, scheduled_at, now, work.prompt
    );
    if let (Some(before), Some(after)) = (before, after) {
        text.push_str("\n\nThe Watcher command output changed.");
        if before_exit != after_exit {
            text.push_str(&format!(
                "\n\nexit code changed from {} to {}.",
                before_exit.map_or_else(|| "none".to_owned(), |code| code.to_string()),
                after_exit.map_or_else(|| "none".to_owned(), |code| code.to_string())
            ));
        }
        text.push_str("\n\nPrevious output (data):\n");
        text.push_str(before);
        text.push_str("\n\nCurrent output (data):\n");
        text.push_str(after);
    }
    text
}

/// Returns the next due instant strictly after `after`.
///
/// Monthly schedules clamp a missing day to the month's last day. Local times
/// are resolved in the saved IANA zone, so daily and weekly work follows DST.
pub(crate) fn next_due(
    trigger: &StandingTrigger,
    after: Timestamp,
    time_zone_name: &str,
) -> Option<Timestamp> {
    let zone = time_zone(time_zone_name)?;
    let seconds = match trigger {
        StandingTrigger::Watch(watch) => Some(watch.every_seconds),
        StandingTrigger::Schedule(StandingSchedule {
            every_seconds: Some(seconds),
            ..
        }) => Some(*seconds),
        _ => None,
    };
    if let Some(seconds) = seconds {
        let micros = i64::try_from(seconds.checked_mul(1_000_000)?).ok()?;
        return Timestamp::from_microseconds(after.as_microseconds().checked_add(micros)?);
    }
    let StandingTrigger::Schedule(schedule) = trigger else {
        return None;
    };
    if let Some(at) = schedule.at {
        return (at > after).then_some(at);
    }
    let (hour, minute, month_day) = if let Some(daily) = &schedule.daily {
        let (hour, minute) = parse_standing_time(&daily.time)?;
        (hour, minute, None)
    } else if let Some(weekly) = &schedule.weekly {
        let (hour, minute) = parse_standing_time(&weekly.time)?;
        return weekly
            .weekdays
            .iter()
            .filter_map(|day| {
                let weekday = match day {
                    neha::record::StandingWeekday::Mon => 1,
                    neha::record::StandingWeekday::Tue => 2,
                    neha::record::StandingWeekday::Wed => 3,
                    neha::record::StandingWeekday::Thu => 4,
                    neha::record::StandingWeekday::Fri => 5,
                    neha::record::StandingWeekday::Sat => 6,
                    neha::record::StandingWeekday::Sun => 7,
                };
                neha::time::next_local_time(after, zone.clone(), Some(weekday), None, hour, minute)
            })
            .min();
    } else if let Some(monthly) = &schedule.monthly {
        let (hour, minute) = parse_standing_time(&monthly.time)?;
        (hour, minute, Some(monthly.day))
    } else {
        return None;
    };
    neha::time::next_local_time(after, zone, None, month_day, hour, minute)
}

/// The latest unhandled due instant at or before `now`.
pub(crate) fn latest_due(
    state: &State,
    work: &StandingWorkView,
    now: Timestamp,
) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    let mut latest = None;
    for _ in 0..200_000 {
        if cursor > now {
            break;
        }
        if !state.standing_fired(work.work, cursor)
            && !state.standing_check_exists(work.work, cursor)
        {
            latest = Some(cursor);
        }
        let Some(next) = next_due(&work.trigger, cursor, &work.time_zone) else {
            break;
        };
        cursor = next;
    }
    latest
}

/// The next unhandled due instant, used to re-arm after a throttled occurrence.
pub(crate) fn next_unhandled(state: &State, work: &StandingWorkView) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    for _ in 0..200_000 {
        if !state.standing_fired(work.work, cursor)
            && !state.standing_check_exists(work.work, cursor)
        {
            return Some(cursor);
        }
        cursor = next_due(&work.trigger, cursor, &work.time_zone)?;
    }
    None
}

const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

fn is_stale(now: Timestamp, scheduled_at: Timestamp) -> bool {
    now.as_microseconds()
        .saturating_sub(scheduled_at.as_microseconds())
        >= STALE_MICROS
}

fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

/// Runs the startup scan and then the record-driven deadline watcher.
pub(crate) async fn spawn(server: Arc<SpaceServer>) -> Result<JoinHandle<()>, String> {
    let mut events = server.events.subscribe();
    {
        let _decision = server.standing.lock.lock().await;
        let ops = server.standing_ops();
        ops.scan_stale().await.map_err(|error| error.to_string())?;
        tick(&server, &ops)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(tokio::spawn(async move {
        let mut backoff = Duration::ZERO;
        loop {
            let now = server.expiry.clock().now();
            let next = next_wake(&server, now);
            let clock = server.expiry.clock();
            tokio::select! {
                result = events.recv() => match result {
                    Ok(event) => {
                        if let Err(error) = on_event(&server, &event).await {
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot process Standing Work");
                            let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                            server.expiry.clock().sleep_until(retry).await;
                        } else {
                            backoff = Duration::ZERO;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _decision = server.standing.lock.lock().await;
                        if let Err(error) = tick(&server, &server.standing_ops()).await {
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot scan Standing Work");
                        }
                    }
                    Err(RecvError::Closed) => return,
                },
                _ = async move {
                    if let Some(at) = next {
                        clock.sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let _decision = server.standing.lock.lock().await;
                    if let Err(error) = tick(&server, &server.standing_ops()).await {
                        backoff = next_backoff(backoff);
                        tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot fire Standing Work");
                        let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                        server.expiry.clock().sleep_until(retry).await;
                    } else {
                        backoff = Duration::ZERO;
                    }
                }
            }
        }
    }))
}

async fn on_event(server: &Arc<SpaceServer>, event: &Event) -> Result<(), String> {
    let _decision = server.standing.lock.lock().await;
    let ops = server.standing_ops();
    if event.kind == EventKind::RunFinished {
        let finished: RunFinished =
            serde_json::from_value(event.data.clone()).map_err(|error| error.to_string())?;
        let run = server
            .state
            .lock()
            .map_err(|_| "state lock".to_owned())?
            .runs
            .get(&finished.run)
            .cloned();
        if let Some(run) = run
            && let Some(work) = run.standing_work
        {
            if run.quiet {
                ops.complete_check(run.id)
                    .await
                    .map_err(|error| error.to_string())?;
            } else {
                ops.maybe_auto_pause(work)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    tick(server, &ops).await
}

async fn tick(server: &Arc<SpaceServer>, ops: &StandingOps<'_>) -> Result<(), String> {
    ops.scan_stale().await.map_err(|error| error.to_string())?;
    let work_ids: Vec<Id> = server
        .state
        .lock()
        .map_err(|_| "state lock".to_owned())?
        .standing_work
        .keys()
        .copied()
        .collect();
    for work in work_ids {
        ops.maybe_auto_pause(work)
            .await
            .map_err(|error| error.to_string())?;
    }
    let now = server.expiry.clock().now();
    let due: Vec<(Id, Timestamp)> = {
        let state = server.state.lock().map_err(|_| "state lock".to_owned())?;
        state
            .standing_work
            .values()
            .filter(|work| !work.paused && !work.done)
            .filter_map(|work| latest_due(&state, work, now).map(|at| (work.work, at)))
            .collect()
    };
    for (work, at) in due {
        let command = fire_command(work, at);
        ops.fire(work, at, false, command, None, None)
            .await
            .map_err(|error| error.to_string())?;
    }
    // A crash may have committed a quiet run's end without its firing. Rebuild
    // the outcome from the recorded Action rather than executing the command again.
    let checks: Vec<Id> = {
        let state = server.state.lock().map_err(|_| "state lock".to_owned())?;
        state
            .runs
            .values()
            .filter(|run| {
                run.quiet
                    && matches!(
                        run.status,
                        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
                    )
                    && run.standing_work.is_some_and(|work| {
                        run.standing_scheduled_at
                            .is_some_and(|at| !state.standing_fired(work, at))
                    })
            })
            .map(|run| run.id)
            .collect()
    };
    for check in checks {
        ops.complete_check(check)
            .await
            .map_err(|error| error.to_string())?;
    }
    wake_standing_bots(server);
    Ok(())
}

fn wake_standing_bots(server: &Arc<SpaceServer>) {
    let bots: Vec<Id> = server
        .state
        .lock()
        .ok()
        .map(|state| {
            let mut bots: Vec<Id> = state
                .runs
                .values()
                .filter(|run| {
                    run.origin == RunOrigin::StandingWork && run.status == RunStatus::Queued
                })
                .map(|run| run.bot)
                .collect();
            bots.sort_unstable();
            bots.dedup();
            bots
        })
        .unwrap_or_default();
    for bot in bots {
        server.runs.enqueue(server, bot);
    }
}

fn next_wake(server: &SpaceServer, now: Timestamp) -> Option<Timestamp> {
    let state = server.state.lock().ok()?;
    let mut next = state
        .standing_work
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled(&state, work))
        .min();
    for run in state.runs.values() {
        if run.origin == RunOrigin::StandingWork
            && run.status == RunStatus::Queued
            && run.started.is_none()
            && let Some(at) = run.standing_scheduled_at
        {
            let stale =
                Timestamp::from_microseconds(at.as_microseconds().saturating_add(STALE_MICROS))
                    .unwrap_or(Timestamp::UNIX_EPOCH);
            if stale > now {
                next = Some(next.map_or(stale, |current| current.min(stale)));
            }
        }
    }
    next
}

impl SpaceServer {
    /// Builds the shared Standing Work operation seam.
    pub(crate) fn standing_ops(&self) -> StandingOps<'_> {
        StandingOps {
            store: &self.store,
            state: &self.state,
            events: &self.events,
            runs: &self.runs,
            links: &self.links,
            expiry: &self.expiry,
            control: &self.standing,
            server: Some(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StandingWorkFireView;
    use neha::record::{StandingDaily, StandingMonthly, StandingWeekday, StandingWeekly};
    use neha::seq::Seq;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn daily(time: &str) -> StandingTrigger {
        StandingTrigger::Schedule(StandingSchedule {
            daily: Some(StandingDaily {
                time: time.to_owned(),
            }),
            ..StandingSchedule::default()
        })
    }

    fn work(trigger: StandingTrigger, next_due: Option<Timestamp>) -> StandingWorkView {
        StandingWorkView {
            work: Id::new(),
            bot: Id::new(),
            conversation: Id::new(),
            creator: Id::new(),
            name: "test".to_owned(),
            trigger,
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
            paused: false,
            done: false,
            next_due,
            failures: 0,
            seq: Seq::ZERO,
            fingerprint: None,
            trigger_generation: 0,
            last_failed_run: None,
        }
    }

    fn base_state() -> (Mutex<State>, Id, Id, Id) {
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            crate::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
        state.bots.insert(
            bot,
            crate::state::BotView {
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer: Id::new(),
                chat,
                created: Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),
            },
        );
        state.chats.insert(
            chat,
            crate::state::ChatView {
                id: chat,
                owner: user,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
            },
        );
        (Mutex::new(state), user, bot, chat)
    }

    fn run_view(work: Id, bot: Id, chat: Id, user: Id, status: RunStatus) -> crate::state::RunView {
        crate::state::RunView {
            id: Id::new(),
            chat,
            bot,
            acting: user,
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::StandingWork,
            standing_work: Some(work),
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            seq: Seq::from_i64(1).unwrap(),
            started: None,
            started_at: None,
            status,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        }
    }

    fn quiet_shell_run(
        work: Id,
        bot: Id,
        chat: Id,
        user: Id,
        at: Timestamp,
        seq: i64,
        stdout: &str,
    ) -> crate::state::RunView {
        let mut run = run_view(work, bot, chat, user, RunStatus::Succeeded);
        run.quiet = true;
        run.standing_command = Some("check".to_owned());
        run.standing_interval = Some(300);
        run.standing_generation = Some(0);
        run.standing_scheduled_at = Some(at);
        run.seq = Seq::from_i64(seq).unwrap();
        run.actions.push(crate::state::ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command": "check"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: stdout.to_owned(),
            shell: Some(Box::new(neha::record::ShellOutput {
                exit_code: Some(0),
                stdout_sha256: crate::blobs::digest(stdout.as_bytes()),
                stdout: stdout.to_owned(),
                stdout_truncated: false,
                stdout_complete: true,
            })),
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
        });
        run
    }

    fn firing(
        _work: Id,
        at: Timestamp,
        outcome: StandingOutcome,
        _seq: i64,
    ) -> StandingWorkFireView {
        StandingWorkFireView {
            scheduled_at: at,
            fired_at: at,
            outcome,
            run_status: None,
            run_error: None,
        }
    }

    async fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = Store::open(&home).await.unwrap();
        (directory, store)
    }

    #[test]
    fn daily_weekly_and_monthly_due_times_follow_the_local_calendar() {
        assert_eq!(
            next_due(&daily("09:00"), at("2025-01-01T08:00:00Z"), "UTC"),
            Some(at("2025-01-01T09:00:00Z"))
        );
        assert_eq!(
            next_due(&daily("09:00"), at("2025-01-01T09:00:00Z"), "UTC"),
            Some(at("2025-01-02T09:00:00Z"))
        );
        let weekly = StandingTrigger::Schedule(StandingSchedule {
            weekly: Some(StandingWeekly {
                weekdays: vec![StandingWeekday::Mon, StandingWeekday::Wed],
                time: "09:00".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        assert_eq!(
            next_due(&weekly, at("2025-01-07T10:00:00Z"), "UTC"),
            Some(at("2025-01-08T09:00:00Z"))
        );
        let monthly = StandingTrigger::Schedule(StandingSchedule {
            monthly: Some(StandingMonthly {
                day: 31,
                time: "09:00".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        assert_eq!(
            next_due(&monthly, at("2025-01-31T09:00:00Z"), "UTC"),
            Some(at("2025-02-28T09:00:00Z"))
        );
        assert_eq!(
            next_due(&monthly, at("2025-02-28T09:00:00Z"), "UTC"),
            Some(at("2025-03-31T09:00:00Z"))
        );
        assert_eq!(
            next_due(&monthly, at("2024-02-28T09:00:00Z"), "UTC"),
            Some(at("2024-02-29T09:00:00Z"))
        );
    }

    #[test]
    fn a_daily_time_keeps_its_wall_hour_across_dst() {
        let trigger = daily("09:00");
        assert_eq!(
            next_due(&trigger, at("2025-03-08T14:00:00Z"), "America/New_York"),
            Some(at("2025-03-09T13:00:00Z"))
        );
        assert_eq!(
            next_due(&trigger, at("2025-03-09T13:00:00Z"), "America/New_York"),
            Some(at("2025-03-10T13:00:00Z"))
        );
    }

    #[test]
    fn a_daily_time_skips_a_nonexistent_dst_wall_time() {
        let trigger = daily("02:30");
        assert_eq!(
            next_due(&trigger, at("2025-03-09T00:00:00Z"), "America/New_York"),
            Some(at("2025-03-10T06:30:00Z"))
        );
    }

    #[test]
    fn a_fixed_interval_is_exact_and_the_firing_key_is_stable() {
        let trigger = StandingTrigger::Schedule(StandingSchedule {
            every_seconds: Some(300),
            ..StandingSchedule::default()
        });
        let start = at("2025-01-01T00:00:00Z");
        assert_eq!(
            next_due(&trigger, start, "UTC"),
            Some(at("2025-01-01T00:05:00Z"))
        );
        let work = Id::new();
        assert_eq!(fire_command(work, start), fire_command(work, start));
        assert_ne!(
            fire_command(work, start),
            fire_command(work, at("2025-01-01T00:05:00Z"))
        );
        assert_ne!(fire_command(work, start), fire_command(Id::new(), start));
    }

    #[tokio::test]
    async fn a_completed_one_time_update_is_refused_before_it_writes() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let at = Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000)
            .unwrap();
        let work = ops
            .create(
                Id::new(),
                "once".to_owned(),
                bot,
                chat,
                user,
                "once".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    at: Some(at),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        ops.fire(work.work, at, false, Id::new(), None, None)
            .await
            .unwrap();
        assert!(!ops.view(work.work).unwrap().done);
        let run = match state.lock().unwrap().standing_history(work.work, 20)[0].outcome {
            StandingOutcome::Started { run, .. } => run,
            _ => panic!("the one-time schedule started a run"),
        };
        let finished = EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": run, "status": "succeeded"}),
        )
        .acting(user);
        let appended = store
            .append(
                AppendRequest::new(Id::new(), "finish-once".to_owned(), vec![finished])
                    .with_at(expiry.clock().now()),
            )
            .await
            .unwrap();
        crate::commands::apply(&state, &appended.events).unwrap();
        assert!(ops.view(work.work).unwrap().done);
        let before = store.last_seq().await.unwrap();
        let refused = ops
            .update(
                user,
                Id::new(),
                "pause-done".to_owned(),
                neha::record::StandingWorkUpdate {
                    work: work.work,
                    name: None,
                    trigger: None,
                    prompt: None,
                    paused: Some(true),
                },
            )
            .await;
        assert!(refused.is_err());
        assert_eq!(store.last_seq().await.unwrap(), before);
    }

    #[tokio::test]
    async fn a_historical_pause_of_completed_work_still_replays() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let computer = state.lock().unwrap().bots[&bot].computer;
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let base = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                json!({"display_name": "Ada", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(user),
                json!({
                    "computer": computer,
                    "owner": user,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace"
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(user),
                json!({
                    "bot": bot,
                    "owner": user,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(user),
                json!({"chat": chat, "owner": user, "bot": bot}),
            ),
        ];
        store
            .append(AppendRequest::new(Id::new(), "base".to_owned(), base))
            .await
            .unwrap();
        let at = Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000)
            .unwrap();
        let work = ops
            .create(
                Id::new(),
                "once".to_owned(),
                bot,
                chat,
                user,
                "once".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    at: Some(at),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        ops.fire(work.work, at, false, Id::new(), None, None)
            .await
            .unwrap();
        let run = match state.lock().unwrap().standing_history(work.work, 20)[0].outcome {
            StandingOutcome::Started { run, .. } => run,
            _ => panic!("the one-time schedule started a run"),
        };
        let finished = EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": run, "status": "succeeded"}),
        )
        .acting(user);
        let appended = store
            .append(
                AppendRequest::new(Id::new(), "finish-once".to_owned(), vec![finished])
                    .with_at(expiry.clock().now()),
            )
            .await
            .unwrap();
        crate::commands::apply(&state, &appended.events).unwrap();
        let historical = EventDraft::new(
            EventKind::StandingWorkUpdated,
            Author::Bot(bot),
            json!({"work": work.work, "paused": true}),
        )
        .acting(user);
        let appended = store
            .append(
                AppendRequest::new(Id::new(), "historical-pause".to_owned(), vec![historical])
                    .with_at(expiry.clock().now()),
            )
            .await
            .unwrap();
        crate::commands::apply(&state, &appended.events).unwrap();
        let mut replayed = State::default();
        store.replay(&mut replayed).await.unwrap();
        let replayed = replayed.standing_work.get(&work.work).unwrap();
        assert!(replayed.done);
        assert!(!replayed.paused);
        assert_eq!(replayed.next_due, None);
    }

    #[tokio::test]
    async fn changing_a_paused_trigger_keeps_next_due_empty() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let work = ops
            .create(
                Id::new(),
                "paused".to_owned(),
                bot,
                chat,
                user,
                "paused".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        ops.update(
            user,
            Id::new(),
            "pause".to_owned(),
            neha::record::StandingWorkUpdate {
                work: work.work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(true),
            },
        )
        .await
        .unwrap();
        let id = Id::new();
        let arguments = neha::record::StandingWorkUpdate {
            work: work.work,
            name: None,
            trigger: Some(daily("09:00")),
            prompt: None,
            paused: None,
        };
        let view = ops
            .update(user, id, "trigger".to_owned(), arguments.clone())
            .await
            .unwrap();
        assert!(view.paused);
        assert_eq!(view.next_due, None);
        let before = store.last_seq().await.unwrap();
        let retried = ops
            .update(user, id, "trigger".to_owned(), arguments)
            .await
            .unwrap();
        assert_eq!(retried, view);
        assert_eq!(store.last_seq().await.unwrap(), before);
    }

    #[tokio::test]
    async fn admission_rechecks_pause_global_membership_overlap_and_quota() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let chat_view = state.lock().unwrap().chats[&chat].clone();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let work = ops
            .create(
                Id::new(),
                "create".to_owned(),
                bot,
                chat,
                user,
                "admission".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::Ready
        ));
        state
            .lock()
            .unwrap()
            .standing_work
            .get_mut(&work.work)
            .unwrap()
            .paused = true;
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::Skip(StandingSkipReason::Paused)
        ));
        state
            .lock()
            .unwrap()
            .standing_work
            .get_mut(&work.work)
            .unwrap()
            .paused = false;
        state.lock().unwrap().standing_work_paused = true;
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::Skip(StandingSkipReason::Paused)
        ));
        state.lock().unwrap().standing_work_paused = false;
        state.lock().unwrap().chats.remove(&chat);
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::PauseAndSkip
        ));
        state.lock().unwrap().chats.insert(chat, chat_view);
        let active = run_view(work.work, bot, chat, user, RunStatus::Running);
        state.lock().unwrap().runs.insert(active.id, active);
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::Skip(StandingSkipReason::Active)
        ));
        state.lock().unwrap().runs.clear();
        let now = expiry.clock().now();
        let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        state.lock().unwrap().standing_admissions = vec![(Id::new(), admitted); 60];
        assert!(matches!(
            ops.admission(&work, true, None).await.unwrap(),
            Admission::Skip(StandingSkipReason::Throttled)
        ));
    }

    #[tokio::test]
    async fn offline_replacement_reuses_the_occupied_concurrency_slot() {
        for concurrent in [1, 3] {
            let (_directory, store) = store().await;
            let (state, user, bot, chat) = base_state();
            let computer = state.lock().unwrap().bots[&bot].computer;
            state.lock().unwrap().computers.insert(
                computer,
                crate::state::ComputerView {
                    id: computer,
                    owner: user,
                    kind: "local".to_owned(),
                    online: false,
                    workspace: "/tmp".to_owned(),
                    name: "Local".to_owned(),
                    sharing: neha::record::ComputerSharing::Exclusive,
                    space: true,
                    screen: false,
                    supports_local_viewing: false,
                    supports_local_control: false,
                    screen_viewers: None,
                    app_control: false,
                    permissions: vec![],
                    asleep: false,
                    starting: false,
                    supports_grants: true,
                    supports_full_access: true,
                    supports_cwd: true,
                    path_style: Default::default(),
                    sandboxed: None,
                },
            );
            let (events, _) = tokio::sync::broadcast::channel(64);
            let runs = crate::runs::RunQueue::new();
            let links = crate::computer_link::ComputerLinks::new();
            let expiry = Expiry::with_clock(
                Arc::new(crate::expiry::ManualClock::default()),
                Duration::from_secs(30 * 60),
            );
            let control = StandingControl::new(LimitsConfig {
                standing_work_concurrent: concurrent,
                ..LimitsConfig::default()
            });
            let ops = StandingOps {
                store: &store,
                state: &state,
                events: &events,
                runs: &runs,
                links: &links,
                expiry: &expiry,
                control: &control,
                server: None,
            };
            let work = ops
                .create(
                    Id::new(),
                    "create".to_owned(),
                    bot,
                    chat,
                    user,
                    "offline".to_owned(),
                    StandingTrigger::Schedule(StandingSchedule {
                        every_seconds: Some(300),
                        ..StandingSchedule::default()
                    }),
                    "do it".to_owned(),
                    "UTC".to_owned(),
                )
                .await
                .unwrap();
            let first = work.next_due.unwrap();
            for index in 0..3 {
                let at =
                    Timestamp::from_microseconds(first.as_microseconds() + index * 300_000_000)
                        .unwrap();
                ops.fire(work.work, at, false, Id::new(), None, None)
                    .await
                    .unwrap();
            }
            let state = state.lock().unwrap();
            let active: Vec<_> = state
                .runs
                .values()
                .filter(|run| run.standing_work == Some(work.work))
                .collect();
            assert_eq!(active.len(), 3);
            assert_eq!(
                active
                    .iter()
                    .filter(|run| run.status == RunStatus::Cancelled)
                    .count(),
                2
            );
            let latest = active
                .iter()
                .find(|run| run.status == RunStatus::Queued)
                .unwrap();
            assert_eq!(
                latest.standing_scheduled_at,
                Some(Timestamp::from_microseconds(first.as_microseconds() + 600_000_000).unwrap())
            );
        }
    }

    #[tokio::test]
    async fn the_fifty_item_limit_is_enforced_at_creation() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        for index in 0..50 {
            ops.create(
                Id::new(),
                format!("create:{index}"),
                bot,
                chat,
                user,
                format!("work {index}"),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        }
        let completed = state
            .lock()
            .unwrap()
            .standing_work
            .values()
            .next()
            .unwrap()
            .work;
        ops.update(
            user,
            Id::new(),
            "pause".to_owned(),
            neha::record::StandingWorkUpdate {
                work: completed,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(true),
            },
        )
        .await
        .unwrap();
        let paused_refusal = ops
            .create(
                Id::new(),
                "create:paused".to_owned(),
                bot,
                chat,
                user,
                "paused still counts".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await;
        assert!(paused_refusal.is_err());
        {
            let mut state = state.lock().unwrap();
            let work = state.standing_work.get_mut(&completed).unwrap();
            work.paused = false;
            work.done = true;
        }
        let accepted = ops
            .create(
                Id::new(),
                "create:50".to_owned(),
                bot,
                chat,
                user,
                "replaces a completed item".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await;
        assert!(accepted.is_ok());
        let refused = ops
            .create(
                Id::new(),
                "create:51".to_owned(),
                bot,
                chat,
                user,
                "one too many".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await;
        assert!(refused.is_err());
    }

    #[tokio::test]
    async fn concurrency_and_hourly_limits_skip_without_moving_the_due_time() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let target = ops
            .create(
                Id::new(),
                "target".to_owned(),
                bot,
                chat,
                user,
                "target".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let mut others = Vec::new();
        for index in 0..3 {
            let other = ops
                .create(
                    Id::new(),
                    format!("other:{index}"),
                    bot,
                    chat,
                    user,
                    format!("other {index}"),
                    StandingTrigger::Schedule(StandingSchedule {
                        every_seconds: Some(300),
                        ..StandingSchedule::default()
                    }),
                    "do it".to_owned(),
                    "UTC".to_owned(),
                )
                .await
                .unwrap();
            let run = run_view(other.work, bot, chat, user, RunStatus::Running);
            state.lock().unwrap().runs.insert(run.id, run);
            others.push(other.work);
        }
        let due = target.next_due.unwrap();
        let result = ops
            .fire(target.work, due, false, Id::new(), None, None)
            .await
            .unwrap();
        assert!(matches!(
            result,
            FireResult::Fired(StandingOutcome::Skipped {
                reason: StandingSkipReason::Throttled
            })
        ));
        assert_eq!(ops.view(target.work).unwrap().next_due, Some(due));

        state.lock().unwrap().runs.clear();
        state.lock().unwrap().standing_firings.clear();
        let now = expiry.clock().now();
        let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        state.lock().unwrap().standing_admissions = vec![(Id::new(), admitted); 60];
        let result = ops
            .fire(target.work, due, false, Id::new(), None, None)
            .await
            .unwrap();
        assert!(matches!(
            result,
            FireResult::Fired(StandingOutcome::Skipped {
                reason: StandingSkipReason::Throttled
            })
        ));
        assert_eq!(ops.view(target.work).unwrap().next_due, Some(due));
    }

    #[tokio::test]
    async fn a_watcher_reserves_the_last_hourly_slot_before_it_runs() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let mut work = Vec::new();
        for index in 0..2 {
            work.push(
                ops.create(
                    Id::new(),
                    format!("watch:{index}"),
                    bot,
                    chat,
                    user,
                    format!("watch {index}"),
                    StandingTrigger::Watch(neha::record::StandingWatch {
                        command: "true".to_owned(),
                        every_seconds: 300,
                    }),
                    "do it".to_owned(),
                    "UTC".to_owned(),
                )
                .await
                .unwrap(),
            );
        }
        let admitted =
            Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                .unwrap();
        state.lock().unwrap().standing_admissions = vec![(Id::new(), admitted); 59];
        let first = ops
            .fire(
                work[0].work,
                work[0].next_due.unwrap(),
                false,
                Id::new(),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(matches!(first, FireResult::Check(_)));
        let second = ops
            .fire(
                work[1].work,
                work[1].next_due.unwrap(),
                false,
                Id::new(),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(matches!(
            second,
            FireResult::Fired(StandingOutcome::Skipped {
                reason: StandingSkipReason::Throttled
            })
        ));
        assert_eq!(
            state
                .lock()
                .unwrap()
                .runs
                .values()
                .filter(|run| run.quiet)
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_changed_check_uses_the_sixtieth_slot_and_throttling_keeps_its_baseline() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let work = ops
            .create(
                Id::new(),
                "watch".to_owned(),
                bot,
                chat,
                user,
                "watch".to_owned(),
                StandingTrigger::Watch(neha::record::StandingWatch {
                    command: "check".to_owned(),
                    every_seconds: 300,
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let due = work.next_due.unwrap();
        let previous_at =
            Timestamp::from_microseconds(due.as_microseconds() - 300_000_000).unwrap();
        let previous = quiet_shell_run(work.work, bot, chat, user, previous_at, 1, "old");
        let current = quiet_shell_run(work.work, bot, chat, user, due, 2, "new");
        {
            let mut state = state.lock().unwrap();
            state.runs.insert(previous.id, previous.clone());
            state.runs.insert(current.id, current.clone());
            state.standing_firings.insert(
                work.work,
                vec![firing(
                    work.work,
                    previous_at,
                    StandingOutcome::Checked { run: previous.id },
                    1,
                )],
            );
            let now = expiry.clock().now();
            let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
            let mut admissions = vec![(Id::new(), admitted); 58];
            admissions.push((previous.id, admitted));
            admissions.push((current.id, admitted));
            state.standing_admissions = admissions;
        }
        ops.complete_check(current.id).await.unwrap();
        assert!(state.lock().unwrap().standing_history(work.work, 20).iter().any(|firing| {
            matches!(firing.outcome, StandingOutcome::Started { check: Some(check), .. } if check == current.id)
        }));
        let baseline = ops.view(work.work).unwrap().fingerprint;

        let throttled_at =
            Timestamp::from_microseconds(due.as_microseconds() + 300_000_000).unwrap();
        let throttled = quiet_shell_run(work.work, bot, chat, user, throttled_at, 3, "newer");
        {
            let mut state = state.lock().unwrap();
            state.runs.retain(|_, run| run.quiet);
            state.runs.insert(throttled.id, throttled.clone());
            let admitted =
                Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                    .unwrap();
            state.standing_admissions.push((throttled.id, admitted));
            state.standing_admissions.push((Id::new(), admitted));
        }
        ops.complete_check(throttled.id).await.unwrap();
        assert!(
            state
                .lock()
                .unwrap()
                .standing_history(work.work, 20)
                .iter()
                .any(|firing| {
                    matches!(
                        firing.outcome,
                        StandingOutcome::Skipped {
                            reason: StandingSkipReason::Throttled
                        }
                    )
                })
        );
        assert_eq!(ops.view(work.work).unwrap().fingerprint, baseline);

        let retry_at = Timestamp::from_microseconds(due.as_microseconds() + 600_000_000).unwrap();
        let retry = quiet_shell_run(work.work, bot, chat, user, retry_at, 4, "newer");
        {
            let mut state = state.lock().unwrap();
            state.runs.insert(retry.id, retry.clone());
            state.standing_admissions.pop();
            state.standing_admissions.pop();
            state.standing_admissions.pop();
            let admitted =
                Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                    .unwrap();
            state.standing_admissions.push((retry.id, admitted));
        }
        ops.complete_check(retry.id).await.unwrap();
        assert!(state.lock().unwrap().standing_history(work.work, 20).iter().any(|firing| {
            matches!(firing.outcome, StandingOutcome::Started { check: Some(check), .. } if check == retry.id)
        }));
    }

    #[tokio::test]
    async fn five_failed_started_runs_auto_pause_and_explain_once() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::runs::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::expiry::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
        };
        let work = ops
            .create(
                Id::new(),
                "create".to_owned(),
                bot,
                chat,
                user,
                "failures".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let mut history = Vec::new();
        let mut runs = Vec::new();
        for index in 0..5 {
            let run = run_view(work.work, bot, chat, user, RunStatus::Failed);
            state.lock().unwrap().runs.insert(run.id, run.clone());
            history.push(firing(
                work.work,
                Timestamp::from_microseconds(index).unwrap(),
                StandingOutcome::Started {
                    run: run.id,
                    check: None,
                },
                index + 1,
            ));
            runs.push(run);
        }
        state
            .lock()
            .unwrap()
            .standing_firings
            .insert(work.work, history);
        for run in runs {
            let event = Event {
                seq: Seq::from_i64(100).unwrap(),
                kind: EventKind::RunFinished,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(user),
                command: None,
                data: json!({"run": run.id, "status": RunStatus::Failed, "error": "failed"}),
            };
            crate::store::Projection::apply(&mut *state.lock().unwrap(), &event).unwrap();
        }
        ops.maybe_auto_pause(work.work).await.unwrap();
        assert!(ops.view(work.work).unwrap().paused);
        assert_eq!(ops.view(work.work).unwrap().failures, 5);
        assert_eq!(state.lock().unwrap().messages.len(), 1);
        ops.maybe_auto_pause(work.work).await.unwrap();
        assert_eq!(state.lock().unwrap().messages.len(), 1);

        ops.update(
            user,
            Id::new(),
            "resume".to_owned(),
            neha::record::StandingWorkUpdate {
                work: work.work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(false),
            },
        )
        .await
        .unwrap();
        let mut second_history = state.lock().unwrap().standing_history(work.work, 20);
        second_history.reverse();
        let mut second_runs = Vec::new();
        for index in 0..5 {
            let run = run_view(work.work, bot, chat, user, RunStatus::Failed);
            state.lock().unwrap().runs.insert(run.id, run.clone());
            second_history.push(firing(
                work.work,
                Timestamp::from_microseconds(100 + index).unwrap(),
                StandingOutcome::Started {
                    run: run.id,
                    check: None,
                },
                200 + index,
            ));
            second_runs.push(run);
        }
        state
            .lock()
            .unwrap()
            .standing_firings
            .insert(work.work, second_history);
        for run in second_runs {
            let event = Event {
                seq: Seq::from_i64(300).unwrap(),
                kind: EventKind::RunFinished,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(user),
                command: None,
                data: json!({"run": run.id, "status": RunStatus::Failed, "error": "failed again"}),
            };
            crate::store::Projection::apply(&mut *state.lock().unwrap(), &event).unwrap();
        }
        ops.maybe_auto_pause(work.work).await.unwrap();
        assert_eq!(state.lock().unwrap().messages.len(), 2);
        let events = store.events_from(Seq::ZERO, 1_000).await.unwrap().events;
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == EventKind::StandingWorkAutoPaused)
                .count(),
            2
        );
    }

    #[test]
    fn the_stale_cutoff_includes_exactly_twenty_four_hours() {
        let start = at("2025-01-01T00:00:00Z");
        assert!(!is_stale(at("2025-01-01T23:59:59Z"), start));
        assert!(is_stale(at("2025-01-02T00:00:00Z"), start));
        assert!(is_stale(at("2025-01-02T00:00:01Z"), start));
    }

    #[test]
    fn a_one_time_due_is_not_lost_when_it_has_no_successor() {
        let at = at("2025-01-01T00:00:00Z");
        let trigger = StandingTrigger::Schedule(StandingSchedule {
            at: Some(at),
            ..StandingSchedule::default()
        });
        let view = work(trigger, Some(at));
        let state = State::default();
        assert_eq!(latest_due(&state, &view, at), Some(at));
    }

    #[test]
    fn latest_only_catchup_skips_handled_occurrences_and_throttling_rearms() {
        let trigger = StandingTrigger::Schedule(StandingSchedule {
            every_seconds: Some(300),
            ..StandingSchedule::default()
        });
        let first = at("2025-01-01T00:00:00Z");
        let second = at("2025-01-01T00:05:00Z");
        let third = at("2025-01-01T00:10:00Z");
        let mut view = work(trigger, Some(first));
        let mut state = State::default();
        state.standing_work.insert(view.work, view.clone());
        assert_eq!(latest_due(&state, &view, third), Some(third));

        state.standing_firings.insert(
            view.work,
            vec![
                StandingWorkFireView {
                    scheduled_at: first,
                    fired_at: first,
                    outcome: StandingOutcome::Skipped {
                        reason: StandingSkipReason::Throttled,
                    },
                    run_status: None,
                    run_error: None,
                },
                StandingWorkFireView {
                    scheduled_at: second,
                    fired_at: second,
                    outcome: StandingOutcome::Skipped {
                        reason: StandingSkipReason::Throttled,
                    },
                    run_status: None,
                    run_error: None,
                },
            ],
        );
        view.next_due = Some(first);
        assert_eq!(latest_due(&state, &view, third), Some(third));
        assert_eq!(next_unhandled(&state, &view), Some(third));
    }
}
