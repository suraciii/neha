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
use crate::state::{ColdStore, FatalHandlers, SharedState, State, WakeupState};

use super::{
    AppendRequest, AppendResult, CommandRecord, DigestWatermark, P2pPeer, PlannedAppend,
    ReadWatermark, RecordBackend, StoreError, WakeupBaseProvider, WakeupContext,
};

/// The one seam a committed event crosses to reach live connections.
///
/// The store owns ordering and de-duplication; the server owns the internal
/// bus and the per-connection fanout. Injecting this trait keeps `store/` from
/// naming a `server` type in the reverse direction.
pub trait EventPublisher: Send + Sync {
    /// Publishes one newly committed batch in sequence order.
    fn publish(&self, events: &[Event], routing: Option<&Arc<crate::commit::CommitRoutingMeta>>);
}

type CommitObserver = Arc<dyn Fn(&[Event]) + Send + Sync>;

/// Pre-commit policy hook that enriches a batch of drafts before planning.
///
/// The Board context installs its Task lifecycle reactor here so Run writers
/// commit only Run events while derived `TaskStateChanged` events still land
/// in the same atomic transaction, projection update, and live fanout.
pub type CommitReactor = Arc<
    dyn for<'a> Fn(
            &'a dyn RecordBackend,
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
    record: Arc<dyn RecordBackend>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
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
    /// Opens a record, certifies its canonical tables, and hydrates the bounded
    /// Hot directory cache (`State`) in a single pass. Canonical tables are the
    /// authoritative truth; a Space that cannot be trusted at `last_seq` is
    /// refused and must be restored from a backup.
    pub async fn open(record: Arc<dyn RecordBackend>) -> Result<Arc<Self>, StoreError> {
        let metadata = record.projection_metadata().await?;
        let projected = match metadata.trust_and_hydrate() {
            HydratedProjectionTrust::Fresh => {
                let wakeup = WakeupState::from_state(&State::default(), &ColdStore::complete())
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, State::default(), Seq::ZERO, wakeup)?
            }
            HydratedProjectionTrust::Trusted(state) => {
                let state = *state;
                let wakeup_request =
                    crate::store::read::WakeupHydrationRequest::from_hot_state(&state);
                let wakeup_data = record.reader().wakeup_hydration(wakeup_request).await?;
                let wakeup = WakeupState::from_hot_and_projections(&state, &wakeup_data)
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, state, metadata.last_seq, wakeup)?
            }
            HydratedProjectionTrust::Refuse(reason) => {
                tracing::error!(
                    target: "neha::startup",
                    event = "projection.refused",
                    reason = %reason,
                    "the Space's saved state cannot be trusted; refusing to open"
                );
                return Err(StoreError::Refused(reason));
            }
        };
        // One authoritative refresh at open while archiving is enabled and the
        // contract gate is open. This recovers an archive deadline written
        // offline while the target was pre-contract or archiving was disabled,
        // and replaces a stale projection-only deadline. With the policy off
        // the store keeps the projection-only wakeup untouched, so the default
        // deployment performs no extra write and appends keep their first
        // write behavior; an in-flight row already has its resume deadline
        // from passivation or rebuild.
        projected.archives().refresh_wakeup().await?;
        Ok(projected)
    }

    /// Adopts an already replayed State and its cursor.
    pub fn from_state(
        record: Arc<dyn RecordBackend>,
        state: State,
        seq: Seq,
    ) -> Result<Arc<Self>, StoreError> {
        let wakeup =
            WakeupState::from_state(&state, &ColdStore::complete()).map_err(StoreError::Corrupt)?;
        Self::from_state_and_wakeup(record, state, seq, wakeup)
    }

    fn from_state_and_wakeup(
        record: Arc<dyn RecordBackend>,
        state: State,
        seq: Seq,
        wakeup: WakeupState,
    ) -> Result<Arc<Self>, StoreError> {
        let wakeup_record = Arc::clone(&record);
        let write_lock = Arc::new(tokio::sync::Mutex::new(()));
        let fatal = Arc::new(FatalHandlers::default());
        let projected = Arc::new(Self {
            inner: Arc::new(ProjectedStoreInner {
                record,
                write_lock: Arc::clone(&write_lock),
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
        // Archive ledger mutations refresh `space_next_wakeups` through the
        // same authoritative calculation as event appends. The provider reads
        // the live projection base under the projection write lock, so a
        // mutation can never publish a stale base or lose an in-flight archive
        // resume deadline when the Space has no event to append.
        let base_inner = Arc::downgrade(&projected.inner);
        let base: WakeupBaseProvider = Arc::new(move |now| {
            base_inner
                .upgrade()
                .and_then(|inner| inner.wakeup_base(now))
        });
        wakeup_record.set_wakeup_context(Some(WakeupContext { write_lock, base }));
        Ok(projected)
    }

    /// Returns the record handle used for reads and non-event writes.
    pub fn record(&self) -> Arc<dyn RecordBackend> {
        Arc::clone(&self.inner.record)
    }

    /// Borrows the record backend behind this projection as a trait object.
    #[must_use]
    pub fn backend(&self) -> &dyn RecordBackend {
        self.inner.record.as_ref()
    }

    /// Borrows the background-process port behind this projection.
    #[must_use]
    pub fn processes(&self) -> &dyn super::ProcessStore {
        self.inner.record.as_ref()
    }

    /// Borrows the external-channel port behind this projection.
    #[must_use]
    pub fn channels(&self) -> &dyn super::ChannelStore {
        self.inner.record.as_ref()
    }

    /// Borrows the usage-ledger port behind this projection.
    #[must_use]
    pub fn usage(&self) -> &dyn super::UsageLedger {
        self.inner.record.as_ref()
    }

    /// Borrows the Workspace-archive port behind this projection.
    #[must_use]
    pub fn archives(&self) -> &dyn super::ArchiveStore {
        self.inner.record.as_ref()
    }

    /// Installs the Workspace archive idle-days policy on the record.
    pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.archives().workspace_archive_policy();
        policy.idle_days = idle_days;
        self.archives().set_workspace_archive_policy(policy);
    }

    /// Enables or disables Workspace archiving on the record.
    pub fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.archives().workspace_archive_policy();
        policy.enabled = enabled;
        self.archives().set_workspace_archive_policy(policy);
    }

    /// Records a command result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .record_command_result(command, fingerprint.into(), actor, result)
            .await
    }

    /// Pins or unpins one File or Page in a User's Library scope.
    ///
    /// Returns `false` only when a new pin would exceed the per-scope limit.
    pub async fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
            .await
    }

    /// Records a User's Attention Digest watermark without appending events.
    ///
    /// The watermark never moves backwards. Returns the watermark now held.
    pub async fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<DigestWatermark, StoreError> {
        self.inner.record.set_digest_watermark(user, seq, at).await
    }

    /// Initializes a User's cold-start read baseline if none exists yet.
    pub async fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<Seq, StoreError> {
        self.inner
            .record
            .ensure_read_baseline(user, baseline_seq, at)
            .await
    }

    /// Advances a User's read watermark for one Conversation or Thread.
    pub async fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<ReadWatermark, StoreError> {
        self.inner
            .record
            .set_read_watermark(user, conversation, thread, seq, at)
            .await
    }

    /// Sets or clears a User's manual-unread marker on one Conversation or Thread.
    pub async fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> Result<ReadWatermark, StoreError> {
        self.inner
            .record
            .set_manual_unread(user, conversation, thread, manual_unread, at)
            .await
    }

    /// Atomically marks a batch of Threads read inside one Conversation.
    pub async fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> Result<Vec<ReadWatermark>, StoreError> {
        self.inner
            .record
            .set_read_watermarks_batch(user, conversation, threads, at)
            .await
    }

    /// Inserts or replaces one paired P2P peer endpoint without appending
    /// events.
    pub async fn upsert_p2p_peer(&self, peer: P2pPeer) -> Result<(), StoreError> {
        self.inner.record.upsert_p2p_peer(peer).await
    }

    /// Reads every paired P2P peer, including revoked ones.
    pub async fn p2p_peers(&self) -> Result<Vec<P2pPeer>, StoreError> {
        self.inner.record.p2p_peers().await
    }

    /// Reads every active (unrevoked) paired P2P peer.
    pub async fn active_p2p_peers(&self) -> Result<Vec<P2pPeer>, StoreError> {
        self.inner.record.active_p2p_peers().await
    }

    /// Revokes every active peer bound to `session`, returning the revoked
    /// endpoint identifiers.
    pub async fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: Timestamp,
    ) -> Result<Vec<String>, StoreError> {
        self.inner
            .record
            .revoke_p2p_peers_for_session(session, now)
            .await
    }

    /// Revokes every active peer bound to `computer`, returning the revoked
    /// endpoint identifiers.
    pub async fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: Timestamp,
    ) -> Result<Vec<String>, StoreError> {
        self.inner
            .record
            .revoke_p2p_peers_for_computer(computer, now)
            .await
    }

    /// Revokes every active peer owned by `owner`, returning the revoked
    /// endpoint identifiers.
    pub async fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: Timestamp,
    ) -> Result<Vec<String>, StoreError> {
        self.inner
            .record
            .revoke_p2p_peers_for_owner(owner, now)
            .await
    }

    /// Claims a command identifier before an idempotent effect runs.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.inner
            .record
            .claim_command(command, fingerprint.into(), actor)
            .await
    }

    /// Removes one Computer's archive row.
    pub async fn delete_computer_workspace_archive(&self, computer: Id) -> Result<(), StoreError> {
        self.inner
            .record
            .delete_computer_workspace_archive(computer)
            .await
            .map(|_| ())
    }

    /// Applies one quota policy update (by reference, matching the Store API).
    pub async fn set_quota_policy(
        &self,
        policy: &crate::store::rows::StoredQuotaPolicy,
    ) -> Result<(), StoreError> {
        self.inner.record.set_quota_policy(policy.clone()).await
    }

    /// Applies one per-Member quota override (by reference).
    pub async fn set_member_quota(
        &self,
        quota: &crate::store::rows::StoredMemberQuota,
    ) -> Result<(), StoreError> {
        self.inner.record.set_member_quota(quota.clone()).await
    }

    /// Records that one Computer was awake.
    ///
    /// The SQL adapters enforce the archive-policy boundary; this wrapper
    /// forwards without duplicating the rule.
    pub async fn record_workspace_awake(&self, computer: Id, now: i64) -> Result<(), StoreError> {
        self.inner
            .record
            .record_workspace_awake(computer, now)
            .await
    }

    /// Records that the last Bot left one Computer.
    pub async fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .record_computer_unassigned(computer, now)
            .await
    }

    /// Clears `unassigned_since` for one Computer.
    pub async fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .clear_computer_unassigned(computer, now)
            .await
    }

    /// Refreshes one archive row's activity time.
    pub async fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .record_workspace_activity(computer, now)
            .await
    }

    /// Atomically starts archiving one active Workspace.
    pub async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        self.inner
            .record
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Defers one active Workspace's archive deadline.
    pub async fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .defer_workspace_archive(computer, now)
            .await
    }

    /// Returns a clone of the serialized write lock, for tests that hold it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_lock_for_test(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.inner.write_lock)
    }

    /// Returns the one State handle shared with commands, runs, and screens.
    pub fn shared_state(&self) -> SharedState {
        self.inner.state.clone()
    }

    /// Pauses one test append immediately before it takes the Hot State write lock.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_before_state_write_for_test(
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
    pub fn advance_raw_append_for_test(&self, events: &[Event]) {
        let Some(seq) = events.last().map(|event| event.seq) else {
            return;
        };
        let mut cache = self.inner.cache.lock().expect("projection cache");
        cache.seq = seq;
        cache.wakeup_dirty = true;
    }

    /// Installs the internal bus and live fanout used after a successful commit.
    pub fn set_publisher(&self, publisher: Arc<dyn EventPublisher>) {
        let mut slot = self.inner.publisher.write().expect("projection publisher");
        *slot = Some(publisher);
    }

    /// Installs the pre-commit policy reactor that derives follow-up drafts
    /// inside the serialized write lock before commit planning.
    pub fn set_commit_reactor(&self, reactor: CommitReactor) {
        let mut slot = self.inner.commit_reactor.write().expect("commit reactor");
        *slot = Some(reactor);
    }

    /// Adds a best-effort process-local observer for newly committed events.
    pub fn add_commit_observer(&self, observer: CommitObserver) {
        self.inner
            .commit_observers
            .lock()
            .expect("commit observers")
            .push(observer);
    }

    /// Installs the synchronous fatal-close hook for this Space.
    pub fn set_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        self.inner.fatal.set(handler);
    }

    /// Injects a post-COMMIT projection failure after the State was applied.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_after_apply_for_test(&self) {
        self.inner.fail_after_apply.store(true, Ordering::SeqCst);
    }

    /// Adds a synchronous fatal-close hook without replacing the server signal.
    pub fn add_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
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

    /// Advances `meta.floor_seq` (when eligible) and prunes historical `events`
    /// rows in bounded 5,000-row transactions.
    pub async fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> Result<super::PruneEventsReport, StoreError> {
        self.inner
            .record
            .prune_events(retention_days, min_keep_events, now)
            .await
    }

    /// Prunes settled `commands` idempotency receipts older than `ttl_days` in
    /// bounded 5,000-row transactions.
    pub async fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> Result<u64, StoreError> {
        self.inner
            .record
            .prune_expired_commands(ttl_days, now)
            .await
    }

    /// Publishes each newly committed sequence at most once.
    ///
    /// Production appends publish inside [`ProjectedStore::append`]; this seam
    /// exists for raw fixture appends and tests that observe the fanout.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_recorded(&self, events: &[Event]) {
        self.inner.publish_recorded(events, None);
    }

    /// Returns the currently applied projection sequence cursor.
    #[must_use]
    pub fn seq(&self) -> Seq {
        self.inner.cache.lock().expect("projection cache").seq
    }

    /// Returns a snapshot of the small wakeup cache for equivalence tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wakeup(&self) -> WakeupState {
        self.inner
            .cache
            .lock()
            .expect("projection cache")
            .wakeup
            .clone()
    }

    /// Reports whether write admission on this projected store has closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Stops admission and waits for every owned commit task to finish.
    pub async fn drain(&self) {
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
    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_in_flight(&self) {
        let tasks = {
            let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
            std::mem::take(&mut *in_flight)
        };
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Closes admission without waiting, for drain/admission race tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn close_gate_for_test(&self) {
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
    pub async fn checkpoint_for_drain(&self) -> Result<bool, StoreError> {
        self.checkpoint_with(true).await
    }

    /// Makes the next checkpoint fail before it writes, for drain tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_checkpoint_for_test(&self) {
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
    pub async fn settle_handoff(&self) -> Result<(), StoreError> {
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
                cache.wakeup =
                    WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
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
            let unfinished = drain && cache.wakeup.has_unfinished_work(&state);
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
        // check `runs` through its partial pending-delivery index so an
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
                        // A Board child can still need delivery after a cold start.
                        state.bots.contains_key(&child.bot)
                            && crate::state::StateAccess::container_kind(&*state, child.chat)
                                .is_some()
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
    pub async fn prepare_passivation(&self) -> Result<(), StoreError> {
        self.checkpoint().await
    }

    /// Returns the earliest Automation deadline from the incremental
    /// `WakeupState` cache without scanning `State::runs` or
    /// `State::automation_firings`.
    pub fn next_automation_wake(&self, now: Timestamp) -> Result<Option<Timestamp>, StoreError> {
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
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.next_automation_wake(&*state, now))
    }

    /// Reports whether this Space holds any Run that must block passivation at
    /// `now`, using the incremental `WakeupState` cache instead of scanning
    /// evicted `State::approvals` / `State::vault_requests`.
    pub fn has_passivation_blocking_runs(&self, now: Timestamp) -> Result<bool, StoreError> {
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
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.has_passivation_blocking_runs(&state, now))
    }

    /// Returns the Run IDs currently sitting in the denied-Approval half-state
    /// awaiting failure, from the incremental `WakeupState` cache.
    pub fn denied_waiting_runs(
        &self,
    ) -> Result<std::collections::HashSet<neha::id::Id>, StoreError> {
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
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.denied_waiting_runs().clone())
    }

    /// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
    pub async fn usage_records(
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

    /// Aggregates the filtered `usage_summary` ledgers directly in SQL.
    pub async fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> Result<crate::billing::UsageSummaryAggregates, StoreError> {
        self.inner.record.usage_summary_aggregates(query).await
    }

    /// Sums one Member's Space-shared spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: neha::id::Id,
        month_key: &str,
        include_compute: bool,
    ) -> Result<u64, StoreError> {
        self.inner
            .record
            .member_month_space_spend(user, month_key.to_owned(), include_compute)
            .await
    }

    /// Sums every Member's Space-shared spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
        include_compute: bool,
    ) -> Result<std::collections::HashMap<neha::id::Id, u64>, StoreError> {
        self.inner
            .record
            .all_members_month_space_spend(month_key.to_owned(), include_compute)
            .await
    }

    /// Aggregates Hosted Compute cost, seconds, and distinct sessions per
    /// Member directly in SQL.
    pub async fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::billing::MemberComputeTotals>,
        StoreError,
    > {
        self.inner.record.compute_totals_by_member(since).await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(
        &self,
        runs: &[neha::id::Id],
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::store::rows::RunCostTotals>,
        StoreError,
    > {
        self.inner.record.run_costs(runs.to_vec()).await
    }

    /// Aggregates caller-scoped ledger costs per Bot in SQL.
    pub async fn bot_usage_costs(
        &self,
        acting_user: neha::id::Id,
        bot: Option<neha::id::Id>,
        now_micros: i64,
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::store::rows::BotCostTotals>,
        StoreError,
    > {
        self.inner
            .record
            .bot_usage_costs(acting_user, bot, now_micros)
            .await
    }

    /// Reads the Space's monthly Member quota policy and optional Deployment default.
    pub async fn quota_policy(&self) -> Result<crate::store::rows::StoredQuotaPolicy, StoreError> {
        self.inner.record.quota_policy().await
    }

    pub async fn unified_group_task_writable(&self) -> Result<bool, StoreError> {
        self.inner.record.unified_group_task_writable().await
    }

    pub async fn schema_75_events_writable(&self) -> Result<bool, StoreError> {
        self.inner.record.schema_75_events_writable().await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    pub async fn set_quota_policy_with_command(
        &self,
        write: crate::store::QuotaPolicyWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        actor: neha::id::Id,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_quota_policy_with_command(write, command, fingerprint.into(), actor, result)
            .await
    }

    /// Lists all per-Member monthly quota overrides.
    pub async fn member_quotas(
        &self,
    ) -> Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError> {
        self.inner.record.member_quotas().await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    pub async fn set_member_quota_with_command(
        &self,
        write: crate::store::MemberQuotaWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        actor: neha::id::Id,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_member_quota_with_command(write, command, fingerprint.into(), actor, result)
            .await
    }
}

impl ProjectedStoreInner {
    /// Returns the projection's own next wakeup deadline at `now`, or `None`
    /// when this projection can no longer certify its cache.
    fn wakeup_base(&self, now: Timestamp) -> Option<Option<Timestamp>> {
        let state = self.state.read().ok()?;
        let mut cache = self.cache.lock().ok()?;
        if !cache.valid {
            return None;
        }
        if cache.wakeup_dirty {
            cache.wakeup = WakeupState::from_state(&state, &ColdStore::complete()).ok()?;
            cache.wakeup_dirty = false;
        }
        Some(cache.wakeup.next_wakeup_at(&*state, now))
    }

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
            request.events = reactor(self.record.as_ref(), &self.state, request.events).await?;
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
        let cold_read_request = {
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
            crate::state::cold_read::ColdReadRequest::for_batch(&state, cache.seq, &request.events)
        };
        let cold_read_batch =
            if cold_read_request.expected_seq > Seq::ZERO && cold_read_request.needs_cold_read() {
                match self.record.reader().read_cold(cold_read_request).await {
                    Ok(batch) => Some(batch),
                    Err(crate::state::cold_read::ColdReadError::Unsupported) => None,
                    Err(error) => return Err(StoreError::ProjectionRejected(error.to_string())),
                }
            } else {
                let watermark = cold_read_request.expected_seq;
                Some(crate::state::cold_read::ColdReadBatch::empty_for_request(
                    watermark,
                    cold_read_request,
                ))
            };
        // Build the commit plan before the backend opens its write
        // transaction. The projection write lock is still held, so the cached
        // cursor and wakeup state cannot move underneath this batch; the
        // backend transaction only has to re-check that the record cursor still
        // equals the expected cursor before writing the prebuilt plan.
        let at = request.at.unwrap_or_else(Timestamp::now);
        request.at = Some(at);
        let (expected_seq, planned) = {
            let state = self
                .state
                .read()
                .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
            let mut cache = self.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            if !cache.valid {
                return Err(StoreError::FatalProjection(
                    "the live projection is invalid".to_owned(),
                ));
            }
            let expected_seq = cache.seq;
            let planned = (|| {
                if cache.wakeup_dirty {
                    cache.wakeup = WakeupState::from_state(&state, &ColdStore::complete())
                        .map_err(|error| {
                            StoreError::ProjectionRejected(format!(
                                "the wakeup cache could not follow synthetic record events: {error}"
                            ))
                        })?;
                    cache.wakeup_dirty = false;
                }
                let events = super::append_rules::event_batch(&request, expected_seq.as_i64(), at)
                    .map_err(|error| StoreError::ProjectionRejected(error.to_string()))?;
                CommitPlan::build_live_with_cold_read(
                    &state,
                    expected_seq,
                    events,
                    &cache.wakeup,
                    at,
                    cold_read_batch,
                )
                .map_err(|error| StoreError::ProjectionRejected(error.to_string()))
            })();
            (expected_seq, planned)
        };
        let appended = self
            .record
            .append_planned(
                request,
                Box::new(move |db_seq, _events, _at| {
                    // Idempotent replay returns before this planner is invoked.
                    // A new append must prove the record cursor still matches
                    // the cursor the plan was built at; the plan itself was
                    // computed outside this write transaction.
                    if db_seq != expected_seq {
                        return Err(StoreError::ProjectionRejected(format!(
                            "the record cursor is {db_seq} but the projection is at {expected_seq}"
                        )));
                    }
                    planned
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
    type Target = dyn RecordBackend;

    fn deref(&self) -> &Self::Target {
        self.inner.record.as_ref()
    }
}
