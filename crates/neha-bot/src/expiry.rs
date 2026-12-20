//! Server-authoritative expiry for unattended waiting requests.
//!
//! The record says when a request expires. This module watches those deadlines,
//! writes one expiry event for each still-pending request, and wakes the run's
//! Bot. Startup scans the projection as well, so a Space that was asleep when a
//! deadline passed catches up before it serves new work. The Space entry that
//! runs the startup scan and deadline watcher lives in
//! `neha-space::commands::expiry_loop`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use neha::id::Id;
use neha::record::EventDraft;
use neha::time::Timestamp;

use neha_record::clock::Clock;
use neha_record::state::waits::{ExpirableWait, ExpirableWaitMeta, WaitExpiryPolicy};
use neha_record::state::{RunStatus, RunView, State};
use neha_record::store::{AppendRequest, ProjectedStore};

/// Test-only synthetic due Bot that reaches the startup enqueue gate.
#[cfg(feature = "test-support")]
static FORCED_STARTUP_EXPIRIES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the startup scan enqueued.
#[cfg(feature = "test-support")]
static STARTUP_ENQUEUES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// One installed startup scan pause.
#[cfg(feature = "test-support")]
type StartupGatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

/// Test-only pauses at the startup enqueue gate.
#[cfg(feature = "test-support")]
static STARTUP_GATE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupGatePause>>,
> = std::sync::Mutex::new(None);

/// Forces the next startup scan to carry one due Bot into the enqueue gate.
#[cfg(feature = "test-support")]
pub fn force_startup_expiry_for_test(space: Id, bot: Id) {
    FORCED_STARTUP_EXPIRIES
        .lock()
        .expect("forced expiry lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the next startup scan at the enqueue gate for one Space.
#[cfg(feature = "test-support")]
pub fn pause_startup_enqueue_for_test(space: Id) -> StartupGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    STARTUP_GATE_PAUSES
        .lock()
        .expect("startup gate pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Test-only synthetic due Bot that reaches the watcher enqueue gate.
#[cfg(feature = "test-support")]
static FORCED_WATCHER_ENQUEUES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the watcher enqueued.
#[cfg(feature = "test-support")]
static WATCHER_ENQUEUES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// Test-only pauses at the watcher enqueue gate.
#[cfg(feature = "test-support")]
static WATCHER_GATE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupGatePause>>,
> = std::sync::Mutex::new(None);

/// Forces the running watcher to carry one Bot into the enqueue gate.
#[cfg(feature = "test-support")]
pub fn force_watcher_enqueue_for_test(space: Id, bot: Id) {
    FORCED_WATCHER_ENQUEUES
        .lock()
        .expect("forced watcher enqueue lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the running watcher at its enqueue gate for one Space.
#[cfg(feature = "test-support")]
pub fn pause_watcher_enqueue_for_test(space: Id) -> StartupGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    WATCHER_GATE_PAUSES
        .lock()
        .expect("watcher gate pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Returns the Bots the watcher enqueued for one Space, and clears them.
#[cfg(feature = "test-support")]
pub fn watcher_enqueues_for_test(space: Id) -> Vec<Id> {
    let mut records = WATCHER_ENQUEUES.lock().expect("watcher enqueue record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the watcher enqueue gate, when a test installed a pause.
#[cfg(feature = "test-support")]
pub async fn pause_watcher_enqueue(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = WATCHER_GATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Takes the forced watcher enqueue Bots for one Space.
#[cfg(feature = "test-support")]
pub fn take_forced_watcher_enqueues(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_WATCHER_ENQUEUES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one watcher enqueue for the test assertion.
#[cfg(feature = "test-support")]
pub fn record_watcher_enqueue(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        WATCHER_ENQUEUES
            .lock()
            .expect("watcher enqueue record")
            .push((space, bot));
    }
}

/// Returns the Bots the startup scan enqueued for one Space, and clears them.
#[cfg(feature = "test-support")]
pub fn startup_enqueues_for_test(space: Id) -> Vec<Id> {
    let mut records = STARTUP_ENQUEUES.lock().expect("startup enqueue record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the startup enqueue gate, when a test installed a pause.
#[cfg(feature = "test-support")]
pub async fn pause_startup_enqueue(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = STARTUP_GATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Takes the forced startup Bots for one Space.
#[cfg(feature = "test-support")]
pub fn take_forced_startup_expiries(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_STARTUP_EXPIRIES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one startup enqueue for the test assertion.
#[cfg(feature = "test-support")]
pub fn record_startup_enqueue(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        STARTUP_ENQUEUES
            .lock()
            .expect("startup enqueue record")
            .push((space, bot));
    }
}

/// The minimum age of a Run's last event before a missing pump can close it.
pub const RUN_STALE_AFTER: Duration = Duration::from_secs(10 * 60);

/// The expiry policy and clock one Space uses.
#[derive(Clone)]
pub struct Expiry {
    clock: Arc<dyn Clock>,
    unattended_expiry: Duration,
}

impl Expiry {
    /// Uses an explicit clock and limit.
    pub fn with_clock(clock: Arc<dyn Clock>, unattended_expiry: Duration) -> Self {
        Self {
            clock,
            unattended_expiry,
        }
    }

    /// Returns the clock.
    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Returns the deadline a request made now carries.
    ///
    /// Delegates to [`WaitExpiryPolicy::for_run`] so one authoritative policy
    /// owns attendance and origin rules.
    ///
    /// `chain` is the claim of the Board Task in the Run's Thread as the
    /// record holds it; a Thread no Task owns leaves it absent.
    pub fn expires_at(
        &self,
        state: &State,
        run: &RunView,
        chain: Option<&neha_record::state::TaskChain>,
    ) -> Option<Timestamp> {
        match WaitExpiryPolicy::for_run(state, run, chain) {
            WaitExpiryPolicy::NoExpiry => None,
            policy @ WaitExpiryPolicy::Unattended => {
                policy.deadline(self.clock.now(), self.unattended_expiry)
            }
        }
    }

    /// Like [`Self::expires_at`], using a SQL-fetched Thread Task instead of
    /// scanning evicted `state.tasks`.
    pub fn expires_at_with_task(
        &self,
        state: &State,
        run: &RunView,
        chain: Option<&neha_record::state::TaskChain>,
        task_for_thread: Option<&neha_record::state::TaskView>,
    ) -> Option<Timestamp> {
        match WaitExpiryPolicy::for_run_with_task(state, run, task_for_thread, chain) {
            WaitExpiryPolicy::NoExpiry => None,
            policy @ WaitExpiryPolicy::Unattended => {
                policy.deadline(self.clock.now(), self.unattended_expiry)
            }
        }
    }
}

pub fn timestamp_after(at: Timestamp, duration: Duration) -> Timestamp {
    let micros = i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
    Timestamp::from_microseconds(at.as_microseconds().saturating_add(micros)).unwrap_or(at)
}

pub fn stale_candidate(
    run: &RunView,
    last_activity: Option<Timestamp>,
    now: Timestamp,
    stale_after: Duration,
) -> bool {
    run.status == RunStatus::Running
        && last_activity.is_some_and(|at| timestamp_after(at, stale_after) <= now)
}

/// Projection metadata for one due waiting request.
pub type DueRequest = ExpirableWaitMeta;

/// Returns the request when its deadline has passed and it still waits.
///
/// Answer handlers and the watcher both call this while holding the Bot gate.
/// The clock, not the watcher's event, is the authority for `now >= expires_at`.
pub fn due_request(state: &State, expiry: &Expiry, wait: ExpirableWait) -> Option<DueRequest> {
    let now = expiry.clock().now();
    let (at, meta) = wait.pending_deadline(state)?;
    (at <= now).then_some(meta)
}

/// Like [`due_request`], using SQL-fetched Approval / Vault request rows
/// instead of reading evicted `state.approvals` / `state.vault_requests`.
pub fn due_request_with(
    state: &State,
    expiry: &Expiry,
    wait: ExpirableWait,
    approval: Option<&neha_record::state::ApprovalView>,
    vault_request: Option<&neha_record::state::VaultRequestView>,
) -> Option<DueRequest> {
    let now = expiry.clock().now();
    let (at, meta) = match wait {
        ExpirableWait::Approval(_) => {
            ExpirableWait::pending_deadline_for_approval(state, approval?)?
        }
        ExpirableWait::Credential(_) => {
            ExpirableWait::pending_deadline_for_vault_request(state, vault_request?)?
        }
        ExpirableWait::Question(_) => wait.pending_deadline(state)?,
    };
    (at <= now).then_some(meta)
}

/// Builds the one event that closes a due request.
pub fn expiry_draft(request: DueRequest) -> EventDraft {
    request.expiry_draft()
}

/// Writes a due request's expiry event. The caller holds the Bot gate.
///
/// Returns the final sequence of the recorded expiry command when a due
/// request was expired, or `None` when the request was not due.
pub async fn expire_request(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    expiry: &Expiry,
    wait: ExpirableWait,
) -> Result<Option<neha::seq::Seq>, String> {
    let reader = store.reader();
    let (approval, vault_request) = match wait {
        ExpirableWait::Approval(id) => (
            reader
                .approval_by_id(id)
                .await
                .map_err(|error| error.to_string())?,
            None,
        ),
        ExpirableWait::Credential(id) => (
            None,
            reader
                .vault_request(id)
                .await
                .map_err(|error| error.to_string())?,
        ),
        ExpirableWait::Question(_) => (None, None),
    };
    let request = {
        let state = state.read().map_err(|_| "state lock".to_owned())?;
        let Some(request) = due_request_with(
            &state,
            expiry,
            wait,
            approval.as_ref(),
            vault_request.as_ref(),
        ) else {
            return Ok(None);
        };
        request
    };
    append_expiry(store, state, request).await.map(Some)
}

async fn append_expiry(
    store: &ProjectedStore,
    _state: neha_record::state::StateRef<'_>,
    request: DueRequest,
) -> Result<neha::seq::Seq, String> {
    let kind = request.wait.expiry_event_kind();
    let appended = store
        .append(AppendRequest::new(
            request.expiry_command(),
            format!("expiry:{}:{}", kind.as_str(), request.id()),
            vec![expiry_draft(request)],
        ))
        .await
        .map_err(|error| error.to_string())?;
    Ok(appended.last_seq)
}

pub type Deadline = (Timestamp, ExpirableWait);

pub fn take_due(deadlines: &mut BTreeSet<Deadline>, now: Timestamp) -> Vec<ExpirableWait> {
    let mut due = Vec::new();
    while let Some(&(at, wait)) = deadlines.first() {
        if at > now {
            break;
        }
        deadlines.pop_first();
        due.push(wait);
    }
    due
}

pub fn schedule_request(state: &State, deadlines: &mut BTreeSet<Deadline>, wait: ExpirableWait) {
    if let Some(at) = wait.lookup(state).and_then(|meta| meta.expires_at) {
        deadlines.insert((at, wait));
    }
}

pub fn schedule_request_with(
    state: &State,
    deadlines: &mut BTreeSet<Deadline>,
    wait: ExpirableWait,
    approval: Option<&neha_record::state::ApprovalView>,
    vault_request: Option<&neha_record::state::VaultRequestView>,
) {
    let at = match wait {
        ExpirableWait::Approval(_) => approval
            .and_then(|view| ExpirableWait::pending_deadline_for_approval(state, view))
            .map(|(at, _)| at),
        ExpirableWait::Credential(_) => vault_request
            .and_then(|view| ExpirableWait::pending_deadline_for_vault_request(state, view))
            .map(|(at, _)| at),
        ExpirableWait::Question(_) => wait.lookup(state).and_then(|meta| meta.expires_at),
    };
    if let Some(at) = at {
        deadlines.insert((at, wait));
    }
}

pub fn initial_deadlines(state: &State) -> BTreeSet<Deadline> {
    pending_expiries(state)
        .into_iter()
        .map(|(at, request)| (at, request.wait))
        .collect()
}

pub fn initial_deadlines_with(
    state: &State,
    approvals: &[neha_record::state::ApprovalView],
    vault_requests: &[neha_record::state::VaultRequestView],
) -> BTreeSet<Deadline> {
    pending_expiries_with(state, approvals, vault_requests)
        .into_iter()
        .map(|(at, request)| (at, request.wait))
        .collect()
}

pub fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

pub fn pending_expiries(state: &State) -> Vec<(Timestamp, DueRequest)> {
    ExpirableWait::all_pending(state)
}

/// Collects all pending expirable waits combining Hot Questions with
/// SQL-fetched pending Approvals and Vault requests.
pub fn pending_expiries_with(
    state: &State,
    approvals: &[neha_record::state::ApprovalView],
    vault_requests: &[neha_record::state::VaultRequestView],
) -> Vec<(Timestamp, DueRequest)> {
    let mut pending = ExpirableWait::all_pending(state);
    for approval in approvals {
        if let Some(item) = ExpirableWait::pending_deadline_for_approval(state, approval)
            && !pending
                .iter()
                .any(|(_, existing)| existing.wait == item.1.wait)
        {
            pending.push(item);
        }
    }
    for request in vault_requests {
        if let Some(item) = ExpirableWait::pending_deadline_for_vault_request(state, request)
            && !pending
                .iter()
                .any(|(_, existing)| existing.wait == item.1.wait)
        {
            pending.push(item);
        }
    }
    pending
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventKind};

    use super::*;

    /// A clock frozen at one instant, so expiry derives a stable deadline.
    struct FixedClock(Timestamp);

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            self.0
        }

        fn sleep_until(&self, _at: Timestamp) -> futures_util::future::BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    #[test]
    fn scheduler_recomputes_only_for_requests_and_bounds_backoff() {
        let question = Id::new();
        let event = neha::record::Event {
            seq: neha::seq::Seq::ZERO,
            kind: EventKind::QuestionRequested,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::Bot(Id::new()),
            acting: Some(Id::new()),
            command: None,
            data: serde_json::json!({"question": question}),
        };
        assert_eq!(
            ExpirableWait::from_request_event(&event),
            Some(ExpirableWait::Question(question))
        );
        let message = neha::record::Event {
            kind: EventKind::MessageAdded,
            ..event.clone()
        };
        assert_eq!(ExpirableWait::from_request_event(&message), None);
        assert_eq!(next_backoff(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(next_backoff(Duration::from_secs(1)), Duration::from_secs(2));
        assert_eq!(
            next_backoff(Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn scheduler_consumes_only_the_due_deadline_prefix() {
        let now = Timestamp::from_microseconds(100).unwrap();
        let first = Id::new();
        let second = Id::new();
        let future = Id::new();
        let mut deadlines = BTreeSet::from([
            (now, ExpirableWait::Approval(first)),
            (now, ExpirableWait::Question(second)),
            (
                Timestamp::from_microseconds(101).unwrap(),
                ExpirableWait::Credential(future),
            ),
        ]);
        assert_eq!(
            take_due(&mut deadlines, now),
            vec![
                ExpirableWait::Approval(first),
                ExpirableWait::Question(second),
            ]
        );
        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.first().unwrap().1.request_id(), future);
    }

    #[test]
    fn an_expiry_retry_uses_the_same_command() {
        let request = Id::new();
        assert_eq!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Approval(request).expiry_command()
        );
        assert_ne!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Question(request).expiry_command()
        );
        assert_ne!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Approval(Id::new()).expiry_command()
        );
    }

    #[test]
    fn a_run_without_a_user_source_has_a_deadline() {
        let state = State::default();
        let clock = Arc::new(FixedClock(Timestamp::UNIX_EPOCH));
        let expiry = Expiry::with_clock(clock.clone(), Duration::from_secs(60));
        let run = RunView {
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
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
            status: RunStatus::Running,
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
            locale: None,
        };
        assert!(!state.attended(&run));
        assert_eq!(
            expiry.expires_at(&state, &run, None),
            Some(Timestamp::from_microseconds(clock.now().as_microseconds() + 60_000_000).unwrap())
        );
    }

    fn running_run(now: Timestamp) -> RunView {
        RunView {
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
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
            budget_deadline: Some(
                Timestamp::from_microseconds(now.as_microseconds() - 61_000_000).unwrap(),
            ),
            message: Id::new(),
            thread_id: None,
            seq: neha::seq::Seq::ZERO,
            started: None,
            started_at: Some(
                Timestamp::from_microseconds(now.as_microseconds() - 601_000_000).unwrap(),
            ),
            finished_at: None,
            status: RunStatus::Running,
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
            locale: None,
        }
    }

    #[test]
    fn a_stale_run_needs_old_activity_but_not_an_exhausted_budget() {
        let now = Timestamp::from_microseconds(2_000_000_000).unwrap();
        let mut run = running_run(now);
        let old = Timestamp::from_microseconds(now.as_microseconds() - 601_000_000).unwrap();
        assert!(stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));

        let recent = Timestamp::from_microseconds(now.as_microseconds() - 599_000_000).unwrap();
        assert!(!stale_candidate(&run, Some(recent), now, RUN_STALE_AFTER));

        run.budget_deadline =
            Some(Timestamp::from_microseconds(now.as_microseconds() + 60_000_000).unwrap());
        assert!(stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));

        run.status = RunStatus::Waiting;
        assert!(!stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));
    }

    #[test]
    fn run_activity_is_derived_and_absent_from_persisted_state() {
        let mut state = State::default();
        state.run_activity.insert(Id::new(), Timestamp::UNIX_EPOCH);
        let value = serde_json::to_value(&state).unwrap();
        assert!(value.get("run_activity").is_none());
        let restored: State = serde_json::from_value(value).unwrap();
        assert!(restored.run_activity.is_empty());
    }
}
