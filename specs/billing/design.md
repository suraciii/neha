# Billing

[product.md](product.md) states what Billing meters and who pays. This page states the ledgers, settlement mechanics, admission pseudocode, and draining boundaries.

## Authority

Owned by billing. It depends on [Space storage](../space/design.md#storage) for Space ledgers, the Control Plane for credit balances, and [Worker](../computer/worker/design.md#billing-gates) for Compute session lifecycle and billing gates.

## Laws

1. Every ledger charge writes one immutable row under one deterministic idempotency key so retries never double-charge.
2. The Space commits its local ledger row before asking the Control Plane to debit credit.
3. The slices of one rate segment sum to the exact charge for the whole segment.
4. Compute charges exist only while a Compute session is open.
5. Admission reads one authority and fails closed when that read fails.
6. Billing never reads Model, Computer, or Bot aggregates; those contexts read Billing.
7. Each Space and the Control Plane exclusively write their own ledgers.

## Ledgers

| Ledger | Writer | Row |
| --- | --- | --- |
| `usage_records` | Space | One Model call's normalized tokens and cost |
| `compute_usage_records` | Space | One Compute slice |
| `host_deployment_usage` | Control Plane | One Deployment Model debit |
| `host_deployment_compute_usage` | Control Plane | One Deployment Compute debit |
| `host_space_credits` | Control Plane | One Space's credit balance and its Model and Compute shares |

- **Aggregate sums**: The Space sums both local ledgers for monthly Member spend and unsynced Deployment spend. The Control Plane adds compute debits to `spent_micro_usd` and tracks them in `compute_spent_micro_usd`, deriving Model spend by subtraction.
- **Atomic debit and privacy**: Each Control Plane debit commits atomically with its usage row, ignoring duplicate idempotency keys. Control Plane ledgers hold billing metadata only, never chat content, Bot names, or Files.

## Compute slices

- **Session lifecycle**: A Compute session opens at channel registration and closes on stop, disconnect, or shutdown. Sessions never survive a Space restart; reconnects open new sessions, and crashes lose at most the open slice.
- **Deferred final slices**: If the rate cannot be read at session close, the Space queues the final slice in a bounded in-memory buffer. It settles at the next authoritative rate instead of guessing Free, losing it only if the process stops first.
- **Resource shape**: Slices omit vCPU, memory, and compute profiles because the Supervisor contract exposes no resource shape and pricing is strictly per hour.

| Slice field | Contract |
| --- | --- |
| `idempotency_key` | `compute:{space_id}:{session_id}:{slice_index}`, unique (`space_id` is `space` without a Control Plane seam) |
| `owner_user_id` | Hosted Computer's owner |
| `computer_id`, `computer_name`, `is_default` | Computer reference plus preserved name snapshot on deletion |
| `duration_seconds` | Whole seconds since the prior settlement |
| `rate_micro_usd_per_hour`, `cost_micro_usd` | Active hourly rate and slice charge |
| `billing_scope` | `deployment` with a Control Plane credit seam; otherwise `space` |
| `deployment_synced` | `false` until the Control Plane confirms a deployment debit |
| `month_key`, `day_key` | UTC month and day |

## Rate segments

A session tracks its active rate segment: hourly rate, whole seconds settled, and micro-USD settled. Any rate change opens a new segment at the prior settlement boundary so earlier seconds are never rebilled.

```text
segment_cost(seconds, rate):
  if seconds == 0 or rate == 0: 0
  otherwise: (seconds * rate + 1800) / 3600, integer division
```

Each slice charges `segment_cost(new_total_seconds, rate) - settled_cost`, rounding half up on the cumulative total so slices sum to the exact segment charge with zero drift.

## Settlement and reconciliation

- **Write-ahead order**: The Space writes its local slice before requesting a Control Plane debit. Failed debits leave `deployment_synced = false` and retry on the next settlement, admission check, and Space start.
- **Double-spend protection**: Admission includes unsynced deployment rows in effective spend, and idempotent Control Plane replay ignores duplicate keys.
- **Free reporting**: `compute_usage_records` records runtime for Free rates too, and multi-Space Deployments record that zero-cost debit for reporting.

## Admission

One authoritative function evaluates every entrance using the active policy, owner monthly spend, and (on multi-Space Deployments) the Control Plane credit balance.

```text
admit(policy, owner_spend, owner_limit, credit_ledger, balance, unsynced_spend):
  if policy.paused: refuse Paused
  if balance is present and balance.suspended: refuse Suspended
  if policy.rate == 0: allow
  if owner_limit is finite and owner_spend >= owner_limit: refuse OwnerLimitExceeded
  if not credit_ledger: allow
  if balance is absent: refuse SpaceCreditExhausted
  if balance.remaining <= unsynced_spend: refuse SpaceCreditExhausted
  allow
```

- **Fail-closed reads**: Any store or seam read failure refuses admission without automatic retry. Refusals include spent amounts and reset dates only when the Acting User owns the Computer.
- **Topology scope**: Multi-Space Deployments enforce `balance.remaining - unsynced_spend` via the credit ledger; single-Space Deployments keep no credit ledger and check the Member limit alone.
- **Policy seam**: Spaces read live rate and pause via `compute_policy(space_id)`; multi-Space credit seams also expose `record_compute_debit(debit)`, returning the post-debit balance. Single-Space Deployments read the same configuration in-process, and Local Deployments fix the rate at zero.

## Worker draining

```mermaid
stateDiagram-v2
    [*] --> Awake: Worker registers
    Awake --> Draining: admission refuses
    Draining --> Stopped: no Action in flight
    Draining --> Stopped: in-flight Action ends
    Draining --> Stopped: 60 seconds elapse
    Stopped --> [*]: final slice settles, Workspace stays
```

- **Runtime mark**: `WorkerPhase` retains its three values; draining is a runtime mark holding a reason and optional deadline. Draining refuses new Computer Actions, Hosted Watcher checks, and Watch, allows purely textual Runs, and stops any reconnecting Worker before serving.
- **Cross-resource trigger**: A Model debit exhausting credit or the owner's monthly limit sets the same drain mark immediately without waiting for the next slice. Purely textual Runs continue until a Computer tool returns the refusal reason.

## Schema and compatibility

- **Space and Control Plane storage**: Space compute metering uses auxiliary table `compute_usage_records` outside the Record and projections, expanding and contracting per [PostgreSQL expand and contract](../space/cluster/design.md#postgresql-expand-and-contract). The hourly rate and pause live solely in Control Plane deployment config with no Space quota copy.
- **Wire stability**: Command surface additions stay optional with defaults so existing clients remain compatible. Rate, pause, and compute spend reuse existing Control Plane admin billing and usage routes; Supervisor protocol, images, and requests stay unchanged.

## Boundary with the Model ledger

- **Ledger separation**: `usage_records` holds Model tokens and cost; `compute_usage_records` holds Hosted Compute seconds and cost. Both are immutable, attributed to a User, and summed together for Member limits and Space credit.
- **Reservation isolation**: Hosted Compute never joins Model quota reservations because a Worker settles in 60-second slices. Mixing them into one reservation would block a Bot's initial Model call when remaining credit is small.
