//! The single production event writer and the owner of its live projection.
//!
//! `ProjectedStore` serializes the whole append boundary: plan validation and
//! the record transaction happen first, then the precomputed touched delta is
//! applied once to the shared State and published in sequence order. The commit task is
//! owned here so cancelling a caller cannot leave a committed batch unapplied.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Event, EventDraft};
use neha::seq::Seq;
use neha::time::Timestamp;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::commit::CommitPlan;
use crate::projection::HydratedProjectionTrust;
use crate::state::{FatalHandlers, SharedState, State, WakeupState};

use super::{AppendRequest, AppendResult, PlannedAppend, Store, StoreError};

/// The one seam a committed event crosses to reach live connections.
///
/// The store owns ordering and de-duplication; the server owns the internal
/// bus and the per-connection fanout. Injecting this trait keeps `store/` from
/// naming a `server` type in the reverse direction.
pub(crate) trait EventPublisher: Send + Sync {
    /// Publishes one newly committed batch in sequence order.
    fn publish(&self, events: &[Event], routing: Option<&Arc<crate::commit::CommitRoutingMeta>>);
}

type CommitObserver = Arc<dyn Fn(&[Event]) + Send + Sync>;

/// Pre-commit policy hook that enriches a batch of drafts before planning.
///
/// The Board context installs its Task lifecycle reactor here so Run writers
/// commit only Run events while derived `TaskStateChanged` events still land
/// in the same atomic transaction, projection update, and live fanout.
pub(crate) type CommitReactor = Arc<
    dyn for<'a> Fn(
            &'a Store,
            &'a SharedState,
            Vec<EventDraft>,
        ) -> BoxFuture<'a, Result<Vec<EventDraft>, StoreError>>
        + Send
        + Sync,
>;

struct ProjectionCache {
    seq: Seq,
    wakeup: WakeupState,
    wakeup_dirty: bool,
    valid: bool,
}

#[cfg(any(test, feature = "test-support"))]
struct BeforeStateWrite {
    reached: tokio::sync::mpsc::UnboundedSender<()>,
    release: Arc<tokio::sync::Barrier>,
}

struct ProjectedStoreInner {
    record: Arc<Store>,
    write_lock: tokio::sync::Mutex<()>,
    state: SharedState,
    cache: Arc<Mutex<ProjectionCache>>,
    publisher: RwLock<Option<Arc<dyn EventPublisher>>>,
    commit_reactor: RwLock<Option<CommitReactor>>,
    commit_observers: Mutex<Vec<CommitObserver>>,
    fatal: Arc<FatalHandlers>,
    in_flight: Mutex<Vec<JoinHandle<()>>>,
    published_seq: Mutex<Seq>,
    closed: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    fail_after_apply: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    before_state_write: Mutex<Option<Arc<BeforeStateWrite>>>,
    /// Makes the next checkpoint fail before writing, for drain tests.
    #[cfg(any(test, feature = "test-support"))]
    fail_next_checkpoint: AtomicBool,
}

/// The only production append path and the sole owner of the live State.
pub struct ProjectedStore {
    inner: Arc<ProjectedStoreInner>,
}

impl ProjectedStore {
    /// Opens a record, certifies its rebuildable read models, and hydrates Hot
    /// `State` from `space_entities` in a single pass. Untrusted caches are
    /// rebuilt from seq0 before this store admits any append.
    pub async fn open(record: Arc<Store>) -> Result<Arc<Self>, StoreError> {
        let metadata = record.projection_metadata().await?;
        match metadata.trust_and_hydrate() {
            HydratedProjectionTrust::Fresh => Self::from_state(record, State::default(), Seq::ZERO),
            HydratedProjectionTrust::Trusted(state) => {
                let state = *state;
                let wakeup_request =
                    crate::store::read::WakeupHydrationRequest::from_hot_state(&state);
                let wakeup_data = record.reader().wakeup_hydration(wakeup_request).await?;
                let wakeup = WakeupState::from_hot_and_projections(&state, &wakeup_data)
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, state, metadata.last_seq, wakeup)
            }
            HydratedProjectionTrust::Rebuild(reason) => {
                tracing::warn!(
                    target: "neha::startup",
                    event = "projection.rebuild",
                    reason,
                    "the projection trust markers failed; rebuilding from seq0"
                );
                let (mut state, seq) = record.rebuild_projections().await?;
                let wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
                state.evict_cold_history();
                Self::from_state_and_wakeup(record, state, seq, wakeup)
            }
        }
    }

    /// Adopts an already replayed State and its cursor.
    pub(crate) fn from_state(
        record: Arc<Store>,
        state: State,
        seq: Seq,
    ) -> Result<Arc<Self>, StoreError> {
        let wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
        Self::from_state_and_wakeup(record, state, seq, wakeup)
    }

    fn from_state_and_wakeup(
        record: Arc<Store>,
        state: State,
        seq: Seq,
        wakeup: WakeupState,
    ) -> Result<Arc<Self>, StoreError> {
        #[cfg(any(test, feature = "test-support"))]
        let attached = Arc::clone(&record);
        let fatal = Arc::new(FatalHandlers::default());
        let projected = Arc::new(Self {
            inner: Arc::new(ProjectedStoreInner {
                record,
                write_lock: tokio::sync::Mutex::new(()),
                cache: Arc::new(Mutex::new(ProjectionCache {
                    seq,
                    wakeup,
                    wakeup_dirty: false,
                    valid: true,
                })),
                state: SharedState::new(state, Arc::clone(&fatal)),
                publisher: RwLock::new(None),
                commit_reactor: RwLock::new(None),
                commit_observers: Mutex::new(Vec::new()),
                fatal,
                in_flight: Mutex::new(Vec::new()),
                published_seq: Mutex::new(seq),
                closed: AtomicBool::new(false),
                #[cfg(any(test, feature = "test-support"))]
                fail_after_apply: AtomicBool::new(false),
                #[cfg(any(test, feature = "test-support"))]
                before_state_write: Mutex::new(None),
                #[cfg(any(test, feature = "test-support"))]
                fail_next_checkpoint: AtomicBool::new(false),
            }),
        });
        #[cfg(any(test, feature = "test-support"))]
        attached.attach_projected_for_test(&projected);
        Ok(projected)
    }

    /// Returns the record handle used for reads and non-event writes.
    pub fn record(&self) -> Arc<Store> {
        Arc::clone(&self.inner.record)
    }

    /// Returns the one State handle shared with commands, runs, and screens.
    pub fn shared_state(&self) -> SharedState {
        self.inner.state.clone()
    }

    /// Pauses one test append immediately before it takes the Hot State write lock.
    #[cfg(test)]
    pub(crate) fn pause_before_state_write_for_test(
        &self,
        reached: tokio::sync::mpsc::UnboundedSender<()>,
        release: Arc<tokio::sync::Barrier>,
    ) {
        *self
            .inner
            .before_state_write
            .lock()
            .expect("before-state-write test hook") =
            Some(Arc::new(BeforeStateWrite { reached, release }));
    }

    /// Advances only the cursor after a synthetic raw Record append.
    ///
    /// Record contract and server fixtures keep the old raw-append contract:
    /// they apply the returned events to the shared State themselves. The next
    /// production plan rebuilds the small wakeup cache from that State.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn advance_raw_append_for_test(&self, events: &[Event]) {
        let Some(seq) = events.last().map(|event| event.seq) else {
            return;
        };
        let mut cache = self.inner.cache.lock().expect("projection cache");
        cache.seq = seq;
        cache.wakeup_dirty = true;
    }

    /// Installs the internal bus and live fanout used after a successful commit.
    pub(crate) fn set_publisher(&self, publisher: Arc<dyn EventPublisher>) {
        let mut slot = self.inner.publisher.write().expect("projection publisher");
        *slot = Some(publisher);
    }

    /// Installs the pre-commit policy reactor that derives follow-up drafts
    /// inside the serialized write lock before commit planning.
    pub(crate) fn set_commit_reactor(&self, reactor: CommitReactor) {
        let mut slot = self.inner.commit_reactor.write().expect("commit reactor");
        *slot = Some(reactor);
    }

    /// Adds a best-effort process-local observer for newly committed events.
    pub(crate) fn add_commit_observer(&self, observer: CommitObserver) {
        self.inner
            .commit_observers
            .lock()
            .expect("commit observers")
            .push(observer);
    }

    /// Installs the synchronous fatal-close hook for this Space.
    pub(crate) fn set_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        self.inner.fatal.set(handler);
    }

    /// Injects a post-COMMIT projection failure after the State was applied.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fail_after_apply_for_test(&self) {
        self.inner.fail_after_apply.store(true, Ordering::SeqCst);
    }

    /// Adds a synchronous fatal-close hook without replacing the server signal.
    pub(crate) fn add_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        self.inner.fatal.add(handler);
    }

    /// Starts one owned commit task and returns its result to the caller.
    ///
    /// The task is spawned before the returned future is polled. Dropping or
    /// cancelling that future therefore cannot cancel a commit already admitted
    /// by this store.
    pub fn append(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'static, Result<AppendResult, StoreError>> {
        let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
        if self.inner.closed.load(Ordering::SeqCst) {
            return Box::pin(async { Err(StoreError::Closed) });
        }
        let inner = Arc::clone(&self.inner);
        let (reply, answer) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = inner.commit(request).await;
            let _ = reply.send(result);
        });
        in_flight.retain(|task| !task.is_finished());
        in_flight.push(task);
        drop(in_flight);

        let failed = Arc::clone(&self.inner);
        Box::pin(async move {
            answer.await.map_err(move |_| {
                failed.fail_fatal("the owned commit task ended without a result");
                StoreError::FatalProjection(
                    "the owned commit task ended without a result".to_owned(),
                )
            })?
        })
    }

    /// Publishes each newly committed sequence at most once.
    ///
    /// Production appends publish inside [`ProjectedStore::append`]; this seam
    /// exists for raw fixture appends and tests that observe the fanout.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn publish_recorded(&self, events: &[Event]) {
        self.inner.publish_recorded(events, None);
    }

    /// Returns the applied cursor for tests and diagnostics.
    #[cfg(test)]
    pub(crate) fn seq(&self) -> Seq {
        self.inner.cache.lock().expect("projection cache").seq
    }

    /// Returns a snapshot of the small wakeup cache for equivalence tests.
    #[cfg(test)]
    pub(crate) fn wakeup(&self) -> WakeupState {
        self.inner
            .cache
            .lock()
            .expect("projection cache")
            .wakeup
            .clone()
    }

    /// Reports whether write admission on this projected store has closed.
    #[must_use]
    pub(crate) fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Stops admission and waits for every owned commit task to finish.
    pub(crate) async fn drain(&self) {
        let tasks = {
            let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
            self.inner.closed.store(true, Ordering::SeqCst);
            std::mem::take(&mut *in_flight)
        };
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Waits for owned commits without closing admission.
    #[cfg(test)]
    async fn wait_for_in_flight(&self) {
        let tasks = {
            let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
            std::mem::take(&mut *in_flight)
        };
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Closes admission without waiting, for drain/admission race tests.
    #[cfg(test)]
    fn close_gate_for_test(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
    }

    /// Updates the wakeup index and verifies projection continuity in O(1),
    /// then releases the record without cloning or serializing State.
    pub async fn checkpoint(&self) -> Result<(), StoreError> {
        self.checkpoint_with(false).await.map(|_| ())
    }

    /// Checkpoints a Space that is being handed to another owner.
    ///
    /// Returns whether unfinished Run work existed. When it did, the
    /// checkpoint records a due-now wakeup so the wake scanner recovers the
    /// Space even when the old owner's fire-and-forget wake never arrives. An
    /// ordinary [`Self::checkpoint`] reads the record's own schedule and never
    /// forces one. The drain checkpoint writes the wakeup and releases the
    /// writer lease in one transaction, so a crash leaves both or neither.
    pub(crate) async fn checkpoint_for_drain(&self) -> Result<bool, StoreError> {
        self.checkpoint_with(true).await
    }

    /// Makes the next checkpoint fail before it writes, for drain tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fail_next_checkpoint_for_test(&self) {
        self.inner
            .fail_next_checkpoint
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Settles a handoff whose checkpoint could not verify the projection.
    ///
    /// The old owner is going away either way, so this writes a due-now wakeup
    /// and releases the writer lease in one transaction without the continuity
    /// check that failed. A failed checkpoint therefore cannot leave the next
    /// owner without a due-now wake and a released lease; a new owner rebuilds
    /// the projection. Returns an error only when this transaction could not
    /// commit, which the caller must treat as a lease-expiry fallback.
    pub(crate) async fn settle_handoff(&self) -> Result<(), StoreError> {
        self.drain().await;
        self.inner.record.settle_handoff(Timestamp::now()).await
    }

    async fn checkpoint_with(&self, drain: bool) -> Result<bool, StoreError> {
        self.drain().await;
        #[cfg(any(test, feature = "test-support"))]
        if self
            .inner
            .fail_next_checkpoint
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StoreError::Corrupt(
                "the checkpoint was refused for a test".to_owned(),
            ));
        }
        let now = Timestamp::now();
        let checkpoint = (|| {
            let state =
                self.inner.state.read().map_err(|_| {
                    StoreError::FatalProjection("the Space state is locked".to_owned())
                })?;
            let mut cache = self.inner.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            if !cache.valid {
                return Err(StoreError::FatalProjection(
                    "the live projection is invalid".to_owned(),
                ));
            }
            if cache.wakeup_dirty {
                cache.wakeup = WakeupState::from_state(&state).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
                cache.wakeup_dirty = false;
            }
            let next = if drain {
                cache.wakeup.next_wakeup_at_for_drain(&state, now)
            } else {
                cache.wakeup.next_wakeup_at(&*state, now)
            };
            let unfinished = drain && crate::state::wakeup::has_unfinished_work(&state);
            let bots_to_check = if drain && !unfinished {
                state.bots.keys().copied().collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            Ok::<_, StoreError>((cache.seq, next, unfinished, bots_to_check))
        })();
        let (seq, mut next_wakeup_at, mut unfinished, bots_to_check) = match checkpoint {
            Ok(checkpoint) => checkpoint,
            Err(error) => {
                // A drain checkpoint's release belongs to `settle_handoff`,
                // which writes the due-now wakeup and releases in one
                // transaction. Closing here would release the lease first and
                // make the settle unable to publish the wakeup at all. An
                // ordinary checkpoint still closes as before.
                if !drain {
                    let _ = self.inner.record.close_without_checkpoint().await;
                }
                return Err(error);
            }
        };
        // Terminal Subagent Runs are evicted from Hot `state.runs` on commit;
        // check `proj_runs` through its partial pending-delivery index so an
        // undelivered finished Subagent still publishes a due-now wakeup and
        // wakes the next Owner.
        if drain && !unfinished && !bots_to_check.is_empty() {
            for bot in bots_to_check {
                let pending = self
                    .inner
                    .record
                    .reader()
                    .pending_deliveries(crate::store::read::PendingDeliveryQuery {
                        bot,
                        chat: None,
                        acting: None,
                        cancelled: false,
                    })
                    .await?;
                let has_pending = {
                    let state = self.inner.state.read().map_err(|_| {
                        StoreError::FatalProjection("the Space state is locked".to_owned())
                    })?;
                    pending.iter().any(|child| {
                        state.bots.contains_key(&child.bot)
                            && (state.chats.contains_key(&child.chat)
                                || state.groups.contains_key(&child.chat))
                    })
                };
                if has_pending {
                    unfinished = true;
                    next_wakeup_at = Some(next_wakeup_at.map_or(now, |at| at.min(now)));
                    break;
                }
            }
        }
        if drain {
            self.inner
                .record
                .close_projected_releasing_lease(seq, next_wakeup_at)
                .await?;
        } else {
            self.inner
                .record
                .close_projected(seq, next_wakeup_at)
                .await?;
        }
        Ok(unfinished)
    }

    /// Passivation uses the same single final checkpoint as ordinary shutdown.
    pub(crate) async fn prepare_passivation(&self) -> Result<(), StoreError> {
        self.checkpoint().await
    }

    /// Returns the earliest Standing Work deadline from the incremental
    /// `WakeupState` cache without scanning `State::runs` or
    /// `State::standing_firings`.
    pub(crate) fn next_standing_wake(
        &self,
        now: Timestamp,
    ) -> Result<Option<Timestamp>, StoreError> {
        let state = self
            .inner
            .state
            .read()
            .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
        let mut cache = self.inner.cache.lock().map_err(|_| {
            StoreError::FatalProjection("the projection cache is locked".to_owned())
        })?;
        if !cache.valid {
            return Err(StoreError::FatalProjection(
                "the live projection is invalid".to_owned(),
            ));
        }
        if cache.wakeup_dirty {
            cache.wakeup = WakeupState::from_state(&state).map_err(|error| {
                StoreError::FatalProjection(format!(
                    "the wakeup cache could not follow synthetic record events: {error}"
                ))
            })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.next_standing_wake(&*state, now))
    }

    /// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
    pub(crate) async fn usage_records(
        &self,
        acting_user: Option<neha::id::Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> Result<Vec<crate::store::rows::UsageRecordRow>, StoreError> {
        self.inner
            .record
            .usage_records(acting_user, since_micros, exclude_personal)
            .await
    }

    /// Sums one Member's Space-provided (Space + Deployment) spend in `month_key`.
    pub(crate) async fn member_month_space_spend(
        &self,
        user: neha::id::Id,
        month_key: &str,
    ) -> Result<u64, StoreError> {
        self.inner
            .record
            .member_month_space_spend(user, month_key)
            .await
    }

    /// Sums every Member's Space-provided spend in `month_key`.
    pub(crate) async fn all_members_month_space_spend(
        &self,
        month_key: &str,
    ) -> Result<std::collections::HashMap<neha::id::Id, u64>, StoreError> {
        self.inner
            .record
            .all_members_month_space_spend(month_key)
            .await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub(crate) async fn run_costs(
        &self,
        runs: &[neha::id::Id],
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::store::rows::RunCostTotals>,
        StoreError,
    > {
        self.inner.record.run_costs(runs).await
    }

    /// Reads the Space's monthly Member quota policy and optional Deployment default.
    pub(crate) async fn quota_policy(
        &self,
    ) -> Result<crate::store::rows::StoredQuotaPolicy, StoreError> {
        self.inner.record.quota_policy().await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    pub(crate) async fn set_quota_policy_with_command(
        &self,
        write: crate::store::QuotaPolicyWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_quota_policy_with_command(write, command, fingerprint, result)
            .await
    }

    /// Lists all per-Member monthly quota overrides.
    pub(crate) async fn member_quotas(
        &self,
    ) -> Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError> {
        self.inner.record.member_quotas().await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    pub(crate) async fn set_member_quota_with_command(
        &self,
        write: crate::store::MemberQuotaWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_member_quota_with_command(write, command, fingerprint, result)
            .await
    }
}

impl ProjectedStoreInner {
    fn publish_recorded(
        &self,
        events: &[Event],
        routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
    ) {
        let publisher = self.publisher.read().expect("projection publisher").clone();
        let mut published = self.published_seq.lock().expect("published cursor");
        for event in events {
            if event.seq <= *published {
                continue;
            }
            if let Some(publisher) = &publisher {
                publisher.publish(std::slice::from_ref(event), routing);
            }
            *published = event.seq;
        }
    }

    async fn commit(
        self: Arc<Self>,
        mut request: AppendRequest,
    ) -> Result<AppendResult, StoreError> {
        let _write = self.write_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(StoreError::Closed);
        }
        let reactor = self.commit_reactor.read().expect("commit reactor").clone();
        if let Some(reactor) = reactor {
            request.events = reactor(&self.record, &self.state, request.events).await?;
        }
        // Every path that ends a Run removes its one-off Vault values in the
        // same transaction, whatever wrote the end: a stop, a deletion cascade,
        // an expiry, or the run's own finish. The rows are derived from the
        // events, after the reactor, so no caller can forget one.
        let mut finished_runs: Vec<Id> = Vec::new();
        for draft in &request.events {
            if draft.kind != neha::record::EventKind::RunFinished {
                continue;
            }
            let Some(run) = draft
                .data
                .get("run")
                .and_then(serde_json::Value::as_str)
                .and_then(|text| text.parse::<Id>().ok())
            else {
                continue;
            };
            if !finished_runs.contains(&run) {
                finished_runs.push(run);
            }
        }
        for run in finished_runs {
            crate::commit::add_ephemeral_vault_deletes(&self.state, run, &mut request.vault_writes);
        }
        let preload_request = {
            let state = self
                .state
                .read()
                .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
            let cache = self.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            if !cache.valid {
                return Err(StoreError::FatalProjection(
                    "the live projection is invalid".to_owned(),
                ));
            }
            crate::store::preload::PreloadRequest::for_batch(&state, cache.seq, &request.events)
        };
        let preload_batch = if preload_request.expected_seq > Seq::ZERO
            && preload_request.needs_projection_read()
        {
            match self.record.reader().preload(preload_request).await {
                Ok(batch) => Some(batch),
                Err(crate::store::preload::PreloadError::Unsupported) => None,
                Err(error) => return Err(StoreError::ProjectionRejected(error.to_string())),
            }
        } else {
            let watermark = preload_request.expected_seq;
            Some(crate::store::preload::PreloadBatch::empty_for_request(
                watermark,
                preload_request,
            ))
        };
        let state = self.state.clone();
        let cache = Arc::clone(&self.cache);
        let appended = self
            .record
            .append_planned(
                request,
                Box::new(move |expected_seq, events, now| {
                    let state = state.read().map_err(|_| {
                        StoreError::FatalProjection("the Space state is locked".to_owned())
                    })?;
                    let mut cache = cache.lock().map_err(|_| {
                        StoreError::FatalProjection("the projection cache is locked".to_owned())
                    })?;
                    if !cache.valid {
                        return Err(StoreError::FatalProjection(
                            "the live projection is invalid".to_owned(),
                        ));
                    }
                    if cache.seq != expected_seq {
                        return Err(StoreError::ProjectionRejected(format!(
                            "the record cursor is {expected_seq} but the projection is at {}",
                            cache.seq
                        )));
                    }
                    if cache.wakeup_dirty {
                        cache.wakeup = WakeupState::from_state(&state).map_err(|error| {
                            StoreError::ProjectionRejected(format!(
                                "the wakeup cache could not follow synthetic record events: {error}"
                            ))
                        })?;
                        cache.wakeup_dirty = false;
                    }
                    CommitPlan::build_with_preload(
                        &state,
                        expected_seq,
                        events.to_vec(),
                        &cache.wakeup,
                        now,
                        preload_batch.clone(),
                    )
                    .map_err(|error| StoreError::ProjectionRejected(error.to_string()))
                }),
            )
            .await;

        let appended = match appended {
            Ok(appended) => appended,
            Err(error @ (StoreError::FatalProjection(_) | StoreError::CommitUnknown(_))) => {
                self.fail_fatal(&error.to_string());
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let PlannedAppend { result, plan } = appended;
        let Some(plan) = plan else {
            return Ok(result);
        };

        let seq = result.events.last().map_or(Seq::ZERO, |event| event.seq);
        #[cfg(any(test, feature = "test-support"))]
        {
            let before_state_write = self
                .before_state_write
                .lock()
                .expect("before-state-write test hook")
                .clone();
            if let Some(before_state_write) = before_state_write {
                assert!(
                    self.state.write_is_held(),
                    "Hot State readers must block the append writer"
                );
                let _ = before_state_write.reached.send(());
                before_state_write.release.wait().await;
            }
        }
        let routing_meta = plan.routing_meta();
        let applied = (|| {
            let mut state = self
                .state
                .write()
                .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
            let mut cache = self.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            plan.apply(cache.seq, &mut state, &mut cache.wakeup)
                .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
            state.evict_cold_history();
            cache.seq = seq;
            Ok::<_, StoreError>(())
        })();
        if let Err(error) = applied {
            self.fail_fatal(&error.to_string());
            return Err(error);
        }
        let observers = self
            .commit_observers
            .lock()
            .expect("commit observers")
            .clone();
        for observer in observers {
            observer(&result.events);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_after_apply.swap(false, Ordering::SeqCst) {
            self.fail_fatal("injected post-COMMIT projection failure");
            return Err(StoreError::FatalProjection(
                "injected post-COMMIT projection failure".to_owned(),
            ));
        }
        self.publish_recorded(&result.events, routing_meta.as_ref());
        Ok(result)
    }

    fn fail_fatal(&self, reason: &str) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut cache) = self.cache.lock() {
            cache.valid = false;
        }
        tracing::error!(
            target: "neha::store",
            event = "projection.fatal",
            reason,
            "the committed projection is unavailable; this Space must restart"
        );
        self.fatal.trigger();
    }
}

impl Deref for ProjectedStore {
    type Target = Store;

    fn deref(&self) -> &Self::Target {
        &self.inner.record
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::Row;

    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind, StandingTrigger, StandingWorkAdded};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;
    use crate::home::Home;
    use crate::projection::ProjectionTrust;
    use crate::server::FanoutRouter;
    use crate::state::{BotView, ChatView, UserView};
    use crate::store::Projection;
    use crate::store::{ContinuationWrite, Store, VaultValueWrite};

    async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
        let directory = tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let record = Arc::new(Store::open(&home).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        (directory, record, projected)
    }

    #[tokio::test]
    async fn an_automation_attribution_survives_a_cold_open() {
        let (directory, _record, projected) = sqlite_store().await;
        let (chat, message, bot, user, computer, automation) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "automation-message".to_owned(),
                vec![
                    joined(user, "Ada"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(user),
                        json!({"computer": computer, "owner": user, "kind": "hosted",
                           "workspace": "/tmp/stretch"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(user),
                        json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer,
                           "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(user),
                        json!({"chat": chat, "owner": user, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": message,
                            "chat": chat,
                            "text": "Time to stretch",
                            "automation": {"id": automation, "name": "Stretch break"},
                        }),
                    )
                    .acting(user)
                    .at_version(4),
                ],
            ))
            .await
            .unwrap();
        drop(projected);

        let home = Home::open(directory.path()).unwrap();
        let record = Arc::new(Store::open(&home).await.unwrap());
        let reopened = ProjectedStore::open(record).await.unwrap();
        let messages = reopened
            .reader()
            .messages_after(chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0]
                .automation
                .as_ref()
                .map(|attribution| (attribution.id, attribution.name.as_str())),
            Some((automation, "Stretch break")),
            "the projection row keeps the attribution after a reopen"
        );
    }

    fn joined(user: Id, name: &str) -> EventDraft {
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": name, "is_admin": false}),
        )
    }

    struct TestPublisher {
        internal: tokio::sync::broadcast::Sender<Event>,
        state: crate::state::SharedState,
        fanout: Arc<FanoutRouter>,
    }

    impl EventPublisher for TestPublisher {
        fn publish(
            &self,
            events: &[Event],
            routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
        ) {
            crate::server::fanout::publish_with_routing(
                &self.internal,
                &self.state,
                &self.fanout,
                events,
                routing,
            );
        }
    }

    fn publisher(projected: &ProjectedStore) -> tokio::sync::broadcast::Receiver<Event> {
        let (events, receiver) = tokio::sync::broadcast::channel(64);
        projected.set_publisher(Arc::new(TestPublisher {
            internal: events,
            state: projected.shared_state(),
            fanout: Arc::new(FanoutRouter::default()),
        }));
        receiver
    }

    #[tokio::test]
    async fn a_poisoned_hot_state_closes_the_space_through_the_store_handler() {
        let (_directory, _record, projected) = sqlite_store().await;
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        projected.set_fatal_handler(Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        let shared = projected.shared_state();
        let poisoner = shared.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the Hot state");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");

        assert!(shared.read().is_err());
        assert!(projected.shared_state().read().is_err());
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the store and the Hot state share one fatal-close path"
        );
    }

    #[tokio::test]
    async fn sqlite_append_applies_once_and_a_retry_does_not_publish_twice() {
        let (_directory, record, projected) = sqlite_store().await;
        let mut events = publisher(&projected);
        let user = Id::new();
        let request = AppendRequest::new(Id::new(), "join".to_owned(), vec![joined(user, "Ada")]);

        let appended = projected.append(request.clone()).await.unwrap();
        assert!(!appended.existing);
        assert_eq!(appended.events[0].seq, Seq::from_i64(1).unwrap());
        assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(events.recv().await.unwrap().seq, appended.events[0].seq);

        let repeated = projected.append(request).await.unwrap();
        assert!(repeated.existing);
        projected.publish_recorded(&repeated.events);
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn sqlite_append_writes_entities_atomically_and_retries_are_noops() {
        let (directory, record, projected) = sqlite_store().await;
        let url = format!(
            "sqlite://{}",
            directory
                .path()
                .join("db")
                .join(crate::SPACE_DATABASE_FILE)
                .display()
        );
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let user = Id::new();
        let request = AppendRequest::new(
            Id::new(),
            "entity:join".to_owned(),
            vec![joined(user, "Ada")],
        );
        projected.append(request.clone()).await.unwrap();

        let rows = sqlx::query(
            "SELECT kind, entity_id, dto_version, data_json, updated_seq FROM space_entities \
             ORDER BY kind, entity_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        let user_row = rows
            .iter()
            .find(|row| row.get::<String, _>("kind") == "user")
            .unwrap();
        assert_eq!(user_row.get::<String, _>("entity_id"), user.to_string());
        assert_eq!(user_row.get::<i64, _>("dto_version"), 1);
        assert_eq!(user_row.get::<i64, _>("updated_seq"), 1);
        let payload = crate::entities::EntityPayload::decode(
            crate::entities::EntityKindName::User,
            &user.to_string(),
            1,
            user_row.get::<String, _>("data_json").as_str(),
        )
        .unwrap();
        assert!(matches!(payload, crate::entities::EntityPayload::User(_)));
        let settings = rows
            .iter()
            .find(|row| row.get::<String, _>("kind") == "space_settings")
            .unwrap();
        assert_eq!(settings.get::<String, _>("entity_id"), "singleton");

        let repeated = projected.append(request).await.unwrap();
        assert!(repeated.existing);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);

        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_entity_write BEFORE INSERT ON space_entities \
             BEGIN SELECT RAISE(ABORT, 'injected entity failure'); END",
        )
        .execute(&pool)
        .await
        .unwrap();
        let failing = AppendRequest::new(
            Id::new(),
            "entity:rollback".to_owned(),
            vec![joined(Id::new(), "Grace")],
        );
        assert!(projected.append(failing.clone()).await.is_err());
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        for table in ["events", "commands", "space_entities"] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            let expected = match table {
                "events" | "commands" => 1,
                _ => 2,
            };
            assert_eq!(count, expected, "{table} changed across rollback");
        }
        sqlx::query("DROP TRIGGER reject_entity_write")
            .execute(&pool)
            .await
            .unwrap();
        let appended = projected.append(failing).await.unwrap();
        assert_eq!(appended.events[0].seq, Seq::from_i64(2).unwrap());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 3);
        pool.close().await;
    }

    #[tokio::test]
    async fn trusted_open_fails_closed_when_page_acl_shadow_parity_drifts() {
        let (directory, _record, projected) = sqlite_store().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let page = Id::new();
        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({
                    "page": page,
                    "owner": owner,
                    "bot": bot,
                    "source_chat": chat,
                    "title": "Report",
                }),
            )
            .acting(owner),
        ];
        projected
            .append(AppendRequest::new(
                Id::new(),
                "page-acl-shadow".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        projected.checkpoint().await.unwrap();
        drop(projected);

        let url = format!(
            "sqlite://{}",
            directory
                .path()
                .join("db")
                .join(crate::SPACE_DATABASE_FILE)
                .display()
        );
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        sqlx::query("UPDATE proj_pages SET access = '{not-valid-json' WHERE page_id = ?")
            .bind(page.to_string())
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let home = Home::open(directory.path()).unwrap();
        let record = Arc::new(Store::open(&home).await.unwrap());
        let metadata = record.projection_metadata().await.unwrap();
        assert!(
            matches!(metadata.trust(), ProjectionTrust::Rebuild(ref reason) if reason.contains("proj_pages")),
            "a corrupt Page ACL projection row must refuse trusted open: {:?}",
            metadata.trust()
        );
        let reopened = ProjectedStore::open(record).await.unwrap();
        let shared = reopened.shared_state();
        let state = shared.read().unwrap();
        assert_eq!(state.page_acls[&page].owner, owner);
        assert!(state.pages.is_empty());
    }

    #[tokio::test]
    async fn sqlite_entity_writer_chunks_at_the_bind_limit() {
        let (directory, _record, projected) = sqlite_store().await;
        let users = (0..250).map(|_| Id::new()).collect::<Vec<_>>();
        let events = users
            .iter()
            .enumerate()
            .map(|(index, user)| joined(*user, &format!("User {index}")))
            .collect();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:chunked".to_owned(),
                events,
            ))
            .await
            .unwrap();
        let url = format!(
            "sqlite://{}",
            directory
                .path()
                .join("db")
                .join(crate::SPACE_DATABASE_FILE)
                .display()
        );
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 251);
        let settings_seq: i64 = sqlx::query_scalar(
            "SELECT updated_seq FROM space_entities WHERE kind = 'space_settings'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(settings_seq, 250);
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_entity_delete_failure_rolls_back_the_whole_append() {
        let (directory, record, projected) = sqlite_store().await;
        let owner = Id::new();
        let skill = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:delete-setup".to_owned(),
                vec![
                    joined(owner, "Owner"),
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(owner),
                        json!({
                            "skill": skill,
                            "library": "space",
                            "name": "sample-skill",
                            "description": "A sample skill",
                            "body": "Do the sample work."
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        let url = format!(
            "sqlite://{}",
            directory
                .path()
                .join("db")
                .join(crate::SPACE_DATABASE_FILE)
                .display()
        );
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_entity_delete BEFORE DELETE ON space_entities \
             BEGIN SELECT RAISE(ABORT, 'injected entity delete failure'); END",
        )
        .execute(&pool)
        .await
        .unwrap();
        let failing = AppendRequest::new(
            Id::new(),
            "entity:delete-rollback".to_owned(),
            vec![EventDraft::new(
                EventKind::SkillRemoved,
                Author::User(owner),
                json!({"skill":skill}),
            )],
        );
        assert!(projected.append(failing.clone()).await.is_err());
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        for table in ["events", "commands", "space_entities"] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            let expected = match table {
                "events" => 2,
                "commands" => 1,
                _ => 3,
            };
            assert_eq!(count, expected, "{table} changed across delete rollback");
        }
        sqlx::query("DROP TRIGGER reject_entity_delete")
            .execute(&pool)
            .await
            .unwrap();
        let appended = projected.append(failing).await.unwrap();
        assert_eq!(appended.events[0].seq, Seq::from_i64(3).unwrap());
        let skill_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE kind = 'skill' AND entity_id = ?",
        )
        .bind(skill.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(skill_rows, 0);
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_bot_user_and_group_deletes_cascade_entity_rows() {
        async fn count(pool: &sqlx::sqlite::SqlitePool, kind: &str) -> i64 {
            sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = ?")
                .bind(kind)
                .fetch_one(pool)
                .await
                .unwrap()
        }

        let (directory, _record, projected) = sqlite_store().await;
        let owner = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-owner".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                )],
            ))
            .await
            .unwrap();

        let url = format!(
            "sqlite://{}",
            directory
                .path()
                .join("db")
                .join(crate::SPACE_DATABASE_FILE)
                .display()
        );
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();

        let bot = Id::new();
        let chat = Id::new();
        let bot_computer = Id::new();
        let bot_skill = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-bot-setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer":bot_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/bot"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot":bot,"owner":owner,"name":"Scout","computer":bot_computer,"chat":chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat":chat,"owner":owner,"bot":bot}),
                    ),
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(owner),
                        json!({"skill":bot_skill,"library":"bot","bot":bot,"name":"bot-skill","description":"Bot skill","body":"Body"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        for kind in ["bot", "chat", "skill"] {
            assert_eq!(count(&pool, kind).await, 1, "{kind} setup row is absent");
        }
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-bot-delete".to_owned(),
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot":bot,"deleted_by":owner,"groups":[]}),
                )],
            ))
            .await
            .unwrap();
        for kind in ["bot", "chat", "skill"] {
            assert_eq!(count(&pool, kind).await, 0, "{kind} survived BotDeleted");
        }
        assert_eq!(count(&pool, "computer").await, 1);

        let member = Id::new();
        let member_computer = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-user-setup".to_owned(),
                vec![
                    joined(member, "Member"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(member),
                        json!({"computer":member_computer,"owner":member,"kind":"hosted","workspace":"/tmp/member"}),
                    ),
                    EventDraft::new(
                        EventKind::NotificationMuted,
                        Author::User(member),
                        json!({"user":member,"scope":{"kind":"space"},"muted":true}),
                    ),
                    EventDraft::new(
                        EventKind::UserInFlightMode,
                        Author::User(member),
                        json!({"user":member,"in_flight_mode":"queue"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(count(&pool, "user").await, 2);
        assert_eq!(count(&pool, "computer").await, 2);
        assert_eq!(count(&pool, "notification_mute").await, 1);
        assert_eq!(count(&pool, "in_flight_mode").await, 1);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-user-delete".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserRemoved,
                    Author::User(member),
                    json!({"user":member,"owner":owner}),
                )],
            ))
            .await
            .unwrap();

        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-group-setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group":group,"owner":owner,"name":"Team"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":root,"chat":group,"text":"Task root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task":task,"group":group,"root_message":root,"owner":owner,"state":"ready"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(count(&pool, "group").await, 1);
        assert_eq!(count(&pool, "task").await, 0);
        let proj_tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_tasks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(proj_tasks, 1);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-group-delete".to_owned(),
                vec![EventDraft::new(
                    EventKind::GroupDeleted,
                    Author::User(owner),
                    json!({"group":group,"deleted_by":owner,"members":[owner],"was_public":false}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(count(&pool, "user").await, 1);
        assert_eq!(count(&pool, "computer").await, 1);
        assert_eq!(count(&pool, "notification_mute").await, 0);
        assert_eq!(count(&pool, "in_flight_mode").await, 0);
        assert_eq!(count(&pool, "group").await, 0);
        assert_eq!(count(&pool, "task").await, 0);
        let proj_tasks_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_tasks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(proj_tasks_after, 1);
        pool.close().await;
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_projected_append_orders_work_and_refuses_before_commit() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let mut events = publisher(&projected);
        let user = Id::new();
        let request = AppendRequest::new(Id::new(), "join".to_owned(), vec![joined(user, "Ada")]);

        let appended = projected.append(request.clone()).await.unwrap();
        assert!(!appended.existing);
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(events.recv().await.unwrap().seq, appended.events[0].seq);
        let marker: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker.as_deref(),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION)
        );
        let repeated = projected.append(request).await.unwrap();
        assert!(repeated.existing);
        let marker_after_retry: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker_after_retry.as_deref(),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION)
        );
        projected.publish_recorded(&repeated.events);
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert!(events.try_recv().is_err());

        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        let before_wakeup = projected.wakeup();
        let error = projected
            .append(AppendRequest::new(
                Id::new(),
                "join:duplicate".to_owned(),
                vec![joined(user, "Ada again")],
            ))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::ProjectionRejected(_)));
        record.refuse_next_append_before_commit_for_test("join:rollback");
        assert!(
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "join:rollback".to_owned(),
                    vec![joined(Id::new(), "Grace")],
                ))
                .await
                .is_err()
        );
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        let marker_after_rollback: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker_after_rollback.as_deref(),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION)
        );
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        assert!(events.try_recv().is_err());

        let mut tasks = Vec::new();
        for index in 0..8 {
            let projected = Arc::clone(&projected);
            tasks.push(tokio::spawn(async move {
                let user = Id::new();
                let appended = projected
                    .append(AppendRequest::new(
                        Id::new(),
                        format!("join:concurrent:{index}"),
                        vec![joined(user, &format!("User {index}"))],
                    ))
                    .await
                    .unwrap();
                (appended.events[0].seq, user)
            }));
        }
        let mut appended = Vec::new();
        for task in tasks {
            appended.push(task.await.unwrap());
        }
        appended.sort_by_key(|(seq, _)| *seq);
        assert_eq!(
            appended.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            (2..=9)
                .map(|seq| Seq::from_i64(seq).unwrap())
                .collect::<Vec<_>>()
        );
        for (seq, _) in appended {
            assert_eq!(events.recv().await.unwrap().seq, seq);
        }
        assert!(events.try_recv().is_err());
        projected.checkpoint().await.unwrap();
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_entity_writes_are_atomic_and_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let user = Id::new();
        let request = AppendRequest::new(
            Id::new(),
            "entity:join".to_owned(),
            vec![joined(user, "Ada")],
        );
        projected.append(request.clone()).await.unwrap();

        struct CountRow {
            count: i64,
        }
        impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for CountRow {
            fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                Ok(Self {
                    count: row.try_get("count")?,
                })
            }
        }
        let row: CountRow = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_as("SELECT COUNT(*) AS count FROM space_entities")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(row.count, 2);
        let wrong_space: i64 = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, Id::new())
                .await
                .unwrap();
            sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(wrong_space, 0, "RLS must hide another Space's entities");
        assert!(projected.append(request).await.unwrap().existing);
        let row: CountRow = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_as("SELECT COUNT(*) AS count FROM space_entities")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(row.count, 2);

        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        let before_wakeup = projected.wakeup();
        sqlx::query(sqlx::AssertSqlSafe(
            "CREATE FUNCTION reject_entity_write() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN RAISE EXCEPTION 'injected entity failure'; END; $$",
        ))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(
            "CREATE TRIGGER reject_entity_write BEFORE INSERT OR UPDATE ON space_entities \
             FOR EACH ROW EXECUTE FUNCTION reject_entity_write()",
        ))
        .execute(&admin)
        .await
        .unwrap();
        let failing = AppendRequest::new(
            Id::new(),
            "entity:rollback".to_owned(),
            vec![joined(Id::new(), "Grace")],
        );
        assert!(projected.append(failing.clone()).await.is_err());
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        for table in ["events", "commands", "space_entities"] {
            let count: i64 = {
                let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                    .await
                    .unwrap();
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap()
            };
            let expected = match table {
                "events" | "commands" => 1,
                _ => 2,
            };
            assert_eq!(count, expected, "{table} changed across rollback");
        }
        sqlx::query("DROP TRIGGER reject_entity_write ON space_entities")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION reject_entity_write()")
            .execute(&admin)
            .await
            .unwrap();
        let appended = projected.append(failing).await.unwrap();
        assert_eq!(appended.events[0].seq, Seq::from_i64(2).unwrap());
        admin.close().await;
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_run_finished_deletes_children_under_non_c_collation() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let command = Id::new();
        let message = Id::new();
        let run = Id::new();
        let action = Id::new();
        let steer = Id::new();
        let run_data = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": command,
            "message": message,
        });
        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:run-children".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name":"Owner","is_admin":true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat":chat,"owner":owner,"bot":bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":message,"chat":chat,"text":"Start"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                        .acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data)
                        .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":steer,"chat":chat,"text":"Steer"}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run":run,"message":steer}),
                    ),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"content":"Working","calls":[]}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"tool_calls":1}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run":run,
                            "step":1,
                            "action":action,
                            "tool":"shell",
                            "arguments":{"command":"true"},
                            "skipped":[{"call":"skip","text":"skipped","index":0}]
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"action":action,"tool":"shell","status":"succeeded","output":"ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MemoryAnswered,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"call":"memory-call","answer":"remembered"}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

        let tuple_kinds = [
            "run_reply",
            "run_steer",
            "run_answer",
            "reply_seq",
            "wait_skip",
        ];
        let prefix = format!("[\"{run}\",");
        let pattern = format!("{prefix}%");
        {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for kind in tuple_kinds {
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM space_entities WHERE kind = $1 AND entity_id LIKE $2",
                )
                .bind(kind)
                .bind(&pattern)
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, 1, "{kind} child was not materialized");
            }
            let retired_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities WHERE kind IN ('run_step', 'run_action')",
            )
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(retired_count, 0);
        }

        sqlx::query(sqlx::AssertSqlSafe(
            "CREATE COLLATION neha_test_en_us (provider = icu, locale = 'en-US')",
        ))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(
            "ALTER TABLE space_entities ALTER COLUMN entity_id TYPE TEXT COLLATE neha_test_en_us",
        ))
        .execute(&admin)
        .await
        .unwrap();
        let collation: String = sqlx::query_scalar(
            "SELECT collation_name FROM information_schema.columns \
             WHERE table_schema = $1 AND table_name = 'space_entities' AND column_name = 'entity_id'",
        )
        .bind(&schema)
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(collation, "neha_test_en_us");
        let index_definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'space_entities_entity_c'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            index_definition.contains("COLLATE \"C\""),
            "{index_definition}"
        );

        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_entities \
                 (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 SELECT $1, 'run_reply', '[\"decoy-' || g || '\",1]', 1, '{}', 1 \
                 FROM generate_series(1, 1200) AS g",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        sqlx::query("ANALYZE space_entities")
            .execute(&admin)
            .await
            .unwrap();

        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query("SET LOCAL enable_seqscan = off")
                .execute(tx.conn_mut())
                .await
                .unwrap();
            // Match the writer's transaction-local custom planning. Generic plans
            // have chosen a kind-wide Filter on supported PostgreSQL versions.
            sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
                .execute(tx.conn_mut())
                .await
                .unwrap();
            let upper = format!("[\"{run}\"-");
            let prepare_sql = format!(
                "PREPARE entity_child_delete_test(uuid, text, text, text) AS {}",
                crate::entities::RUN_CHILDREN_DELETE_SQL
            );
            sqlx::query(sqlx::AssertSqlSafe(prepare_sql.as_str()))
                .execute(tx.conn_mut())
                .await
                .unwrap();
            let literal =
                |text: &str| format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"));
            let execute_sql = format!(
                "EXECUTE entity_child_delete_test({}, {}, {}, {})",
                literal(space.as_uuid().to_string().as_str()),
                literal("run_reply"),
                literal(&prefix),
                literal(&upper)
            );
            sqlx::query("SAVEPOINT entity_plan_probe")
                .execute(tx.conn_mut())
                .await
                .unwrap();
            for _ in 0..5 {
                sqlx::query(sqlx::AssertSqlSafe(execute_sql.as_str()))
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
            }
            sqlx::query("ROLLBACK TO SAVEPOINT entity_plan_probe")
                .execute(tx.conn_mut())
                .await
                .unwrap();
            let plan_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (FORMAT TEXT) {execute_sql}"
            )))
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            let plan = plan_rows
                .iter()
                .map(|row| row.get::<String, _>("QUERY PLAN"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(plan.contains("space_entities_entity_c"), "{plan}");
            let index_cond = plan
                .lines()
                .find(|line| line.contains("Index Cond"))
                .unwrap_or_else(|| panic!("missing Index Cond:\n{plan}"));
            assert!(index_cond.contains("entity_id"), "{plan}");
            assert!(
                !plan
                    .lines()
                    .any(|line| line.contains("Filter:") && line.contains("entity_id")),
                "{plan}"
            );
            tx.commit().await.unwrap();
        }

        projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:run-finished".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run":run,"status":"succeeded"}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for kind in tuple_kinds {
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM space_entities WHERE kind = $1 AND entity_id LIKE $2",
                )
                .bind(kind)
                .bind(&pattern)
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, 0, "{kind} child survived RunFinished");
            }
            let active_run_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities WHERE kind = 'active_run' AND entity_id = $1",
            )
            .bind(run.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(active_run_count, 0, "active_run survived RunFinished");
            let decoys: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities WHERE kind = 'run_reply' \
                 AND entity_id LIKE '[\"decoy-%'",
            )
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(decoys, 1200, "prefix delete must keep unrelated rows");
        }
        admin.close().await;
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_five_thousand_events_write_zero_cbor_snapshots_and_reopen_from_entities() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let user = Id::new();
        let mut drafts = (0..4_999)
            .map(|_| EventDraft::new(EventKind::InvitationChanged, Author::User(user), json!({})))
            .collect::<Vec<_>>();
        drafts.push(joined(user, "Ada"));
        projected
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:boundary".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        for table in crate::postgres::RETIRED_SPACE_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&*pool)
                .await
                .unwrap();
            assert!(
                !present,
                "fresh schema 39 baseline must not create retired {table}"
            );
        }

        drop(projected);
        Arc::try_unwrap(record)
            .unwrap_or_else(|_| panic!("the record is still shared"))
            .close()
            .await
            .unwrap();
        let reopened = ProjectedStore::open(Arc::new(
            Store::open_postgres((*pool).clone(), space).await.unwrap(),
        ))
        .await
        .unwrap();
        let shared = reopened.shared_state();
        {
            let state = shared.read().unwrap();
            assert!(state.users.contains_key(&user));
            assert!(state.messages.is_empty());
        }
        reopened.checkpoint().await.unwrap();
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_passivation_checkpoints_the_latest_state_and_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let user = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let now = Timestamp::UNIX_EPOCH;
        let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
        let added = StandingWorkAdded {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: StandingTrigger::Schedule(neha::record::StandingSchedule {
                at: Some(due),
                ..Default::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "standing:add".to_owned(),
                    vec![
                        joined(user, "Ada"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(user),
                            json!({
                                "computer": computer,
                                "owner": user,
                                "name": "Laptop",
                                "kind": "local",
                                "workspace": "/tmp/ws",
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
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(user),
                            json!({
                                "chat": chat,
                                "owner": user,
                                "bot": bot,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::StandingWorkAdded,
                            Author::Bot(bot),
                            serde_json::to_value(added).unwrap(),
                        )
                        .acting(user),
                    ],
                )
                .with_at(now),
            )
            .await
            .unwrap();
        projected.prepare_passivation().await.unwrap();
        drop(projected);
        drop(record);

        let next_due: i64 = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(next_due, due.as_microseconds());
        let reopened = ProjectedStore::open(Arc::new(
            Store::open_postgres((*pool).clone(), space).await.unwrap(),
        ))
        .await
        .unwrap();
        assert_eq!(
            reopened.shared_state().read().unwrap().standing_work[&work].next_due,
            Some(due)
        );
        reopened.checkpoint().await.unwrap();
        let (state, seq) = crate::store::postgres::load_projection(&pool, space)
            .await
            .unwrap();
        assert_eq!(seq, Seq::from_i64(5).unwrap());
        assert_eq!(state.standing_work[&work].next_due, Some(due));
    }

    #[tokio::test]
    async fn precommit_refusal_and_rollback_leave_the_record_and_projection_unchanged() {
        let (_directory, record, projected) = sqlite_store().await;
        let mut events = publisher(&projected);
        let first = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "join:first".to_owned(),
                vec![joined(first, "Ada")],
            ))
            .await
            .unwrap();
        let _ = events.recv().await.unwrap();
        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        let before_wakeup = projected.wakeup();
        let before_seq = projected.seq();

        let error = projected
            .append(AppendRequest::new(
                Id::new(),
                "join:duplicate".to_owned(),
                vec![joined(first, "Ada again")],
            ))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::ProjectionRejected(_)));

        record.refuse_next_append_before_commit_for_test("join:rollback");
        let second = Id::new();
        assert!(
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "join:rollback".to_owned(),
                    vec![joined(second, "Grace")],
                ))
                .await
                .is_err()
        );

        assert_eq!(record.last_seq().await.unwrap(), before_seq);
        assert_eq!(projected.seq(), before_seq);
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn drain_rejects_an_admitted_append_still_waiting_for_the_write_lock() {
        let (_directory, record, projected) = sqlite_store().await;
        let write_lock = projected.inner.write_lock.lock().await;
        let pending = projected.append(AppendRequest::new(
            Id::new(),
            "join:queued".to_owned(),
            vec![joined(Id::new(), "Ada")],
        ));
        projected.close_gate_for_test();
        drop(write_lock);
        projected.drain().await;

        assert!(matches!(pending.await, Err(StoreError::Closed)));
        assert_eq!(record.last_seq().await.unwrap(), Seq::ZERO);
        assert_eq!(projected.seq(), Seq::ZERO);
    }

    #[tokio::test]
    async fn rollback_leaves_confirmations_continuations_and_vault_values_untouched() {
        let (_directory, record, projected) = sqlite_store().await;
        let first = Id::new();
        let confirmed = Id::new();
        projected
            .append(
                AppendRequest::new(
                    confirmed,
                    "join:first".to_owned(),
                    vec![joined(first, "Ada")],
                )
                .with_result(json!({"version": 1})),
            )
            .await
            .unwrap();
        let run = Id::new();
        let entry = Id::new();
        let request = AppendRequest::new(
            Id::new(),
            "rollback:all".to_owned(),
            vec![joined(Id::new(), "Grace")],
        )
        .with_confirmation(confirmed, json!({"version": 2}))
        .with_continuation(ContinuationWrite {
            run,
            step: 3,
            continuation: Some(neha_loop::Continuation {
                protocol: "openai".to_owned(),
                provider: "provider".to_owned(),
                model: "model".to_owned(),
                state: json!({"step": 3}),
            }),
        })
        .with_vault_writes(vec![VaultValueWrite::Upsert {
            entry,
            owner: first,
            sealed: Id::new(),
            ciphertext: vec![1, 2, 3],
        }]);
        record.refuse_next_append_before_commit_for_test("rollback:all");

        assert!(projected.append(request).await.is_err());
        assert_eq!(
            record.command(confirmed).await.unwrap().unwrap().result,
            Some(json!({"version": 1}))
        );
        assert!(record.continuation(run, 3).await.unwrap().is_none());
        assert!(record.vault_values_for(&[entry]).await.unwrap().is_empty());
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![first]
        );
    }

    #[test]
    fn append_sources_do_not_clone_the_full_state() {
        let projected = include_str!("projected.rs");
        let start = projected.find("async fn commit(").expect("commit function");
        let end = projected[start..]
            .find("fn fail_fatal(")
            .map(|offset| start + offset)
            .expect("fatal boundary");
        let commit = &projected[start..end];
        // The only allowed clone is the cheap SharedState handle moved into the
        // commit closure; HotControlState itself must never be cloned here.
        assert_eq!(
            commit
                .replace("self.state.clone()", "")
                .matches("state.clone()")
                .count(),
            0,
            "{commit}"
        );
        assert!(!commit.contains("State::clone"), "{commit}");

        let checkpoint_start = projected
            .find("pub(crate) async fn checkpoint(")
            .expect("checkpoint function");
        let checkpoint_end = projected[checkpoint_start..]
            .find("pub(crate) async fn prepare_passivation(")
            .map(|offset| checkpoint_start + offset)
            .expect("end of checkpoint");
        let checkpoint = &projected[checkpoint_start..checkpoint_end];
        assert_eq!(
            checkpoint.matches("state.clone()").count(),
            0,
            "{checkpoint}"
        );
        assert!(!checkpoint.contains("State::clone"), "{checkpoint}");

        let shared_append = include_str!("append.rs");
        assert!(!shared_append.contains("state.clone()"), "{shared_append}");
        assert!(!shared_append.contains("State::clone"), "{shared_append}");

        let postgres = include_str!("postgres.rs");
        let start = postgres.find("async fn append_inner(").expect("PG append");
        let end = postgres[start..]
            .find("async fn rebuild_projections_inner(")
            .map(|offset| start + offset)
            .expect("end of PG append");
        let append = &postgres[start..end];
        assert!(!append.contains("state.clone()"), "{append}");
        assert!(!append.contains("State::clone"), "{append}");

        let sqlite = include_str!("sqlite.rs");
        let start = sqlite
            .find("async fn append_inner(")
            .expect("SQLite append");
        let end = sqlite[start..]
            .find("impl RecordBackend for SqliteStore")
            .map(|offset| start + offset)
            .expect("end of SQLite append");
        let append = &sqlite[start..end];
        assert!(!append.contains("state.clone()"), "{append}");
        assert!(!append.contains("State::clone"), "{append}");
    }

    #[tokio::test]
    async fn concurrent_appends_keep_sequence_apply_and_publish_order() {
        let (_directory, record, projected) = sqlite_store().await;
        let mut events = publisher(&projected);
        let mut tasks = Vec::new();
        for index in 0..16 {
            let projected = Arc::clone(&projected);
            tasks.push(tokio::spawn(async move {
                let user = Id::new();
                let appended = projected
                    .append(AppendRequest::new(
                        Id::new(),
                        format!("join:{index}"),
                        vec![joined(user, &format!("User {index}"))],
                    ))
                    .await
                    .unwrap();
                (appended.events[0].seq, user)
            }));
        }
        let mut appended = Vec::new();
        for task in tasks {
            appended.push(task.await.unwrap());
        }
        appended.sort_by_key(|(seq, _)| *seq);
        assert_eq!(
            appended.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            (1..=16)
                .map(|seq| Seq::from_i64(seq).unwrap())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            appended.iter().map(|(_, user)| *user).collect::<Vec<_>>()
        );
        for (seq, _) in appended {
            assert_eq!(events.recv().await.unwrap().seq, seq);
        }
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(16).unwrap());
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn concurrent_readers_block_the_append_writer_until_released() {
        let (_directory, _record, projected) = sqlite_store().await;
        let shared = projected.shared_state();
        let reader_count = 4;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let release = Arc::new(std::sync::Barrier::new(reader_count + 1));
        let mut readers = Vec::new();
        for _ in 0..reader_count {
            let shared = shared.clone();
            let ready_tx = ready_tx.clone();
            let release = Arc::clone(&release);
            readers.push(std::thread::spawn(move || {
                let state = shared.read().unwrap();
                ready_tx.send(()).unwrap();
                release.wait();
                assert!(state.users.is_empty());
            }));
        }
        drop(ready_tx);
        for _ in 0..reader_count {
            ready_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        }
        assert!(
            shared.write_is_held(),
            "reader guards must block Hot State writes"
        );

        let (reached_tx, mut reached_rx) = tokio::sync::mpsc::unbounded_channel();
        let release_writer = Arc::new(tokio::sync::Barrier::new(2));
        projected.pause_before_state_write_for_test(reached_tx, Arc::clone(&release_writer));

        let writer = tokio::spawn({
            let projected = Arc::clone(&projected);
            async move {
                let user = Id::new();
                projected
                    .append(AppendRequest::new(
                        Id::new(),
                        "join:concurrent-readers".to_owned(),
                        vec![joined(user, "Ada")],
                    ))
                    .await
                    .unwrap();
                user
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), reached_rx.recv())
            .await
            .expect("writer did not reach the Hot State write boundary")
            .expect("writer closed the write-boundary signal");
        assert!(
            !writer.is_finished(),
            "writer must wait while readers still hold the Hot State"
        );
        release.wait();
        assert!(
            !writer.is_finished(),
            "writer must remain paused until the test releases it"
        );
        release_writer.wait().await;
        let user = tokio::time::timeout(std::time::Duration::from_secs(5), writer)
            .await
            .expect("writer did not finish after readers released the Hot State")
            .unwrap();
        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
    }

    #[tokio::test]
    async fn cancelling_the_caller_does_not_cancel_the_owned_commit() {
        let (_directory, record, projected) = sqlite_store().await;
        let mut events = publisher(&projected);
        let user = Id::new();
        drop(projected.append(AppendRequest::new(
            Id::new(),
            "join:cancelled-caller".to_owned(),
            vec![joined(user, "Ada")],
        )));

        projected.wait_for_in_flight().await;
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(events.recv().await.unwrap().seq, Seq::from_i64(1).unwrap());
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn standing_wakeup_from_the_plan_matches_the_full_state() {
        let (_directory, record, _projected) = sqlite_store().await;
        drop(_projected);
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let mut base = State::default();
        base.users.insert(
            user,
            UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
        base.bots.insert(
            bot,
            BotView {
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
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),
                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
        );
        base.chats.insert(
            chat,
            ChatView {
                id: chat,
                owner: user,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            },
        );
        let projected = ProjectedStore::from_state(record, base.clone(), Seq::ZERO).unwrap();
        let now = Timestamp::UNIX_EPOCH;
        let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
        let added = StandingWorkAdded {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: StandingTrigger::Schedule(neha::record::StandingSchedule {
                at: Some(due),
                ..Default::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        let appended = projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "standing:add".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::StandingWorkAdded,
                            Author::Bot(bot),
                            serde_json::to_value(added).unwrap(),
                        )
                        .acting(user),
                    ],
                )
                .with_at(now),
            )
            .await
            .unwrap();
        let mut direct = base;
        for event in &appended.events {
            direct.apply(event).unwrap();
        }
        assert_eq!(*projected.shared_state().read().unwrap(), direct);
        assert_eq!(
            projected.wakeup().next_wakeup_at(&direct, now),
            crate::state::schedule::next_wakeup_at(&direct, now)
        );
        assert_eq!(projected.wakeup().next_wakeup_at(&direct, now), Some(due));
    }

    #[tokio::test]
    async fn entities_only_open_evicts_cold_history_and_serves_preloaded_writes() {
        let (_directory, record, projected) = sqlite_store().await;
        let owner = Id::new();
        let member = Id::new();
        let outsider = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let dm = Id::new();
        let group = Id::new();
        let root_msg = Id::new();
        let reply_msg = Id::new();
        let finished_run = Id::new();
        let active_run = Id::new();
        let active_msg = Id::new();
        let page = Id::new();

        let (internal_tx, _) = tokio::sync::broadcast::channel(64);
        let fanout = Arc::new(crate::server::fanout::FanoutRouter::default());
        let member_conn = crate::server::fanout::ConnectionId::new();
        let outsider_conn = crate::server::fanout::ConnectionId::new();
        fanout.register(member_conn, member, Id::new(), Arc::default());
        fanout.register(outsider_conn, outsider, Id::new(), Arc::default());
        let mut member_queue = fanout.subscribe(member_conn, Arc::default()).unwrap();
        let mut outsider_queue = fanout.subscribe(outsider_conn, Arc::default()).unwrap();
        projected.set_publisher(Arc::new(TestPublisher {
            internal: internal_tx,
            state: projected.shared_state(),
            fanout: Arc::clone(&fanout),
        }));

        // 1. Seed users, bot, group, root message, and a Run that finishes.
        let t1 = Timestamp::from_microseconds(1_000_000).unwrap();
        let appended = projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "2c4b:seed".to_owned(),
                    vec![
                        joined(owner, "Owner"),
                        joined(member, "Member"),
                        joined(outsider, "Outsider"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "name": "Laptop",
                                "kind": "local",
                                "workspace": "/tmp/ws",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": dm,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupCreated,
                            Author::User(owner),
                            json!({
                                "group": group,
                                "owner": owner,
                                "name": "Team",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupMemberAdded,
                            Author::User(owner),
                            json!({
                                "group": group,
                                "member": { "kind": "user", "id": member },
                                "added_by": owner,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupMemberAdded,
                            Author::User(owner),
                            json!({
                                "group": group,
                                "member": { "kind": "bot", "id": bot },
                                "added_by": owner,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({
                                "message": root_msg,
                                "chat": group,
                                "text": "root topic",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": finished_run,
                                "chat": group,
                                "bot": bot,
                                "command": Id::new(),
                                "message": root_msg,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            json!({
                                "run": finished_run,
                                "chat": group,
                                "bot": bot,
                                "command": Id::new(),
                                "message": root_msg,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            json!({
                                "run": finished_run,
                                "status": "succeeded",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::PageCreated,
                            Author::Bot(bot),
                            json!({
                                "page": page,
                                "owner": owner,
                                "bot": bot,
                                "source_chat": group,
                                "title": "Draft",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::PageSaved,
                            Author::Bot(bot),
                            json!({
                                "page": page,
                                "version": 1,
                                "sha256": "0".repeat(64),
                                "size": 10,
                                "media_type": "text/html",
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(t1),
            )
            .await
            .unwrap();

        // CommitRoutingMeta retains routing for the evicted terminal Run so
        // live WS fanout delivers RunFinished to group members without falling
        // back to a Space-wide broadcast to non-members.
        let finish_seq = appended
            .events
            .iter()
            .find(|event| event.kind == EventKind::RunFinished)
            .unwrap()
            .seq;
        let mut member_saw_finish = false;
        while let Ok(item) = member_queue.receiver.try_recv() {
            if let crate::server::fanout::LiveItem::Event(event, _) = item
                && event.seq == finish_seq
            {
                member_saw_finish = true;
            }
        }
        assert!(member_saw_finish, "group member must receive RunFinished");
        while let Ok(item) = outsider_queue.receiver.try_recv() {
            if let crate::server::fanout::LiveItem::Event(event, _) = item {
                assert_ne!(
                    event.seq, finish_seq,
                    "outsider must not receive group RunFinished via Space-wide fallback"
                );
            }
        }

        // Hot state evicted cold history and the terminal Run immediately.
        {
            let shared = projected.shared_state();
            let hot = shared.read().unwrap();
            assert!(hot.messages.is_empty());
            assert!(hot.pages.is_empty());
            assert!(hot.group_threads.is_empty());
            assert!(!hot.runs.contains_key(&finished_run));
            assert!(hot.page_acls.contains_key(&page));
        }

        // 2. Subsequent writes over evicted Hot state succeed via SQL PreloadBatch:
        //    reply to the evicted root message, update and delete the evicted Page,
        //    and start an active Run whose last_activity must survive cold reopen.
        let t2 = Timestamp::from_microseconds(2_000_000).unwrap();
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "2c4b:preload-writes".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(member),
                            json!({
                                "message": reply_msg,
                                "chat": group,
                                "text": "threaded reply",
                                "reply_to": root_msg,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::PageSaved,
                            Author::Bot(bot),
                            json!({
                                "page": page,
                                "version": 2,
                                "sha256": "1".repeat(64),
                                "size": 12,
                                "media_type": "text/html",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::PageDeleted,
                            Author::User(owner),
                            json!({
                                "page": page,
                                "access": neha::record::PageAccess::Group,
                                "source_chat": group,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({
                                "message": active_msg,
                                "chat": group,
                                "text": "active prompt",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": active_run,
                                "chat": group,
                                "bot": bot,
                                "command": Id::new(),
                                "message": active_msg,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(t2),
            )
            .await
            .unwrap();

        assert!(projected.reader().page_by_id(page).await.unwrap().is_none());
        let threads = projected.reader().threads_for_group(group).await.unwrap();
        assert_eq!(threads.len(), 2);
        let root_thread = threads
            .iter()
            .find(|snapshot| snapshot.thread.id == root_msg)
            .expect("replied root message thread exists");
        assert_eq!(root_thread.thread.reply_count, 1);

        // 3. Cold reopen hydrates Hot control state from space_entities only,
        //    leaves cold history empty, and matches full event replay parity.
        drop(projected);
        let reopened = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let hydrated = reopened.shared_state().read().unwrap().clone();
        assert!(hydrated.messages.is_empty());
        assert!(hydrated.files.is_empty());
        assert!(hydrated.pages.is_empty());
        assert!(hydrated.group_threads.is_empty());
        assert!(hydrated.compactions.is_empty());
        assert!(hydrated.standing_firings.is_empty());
        assert!(!hydrated.runs.contains_key(&finished_run));
        assert!(hydrated.runs.contains_key(&active_run));
        assert_eq!(hydrated.run_activity.get(&active_run), Some(&t2));
        assert!(!hydrated.page_acls.contains_key(&page));

        let mut replayed = State::default();
        record.replay(&mut replayed).await.unwrap();
        crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
    }

    #[tokio::test]
    async fn watcher_escalation_transfers_quota_slot_after_quiet_check_eviction() {
        let (_directory, record, projected) = sqlite_store().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let check_run = Id::new();
        let check_msg = Id::new();
        let escalated_run = Id::new();
        let scheduled_at = Timestamp::from_microseconds(1_000_000).unwrap();
        let t1 = Timestamp::from_microseconds(2_000_000).unwrap();
        let t2 = Timestamp::from_microseconds(3_000_000).unwrap();

        let added = StandingWorkAdded {
            work,
            bot,
            conversation: chat,
            creator: owner,
            name: "watcher".to_owned(),
            trigger: StandingTrigger::Watch(neha::record::StandingWatch {
                command: "echo ok".to_owned(),
                every_seconds: 300,
            }),
            prompt: "report change".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "watcher:check".to_owned(),
                    vec![
                        joined(owner, "Ada"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "name": "Laptop",
                                "kind": "local",
                                "workspace": "/tmp/ws",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({
                                "chat": chat,
                                "owner": owner,
                                "bot": bot,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::StandingWorkAdded,
                            Author::Bot(bot),
                            serde_json::to_value(added).unwrap(),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": check_run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": check_msg,
                                "origin": "standing_work",
                                "standing_work": work,
                                "quiet": true,
                                "standing_scheduled_at": scheduled_at,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            json!({
                                "run": check_run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": check_msg,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            json!({
                                "run": check_run,
                                "status": "succeeded",
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(t1),
            )
            .await
            .unwrap();

        // The finished quiet check was evicted from Hot runs, while its
        // admission slot remains recorded once.
        {
            let shared = projected.shared_state();
            let hot = shared.read().unwrap();
            assert!(!hot.runs.contains_key(&check_run));
            assert_eq!(hot.standing_admissions.len(), 1);
        }

        // Watcher escalation queues the non-quiet Run for the same
        // (work, scheduled_at) after check eviction; SQL preload must find the
        // quiet check and transfer the slot rather than double-counting it.
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "watcher:escalate".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": escalated_run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": check_msg,
                                "origin": "standing_work",
                                "standing_work": work,
                                "quiet": false,
                                "standing_scheduled_at": scheduled_at,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(t2),
            )
            .await
            .unwrap();

        {
            let shared = projected.shared_state();
            let hot = shared.read().unwrap();
            assert_eq!(
                hot.standing_admissions.len(),
                1,
                "Watcher escalation must reuse the quiet check's admission slot"
            );
        }

        drop(projected);
        let reopened = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        let hydrated = reopened.shared_state().read().unwrap().clone();
        let mut replayed = State::default();
        record.replay(&mut replayed).await.unwrap();
        crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
        assert_eq!(hydrated.standing_admissions.len(), 1);
    }

    #[tokio::test]
    async fn a_drain_checkpoint_reports_unfinished_run_work() {
        let (_directory, _record, projected) = sqlite_store().await;
        let run = Id::new();
        let view: crate::state::RunView = serde_json::from_value(json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        projected
            .shared_state()
            .write()
            .unwrap()
            .runs
            .insert(run, view);

        assert!(
            projected.checkpoint_for_drain().await.unwrap(),
            "an unfinished Run must be reported so the old owner fires its wake"
        );
    }

    #[tokio::test]
    async fn an_idle_drain_checkpoint_reports_no_unfinished_work() {
        let (_directory, _record, projected) = sqlite_store().await;

        assert!(
            !projected.checkpoint_for_drain().await.unwrap(),
            "nothing is unfinished, so no due-now wakeup is written"
        );
    }

    #[tokio::test]
    async fn a_drain_checkpoint_detects_an_evicted_undelivered_subagent_in_proj_runs() {
        let (_directory, _record, projected) = sqlite_store().await;
        let (owner, computer, bot, chat, message, child_run, subagent) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let t0 = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "subagent:undelivered".to_owned(),
                    vec![
                        joined(owner, "Ada"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "hosted",
                                "workspace": "/tmp/subagent"
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({
                                "message": message,
                                "chat": chat,
                                "text": "delegate"
                            }),
                        ),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": child_run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": message,
                                "subagent": subagent,
                                "subagent_title": "Worker",
                                "input": "investigate"
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            json!({
                                "run": child_run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": message
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            json!({
                                "run": child_run,
                                "status": "succeeded",
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(t0),
            )
            .await
            .unwrap();

        // Commit evicted the terminal Subagent Run from Hot `state.runs`, so
        // Hot State alone does not hold it anymore.
        assert!(
            !projected
                .shared_state()
                .read()
                .unwrap()
                .runs
                .contains_key(&child_run),
            "evict_cold_history removes terminal Subagent Runs from Hot state"
        );
        assert!(
            projected.checkpoint_for_drain().await.unwrap(),
            "checkpoint_for_drain must still detect the undelivered Subagent via proj_runs"
        );
    }
}
