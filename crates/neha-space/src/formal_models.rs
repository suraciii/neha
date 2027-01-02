//! Exhaustive BFS state-space model checkers for Neha's highest-risk
//! concurrency and lifecycle invariants.
//!
//! 1. **Cluster Lease, Fencing Token, Watchdog & Kubernetes Supervisor Epoch /
//!    Purge Tombstone** — mirrors `postgres/lease.rs`, `postgres/cluster.rs`,
//!    and `crates/neha-supervisor-k8s/src/supervisor/` across arbitrary Pod
//!    partitions, delayed writes, watchdog firing, new-identity rejoin after
//!    fencing, lease takeovers, epoch bumps, and Space purges. The Workspace
//!    Archive/Restore model extends the same epoch and purge fencing to the
//!    S3 archive ledger, PVC release,
//!    restore generations, and the N-1 restore endpoint 404 path.
//! 2. **Board Task Claim Chain & Subagent Settlement** — invokes the REAL
//!    production [`crate::board::continuation::steps`] and
//!    [`crate::board::continuation::stays_blocked`] across every reachable
//!    interleaving of binding Run, up to two Subagents, human waits, delivery
//!    pump rebinding, wake-up budget exhaustion, unresolved cold walks, and
//!    stop/cancel/failure cascades, checking both safety invariants and
//!    deadlock-freedom (reverse BFS reachability of a settled Task).
//! 3. **Per-Thread Main-Lane Concurrency, Cap & Board Claimant
//!    Spreading** — exhaustively checks per-`(bot, chat, thread)` Main-lane mutual
//!    exclusion, per-Bot `max_concurrent_runs_per_bot` cap enforcement with
//!    non-occupying `Waiting` Runs, Board claiming with fewest-active-lanes
//!    claimant spreading (tie-breaking by Bot ID), parallel Tasks for the same
//!    Bot on one Board, no double-claims, and drain liveness via reverse BFS.
//!
//! See `.agents/skills/verify-formal-neha/SKILL.md` for covered source files,
//! `sync_commit`, and mutation-falsification steps.

use std::collections::{HashMap, HashSet, VecDeque};

use neha::id::Id;
use neha::record::{RunOrigin, RunStatus, RunStopCause, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::board::{Snapshot, Step, continuation_steps, stays_blocked};
use neha_record::state::task_chain;
use neha_record::state::{State, TaskView};

// ---------------------------------------------------------------------------
// Model 1: Cluster Lease + Fencing Token + Watchdog + Supervisor Epoch / Purge
// ---------------------------------------------------------------------------

const MAX_CLUSTER_EPOCH: u8 = 3;
/// Historical Pod identities 0 and 1, plus the single new identity slot 2
/// populated when a fenced node rejoins at most once.
const POD_SLOTS: usize = 3;
const HISTORICAL_PODS: u8 = 2;
const REJOIN_POD: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ClusterState {
    /// Whether `cluster_nodes.last_heartbeat` is within `CLUSTER_LEASE_TTL_SECS`.
    /// Slots 0..2 are the historical identities; `REJOIN_POD` exists only once
    /// `pod_rejoined` is set.
    pod_hb_fresh: [bool; POD_SLOTS],
    /// Whether each Pod's local monotonic 8s watchdog has self-fenced.
    pod_watchdog_fenced: [bool; POD_SLOTS],
    /// In-memory `SpaceLease::fencing_token` held by each Pod (`0` = none).
    pod_held_token: [u8; POD_SLOTS],
    /// In-memory `SpaceLease::{lost || released}` atomic flags.
    pod_local_stopped: [bool; POD_SLOTS],
    /// Delayed write transaction that already passed `assert_live()` and is
    /// waiting to execute `assert_owner(... FOR SHARE)` against PostgreSQL.
    pod_inflight_tx_token: [u8; POD_SLOTS],
    /// Whether a node whose historical identity self-fenced rejoined with the
    /// brand-new identity in `REJOIN_POD` (only one rejoin is modeled).
    pod_rejoined: bool,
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
    PodRejoinNewIdentity,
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
    pod_rejoins: usize,
    rejoin_token_acquisitions: usize,
    rejoin_writes_committed: usize,
    rejoin_stale_writes_rejected: usize,
    rejoin_stale_writes_rejected_after_new_commit: usize,
    rejoin_acquire_blocked_by_fresh_owner: usize,
    rejoin_with_live_peer: usize,
    peer_takeovers_from_rejoin: usize,
    rejoin_writes_rejected_by_peer_takeover: usize,
}

impl ClusterState {
    fn initial() -> Self {
        Self {
            pod_hb_fresh: [true, true, false],
            pod_watchdog_fenced: [false; POD_SLOTS],
            pod_held_token: [0; POD_SLOTS],
            pod_local_stopped: [false; POD_SLOTS],
            pod_inflight_tx_token: [0; POD_SLOTS],
            pod_rejoined: false,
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
        let rejoin = usize::from(REJOIN_POD);
        if self.pod_rejoined && !self.pod_watchdog_fenced[0] {
            return Err(
                "new identity rejoined while its historical identity could recover from fencing"
                    .into(),
            );
        }
        // The new identity replaces historical identity 0 and must carry a
        // strictly newer token than that fenced identity ever held. Peer 1 is
        // an independent live Pod: it may acquire a token newer than the new
        // identity's token while both run concurrently.
        if self.pod_rejoined
            && self.pod_held_token[rejoin] > 0
            && self.pod_held_token[rejoin] <= self.pod_held_token[0]
        {
            return Err(format!(
                "new identity token {} is not newer than its historical identity's token {}",
                self.pod_held_token[rejoin], self.pod_held_token[0]
            ));
        }
        if !self.pod_rejoined
            && (self.pod_hb_fresh[rejoin]
                || self.pod_watchdog_fenced[rejoin]
                || self.pod_held_token[rejoin] != 0
                || self.pod_local_stopped[rejoin]
                || self.pod_inflight_tx_token[rejoin] != 0)
        {
            return Err("inactive new-identity slot mutated before rejoin".into());
        }
        let active_pods = if self.pod_rejoined {
            POD_SLOTS
        } else {
            usize::from(HISTORICAL_PODS)
        };
        for pod in 0..active_pods {
            if self.pg_owner.map(usize::from) == Some(pod)
                && self.pod_held_token[pod] != self.pg_token
            {
                return Err(format!(
                    "pg_owner {pod} held token {} != pg_token {}",
                    self.pod_held_token[pod], self.pg_token
                ));
            }
            if self.pod_held_token[pod] > self.pg_token {
                return Err(format!(
                    "pod {pod} holds token {} beyond pg_token {}",
                    self.pod_held_token[pod], self.pg_token
                ));
            }
            if self.pod_inflight_tx_token[pod] > self.pod_held_token[pod] {
                return Err(format!(
                    "pod {pod} inflight token {} exceeds held token {}",
                    self.pod_inflight_tx_token[pod], self.pod_held_token[pod]
                ));
            }
            for other in pod + 1..active_pods {
                if self.pod_held_token[pod] != 0
                    && self.pod_held_token[pod] == self.pod_held_token[other]
                {
                    return Err(format!(
                        "pod {pod} and pod {other} share fencing token {}",
                        self.pod_held_token[pod]
                    ));
                }
            }
        }
        Ok(())
    }

    /// Generates all enabled next states and checks transition-level safety.
    fn step_all(
        &self,
        coverage: &mut ClusterCoverage,
        nexts: &mut Vec<(ClusterAction, Self)>,
    ) -> Result<(), String> {
        nexts.clear();

        let pod_count = if self.pod_rejoined {
            REJOIN_POD + 1
        } else {
            HISTORICAL_PODS
        };
        for pod in 0..pod_count {
            let p = usize::from(pod);

            // 1. SpaceLease::acquire (`postgres/lease.rs:36-74`)
            //    Writes `space_leases` only; never modifies `cluster_nodes.last_heartbeat`.
            if !self.pod_watchdog_fenced[p] && self.pg_token < MAX_CLUSTER_EPOCH {
                let can_claim = match self.pg_owner {
                    None => true,
                    Some(owner) => !self.pod_hb_fresh[usize::from(owner)],
                };
                if !can_claim
                    && pod == REJOIN_POD
                    && self.pg_owner.is_some_and(|owner| {
                        owner < HISTORICAL_PODS && self.pod_hb_fresh[usize::from(owner)]
                    })
                {
                    coverage.rejoin_acquire_blocked_by_fresh_owner += 1;
                }
                if can_claim {
                    let mut next = *self;
                    if let Some(prev) = self.pg_owner
                        && prev != pod
                    {
                        coverage.takeovers += 1;
                        if self.pod_rejoined && prev == REJOIN_POD && pod < HISTORICAL_PODS {
                            coverage.peer_takeovers_from_rejoin += 1;
                        }
                    }
                    if pod == REJOIN_POD {
                        coverage.rejoin_token_acquisitions += 1;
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
                    if self.pod_rejoined && pod == REJOIN_POD {
                        coverage.rejoin_writes_committed += 1;
                    }
                } else {
                    // `lease.rs:141`: mark local lease lost and fail closed.
                    next.pod_local_stopped[p] = true;
                    coverage.stale_writes_rejected += 1;
                    if self.pod_rejoined
                        && pod < HISTORICAL_PODS
                        && self.pg_owner == Some(REJOIN_POD)
                    {
                        coverage.rejoin_stale_writes_rejected += 1;
                        // The new identity owns the current token and already
                        // committed it; a stale historical write must fail closed
                        // and never move `last_committed_token` backwards.
                        if self.last_committed_token == self.pg_token {
                            coverage.rejoin_stale_writes_rejected_after_new_commit += 1;
                        }
                    }
                    if self.pod_rejoined
                        && pod == REJOIN_POD
                        && self.pg_owner.is_some_and(|owner| owner < HISTORICAL_PODS)
                    {
                        // A live historical peer took over the lease from the
                        // new identity; its delayed write must fail closed.
                        coverage.rejoin_writes_rejected_by_peer_takeover += 1;
                    }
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

        // 7b. A node whose historical Pod identity self-fenced rejoins with a
        //     brand-new identity in `REJOIN_POD`: no old lease, not fenced, fresh
        //     heartbeat. Historical identities 0/1 keep their state in particular
        //     `pod_watchdog_fenced[0] = true` forever; identity 0 is never reused.
        //     Identity 1 may still be alive, heartbeat-fresh, and concurrently
        //     hold or take over the lease while the new identity joins, so the
        //     post-rejoin space explores live-peer competition in both directions.
        //     To keep the exhaustive space bounded, rejoin is explored only once
        //     identity 0 is watchdog-fenced and while the old generation issued at
        //     most one fencing token (`pg_token <= 1`). The un-rejoined space
        //     already covers multi-takeover histories; after rejoin each identity
        //     can still acquire up to `MAX_CLUSTER_EPOCH` and interleave with every
        //     supervisor and control-plane transition.
        if !self.pod_rejoined && self.pod_watchdog_fenced[0] && self.pg_token <= 1 {
            let p = usize::from(REJOIN_POD);
            let mut next = *self;
            next.pod_rejoined = true;
            next.pod_hb_fresh[p] = true;
            next.pod_watchdog_fenced[p] = false;
            next.pod_held_token[p] = 0;
            next.pod_local_stopped[p] = false;
            next.pod_inflight_tx_token[p] = 0;
            coverage.pod_rejoins += 1;
            if !self.pod_watchdog_fenced[1] {
                coverage.rejoin_with_live_peer += 1;
            }
            nexts.push((ClusterAction::PodRejoinNewIdentity, next));
        }

        // 8. Delayed or live Supervisor `create_worker` / `start_worker` from ANY issued epoch
        //    (`1..=pg_token`), including stale requests from a prior owner after takeover or re-acquire!
        for epoch in 1..=self.pg_token {
            let action = ClusterAction::SupervisorCreateOrStartWorker { epoch };
            // Exact Supervisor checks (`supervisor/`):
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

        Ok(())
    }

    /// Canonicalizes fields that are permanently unobservable once a Pod has
    /// self-fenced via its local watchdog and is not `pg_owner`.
    ///
    /// Once `pod_watchdog_fenced[p]` is true, `PodAcquire(p)`,
    /// `PodRenewHeartbeat(p)`, `PodWatchdogFences(p)`, and `PodBeginWrite(p)`
    /// are permanently disabled. When `pg_owner != Some(p)`:
    /// - `pod_hb_fresh[p]` is never read (`PodAcquire` inspects only
    ///   `pod_hb_fresh[pg_owner]`).
    /// - `pod_local_stopped[p]` is read only by `PodReleaseLease(p)`, which
    ///   for a non-owner has no effect beyond setting `pod_local_stopped[p] = true`.
    /// - Once `pod_inflight_tx_token[p] == 0`, `PodCommitWrite(p)` is also
    ///   permanently disabled. Clearing `pod_held_token[p]` for non-owner
    ///   fenced pods whose token is no longer referenced by future invariants
    ///   (preserving `pod_held_token[0]` whenever `REJOIN_POD` could still
    ///   acquire a token) merges only observationally equivalent dead-pod
    ///   histories without weakening any invariant or coverage check.
    #[inline]
    fn canonicalize(&mut self) {
        let active_pods = if self.pod_rejoined {
            POD_SLOTS
        } else {
            usize::from(HISTORICAL_PODS)
        };
        let rejoin_can_still_acquire = (!self.pod_rejoined && self.pg_token <= 1)
            || (self.pod_rejoined
                && !self.pod_watchdog_fenced[usize::from(REJOIN_POD)]
                && self.pg_token < MAX_CLUSTER_EPOCH);
        for p in 0..active_pods {
            let pod = p as u8;
            if self.pod_watchdog_fenced[p] && self.pg_owner != Some(pod) {
                self.pod_hb_fresh[p] = false;
                self.pod_local_stopped[p] = true;
                if self.pod_inflight_tx_token[p] == 0 && (p != 0 || !rejoin_can_still_acquire) {
                    self.pod_held_token[p] = 0;
                }
            }
        }
    }

    /// Lossless 35-bit encoding used for fast BFS visited-set membership.
    #[inline]
    fn pack(&self) -> u64 {
        let mut bits = 0u64;
        let mut shift = 0u32;
        macro_rules! push {
            ($val:expr, $width:expr) => {{
                let v = u64::from($val);
                debug_assert!(
                    v < (1u64 << $width),
                    "value {v} overflows {}-bit slot",
                    $width
                );
                bits |= v << shift;
                shift += $width;
            }};
        }
        for i in 0..POD_SLOTS {
            push!(u8::from(self.pod_hb_fresh[i]), 1);
            push!(u8::from(self.pod_watchdog_fenced[i]), 1);
            push!(self.pod_held_token[i], 2);
            push!(u8::from(self.pod_local_stopped[i]), 1);
            push!(self.pod_inflight_tx_token[i], 2);
        }
        push!(u8::from(self.pod_rejoined), 1);
        push!(self.pg_owner.map_or(0u8, |o| o + 1), 2);
        push!(self.pg_token, 2);
        push!(self.last_committed_token, 2);
        push!(self.sup_cm_epoch, 2);
        push!(u8::from(self.sup_purged), 1);
        push!(self.sup_pvc_epoch, 2);
        push!(self.sup_worker_epoch, 2);
        debug_assert!(shift <= 64);
        bits
    }
}

#[derive(Default)]
struct FastU64Hasher(u64);

impl std::hash::Hasher for FastU64Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = self.0.wrapping_mul(0x517c_c1b7_2722_0a95) ^ u64::from(byte);
        }
    }

    #[inline]
    fn write_u64(&mut self, mut value: u64) {
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.0 = value ^ (value >> 31);
    }
}

type FastU64BuildHasher = std::hash::BuildHasherDefault<FastU64Hasher>;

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

/// Re-runs BFS with parent pointers only on the failure path so the happy-path
/// exhaustive check avoids maintaining a full `HashMap` of every visited state.
fn reconstruct_cluster_trace(target: ClusterState) -> String {
    let init = ClusterState::initial();
    if target == init {
        return String::new();
    }
    let mut visited: HashSet<u64, FastU64BuildHasher> =
        HashSet::with_hasher(FastU64BuildHasher::default());
    let mut parents: HashMap<ClusterState, (ClusterState, ClusterAction)> = HashMap::new();
    let mut queue: VecDeque<ClusterState> = VecDeque::new();
    let mut nexts = Vec::with_capacity(32);
    let mut coverage = ClusterCoverage::default();
    visited.insert(init.pack());
    queue.push_back(init);
    while let Some(state) = queue.pop_front() {
        if state.step_all(&mut coverage, &mut nexts).is_err() {
            break;
        }
        for &(action, mut next) in &nexts {
            next.canonicalize();
            if visited.insert(next.pack()) {
                parents.insert(next, (state, action));
                if next == target {
                    return format_cluster_trace(&parents, target);
                }
                queue.push_back(next);
            }
        }
    }
    format_cluster_trace(&parents, target)
}

#[test]
fn cluster_lease_fencing_epoch_and_purge_tombstone_exhaustive_bfs() {
    let init = ClusterState::initial();
    let mut visited: HashSet<u64, FastU64BuildHasher> =
        HashSet::with_capacity_and_hasher(262_144, FastU64BuildHasher::default());
    let mut queue: VecDeque<ClusterState> = VecDeque::with_capacity(65_536);
    let mut nexts: Vec<(ClusterAction, ClusterState)> = Vec::with_capacity(32);
    let mut coverage = ClusterCoverage::default();

    if let Err(reason) = init.check_state_invariants() {
        panic!("Cluster initial invariant violated: {reason}\nstate={init:?}");
    }
    visited.insert(init.pack());
    queue.push_back(init);

    while let Some(state) = queue.pop_front() {
        if let Err(reason) = state.step_all(&mut coverage, &mut nexts) {
            panic!(
                "Cluster transition invariant violated: {reason}\nfrom={state:?}\ntrace:\n{}",
                reconstruct_cluster_trace(state)
            );
        }
        for &(action, mut next) in &nexts {
            if let Err(reason) = next.check_state_invariants() {
                panic!(
                    "Cluster post-transition invariant violated after {action:?}: {reason}\n\
                     next={next:?}\ntrace:\n{}",
                    reconstruct_cluster_trace(state)
                );
            }
            next.canonicalize();
            if visited.insert(next.pack()) {
                queue.push_back(next);
            }
        }
    }

    // Non-vacuity guards: prove the exhaustive exploration actually exercised
    // every adversarial interleaving class.
    println!(
        "cluster_bfs: visited={} takeovers={} writes={} stale_writes_rejected={} \
         stale_sup_rejected={} purges={} post_purge_rejected={} rejoins={} \
         rejoin_acquires={} rejoin_writes={} rejoin_stale_writes_rejected={} \
         rejoin_stale_after_new_commit={} rejoin_blocked_fresh_owner={} \
         rejoin_with_live_peer={} peer_takeovers_from_rejoin={} \
         rejoin_writes_rejected_by_peer_takeover={}",
        visited.len(),
        coverage.takeovers,
        coverage.writes_committed,
        coverage.stale_writes_rejected,
        coverage.stale_supervisor_ops_rejected,
        coverage.purges_completed,
        coverage.post_purge_resurrections_rejected,
        coverage.pod_rejoins,
        coverage.rejoin_token_acquisitions,
        coverage.rejoin_writes_committed,
        coverage.rejoin_stale_writes_rejected,
        coverage.rejoin_stale_writes_rejected_after_new_commit,
        coverage.rejoin_acquire_blocked_by_fresh_owner,
        coverage.rejoin_with_live_peer,
        coverage.peer_takeovers_from_rejoin,
        coverage.rejoin_writes_rejected_by_peer_takeover,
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
    assert!(
        coverage.pod_rejoins > 0,
        "model must exercise a watchdog-fenced node rejoining with a new identity"
    );
    assert!(
        coverage.rejoin_token_acquisitions > 0,
        "rejoined identity must acquire a fresh fencing token via SpaceLease::acquire"
    );
    assert!(
        coverage.rejoin_writes_committed > 0,
        "rejoined identity must commit writes with its fresh fencing token"
    );
    assert!(
        coverage.rejoin_stale_writes_rejected > 0,
        "delayed writes from the historically fenced identity must be rejected after rejoin takeover"
    );
    assert!(
        coverage.rejoin_stale_writes_rejected_after_new_commit > 0,
        "stale historical writes must be rejected after the new identity committed a newer token"
    );
    assert!(
        coverage.rejoin_acquire_blocked_by_fresh_owner > 0,
        "new identity must be blocked from stealing an old lease while the old heartbeat is fresh"
    );
    assert!(
        coverage.rejoin_with_live_peer > 0,
        "model must exercise a rejoin while the other historical Pod is still alive"
    );
    assert!(
        coverage.peer_takeovers_from_rejoin > 0,
        "an alive Peer must be able to take over the lease from the rejoined identity"
    );
    assert!(
        coverage.rejoin_writes_rejected_by_peer_takeover > 0,
        "a delayed write from the rejoined identity must be rejected after a live Peer takeover"
    );
}

// ---------------------------------------------------------------------------
// Model 1b: Workspace Archive / Restore + Epoch / Purge fencing
// ---------------------------------------------------------------------------
//
// Mirrors the Space archive state machine (`space/workers/archive.rs`), the
// Supervisor transfer endpoints (`supervisor/`), and the Space purge prefix
// deletion. The central safety invariant is that a Hosted Computer whose
// Workspace ever held data never loses its PVC unless either a verified S3
// archive exists or the Space itself was purged/reset/deleted deliberately.

const MAX_ARCHIVE_EPOCH: u8 = 3;
const MAX_ARCHIVE_GENERATION: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ArchiveLedger {
    Active,
    Archiving,
    Archived,
    Restoring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ArchiveState {
    /// Monotonic PostgreSQL lease fencing token (`space_leases.fencing_token`).
    pg_token: u8,
    /// Supervisor ConfigMap `neha.epoch`.
    sup_cm_epoch: u8,
    /// Supervisor `neha.purged=true` tombstone.
    sup_purged: bool,
    /// Worker PVC epoch (`0` = no PVC).
    sup_pvc_epoch: u8,
    /// Running Worker Pod epoch (`0` = no Pod).
    sup_worker_epoch: u8,
    /// Durable archive ledger state.
    ledger: ArchiveLedger,
    /// Monotonic `archive_generation` of the Computer row.
    archive_gen: u8,
    /// Generation of the verified archive metadata recorded in the ledger.
    verified_gen: u8,
    /// Generation of the latest object uploaded by an archive Job.
    object_gen: u8,
    /// Generation of the archive Job that is running (`0` = none).
    archive_job: u8,
    /// Restore progress: 0 none, 1 PVC+Job, 2 Job succeeded, 3 Job failed.
    restore_phase: u8,
    /// Whether this Supervisor implements the independent restore endpoint.
    restore_supported: bool,
    /// Whether this Computer once had (or still has) Workspace data.
    had_data: bool,
    /// Whether the Computer record still exists (false after delete/purge).
    computer_exists: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveAction {
    ControlPlaneBumpEpoch,
    SupervisorCreateOrStartWorker { epoch: u8 },
    SupervisorStopWorker { epoch: u8 },
    SpaceBeginArchive,
    SupervisorArchiveJobStarts { epoch: u8 },
    ArchiveJobUploads { epoch: u8 },
    SpaceCompleteArchive,
    SpaceFailArchive,
    SpaceBeginRestore,
    SpaceRestoreUnsupported404,
    SupervisorRestoreCreatesPvc { epoch: u8 },
    SupervisorRestoreJobCompletes { epoch: u8 },
    SupervisorRestoreJobFails { epoch: u8 },
    SpaceCompleteRestore,
    SupervisorDeletePartialRestorePvc { epoch: u8 },
    SpaceFailRestore,
    SupervisorDeleteResidualPvc { epoch: u8 },
    SpaceArchivedReset,
    SpaceArchivedDelete,
    SpaceDeleteOrphanArchiveObject,
    SupervisorReconcileArchiveJob { epoch: u8 },
    SupervisorDeleteWorkerForResetOrDelete { epoch: u8 },
    SpacePurge { epoch: u8 },
}

#[derive(Default)]
struct ArchiveCoverage {
    archives_started: usize,
    archives_completed: usize,
    archive_uploads: usize,
    archive_failures: usize,
    archive_releases: usize,
    restores_started: usize,
    restores_completed: usize,
    restore_failures: usize,
    restore_unsupported_404s: usize,
    partial_pvc_deletes: usize,
    stale_supervisor_ops_rejected: usize,
    purges: usize,
    post_purge_rejections: usize,
    archived_resets: usize,
    archived_deletes: usize,
    archived_residual_cleanups: usize,
    archived_delete_with_residual: usize,
    archive_job_reconciles: usize,
    orphan_object_deletes: usize,
}

impl ArchiveState {
    fn initial() -> Self {
        Self {
            pg_token: 0,
            sup_cm_epoch: 0,
            sup_purged: false,
            sup_pvc_epoch: 0,
            sup_worker_epoch: 0,
            ledger: ArchiveLedger::Active,
            archive_gen: 0,
            verified_gen: 0,
            object_gen: 0,
            archive_job: 0,
            restore_phase: 0,
            restore_supported: true,
            had_data: false,
            computer_exists: true,
        }
    }

    fn check_invariants(&self) -> Result<(), String> {
        if self.sup_cm_epoch > self.pg_token {
            return Err(format!(
                "supervisor epoch {} exceeds fencing token {}",
                self.sup_cm_epoch, self.pg_token
            ));
        }
        if self.sup_pvc_epoch > self.sup_cm_epoch {
            return Err(format!(
                "PVC epoch {} exceeds ConfigMap epoch {}",
                self.sup_pvc_epoch, self.sup_cm_epoch
            ));
        }
        if self.sup_worker_epoch != 0 && self.sup_pvc_epoch == 0 {
            return Err(format!(
                "Worker Pod at epoch {} without a PVC",
                self.sup_worker_epoch
            ));
        }
        if self.sup_purged
            && (self.sup_pvc_epoch != 0
                || self.sup_worker_epoch != 0
                || self.ledger != ArchiveLedger::Active
                || self.verified_gen != 0
                || self.object_gen != 0
                || self.archive_job != 0
                || self.restore_phase != 0
                || self.had_data
                || self.computer_exists)
        {
            return Err(format!(
                "purged Space retained archive/Worker state: {self:?}"
            ));
        }
        // No data loss: once a Workspace held data, removing its PVC requires
        // a verified S3 archive unless the Space was deliberately purged.
        if self.had_data && self.sup_pvc_epoch == 0 && !self.sup_purged && self.verified_gen == 0 {
            return Err(format!(
                "Workspace PVC deleted without a verified archive: {self:?}"
            ));
        }
        if self.ledger == ArchiveLedger::Archived && self.verified_gen == 0 {
            return Err(format!(
                "archived ledger row without verified metadata: {self:?}"
            ));
        }
        // A live Computer whose Workspace data was cleared by reset/delete
        // must not still hold a PVC: a later create/wake would reuse the old
        // volume and resurrect the old Workspace bytes. The archived reset
        // therefore has to clear the residual PVC (Supervisor DELETE) before
        // it clears `had_data`; a failed cleanup keeps the Computer archived.
        if self.computer_exists && !self.had_data && self.sup_pvc_epoch != 0 && !self.sup_purged {
            return Err(format!(
                "live Computer holds a PVC after its Workspace data was cleared: {self:?}"
            ));
        }
        if !self.computer_exists
            && (self.ledger != ArchiveLedger::Active
                || self.verified_gen != 0
                || self.archive_job != 0
                || self.restore_phase != 0
                || self.sup_worker_epoch != 0)
        {
            return Err(format!(
                "deleted Computer retained archive/Worker state: {self:?}"
            ));
        }
        if self.verified_gen > self.archive_gen || self.object_gen > self.archive_gen {
            return Err(format!(
                "archive generation regressed: verified={} object={} gen={}",
                self.verified_gen, self.object_gen, self.archive_gen
            ));
        }
        if self.verified_gen != 0
            && !matches!(
                self.ledger,
                ArchiveLedger::Archived | ArchiveLedger::Restoring
            )
        {
            return Err(format!(
                "verified archive metadata outside archived/restoring: {self:?}"
            ));
        }
        if self.archive_job != 0
            && self.ledger == ArchiveLedger::Archiving
            && self.archive_job != self.archive_gen
        {
            return Err(format!(
                "archive Job does not match the archiving generation: {self:?}"
            ));
        }
        if self.archive_job != 0
            && !matches!(
                self.ledger,
                ArchiveLedger::Archiving | ArchiveLedger::Active
            )
        {
            return Err(format!("archive Job outlived its ledger state: {self:?}"));
        }
        // A verified archive always names an object that still exists in S3:
        // deleting the object before its ledger pointer would make a later
        // restore fail against missing bytes.
        if self.verified_gen != 0 && self.object_gen != self.verified_gen {
            return Err(format!(
                "verified archive metadata does not match the stored object: {self:?}"
            ));
        }
        if self.restore_phase != 0
            && (self.ledger != ArchiveLedger::Restoring
                || (self.restore_phase == 2 && self.sup_pvc_epoch == 0))
        {
            return Err(format!("restore progress outside restoring: {self:?}"));
        }
        if self.sup_worker_epoch != 0
            && (self.ledger != ArchiveLedger::Active || self.restore_phase != 0)
        {
            return Err(format!(
                "Worker Pod running during a Workspace transfer: {self:?}"
            ));
        }
        if self.ledger == ArchiveLedger::Archiving && self.sup_pvc_epoch == 0 {
            return Err(format!(
                "archiving without a PVC is not a valid state: {self:?}"
            ));
        }
        if self.ledger == ArchiveLedger::Restoring && self.verified_gen == 0 {
            return Err(format!(
                "restoring without a verified archive is not a valid state: {self:?}"
            ));
        }
        Ok(())
    }

    fn step_all(
        &self,
        coverage: &mut ArchiveCoverage,
    ) -> Result<Vec<(ArchiveAction, Self)>, String> {
        let mut nexts = Vec::new();

        // 1. Control Plane fencing token bump.
        if self.pg_token < MAX_ARCHIVE_EPOCH {
            let mut next = *self;
            next.pg_token += 1;
            nexts.push((ArchiveAction::ControlPlaneBumpEpoch, next));
        }

        // 2. Normal Worker create/start (produces the first PVC/data).
        for epoch in 1..=self.pg_token {
            if !self.computer_exists {
                break;
            }
            let action = ArchiveAction::SupervisorCreateOrStartWorker { epoch };
            if self.sup_purged {
                coverage.post_purge_rejections += 1;
                continue;
            }
            if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                coverage.stale_supervisor_ops_rejected += 1;
                continue;
            }
            if epoch < self.sup_worker_epoch {
                return Err(format!(
                    "stale Supervisor create/start mutated a newer Worker: req={epoch} worker={}",
                    self.sup_worker_epoch
                ));
            }
            if self.ledger != ArchiveLedger::Active {
                // The Space never starts/creates a Worker on an archived or
                // restoring Computer; the model refuses that path.
                continue;
            }
            let mut next = *self;
            next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
            next.sup_pvc_epoch = self.sup_pvc_epoch.max(epoch);
            next.sup_worker_epoch = epoch;
            next.had_data = true;
            nexts.push((action, next));
        }

        // 3. Space begins archiving one stopped active Workspace.
        // 2b. Supervisor stop_worker stops the Pod but keeps the PVC.
        if !self.sup_purged && self.ledger == ArchiveLedger::Active && self.sup_worker_epoch != 0 {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorStopWorker { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale Supervisor stop affected newer Worker: req={epoch} worker={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_worker_epoch = 0;
                if next.sup_pvc_epoch > 0 {
                    next.sup_pvc_epoch = next.sup_pvc_epoch.max(epoch);
                }
                nexts.push((action, next));
            }
        }

        // 3. Space begins archiving one stopped active Workspace.
        if !self.sup_purged
            && self.computer_exists
            && self.ledger == ArchiveLedger::Active
            && self.sup_pvc_epoch != 0
            && self.sup_worker_epoch == 0
            && self.archive_job == 0
            && self.archive_gen < MAX_ARCHIVE_GENERATION
        {
            let mut next = *self;
            next.ledger = ArchiveLedger::Archiving;
            next.archive_gen += 1;
            next.verified_gen = 0;
            next.object_gen = 0;
            next.archive_job = 0;
            next.restore_phase = 0;
            coverage.archives_started += 1;
            nexts.push((ArchiveAction::SpaceBeginArchive, next));
        }

        // 4. Supervisor archive Job start/upload under any issued epoch.
        if !self.sup_purged && self.ledger == ArchiveLedger::Archiving && self.archive_job == 0 {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorArchiveJobStarts { epoch };
                if self.sup_purged {
                    coverage.post_purge_rejections += 1;
                    continue;
                }
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale archive start affected newer Worker: req={epoch} worker={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_pvc_epoch = self.sup_pvc_epoch.max(epoch);
                next.archive_job = next.archive_gen;
                nexts.push((action, next));
            }
        }
        if !self.sup_purged && self.ledger == ArchiveLedger::Archiving && self.archive_job != 0 {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::ArchiveJobUploads { epoch };
                if self.sup_purged {
                    coverage.post_purge_rejections += 1;
                    continue;
                }
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                let mut next = *self;
                next.object_gen = next.archive_gen;
                next.archive_job = 0;
                coverage.archive_uploads += 1;
                nexts.push((action, next));
            }
        }

        // 5. Space completes or fails the archive from the ledger's own view.
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Archiving
            && self.archive_job == 0
            && self.object_gen == self.archive_gen
            && self.archive_gen != 0
        {
            let mut next = *self;
            next.ledger = ArchiveLedger::Archived;
            next.verified_gen = next.archive_gen;
            next.archive_job = 0;
            coverage.archives_completed += 1;
            nexts.push((ArchiveAction::SpaceCompleteArchive, next));
        }
        if !self.sup_purged && self.ledger == ArchiveLedger::Archiving {
            let mut next = *self;
            next.ledger = ArchiveLedger::Active;
            next.verified_gen = 0;
            next.object_gen = 0;
            // The failed archive Job is terminal but the Space never deletes
            // or cancels it; the Supervisor reconciles it later. Keep the Job
            // in the state and offer an explicit reconcile transition below.
            coverage.archive_failures += 1;
            nexts.push((ArchiveAction::SpaceFailArchive, next));
        }
        // A failed archive Job is reconciled (deleted) by the Supervisor while
        // the ledger stays Active; its epoch is fenced like every other op.
        if !self.sup_purged && self.ledger == ArchiveLedger::Active && self.archive_job != 0 {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorReconcileArchiveJob { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.archive_job = 0;
                coverage.archive_job_reconciles += 1;
                nexts.push((action, next));
            }
        }

        // 6. Supervisor deletes a PVC only with a verified archive (archive
        //    release or residual-PVC cleanup before restore), under epoch
        //    fencing. A stale epoch cannot delete the newer Worker's PVC.
        if self.sup_purged {
            coverage.post_purge_rejections += 1;
        } else if self.sup_pvc_epoch != 0
            && self.verified_gen != 0
            && matches!(
                self.ledger,
                ArchiveLedger::Archived | ArchiveLedger::Restoring
            )
            && self.restore_phase == 0
        {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorDeleteResidualPvc { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale PVC cleanup affected newer Worker: req={epoch} worker={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_worker_epoch = 0;
                next.sup_pvc_epoch = 0;
                coverage.archive_releases += 1;
                if self.ledger == ArchiveLedger::Archived {
                    coverage.archived_residual_cleanups += 1;
                }
                nexts.push((action, next));
            }
        }

        // 7. Space begins a restore from the verified archive.
        if !self.sup_purged && self.ledger == ArchiveLedger::Archived && self.verified_gen != 0 {
            let mut next = *self;
            next.ledger = ArchiveLedger::Restoring;
            next.restore_phase = 0;
            coverage.restores_started += 1;
            nexts.push((ArchiveAction::SpaceBeginRestore, next));
        }

        // 8. An older Supervisor answers POST /restore with 404: the Space
        //    stays archived and creates no empty PVC.
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Restoring
            && !self.restore_supported
            && self.restore_phase == 0
            && self.sup_pvc_epoch == 0
        {
            let mut next = *self;
            next.ledger = ArchiveLedger::Archived;
            coverage.restore_unsupported_404s += 1;
            nexts.push((ArchiveAction::SpaceRestoreUnsupported404, next));
        }

        // 9. Supervisor restore creates a fresh PVC and starts a Job.
        if !self.sup_purged
            && self.computer_exists
            && self.ledger == ArchiveLedger::Restoring
            && self.restore_supported
            && self.restore_phase == 0
            && self.sup_pvc_epoch == 0
        {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorRestoreCreatesPvc { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_pvc_epoch = epoch;
                next.sup_worker_epoch = 0;
                next.restore_phase = 1;
                next.had_data = true;
                nexts.push((action, next));
            }
        }

        // 10. Restore Job succeeds or fails; stale epochs are rejected.
        if !self.sup_purged && self.ledger == ArchiveLedger::Restoring && self.restore_phase == 1 {
            for epoch in 1..=self.pg_token {
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 2;
                    continue;
                }
                let mut completed = *self;
                completed.restore_phase = 2;
                nexts.push((
                    ArchiveAction::SupervisorRestoreJobCompletes { epoch },
                    completed,
                ));
                let mut failed = *self;
                failed.restore_phase = 3;
                nexts.push((ArchiveAction::SupervisorRestoreJobFails { epoch }, failed));
            }
        }

        // 11. Space completes the restore: PVC is authoritative again.
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Restoring
            && self.restore_phase == 2
            && self.sup_pvc_epoch != 0
        {
            let mut next = *self;
            next.ledger = ArchiveLedger::Active;
            next.restore_phase = 0;
            next.verified_gen = 0;
            // The restore success clears the ledger pointer; deleting the
            // object is best effort and may crash, leaving an orphan object
            // that SpaceDeleteOrphanArchiveObject removes later.
            next.had_data = true;
            coverage.restores_completed += 1;
            nexts.push((ArchiveAction::SpaceCompleteRestore, next));
        }

        // 12. Failed restore Job: clean the partial PVC, then roll back to
        //     archived with the next restore generation.
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Restoring
            && self.restore_phase == 3
            && self.sup_pvc_epoch != 0
            && self.restore_supported
        {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SupervisorDeletePartialRestorePvc { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_pvc_epoch = 0;
                next.sup_worker_epoch = 0;
                next.restore_phase = 0;
                coverage.partial_pvc_deletes += 1;
                nexts.push((action, next));
            }
        }
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Restoring
            && self.restore_phase == 0
            && self.sup_pvc_epoch == 0
            && self.archive_gen < MAX_ARCHIVE_GENERATION
        {
            let mut next = *self;
            next.ledger = ArchiveLedger::Archived;
            next.archive_gen += 1;
            next.archive_job = 0;
            coverage.restore_failures += 1;
            nexts.push((ArchiveAction::SpaceFailRestore, next));
        }

        // 13. Archived reset/delete. Reset keeps the Computer and therefore
        //     may only clear `had_data` after the residual PVC was cleared by
        //     the epoch-fenced Supervisor DELETE above (pvc==0); if that DELETE
        //     fails the Computer stays archived and the reset fails closed.
        //     Delete removes the Computer record, so a residual PVC left by a
        //     failed best-effort cleanup can never be reused by create/wake.
        if !self.sup_purged
            && self.computer_exists
            && self.ledger == ArchiveLedger::Archived
            && self.verified_gen != 0
        {
            // Reset keeps the Computer: it may clear the ledger only after
            // the residual PVC was cleared by the Supervisor DELETE above
            // (pvc==0); a failed cleanup leaves the Computer archived.
            if self.sup_pvc_epoch == 0 {
                let mut next = *self;
                next.ledger = ArchiveLedger::Active;
                next.sup_worker_epoch = 0;
                next.verified_gen = 0;
                next.archive_job = 0;
                next.restore_phase = 0;
                next.had_data = false;
                // object_gen stays: the ledger pointer is gone while the
                // object is deleted best effort (or left as an orphan).
                coverage.archived_resets += 1;
                nexts.push((ArchiveAction::SpaceArchivedReset, next));
            }
            // Delete removes the Computer; a best-effort Supervisor cleanup
            // may leave a residual PVC, but no Computer can ever reuse it.
            let mut next = *self;
            next.ledger = ArchiveLedger::Active;
            next.verified_gen = 0;
            next.archive_job = 0;
            next.restore_phase = 0;
            next.computer_exists = false;
            next.had_data = next.sup_pvc_epoch != 0;
            coverage.archived_deletes += 1;
            if next.sup_pvc_epoch != 0 {
                coverage.archived_delete_with_residual += 1;
            }
            nexts.push((ArchiveAction::SpaceArchivedDelete, next));
        }
        // Best-effort object cleanup after a reset/delete/restore cleared the
        // ledger pointer. It is only allowed once no verified archive points
        // at the object, so an object can never be deleted before its ledger
        // pointer (the old crash order would strand an archived row without
        // bytes).
        if !self.sup_purged
            && self.ledger == ArchiveLedger::Active
            && self.verified_gen == 0
            && self.object_gen != 0
        {
            let mut next = *self;
            next.object_gen = 0;
            coverage.orphan_object_deletes += 1;
            nexts.push((ArchiveAction::SpaceDeleteOrphanArchiveObject, next));
        }

        // 14. Ordinary reset/delete wipes an active Workspace (no archive).
        for epoch in 1..=self.pg_token {
            let action = ArchiveAction::SupervisorDeleteWorkerForResetOrDelete { epoch };
            if !self.computer_exists {
                break;
            }
            if self.sup_purged {
                coverage.post_purge_rejections += 1;
                continue;
            }
            if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                coverage.stale_supervisor_ops_rejected += 1;
                continue;
            }
            if epoch < self.sup_worker_epoch {
                return Err(format!(
                    "stale reset/delete affected newer Worker: req={epoch} worker={}",
                    self.sup_worker_epoch
                ));
            }
            if self.ledger != ArchiveLedger::Active {
                continue;
            }
            let mut next = *self;
            next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
            next.sup_worker_epoch = 0;
            next.sup_pvc_epoch = 0;
            next.verified_gen = 0;
            next.object_gen = 0;
            next.archive_job = 0;
            next.restore_phase = 0;
            next.had_data = false;
            nexts.push((action, next));
        }

        // 15. Space purge with epoch fencing; clears every archive/Worker
        //     resource in the model.
        if !self.sup_purged && self.pg_token > 0 {
            for epoch in 1..=self.pg_token {
                let action = ArchiveAction::SpacePurge { epoch };
                if epoch < self.sup_cm_epoch || epoch < self.sup_pvc_epoch {
                    coverage.stale_supervisor_ops_rejected += 1;
                    continue;
                }
                if epoch < self.sup_worker_epoch {
                    return Err(format!(
                        "stale purge wiped a newer Worker: purge={epoch} worker={}",
                        self.sup_worker_epoch
                    ));
                }
                let mut next = *self;
                next.sup_cm_epoch = self.sup_cm_epoch.max(epoch);
                next.sup_purged = true;
                next.sup_worker_epoch = 0;
                next.sup_pvc_epoch = 0;
                next.ledger = ArchiveLedger::Active;
                next.verified_gen = 0;
                next.object_gen = 0;
                next.archive_job = 0;
                next.restore_phase = 0;
                next.had_data = false;
                next.computer_exists = false;
                coverage.purges += 1;
                nexts.push((action, next));
            }
        }

        Ok(nexts)
    }
}

fn format_archive_trace(
    parents: &HashMap<ArchiveState, (ArchiveState, ArchiveAction)>,
    mut cursor: ArchiveState,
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
fn workspace_archive_restore_epoch_and_purge_exhaustive_bfs() {
    // Both a Supervisor that implements the independent restore endpoint and
    // an N-1 Supervisor that answers 404 are explored from their own root.
    let mut visited: HashSet<ArchiveState> = HashSet::new();
    let mut parents: HashMap<ArchiveState, (ArchiveState, ArchiveAction)> = HashMap::new();
    let mut queue: VecDeque<ArchiveState> = VecDeque::new();
    let mut coverage = ArchiveCoverage::default();
    for restore_supported in [true, false] {
        let init = ArchiveState {
            restore_supported,
            ..ArchiveState::initial()
        };
        visited.insert(init);
        queue.push_back(init);
    }

    while let Some(state) = queue.pop_front() {
        if let Err(reason) = state.check_invariants() {
            panic!(
                "Archive invariant violated: {reason}\nstate={state:?}\ntrace:\n{}",
                format_archive_trace(&parents, state)
            );
        }
        let nexts = match state.step_all(&mut coverage) {
            Ok(nexts) => nexts,
            Err(reason) => panic!(
                "Archive transition invariant violated: {reason}\nfrom={state:?}\ntrace:\n{}",
                format_archive_trace(&parents, state)
            ),
        };
        for (action, next) in nexts {
            if let Err(reason) = next.check_invariants() {
                panic!(
                    "Archive post-transition invariant violated after {action:?}: {reason}\n\
                     next={next:?}\ntrace:\n{}",
                    format_archive_trace(&parents, state)
                );
            }
            if visited.insert(next) {
                parents.insert(next, (state, action));
                queue.push_back(next);
            }
        }
    }

    println!(
        "archive_bfs: visited={} archives_started={} archives_completed={} uploads={} \
         archive_failures={} releases={} restores_started={} restores_completed={} \
         restore_failures={} unsupported_404={} partial_deletes={} archived_resets={} \
         archived_deletes={} archived_residual_cleanups={} archived_delete_with_residual={} \
         archive_job_reconciles={} orphan_object_deletes={} stale_sup_rejected={} purges={} \
         post_purge_rejected={}",
        visited.len(),
        coverage.archives_started,
        coverage.archives_completed,
        coverage.archive_uploads,
        coverage.archive_failures,
        coverage.archive_releases,
        coverage.restores_started,
        coverage.restores_completed,
        coverage.restore_failures,
        coverage.restore_unsupported_404s,
        coverage.partial_pvc_deletes,
        coverage.archived_resets,
        coverage.archived_deletes,
        coverage.archived_residual_cleanups,
        coverage.archived_delete_with_residual,
        coverage.archive_job_reconciles,
        coverage.orphan_object_deletes,
        coverage.stale_supervisor_ops_rejected,
        coverage.purges,
        coverage.post_purge_rejections,
    );
    assert!(
        visited.len() > 500,
        "expected a rich archive state space, visited only {}",
        visited.len()
    );
    for (name, count) in [
        ("archives_started", coverage.archives_started),
        ("archives_completed", coverage.archives_completed),
        ("archive_uploads", coverage.archive_uploads),
        ("archive_failures", coverage.archive_failures),
        ("archive_releases", coverage.archive_releases),
        ("restores_started", coverage.restores_started),
        ("restores_completed", coverage.restores_completed),
        ("restore_failures", coverage.restore_failures),
        (
            "restore_unsupported_404s",
            coverage.restore_unsupported_404s,
        ),
        ("partial_pvc_deletes", coverage.partial_pvc_deletes),
        ("archived_resets", coverage.archived_resets),
        ("archived_deletes", coverage.archived_deletes),
        (
            "archived_residual_cleanups",
            coverage.archived_residual_cleanups,
        ),
        (
            "archived_delete_with_residual",
            coverage.archived_delete_with_residual,
        ),
        ("archive_job_reconciles", coverage.archive_job_reconciles),
        ("orphan_object_deletes", coverage.orphan_object_deletes),
        (
            "stale_supervisor_ops_rejected",
            coverage.stale_supervisor_ops_rejected,
        ),
        ("purges", coverage.purges),
        ("post_purge_rejections", coverage.post_purge_rejections),
    ] {
        assert!(count > 0, "the archive model never exercised {name}");
    }
}

// ---------------------------------------------------------------------------
// Model 2: Board Task Claim Chain & Subagent Settlement (REAL `continuation::steps`)
// ---------------------------------------------------------------------------

const MAX_MODEL_DELIVERIES: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelTaskState {
    Claimed,
    InProgress,
    Blocked,
    Paused,
    Completed,
    Failed,
    Ready,
    Canceled,
}

impl ModelTaskState {
    fn to_real(self) -> TaskState {
        match self {
            Self::Claimed => TaskState::Claimed,
            Self::InProgress => TaskState::InProgress,
            Self::Blocked => TaskState::Blocked,
            Self::Paused => TaskState::Paused,
            Self::Completed => TaskState::Completed,
            Self::Failed => TaskState::Failed,
            Self::Ready => TaskState::Ready,
            Self::Canceled => TaskState::Canceled,
        }
    }

    fn from_real(state: TaskState) -> Self {
        match state {
            TaskState::Claimed => Self::Claimed,
            TaskState::InProgress => Self::InProgress,
            TaskState::Blocked => Self::Blocked,
            TaskState::Paused => Self::Paused,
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
    unbound_blocked: bool,
    expired_wait: bool,
    bound: Option<ModelRunStatus>,
    bound_user_stop: bool,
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
    BoundUserStops,
    PausedResumed,
    BoundRecordMissing,
    SpawnChild(u8),
    ChildAsksHuman(u8),
    ChildWaitAnswered(u8),
    ChildFinishes(u8),
    ChildCancelled(u8),
    DeliveryPumpQueuesRun,
    DeliveryPumpBudgetExhausted,
    ProcessWakeQueuesRun,
    ClaimWalkTemporarilyUnresolved,
    ClaimWalkRecovers,
    BoundExpiresWait,
    UnboundBlocks,
    ExplicitTaskComplete,
    ExplicitTaskCancel,
}

#[derive(Default)]
struct BoardCoverage {
    completed: usize,
    in_progress: usize,
    unbound_blocked: usize,
    expired_blocks: usize,
    failed: usize,
    reopened_ready: usize,
    canceled: usize,
    blocked_on_child: usize,
    rebound_to_delivery: usize,
    rebound_to_process_wake: usize,
    paused: usize,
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
        process_wake_queued: bool,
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
            origin_message: None,
            external_taint: None,
            thread: self.thread,
            title: None,
            owner: self.owner,
            assignee: Some(self.bot),
            tags: Vec::new(),
            needs: Vec::new(),
            state: model.task.to_real(),
            active_run: model.bound_active().then_some(current_binding),
            claimed_by: model.bound_active().then_some(self.bot),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        };
        let chain = state.task_chain(&task);
        assert!(
            chain.is_complete(),
            "model harness must build a complete real TaskChain"
        );

        let delivery = delivery_queued.then_some(self.binding_ids[chain_len]);
        let process_wake = process_wake_queued.then_some(self.binding_ids[chain_len]);
        let waiting = model.bound_human_wait || any_child_waiting;

        (
            state,
            Snapshot {
                chain,
                bound: model.bound.map(ModelRunStatus::to_real),
                bound_stop_cause: model.bound_user_stop.then_some(RunStopCause::UserStop),
                waiting,
                active_children,
                undelivered,
                delivery,
                process_wake,
                budget_exhausted: budget_exhausted.then_some(u32::from(MAX_MODEL_DELIVERIES)),
                resolved: model.resolved,
                expired_wait: model.expired_wait,
                honest_writable: true,
            },
        )
    }

    /// Invokes REAL `continuation::steps(&snapshot)` and applies its transition
    /// plus the reactor's settlement cascade via REAL `TaskChain::ending_runs`.
    fn apply_reactor(
        &self,
        mut state: BoardModelState,
        delivery_queued: bool,
        process_wake_queued: bool,
        budget_exhausted: bool,
        coverage: &mut BoardCoverage,
    ) -> Result<BoardModelState, String> {
        if !state.bound_active() {
            return Ok(state);
        }
        let (real_state, snapshot) = self.build_snapshot(
            state,
            delivery_queued,
            process_wake_queued,
            budget_exhausted,
        );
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

        // Invariant: continuation NEVER settles Completed; only explicit
        // completion reaches it.
        if steps.iter().any(|step| {
            matches!(
                step,
                Step::Settle {
                    state: TaskState::Completed,
                    ..
                }
            )
        }) {
            return Err(format!(
                "continuation::steps must never settle Completed: {steps:?}"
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
                Step::Bind(_next_run) => {
                    state.task = ModelTaskState::Claimed;
                    state.bound = Some(ModelRunStatus::Queued);
                    state.bound_human_wait = false;
                    state.deliveries_used = state.deliveries_used.saturating_add(1);
                    if delivery_queued && snapshot.undelivered > 0 {
                        // Delivery Run consumes all finished undelivered results and takes binding.
                        for slot in &mut state.children {
                            if *slot == ChildSlot::FinishedUndelivered {
                                *slot = ChildSlot::FinishedDelivered;
                            }
                        }
                        coverage.rebound_to_delivery += 1;
                    } else {
                        coverage.rebound_to_process_wake += 1;
                    }
                }
                Step::Settle {
                    state: target,
                    reason,
                } => {
                    let target_model = ModelTaskState::from_real(target);
                    if target_model == ModelTaskState::Completed {
                        return Err("continuation::steps emitted Completed".to_owned());
                    }
                    if target_model == ModelTaskState::InProgress
                        && (snapshot.active_children > 0
                            || snapshot.undelivered > 0
                            || snapshot.waiting
                            || snapshot.bound != Some(RunStatus::Succeeded))
                    {
                        return Err(format!(
                            "premature InProgress settlement: active_children={} undelivered={} \
                             waiting={} bound={:?}",
                            snapshot.active_children,
                            snapshot.undelivered,
                            snapshot.waiting,
                            snapshot.bound
                        ));
                    }
                    if target_model == ModelTaskState::Blocked
                        && !snapshot.expired_wait
                        && !matches!(
                            snapshot.bound,
                            Some(RunStatus::Failed | RunStatus::Cancelled) | None
                        )
                    {
                        return Err(format!(
                            "unexpected Blocked settlement: expired_wait={} bound={:?}",
                            snapshot.expired_wait, snapshot.bound
                        ));
                    }
                    state.task = target_model;
                    state.unbound_blocked = target_model == ModelTaskState::Blocked;
                    state.bound_human_wait = false;
                    state.bound = None;
                    state.bound_user_stop = false;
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
                        ModelTaskState::InProgress => {
                            coverage.in_progress += 1;
                        }
                        ModelTaskState::Blocked => {
                            if snapshot.expired_wait {
                                coverage.expired_blocks += 1;
                            } else {
                                coverage.unbound_blocked += 1;
                            }
                        }
                        ModelTaskState::Failed => {
                            coverage.failed += 1;
                            if reason.is_some() {
                                coverage.budget_failures += 1;
                            }
                        }
                        ModelTaskState::Ready => coverage.reopened_ready += 1,
                        ModelTaskState::Paused => coverage.paused += 1,
                        ModelTaskState::Canceled => coverage.canceled += 1,
                        ModelTaskState::Claimed | ModelTaskState::Completed => {
                            return Err(format!("Settle emitted state {target_model:?}"));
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
            unbound_blocked: false,
            expired_wait: false,
            bound: Some(ModelRunStatus::Queued),
            bound_user_stop: false,
            bound_human_wait: false,
            children: [ChildSlot::Absent, ChildSlot::Absent],
            deliveries_used: 0,
            resolved: true,
        }
    }

    fn bound_active(&self) -> bool {
        self.task.is_bound() && !self.unbound_blocked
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
        if !self.bound_active() && self.active_children() > 0 {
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
                || self.any_human_wait())
        {
            return Err(format!(
                "Completed Task violated settlement preconditions: {self:?}"
            ));
        }
        if self.bound_active() && self.resolved {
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
        if !self.bound_active() {
            if self.task == ModelTaskState::Paused {
                // A paused Task waits for the User: the model's resume edge is
                // an explicit state change back to Ready, or a cancel.
                let mut s = *self;
                s.task = ModelTaskState::Ready;
                s.unbound_blocked = false;
                s.expired_wait = false;
                s.bound_user_stop = false;
                s.check_invariants()?;
                coverage.reopened_ready += 1;
                nexts.push((BoardAction::PausedResumed, s));

                let mut s = *self;
                s.task = ModelTaskState::Canceled;
                s.unbound_blocked = false;
                s.bound_user_stop = false;
                s.check_invariants()?;
                coverage.canceled += 1;
                nexts.push((BoardAction::ExplicitTaskCancel, s));
                return Ok(nexts);
            }
            // Unbound states (in_progress or an unbound blocked Task) can be
            // explicitly completed, blocked again, or canceled, but never
            // settle through continuation.
            if !matches!(
                self.task,
                ModelTaskState::Completed | ModelTaskState::Canceled
            ) && self.active_children() == 0
                && self.undelivered_children() == 0
                && !self.any_human_wait()
            {
                let mut s = *self;
                s.task = ModelTaskState::Completed;
                s.unbound_blocked = false;
                s.expired_wait = false;
                s.check_invariants()?;
                coverage.completed += 1;
                nexts.push((BoardAction::ExplicitTaskComplete, s));
                if !matches!(self.task, ModelTaskState::Blocked) {
                    let mut s = *self;
                    s.task = ModelTaskState::Blocked;
                    s.unbound_blocked = true;
                    s.check_invariants()?;
                    coverage.unbound_blocked += 1;
                    nexts.push((BoardAction::UnboundBlocks, s));
                }
            }
            {
                let mut s = *self;
                s.task = ModelTaskState::Canceled;
                s.unbound_blocked = false;
                s.check_invariants()?;
                coverage.canceled += 1;
                nexts.push((BoardAction::ExplicitTaskCancel, s));
            }
            return Ok(nexts);
        }

        // 1. Binding Run lifecycle transitions
        if self.bound == Some(ModelRunStatus::Queued) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Running);
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::BoundStarts, s));
        }
        if self.bound == Some(ModelRunStatus::Running) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Waiting);
            s.bound_human_wait = true;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::BoundAsksHuman, s));

            for terminal in [
                ModelRunStatus::Succeeded,
                ModelRunStatus::Failed,
                ModelRunStatus::Cancelled,
            ] {
                let mut s = *self;
                s.bound = Some(terminal);
                s.bound_human_wait = false;
                let s = harness.apply_reactor(s, false, false, false, coverage)?;
                nexts.push((BoardAction::BoundFinishes(terminal), s));
            }
        }
        if self.bound == Some(ModelRunStatus::Waiting) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Running);
            s.bound_human_wait = false;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::BoundWaitAnswered, s));

            for terminal in [ModelRunStatus::Failed, ModelRunStatus::Cancelled] {
                let mut s = *self;
                s.bound = Some(terminal);
                s.bound_human_wait = false;
                let s = harness.apply_reactor(s, false, false, false, coverage)?;
                nexts.push((BoardAction::BoundFinishes(terminal), s));
            }
        }
        if matches!(
            self.bound,
            Some(ModelRunStatus::Queued | ModelRunStatus::Running | ModelRunStatus::Waiting)
        ) {
            // The User stops the binding Run: the Task pauses instead of
            // returning to the Board, even with other claim work because the
            // settlement cascade ends it in the same batch.
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Cancelled);
            s.bound_user_stop = true;
            s.bound_human_wait = false;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::BoundUserStops, s));
        }

        // 2. Projection loses the binding Run record (`bound = None`)
        if self.bound.is_some() {
            let mut s = *self;
            s.bound = None;
            s.bound_human_wait = false;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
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
                        let s = harness.apply_reactor(s, false, false, false, coverage)?;
                        nexts.push((BoardAction::SpawnChild(slot_id), s));
                    }
                }
                ChildSlot::Active { waiting: false } => {
                    let mut s = *self;
                    s.children[idx] = ChildSlot::Active { waiting: true };
                    let s = harness.apply_reactor(s, false, false, false, coverage)?;
                    nexts.push((BoardAction::ChildAsksHuman(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::FinishedUndelivered;
                    let s = harness.apply_reactor(s, false, false, false, coverage)?;
                    nexts.push((BoardAction::ChildFinishes(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::Cancelled;
                    let s = harness.apply_reactor(s, false, false, false, coverage)?;
                    nexts.push((BoardAction::ChildCancelled(slot_id), s));
                }
                ChildSlot::Active { waiting: true } => {
                    let mut s = *self;
                    s.children[idx] = ChildSlot::Active { waiting: false };
                    let s = harness.apply_reactor(s, false, false, false, coverage)?;
                    nexts.push((BoardAction::ChildWaitAnswered(slot_id), s));

                    let mut s = *self;
                    s.children[idx] = ChildSlot::Cancelled;
                    let s = harness.apply_reactor(s, false, false, false, coverage)?;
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
                let s = harness.apply_reactor(*self, true, false, false, coverage)?;
                nexts.push((BoardAction::DeliveryPumpQueuesRun, s));
            } else {
                let s = harness.apply_reactor(*self, false, false, true, coverage)?;
                nexts.push((BoardAction::DeliveryPumpBudgetExhausted, s));
            }
        }

        // 4b. A linked ProcessEvent wake arrives while the claim succeeded and
        //     stays held open by an active child/background process.
        if self.bound == Some(ModelRunStatus::Succeeded)
            && self.undelivered_children() == 0
            && self.active_children() > 0
            && !self.any_human_wait()
            && self.deliveries_used < MAX_MODEL_DELIVERIES
        {
            let s = harness.apply_reactor(*self, false, true, false, coverage)?;
            nexts.push((BoardAction::ProcessWakeQueuesRun, s));
        }

        // 5. Cold claim walk transiently unreadable (`resolved = false`) and recovery (`resolved = true`).
        if self.resolved {
            let mut s = *self;
            s.resolved = false;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::ClaimWalkTemporarilyUnresolved, s));
        } else {
            let mut s = *self;
            s.resolved = true;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::ClaimWalkRecovers, s));
        }

        // 5b. A binding Run that hits an expired confirmation settles to an
        //     unbound Blocked Task instead of Completed.
        if self.bound == Some(ModelRunStatus::Running) {
            let mut s = *self;
            s.bound = Some(ModelRunStatus::Succeeded);
            s.bound_human_wait = false;
            s.expired_wait = true;
            let s = harness.apply_reactor(s, false, false, false, coverage)?;
            nexts.push((BoardAction::BoundExpiresWait, s));
        }

        // 5c. Explicit `task_complete` from a Bot or User when no active work
        //     remains completes the Task and unbinds it.
        if self.active_children() == 0 && self.undelivered_children() == 0 && !self.any_human_wait()
        {
            let mut s = *self;
            s.task = ModelTaskState::Completed;
            s.unbound_blocked = false;
            s.expired_wait = false;
            s.bound = None;
            s.bound_human_wait = false;
            s.check_invariants()?;
            coverage.completed += 1;
            nexts.push((BoardAction::ExplicitTaskComplete, s));
        }

        // 6. Explicit `task.cancel` (writer owns transition + active-child cascade).
        {
            let mut s = *self;
            s.task = ModelTaskState::Canceled;
            s.unbound_blocked = false;
            s.bound = None;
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
            ModelTaskState::Completed
                | ModelTaskState::Failed
                | ModelTaskState::Ready
                | ModelTaskState::InProgress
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
        if state.bound_active() && !can_settle.contains(&state) {
            panic!(
                "Board liveness violated (stuck bound Task cannot naturally settle): {state:?}\n\
                 trace:\n{}",
                format_board_trace(&parents, state)
            );
        }
    }

    // Non-vacuity guards: prove every settlement branch was exercised.
    println!(
        "board_bfs: visited={} completed={} in_progress={} unbound_blocked={} expired_blocks={} \
         failed={} ready={} paused={} canceled={} blocked_on_child={} deliveries={} \
         budget_failures={} unresolved_holds={}",
        visited.len(),
        coverage.completed,
        coverage.in_progress,
        coverage.unbound_blocked,
        coverage.expired_blocks,
        coverage.failed,
        coverage.reopened_ready,
        coverage.paused,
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
    assert!(
        coverage.completed > 0,
        "model must reach Completed via explicit completion"
    );
    assert!(
        coverage.in_progress > 0,
        "model must reach InProgress when a Run ends without completion"
    );
    assert!(
        coverage.paused > 0,
        "model must reach Paused when a User stops a binding Run"
    );
    assert!(
        coverage.unbound_blocked > 0,
        "model must exercise an unbound Blocked Task"
    );
    assert!(
        coverage.expired_blocks > 0,
        "model must settle an expired confirmation to Blocked"
    );
    assert!(
        coverage.in_progress > 0 && coverage.expired_blocks > 0,
        "model must cover the honest lifecycle"
    );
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
        coverage.rebound_to_process_wake > 0,
        "model must rebind Task to ProcessEvent wake Run"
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

// ---------------------------------------------------------------------------
// Model 3: Per-Thread Main-Lane Concurrency, Cap & Board Claimant Spreading
// ---------------------------------------------------------------------------
//
// Models two eligible claimant Bots across four Main lanes:
// - Lane 0 (Chat): two FIFO Main Runs for Bot 0 (testing same-lane mutual
//   exclusion and queuing behind a `Waiting` Run) and one Main Run for Bot 1.
// - Lanes 1 & 2 (Board 0, Threads 0 & 1): two initially `Ready` unassigned Tasks.
// - Lane 3 (Board 1, Thread 2): one initially `Ready` unassigned Task.
//
// With `MAX_CONCURRENT_RUNS_PER_BOT = 2`, a single Bot can run two distinct
// Chat/Thread lanes in parallel (including two Tasks on Board 0) while a third
// lane hits the concurrency cap, and `Waiting` Runs occupy neither their
// `(bot, chat, thread)` lane nor a concurrency slot.

const CONC_BOTS: usize = 2;
const CONC_MAX_RUNS_PER_BOT: usize = 2;
const CONC_BOARD0_CONTAINER: usize = 1;
const CONC_BOARD1_CONTAINER: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
enum ConcRunPhase {
    Queued = 0,
    Running = 1,
    Waiting = 2,
    Resumable = 3,
    Done = 4,
}

impl ConcRunPhase {
    #[inline]
    fn is_executing(self) -> bool {
        self == Self::Running
    }

    /// Whether this Run currently occupies its `(bot, container)` lane for
    /// Board scheduling: `Waiting` and `Done` Runs do not occupy a lane.
    #[inline]
    fn occupies_lane(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Resumable)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ConcTaskSlot {
    Ready,
    Claimed { bot: u8, phase: ConcRunPhase },
    Completed,
}

impl ConcTaskSlot {
    #[inline]
    fn encode(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::Claimed { bot, phase } => {
                debug_assert!(bot < CONC_BOTS as u8);
                debug_assert!(phase != ConcRunPhase::Done);
                1 + bot * 4 + (phase as u8)
            }
            Self::Completed => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ConcurrencyState {
    /// Two FIFO Main Runs for Bot 0 in Container 0 (Chat).
    chat_bot0: [ConcRunPhase; 2],
    /// One Main Run for Bot 1 in Container 0 (Chat).
    chat_bot1: ConcRunPhase,
    /// Board Tasks: indices 0, 1 on Board 0 (Container 1); index 2 on Board 1 (Container 2).
    tasks: [ConcTaskSlot; 3],
    /// The Space's current dynamic `max_concurrent_runs_per_bot` (1 or 2).
    ///
    /// Raising wakes queued lanes; lowering never changes an already Running
    /// Run's phase, matching the runtime's gentle non-interrupting decrease.
    limit: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConcurrencyAction {
    StartChatRun {
        bot: u8,
        slot: u8,
    },
    ChatRunWaits {
        bot: u8,
        slot: u8,
    },
    ChatRunWaitAnswered {
        bot: u8,
        slot: u8,
    },
    ChatRunFinishes {
        bot: u8,
        slot: u8,
    },
    ClaimBoardTask {
        board_container: u8,
        task: u8,
        bot: u8,
    },
    StartTaskRun {
        task: u8,
    },
    TaskRunWaits {
        task: u8,
    },
    TaskRunWaitAnswered {
        task: u8,
    },
    TaskRunFinishes {
        task: u8,
    },
    /// Changes the Space's dynamic per-Bot Main concurrency limit.
    SetConcurrencyLimit {
        limit: u8,
    },
}

#[derive(Default)]
struct ConcurrencyCoverage {
    transitions: usize,
    claims_made: usize,
    spread_to_bot1: usize,
    spread_to_bot0: usize,
    tie_broken_by_bot_id: usize,
    claim_blocked_by_cap: usize,
    all_claimants_at_cap_deferred: usize,
    concurrent_runs_at_cap: usize,
    cap_blocked_start: usize,
    lane_blocked_start: usize,
    waiting_while_at_cap: usize,
    waiting_freed_same_lane: usize,
    both_boards_claimed_by_same_bot: usize,
    same_board_parallel_bots: usize,
    same_board_parallel_same_bot: usize,
    /// A lower limit landed while Runs stayed Running (never interrupted).
    limit_lowered_with_active: usize,
    /// A higher limit landed while queued/resumable work waited (a wake).
    limit_raised_with_queued: usize,
    /// A start was deferred because an older queued lane had priority.
    fifo_blocked_start: usize,
}

impl ConcurrencyState {
    fn initial() -> Self {
        Self {
            chat_bot0: [ConcRunPhase::Queued, ConcRunPhase::Queued],
            chat_bot1: ConcRunPhase::Queued,
            tasks: [ConcTaskSlot::Ready; 3],
            limit: CONC_MAX_RUNS_PER_BOT as u8,
        }
    }

    #[inline]
    fn is_drained(&self) -> bool {
        self.chat_bot0 == [ConcRunPhase::Done, ConcRunPhase::Done]
            && self.chat_bot1 == ConcRunPhase::Done
            && self.tasks == [ConcTaskSlot::Completed; 3]
    }

    /// Number of executing Runs for `bot` in one lane:
    /// - lane 0: 1:1 Chat (two slots share this serial lane for Bot 0)
    /// - lanes 1..=3: each Board Task's own Thread lane (`tasks[lane - 1]`)
    fn executing_in_lane(&self, bot: usize, lane: usize) -> usize {
        match lane {
            0 => match bot {
                0 => {
                    usize::from(self.chat_bot0[0].is_executing())
                        + usize::from(self.chat_bot0[1].is_executing())
                }
                1 => usize::from(self.chat_bot1.is_executing()),
                _ => 0,
            },
            1..=3 => {
                if let ConcTaskSlot::Claimed { bot: b, phase } = self.tasks[lane - 1]
                    && usize::from(b) == bot
                    && phase.is_executing()
                {
                    1
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn executing_for_bot(&self, bot: usize) -> usize {
        (0..4).map(|lane| self.executing_in_lane(bot, lane)).sum()
    }

    fn waiting_for_bot(&self, bot: usize) -> usize {
        let mut count = match bot {
            0 => {
                usize::from(self.chat_bot0[0] == ConcRunPhase::Waiting)
                    + usize::from(self.chat_bot0[1] == ConcRunPhase::Waiting)
            }
            1 => usize::from(self.chat_bot1 == ConcRunPhase::Waiting),
            _ => 0,
        };
        for slot in self.tasks {
            if let ConcTaskSlot::Claimed {
                bot: b,
                phase: ConcRunPhase::Waiting,
            } = slot
                && usize::from(b) == bot
            {
                count += 1;
            }
        }
        count
    }

    /// True when `(bot, lane)` has no `Queued`, `Running`, or `Resumable`
    /// Main Run. `Waiting` Runs do not occupy their lane.
    fn lane_idle(&self, bot: usize, lane: usize) -> bool {
        match lane {
            0 => match bot {
                0 => !self.chat_bot0[0].occupies_lane() && !self.chat_bot0[1].occupies_lane(),
                1 => !self.chat_bot1.occupies_lane(),
                _ => true,
            },
            1..=3 => !matches!(
                self.tasks[lane - 1],
                ConcTaskSlot::Claimed { bot: b, phase }
                    if usize::from(b) == bot && phase.occupies_lane()
            ),
            _ => true,
        }
    }

    /// Number of distinct `(chat, thread)` Main lanes where `bot` currently
    /// occupies a lane (`Queued`, `Running`, or `Resumable`), used for Board
    /// cap and claimant spreading.
    fn active_lane_load(&self, bot: usize) -> usize {
        (0..4).filter(|&lane| !self.lane_idle(bot, lane)).count()
    }

    /// Whether `bot` has queued/resumable Main work on `lane` that could start
    /// once a concurrency slot is free.
    fn lane_can_start_now(&self, bot: usize, lane: usize) -> bool {
        if self.executing_for_bot(bot) >= usize::from(self.limit) {
            return false;
        }
        match lane {
            0 => match bot {
                0 => {
                    self.executing_in_lane(0, 0) == 0
                        && self.chat_bot0.iter().any(|phase| {
                            matches!(phase, ConcRunPhase::Queued | ConcRunPhase::Resumable)
                        })
                }
                1 => {
                    self.executing_in_lane(1, 0) == 0
                        && matches!(
                            self.chat_bot1,
                            ConcRunPhase::Queued | ConcRunPhase::Resumable
                        )
                }
                _ => false,
            },
            1..=3 => match self.tasks[lane - 1] {
                ConcTaskSlot::Claimed {
                    bot: b,
                    phase: ConcRunPhase::Queued | ConcRunPhase::Resumable,
                } => usize::from(b) == bot && self.executing_in_lane(bot, lane) == 0,
                _ => false,
            },
            _ => false,
        }
    }

    /// Enforces strict cross-lane FIFO: no later lane starts while an earlier
    /// lane (lower sequence) for the same Bot can start now.
    fn fifo_blocks_start(&self, bot: usize, lane: usize) -> bool {
        (0..lane).any(|earlier| self.lane_can_start_now(bot, earlier))
    }

    fn check_invariants(&self, coverage: &mut ConcurrencyCoverage) -> Result<(), String> {
        if !(1..=CONC_MAX_RUNS_PER_BOT as u8).contains(&self.limit) {
            return Err(format!(
                "dynamic concurrency limit out of range: {}",
                self.limit
            ));
        }
        for bot in 0..CONC_BOTS {
            let mut total_executing = 0usize;
            for lane in 0..4 {
                let in_lane = self.executing_in_lane(bot, lane);
                if in_lane > 1 {
                    return Err(format!(
                        "lane mutual exclusion violated: bot={bot} lane={lane} \
                         executing={in_lane}"
                    ));
                }
                total_executing += in_lane;
            }
            if total_executing > CONC_MAX_RUNS_PER_BOT {
                return Err(format!(
                    "per-Bot concurrency cap violated: bot={bot} executing={total_executing} \
                     cap={CONC_MAX_RUNS_PER_BOT}"
                ));
            }
            if total_executing == usize::from(self.limit) {
                coverage.concurrent_runs_at_cap += 1;
                if self.waiting_for_bot(bot) > 0 {
                    coverage.waiting_while_at_cap += 1;
                }
            }
        }
        // Track parallel execution on Board 0 across two different Bots AND
        // across two distinct Thread lanes of the same Bot.
        if let (
            ConcTaskSlot::Claimed {
                bot: b0,
                phase: ConcRunPhase::Running,
            },
            ConcTaskSlot::Claimed {
                bot: b1,
                phase: ConcRunPhase::Running,
            },
        ) = (self.tasks[0], self.tasks[1])
        {
            if b0 != b1 {
                coverage.same_board_parallel_bots += 1;
            } else {
                coverage.same_board_parallel_same_bot += 1;
            }
        }
        // Track one Bot holding active Tasks on both Board 0 and Board 1 simultaneously.
        for bot in 0..CONC_BOTS as u8 {
            let on_board0 = matches!(self.tasks[0], ConcTaskSlot::Claimed { bot: b, .. } if b == bot)
                || matches!(self.tasks[1], ConcTaskSlot::Claimed { bot: b, .. } if b == bot);
            let on_board1 =
                matches!(self.tasks[2], ConcTaskSlot::Claimed { bot: b, .. } if b == bot);
            if on_board0 && on_board1 {
                coverage.both_boards_claimed_by_same_bot += 1;
            }
        }
        Ok(())
    }

    fn step_all(
        &self,
        coverage: &mut ConcurrencyCoverage,
        nexts: &mut Vec<(ConcurrencyAction, Self)>,
    ) -> Result<(), String> {
        nexts.clear();

        // 1. Bot 0 Chat Runs (Lane 0, FIFO for Queued; Resumable or oldest Queued may start
        //    when `(bot=0, lane=0)` has no executing Run and `executing(0) < cap`).
        let bot0_exec = self.executing_for_bot(0);
        let bot0_chat_exec = self.executing_in_lane(0, 0);
        for slot in 0..2usize {
            match self.chat_bot0[slot] {
                ConcRunPhase::Queued => {
                    // FIFO within the same `(bot, container)` lane: slot 1 waits while slot 0 is Queued.
                    if slot == 1 && self.chat_bot0[0] == ConcRunPhase::Queued {
                        continue;
                    }
                    if bot0_chat_exec > 0 {
                        coverage.lane_blocked_start += 1;
                    } else if bot0_exec >= usize::from(self.limit) {
                        coverage.cap_blocked_start += 1;
                    } else if self.fifo_blocks_start(0, 0) {
                        coverage.fifo_blocked_start += 1;
                    } else {
                        let mut next = *self;
                        next.chat_bot0[slot] = ConcRunPhase::Running;
                        if slot == 1 && self.chat_bot0[0] == ConcRunPhase::Waiting {
                            coverage.waiting_freed_same_lane += 1;
                        }
                        nexts.push((
                            ConcurrencyAction::StartChatRun {
                                bot: 0,
                                slot: slot as u8,
                            },
                            next,
                        ));
                    }
                }
                ConcRunPhase::Resumable => {
                    if bot0_chat_exec > 0 {
                        coverage.lane_blocked_start += 1;
                    } else if bot0_exec >= usize::from(self.limit) {
                        coverage.cap_blocked_start += 1;
                    } else if self.fifo_blocks_start(0, 0) {
                        coverage.fifo_blocked_start += 1;
                    } else {
                        let mut next = *self;
                        next.chat_bot0[slot] = ConcRunPhase::Running;
                        nexts.push((
                            ConcurrencyAction::StartChatRun {
                                bot: 0,
                                slot: slot as u8,
                            },
                            next,
                        ));
                    }
                }
                ConcRunPhase::Running => {
                    let mut wait = *self;
                    wait.chat_bot0[slot] = ConcRunPhase::Waiting;
                    nexts.push((
                        ConcurrencyAction::ChatRunWaits {
                            bot: 0,
                            slot: slot as u8,
                        },
                        wait,
                    ));
                    let mut done = *self;
                    done.chat_bot0[slot] = ConcRunPhase::Done;
                    nexts.push((
                        ConcurrencyAction::ChatRunFinishes {
                            bot: 0,
                            slot: slot as u8,
                        },
                        done,
                    ));
                }
                ConcRunPhase::Waiting => {
                    let mut resumable = *self;
                    resumable.chat_bot0[slot] = ConcRunPhase::Resumable;
                    nexts.push((
                        ConcurrencyAction::ChatRunWaitAnswered {
                            bot: 0,
                            slot: slot as u8,
                        },
                        resumable,
                    ));
                }
                ConcRunPhase::Done => {}
            }
        }

        // 2. Bot 1 Chat Run (Container 0).
        let bot1_exec = self.executing_for_bot(1);
        match self.chat_bot1 {
            ConcRunPhase::Queued | ConcRunPhase::Resumable => {
                if bot1_exec >= usize::from(self.limit) {
                    coverage.cap_blocked_start += 1;
                } else if self.fifo_blocks_start(1, 0) {
                    coverage.fifo_blocked_start += 1;
                } else {
                    let mut next = *self;
                    next.chat_bot1 = ConcRunPhase::Running;
                    nexts.push((ConcurrencyAction::StartChatRun { bot: 1, slot: 0 }, next));
                }
            }
            ConcRunPhase::Running => {
                let mut wait = *self;
                wait.chat_bot1 = ConcRunPhase::Waiting;
                nexts.push((ConcurrencyAction::ChatRunWaits { bot: 1, slot: 0 }, wait));
                let mut done = *self;
                done.chat_bot1 = ConcRunPhase::Done;
                nexts.push((ConcurrencyAction::ChatRunFinishes { bot: 1, slot: 0 }, done));
            }
            ConcRunPhase::Waiting => {
                let mut resumable = *self;
                resumable.chat_bot1 = ConcRunPhase::Resumable;
                nexts.push((
                    ConcurrencyAction::ChatRunWaitAnswered { bot: 1, slot: 0 },
                    resumable,
                ));
            }
            ConcRunPhase::Done => {}
        }

        // 3. Board scheduling per Board container (oldest Ready Task first on each Board).
        //    Candidate Bots must have an idle lane on that Task's Thread and
        //    `active_lane_load < cap`, selecting the candidate with the fewest
        //    active Runs (tie-breaking by Bot ID).
        let loads = [self.active_lane_load(0), self.active_lane_load(1)];
        for board_container in [CONC_BOARD0_CONTAINER, CONC_BOARD1_CONTAINER] {
            let task_idx = if board_container == CONC_BOARD0_CONTAINER {
                if self.tasks[0] == ConcTaskSlot::Ready {
                    0
                } else if self.tasks[1] == ConcTaskSlot::Ready {
                    1
                } else {
                    continue;
                }
            } else if self.tasks[2] == ConcTaskSlot::Ready {
                2
            } else {
                continue;
            };

            let task_lane = task_idx + 1;
            let mut best: Option<(usize, usize)> = None;
            let mut eligible_count = 0usize;
            let mut all_at_cap = true;
            for (bot, &load) in loads.iter().enumerate() {
                let lane_is_idle = self.lane_idle(bot, task_lane);
                if load < usize::from(self.limit) {
                    all_at_cap = false;
                }
                if !lane_is_idle {
                    continue;
                }
                if load >= usize::from(self.limit) {
                    coverage.claim_blocked_by_cap += 1;
                    continue;
                }
                eligible_count += 1;
                let candidate = (load, bot);
                if best.is_none_or(|prev| candidate < prev) {
                    best = Some(candidate);
                }
            }

            if let Some((chosen_load, chosen_bot)) = best {
                // Transition-level safety checks: chosen Bot must satisfy lane-idle, cap,
                // fewest-active-Runs spreading, and Bot-ID tie-break, and Task must be Ready.
                if self.tasks[task_idx] != ConcTaskSlot::Ready {
                    return Err(format!("attempted to double-claim task {task_idx}"));
                }
                if !self.lane_idle(chosen_bot, task_lane)
                    || self.executing_for_bot(chosen_bot) >= usize::from(self.limit)
                    || chosen_load >= usize::from(self.limit)
                {
                    return Err(format!(
                        "ineligible claimant chosen: bot={chosen_bot} board={board_container} \
                         task={task_idx} load={chosen_load}"
                    ));
                }
                if eligible_count == 2 {
                    let (load0, load1) = (loads[0], loads[1]);
                    if load0 == load1 {
                        if chosen_bot != 0 {
                            return Err(format!(
                                "tie-break violated: both loads={load0}, chose bot {chosen_bot}"
                            ));
                        }
                        coverage.tie_broken_by_bot_id += 1;
                    } else if load1 < load0 {
                        if chosen_bot != 1 {
                            return Err(format!(
                                "spreading violated: load0={load0} load1={load1}, chose bot {chosen_bot}"
                            ));
                        }
                        coverage.spread_to_bot1 += 1;
                    } else {
                        if chosen_bot != 0 {
                            return Err(format!(
                                "spreading violated: load0={load0} load1={load1}, chose bot {chosen_bot}"
                            ));
                        }
                        coverage.spread_to_bot0 += 1;
                    }
                }
                let mut next = *self;
                next.tasks[task_idx] = ConcTaskSlot::Claimed {
                    bot: chosen_bot as u8,
                    phase: ConcRunPhase::Queued,
                };
                coverage.claims_made += 1;
                nexts.push((
                    ConcurrencyAction::ClaimBoardTask {
                        board_container: board_container as u8,
                        task: task_idx as u8,
                        bot: chosen_bot as u8,
                    },
                    next,
                ));
            } else if all_at_cap {
                coverage.all_claimants_at_cap_deferred += 1;
            }
        }

        // 4. Claimed Board Task Run lifecycle transitions.
        for task_idx in 0..self.tasks.len() {
            let ConcTaskSlot::Claimed { bot, phase } = self.tasks[task_idx] else {
                continue;
            };
            let b = usize::from(bot);
            let task_lane = task_idx + 1;
            match phase {
                ConcRunPhase::Queued | ConcRunPhase::Resumable => {
                    if self.executing_in_lane(b, task_lane) > 0 {
                        coverage.lane_blocked_start += 1;
                    } else if self.executing_for_bot(b) >= usize::from(self.limit) {
                        coverage.cap_blocked_start += 1;
                    } else if self.fifo_blocks_start(b, task_lane) {
                        coverage.fifo_blocked_start += 1;
                    } else {
                        let mut next = *self;
                        next.tasks[task_idx] = ConcTaskSlot::Claimed {
                            bot,
                            phase: ConcRunPhase::Running,
                        };
                        nexts.push((
                            ConcurrencyAction::StartTaskRun {
                                task: task_idx as u8,
                            },
                            next,
                        ));
                    }
                }
                ConcRunPhase::Running => {
                    let mut wait = *self;
                    wait.tasks[task_idx] = ConcTaskSlot::Claimed {
                        bot,
                        phase: ConcRunPhase::Waiting,
                    };
                    nexts.push((
                        ConcurrencyAction::TaskRunWaits {
                            task: task_idx as u8,
                        },
                        wait,
                    ));
                    let mut done = *self;
                    done.tasks[task_idx] = ConcTaskSlot::Completed;
                    nexts.push((
                        ConcurrencyAction::TaskRunFinishes {
                            task: task_idx as u8,
                        },
                        done,
                    ));
                }
                ConcRunPhase::Waiting => {
                    let mut resumable = *self;
                    resumable.tasks[task_idx] = ConcTaskSlot::Claimed {
                        bot,
                        phase: ConcRunPhase::Resumable,
                    };
                    nexts.push((
                        ConcurrencyAction::TaskRunWaitAnswered {
                            task: task_idx as u8,
                        },
                        resumable,
                    ));
                }
                ConcRunPhase::Done => {
                    return Err(format!(
                        "claimed task {task_idx} held terminal RunPhase::Done"
                    ));
                }
            }
        }

        // 5. Dynamic Space concurrency-limit updates. Lowering changes only the
        //    limit (never an active Run's phase), while raising creates fresh
        //    start transitions for queued lanes.
        let has_queued = self
            .chat_bot0
            .iter()
            .any(|phase| matches!(phase, ConcRunPhase::Queued | ConcRunPhase::Resumable))
            || matches!(
                self.chat_bot1,
                ConcRunPhase::Queued | ConcRunPhase::Resumable
            )
            || self.tasks.iter().any(|task| {
                matches!(
                    task,
                    ConcTaskSlot::Claimed {
                        phase: ConcRunPhase::Queued | ConcRunPhase::Resumable,
                        ..
                    }
                )
            });
        let active = self.executing_for_bot(0) + self.executing_for_bot(1);
        for limit in 1..=CONC_MAX_RUNS_PER_BOT as u8 {
            if limit == self.limit {
                continue;
            }
            if limit < self.limit && active > 0 {
                coverage.limit_lowered_with_active += 1;
            }
            if limit > self.limit && has_queued {
                coverage.limit_raised_with_queued += 1;
            }
            let mut next = *self;
            next.limit = limit;
            nexts.push((ConcurrencyAction::SetConcurrencyLimit { limit }, next));
        }

        coverage.transitions += nexts.len();
        Ok(())
    }

    /// Lossless 23-bit encoding for fast BFS state indexing.
    #[inline]
    fn pack(&self) -> u64 {
        let mut bits = 0u64;
        let mut shift = 0u32;
        macro_rules! push {
            ($val:expr, $width:expr) => {{
                let v = u64::from($val);
                debug_assert!(
                    v < (1u64 << $width),
                    "value {v} overflows {}-bit slot",
                    $width
                );
                bits |= v << shift;
                shift += $width;
            }};
        }
        push!(self.chat_bot0[0] as u8, 3);
        push!(self.chat_bot0[1] as u8, 3);
        push!(self.chat_bot1 as u8, 3);
        for task in self.tasks {
            push!(task.encode(), 4);
        }
        push!(self.limit, 2);
        debug_assert!(shift <= 64);
        bits
    }
}

fn reconstruct_concurrency_trace(target: ConcurrencyState) -> String {
    let init = ConcurrencyState::initial();
    if target == init {
        return String::new();
    }
    let mut visited: HashSet<u64, FastU64BuildHasher> =
        HashSet::with_hasher(FastU64BuildHasher::default());
    let mut parents: HashMap<ConcurrencyState, (ConcurrencyState, ConcurrencyAction)> =
        HashMap::new();
    let mut queue: VecDeque<ConcurrencyState> = VecDeque::new();
    let mut nexts = Vec::with_capacity(16);
    let mut coverage = ConcurrencyCoverage::default();
    visited.insert(init.pack());
    queue.push_back(init);
    while let Some(state) = queue.pop_front() {
        if state.step_all(&mut coverage, &mut nexts).is_err() {
            break;
        }
        for &(action, next) in &nexts {
            if visited.insert(next.pack()) {
                parents.insert(next, (state, action));
                if next == target {
                    let mut trace = Vec::new();
                    let mut cursor = target;
                    while let Some(&(prev, act)) = parents.get(&cursor) {
                        trace.push((act, cursor));
                        cursor = prev;
                    }
                    trace.reverse();
                    let mut out = String::new();
                    for (i, (act, st)) in trace.iter().enumerate() {
                        out.push_str(&format!("  step {}: {:?} -> {:?}\n", i + 1, act, st));
                    }
                    return out;
                }
                queue.push_back(next);
            }
        }
    }
    String::new()
}

#[test]
fn per_conversation_concurrency_and_board_claiming_exhaustive_bfs() {
    let init = ConcurrencyState::initial();
    let mut index_by_key: HashMap<u64, u32, FastU64BuildHasher> =
        HashMap::with_capacity_and_hasher(65_536, FastU64BuildHasher::default());
    let mut states: Vec<ConcurrencyState> = Vec::with_capacity(65_536);
    let mut reverse_edges: Vec<Vec<u32>> = Vec::with_capacity(65_536);
    let mut queue: VecDeque<u32> = VecDeque::with_capacity(16_384);
    let mut nexts: Vec<(ConcurrencyAction, ConcurrencyState)> = Vec::with_capacity(16);
    let mut coverage = ConcurrencyCoverage::default();

    if let Err(reason) = init.check_invariants(&mut coverage) {
        panic!("Concurrency initial invariant violated: {reason}\nstate={init:?}");
    }
    index_by_key.insert(init.pack(), 0);
    states.push(init);
    reverse_edges.push(Vec::new());
    queue.push_back(0);

    while let Some(state_id) = queue.pop_front() {
        let state = states[state_id as usize];
        if let Err(reason) = state.step_all(&mut coverage, &mut nexts) {
            panic!(
                "Concurrency transition invariant violated: {reason}\nfrom={state:?}\ntrace:\n{}",
                reconstruct_concurrency_trace(state)
            );
        }
        for &(action, next) in &nexts {
            let key = next.pack();
            let next_id = if let Some(&existing) = index_by_key.get(&key) {
                existing
            } else {
                if let Err(reason) = next.check_invariants(&mut coverage) {
                    panic!(
                        "Concurrency post-transition invariant violated after {action:?}: \
                         {reason}\nnext={next:?}\ntrace:\n{}",
                        reconstruct_concurrency_trace(state)
                    );
                }
                let id = states.len() as u32;
                index_by_key.insert(key, id);
                states.push(next);
                reverse_edges.push(Vec::new());
                queue.push_back(id);
                id
            };
            reverse_edges[next_id as usize].push(state_id);
        }
    }

    // Liveness / deadlock-freedom via reverse BFS: every reachable state MUST
    // have a path to the drained state where all Chat Runs are Done and all
    // Board Tasks are Completed.
    let mut can_drain = vec![false; states.len()];
    let mut rev_queue: VecDeque<u32> = VecDeque::new();
    for (idx, state) in states.iter().enumerate() {
        if state.is_drained() {
            can_drain[idx] = true;
            rev_queue.push_back(idx as u32);
        }
    }
    while let Some(id) = rev_queue.pop_front() {
        for &pred in &reverse_edges[id as usize] {
            if !can_drain[pred as usize] {
                can_drain[pred as usize] = true;
                rev_queue.push_back(pred);
            }
        }
    }
    for (idx, state) in states.iter().enumerate() {
        if !can_drain[idx] {
            panic!(
                "Concurrency liveness violated (state cannot drain to all Tasks completed): \
                 {state:?}\ntrace:\n{}",
                reconstruct_concurrency_trace(*state)
            );
        }
    }

    println!(
        "concurrency_bfs: visited={} transitions={} claims={} spread_bot1={} spread_bot0={} \
         tie_bot_id={} blocked_cap={} all_at_cap={} at_cap={} \
         cap_blocked_start={} lane_blocked_start={} waiting_at_cap={} \
         waiting_freed_same_lane={} both_boards_same_bot={} same_board_parallel_bots={} \
         same_board_parallel_same_bot={} limit_lowered_with_active={} \
         limit_raised_with_queued={} fifo_blocked_start={}",
        states.len(),
        coverage.transitions,
        coverage.claims_made,
        coverage.spread_to_bot1,
        coverage.spread_to_bot0,
        coverage.tie_broken_by_bot_id,
        coverage.claim_blocked_by_cap,
        coverage.all_claimants_at_cap_deferred,
        coverage.concurrent_runs_at_cap,
        coverage.cap_blocked_start,
        coverage.lane_blocked_start,
        coverage.waiting_while_at_cap,
        coverage.waiting_freed_same_lane,
        coverage.both_boards_claimed_by_same_bot,
        coverage.same_board_parallel_bots,
        coverage.same_board_parallel_same_bot,
        coverage.limit_lowered_with_active,
        coverage.limit_raised_with_queued,
        coverage.fifo_blocked_start,
    );
    assert!(
        states.len() > 1_000,
        "expected rich concurrency state space, visited only {}",
        states.len()
    );
    for (name, count) in [
        ("claims_made", coverage.claims_made),
        ("spread_to_bot1", coverage.spread_to_bot1),
        ("spread_to_bot0", coverage.spread_to_bot0),
        ("tie_broken_by_bot_id", coverage.tie_broken_by_bot_id),
        ("claim_blocked_by_cap", coverage.claim_blocked_by_cap),
        (
            "all_claimants_at_cap_deferred",
            coverage.all_claimants_at_cap_deferred,
        ),
        ("concurrent_runs_at_cap", coverage.concurrent_runs_at_cap),
        ("cap_blocked_start", coverage.cap_blocked_start),
        ("lane_blocked_start", coverage.lane_blocked_start),
        ("waiting_while_at_cap", coverage.waiting_while_at_cap),
        ("waiting_freed_same_lane", coverage.waiting_freed_same_lane),
        (
            "both_boards_claimed_by_same_bot",
            coverage.both_boards_claimed_by_same_bot,
        ),
        (
            "same_board_parallel_bots",
            coverage.same_board_parallel_bots,
        ),
        (
            "same_board_parallel_same_bot",
            coverage.same_board_parallel_same_bot,
        ),
        (
            "limit_lowered_with_active",
            coverage.limit_lowered_with_active,
        ),
        (
            "limit_raised_with_queued",
            coverage.limit_raised_with_queued,
        ),
        ("fifo_blocked_start", coverage.fifo_blocked_start),
    ] {
        assert!(count > 0, "the concurrency model never exercised {name}");
    }
}
