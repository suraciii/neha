# Billing

[product.md](product.md) states what Billing meters and who pays. This page states ledger boundaries, settlement guarantees, fail-closed admission, and draining invariants.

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

- **Separation and storage**: Space auxiliary tables outside Record and projections separate Model usage from Hosted Compute slices ([PostgreSQL expand and contract](../space/cluster/design.md#postgresql-expand-and-contract)), summing both for Member spend and unsynced Deployment spend.
- **Control Plane isolation**: Debits commit atomically with usage rows, ignore duplicate keys, and store billing metadata only—never chat content, Bot names, or Files. Hourly rate and pause live solely in Control Plane config.
- **Reservation isolation**: Hosted Compute never joins Model quota reservations because Workers settle in 60-second slices, preventing small balances from blocking initial Model calls.

## Settlement and reconciliation

- **Write-ahead and replay**: Each slice writes locally under a deterministic `(space, session, slice)` key before requesting a Control Plane debit. Failed debits stay unsynced, retry on settlement, admission, and start, and count against effective spend.
- **Session bounds and deferred close**: Compute sessions never survive Space restarts (crashes lose at most the open slice), and Free rates still record runtime rows. If the rate is unreadable at close, the final slice queues in a bounded memory buffer until an authoritative rate arrives rather than guessing Free.
- **Zero rounding drift**: Each session tracks active rate segments; rate changes open a new segment at the prior settlement boundary without rebilling earlier seconds. Slices charge the difference between cumulative half-up rounded segment totals, guaranteeing zero rounding drift across any split.

## Admission

- **Single authority and fail closed**: One gate evaluates pause, suspension, Free rate, owner limit, and credit minus unsynced spend (single-Space checks Member limit alone; Local fixes zero). Any read failure refuses without auto-retry.
- **Privacy boundary**: Refusals expose personal spend amounts and reset dates only to the Computer's owner, hiding them from Group and shared-Bot readers.

## Worker draining

```mermaid
stateDiagram-v2
    [*] --> Awake: Worker registers
    Awake --> Draining: admission refuses
    Draining --> Stopped: idle, Action ends, or 60s elapse
    Stopped --> [*]: final slice settles, Workspace stays
```

- **Runtime mark**: Draining is a runtime mark carrying reason and deadline without adding a new `WorkerPhase`. It stops reconnecting Workers before serving, refuses Computer Actions and Watch, lets textual Runs finish, and activates immediately when a Model debit exhausts credit or owner limit.
