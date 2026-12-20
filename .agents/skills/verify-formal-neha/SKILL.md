---
name: verify-formal-neha
description: Run, update, and mutation-falsify Neha's exhaustive BFS formal models for Cluster lease/epoch/purge fencing and Board claim-chain Subagent settlement.
disable-model-invocation: true
---

# Formal Verification (Neha)

Pure-Rust exhaustive BFS state-space checkers live in [`crates/neha-space/src/formal_models.rs`](../../../crates/neha-space/src/formal_models.rs) and run inside `just test` with zero external solver dependencies.

## Sync metadata

- `sync_commit`: `a7b36ffb8414c507a245030e42067275c9b2c3b5`
- Model implementation: [`crates/neha-space/src/formal_models.rs`](../../../crates/neha-space/src/formal_models.rs)
- Covered production sources:
  - **Model 1 (Cluster Lease / Fencing / Watchdog / Supervisor Epoch & Purge Tombstone)**:
    - [`crates/neha-record-sql/src/postgres/lease.rs`](../../../crates/neha-record-sql/src/postgres/lease.rs)
    - [`crates/neha-record-sql/src/postgres/cluster.rs`](../../../crates/neha-record-sql/src/postgres/cluster.rs)
    - [`crates/neha-supervisor-k8s/src/supervisor/`](../../../crates/neha-supervisor-k8s/src/supervisor/)
  - **Model 2 (Board Task Claim Chain / Subagent Settlement / Cascade)**:
    - [`crates/neha-space/src/board/continuation.rs`](../../../crates/neha-space/src/board/continuation.rs) (invoked directly via `continuation_steps` & `stays_blocked`)
    - [`crates/neha-space/src/board/reactor.rs`](../../../crates/neha-space/src/board/reactor.rs)
    - [`crates/neha-record/src/state/task_chain.rs`](../../../crates/neha-record/src/state/task_chain.rs)

Before editing any covered file, check `git diff <sync_commit>..HEAD -- <covered files>`. When a covered contract changes, update `formal_models.rs` and bump `sync_commit` in the same PR.

## Verified invariants

1. **Cluster (`cluster_lease_fencing_epoch_and_purge_tombstone_exhaustive_bfs`)**:
   - No split-brain or out-of-order fencing token write ever commits (protected by `FOR SHARE` owner+token match).
   - No stale-epoch Supervisor request creates, starts, stops, resets, or deletes a newer Worker/PVC.
   - Once `neha.purged=true` is recorded, no delayed create/start resurrects a Worker or PVC.
   - Non-vacuity guards assert takeovers, rejected stale writes, rejected stale Supervisor ops, and rejected post-purge creates were all exercised.
2. **Board (`board_claim_chain_settlement_exhaustive_bfs`)**:
   - Calls real `continuation_steps` and `stays_blocked` on every transition.
   - No premature `Completed` settlement while `active_children > 0`, `undelivered > 0`, `waiting`, or binding did not succeed.
   - No orphan active Subagent children after any terminal Task state (`Completed`, `Failed`, `Ready`, `Canceled`).
   - No direct `Blocked -> Completed` transition without an intermediate `Step::Claim`.
   - Unresolved cold claim walks emit zero steps and preserve `stays_blocked`.
   - Deadlock-freedom (reverse BFS excluding manual `task.cancel`): every reachable bound state has a path to natural settlement (`Completed`, `Failed`, or `Ready`).

## Run

```bash
cargo test --locked --all-features -p neha-space --lib formal_models -- --nocapture
```

## Mutation-falsification protocol

Whenever you modify a model or its covered production code, prove the checker still catches real bugs before trusting a green pass:

1. **Falsify Model 1**: Temporarily weaken the `FOR SHARE` guard (`pg_guard_ok`) or `sup_purged` guard in [`formal_models.rs`](../../../crates/neha-space/src/formal_models.rs), run the command above, confirm it panics with a concrete step-by-step counterexample trace, then revert.
2. **Falsify Model 2**: Temporarily comment out the `if snapshot.active_children > 0` guard in [`crates/neha-space/src/board/continuation.rs`](../../../crates/neha-space/src/board/continuation.rs), run the command above, confirm `board_claim_chain_settlement_exhaustive_bfs` panics with a premature `Completed` counterexample trace, then revert cleanly.
