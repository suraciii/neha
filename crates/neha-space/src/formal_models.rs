//! Exhaustive BFS state-space model checkers for Neha's two highest-risk
//! concurrency and lifecycle invariants.
//!
//! 1. **Cluster Lease, Fencing Token, Watchdog & Kubernetes Supervisor Epoch /
//!    Purge Tombstone** — mirrors `postgres/lease.rs`, `postgres/cluster.rs`,
//!    and `crates/neha-supervisor-k8s/src/supervisor.rs` across arbitrary Pod
//!    partitions, delayed writes, watchdog firing, lease takeovers, epoch
//!    bumps, and Space purges.
//! 2. **Board Task Claim Chain & Subagent Settlement** — invokes the REAL
//!    production [`crate::board::continuation::steps`] and
//!    [`crate::board::continuation::stays_blocked`] across every reachable
//!    interleaving of binding Run, up to two Subagents, human waits, delivery
//!    pump rebinding, wake-up budget exhaustion, unresolved cold walks, and
//!    stop/cancel/failure cascades, checking both safety invariants and
//!    deadlock-freedom (reverse BFS reachability of a settled Task).
//!
//! See `.agents/skills/verify-formal-neha/SKILL.md` for covered source files,
//! `sync_commit`, and mutation-falsification steps.

use std::collections::{HashMap, HashSet, VecDeque};

use neha::id::Id;
use neha::record::{RunOrigin, RunStatus, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::board::{Snapshot, Step, continuation_steps, stays_blocked};
use crate::state::task_chain;
use crate::state::{State, TaskView};

// ---------------------------------------------------------------------------
// Model 1: Cluster Lease + Fencing Token + Watchdog + Supervisor Epoch / Purge
// ---------------------------------------------------------------------------

const MAX_CLUSTER_EPOCH: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ClusterState {
    /// Whether `cluster_nodes.last_heartbeat` is within `CLUSTER_LEASE_TTL_SECS`.
    pod_hb_fresh: [bool; 2],
    /// Whether each Pod's local monotonic 8s watchdog has self-fenced.
    pod_watchdog_fenced: [bool; 2],
    /// In-memory `SpaceLease::fencing_token` held by each Pod (`0` = none).
    pod_held_token: [u8; 2],
    /// In-memory `SpaceLease::{lost || released}` atomic flags.
    pod_local_stopped: [bool; 2],
    /// Delayed write transaction that already passed `assert_live()` and is
    /// waiting to execute `assert_owner(... FOR SHARE)` against PostgreSQL.
    pod_inflight_tx_token: [u8; 2],
    /// `space_leases.owner_pod_id` in PostgreSQL.
    pg_owner: Option<u8>,
    /// Monotonic `space_leases.fencing_token` in PostgreSQL.
    pg_token: u8,
    /// Highest fencing token that ever committed a Space write in PostgreSQL.
    last_committed_token: u8,
    /// Supervisor ConfigMap `neha.epoch` (`0` = ConfigMap not yet created).
    sup_cm_epoch: u8,
    /// Supervisor ConfigMap `neha.purged=true` tombstone.
    sup_purged: bool,
    /// Worker PVC `neha.epoch` (`0` = no PVC present).
    sup_pvc_epoch: u8,
    /// Running Worker Pod owning epoch (`0` = stopped).
    sup_worker_epoch: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClusterAction {
    PodAcquire(u8),
    PodExpireHeartbeat(u8),
    PodRenewHeartbeat(u8),
    PodWatchdogFences(u8),
    PodBeginWrite(u8),
    PodCommitWrite(u8),
    PodReleaseLease(u8),
    ControlPlaneBumpEpoch,
    SupervisorCreateOrStartWorker { epoch: u8 },
    SupervisorStopOrResetWorker { epoch: u8, delete_pvc: bool },
    SupervisorPurgeSpace { epoch: u8 },
}

#[derive(Default)]
struct ClusterCoverage {
    takeovers: usize,
    stale_writes_rejected: usize,
    stale_supervisor_ops_rejected: usize,
    post_purge_resurrections_rejected: usize,
    writes_committed: usize,
    purges_completed: usize,
}

impl ClusterState {
    fn initial() -> Self {
        Self {
            pod_hb_fresh: [true, true],
            pod_watchdog_fenced: [false, false],
            pod_held_token: [0, 0],
            pod_local_stopped: [false, false],
            pod_inflight_tx_token: [0, 0],
            pg_owner: None,
            pg_token: 0,
            last_committed_token: 0,
            sup_cm_epoch: 0,
            sup_purged: false,
            sup_pvc_epoch: 0,
            sup_worker_epoch: 0,
        }
    }

    /// Checks safety invariants that MUST hold in every reachable state.
    fn check_state_invariants(&self) -> Result<(), String> {
        if self.last_committed_token > self.pg_token {
            return Err(format!(
                "committed token {} exceeds pg_token {}",
                self.last_committed_token, self.pg_token
            ));
        }
        if self.sup_cm_epoch > self.pg_token {
            return Err(format!(
                "supervisor ConfigMap epoch {} exceeds pg_token {}",
                self.sup_cm_epoch, self.pg_token
            ));
        }
        if self.sup_pvc_epoch > self.sup_cm_epoch {
            return Err(format!(
                "supervisor PVC epoch {} exceeds ConfigMap epoch {}",
                self.sup_pvc_epoch, self.sup_cm_epoch
            ));
        }
        if self.sup_purged && (self.sup_worker_epoch != 0 || self.sup_pvc_epoch != 0) {
            return Err(format!(
                "purged Space resurrected Worker/PVC: worker_epoch={}, pvc_epoch={}",
                self.sup_worker_epoch, self.sup_pvc_epoch
            ));
        }
        if self.sup_worker_epoch != 0 && self.sup_pvc_epoch == 0 {
            return Err(format!(
                "Worker Pod running at epoch {} without a PVC",
                self.sup_worker_epoch
            ));
        }
        Ok(())
    }

    /// Generates all enabled next states and checks transition-level safety.
    fn step_all(
        &self,
        coverage: &mut ClusterCoverage,
    ) -> Result<Vec<(ClusterAction, Self)>, String> {
        let mut nexts = Vec::new();

        for pod in 0..2_u8 {
            let p = usize::from(pod);

            // 1. SpaceLease::acquire (`postgres/lease.rs:36-74`)
            //    Writes `space_leases` only; never modifies `cluster_nodes.last_heartbeat`.
            if !self.pod_watchdog_fenced[p] && self.pg_token < MAX_CLUSTER_EPOCH {
                let can_claim = match self.pg_owner {
                    None => true,
                    Some(owner) => !self.pod_hb_fresh[usize::from(owner)],
                };
                if can_claim {
                    let mut next = *self;
                    if let Some(prev) = self.pg_owner
                        && prev != pod
                    {
                        coverage.takeovers += 1;
                    }
                    next.pg_token += 1;
                    next.pg_owner = Some(pod);
                    next.pod_held_token[p] = next.pg_token;
                    next.pod_local_stopped[p] = false;
                    nexts.push((ClusterAction::PodAcquire(pod), next));
                }
            }

            // 2. Heartbeat expiry in PostgreSQL (`cluster_nodes.last_heartbeat < now() - TTL`)
            if self.pod_hb_fresh[p] {
                let mut next = *self;
                next.pod_hb_fresh[p] = false;
                nexts.push((ClusterAction::PodExpireHeartbeat(pod), next));
            }

            // 3. Heartbeat renewal (`ClusterNode::renew`, blocked once watchdog fenced)
            if !self.pod_hb_fresh[p] && !self.pod_watchdog_fenced[p] {
                let mut next = *self;
                next.pod_hb_fresh[p] = true;
                nexts.push((ClusterAction::PodRenewHeartbeat(pod), next));
            }

            // 4. Independent 8s monotonic watchdog fires (`ClusterNode::check_watchdog`).
            //    8s < 15s PostgreSQL TTL, so the watchdog MAY fire even while `pod_hb_fresh` is true!
            if !self.pod_watchdog_fenced[p] {
                let mut next = *self;
                next.pod_watchdog_fenced[p] = true;
                nexts.push((ClusterAction::PodWatchdogFences(pod), next));
            }

            // 5. Split write transaction phase 1: `SpaceLease::assert_live()` passes,
            //    write enters network/scheduler flight carrying `pod_held_token[p]`.
            let held = self.pod_held_token[p];
            if held > 0
                && !self.pod_local_stopped[p]
                && !self.pod_watchdog_fenced[p]
                && self.pod_inflight_tx_token[p] == 0
            {
                let mut next = *self;
                next.pod_inflight_tx_token[p] = held;
                nexts.push((ClusterAction::PodBeginWrite(pod), next));
            }

            // 6. Split write transaction phase 2: `SpaceLease::assert_owner(... FOR SHARE)`.
            let inflight = self.pod_inflight_tx_token[p];
            if inflight > 0 {
                let mut next = *self;
                next.pod_inflight_tx_token[p] = 0;
                // Exact SQL guard: `WHERE space_id = $1 AND owner_pod_id = $2 AND fencing_token = $3 FOR SHARE`
                let pg_guard_ok = self.pg_owner == Some(pod) && self.pg_token == inflight;
                if pg_guard_ok {
                    if self.pg_owner != Some(pod)
                        || inflight < self.last_committed_token
                        || inflight < self.pg_token
                    {
                        return Err(format!(
                            "split-brain or post-release write committed: pod={pod} \
                             pg_owner={:?} token={inflight} last_committed={} pg_token={}",
                            self.pg_owner, self.last_committed_token, self.pg_token
                        ));
                    }
                    next.last_committed_token = inflight;
                    coverage.writes_committed += 1;
                } else {
                    // `lease.rs:141`: mark local lease lost and fail closed.
                    next.pod_local_stopped[p] = true;
                    coverage.stale_writes_rejected += 1;
                }
                nexts.push((ClusterAction::PodCommitWrite(pod), next));
            }

            // 7. `SpaceLease::release` / `release_row_scoped` (`postgres/lease.rs:218-248`)
            if held > 0 && !self.pod_local_stopped[p] {
                let mut next = *self;
                if self.pg_owner == Some(pod) && self.pg_token == held {
                    next.pg_owner = None;
                }
                next.pod_local_stopped[p] = true;
                nexts.push((ClusterAction::PodReleaseLease(pod), next));
            }
        }

        // 8. Delayed or live Supervisor `create_worker` / `start_worker` from ANY issued epoch
        //    (`1..=pg_token`), including stale requests from a prior owner after takeover or re-acquire!
        for epoch in 1..=self.pg_token {
            let action = ClusterAction::SupervisorCreateOrStartWorker { epoch };
            // Exact Supervisor checks (`supervisor.rs:137, 168, 1358-1361, 1891, 1952`):
            // (a) `ensure_space_not_purged`
            // (b) `ensure_epoch_not_regressed(sup_cm_epoch, epoch)`
            // (c) `ensure_epoch_not_regressed(sup_pvc_epoch, epoch)`
            if self.sup_purged {
                coverage.post_purge_resurrections_rejected += 1;
                continue;
            }
            if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                coverage.stale_supervisor_ops_rejected += 1;
                continue;
            }
            if epoch < self.sup_worker_epoch {
                return Err(format!(
                    "stale Supervisor create/start mutated newer Worker: req_epoch={epoch} \
                     worker_epoch={}",
                    self.sup_worker_epoch
                ));
            }
            let mut next = *self;
            next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
            next.sup_pvc_epoch = self.sup_pvc_epoch.max(epoch);
            next.sup_worker_epoch = epoch;
            nexts.push((action, next));
        }

        // 9. Control Plane `bump_fencing_token_in` (disable/delete/cleanup)
        if self.pg_token < MAX_CLUSTER_EPOCH {
            let mut next = *self;
            next.pg_token += 1;
            next.pg_owner = None;
            nexts.push((ClusterAction::ControlPlaneBumpEpoch, next));
        }

        // 10. Supervisor `stop_worker` / `reset_worker` / `delete_worker` from ANY issued epoch
        //     (`1..=pg_token`), including stale delayed requests from a prior owner!
        for epoch in 1..=self.pg_token {
            for delete_pvc in [false, true] {
                if self.sup_worker_epoch == 0 && (!delete_pvc || self.sup_pvc_epoch == 0) {
                    continue;
                }
                let action = ClusterAction::SupervisorStopOrResetWorker { epoch, delete_pvc };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale Supervisor stop/delete affected newer Worker: req_epoch={epoch} \
                         worker_epoch={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_worker_epoch = 0;
                if delete_pvc {
                    next.sup_pvc_epoch = 0;
                } else if next.sup_pvc_epoch > 0 {
                    next.sup_pvc_epoch = next.sup_pvc_epoch.max(epoch);
                }
                nexts.push((action, next));
            }
        }

        // 11. Supervisor `purge_space` (`mark_space_purged`) from ANY issued epoch (`1..=pg_token`).
        if !self.sup_purged && self.pg_token > 0 {
            for epoch in 1..=self.pg_token {
                let action = ClusterAction::SupervisorPurgeSpace { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale purge wiped newer Worker: purge_epoch={epoch} worker_epoch={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_purged = true;
                next.sup_worker_epoch = 0;
                next.sup_pvc_epoch = 0;
                coverage.purges_completed += 1;
                nexts.push((action, next));
            }
        }

        Ok(nexts)
    }
}

fn format_cluster_trace(
    parents: &HashMap<ClusterState, (ClusterState, ClusterAction)>,
    mut cursor: ClusterState,
) -> String {
    let mut trace = Vec::new();
    while let Some(&(prev, action)) = parents.get(&cursor) {
        trace.push((action, cursor));
        cursor = prev;
    }
    trace.reverse();
    let mut out = String::new();
    for (i, (action, state)) in trace.iter().enumerate() {
        out.push_str(&format!("  step {}: {:?} -> {:?}\n", i + 1, action, state));
    }
    out
}

#[test]
fn cluster_lease_fencing_epoch_and_purge_tombstone_exhaustive_bfs() {
    let init = ClusterState::initial();
    let mut visited: HashSet<ClusterState> = HashSet::new();
    let mut parents: HashMap<ClusterState, (ClusterState, ClusterAction)> = HashMap::new();
    let mut queue: VecDeque<ClusterState> = VecDeque::new();
    let mut coverage = ClusterCoverage::default();

    visited.insert(init);
    queue.push_back(init);

    while let Some(state) = queue.pop_front() {
        if let Err(reason) = state.check_state_invariants() {
            panic!(
                "Cluster invariant violated: {reason}\nstate={state:?}\ntrace:\n{}",
                format_cluster_trace(&parents, state)
            );
        }
        let nexts = match state.step_all(&mut coverage) {
            Ok(nexts) => nexts,
            Err(reason) => {
                panic!(
                    "Cluster transition invariant violated: {reason}\nfrom={state:?}\ntrace:\n{}",
                    format_cluster_trace(&parents, state)
                );
            }
        };
        for (action, next) in nexts {
            if let Err(reason) = next.check_state_invariants() {
                panic!(
                    "Cluster post-transition invariant violated after {action:?}: {reason}\n\
                     next={next:?}\ntrace:\n{}",
                    format_cluster_trace(&parents, state)
                );
            }
            if visited.insert(next) {
                parents.insert(next, (state, action));
                queue.push_back(next);
            }
        }
    }

    // Non-vacuity guards: prove the exhaustive exploration actually exercised
    // every adversarial interleaving class.
    println!(
        "cluster_bfs: visited={} takeovers={} writes={} stale_writes_rejected={} \
         stale_sup_rejected={} purges={} post_purge_rejected={}",
        visited.len(),
        coverage.takeovers,
        coverage.writes_committed,
        coverage.stale_writes_rejected,
        coverage.stale_supervisor_ops_rejected,
        coverage.purges_completed,
        coverage.post_purge_resurrections_rejected,
    );
    assert!(
        visited.len() > 2_000,
        "expected rich cluster state space, visited only {}",
        visited.len()
    );
    assert!(
        coverage.takeovers > 0,
        "model must exercise lease takeovers"
    );
    assert!(
        coverage.writes_committed > 0,
        "model must exercise committed writes"
    );
    assert!(
        coverage.stale_writes_rejected > 0,
        "model must exercise delayed stale writes rejected by FOR SHARE"
    );
    assert!(
        coverage.stale_supervisor_ops_rejected > 0,
        "model must exercise stale Supervisor epoch rejections"
    );
    assert!(
        coverage.purges_completed > 0 && coverage.post_purge_resurrections_rejected > 0,
        "model must exercise purge tombstones rejecting delayed Worker creates"
    );
}

// ---------------------------------------------------------------------------
// Model 2: Board Task Claim Chain & Subagent Settlement (REAL `continuation::steps`)
// ---------------------------------------------------------------------------

const MAX_MODEL_DELIVERIES: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelTaskState {
    Claimed,
    Blocked,
    Completed,
    Failed,
    Ready,
    Canceled,
}

impl ModelTaskState {
    fn to_real(self) -> TaskState {
        match self {
            Self::Claimed => TaskState::Claimed,
            Self::Blocked => TaskState::Blocked,
            Self::Completed => TaskState::Completed,
            Self::Failed => TaskState::Failed,
            Self::Ready => TaskState::Ready,
            Self::Canceled => TaskState::Canceled,
        }
    }

    fn from_real(state: TaskState) -> Self {
        match state {
            TaskState::Claimed => Self::Claimed,
            TaskState::Blocked => Self::Blocked,
            TaskState::Completed => Self::Completed,
            TaskState::Failed => Self::Failed,
            TaskState::Ready => Self::Ready,
            TaskState::Canceled => Self::Canceled,
            other => panic!("unexpected TaskState returned by continuation::steps: {other:?}"),
        }
    }

    fn is_bound(self) -> bool {
        task_chain::is_bound(self.to_real())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelRunStatus {
    Queued,
    Running,
    Waiting,
    Succeeded,
    Failed,
    Cancelled,
}

impl ModelRunStatus {
    fn to_real(self) -> RunStatus {
        match self {
            Self::Queued => RunStatus::Queued,
            Self::Running => RunStatus::Running,
            Self::Waiting => RunStatus::Waiting,
            Self::Succeeded => RunStatus::Succeeded,
            Self::Failed => RunStatus::Failed,
            Self::Cancelled => RunStatus::Cancelled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ChildSlot {
    Absent,
    Active { waiting: bool },
    FinishedUndelivered,
    FinishedDelivered,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BoardModelState {
    task: ModelTaskState,
    bound: Option<ModelRunStatus>,
    bound_human_wait: bool,
    children: [ChildSlot; 2],
    deliveries_used: u8,
    resolved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoardAction {
    BoundStarts,
    BoundAsksHuman,
    BoundWaitAnswered,
    BoundFinishes(ModelRunStatus),
    BoundRecordMissing,
    SpawnChild(u8),
    ChildAsksHuman(u8),
    ChildWaitAnswered(u8),
    ChildFinishes(u8),
    ChildCancelled(u8),
    DeliveryPumpQueuesRun,
    DeliveryPumpBudgetExhausted,
    ClaimWalkTemporarilyUnresolved,
    ClaimWalkRecovers,
    ExplicitTaskCancel,
}

#[derive(Default)]
struct BoardCoverage {
    completed: usize,
    failed: usize,
    reopened_ready: usize,
    canceled: usize,
    blocked_on_child: usize,
    rebound_to_delivery: usize,
    budget_failures: usize,
    unresolved_holds: usize,
}

struct BoardHarness {
    bot: Id,
    owner: Id,
    group: Id,
    thread: Id,
    task_id: Id,
    binding_ids: [Id; 4],
    child_ids: [Id; 2],
}

impl BoardHarness {
    fn new() -> Self {
        Self {
            bot: Id::new(),
            owner: Id::new(),
            group: Id::new(),
            thread: Id::new(),
            task_id: Id::new(),
            binding_ids: [Id::new(), Id::new(), Id::new(), Id::new()],
            child_ids: [Id::new(), Id::new()],
        }
    }

    fn build_snapshot(
        &self,
        model: BoardModelState,
        delivery_queued: bool,
        budget_exhausted: bool,
    ) -> (State, Snapshot) {
        let mut state = State::default();
        let chain_len = usize::from(model.deliveries_used).min(self.binding_ids.len() - 2) + 1;

        // Build real claim chain in `State`: origin (`BoardTask`) -> delivery_1 -> ... -> current.
        let mut prev: Option<Id> = None;
        for idx in 0..chain_len {
            let run_id = self.binding_ids[idx];
            let origin = if idx == 0 {
                RunOrigin::BoardTask
            } else {
                RunOrigin::SubagentDelivery
            };
            let mut rv = crate::commands::fixtures::run_view(None);
            rv.id = run_id;
            rv.chat = self.group;
            rv.bot = self.bot;
            rv.acting = self.owner;
            rv.message = self.thread;
            rv.seq = Seq::from_i64((idx + 1) as i64).unwrap();
            rv.origin = origin;
            rv.subagent_parent = prev;
            rv.status = if idx + 1 == chain_len {
                model
                    .bound
                    .map(ModelRunStatus::to_real)
                    .unwrap_or(RunStatus::Cancelled)
            } else {
                RunStatus::Succeeded
            };
            state.runs.insert(run_id, rv);
            prev = Some(run_id);
        }
        let current_binding = self.binding_ids[chain_len - 1];

        let mut active_children = 0_usize;
        let mut undelivered = 0_usize;
        let mut any_child_waiting = false;
        for (idx, slot) in model.children.iter().enumerate() {
            match *slot {
                ChildSlot::Absent => {}
                ChildSlot::Active { waiting } => {
                    active_children += 1;
                    any_child_waiting |= waiting;
                    let mut cv = crate::commands::fixtures::run_view(None);
                    cv.id = self.child_ids[idx];
                    cv.chat = self.group;
                    cv.bot = self.bot;
                    cv.acting = self.owner;
                    cv.message = self.thread;
                    cv.seq = Seq::from_i64((chain_len + idx + 1) as i64).unwrap();
                    cv.origin = RunOrigin::Subagent;
                    cv.subagent = Some(Id::new());
                    cv.subagent_parent = Some(self.binding_ids[0]);
                    cv.status = if waiting {
                        RunStatus::Waiting
                    } else {
                        RunStatus::Running
                    };
                    state.runs.insert(cv.id, cv);
                }
                ChildSlot::FinishedUndelivered => {
                    undelivered += 1;
                }
                ChildSlot::FinishedDelivered | ChildSlot::Cancelled => {}
            }
        }

        let task = TaskView {
            task: self.task_id,
            group: self.group,
            root_message: self.thread,
            thread: self.thread,
            owner: self.owner,
            assignee: Some(self.bot),
            tags: Vec::new(),
            needs: Vec::new(),
            state: model.task.to_real(),
            active_run: model.task.is_bound().then_some(current_binding),
            claimed_by: model.task.is_bound().then_some(self.bot),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
        };
        let chain = state.task_chain(&task);
        assert!(
            chain.is_complete(),
            "model harness must build a complete real TaskChain"
        );

        let delivery = delivery_queued.then_some(self.binding_ids[chain_len]);
        let waiting = model.bound_human_wait || any_child_waiting;

        (
            state,
            Snapshot {
                chain,
                bound: model.bound.map(ModelRunStatus::to_real),
                waiting,
                active_children,
                undelivered,
                delivery,
                budget_exhausted: budget_exhausted.then_some(u32::from(MAX_MODEL_DELIVERIES)),
                resolved: model.resolved,
            },
        )
    }

    /// Invokes REAL `continuation::steps(&snapshot)` and applies its transition
    /// plus the reactor's settlement cascade via REAL `TaskChain::ending_runs`.
    fn apply_reactor(
        &self,
        mut state: BoardModelState,
        delivery_queued: bool,
        budget_exhausted: bool,
        coverage: &mut BoardCoverage,
    ) -> Result<BoardModelState, String> {
        if !state.task.is_bound() {
            return Ok(state);
        }
        let (real_state, snapshot) = self.build_snapshot(state, delivery_queued, budget_exhausted);
        let steps = continuation_steps(&snapshot);

        // Invariant: unreadable/unresolved claim MUST emit zero steps and hold `Blocked`.
        if !snapshot.resolved {
            if !steps.is_empty() {
                return Err(format!(
                    "unresolved claim emitted steps {steps:?} for {state:?}"
                ));
            }
            if state.task == ModelTaskState::Blocked && !stays_blocked(&snapshot) {
                return Err(format!(
                    "unresolved blocked Task failed stays_blocked for {state:?}"
                ));
            }
            coverage.unresolved_holds += 1;
            return Ok(state);
        }

        // Invariant: a resolved `Blocked` Task whose participant still waits and whose
        // binding has not terminated MUST hold `Blocked` (`stays_blocked == true`).
        if steps.is_empty()
            && state.task == ModelTaskState::Blocked
            && snapshot.waiting
            && !stays_blocked(&snapshot)
        {
            return Err(format!(
                "resolved waiting blocked Task failed stays_blocked for {state:?}"
            ));
        }

        // Invariant: `Blocked -> Completed` MUST pass through `Step::Claim` first.
        if state.task == ModelTaskState::Blocked
            && steps.first()
                == Some(&Step::Settle {
                    state: TaskState::Completed,
                    reason: None,
                })
        {
            return Err(format!(
                "continuation::steps settled Blocked directly to Completed without Step::Claim: {steps:?}"
            ));
        }

        for step in steps {
            match step {
                Step::Block => {
                    state.task = ModelTaskState::Blocked;
                    if state
                        .children
                        .iter()
                        .any(|slot| matches!(slot, ChildSlot::Active { waiting: true }))
                    {
                        coverage.blocked_on_child += 1;
                    }
                }
                Step::Claim => {
                    state.task = ModelTaskState::Claimed;
                }
                Step::Bind(_delivery_run) => {
                    // Delivery Run consumes all finished undelivered results and takes binding.
                    state.task = ModelTaskState::Claimed;
                    state.bound = Some(ModelRunStatus::Queued);
                    state.bound_human_wait = false;
                    state.deliveries_used = state.deliveries_used.saturating_add(1);
                    for slot in &mut state.children {
                        if *slot == ChildSlot::FinishedUndelivered {
                            *slot = ChildSlot::FinishedDelivered;
                        }
                    }
                    coverage.rebound_to_delivery += 1;
                }
                Step::Settle {
                    state: target,
                    reason,
                } => {
                    let target_model = ModelTaskState::from_real(target);
                    // Safety invariant: NEVER complete while active children, undelivered
                    // results, or human waits remain!
                    if target_model == ModelTaskState::Completed
                        && (snapshot.active_children > 0
                            || snapshot.undelivered > 0
                            || snapshot.waiting
                            || snapshot.bound != Some(RunStatus::Succeeded))
                    {
                        return Err(format!(
                            "premature Completed settlement: active_children={} undelivered={} \
                             waiting={} bound={:?}",
                            snapshot.active_children,
                            snapshot.undelivered,
                            snapshot.waiting,
                            snapshot.bound
                        ));
                    }
                    state.task = target_model;
                    state.bound_human_wait = false;
                    // Reactor settlement cascade uses REAL `TaskChain::ending_runs(&real_state)`.
                    let ended: HashSet<Id> = snapshot
                        .chain
                        .ending_runs(&real_state)
                        .into_iter()
                        .collect();
                    for (idx, slot) in state.children.iter_mut().enumerate() {
                        if matches!(slot, ChildSlot::Active { .. })
                            && ended.contains(&self.child_ids[idx])
                        {
                            *slot = ChildSlot::Cancelled;
                        }
                    }
                    match target_model {
                        ModelTaskState::Completed => coverage.completed += 1,
                        ModelTaskState::Failed => {
                            coverage.failed += 1;
                            if reason.is_some() {
                                coverage.budget_failures += 1;
                            }
                        }
                        ModelTaskState::Ready => coverage.reopened_ready += 1,
                        ModelTaskState::Canceled => coverage.canceled += 1,
                        ModelTaskState::Claimed | ModelTaskState::Blocked => {
                            return Err(format!("Settle emitted bound state {target_model:?}"));
                        }
                    }
                }
            }
        }

        // Post-step state invariants.
        state.check_invariants()?;
        Ok(state)
    }
}

impl BoardModelState {
    fn initial() -> Self {
        Self {
            task: ModelTaskState::Claimed,
            bound: Some(ModelRunStatus::Queued),
            bound_human_wait: false,
            children: [ChildSlot::Absent, ChildSlot::Absent],
            deliveries_used: 0,
            resolved: true,
        }
    }

    fn active_children(&self) -> usize {
        self.children
            .iter()
            .filter(|slot| matches!(slot, ChildSlot::Active { .. }))
            .count()
    }

    fn undelivered_children(&self) -> usize {
        self.children
            .iter()
            .filter(|slot| matches!(slot, ChildSlot::FinishedUndelivered))
            .count()
    }

    fn any_human_wait(&self) -> bool {
        self.bound_human_wait
            || self
                .children
                .iter()
                .any(|slot| matches!(slot, ChildSlot::Active { waiting: true }))
    }

    fn check_invariants(&self) -> Result<(), String> {
        if !self.task.is_bound() && self.active_children() > 0 {
            return Err(format!(
                "settled Task {:?} left {} orphan active child(ren): {:?}",
                self.task,
                self.active_children(),
                self.children
            ));
        }
        if self.task == ModelTaskState::Completed
            && (self.active_children() > 0
                || self.undelivered_children() > 0
                || self.any_human_wait()
                || self.bound != Some(ModelRunStatus::Succeeded))
        {
            return Err(format!(
                "Completed Task violated settlement preconditions: {self:?}"
            ));
        }
        if self.task.is_bound() && self.resolved {
            if self.any_human_wait() && self.task != ModelTaskState::Blocked {
                return Err(format!(
                    "bound resolved Task with active human wait is not Blocked: {self:?}"
                ));
            }
            if !self.any_human_wait() && self.task == ModelTaskState::Blocked {
                return Err(format!(
                    "bound resolved Task without human wait stayed Blocked: {self:?}"
                ));
            }
        }
        Ok(())
    }

    fn step_all(
        &self,
        harness: &BoardHarness,
        coverage: &mut BoardCoverage,
    ) -> Result<Vec<(BoardAction, Self)>, String> {
        let mut nexts = Vec::new();
        if !self.task.is_bound() {
            return Ok(nexts);
        }

        // 1. Binding Run lifecycle transitions
        if self.bound == Some(ModelRunStatus::Queued) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Running);
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::BoundStarts, s));
        }
        if self.bound == Some(ModelRunStatus::Running) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Waiting);
            s.bound_human_wait = true;
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::BoundAsksHuman, s));

            for terminal in [
                ModelRunStatus::Succeeded,
                ModelRunStatus::Failed,
                ModelRunStatus::Cancelled,
            ] {
                let mut s = *self;
                s.bound = Some(terminal);
                s.bound_human_wait = false;
                let s = harness.apply_reactor(s, false, false, coverage)?;
                nexts.push((BoardAction::BoundFinishes(terminal), s));
            }
        }
        if self.bound == Some(ModelRunStatus::Waiting) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Running);
            s.bound_human_wait = false;
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::BoundWaitAnswered, s));

            for terminal in [ModelRunStatus::Failed, ModelRunStatus::Cancelled] {
                let mut s = *self;
                s.bound = Some(terminal);
                s.bound_human_wait = false;
                let s = harness.apply_reactor(s, false, false, coverage)?;
                nexts.push((BoardAction::BoundFinishes(terminal), s));
            }
        }

        // 2. Projection loses the binding Run record (`bound = None`)
        if self.bound.is_some() {
            let mut s = *self;
            s.bound = None;
            s.bound_human_wait = false;
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::BoundRecordMissing, s));
        }

        // 3. Subagent child transitions (up to 2 children)
        for idx in 0..2_usize {
            let slot_id = idx as u8;
            match self.children[idx] {
                ChildSlot::Absent => {
                    // Only a live Running binding Run can spawn a child Subagent.
                    if self.bound == Some(ModelRunStatus::Running) {
                        let mut s = *self;
                        s.children[idx] = ChildSlot::Active { waiting: false };
                        let s = harness.apply_reactor(s, false, false, coverage)?;
                        nexts.push((BoardAction::SpawnChild(slot_id), s));
                    }
                }
                ChildSlot::Active { waiting: false } => {
                    let mut s = *self;
                    s.children[idx] = ChildSlot::Active { waiting: true };
                    let s = harness.apply_reactor(s, false, false, coverage)?;
                    nexts.push((BoardAction::ChildAsksHuman(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::FinishedUndelivered;
                    let s = harness.apply_reactor(s, false, false, coverage)?;
                    nexts.push((BoardAction::ChildFinishes(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::Cancelled;
                    let s = harness.apply_reactor(s, false, false, coverage)?;
                    nexts.push((BoardAction::ChildCancelled(slot_id), s));
                }
                ChildSlot::Active { waiting: true } => {
                    let mut s = *self;
                    s.children[idx] = ChildSlot::Active { waiting: false };
                    let s = harness.apply_reactor(s, false, false, coverage)?;
                    nexts.push((BoardAction::ChildWaitAnswered(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::Cancelled;
                    let s = harness.apply_reactor(s, false, false, coverage)?;
                    nexts.push((BoardAction::ChildCancelled(slot_id), s));
                }
                ChildSlot::FinishedUndelivered
                | ChildSlot::FinishedDelivered
                | ChildSlot::Cancelled => {}
            }
        }

        // 4. Delivery pump runs when binding Run succeeded, no human wait blocks it,
        //    and at least one finished child result is undelivered.
        if self.bound == Some(ModelRunStatus::Succeeded)
            && self.undelivered_children() > 0
            && !self.any_human_wait()
        {
            if self.deliveries_used < MAX_MODEL_DELIVERIES {
                let s = harness.apply_reactor(*self, true, false, coverage)?;
                nexts.push((BoardAction::DeliveryPumpQueuesRun, s));
            } else {
                let s = harness.apply_reactor(*self, false, true, coverage)?;
                nexts.push((BoardAction::DeliveryPumpBudgetExhausted, s));
            }
        }

        // 5. Cold claim walk transiently unreadable (`resolved = false`) and recovery (`resolved = true`).
        if self.resolved {
            let mut s = *self;
            s.resolved = false;
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::ClaimWalkTemporarilyUnresolved, s));
        } else {
            let mut s = *self;
            s.resolved = true;
            let s = harness.apply_reactor(s, false, false, coverage)?;
            nexts.push((BoardAction::ClaimWalkRecovers, s));
        }

        // 6. Explicit `task.cancel` (writer owns transition + active-child cascade).
        {
            let mut s = *self;
            s.task = ModelTaskState::Canceled;
            s.bound_human_wait = false;
            for slot in &mut s.children {
                if matches!(slot, ChildSlot::Active { .. }) {
                    *slot = ChildSlot::Cancelled;
                }
            }
            s.check_invariants()?;
            coverage.canceled += 1;
            nexts.push((BoardAction::ExplicitTaskCancel, s));
        }

        Ok(nexts)
    }
}

fn format_board_trace(
    parents: &HashMap<BoardModelState, (BoardModelState, BoardAction)>,
    mut cursor: BoardModelState,
) -> String {
    let mut trace = Vec::new();
    while let Some(&(prev, action)) = parents.get(&cursor) {
        trace.push((action, cursor));
        cursor = prev;
    }
    trace.reverse();
    let mut out = String::new();
    for (i, (action, state)) in trace.iter().enumerate() {
        out.push_str(&format!("  step {}: {:?} -> {:?}\n", i + 1, action, state));
    }
    out
}

#[test]
fn board_claim_chain_settlement_exhaustive_bfs() {
    let harness = BoardHarness::new();
    let init = BoardModelState::initial();
    let mut visited: HashSet<BoardModelState> = HashSet::new();
    let mut parents: HashMap<BoardModelState, (BoardModelState, BoardAction)> = HashMap::new();
    let mut reverse_edges: HashMap<BoardModelState, Vec<BoardModelState>> = HashMap::new();
    let mut queue: VecDeque<BoardModelState> = VecDeque::new();
    let mut coverage = BoardCoverage::default();

    visited.insert(init);
    queue.push_back(init);

    while let Some(state) = queue.pop_front() {
        if let Err(reason) = state.check_invariants() {
            panic!(
                "Board invariant violated: {reason}\nstate={state:?}\ntrace:\n{}",
                format_board_trace(&parents, state)
            );
        }
        let nexts = match state.step_all(&harness, &mut coverage) {
            Ok(nexts) => nexts,
            Err(reason) => {
                panic!(
                    "Board transition invariant violated: {reason}\nfrom={state:?}\ntrace:\n{}",
                    format_board_trace(&parents, state)
                );
            }
        };
        for (action, next) in nexts {
            // Exclude manual `task.cancel` AND fault-injection `BoundRecordMissing`
            // from liveness edges so deadlock-freedom proves every bound state can
            // settle naturally without external abort or record-loss shortcuts!
            if !matches!(
                action,
                BoardAction::ExplicitTaskCancel | BoardAction::BoundRecordMissing
            ) {
                reverse_edges.entry(next).or_default().push(state);
            }
            if visited.insert(next) {
                parents.insert(next, (state, action));
                queue.push_back(next);
            }
        }
    }

    // Liveness / deadlock-freedom via reverse BFS WITHOUT manual `task.cancel`:
    // every reachable state MUST have a path to natural settlement
    // (`Completed`, `Failed`, or `Ready`), proving no Task can stay permanently
    // bound with nothing able to settle it.
    let mut can_settle: HashSet<BoardModelState> = HashSet::new();
    let mut rev_queue: VecDeque<BoardModelState> = VecDeque::new();
    for &state in &visited {
        if matches!(
            state.task,
            ModelTaskState::Completed | ModelTaskState::Failed | ModelTaskState::Ready
        ) {
            can_settle.insert(state);
            rev_queue.push_back(state);
        }
    }
    while let Some(settled) = rev_queue.pop_front() {
        if let Some(preds) = reverse_edges.get(&settled) {
            for &pred in preds {
                if can_settle.insert(pred) {
                    rev_queue.push_back(pred);
                }
            }
        }
    }
    for &state in &visited {
        if state.task.is_bound() && !can_settle.contains(&state) {
            panic!(
                "Board liveness violated (stuck bound Task cannot naturally settle): {state:?}\n\
                 trace:\n{}",
                format_board_trace(&parents, state)
            );
        }
    }

    // Non-vacuity guards: prove every settlement branch was exercised.
    println!(
        "board_bfs: visited={} completed={} failed={} ready={} canceled={} \
         blocked_on_child={} deliveries={} budget_failures={} unresolved_holds={}",
        visited.len(),
        coverage.completed,
        coverage.failed,
        coverage.reopened_ready,
        coverage.canceled,
        coverage.blocked_on_child,
        coverage.rebound_to_delivery,
        coverage.budget_failures,
        coverage.unresolved_holds,
    );
    assert!(
        visited.len() > 200,
        "expected rich board settlement state space, visited only {}",
        visited.len()
    );
    assert!(coverage.completed > 0, "model must reach Completed");
    assert!(coverage.failed > 0, "model must reach Failed");
    assert!(coverage.reopened_ready > 0, "model must reach Ready");
    assert!(coverage.canceled > 0, "model must reach Canceled");
    assert!(
        coverage.blocked_on_child > 0,
        "model must block Task on waiting Subagent child"
    );
    assert!(
        coverage.rebound_to_delivery > 0,
        "model must rebind Task to SubagentDelivery Run"
    );
    assert!(
        coverage.budget_failures > 0,
        "model must exercise wake-up budget exhaustion"
    );
    assert!(
        coverage.unresolved_holds > 0,
        "model must exercise unresolved claim conservative holds"
    );
}
