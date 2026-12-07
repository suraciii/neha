//! Record-driven Automation scheduling, limits, and Watcher checks.
//!
//! One injected clock owns every deadline. The projection derives `next_due`;
//! this module only watches those instants, writes idempotent firings, and wakes
//! the existing per-Bot run queue. Startup scans the same projection, so a
//! restart catches up latest-only and expires work that never left its queue.

use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{
    Author, AutomationAdded, AutomationFingerprint, AutomationFired, AutomationOutcome,
    AutomationRemoved, AutomationSchedule, AutomationSkipReason, AutomationTrigger,
    AutomationUpdate, Event, EventDraft, EventKind, RunFinished, RunOrigin, RunQueued,
    parse_automation_time,
};
use neha::time::{Timestamp, time_zone};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::commands::apply;
use crate::config::LimitsConfig;
use crate::expiry::Expiry;
use crate::server::{ApiError, FanoutRouter, SpaceServer};
use crate::state::{AutomationView, RunStatus, State};
#[cfg(any(test, feature = "test-support"))]
use crate::store::Store;
use crate::store::{AppendRequest, AppendResult, ProjectedStore, StoreError};

/// The append seam Automation Operations use in production and focused tests.
pub(crate) trait AutomationAppend: Send + Sync {
    /// Appends and reports whether the store already applied and published it.
    fn append_for_automation(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>>;
}

#[cfg(any(test, feature = "test-support"))]
impl AutomationAppend for Store {
    fn append_for_automation(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        Box::pin(async move { Ok((self.append(request).await?, false)) })
    }
}

impl AutomationAppend for ProjectedStore {
    fn append_for_automation(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        Box::pin(async move { Ok((self.append(request).await?, true)) })
    }
}

impl AutomationAppend for Arc<ProjectedStore> {
    fn append_for_automation(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        self.as_ref().append_for_automation(request)
    }
}

/// The Automation limits and the lock that serializes every firing decision.
pub(crate) struct AutomationControl {
    /// The configured numerical limits.
    pub limits: LimitsConfig,
    /// Serializes create, update, remove, Run now, and scheduler decisions.
    pub lock: tokio::sync::Mutex<()>,
    /// The live WebSocket queues this control publishes to.
    fanout: Arc<FanoutRouter>,
}

impl AutomationControl {
    /// Builds the control from a Space's limits.
    #[cfg(test)]
    pub(crate) fn new(limits: LimitsConfig) -> Self {
        Self::with_fanout(limits, Arc::new(FanoutRouter::default()))
    }

    /// Builds the control with the Space's shared fanout router.
    pub(crate) fn with_fanout(limits: LimitsConfig, fanout: Arc<FanoutRouter>) -> Self {
        Self {
            limits,
            lock: tokio::sync::Mutex::new(()),
            fanout,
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

/// The record seams Automation operations share.
pub(crate) struct AutomationOps<'a> {
    /// The append-only record.
    pub store: &'a dyn AutomationAppend,
    /// The projection.
    pub state: crate::state::StateRef<'a>,
    /// The live event stream.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// The run queue whose Bot gates serialize a stale end with a start.
    pub runs: &'a crate::runs::RunQueue,
    /// The live Computer channels, used to distinguish offline from a busy Bot.
    pub links: &'a crate::computer_link::ComputerLinks,
    /// The injected clock.
    pub expiry: &'a Expiry,
    /// Limits and decision lock.
    pub control: &'a AutomationControl,
    /// The Space whose delegated Account status gates Firing.
    pub server: Option<&'a SpaceServer>,
}

impl<'a> AutomationOps<'a> {
    /// Creates an Automation for the acting User.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        command: Id,
        fingerprint: String,
        bot: Id,
        conversation: Id,
        creator: Id,
        name: String,
        trigger: AutomationTrigger,
        prompt: String,
        time_zone: String,
    ) -> Result<AutomationView, ApiError> {
        let _decision = self.control.lock.lock().await;
        let data = AutomationAdded {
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
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .automation
            .values()
            .filter(|work| work.bot == bot && !work.done)
            .count();
        if count >= self.control.limits.automation_per_bot as usize {
            return Err(ApiError::invalid_argument(format!(
                "a Bot holds at most {} Automations",
                self.control.limits.automation_per_bot
            )));
        }
        let draft = EventDraft::new(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            serde_json::to_value(&data).map_err(crate::commands::json_error)?,
        )
        .acting(creator);
        draft.validate().map_err(invalid_event)?;
        let next_due = match &data.trigger {
            AutomationTrigger::Schedule(schedule) => match schedule.at {
                Some(at) => Some(at),
                None => crate::automation::next_due(
                    &data.trigger,
                    self.expiry.clock().now(),
                    &data.time_zone,
                ),
            },
            AutomationTrigger::Watch(_) => crate::automation::next_due(
                &data.trigger,
                self.expiry.clock().now(),
                &data.time_zone,
            ),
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

    /// Changes Automation after the entry point checked permission.
    pub async fn update(
        &self,
        account: Id,
        command: Id,
        fingerprint: String,
        data: AutomationUpdate,
    ) -> Result<AutomationView, ApiError> {
        let _decision = self.control.lock.lock().await;
        let work = self.manageable(account, data.work)?;
        if work.done {
            return Err(ApiError::invalid_argument(
                "a completed one-time Automation cannot be paused or changed",
            ));
        }
        let draft = EventDraft::new(
            EventKind::AutomationUpdated,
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

    /// Removes Automation after the entry point checked permission.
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
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .automation_active_runs(work)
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
                        "text": "I did not run this Automation because it was removed before the run started.",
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
                        "error": "Automation was removed before the run started",
                    }),
                )
                .acting(run.acting),
            );
        }
        drafts.push(
            EventDraft::new(
                EventKind::AutomationRemoved,
                Author::Bot(view.bot),
                serde_json::to_value(&AutomationRemoved { work })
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
    pub fn view(&self, work: Id) -> Result<AutomationView, ApiError> {
        self.state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .automation
            .get(&work)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Automation"))
    }

    /// Checks the creator-or-Bot-owner permission shared by mutations.
    pub fn manageable(&self, account: Id, work: Id) -> Result<AutomationView, ApiError> {
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .automation
            .get(&work)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Automation"))?;
        let owner = state.bots.get(&view.bot).map(|bot| bot.owner);
        if view.creator != account && owner != Some(account) {
            return Err(ApiError::forbidden(
                "only the Automation's creator or the Bot owner may change it",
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
        let (appended, applied) = self
            .store
            .append_for_automation(request)
            .await
            .map_err(crate::commands::store_error)?;
        if !applied {
            if !appended.existing {
                apply(self.state, &appended.events)?;
            }
            crate::server::fanout::publish(
                self.events,
                self.state,
                &self.control.fanout,
                &appended.events,
            );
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
        let fingerprint = fingerprint.unwrap_or_else(|| format!("automation-fire:{command}"));
        let (work, existing_check) = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let work = state
                .automation
                .get(&work_id)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Automation"))?;
            let existing_check = state
                .runs
                .values()
                .find(|run| {
                    run.quiet
                        && run.automation == Some(work_id)
                        && run.automation_scheduled_at == Some(scheduled_at)
                })
                .cloned();
            (work, existing_check)
        };
        if work.done {
            return Err(ApiError::invalid_argument(
                "the Automation already finished",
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
                .read()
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
                            AutomationSkipReason::AccountDisabled,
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
                    AutomationSkipReason::Stale,
                    command,
                    fingerprint.clone(),
                    result_user,
                )
                .await;
        }
        let bot_online = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if let Some(server) = self.server {
                server.runtime.lock().is_ok_and(|runtime| {
                    crate::runs::bot_computer_online(&state, self.links, &runtime, work.bot)
                })
            } else {
                crate::runs::bot_computer_online(
                    &state,
                    self.links,
                    &crate::state::runtime::RuntimeEphemeralState::default(),
                    work.bot,
                )
            }
        };
        let superseded = if manual {
            None
        } else {
            self.state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?
                .automation_active_runs(work_id)
                .into_iter()
                .find(|run| {
                    run.status == RunStatus::Queued
                        && run
                            .automation_scheduled_at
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
        if matches!(work.trigger, AutomationTrigger::Watch(_)) {
            let run = automation_check_run_id(work_id, scheduled_at);
            let queue_command = if manual {
                command
            } else {
                check_command(work_id, scheduled_at)
            };
            let queue_fingerprint = if manual {
                fingerprint
            } else {
                format!("automation-check:{queue_command}")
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
        let run = automation_run_id(work_id, scheduled_at, false);
        let mut drafts =
            vec![self.queued_draft(&work, run, scheduled_at, manual, false, command)?];
        drafts.push(self.fired_draft(
            &work,
            scheduled_at,
            manual,
            AutomationOutcome::Started { run, check: None },
        )?);
        let outcome = AutomationOutcome::Started { run, check: None };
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
            .read()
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
                "error": "superseded by a newer Automation occurrence",
            }),
        )
        .acting(run.acting);
        self.append(
            Id::from_deterministic(0, &[b"automation-supersede", run.id.as_uuid().as_bytes()]),
            format!("automation-supersede:{}", run.id),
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
        reason: AutomationSkipReason,
        command: Id,
        fingerprint: String,
        result_user: Option<Id>,
    ) -> Result<FireResult, ApiError> {
        let work = self.view(work_id)?;
        let outcome = AutomationOutcome::Skipped { reason };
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
        work: &AutomationView,
        check_active: bool,
        excluded: Option<Id>,
    ) -> Result<Admission, ApiError> {
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.automation_paused
            || state
                .automation
                .get(&work.work)
                .is_some_and(|current| current.paused)
        {
            return Ok(Admission::Skip(AutomationSkipReason::Paused));
        }
        if let Some(chat) = state.owned_chat(work.conversation, work.creator)
            && chat.bot == work.bot
            && state.can_use_bot(work.bot, work.creator).is_none()
        {
            return Ok(Admission::Skip(AutomationSkipReason::BotUnavailable));
        }
        if !state.can_act_in_conversation(work.conversation, work.bot, work.creator) {
            return Ok(Admission::PauseAndSkip);
        }
        if check_active && !state.automation_active_runs(work.work).is_empty() {
            return Ok(Admission::Skip(AutomationSkipReason::Active));
        }
        if state.automation_active_count() >= self.control.limits.automation_concurrent as usize
            || state.automation_admitted_in_hour_excluding(self.expiry.clock().now(), excluded)
                >= self.control.limits.automation_per_hour as usize
        {
            return Ok(Admission::Skip(AutomationSkipReason::Throttled));
        }
        Ok(Admission::Ready)
    }

    /// Records an admission refusal without changing a valid baseline.
    #[allow(clippy::too_many_arguments)]
    async fn skip_admission(
        &self,
        work: &AutomationView,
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
            Admission::PauseAndSkip => (AutomationSkipReason::Paused, true),
        };
        if pause {
            let outcome = AutomationOutcome::Skipped { reason };
            let drafts = vec![
                EventDraft::new(
                    EventKind::AutomationUpdated,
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
    fn fingerprint_draft(&self, work: &AutomationView, digest: String) -> EventDraft {
        EventDraft::new(
            EventKind::AutomationFingerprint,
            Author::Bot(work.bot),
            serde_json::to_value(&AutomationFingerprint {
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
        work: &AutomationView,
        scheduled_at: Timestamp,
        manual: bool,
        outcome: AutomationOutcome,
    ) -> Result<EventDraft, ApiError> {
        Ok(EventDraft::new(
            EventKind::AutomationFired,
            Author::Bot(work.bot),
            serde_json::to_value(&AutomationFired {
                work: work.work,
                scheduled_at,
                manual,
                outcome,
            })
            .map_err(crate::commands::json_error)?,
        )
        .acting(work.creator))
    }

    /// Builds a quiet check or normal Automation run.
    #[allow(clippy::too_many_arguments)]
    fn queued_draft(
        &self,
        work: &AutomationView,
        run: Id,
        scheduled_at: Timestamp,
        manual: bool,
        quiet: bool,
        command: Id,
    ) -> Result<EventDraft, ApiError> {
        let instruction = automation_instruction(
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
            message: automation_run_id(work.work, scheduled_at, true),
            settles_command: false,
            allow_silent: quiet,
            origin: RunOrigin::Automation,
            automation: Some(work.work),
            quiet,
            automation_command: if quiet {
                match &work.trigger {
                    AutomationTrigger::Watch(watch) => Some(watch.command.clone()),
                    AutomationTrigger::Schedule(_) => None,
                }
            } else {
                None
            },
            automation_interval: if quiet {
                match &work.trigger {
                    AutomationTrigger::Watch(watch) => Some(watch.every_seconds),
                    AutomationTrigger::Schedule(_) => None,
                }
            } else {
                None
            },
            automation_generation: quiet.then_some(work.trigger_generation),
            automation_scheduled_at: Some(scheduled_at),
            automation_manual: manual,
            automation_instruction: Some(instruction),
            session_time_zone: Some(work.time_zone.clone()),
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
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
    ) -> Result<AutomationOutcome, ApiError> {
        self.state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .automation_firings
            .get(&work)
            .and_then(|history| {
                history
                    .iter()
                    .find(|firing| firing.scheduled_at == scheduled_at)
                    .map(|firing| firing.outcome.clone())
            })
            .ok_or_else(|| ApiError::internal("the Automation firing vanished"))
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
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let run = state
                .runs
                .get(&check)
                .cloned()
                .ok_or_else(|| ApiError::internal("the Automation check is gone"))?;
            let work_id = run
                .automation
                .ok_or_else(|| ApiError::internal("the check has no Automation"))?;
            let scheduled_at = run
                .automation_scheduled_at
                .ok_or_else(|| ApiError::internal("the check has no scheduled time"))?;
            if state.automation_fired(work_id, scheduled_at) {
                return Ok(());
            }
            if !state.automation.contains_key(&work_id) {
                return Ok(());
            }
            let current = state.automation_run_shell(check).cloned();
            let previous = state
                .runs
                .values()
                .filter(|other| {
                    other.id != check
                        && other.quiet
                        && other.automation == Some(work_id)
                        && other.automation_command == run.automation_command
                        && other.automation_interval == run.automation_interval
                        && other.automation_generation == run.automation_generation
                        && matches!(other.status, RunStatus::Succeeded | RunStatus::Failed)
                        && state.automation_run_shell(other.id).is_some()
                        && state.automation_check_is_baseline(work_id, other.id)
                })
                .filter(|other| {
                    other.automation_scheduled_at < Some(scheduled_at)
                        || (other.automation_scheduled_at == Some(scheduled_at)
                            && other.seq < run.seq)
                })
                .max_by_key(|other| other.automation_scheduled_at)
                .and_then(|other| state.automation_run_shell(other.id))
                .cloned();
            (
                work_id,
                run.bot,
                scheduled_at,
                run.automation_manual,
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
                .read()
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
                        AutomationSkipReason::AccountDisabled,
                        fire_command(work_id, scheduled_at),
                        format!("automation-fire:{work_id}:{scheduled_at}"),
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
                format!("automation-fire:{work_id}:{scheduled_at}"),
                vec![self.fired_draft(
                    &work,
                    scheduled_at,
                    manual,
                    AutomationOutcome::Checked { run: check },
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
                format!("automation-fire:{work_id}:{scheduled_at}"),
                vec![
                    fingerprint,
                    self.fired_draft(
                        &work,
                        scheduled_at,
                        manual,
                        AutomationOutcome::Checked { run: check },
                    )?,
                ],
            )
            .await?;
            return Ok(());
        }
        let Some(before) = previous else {
            self.append(
                fire_command(work_id, scheduled_at),
                format!("automation-fire:{work_id}:{scheduled_at}"),
                vec![
                    fingerprint,
                    self.fired_draft(
                        &work,
                        scheduled_at,
                        manual,
                        AutomationOutcome::Checked { run: check },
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
                format!("automation-fire:{work_id}:{scheduled_at}"),
                None,
                admission,
            )
            .await?;
            return Ok(());
        }
        #[cfg(any(test, feature = "test-support"))]
        check_handoff_pause(check).await;
        let run = automation_run_id(work_id, scheduled_at, false);
        let drafts = vec![
            self.queued_draft_with_instruction(
                &work,
                run,
                scheduled_at,
                manual,
                automation_instruction(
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
                AutomationOutcome::Started {
                    run,
                    check: Some(check),
                },
            )?,
        ];
        self.append(
            fire_command(work_id, scheduled_at),
            format!("automation-fire:{work_id}:{scheduled_at}"),
            drafts,
        )
        .await
    }

    /// Builds a normal run whose instruction carries the Watcher diff.
    fn queued_draft_with_instruction(
        &self,
        work: &AutomationView,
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
            message: automation_run_id(work.work, scheduled_at, true),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::Automation,
            automation: Some(work.work),
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: Some(scheduled_at),
            automation_manual: manual,
            automation_instruction: Some(instruction),
            session_time_zone: Some(work.time_zone.clone()),
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
        };
        Ok(EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(work.bot),
            serde_json::to_value(data).map_err(crate::commands::json_error)?,
        )
        .acting(work.creator))
    }

    /// Ends queued Automation that never started within 24 hours.
    pub async fn scan_stale(&self) -> Result<(), ApiError> {
        let now = self.expiry.clock().now();
        let stale: Vec<(Id, Id, Id, Option<Timestamp>, bool)> = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .runs
                .values()
                .filter(|run| {
                    run.origin == RunOrigin::Automation
                        && run.status == RunStatus::Queued
                        && run.started.is_none()
                        && run
                            .automation_scheduled_at
                            .is_some_and(|at| is_stale(now, at))
                })
                .filter_map(|run| {
                    let work = state.automation.get(&run.automation?)?;
                    Some((
                        run.id,
                        run.bot,
                        work.work,
                        run.automation_scheduled_at,
                        run.automation_manual,
                    ))
                })
                .collect()
        };
        for (run, bot, work_id, scheduled_at, manual) in stale {
            let _gate = self.runs.gate(bot).await;
            // A start may have won while this scan waited for the Bot gate.
            if !self
                .state
                .read()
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
                    AutomationOutcome::Skipped {
                        reason: AutomationSkipReason::Stale,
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
                        "text": "I did not run this Automation because its Computer was offline for more than 24 hours.",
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
                Id::from_deterministic(0, &[b"automation-stale", run.as_uuid().as_bytes()]),
                format!("automation-stale:{run}"),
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
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let Some(work) = state.automation.get(&work_id).cloned() else {
                return Ok(());
            };
            work
        };
        if work.paused || work.failures < self.control.limits.automation_auto_pause_failures {
            return Ok(());
        }
        let message = Id::new();
        let drafts = vec![
            EventDraft::new(
                EventKind::AutomationAutoPaused,
                Author::Bot(work.bot),
                serde_json::to_value(&neha::record::AutomationAutoPaused {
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
                    "text": format!("I paused the Automation \"{}\" after {} consecutive failed runs. Resume it when you want me to try again.", work.name, work.failures),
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
                    b"automation-auto-pause",
                    work_id.as_uuid().as_bytes(),
                    failed_run.as_uuid().as_bytes(),
                ],
            ),
            format!("automation-auto-pause:{work_id}:{failed_run}"),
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
    Fired(AutomationOutcome),
    /// A quiet check is queued or already exists.
    Check(Id),
}

/// The shared decision made before an Automation run is queued.
#[derive(Debug)]
enum Admission {
    /// The occurrence may proceed.
    Ready,
    /// The occurrence is skipped for the named reason.
    Skip(AutomationSkipReason),
    /// Membership was revoked; persist a pause with the skipped firing.
    PauseAndSkip,
}

fn invalid_event(error: neha::record::EventDataError) -> ApiError {
    ApiError::invalid_argument(error.to_string())
}

fn state_has_firing(
    state: crate::state::StateRef<'_>,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<bool, ApiError> {
    Ok(state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .automation_fired(work, scheduled_at))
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
    automation_command_id(b"automation-fire", work, at)
}

fn check_command(work: Id, at: Timestamp) -> Id {
    automation_command_id(b"automation-check", work, at)
}

fn command_for_check(check: Id) -> Id {
    Id::from_deterministic(0, &[b"automation-check-work", check.as_uuid().as_bytes()])
}

fn automation_run_id(work: Id, at: Timestamp, message: bool) -> Id {
    automation_command_id(
        if message {
            b"automation-message"
        } else {
            b"automation-run"
        },
        work,
        at,
    )
}

fn automation_check_run_id(work: Id, at: Timestamp) -> Id {
    automation_command_id(b"automation-check-run", work, at)
}

fn automation_command_id(domain: &[u8], work: Id, at: Timestamp) -> Id {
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
fn automation_instruction(
    work: &AutomationView,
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
            "Automation Watcher check for {}. Original scheduled time: {}. Check time: {}. Run the configured command once and do not start any other work.",
            work.name, scheduled_at, now
        );
    }
    let mut text = format!(
        "Automation {} was triggered. Original scheduled time: {}. Current time: {}. Work on this without asking for attendance; requests expire under the unattended policy.\n\nAutomation instruction:\n{}",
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
    trigger: &AutomationTrigger,
    after: Timestamp,
    time_zone_name: &str,
) -> Option<Timestamp> {
    let zone = time_zone(time_zone_name)?;
    let seconds = match trigger {
        AutomationTrigger::Watch(watch) => Some(watch.every_seconds),
        AutomationTrigger::Schedule(AutomationSchedule {
            every_seconds: Some(seconds),
            ..
        }) => Some(*seconds),
        _ => None,
    };
    if let Some(seconds) = seconds {
        let micros = i64::try_from(seconds.checked_mul(1_000_000)?).ok()?;
        return Timestamp::from_microseconds(after.as_microseconds().checked_add(micros)?);
    }
    let AutomationTrigger::Schedule(schedule) = trigger else {
        return None;
    };
    if let Some(at) = schedule.at {
        return (at > after).then_some(at);
    }
    let (hour, minute, month_day) = if let Some(daily) = &schedule.daily {
        let (hour, minute) = parse_automation_time(&daily.time)?;
        (hour, minute, None)
    } else if let Some(weekly) = &schedule.weekly {
        let (hour, minute) = parse_automation_time(&weekly.time)?;
        return weekly
            .weekdays
            .iter()
            .filter_map(|day| {
                let weekday = match day {
                    neha::record::AutomationWeekday::Mon => 1,
                    neha::record::AutomationWeekday::Tue => 2,
                    neha::record::AutomationWeekday::Wed => 3,
                    neha::record::AutomationWeekday::Thu => 4,
                    neha::record::AutomationWeekday::Fri => 5,
                    neha::record::AutomationWeekday::Sat => 6,
                    neha::record::AutomationWeekday::Sun => 7,
                };
                neha::time::next_local_time(after, zone.clone(), Some(weekday), None, hour, minute)
            })
            .min();
    } else if let Some(monthly) = &schedule.monthly {
        let (hour, minute) = parse_automation_time(&monthly.time)?;
        (hour, minute, Some(monthly.day))
    } else {
        return None;
    };
    neha::time::next_local_time(after, zone, None, month_day, hour, minute)
}

/// The latest unhandled due instant at or before `now`.
pub(crate) fn latest_due(
    state: &State,
    work: &AutomationView,
    now: Timestamp,
) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    let mut latest = None;
    for _ in 0..200_000 {
        if cursor > now {
            break;
        }
        if !state.automation_fired(work.work, cursor)
            && !state.automation_check_exists(work.work, cursor)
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
pub(crate) fn next_unhandled(state: &State, work: &AutomationView) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    for _ in 0..200_000 {
        if !state.automation_fired(work.work, cursor)
            && !state.automation_check_exists(work.work, cursor)
        {
            return Some(cursor);
        }
        cursor = next_due(&work.trigger, cursor, &work.time_zone)?;
    }
    None
}

pub(crate) const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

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
    if server.is_closed() {
        return Ok(tokio::spawn(async {}));
    }
    let mut events = server.events.subscribe();
    let mut stopping = server.subscribe_stopping();
    {
        let _decision = server.automation.lock.lock().await;
        let ops = server.automation_ops();
        ops.scan_stale().await.map_err(|error| error.to_string())?;
        tick(&server, &ops)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(tokio::spawn(async move {
        let mut backoff = Duration::ZERO;
        loop {
            if server.is_closed() {
                return;
            }
            let now = server.expiry.clock().now();
            let next = next_wake(&server, now);
            let clock = server.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                result = events.recv() => match result {
                    Ok(event) => {
                        if server.is_closed() {
                            return;
                        }
                        if let Err(error) = on_event(&server, &event).await {
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::automation", event = "automation.failed", error_message = %error, "cannot process Automation");
                            let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                            server.expiry.clock().sleep_until(retry).await;
                        } else {
                            backoff = Duration::ZERO;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _decision = server.automation.lock.lock().await;
                        if let Err(error) = tick(&server, &server.automation_ops()).await {
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::automation", event = "automation.failed", error_message = %error, "cannot scan Automation");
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
                    if server.is_closed() {
                        return;
                    }
                    let _decision = server.automation.lock.lock().await;
                    if server.is_closed() {
                        return;
                    }
                    if let Err(error) = tick(&server, &server.automation_ops()).await {
                        backoff = next_backoff(backoff);
                        tracing::warn!(target: "neha::automation", event = "automation.failed", error_message = %error, "cannot fire Automation");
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
    let _decision = server.automation.lock.lock().await;
    if server.is_closed() {
        return Ok(());
    }
    let ops = server.automation_ops();
    if event.kind == EventKind::RunFinished {
        let finished: RunFinished =
            serde_json::from_value(event.data.clone()).map_err(|error| error.to_string())?;
        let run = server
            .state
            .read()
            .map_err(|_| "state lock".to_owned())?
            .runs
            .get(&finished.run)
            .cloned();
        if let Some(run) = run
            && let Some(work) = run.automation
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

async fn tick(server: &Arc<SpaceServer>, ops: &AutomationOps<'_>) -> Result<(), String> {
    if server.is_closed() {
        return Ok(());
    }
    ops.scan_stale().await.map_err(|error| error.to_string())?;
    let work_ids: Vec<Id> = server
        .state
        .read()
        .map_err(|_| "state lock".to_owned())?
        .automation
        .keys()
        .copied()
        .collect();
    for work in work_ids {
        if server.is_closed() {
            return Ok(());
        }
        ops.maybe_auto_pause(work)
            .await
            .map_err(|error| error.to_string())?;
    }
    let now = server.expiry.clock().now();
    let due: Vec<(Id, Timestamp)> = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        state
            .automation
            .values()
            .filter(|work| !work.paused && !work.done)
            .filter_map(|work| latest_due(&state, work, now).map(|at| (work.work, at)))
            .collect()
    };
    for (work, at) in due {
        if server.is_closed() {
            return Ok(());
        }
        let command = fire_command(work, at);
        ops.fire(work, at, false, command, None, None)
            .await
            .map_err(|error| error.to_string())?;
    }
    // A crash may have committed a quiet run's end without its firing. Rebuild
    // the outcome from the recorded Action rather than executing the command again.
    let checks: Vec<Id> = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        state
            .runs
            .values()
            .filter(|run| {
                run.quiet
                    && matches!(
                        run.status,
                        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
                    )
                    && run.automation.is_some_and(|work| {
                        run.automation_scheduled_at
                            .is_some_and(|at| !state.automation_fired(work, at))
                    })
            })
            .map(|run| run.id)
            .collect()
    };
    for check in checks {
        if server.is_closed() {
            return Ok(());
        }
        ops.complete_check(check)
            .await
            .map_err(|error| error.to_string())?;
    }
    wake_automation_bots(server);
    Ok(())
}

fn wake_automation_bots(server: &Arc<SpaceServer>) {
    let bots: Vec<Id> = server
        .state
        .read()
        .ok()
        .map(|state| {
            let mut bots: Vec<Id> = state
                .runs
                .values()
                .filter(|run| {
                    run.origin == RunOrigin::Automation && run.status == RunStatus::Queued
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
    let state = server.state.read().ok()?;
    let mut next = state
        .automation
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled(&state, work))
        .min();
    for run in state.runs.values() {
        if run.origin == RunOrigin::Automation
            && run.status == RunStatus::Queued
            && run.started.is_none()
            && let Some(at) = run.automation_scheduled_at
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

/// Returns the earliest durable wakeup represented by one projection.
#[cfg(any(feature = "postgres", test))]
pub(crate) fn next_wakeup_at(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = state
        .automation
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled(state, work))
        .min();
    for run in state.runs.values() {
        if run.origin == RunOrigin::Automation
            && run.status == RunStatus::Queued
            && run.started.is_none()
            && let Some(at) = run.automation_scheduled_at
        {
            let stale =
                Timestamp::from_microseconds(at.as_microseconds().saturating_add(STALE_MICROS))
                    .unwrap_or(Timestamp::UNIX_EPOCH);
            if stale > now {
                next = Some(next.map_or(stale, |current| current.min(stale)));
            }
        }
    }
    for (at, _) in crate::expiry::pending_expiries(state) {
        next = Some(next.map_or(at, |current| current.min(at)));
    }
    next
}

/// Returns the cold-migration wakeup, including stale queued Automation Runs.
///
/// Runtime scanning has a separate stale-run recovery path. An offline
/// migration has no live scanner, so an already-stale queued Automation Run must
/// become due immediately instead of disappearing from the wakeup table.
#[cfg(feature = "postgres")]
pub(crate) fn next_wakeup_at_including_overdue(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = next_wakeup_at(state, now);
    let mut overdue = false;
    for run in state.runs.values() {
        if run.origin == RunOrigin::Automation
            && run.status == RunStatus::Queued
            && run.started.is_none()
            && let Some(at) = run.automation_scheduled_at
        {
            let stale =
                Timestamp::from_microseconds(at.as_microseconds().saturating_add(STALE_MICROS))
                    .unwrap_or(Timestamp::UNIX_EPOCH);
            overdue |= stale <= now;
            next = Some(next.map_or(stale, |current| current.min(stale)));
        }
    }
    if overdue {
        Some(next.map_or(now, |current| current.min(now)))
    } else {
        next
    }
}

impl SpaceServer {
    /// Builds the shared Automation operation seam.
    pub(crate) fn automation_ops(&self) -> AutomationOps<'_> {
        AutomationOps {
            store: &self.store,
            state: &self.state,
            events: &self.events,
            runs: &self.runs,
            links: &self.links,
            expiry: &self.expiry,
            control: &self.automation,
            server: Some(self),
        }
    }
}

#[cfg(test)]
mod tests;
