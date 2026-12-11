//! Record-driven Standing Work scheduling, limits, and Watcher checks.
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
    Author, Event, EventDraft, EventKind, RunFinished, RunOrigin, RunQueued, StandingOutcome,
    StandingSchedule, StandingSkipReason, StandingTrigger, StandingWorkAdded,
    StandingWorkFingerprint, StandingWorkFired, StandingWorkRemoved, StandingWorkUpdate,
    parse_standing_time,
};
use neha::time::{Timestamp, time_zone};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::bot::expiry::Expiry;
use crate::commands::apply;
use crate::config::LimitsConfig;
use crate::server::{ApiError, FanoutRouter, SpaceServer};
#[cfg(any(feature = "postgres", test))]
use crate::state::State;
use crate::state::{RunStatus, StandingWorkView};
#[cfg(any(test, feature = "test-support"))]
use crate::store::Store;
use crate::store::read::StandingBaselineRequest;
use crate::store::{AppendRequest, AppendResult, ProjectedStore, StoreError};

/// The record seam Standing Operations use in production and focused tests.
pub(crate) trait StandingAppend: Send + Sync {
    /// Appends and reports whether the store already applied and published it.
    fn append_for_standing(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>>;

    /// Reads the projected baseline when the backend supports projection reads.
    fn standing_baseline(
        &self,
        _request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha_computer::ShellOutput>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the projection reader when backed by an authoritative
    /// `ProjectedStore`. Bare `Store` test fixtures return `None` and fall back
    /// to Hot `State`.
    fn standing_reader(&self) -> Option<crate::store::StoreReader> {
        None
    }
}

#[cfg(any(test, feature = "test-support"))]
impl StandingAppend for Store {
    fn append_for_standing(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        Box::pin(async move { Ok((self.append(request).await?, false)) })
    }

    fn standing_baseline(
        &self,
        request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha_computer::ShellOutput>, StoreError>> {
        Box::pin(async move { self.reader().standing_baseline(request).await })
    }
}

impl StandingAppend for ProjectedStore {
    fn append_for_standing(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        Box::pin(async move { Ok((self.append(request).await?, true)) })
    }

    fn standing_baseline(
        &self,
        request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha_computer::ShellOutput>, StoreError>> {
        Box::pin(async move { self.record().reader().standing_baseline(request).await })
    }

    fn standing_reader(&self) -> Option<crate::store::StoreReader> {
        Some(self.record().reader())
    }
}

impl StandingAppend for Arc<ProjectedStore> {
    fn append_for_standing(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        self.as_ref().append_for_standing(request)
    }

    fn standing_baseline(
        &self,
        request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha_computer::ShellOutput>, StoreError>> {
        self.as_ref().standing_baseline(request)
    }

    fn standing_reader(&self) -> Option<crate::store::StoreReader> {
        self.as_ref().standing_reader()
    }
}

/// The Standing Work limits and the lock that serializes every firing decision.
pub(crate) struct StandingControl {
    /// The configured numerical limits.
    pub limits: LimitsConfig,
    /// Serializes create, update, remove, Run now, and scheduler decisions.
    pub lock: tokio::sync::Mutex<()>,
    /// The live WebSocket queues this control publishes to.
    fanout: Arc<FanoutRouter>,
}

impl StandingControl {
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

/// The billing and quota seams used when gating Standing Work runs.
pub(crate) struct StandingQuota<'a> {
    /// The projected store used for local usage and quota policy lookups.
    pub store: &'a crate::store::ProjectedStore,
    /// Deployment Models and credit accounting when hosted under a Control Plane.
    pub delegated_models: Option<(Id, &'a Arc<dyn crate::server::DelegatedModels>)>,
    /// Per-Space in-memory in-flight Model call reservations.
    pub reservations: &'a Arc<crate::billing::QuotaReservations>,
    /// Hosted Compute admission for the Bot's Computer, when this Space bills
    /// worker-backed Desktops.
    pub compute_meter: Option<&'a Arc<crate::compute_meter::ComputeMeter>>,
}

/// The record seams Standing Work operations share.
pub(crate) struct StandingOps<'a> {
    /// The append-only record.
    pub store: &'a dyn StandingAppend,
    /// The projection.
    pub state: crate::state::StateRef<'a>,
    /// The live event stream.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// The run queue whose Bot gates serialize a stale end with a start.
    pub runs: &'a crate::bot::run::RunQueue,
    /// The live Computer channels, used to distinguish offline from a busy Bot.
    pub links: &'a crate::computer_link::ComputerLinks,
    /// The injected clock.
    pub expiry: &'a Expiry,
    /// Limits and decision lock.
    pub control: &'a StandingControl,
    /// The Space whose delegated Account status gates Firing.
    pub server: Option<&'a SpaceServer>,
    /// Billing and quota seam used during admission on both scheduled ticks and manual runs.
    pub quota: Option<StandingQuota<'a>>,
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
            .read()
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
                None => crate::bot::automation::next_due(
                    &data.trigger,
                    self.expiry.clock().now(),
                    &data.time_zone,
                ),
            },
            StandingTrigger::Watch(_) => crate::bot::automation::next_due(
                &data.trigger,
                self.expiry.clock().now(),
                &data.time_zone,
            ),
        };
        // A Watcher on a billed Hosted Computer spends compute time on every
        // check; the creating Bot should say so when it explains the Watcher.
        let notice = self.hosted_compute_notice(bot, &data.trigger).await;
        let mut result = json!({
            "user": creator,
            "work": data.work,
            "next_due": next_due
        });
        if let Some(notice) = notice {
            result["notice"] = json!(notice);
        }
        self.append_with_result(command, fingerprint, vec![draft], Some(result))
            .await?;
        self.view(data.work)
    }

    /// The one-line Hosted Compute notice for a Watcher on a billed Computer.
    ///
    /// A Watcher's checks wake its Bot's Computer; on a worker-backed Hosted
    /// Computer with a nonzero rate that time is billed. Local Computers and a
    /// free policy have nothing to disclose, so they get no notice.
    async fn hosted_compute_notice(&self, bot: Id, trigger: &StandingTrigger) -> Option<String> {
        if !matches!(trigger, StandingTrigger::Watch(_)) || !self.links.hosted_workers() {
            return None;
        }
        let hosted = {
            let state = self.state.read().ok()?;
            let computer = state.bots.get(&bot)?.computer;
            state
                .computers
                .get(&computer)
                .is_some_and(|view| view.kind == "hosted")
        };
        if !hosted {
            return None;
        }
        let meter = self.quota.as_ref()?.compute_meter?;
        if meter.policy().await.rate_micro_usd_per_hour == 0 {
            return None;
        }
        Some(
            "each Watcher check wakes the Bot's Hosted Computer and counts toward Hosted Compute usage"
                .to_owned(),
        )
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
        let next = crate::state::update_standing_work(&work, &data, at, account);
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
            .active_runs_for(Some(work))
            .await?
            .into_iter()
            .filter(|run| run.status == RunStatus::Queued && run.started.is_none())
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
            drafts.push(crate::bot::run::finish_run(
                view.bot,
                run.acting,
                run.id,
                RunStatus::Cancelled,
                Some(message),
                neha::usage::Usage::default(),
                Some("Standing Work was removed before the run started".to_owned()),
            ));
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
            .read()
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
            .read()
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
        let (appended, applied) = self
            .store
            .append_for_standing(request)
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
        let fingerprint = fingerprint.unwrap_or_else(|| format!("standing-fire:{command}"));
        let work = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .standing_work
                .get(&work_id)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Standing Work"))?
        };
        if work.done {
            return Err(ApiError::invalid_argument(
                "the Standing Work already finished",
            ));
        }
        let occurrence = self.occurrence(work_id, scheduled_at).await?;
        if let Some(check_id) = occurrence.check_run {
            return Ok(FireResult::Check(check_id));
        }
        if let Some(firing) = occurrence.firing {
            return Ok(FireResult::Fired(firing.outcome));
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
                            StandingSkipReason::AccountDisabled,
                            None,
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
                    None,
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
                    crate::bot::run::bot_standing_work_online(
                        &state, self.links, &runtime, work.bot,
                    )
                })
            } else {
                crate::bot::run::bot_standing_work_online(
                    &state,
                    self.links,
                    &crate::state::runtime::RuntimeEphemeralState::default(),
                    work.bot,
                )
            }
        };
        let superseded = if manual || bot_online {
            None
        } else {
            self.active_runs_for(Some(work_id))
                .await?
                .into_iter()
                .find(|run| {
                    run.status == RunStatus::Queued
                        && run
                            .standing_scheduled_at
                            .is_some_and(|at| at < scheduled_at)
                })
        };
        if let Some(run) = superseded {
            self.cancel_superseded(&run).await?;
        }
        let check_quota = !matches!(work.trigger, StandingTrigger::Watch(_));
        let admission = self.admission(&work, true, None, check_quota).await?;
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
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .runs
            .get(&run.id)
            .is_some_and(|current| current.status == RunStatus::Queued && current.started.is_none())
        {
            return Ok(());
        }
        let draft = crate::bot::run::finish_run(
            run.bot,
            run.acting,
            run.id,
            RunStatus::Cancelled,
            None,
            neha::usage::Usage::default(),
            Some("superseded by a newer Standing Work occurrence".to_owned()),
        );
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
        detail: Option<String>,
        command: Id,
        fingerprint: String,
        result_user: Option<Id>,
    ) -> Result<FireResult, ApiError> {
        let work = self.view(work_id)?;
        let outcome = StandingOutcome::Skipped { reason, detail };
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
        check_quota: bool,
    ) -> Result<Admission, ApiError> {
        // A Group records its firings for every member to read: an owner's
        // exact monthly amounts must not reach one through them.
        let in_group = self
            .state
            .read()
            .is_ok_and(|state| state.groups.contains_key(&work.conversation));
        let active_all = self.active_runs_for(None).await?;
        let work_has_active = active_all
            .iter()
            .any(|run| run.standing_work == Some(work.work));
        let active_count = active_all.len();
        let bot_model = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if state.standing_work_paused
                || state
                    .standing_work
                    .get(&work.work)
                    .is_some_and(|current| current.paused)
            {
                return Ok(Admission::Skip(StandingSkipReason::Paused, None));
            }
            if let Some(chat) = state.owned_chat(work.conversation, work.creator)
                && chat.bot == work.bot
                && state.can_use_bot(work.bot, work.creator).is_none()
            {
                return Ok(Admission::Skip(StandingSkipReason::BotUnavailable, None));
            }
            if !state.can_act_in_conversation(work.conversation, work.bot, work.creator) {
                return Ok(Admission::PauseAndSkip);
            }
            if check_active && work_has_active {
                return Ok(Admission::Skip(StandingSkipReason::Active, None));
            }
            if active_count >= self.control.limits.standing_work_concurrent as usize
                || state.standing_admitted_in_hour_excluding(self.expiry.clock().now(), excluded)
                    >= self.control.limits.standing_work_per_hour as usize
            {
                return Ok(Admission::Skip(StandingSkipReason::Throttled, None));
            }
            let bot_model_id = state.bots.get(&work.bot).and_then(|bot| bot.model);
            let local_model = bot_model_id.and_then(|model_id| {
                let model = state.models.get(&model_id)?;
                let provider = state.providers.get(&model.provider)?;
                Some((provider.scope, model.name.clone(), model.pricing.is_some()))
            });
            (bot_model_id, local_model)
        };
        if check_quota && let Some(quota) = &self.quota {
            let (bot_model_id, local_model) = bot_model;
            let target: Option<(neha::usage::ProviderScope, String, bool)> =
                if let Some(local) = local_model {
                    Some(local)
                } else if let Some(selected_id) = bot_model_id {
                    let deployment =
                        crate::commands::load_deployment_catalog(quota.delegated_models).await;
                    deployment.as_ref().and_then(|catalog| {
                        catalog
                            .models
                            .iter()
                            .find(|model| model.id == selected_id)
                            .map(|model| {
                                (
                                    neha::usage::ProviderScope::Deployment,
                                    model.name.clone(),
                                    model.pricing.is_some(),
                                )
                            })
                    })
                } else {
                    let deployment =
                        crate::commands::load_deployment_catalog(quota.delegated_models).await;
                    let policy = quota.store.quota_policy().await.unwrap_or_default();
                    let (effective_default, local_default, has_space_default) = {
                        let state = self
                            .state
                            .read()
                            .map_err(|_| ApiError::internal("state lock"))?;
                        let effective = crate::commands::effective_space_default_model_id(
                            &state,
                            &policy,
                            deployment.as_ref(),
                        );
                        let local = effective.and_then(|id| {
                            let model = state.models.get(&id)?;
                            let provider = state.providers.get(&model.provider)?;
                            Some((provider.scope, model.name.clone(), model.pricing.is_some()))
                        });
                        (effective, local, state.default_model().is_some())
                    };
                    if let Some(local) = local_default {
                        Some(local)
                    } else if let Some(default_id) = effective_default
                        && let Some(model) = deployment
                            .as_ref()
                            .and_then(|catalog| catalog.models.iter().find(|m| m.id == default_id))
                    {
                        Some((
                            neha::usage::ProviderScope::Deployment,
                            model.name.clone(),
                            model.pricing.is_some(),
                        ))
                    } else if effective_default.is_none()
                        && !has_space_default
                        && let Some(catalog) = deployment.as_ref()
                        && catalog.default_model_id.is_some()
                        && catalog.ever_funded
                    {
                        let model = catalog
                            .default_model_id
                            .and_then(|id| catalog.models.iter().find(|m| m.id == id));
                        Some((
                            neha::usage::ProviderScope::Deployment,
                            model.map_or_else(String::new, |m| m.name.clone()),
                            model.is_none_or(|m| m.pricing.is_some()),
                        ))
                    } else {
                        None
                    }
                };
            if let Some((scope, model_name, model_priced)) = target {
                let (space_id, delegated) = match quota.delegated_models {
                    Some((space_id, delegated)) => (Some(space_id), Some(delegated)),
                    None => (None, None),
                };
                let record = quota.store.record();
                if let Err(refusal) =
                    crate::billing::check_quota_allowed(crate::billing::QuotaCheckContext {
                        store: record.as_ref(),
                        delegated_models: delegated,
                        space_id,
                        reservations: Some(quota.reservations),
                        scope,
                        model_name: &model_name,
                        model_priced,
                        acting_user: work.creator,
                        now: self.expiry.clock().now(),
                    })
                    .await
                {
                    return Ok(Admission::Skip(
                        StandingSkipReason::QuotaExceeded,
                        Some(crate::bot::run::quota_refusal_text(refusal, in_group)),
                    ));
                }
            }
        }
        // Hosted Compute is checked for every firing, including a Watcher's
        // quiet check that skips the Model quota: the occurrence still wakes a
        // billed Worker, and a paused policy or an exhausted credit must not
        // start one. The Watcher is not paused by this skip; the next firing
        // simply checks again.
        if let Some(quota) = &self.quota
            && let Some(meter) = quota.compute_meter
        {
            let target = {
                let state = self
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state
                    .bots
                    .get(&work.bot)
                    .map(|bot| bot.computer)
                    .and_then(|computer| {
                        state
                            .computers
                            .get(&computer)
                            .filter(|view| view.kind == "hosted")
                            .map(|view| (computer, view.owner))
                    })
            };
            if let Some((_, owner)) = target
                && let Err(refusal) = meter.check_allowed(owner, work.creator).await
            {
                return Ok(Admission::Skip(
                    StandingSkipReason::QuotaExceeded,
                    Some(crate::bot::run::compute_refusal_text(refusal, in_group)),
                ));
            }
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
        let (reason, detail, pause) = match admission {
            Admission::Ready => {
                let outcome = self
                    .occurrence(work.work, scheduled_at)
                    .await?
                    .firing
                    .map(|firing| firing.outcome)
                    .ok_or_else(|| ApiError::internal("the Standing Work firing vanished"))?;
                return Ok(FireResult::Fired(outcome));
            }
            Admission::Skip(reason, detail) => (reason, detail, false),
            Admission::PauseAndSkip => (StandingSkipReason::Paused, None, true),
        };
        if pause {
            let outcome = StandingOutcome::Skipped { reason, detail };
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
            detail,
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

    /// Reads active (`queued`, `running`, `waiting`) Standing Work Runs via
    /// `proj_runs_standing_active` and point-reads each candidate from Hot.
    async fn active_runs_for(
        &self,
        work: Option<Id>,
    ) -> Result<Vec<crate::state::RunView>, ApiError> {
        if let Some(reader) = self.store.standing_reader() {
            let ids = reader
                .standing_active_runs(work)
                .await
                .map_err(crate::commands::store_error)?;
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            return Ok(ids
                .into_iter()
                .filter_map(|id| state.runs.get(&id))
                .filter(|run| {
                    run.origin == RunOrigin::StandingWork
                        && run.status.is_active()
                        && work.is_none_or(|work| run.standing_work == Some(work))
                })
                .cloned()
                .collect());
        }
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        Ok(match work {
            Some(work) => state
                .standing_active_runs(work)
                .into_iter()
                .filter(|run| run.origin == RunOrigin::StandingWork)
                .cloned()
                .collect(),
            None => {
                let mut runs: Vec<crate::state::RunView> = state
                    .runs
                    .values()
                    .filter(|run| run.origin == RunOrigin::StandingWork && run.status.is_active())
                    .cloned()
                    .collect();
                runs.sort_by_key(|run| run.seq);
                runs
            }
        })
    }

    /// Point-reads the firing and/or quiet check for one Standing Work
    /// occurrence, falling back to Hot on bare-`Store` test fixtures.
    async fn occurrence(
        &self,
        work: Id,
        scheduled_at: Timestamp,
    ) -> Result<crate::store::read::StandingOccurrence, ApiError> {
        if let Some(reader) = self.store.standing_reader() {
            return reader
                .standing_occurrence(work, scheduled_at)
                .await
                .map_err(crate::commands::store_error);
        }
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let firing = state.standing_firings.get(&work).and_then(|history| {
            history
                .iter()
                .find(|firing| firing.scheduled_at == scheduled_at)
                .cloned()
        });
        let check_run = state
            .runs
            .values()
            .filter(|run| {
                run.quiet
                    && run.standing_work == Some(work)
                    && run.standing_scheduled_at == Some(scheduled_at)
            })
            .min_by_key(|run| run.seq)
            .map(|run| run.id);
        Ok(crate::store::read::StandingOccurrence { firing, check_run })
    }

    /// Completes a quiet check from its recorded Action output.
    ///
    /// The previous quiet run, not the mutable fingerprint field, is the
    /// comparison baseline. A crash between the fingerprint append and the
    /// firing append therefore cannot turn a real change into a silent check.
    pub async fn complete_check(&self, check: Id) -> Result<(), ApiError> {
        let hot_run = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.runs.get(&check).cloned()
        };
        let run = match hot_run {
            Some(run) => run,
            None => match self.store.standing_reader() {
                Some(reader) => reader
                    .run_snapshot(check)
                    .await
                    .map_err(crate::commands::store_error)?
                    .map(|snapshot| snapshot.run),
                None => None,
            }
            .ok_or_else(|| ApiError::internal("the Standing Work check is gone"))?,
        };
        let (work_id, bot, scheduled_at, manual, current, run, baseline_request) = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let work_id = run
                .standing_work
                .ok_or_else(|| ApiError::internal("the check has no Standing Work"))?;
            let scheduled_at = run
                .standing_scheduled_at
                .ok_or_else(|| ApiError::internal("the check has no scheduled time"))?;
            if !state.standing_work.contains_key(&work_id) {
                return Ok(());
            }
            let current = run
                .actions
                .last()
                .and_then(|action| action.shell.as_deref())
                .cloned();
            let baseline_request = StandingBaselineRequest::for_run(work_id, &run)
                .ok_or_else(|| ApiError::internal("the check has no scheduled time"))?;
            (
                work_id,
                run.bot,
                scheduled_at,
                run.standing_manual,
                current,
                run,
                baseline_request,
            )
        };
        if self
            .occurrence(work_id, scheduled_at)
            .await?
            .firing
            .is_some()
        {
            return Ok(());
        }
        // Terminal history can leave Hot state. Legacy rows without Watcher
        // identity return None and keep the existing Hot comparison below.
        let projected = if current.is_some() {
            self.store
                .standing_baseline(baseline_request)
                .await
                .map_err(crate::commands::store_error)?
        } else {
            None
        };
        let previous = if current.is_some() && projected.is_none() {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .runs
                .values()
                .filter(|other| {
                    other.id != check
                        && other.quiet
                        && other.standing_work == Some(work_id)
                        && other.standing_command == run.standing_command
                        && other.standing_interval == run.standing_interval
                        && other.standing_generation == run.standing_generation
                        && other.status.is_terminal()
                        && other.status != RunStatus::Cancelled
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
                .cloned()
        } else {
            projected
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
                        StandingSkipReason::AccountDisabled,
                        None,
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
        let admission = self.admission(&work, true, Some(check), true).await?;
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

    /// Ends queued Standing Work that never started within 24 hours.
    pub async fn scan_stale(&self) -> Result<(), ApiError> {
        let now = self.expiry.clock().now();
        let active_runs = self.active_runs_for(None).await?;
        let stale: Vec<(Id, Id, Id, Option<Timestamp>, bool)> = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            active_runs
                .into_iter()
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
                && self.occurrence(work_id, at).await?.firing.is_none()
            {
                drafts.push(self.fired_draft(
                    &work,
                    at,
                    manual,
                    StandingOutcome::Skipped {
                        reason: StandingSkipReason::Stale,
                        detail: None,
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
            drafts.push(crate::bot::run::finish_run(
                bot,
                work.creator,
                run,
                RunStatus::Cancelled,
                Some(message),
                neha::usage::Usage::default(),
                Some("Computer 离线超过 24 小时".to_owned()),
            ));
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
                .read()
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
    /// The occurrence is skipped for the named reason and optional detail.
    Skip(StandingSkipReason, Option<String>),
    /// Membership was revoked; persist a pause with the skipped firing.
    PauseAndSkip,
}

fn invalid_event(error: neha::record::EventDataError) -> ApiError {
    ApiError::invalid_argument(error.to_string())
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
#[cfg(test)]
pub(crate) fn latest_due(
    state: &State,
    work: &StandingWorkView,
    now: Timestamp,
) -> Option<Timestamp> {
    latest_due_with(work, now, |cursor| {
        state.standing_fired(work.work, cursor) || state.standing_check_exists(work.work, cursor)
    })
}

fn latest_due_with(
    work: &StandingWorkView,
    now: Timestamp,
    mut is_handled: impl FnMut(Timestamp) -> bool,
) -> Option<Timestamp> {
    let mut cursor = work.next_due?;
    let mut latest = None;
    for _ in 0..200_000 {
        if cursor > now {
            break;
        }
        if !is_handled(cursor) {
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
#[cfg(any(feature = "postgres", test))]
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

pub(crate) const STALE_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Test-only synthetic wake Bot that reaches the startup wake gate.
#[cfg(feature = "test-support")]
static FORCED_STARTUP_WAKES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the startup scan woke.
#[cfg(feature = "test-support")]
static STARTUP_WAKES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// One installed startup wake pause.
#[cfg(feature = "test-support")]
type StartupWakePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

/// Test-only pauses at the startup wake gate.
#[cfg(feature = "test-support")]
static STARTUP_WAKE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupWakePause>>,
> = std::sync::Mutex::new(None);

/// Forces the next startup wake to carry one Bot into the wake gate.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn force_startup_wake_for_test(space: Id, bot: Id) {
    FORCED_STARTUP_WAKES
        .lock()
        .expect("forced standing wake lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the next startup wake at its gate for one Space.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn pause_startup_wake_for_test(space: Id) -> StartupWakePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    STARTUP_WAKE_PAUSES
        .lock()
        .expect("startup wake pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Returns the Bots the startup scan woke for one Space, and clears them.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn startup_wakes_for_test(space: Id) -> Vec<Id> {
    let mut records = STARTUP_WAKES.lock().expect("startup wake record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the startup wake gate, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_startup_wake(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = STARTUP_WAKE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Takes the forced startup wake Bots for one Space.
#[cfg(feature = "test-support")]
fn take_forced_startup_wakes(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_STARTUP_WAKES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one startup wake for the test assertion.
#[cfg(feature = "test-support")]
fn record_startup_wake(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        STARTUP_WAKES
            .lock()
            .expect("startup wake record")
            .push((space, bot));
    }
}

/// Returns the Space identifier a test hook keys on.
#[cfg(feature = "test-support")]
fn startup_space(server: &SpaceServer) -> Option<Id> {
    server.space_id.parse().ok()
}

/// Returns whether a startup scan must stop before enqueueing or waking.
fn startup_stopped(server: &SpaceServer, halt: Option<&StartupHalt>) -> bool {
    server.is_closed() || halt.is_some_and(|halt| halt())
}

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
    spawn_with_halt(server, None).await
}

/// Runs the startup scan behind a hosting stop gate, then the watcher.
///
/// The scan re-checks the gate before firing or waking Standing Work: an open
/// that a shutdown refuses must not start a Run pump on an unpublished runtime.
pub(crate) async fn spawn_with_halt(
    server: Arc<SpaceServer>,
    halt: Option<StartupHalt>,
) -> Result<JoinHandle<()>, String> {
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    let mut events = server.events.subscribe();
    let mut stopping = server.subscribe_stopping();
    {
        // The startup scan runs in the starting task; a spawn does not inherit
        // task-locals, so it enters its own command root here.
        crate::commands::command_root(async {
            if startup_stopped(&server, halt.as_ref()) {
                return Ok::<(), String>(());
            }
            let _decision = server.standing.lock.lock().await;
            let ops = server.standing_ops();
            ops.scan_stale().await.map_err(|error| error.to_string())?;
            tick_with_halt(&server, &ops, true, halt.as_ref())
                .await
                .map_err(|error| error.to_string())?;
            Ok::<(), String>(())
        })
        .await?;
    }
    // A stop that began after the scan must not start the watcher either.
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    Ok(tokio::spawn(crate::commands::command_root(async move {
        let mut backoff = Duration::ZERO;
        let mut pending_check_recovery = false;
        loop {
            if startup_stopped(&server, halt.as_ref()) {
                return;
            }
            let now = server.expiry.clock().now();
            let next = if pending_check_recovery {
                Some(now)
            } else {
                next_wake(&server, now)
            };
            let clock = server.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                result = events.recv() => match result {
                    Ok(event) => {
                        if startup_stopped(&server, halt.as_ref()) {
                            return;
                        }
                        if let Err(error) =
                            on_event(&server, &event, pending_check_recovery, halt.as_ref())
                                .await
                        {
                            pending_check_recovery = true;
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot process Standing Work");
                            let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                            tokio::select! {
                                _ = stopping.recv() => return,
                                _ = server.expiry.clock().sleep_until(retry) => {}
                            }
                        } else {
                            backoff = Duration::ZERO;
                            pending_check_recovery = false;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _decision = server.standing.lock.lock().await;
                        if let Err(error) =
                            tick_with_halt(&server, &server.standing_ops(), true, halt.as_ref())
                                .await
                        {
                            pending_check_recovery = true;
                            backoff = next_backoff(backoff);
                            tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot scan Standing Work");
                            let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                            tokio::select! {
                                _ = stopping.recv() => return,
                                _ = server.expiry.clock().sleep_until(retry) => {}
                            }
                        } else {
                            backoff = Duration::ZERO;
                            pending_check_recovery = false;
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
                    let _decision = server.standing.lock.lock().await;
                    if server.is_closed() {
                        return;
                    }
                    if let Err(error) =
                        tick_with_halt(&server, &server.standing_ops(), true, halt.as_ref()).await
                    {
                        pending_check_recovery = true;
                        backoff = next_backoff(backoff);
                        tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "cannot fire Standing Work");
                        let retry = Timestamp::from_microseconds(server.expiry.clock().now().as_microseconds() + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX)).unwrap_or(Timestamp::UNIX_EPOCH);
                        tokio::select! {
                            _ = stopping.recv() => return,
                            _ = server.expiry.clock().sleep_until(retry) => {}
                        }
                    } else {
                        backoff = Duration::ZERO;
                        pending_check_recovery = false;
                    }
                }
            }
        }
    })))
}

async fn on_event(
    server: &Arc<SpaceServer>,
    event: &Event,
    recover_checks: bool,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    let _decision = server.standing.lock.lock().await;
    if startup_stopped(server, halt) {
        return Ok(());
    }
    let ops = server.standing_ops();
    if event.kind == EventKind::RunFinished {
        let finished: RunFinished =
            serde_json::from_value(event.data.clone()).map_err(|error| error.to_string())?;
        let hot_run = server
            .state
            .read()
            .map_err(|_| "state lock".to_owned())?
            .runs
            .get(&finished.run)
            .cloned();
        let run = match hot_run {
            Some(run) => Some(run),
            None => server
                .store
                .reader()
                .run_by_id(finished.run)
                .await
                .map_err(|error| error.to_string())?,
        };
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
    tick_with_halt(server, &ops, recover_checks, halt).await
}

async fn tick_with_halt(
    server: &Arc<SpaceServer>,
    ops: &StandingOps<'_>,
    recover_checks: bool,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    if startup_stopped(server, halt) {
        return Ok(());
    }
    ops.scan_stale().await.map_err(|error| error.to_string())?;
    let work_ids: Vec<Id> = server
        .state
        .read()
        .map_err(|_| "state lock".to_owned())?
        .standing_work
        .keys()
        .copied()
        .collect();
    for work in work_ids {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        ops.maybe_auto_pause(work)
            .await
            .map_err(|error| error.to_string())?;
    }
    let now = server.expiry.clock().now();
    let candidate_works: Vec<(StandingWorkView, Timestamp)> = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        state
            .standing_work
            .values()
            .filter(|work| !work.paused && !work.done)
            .filter_map(|work| {
                let first = work.next_due?;
                (first <= now).then(|| (work.clone(), first))
            })
            .collect()
    };
    let mut due = Vec::new();
    let reader = server.store.reader();
    for (work, first) in candidate_works {
        let handled = reader
            .standing_handled_occurrences(work.work, first, Some(now))
            .await
            .map_err(|error| error.to_string())?;
        if let Some(at) = latest_due_with(&work, now, |cursor| handled.contains(&cursor)) {
            due.push((work.work, at));
        }
    }
    for (work, at) in due {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        let command = fire_command(work, at);
        ops.fire(work, at, false, command, None, None)
            .await
            .map_err(|error| error.to_string())?;
    }
    // A crash may have committed a quiet run's end without its firing. Rebuild
    // the outcome from the recorded Action rather than executing the command again.
    if recover_checks {
        let checks = reader
            .standing_unfired_checks()
            .await
            .map_err(|error| error.to_string())?;
        for check in checks {
            if startup_stopped(server, halt) {
                return Ok(());
            }
            ops.complete_check(check)
                .await
                .map_err(|error| error.to_string())?;
        }
    }
    wake_standing_bots(server, halt).await?;
    Ok(())
}

async fn wake_standing_bots(
    server: &Arc<SpaceServer>,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    if startup_stopped(server, halt) {
        return Ok(());
    }
    let active_ids = server
        .store
        .reader()
        .standing_active_runs(None)
        .await
        .map_err(|error| error.to_string())?;
    let bots: Vec<Id> = if active_ids.is_empty() {
        Vec::new()
    } else {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        let mut bots: Vec<Id> = active_ids
            .into_iter()
            .filter_map(|id| state.runs.get(&id))
            .filter(|run| run.origin == RunOrigin::StandingWork && run.status == RunStatus::Queued)
            .map(|run| run.bot)
            .collect();
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    for bot in bots {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        server.runs.enqueue(server, bot);
        #[cfg(feature = "test-support")]
        record_startup_wake(startup_space(server), bot);
    }
    #[cfg(feature = "test-support")]
    for bot in take_forced_startup_wakes(startup_space(server)) {
        pause_startup_wake(startup_space(server)).await;
        if startup_stopped(server, halt) {
            return Ok(());
        }
        record_startup_wake(startup_space(server), bot);
    }
    Ok(())
}

fn next_wake(server: &SpaceServer, now: Timestamp) -> Option<Timestamp> {
    server.store.next_standing_wake(now).ok().flatten()
}

/// Returns the stale-run expiry deadline for an unstarted queued Standing Work Run.
pub(crate) fn queued_stale_deadline(run: &crate::state::RunView) -> Option<Timestamp> {
    if run.origin == RunOrigin::StandingWork
        && run.status == RunStatus::Queued
        && run.started.is_none()
        && let Some(at) = run.standing_scheduled_at
    {
        Some(
            Timestamp::from_microseconds(at.as_microseconds().saturating_add(STALE_MICROS))
                .unwrap_or(Timestamp::UNIX_EPOCH),
        )
    } else {
        None
    }
}

/// Returns the earliest durable wakeup represented by one projection.
#[cfg(any(feature = "postgres", test))]
pub(crate) fn next_wakeup_at(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = state
        .standing_work
        .values()
        .filter(|work| !work.paused && !work.done)
        .filter_map(|work| next_unhandled(state, work))
        .min();
    for run in state.runs.values() {
        if let Some(stale) = queued_stale_deadline(run)
            && stale > now
        {
            next = Some(next.map_or(stale, |current| current.min(stale)));
        }
    }
    for (at, _) in crate::bot::expiry::pending_expiries(state) {
        next = Some(next.map_or(at, |current| current.min(at)));
    }
    next
}

/// Returns the cold-migration wakeup, including stale queued Standing Runs.
///
/// Runtime scanning has a separate stale-run recovery path. An offline
/// migration has no live scanner, so an already-stale queued Standing Run must
/// become due immediately instead of disappearing from the wakeup table.
#[cfg(feature = "postgres")]
pub(crate) fn next_wakeup_at_including_overdue(state: &State, now: Timestamp) -> Option<Timestamp> {
    let mut next = next_wakeup_at(state, now);
    let mut overdue = false;
    for run in state.runs.values() {
        if let Some(stale) = queued_stale_deadline(run) {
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
            quota: Some(StandingQuota {
                store: &self.store,
                delegated_models: self.plane.delegated_models(),
                reservations: &self.plane.quota_reservations,
                compute_meter: self.plane.compute_meter.as_ref(),
            }),
        }
    }
}

pub(crate) mod commands;

#[cfg(test)]
mod tests;
