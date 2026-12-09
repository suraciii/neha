//! Server-authoritative expiry for unattended waiting requests.
//!
//! The record says when a request expires. This module watches those deadlines,
//! writes one expiry event for each still-pending request, and wakes the run's
//! Bot. Startup scans the projection as well, so a Space that was asleep when a
//! deadline passed catches up before it serves new work.

use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
#[cfg(any(test, feature = "test-support"))]
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::FutureExt as _;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::time::Timestamp;
#[cfg(any(test, feature = "test-support"))]
use tokio::sync::Notify;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::diagnostics::scrub_error;
use crate::server::SpaceServer;
use crate::state::{RunStatus, RunView, State};
use crate::store::{AppendRequest, ProjectedStore};

/// How often the expiry cycle checks for a Run whose pump disappeared.
const STALE_SCAN_INTERVAL: Duration = Duration::from_secs(30);
/// The minimum age of a Run's last event before a missing pump can close it.
const RUN_STALE_AFTER: Duration = Duration::from_secs(10 * 60);

/// The clock the expiry scheduler reads and sleeps against.
pub trait Clock: Send + Sync {
    /// Returns the current instant.
    fn now(&self) -> Timestamp;

    /// Waits until the given instant.
    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()>;
}

/// The production clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()> {
        let delay = at
            .as_microseconds()
            .saturating_sub(Timestamp::now().as_microseconds())
            .max(0);
        tokio::time::sleep(Duration::from_micros(u64::try_from(delay).unwrap_or(0))).boxed()
    }
}

/// A clock an integration test advances without waiting for wall time.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub struct ManualClock {
    now: Arc<Mutex<Timestamp>>,
    changed: Arc<Notify>,
    observations: AtomicU64,
    sleepers: Arc<AtomicUsize>,
    auto_wake: AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for ManualClock {
    fn default() -> Self {
        Self {
            now: Arc::new(Mutex::new(
                Timestamp::from_microseconds(1_764_112_704_123_456).unwrap(),
            )),
            changed: Arc::new(Notify::new()),
            observations: AtomicU64::new(0),
            sleepers: Arc::new(AtomicUsize::new(0)),
            auto_wake: AtomicBool::new(true),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ManualClock {
    /// Returns how often the scheduler has read this clock.
    #[must_use]
    pub fn observations(&self) -> u64 {
        self.observations.load(Ordering::SeqCst)
    }

    /// Returns how many deadline sleeps are currently armed.
    #[must_use]
    pub fn sleepers(&self) -> usize {
        self.sleepers.load(Ordering::SeqCst)
    }

    /// Returns a shared counter tests can await without sleeping.
    fn sleeper_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.sleepers)
    }

    /// Stops `advance` from waking the watcher, for a deterministic late-answer test.
    pub fn pause(&self) {
        self.auto_wake.store(false, Ordering::SeqCst);
    }

    /// Advances the clock and wakes every deadline waiting on it.
    pub fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().expect("manual clock lock");
        *now = Timestamp::from_microseconds(
            now.as_microseconds() + i64::try_from(duration.as_micros()).unwrap_or(i64::MAX),
        )
        .unwrap_or(*now);
        drop(now);
        if self.auto_wake.load(Ordering::SeqCst) {
            self.changed.notify_waiters();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        self.observations.fetch_add(1, Ordering::SeqCst);
        *self.now.lock().expect("manual clock lock")
    }

    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()> {
        let changed = self.changed.clone();
        let now = Arc::clone(&self.now);
        let sleepers = self.sleeper_counter();
        async move {
            struct SleepGuard(Arc<AtomicUsize>);
            impl Drop for SleepGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            sleepers.fetch_add(1, Ordering::SeqCst);
            let _guard = SleepGuard(sleepers);
            loop {
                let mut notified = Box::pin(changed.notified());
                notified.as_mut().enable();
                if *now.lock().expect("manual clock lock") >= at {
                    return;
                }
                notified.as_mut().await;
                let current = *now.lock().expect("manual clock lock");
                if current >= at {
                    return;
                }
            }
        }
        .boxed()
    }
}

/// The expiry policy and clock one Space uses.
#[derive(Clone)]
pub struct Expiry {
    clock: Arc<dyn Clock>,
    unattended_expiry: Duration,
}

impl Expiry {
    /// Uses an explicit clock and limit.
    pub(crate) fn with_clock(clock: Arc<dyn Clock>, unattended_expiry: Duration) -> Self {
        Self {
            clock,
            unattended_expiry,
        }
    }

    /// Returns the clock.
    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Returns the deadline a request made now carries.
    ///
    /// Attendance is derived by the projection from the run's source Message;
    /// this is the only place that turns an unattended run into a deadline.
    pub(crate) fn expires_at(&self, state: &State, run: &RunView) -> Option<Timestamp> {
        if run.origin == neha::record::RunOrigin::BoardTask {
            return None;
        }
        if state.attended(run) {
            return None;
        }
        let micros = self.unattended_expiry.as_micros();
        let micros = i64::try_from(micros).ok()?;
        Timestamp::from_microseconds(self.clock.now().as_microseconds().checked_add(micros)?)
    }
}

fn timestamp_after(at: Timestamp, duration: Duration) -> Timestamp {
    let micros = i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
    Timestamp::from_microseconds(at.as_microseconds().saturating_add(micros)).unwrap_or(at)
}

fn stale_candidate(
    run: &RunView,
    last_activity: Option<Timestamp>,
    now: Timestamp,
    stale_after: Duration,
) -> bool {
    run.status == RunStatus::Running
        && last_activity.is_some_and(|at| timestamp_after(at, stale_after) <= now)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ExpiryKind {
    Approval,
    Credential,
    Question,
}

impl ExpiryKind {
    const fn event_kind(self) -> EventKind {
        match self {
            Self::Approval => EventKind::ApprovalExpired,
            Self::Credential => EventKind::CredentialExpired,
            Self::Question => EventKind::QuestionExpired,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DueRequest {
    kind: ExpiryKind,
    id: Id,
    run: Id,
    bot: Id,
    acting: Id,
}

impl DueRequest {
    /// Returns the request family.
    #[allow(dead_code)]
    pub(crate) const fn kind(&self) -> ExpiryKind {
        self.kind
    }

    /// Returns the request identifier.
    pub(crate) const fn id(&self) -> Id {
        self.id
    }

    /// Returns the run this request belongs to.
    pub(crate) const fn run(&self) -> Id {
        self.run
    }

    /// Returns the Bot whose gate protects this request.
    pub(crate) const fn bot(&self) -> Id {
        self.bot
    }
}

fn expiry_command(kind: EventKind, request: Id) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"expiry",
            kind.as_str().as_bytes(),
            request.as_uuid().as_bytes(),
        ],
    )
}

/// Returns the request when its deadline has passed and it still waits.
///
/// Answer handlers and the watcher both call this while holding the Bot gate.
/// The clock, not the watcher's event, is the authority for `now >= expires_at`.
pub(crate) fn due_request(
    state: &State,
    expiry: &Expiry,
    kind: ExpiryKind,
    id: Id,
) -> Option<DueRequest> {
    let now = expiry.clock().now();
    let request = match kind {
        ExpiryKind::Approval => {
            let approval = state.approvals.iter().find(|view| view.approval == id)?;
            if approval.decided.is_some() || approval.expired {
                return None;
            }
            let run = state.runs.get(&approval.run)?;
            if run.status != RunStatus::Waiting || run.approval != Some(id) {
                return None;
            }
            (
                approval.expires_at?,
                DueRequest {
                    kind,
                    id,
                    run: approval.run,
                    bot: approval.bot,
                    acting: approval.acting,
                },
            )
        }
        ExpiryKind::Credential => {
            let request = state.vault_requests.get(&id)?;
            if !request.pending() {
                return None;
            }
            let run = state.runs.get(&request.run)?;
            if run.status != RunStatus::Waiting || run.vault_request != Some(id) {
                return None;
            }
            (
                request.expires_at?,
                DueRequest {
                    kind,
                    id,
                    run: request.run,
                    bot: request.bot,
                    acting: request.acting,
                },
            )
        }
        ExpiryKind::Question => {
            let question = state.questions.get(&id)?;
            if !question.pending() {
                return None;
            }
            let run = state.runs.get(&question.run)?;
            if run.status != RunStatus::Waiting || run.question != Some(id) {
                return None;
            }
            (
                question.expires_at?,
                DueRequest {
                    kind,
                    id,
                    run: question.run,
                    bot: question.bot,
                    acting: question.acting,
                },
            )
        }
    };
    (request.0 <= now).then_some(request.1)
}

/// Builds the one event that closes a due request.
pub(crate) fn expiry_draft(request: DueRequest) -> EventDraft {
    let kind = request.kind.event_kind();
    let data = match request.kind {
        ExpiryKind::Approval => serde_json::json!({
            "approval": request.id,
            "run": request.run,
        }),
        ExpiryKind::Credential => serde_json::json!({
            "request": request.id,
            "run": request.run,
        }),
        ExpiryKind::Question => serde_json::json!({
            "question": request.id,
            "run": request.run,
        }),
    };
    EventDraft::new(kind, Author::Bot(request.bot), data).acting(request.acting)
}

/// Writes a due request's expiry event. The caller holds the Bot gate.
pub(crate) async fn expire_request(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    expiry: &Expiry,
    kind: ExpiryKind,
    id: Id,
) -> Result<Option<Vec<neha::record::Event>>, String> {
    let request = {
        let state = state.read().map_err(|_| "state lock".to_owned())?;
        let Some(request) = due_request(&state, expiry, kind, id) else {
            return Ok(None);
        };
        request
    };
    append_expiry(store, state, request).await.map(Some)
}

async fn append_expiry(
    store: &ProjectedStore,
    _state: crate::state::StateRef<'_>,
    request: DueRequest,
) -> Result<Vec<neha::record::Event>, String> {
    let kind = request.kind.event_kind();
    let appended = store
        .append(AppendRequest::new(
            expiry_command(kind, request.id),
            format!("expiry:{}:{}", kind.as_str(), request.id),
            vec![expiry_draft(request)],
        ))
        .await
        .map_err(|error| error.to_string())?;
    Ok(appended.events)
}

type Deadline = (Timestamp, ExpiryKind, Id);

fn take_due(deadlines: &mut BTreeSet<Deadline>, now: Timestamp) -> Vec<(ExpiryKind, Id)> {
    let mut due = Vec::new();
    while let Some(&(at, kind, id)) = deadlines.first() {
        if at > now {
            break;
        }
        deadlines.pop_first();
        due.push((kind, id));
    }
    due
}

fn request_from_event(event: &neha::record::Event) -> Option<(ExpiryKind, Id)> {
    let kind = match event.kind {
        EventKind::ApprovalRequested => ExpiryKind::Approval,
        EventKind::VaultRequested => ExpiryKind::Credential,
        EventKind::QuestionRequested => ExpiryKind::Question,
        _ => return None,
    };
    let key = match kind {
        ExpiryKind::Approval => "approval",
        ExpiryKind::Credential => "request",
        ExpiryKind::Question => "question",
    };
    event
        .data
        .get(key)?
        .as_str()?
        .parse()
        .ok()
        .map(|id| (kind, id))
}

fn schedule_request(state: &State, deadlines: &mut BTreeSet<Deadline>, kind: ExpiryKind, id: Id) {
    let at = match kind {
        ExpiryKind::Approval => state
            .approvals
            .iter()
            .find(|view| view.approval == id)
            .and_then(|view| view.expires_at),
        ExpiryKind::Credential => state
            .vault_requests
            .get(&id)
            .and_then(|view| view.expires_at),
        ExpiryKind::Question => state.questions.get(&id).and_then(|view| view.expires_at),
    };
    if let Some(at) = at {
        deadlines.insert((at, kind, id));
    }
}

fn initial_deadlines(state: &State) -> BTreeSet<Deadline> {
    pending_expiries(state)
        .into_iter()
        .map(|(at, request)| (at, request.kind, request.id))
        .collect()
}

fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

/// Runs the startup expiry scan, then starts the deadline watcher.
///
/// The returned future resolves only after the first scan has committed its
/// events, so the listener never serves a Space with an unscanned backlog.
pub(crate) async fn spawn(server: Arc<SpaceServer>) -> Result<JoinHandle<()>, String> {
    if server.is_closed() {
        return Ok(tokio::spawn(async {}));
    }
    // Subscribe before the task first runs: a request committed between the
    // startup scan and the first receive is already in this receiver's backlog.
    let mut events = server.events.subscribe();
    let mut stopping = server.subscribe_stopping();
    let pending = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        pending_expiries(&state)
    };
    let mut deadlines: BTreeSet<Deadline> = pending
        .iter()
        .map(|(at, request)| (*at, request.kind, request.id))
        .collect();
    let now = server.expiry.clock().now();
    let due: Vec<DueRequest> = pending
        .into_iter()
        .filter(|(at, _)| *at <= now)
        .map(|(_, request)| request)
        .collect();
    if !due.is_empty() {
        let _answers = server.approvals.lock().await;
        for request in due {
            if server.is_closed() {
                return Ok(tokio::spawn(async {}));
            }
            let _gate = server.runs.gate(request.bot).await;
            if server.is_closed() {
                return Ok(tokio::spawn(async {}));
            }
            let first_use = approval_first_use(&server, request.kind, request.id);
            if let Some(events) = expire_request(
                &server.store,
                &server.state,
                &server.expiry,
                request.kind,
                request.id,
            )
            .await?
            {
                if let Some(key) = first_use {
                    server.runs.release_first_use(key);
                }
                crate::server::publish(&server, &events);
                server.runs.enqueue_deps(&server.run_deps(), request.bot);
            }
        }
    }
    Ok(tokio::spawn(async move {
        let mut backoff = Duration::ZERO;
        let mut next_stale_scan = server.expiry.clock().now();
        loop {
            if server.is_closed() {
                return;
            }
            let now = server.expiry.clock().now();
            let due = take_due(&mut deadlines, now);
            let mut failed = false;
            if !due.is_empty() {
                let _answers = server.approvals.lock().await;
                for (kind, id) in due {
                    if server.is_closed() {
                        return;
                    }
                    let request = {
                        let Ok(state) = server.state.read() else {
                            return;
                        };
                        match kind {
                            ExpiryKind::Approval => state
                                .approvals
                                .iter()
                                .find(|view| view.approval == id)
                                .map(|view| view.bot),
                            ExpiryKind::Credential => {
                                state.vault_requests.get(&id).map(|view| view.bot)
                            }
                            ExpiryKind::Question => state.questions.get(&id).map(|view| view.bot),
                        }
                    };
                    let Some(bot) = request else {
                        continue;
                    };
                    let _gate = server.runs.gate(bot).await;
                    if server.is_closed() {
                        return;
                    }
                    let first_use = approval_first_use(&server, kind, id);
                    match expire_request(&server.store, &server.state, &server.expiry, kind, id)
                        .await
                    {
                        Ok(Some(events)) => {
                            if let Some(key) = first_use {
                                server.runs.release_first_use(key);
                            }
                            crate::server::publish(&server, &events);
                            server.runs.enqueue_deps(&server.run_deps(), bot);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            failed = true;
                            backoff = next_backoff(backoff);
                            deadlines.insert((
                                Timestamp::from_microseconds(
                                    server.expiry.clock().now().as_microseconds()
                                        + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX),
                                )
                                .unwrap_or(Timestamp::UNIX_EPOCH),
                                kind,
                                id,
                            ));
                            tracing::warn!(
                                target: "neha::expiry",
                                event = "expiry.failed",
                                error_message = %error,
                                "cannot record an expired request"
                            );
                        }
                    }
                }
                if !failed {
                    backoff = Duration::ZERO;
                }
            }
            if !server.is_closed() && now >= next_stale_scan {
                fail_stale_runs(&server).await;
                next_stale_scan = timestamp_after(now, STALE_SCAN_INTERVAL);
            }
            if failed {
                // Retry persistent store failures without holding the answer
                // lock or spinning on the expired deadline.
                tokio::time::sleep(backoff).await;
            }
            let next = deadlines
                .first()
                .map(|(at, _, _)| *at)
                .into_iter()
                .chain(std::iter::once(next_stale_scan))
                .min();
            let clock = server.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                result = events.recv() => match result {
                    Ok(event) => {
                        if server.is_closed() {
                            return;
                        }
                        if let Some((kind, id)) = request_from_event(&event) {
                            let Ok(state) = server.state.read() else {
                                return;
                            };
                            schedule_request(&state, &mut deadlines, kind, id);
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let Ok(state) = server.state.read() else {
                            return;
                        };
                        deadlines = initial_deadlines(&state);
                    }
                    Err(RecvError::Closed) => return,
                },
                _ = async move {
                    if let Some(at) = next {
                        clock.sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        }
    }))
}

/// Closes Running runs whose pump is gone and last event is old. The
/// active-pump recheck happens under the Bot gate, the same gate that starts a
/// Run, so a newly live pump cannot be failed by this sweep. A remaining
/// recovery marker protects only the restart-to-pump handoff; the pump clears
/// it when taking over.
async fn fail_stale_runs(server: &SpaceServer) {
    let now = server.expiry.clock().now();
    let candidates: Vec<RunView> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        state
            .runs
            .values()
            .filter(|run| !state.is_recovering(run))
            .filter(|run| {
                stale_candidate(
                    run,
                    state.run_activity.get(&run.id).copied().or(run.started_at),
                    now,
                    RUN_STALE_AFTER,
                )
            })
            .cloned()
            .collect()
    };
    for run in candidates {
        let _gate = server.runs.gate(run.bot).await;
        if server.is_closed() {
            return;
        }
        let current = {
            let Ok(state) = server.state.read() else {
                return;
            };
            state.runs.get(&run.id).cloned()
        };
        let Some(current) = current else {
            continue;
        };
        if server.runs.has_active_run(current.id)
            || !stale_candidate(
                &current,
                server
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.run_activity.get(&current.id).copied())
                    .or(current.started_at),
                server.expiry.clock().now(),
                RUN_STALE_AFTER,
            )
        {
            continue;
        }
        tracing::warn!(
            target: "neha::runs",
            event = "run.stale",
            run_id = %current.id,
            bot_id = %current.bot,
            budget_deadline = current.budget_deadline.map(|deadline| deadline.to_string()),
            "a Run has no live pump and stopped making progress"
        );
        let result = crate::runs::fail_run_locked(
            &server.store,
            &server.state,
            &current,
            "I could not continue my run: it stopped making progress.",
            "the Run's pump stopped before the Run finished",
        )
        .await
        .map_err(|error| error.to_string());
        match result {
            Ok(events) => {
                crate::server::publish(server, &events);
                server
                    .runs
                    .clear_active_run(current.bot, current.id, current.subagent);
                server.runs.enqueue_deps(&server.run_deps(), current.bot);
            }
            Err(error) => tracing::warn!(
                target: "neha::runs",
                event = "run.recover.failed",
                run_id = %current.id,
                error_message = scrub_error(&error).as_str(),
                "cannot record a stale Run's failure"
            ),
        }
    }
}

/// The first-use key an expiring Approval appeared on, if it was such a card.
fn approval_first_use(
    server: &crate::server::SpaceServer,
    kind: ExpiryKind,
    id: Id,
) -> Option<(Id, Id, Id)> {
    if kind != ExpiryKind::Approval {
        return None;
    }
    let state = server.state.read().ok()?;
    let approval = state.approvals.iter().find(|view| view.approval == id)?;
    if approval.reason != neha::record::ApprovalReason::FirstUseLocal {
        return None;
    }
    Some((approval.bot, approval.acting, approval.computer))
}

pub(crate) fn pending_expiries(state: &State) -> Vec<(Timestamp, DueRequest)> {
    let mut due = Vec::new();
    for approval in &state.approvals {
        if approval.decided.is_none()
            && !approval.expired
            && let Some(at) = approval.expires_at
            && state.runs.get(&approval.run).is_some_and(|run| {
                run.status == RunStatus::Waiting && run.approval == Some(approval.approval)
            })
        {
            due.push((
                at,
                DueRequest {
                    kind: ExpiryKind::Approval,
                    id: approval.approval,
                    run: approval.run,
                    bot: approval.bot,
                    acting: approval.acting,
                },
            ));
        }
    }
    for request in state.vault_requests.values() {
        if request.pending()
            && let Some(at) = request.expires_at
            && state.runs.get(&request.run).is_some_and(|run| {
                run.status == RunStatus::Waiting && run.vault_request == Some(request.request)
            })
        {
            due.push((
                at,
                DueRequest {
                    kind: ExpiryKind::Credential,
                    id: request.request,
                    run: request.run,
                    bot: request.bot,
                    acting: request.acting,
                },
            ));
        }
    }
    for question in state.questions.values() {
        if question.pending()
            && let Some(at) = question.expires_at
            && state.runs.get(&question.run).is_some_and(|run| {
                run.status == RunStatus::Waiting && run.question == Some(question.question)
            })
        {
            due.push((
                at,
                DueRequest {
                    kind: ExpiryKind::Question,
                    id: question.question,
                    run: question.run,
                    bot: question.bot,
                    acting: question.acting,
                },
            ));
        }
    }
    due
}

#[cfg(test)]
mod tests {
    use super::*;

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
            request_from_event(&event),
            Some((ExpiryKind::Question, question))
        );
        let message = neha::record::Event {
            kind: EventKind::MessageAdded,
            ..event.clone()
        };
        assert_eq!(request_from_event(&message), None);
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
            (now, ExpiryKind::Approval, first),
            (now, ExpiryKind::Question, second),
            (
                Timestamp::from_microseconds(101).unwrap(),
                ExpiryKind::Credential,
                future,
            ),
        ]);
        assert_eq!(
            take_due(&mut deadlines, now),
            vec![
                (ExpiryKind::Approval, first),
                (ExpiryKind::Question, second),
            ]
        );
        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.first().unwrap().2, future);
    }

    #[test]
    fn an_expiry_retry_uses_the_same_command() {
        let request = Id::new();
        assert_eq!(
            expiry_command(EventKind::ApprovalExpired, request),
            expiry_command(EventKind::ApprovalExpired, request)
        );
        assert_ne!(
            expiry_command(EventKind::ApprovalExpired, request),
            expiry_command(EventKind::QuestionExpired, request)
        );
        assert_ne!(
            expiry_command(EventKind::ApprovalExpired, request),
            expiry_command(EventKind::ApprovalExpired, Id::new())
        );
    }

    #[tokio::test]
    async fn a_manual_clock_wakes_at_the_deadline_without_wall_time() {
        let clock = Arc::new(ManualClock::default());
        let now = clock.now();
        let at = Timestamp::from_microseconds(now.as_microseconds() + 1_000_000).unwrap();
        let sleeping = clock.sleep_until(at);
        tokio::pin!(sleeping);
        assert!(futures_util::poll!(sleeping.as_mut()).is_pending());
        clock.advance(Duration::from_secs(1));
        sleeping.await;
    }

    #[test]
    fn a_run_without_a_user_source_has_a_deadline() {
        let state = State::default();
        let clock = Arc::new(ManualClock::default());
        let expiry = Expiry::with_clock(clock.clone(), Duration::from_secs(60));
        let run = RunView {
            result: None,
            delivered: false,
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
        };
        assert!(!state.attended(&run));
        assert_eq!(
            expiry.expires_at(&state, &run),
            Some(Timestamp::from_microseconds(clock.now().as_microseconds() + 60_000_000).unwrap())
        );
    }

    fn running_run(now: Timestamp) -> RunView {
        RunView {
            result: None,
            delivered: false,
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

    #[tokio::test(flavor = "multi_thread")]
    async fn fail_stale_runs_transitions_bound_board_task_to_failed() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let clock = Arc::new(ManualClock::default());
        let running = crate::server::start_with_clock(home, 0, clock.clone())
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while clock.sleepers() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("expiry watcher armed its timer");

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        let run = Id::new();
        let run_command = Id::new();
        let started_at = clock.now();
        running
            .server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.board.task:{task}"),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            serde_json::json!({
                                "display_name": "Owner",
                                "is_admin": true,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "managed",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Worker",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "group": group,
                                "owner": owner,
                                "name": "Ops",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupGrantSet,
                            Author::User(owner),
                            serde_json::json!({
                                "group": group,
                                "principal": {"kind": "bot", "id": bot},
                                "role": "post",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            serde_json::json!({
                                "message": root,
                                "chat": group,
                                "text": "stale task",
                                "mentions": [],
                                "all_bots": false,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::TaskCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "task": task,
                                "group": group,
                                "root_message": root,
                                "owner": owner,
                                "state": "ready",
                                "tags": [],
                                "needs": [],
                            }),
                        ),
                        EventDraft::new(
                            EventKind::TaskStateChanged,
                            Author::Bot(bot),
                            serde_json::json!({
                                "task": task,
                                "state": "claimed",
                                "run": run,
                                "bot": bot,
                                "by": owner,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": group,
                                "bot": bot,
                                "message": root,
                                "command": run_command,
                                "settles_command": false,
                                "origin": "board_task",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": group,
                                "bot": bot,
                                "command": run_command,
                                "message": root,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(started_at),
            )
            .await
            .unwrap();

        // Advance the ManualClock past RUN_STALE_AFTER (10m) so fail_stale_runs closes the Run.
        clock.advance(Duration::from_secs(11 * 60));

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let done = running
                    .server
                    .state
                    .read()
                    .unwrap()
                    .tasks
                    .get(&task)
                    .is_some_and(|view| view.state == neha::record::TaskState::Failed);
                if done {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("fail_stale_runs moves the bound Board Task to failed");

        let events = running
            .server
            .store
            .events_from(neha::seq::Seq::ZERO, 1000)
            .await
            .unwrap()
            .events;
        let finished = events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == serde_json::json!(run)
            })
            .expect("stale sweep writes RunFinished");
        let task_failed = events
            .iter()
            .find(|event| {
                event.kind == EventKind::TaskStateChanged
                    && event.data["task"] == serde_json::json!(task)
                    && event.data["state"] == serde_json::json!("failed")
            })
            .expect("stale sweep writes TaskStateChanged(Failed)");
        assert_eq!(
            task_failed.command, finished.command,
            "fail_stale_runs commits TaskStateChanged(Failed) atomically with RunFinished"
        );
        assert!(task_failed.seq < finished.seq);
        {
            let state = running.server.state.read().unwrap();
            assert_eq!(state.runs[&run].status, RunStatus::Failed);
            assert_eq!(state.tasks[&task].state, neha::record::TaskState::Failed);
            assert!(state.tasks[&task].active_run.is_none());
            assert_eq!(state.tasks[&task].changed_seq, task_failed.seq);
        }
        assert_eq!(
            running
                .server
                .store
                .reader()
                .active_task_for_run(run)
                .await
                .unwrap(),
            None
        );

        running.shutdown().await;
    }
}
