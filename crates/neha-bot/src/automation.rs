//! Record-driven Standing Work scheduling, limits, and Watcher checks.
//!
//! One injected clock owns every deadline. The projection derives `next_due`;
//! this module only watches those instants, writes idempotent firings, and wakes
//! the existing per-Bot run queue. Startup scans the same projection, so a
//! restart catches up latest-only and expires work that never left its queue.
//! The Space entry that runs the startup scan and deadline watcher lives in
//! `neha-space::commands::standing_loop`.

use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{
    Author, Event, EventDraft, EventKind, RunOrigin, RunQueued, StandingOutcome,
    StandingSkipReason, StandingTrigger, StandingWorkAdded, StandingWorkFingerprint,
    StandingWorkFired, StandingWorkRemoved, StandingWorkUpdate,
};
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::error::BotError;
use crate::expiry::Expiry;
use crate::ports::{BotHost, BotLinksPort, BotQuotaPort};
use neha::config::LimitsConfig;
use neha_record::state::{RunStatus, StandingWorkView};
use neha_record::store::read::StandingBaselineRequest;
use neha_record::store::{AppendRequest, AppendResult, ProjectedStore, StoreError};

/// The record seam Standing Operations use in production and focused tests.
pub trait StandingAppend: Send + Sync {
    /// Appends and reports whether the store already applied and published it.
    fn append_for_standing(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>>;

    /// Reads the projected baseline when the backend supports projection reads.
    fn standing_baseline(
        &self,
        _request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha::computer::ShellOutput>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the projection reader when backed by an authoritative
    /// `ProjectedStore`. Bare `Store` test fixtures return `None` and fall back
    /// to Hot `State`.
    fn standing_reader(&self) -> Option<neha_record::store::StoreReader> {
        None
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
    ) -> BoxFuture<'_, Result<Option<neha::computer::ShellOutput>, StoreError>> {
        Box::pin(async move { self.record().reader().standing_baseline(request).await })
    }

    fn standing_reader(&self) -> Option<neha_record::store::StoreReader> {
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
    ) -> BoxFuture<'_, Result<Option<neha::computer::ShellOutput>, StoreError>> {
        self.as_ref().standing_baseline(request)
    }

    fn standing_reader(&self) -> Option<neha_record::store::StoreReader> {
        self.as_ref().standing_reader()
    }
}

/// The Standing Work limits and the lock that serializes every firing decision.
pub struct StandingControl {
    /// The configured numerical limits.
    pub limits: LimitsConfig,
    /// Serializes create, update, remove, Run now, and scheduler decisions.
    pub lock: tokio::sync::Mutex<()>,
    /// The host that publishes committed Standing Work events.
    host: std::sync::OnceLock<Arc<dyn BotHost>>,
}

impl StandingControl {
    /// Builds the control from a Space's limits.
    ///
    /// A control built without a host publishes no events; tests use that
    /// when they read the record directly instead of observing the fanout.
    pub fn new(limits: LimitsConfig) -> Self {
        Self {
            limits,
            lock: tokio::sync::Mutex::new(()),
            host: std::sync::OnceLock::new(),
        }
    }

    /// Installs the host once the composition root has built its handle.
    pub fn install_host(&self, host: Arc<dyn BotHost>) {
        let _ = self.host.set(host);
    }

    /// Returns the installed host, when one exists.
    fn host(&self) -> Option<&Arc<dyn BotHost>> {
        self.host.get()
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
pub struct StandingOps<'a> {
    /// The append-only record.
    pub store: &'a dyn StandingAppend,
    /// The projection.
    pub state: neha_record::state::StateRef<'a>,
    /// The live event stream.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// The run queue whose Bot gates serialize a stale end with a start.
    pub runs: &'a crate::run::RunQueue,
    /// The live Computer channels, used to distinguish offline from a busy Bot.
    pub links: &'a dyn BotLinksPort,
    /// The injected clock.
    pub expiry: &'a Expiry,
    /// Limits and decision lock.
    pub control: &'a StandingControl,
    /// The Space host whose delegated Account status gates Firing.
    pub server: Option<&'a dyn BotHost>,
    /// Billing and quota port used during admission on both scheduled ticks and manual runs.
    pub quota: Option<&'a dyn BotQuotaPort>,
}

/// Returns the event version a Standing Work trigger payload requires.
///
/// Only the `workdays` schedule needs the newer event version: a reader that
/// predates it refuses the event instead of failing to decode a workday
/// trigger as an ordinary schedule. Every other trigger keeps version 1 so
/// the record stays readable by an older Space while no workdays schedule is
/// recorded.
fn trigger_event_version(trigger: &StandingTrigger) -> u16 {
    match trigger {
        StandingTrigger::Schedule(schedule) if schedule.workdays.is_some() => 2,
        _ => neha::record::KIND_VERSION,
    }
}

/// Returns the local confirmation text for one Automation next run, such as
/// `Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)`.
///
/// The Bot tool results quote this text or embed it in `message`, so the Model
/// never derives a weekday from the UTC `next_due`.
#[must_use]
pub fn next_due_text(next_due: Option<Timestamp>, time_zone: &str) -> Option<String> {
    let next = next_due?.local_datetime(time_zone)?;
    Some(format!(
        "{}, {} at {} ({time_zone})",
        next.weekday, next.date, next.time
    ))
}

/// Returns the result sentence that tells the Bot what saving an Automation
/// means: when it runs in the saved local time, or that it runs after the
/// administrator resumes paused Automations.
fn saved_message(space_paused: bool, next_text: Option<&str>) -> String {
    if space_paused {
        return "Saved; all Automations are paused, so it will run automatically after resuming."
            .to_owned();
    }
    match next_text {
        Some(next) => format!("Saved; it will run automatically on {next}."),
        None => "Saved; it has no next run scheduled.".to_owned(),
    }
}

/// Returns the result sentence that tells the Bot what changing an Automation
/// means: it is paused, all Automations are paused, it runs at the next local
/// time, or it has no next run.
fn updated_message(space_paused: bool, paused: bool, next_text: Option<&str>) -> String {
    if paused {
        return "Updated; it is paused.".to_owned();
    }
    if space_paused {
        return "Updated; all Automations are paused, so it will run automatically after resuming."
            .to_owned();
    }
    match next_text {
        Some(next) => format!("Updated; it will run automatically on {next}."),
        None => "Updated; it has no next run scheduled.".to_owned(),
    }
}

#[cfg(test)]
mod version_tests {
    use super::trigger_event_version;
    use neha::record::{
        StandingDaily, StandingSchedule, StandingTrigger, StandingWatch, StandingWorkdays,
    };

    #[test]
    fn only_a_workdays_trigger_writes_event_version_two() {
        let workdays = StandingTrigger::Schedule(StandingSchedule {
            workdays: Some(StandingWorkdays {
                calendar: "CN".to_owned(),
                time: "07:30".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        assert_eq!(trigger_event_version(&workdays), 2);
        let daily = StandingTrigger::Schedule(StandingSchedule {
            daily: Some(StandingDaily {
                time: "09:00".to_owned(),
            }),
            ..StandingSchedule::default()
        });
        assert_eq!(trigger_event_version(&daily), 1);
        let watch = StandingTrigger::Watch(StandingWatch {
            command: "true".to_owned(),
            every_seconds: 900,
        });
        assert_eq!(trigger_event_version(&watch), 1);
    }
}

#[cfg(test)]
mod message_tests {
    use neha::time::Timestamp;

    use super::{next_due_text, saved_message, updated_message};

    #[test]
    fn the_local_next_run_names_the_zone_weekday_not_the_utc_weekday() {
        let at: Timestamp = "2026-12-21T23:30:00Z".parse().unwrap();
        let text = next_due_text(Some(at), "Asia/Shanghai").unwrap();
        assert_eq!(text, "Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)");
        assert!(
            !text.contains("Monday"),
            "the UTC date's weekday never reaches the text: {text}"
        );
        assert!(next_due_text(None, "Asia/Shanghai").is_none());
    }

    #[test]
    fn a_saved_automation_says_when_it_runs() {
        let next = "Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)";
        let running = saved_message(false, Some(next));
        assert_eq!(
            running,
            "Saved; it will run automatically on Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)."
        );
        assert!(
            !running.contains("Monday"),
            "the UTC date's weekday never reaches the confirmation: {running}"
        );
        let paused = saved_message(true, Some(next));
        assert!(paused.contains("paused"), "{paused}");
        assert!(paused.contains("after resuming"), "{paused}");
        assert!(
            !paused.contains("Tuesday"),
            "a paused Space does not promise a specific run time: {paused}"
        );
        let unscheduled = saved_message(false, None);
        assert!(
            unscheduled.contains("no next run scheduled"),
            "{unscheduled}"
        );
    }

    #[test]
    fn an_update_says_what_happened_to_the_next_run() {
        let next = "Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)";
        assert_eq!(
            updated_message(false, false, Some(next)),
            "Updated; it will run automatically on Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)."
        );
        assert_eq!(
            updated_message(false, true, Some(next)),
            "Updated; it is paused."
        );
        assert_eq!(
            updated_message(true, false, Some(next)),
            "Updated; all Automations are paused, so it will run automatically after resuming."
        );
        assert_eq!(
            updated_message(false, false, None),
            "Updated; it has no next run scheduled."
        );
    }
}

impl<'a> StandingOps<'a> {
    /// Whether one Bot's Computer is ready for a scheduled firing.
    ///
    /// The Space host owns the reset gate, so a resetting Computer (or an
    /// unreadable host runtime) keeps Standing Work offline and lets a stale
    /// queued Run be superseded.
    fn bot_online(&self, state: &neha_record::state::State, computer: Id) -> bool {
        let resetting = |computer: Id| match self.server {
            Some(server) => server.computer_resetting(computer),
            None => self.links.computer_resetting(computer),
        };
        crate::run::computer_ready_with_reset(state, self.links, &resetting, computer)
    }

    /// Creates Standing Work for the acting User.
    ///
    /// While the Space's administrator paused every Automation, the result
    /// carries `space_paused: true` so the Bot tells the User the saved item
    /// runs only after they resume Automations. The result also carries a
    /// `message` sentence so the Bot confirms the saved schedule and ends its
    /// turn instead of test-running the work.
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
    ) -> Result<StandingWorkView, BotError> {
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
        let (count, space_paused) = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            (
                state
                    .standing_work
                    .values()
                    .filter(|work| work.bot == bot && !work.done)
                    .count(),
                state.standing_work_paused,
            )
        };
        if count >= self.control.limits.standing_work_per_bot as usize {
            return Err(BotError::invalid_argument(format!(
                "a Bot holds at most {} Standing Work items",
                self.control.limits.standing_work_per_bot
            )));
        }
        let draft = EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            serde_json::to_value(&data).map_err(BotError::json)?,
        )
        .acting(creator)
        .at_version(trigger_event_version(&data.trigger));
        draft.validate().map_err(invalid_event)?;
        let next_due = match &data.trigger {
            StandingTrigger::Schedule(schedule) => match schedule.at {
                Some(at) => Some(at),
                None => crate::automation::next_due(
                    &data.trigger,
                    self.expiry.clock().now(),
                    &data.time_zone,
                ),
            },
            StandingTrigger::Watch(_) => crate::automation::next_due(
                &data.trigger,
                self.expiry.clock().now(),
                &data.time_zone,
            ),
        };
        // A Watcher on a billed Hosted Computer spends compute time on every
        // check; the creating Bot should say so when it explains the Watcher.
        let notice = self.hosted_compute_notice(bot, &data.trigger).await;
        let next_text = next_due_text(next_due, &data.time_zone);
        let mut result = json!({
            "user": creator,
            "work": data.work,
            "next_due": next_due,
            "message": saved_message(space_paused, next_text.as_deref())
        });
        if space_paused {
            result["space_paused"] = json!(true);
        }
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
        if !self.quota.as_ref()?.hosted_compute_billed().await {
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
    ) -> Result<StandingWorkView, BotError> {
        let _decision = self.control.lock.lock().await;
        let work = self.manageable(account, data.work)?;
        if work.done {
            return Err(BotError::invalid_argument(
                "a completed one-time Standing Work cannot be paused or changed",
            ));
        }
        let space_paused = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            state.standing_work_paused
        };
        let version = data
            .trigger
            .as_ref()
            .map_or(neha::record::KIND_VERSION, trigger_event_version);
        let draft = EventDraft::new(
            EventKind::StandingWorkUpdated,
            Author::Bot(work.bot),
            serde_json::to_value(&data).map_err(BotError::json)?,
        )
        .acting(account)
        .at_version(version);
        draft.validate().map_err(invalid_event)?;
        let at = self.expiry.clock().now();
        let mut next = neha_record::state::update_standing_work(&work, &data, at, account);
        neha_record::state::schedule::fill_workday_calendar_known(&mut next);
        let next_text = if next.paused || space_paused {
            None
        } else {
            next_due_text(next.next_due, &next.time_zone)
        };
        let message = updated_message(space_paused, next.paused, next_text.as_deref());
        self.append_with_result_at(
            command,
            fingerprint,
            vec![draft],
            Some(json!({"user": account, "work": next, "message": message})),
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
    ) -> Result<(), BotError> {
        let _decision = self.control.lock.lock().await;
        let view = self.manageable(account, work)?;
        let _gate = self.runs.gate(view.bot).await;
        let queued: Vec<neha_record::state::RunView> = self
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
            drafts.push(crate::run::finish_run(
                view.bot,
                run.acting,
                run.id,
                RunStatus::Cancelled,
                Some(message),
                neha::usage::Usage::default(),
                Some("Standing Work was removed before the run started".to_owned()),
                run.tainted,
                Some(run.external_taint.unwrap_or(true)),
                false,
            ));
        }
        drafts.push(
            EventDraft::new(
                EventKind::StandingWorkRemoved,
                Author::Bot(view.bot),
                serde_json::to_value(&StandingWorkRemoved { work }).map_err(BotError::json)?,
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
    ) -> Result<Value, BotError> {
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
    pub fn view(&self, work: Id) -> Result<StandingWorkView, BotError> {
        let mut view = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?
            .standing_work
            .get(&work)
            .cloned()
            .ok_or_else(|| BotError::not_found("no such Standing Work"))?;
        neha_record::state::schedule::fill_workday_calendar_known(&mut view);
        Ok(view)
    }

    /// Checks the creator-or-Bot-owner permission shared by mutations.
    pub fn manageable(&self, account: Id, work: Id) -> Result<StandingWorkView, BotError> {
        let state = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        let view = state
            .standing_work
            .get(&work)
            .cloned()
            .ok_or_else(|| BotError::not_found("no such Standing Work"))?;
        let owner = state.bots.get(&view.bot).map(|bot| bot.owner);
        if view.creator != account && owner != Some(account) {
            return Err(BotError::forbidden(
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
    ) -> Result<(), BotError> {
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
    ) -> Result<(), BotError> {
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
    ) -> Result<(), BotError> {
        let mut request = AppendRequest::new(command, fingerprint, drafts).with_at(at);
        if let Some(result) = result {
            request = request.with_result(result);
        }
        let (appended, applied) = self
            .store
            .append_for_standing(request)
            .await
            .map_err(BotError::from_store_error)?;
        if !applied && !appended.existing {
            BotError::apply(self.state, &appended.events)?;
            match self.control.host() {
                Some(host) => host.publish(&appended.events),
                None => {
                    for event in &appended.events {
                        let _ = self.events.send(event.clone());
                    }
                }
            }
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
    ) -> Result<FireResult, BotError> {
        let fingerprint = fingerprint.unwrap_or_else(|| format!("standing-fire:{command}"));
        let work = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            state
                .standing_work
                .get(&work_id)
                .cloned()
                .ok_or_else(|| BotError::not_found("no such Standing Work"))?
        };
        if work.done {
            return Err(BotError::invalid_argument(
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
                .map_err(|_| BotError::internal("state lock"))?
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
                .map_err(|_| BotError::internal("state lock"))?;
            state
                .bots
                .get(&work.bot)
                .is_some_and(|bot| self.bot_online(&state, bot.computer))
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
            let run = neha_record::state::standing::standing_check_run_id(work_id, scheduled_at);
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
    async fn cancel_superseded(&self, run: &neha_record::state::RunView) -> Result<(), BotError> {
        if !self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?
            .runs
            .get(&run.id)
            .is_some_and(|current| current.status == RunStatus::Queued && current.started.is_none())
        {
            return Ok(());
        }
        let draft = crate::run::finish_run(
            run.bot,
            run.acting,
            run.id,
            RunStatus::Cancelled,
            None,
            neha::usage::Usage::default(),
            Some("superseded by a newer Standing Work occurrence".to_owned()),
            run.tainted,
            Some(run.external_taint.unwrap_or(true)),
            false,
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
    ) -> Result<FireResult, BotError> {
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
    pub async fn admission(
        &self,
        work: &StandingWorkView,
        check_active: bool,
        excluded: Option<Id>,
        check_quota: bool,
    ) -> Result<Admission, BotError> {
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
        let admitted_in_hour = self
            .admitted_in_hour_excluding(self.expiry.clock().now(), excluded)
            .await?;
        {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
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
                || admitted_in_hour >= self.control.limits.standing_work_per_hour as usize
            {
                return Ok(Admission::Skip(StandingSkipReason::Throttled, None));
            }
        }
        if check_quota
            && let Some(quota) = self.quota
            && let Some(detail) = quota
                .standing_quota_refusal(self.state, work, in_group, self.expiry.clock().now())
                .await
        {
            return Ok(Admission::Skip(
                StandingSkipReason::QuotaExceeded,
                Some(detail),
            ));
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
    ) -> Result<FireResult, BotError> {
        let (reason, detail, pause) = match admission {
            Admission::Ready => {
                let outcome = self
                    .occurrence(work.work, scheduled_at)
                    .await?
                    .firing
                    .map(|firing| firing.outcome)
                    .ok_or_else(|| BotError::internal("the Standing Work firing vanished"))?;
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
    ) -> Result<EventDraft, BotError> {
        Ok(EventDraft::new(
            EventKind::StandingWorkFired,
            Author::Bot(work.bot),
            serde_json::to_value(&StandingWorkFired {
                work: work.work,
                scheduled_at,
                manual,
                outcome,
            })
            .map_err(BotError::json)?,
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
    ) -> Result<EventDraft, BotError> {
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
            allow_silent: true,
            origin: RunOrigin::StandingWork,
            standing_work: Some(work.work),
            origin_standing_work: None,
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
            locale: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            external_taint: None,
        };
        Ok(EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(work.bot),
            serde_json::to_value(data).map_err(BotError::json)?,
        )
        .acting(work.creator))
    }

    /// Reads active (`queued`, `running`, `waiting`) Standing Work Runs via
    /// `runs_standing_active` and point-reads each candidate from Hot.
    async fn admitted_in_hour_excluding(
        &self,
        now: Timestamp,
        excluded: Option<Id>,
    ) -> Result<usize, BotError> {
        let since =
            Timestamp::from_microseconds(now.as_microseconds().saturating_sub(60 * 60 * 1_000_000))
                .unwrap_or(Timestamp::UNIX_EPOCH);
        if let Some(reader) = self.store.standing_reader() {
            let count = reader
                .standing_admissions_in_window(since, now, excluded)
                .await
                .map_err(BotError::from_store_error)?;
            return Ok(usize::try_from(count).unwrap_or(usize::MAX));
        }
        let state = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        let mut count = 0_usize;
        for run in state.runs.values() {
            if run.origin == RunOrigin::StandingWork
                && run.quiet
                && Some(run.id) != excluded
                && run.standing_work.is_some()
                && run.standing_scheduled_at.is_some()
            {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Reads active (`queued`, `running`, `waiting`) Standing Work Run IDs,
    /// optionally scoped to one Standing Work.
    ///
    /// The authoritative projection answers through `runs_standing_active`;
    /// a bare recording store without projection reads falls back to Hot
    /// state in `seq` order.
    pub async fn active_standing_run_ids(&self, work: Option<Id>) -> Result<Vec<Id>, BotError> {
        if let Some(reader) = self.store.standing_reader() {
            return reader
                .standing_active_runs(work)
                .await
                .map_err(BotError::from_store_error);
        }
        let state = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        let mut runs: Vec<&neha_record::state::RunView> = state
            .runs
            .values()
            .filter(|run| {
                run.origin == RunOrigin::StandingWork
                    && run.status.is_active()
                    && work.is_none_or(|work| run.standing_work == Some(work))
            })
            .collect();
        runs.sort_by_key(|run| run.seq);
        Ok(runs.into_iter().map(|run| run.id).collect())
    }

    async fn active_runs_for(
        &self,
        work: Option<Id>,
    ) -> Result<Vec<neha_record::state::RunView>, BotError> {
        let ids = self.active_standing_run_ids(work).await?;
        let state = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        Ok(ids
            .into_iter()
            .filter_map(|id| state.runs.get(&id))
            .filter(|run| {
                run.origin == RunOrigin::StandingWork
                    && run.status.is_active()
                    && work.is_none_or(|work| run.standing_work == Some(work))
            })
            .cloned()
            .collect())
    }

    /// Point-reads the firing and/or quiet check for one Standing Work
    /// occurrence, falling back to Hot on bare-`Store` test fixtures.
    async fn occurrence(
        &self,
        work: Id,
        scheduled_at: Timestamp,
    ) -> Result<neha_record::store::read::StandingOccurrence, BotError> {
        if let Some(reader) = self.store.standing_reader() {
            return reader
                .standing_occurrence(work, scheduled_at)
                .await
                .map_err(BotError::from_store_error);
        }
        let state = self
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        let firing = None;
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
        Ok(neha_record::store::read::StandingOccurrence { firing, check_run })
    }

    /// Completes a quiet check from its recorded Action output.
    ///
    /// The previous quiet run, not the mutable fingerprint field, is the
    /// comparison baseline. A crash between the fingerprint append and the
    /// firing append therefore cannot turn a real change into a silent check.
    pub async fn complete_check(&self, check: Id) -> Result<(), BotError> {
        let hot_run = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            state.runs.get(&check).cloned()
        };
        let run = match hot_run {
            Some(run) => run,
            None => match self.store.standing_reader() {
                Some(reader) => reader
                    .run_snapshot(check)
                    .await
                    .map_err(BotError::from_store_error)?
                    .map(|snapshot| snapshot.run),
                None => None,
            }
            .ok_or_else(|| BotError::internal("the Standing Work check is gone"))?,
        };
        let (work_id, bot, scheduled_at, manual, current, run, baseline_request) = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            let work_id = run
                .standing_work
                .ok_or_else(|| BotError::internal("the check has no Standing Work"))?;
            let scheduled_at = run
                .standing_scheduled_at
                .ok_or_else(|| BotError::internal("the check has no scheduled time"))?;
            if !state.standing_work.contains_key(&work_id) {
                return Ok(());
            }
            let current = run
                .actions
                .last()
                .and_then(|action| action.shell.as_deref())
                .cloned();
            let baseline_request = StandingBaselineRequest::for_run(work_id, &run)
                .ok_or_else(|| BotError::internal("the check has no scheduled time"))?;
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
        // identity return None and fall back to a resident terminal check.
        let projected = if current.is_some() {
            self.store
                .standing_baseline(baseline_request)
                .await
                .map_err(BotError::from_store_error)?
        } else {
            None
        };
        let previous = if current.is_some() && projected.is_none() {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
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
                .map_err(|_| BotError::internal("state lock"))?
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
        // A first check that exits non-zero is already a finding, not a
        // baseline: wake the normal Run with its output instead of recording
        // the failing output as the comparison baseline and staying quiet.
        let first_check_failed = current.exit_code.is_some_and(|code| code != 0);
        if previous.is_none() && !first_check_failed {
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
        let before = previous.as_ref();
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
                    before.map(|shell| shell.stdout.as_str()),
                    Some(&current.stdout),
                    before.and_then(|shell| shell.exit_code),
                    current.exit_code,
                    false,
                ),
                neha_record::state::taint::watcher_trigger_command(work_id, scheduled_at),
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
    ) -> Result<EventDraft, BotError> {
        let data = RunQueued {
            run,
            chat: work.conversation,
            bot: work.bot,
            command,
            message: standing_run_id(work.work, scheduled_at, true),
            settles_command: false,
            allow_silent: true,
            origin: RunOrigin::StandingWork,
            standing_work: Some(work.work),
            origin_standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: Some(scheduled_at),
            standing_manual: manual,
            standing_instruction: Some(instruction),
            session_time_zone: Some(work.time_zone.clone()),
            locale: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            external_taint: None,
        };
        Ok(EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(work.bot),
            serde_json::to_value(data).map_err(BotError::json)?,
        )
        .acting(work.creator))
    }

    /// Ends queued Standing Work that never started within 24 hours.
    pub async fn scan_stale(&self) -> Result<(), BotError> {
        let active_ids = self.active_standing_run_ids(None).await?;
        self.scan_stale_with_ids(&active_ids).await
    }

    /// Ends queued Standing Work that never started within 24 hours, using
    /// active Standing Work Run IDs the caller already read.
    ///
    /// The scheduler reads them once per tick and shares them with its wake
    /// pass, so a tick issues one `runs_standing_active` query instead of two.
    pub async fn scan_stale_with_ids(&self, active_ids: &[Id]) -> Result<(), BotError> {
        type StaleRun = (Id, Id, Id, Option<Timestamp>, bool, Option<bool>, bool);
        let now = self.expiry.clock().now();
        let stale: Vec<StaleRun> = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            active_ids
                .iter()
                .filter_map(|id| state.runs.get(id))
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
                        run.tainted,
                        run.external_taint.unwrap_or(true),
                    ))
                })
                .collect()
        };
        for (run, bot, work_id, scheduled_at, manual, tainted, external_taint) in stale {
            let _gate = self.runs.gate(bot).await;
            // A start may have won while this scan waited for the Bot gate.
            if !self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?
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
            drafts.push(crate::run::finish_run(
                bot,
                work.creator,
                run,
                RunStatus::Cancelled,
                Some(message),
                neha::usage::Usage::default(),
                Some("Computer was offline for more than 24 hours".to_owned()),
                tainted,
                Some(external_taint),
                false,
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
    pub async fn maybe_auto_pause(&self, work_id: Id) -> Result<(), BotError> {
        let work = {
            let state = self
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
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
                .map_err(BotError::json)?,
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
pub enum FireResult {
    /// A firing was recorded.
    Fired(StandingOutcome),
    /// A quiet check is queued or already exists.
    Check(Id),
}

/// The shared decision made before a Standing Work run is queued.
#[derive(Debug)]
pub enum Admission {
    /// The occurrence may proceed.
    Ready,
    /// The occurrence is skipped for the named reason and optional detail.
    Skip(StandingSkipReason, Option<String>),
    /// Membership was revoked; persist a pause with the skipped firing.
    PauseAndSkip,
}

fn invalid_event(error: neha::record::EventDataError) -> BotError {
    BotError::invalid_argument(error.to_string())
}

fn shell_fingerprint(shell: &neha::record::ShellOutput) -> String {
    neha::blob::digest(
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

pub fn fire_command(work: Id, at: Timestamp) -> Id {
    standing_command_id(b"standing-fire", work, at)
}

fn check_command(work: Id, at: Timestamp) -> Id {
    standing_command_id(b"standing-check", work, at)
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
            "Automation Watcher check for {}. Original scheduled time: {}. Check time: {}. Run the configured command once and do not start any other work.",
            work.name, scheduled_at, now
        );
    }
    let mut text = format!(
        "Automation {} was triggered. Original scheduled time: {}. Current time: {}. Work on this without asking for attendance; requests expire under the unattended policy. If nothing needs the user's attention, reply with NO_REPLY and end quietly.\n\nAutomation instruction:\n{}",
        work.name, scheduled_at, now, work.prompt
    );
    match (before, after) {
        (Some(before), Some(after)) => {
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
        (None, Some(after)) => {
            text.push_str("\n\nThe first Watcher check failed.");
            if let Some(code) = after_exit {
                text.push_str(&format!("\n\nexit code: {code}."));
            }
            text.push_str("\n\nCurrent output (data):\n");
            text.push_str(after);
        }
        _ => {}
    }
    text
}

#[cfg(test)]
pub use neha_record::state::schedule::latest_due;
pub use neha_record::state::schedule::{STALE_MICROS, latest_due_with, next_due};

fn is_stale(now: Timestamp, scheduled_at: Timestamp) -> bool {
    now.as_microseconds()
        .saturating_sub(scheduled_at.as_microseconds())
        >= STALE_MICROS
}

#[cfg(test)]
mod tests;
