# Billing

[product.md](product.md) states what Billing charges and who pays. This page states the ledgers, their settlement, and the boundaries Billing keeps.

## Authority

Owned by billing. It depends on [Space](../space/design.md#storage) for the database each Space writes and on the Control Plane for the credit balance it debits. [Computer](../computer/design.md#lifecycle) supplies the session a Compute charge belongs to.

## Laws

1. A charge is one immutable row, written once under one idempotency key.
2. The Space writes its row before it asks the Control Plane to debit.
3. The slices of one rate segment add up to exactly the charge for the whole segment.
4. A Compute charge exists only while a Compute session is open.
5. Admission reads one authority and refuses when that read fails.
6. Billing never reads a Model, Computer, or Bot aggregate to decide a charge; those contexts read Billing.
7. The Space and the Control Plane are each the only writer of their own ledger.

## Ledgers

| Ledger | Writer | Row |
| --- | --- | --- |
| `usage_records` | Space | One Model call's normalized tokens and cost |
| `compute_usage_records` | Space | One Compute slice |
| `host_deployment_usage` | Control Plane | One Deployment Model debit |
| `host_deployment_compute_usage` | Control Plane | One Deployment Compute debit |
| `host_space_credits` | Control Plane | One Space's credit balance and its Model and Compute shares |

The Space keeps its monthly Member spend and its unsynced Deployment spend as the sum of its two ledgers. The Control Plane adds a compute debit to the same `spent_micro_usd` and records that share in `compute_spent_micro_usd`, so a Model spend is the difference.

A compute debit settles in the same atomic transaction that records its usage row. A repeated idempotency key records and charges nothing.

The Control Plane ledgers hold billing metadata only: no chat content, no Bot name, and no File.

## Compute slices

A Compute session opens at channel registration and closes on stop, disconnect, or shutdown. A session does not survive a Space restart: a reconnect opens a new session, and a crash loses at most its open slice. A deferred final slice is lost only when the process stops before the Control Plane answers.

A final slice whose rate cannot be read defers instead of recording a guessed one. The Space keeps a bounded queue of those slices in memory and writes each at the next authoritative rate; it never writes a permanent Free row from an outage.

| Slice field | Contract |
| --- | --- |
| `idempotency_key` | `compute:{space_id}:{session_id}:{slice_index}`, unique, where `space_id` is `space` without a Control Plane seam |
| `owner_user_id` | The Hosted Computer's owner |
| `computer_id`, `computer_name`, `is_default` | The Computer, with the name snapshot a deletion keeps |
| `duration_seconds` | Whole seconds since the previous settlement |
| `rate_micro_usd_per_hour`, `cost_micro_usd` | The rate in effect and the slice charge |
| `billing_scope` | `deployment` with a Control Plane credit seam, otherwise `space` |
| `deployment_synced` | False until the Control Plane confirms a deployment debit |
| `month_key`, `day_key` | UTC month and day |

A slice carries no vCPU, memory, or compute profile. The Supervisor contract exposes no resource shape, and pricing is per hour.

## Rate segments

A session keeps its rate segment: the rate, the whole seconds settled, and the charge settled. A slice under a changed rate opens a new segment at the previous settlement boundary, so the change applies to the seconds after it and no earlier second is rebilled.

```text
segment_cost(seconds, rate):
  if seconds == 0 or rate == 0: 0
  otherwise: (seconds * rate + 1800) / 3600, integer division
```

The formula rounds one settled total half up. A slice charges the new total minus the previous total, so a session's slices add up to one settlement with zero error.

## Settlement and reconciliation

The Space records a slice before it asks the Control Plane to debit it. A failed debit leaves `deployment_synced` false, and the Space retries that row at its next settlement, at its next admission check, and at start; a confirmed debit marks it synced.

Admission counts the unsynced deployment rows, so a Space never spends a credit balance it already consumed. A replay of the same idempotency key charges nothing.

`compute_usage_records` also records a Free rate's runtime, and a multi-Space Deployment receives that zero-cost debit for its usage report.

## Admission

One function decides every entrance. It reads the policy, the owner's monthly spend, and, on a multi-Space Deployment, the Space's credit balance through the Control Plane seam.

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

A failed read of the store or the seam refuses, and no entrance retries it on its own. A refusal carries the spent amount and the reset date only when the Acting User owns the Computer.

A Deployment with a credit ledger is multi-Space; a single-Space Deployment keeps no credit balance and admits a nonzero rate on the Member limit alone. The effective credit balance is the reported remaining credit minus the Deployment spend the Space has recorded but not yet synced.

The Control Plane holds the live rate and pause. A Space reads them through `compute_policy(space_id)`; on a multi-Space Deployment the credit seam also exposes `record_compute_debit(debit)`, which returns the credit balance after the debit. A single-Space Deployment reads the same deployment configuration in-process, and a Local Deployment's rate is zero.

## Worker draining

```mermaid
stateDiagram-v2
    [*] --> Awake: a Worker registers
    Awake --> Draining: admission refuses
    Draining --> Stopped: no Action is in flight
    Draining --> Stopped: the Action ends
    Draining --> Stopped: 60 seconds elapse
    Stopped --> [*]: the final slice settles and the Workspace stays
```

`WorkerPhase` keeps its three values, and draining is a runtime mark with a reason and an optional deadline. A draining Computer refuses every new Computer Action, Hosted Watcher check, and Watch; a purely textual Run is not refused. A Worker that reconnects while draining stops before it serves.

A Model debit that spends the last credit or reaches the owner's limit marks the same drain at once, without waiting for the next slice. A purely textual Run is not refused by that drain; its next Computer tool answers with the reason.

## Schema and compatibility

Space schema 40 adds `compute_usage_records`. A SQLite Space migrates in place and sets both versions to 40; a PostgreSQL Space expands to add the table at its current physical version and advances to 40 at contract. The table is auxiliary: it never enters the record, and no projection certifies it.

The Control Plane keeps `SCHEMA_VERSION = 12` and adds its rate, pause, compute share, and usage table with idempotent statements. The migration copies the table through the Deployment's table map.

The hourly rate has one home in the Control Plane's deployment configuration, and a Space's quota policy holds no copy.

The command surface adds optional fields with defaults, so protocol 28 keeps its version. The rate, the pause, and the compute spend use the Control Plane's existing admin billing and usage routes. The Supervisor protocol, its images, and their requests do not change.

## Boundary with the Model ledger

A Model call records tokens and cost in `usage_records`; Hosted Compute records runtime and cost in `compute_usage_records`. Both rows are immutable, both name a User, and both count in the Space's monthly and unsynced sums.

The ledgers stay separate: a Model row holds no seconds and a compute row holds no token. One Member limit and one Space credit add the two totals.

A Compute charge never joins the Model quota reservation, because a Worker holds one running session and its slice settles every minute. Mixing the two in one reservation would refuse a Bot's first Model call on a nearly empty credit balance.
