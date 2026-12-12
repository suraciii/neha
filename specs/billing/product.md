# Billing

## Authority

Owned by billing. [Model](../model/product.md) owns Model usage and pricing, [Computer](../computer/product.md) owns Hosted Computer wakefulness, and [design.md](design.md) owns ledgers and settlement mechanics.

## Laws

1. Every charge writes one immutable ledger row once and reads identically afterward.
2. Space Member monthly limits cover Model usage and Hosted Compute, and a multi-Space Deployment's credit balance covers both.
3. Hosted Compute usage belongs exclusively to the Hosted Computer's owner.
4. One Deployment hourly rate prices Hosted Compute per second, and a rate of zero is Free.
5. Priced Hosted Compute is admitted only while the owner's monthly limit allows it and, on multi-Space Deployments, Space credit allows it.
6. Stopping or draining a Hosted Computer preserves its Workspace and Files.

## Metering and pricing

Billing meters only awake worker-backed Hosted Computer runtime; Local Computers, process-local Hosted Computers, Workspace storage, and asleep Workers consume none.

- **Window and slices**: Sessions open at Worker registration, close on stop or disconnect, and settle in 60-second slices (< 1s writes no row). Live demand, Automation checks, Wake holds, idle countdowns, and Screen watches meter; image pulls, cold-start failures, sleep, and resets do not.
- **Rate and ownership**: One Deployment hourly rate (micro-USD/hr; 0 = Free, always 0 on Local) applies from the next slice without rewriting history. Charges belong solely to the Computer's owner and never split across callers.

## Credits and quotas

- **Multi-Space credit**: Operators set one per-Space balance (`granted`, `spent`, `remaining`) covering Deployment Models and Hosted Compute. Operators MAY grant/revoke credit with audit notes, suspend hosted access, or grant one-time initial credit per Account (requiring verified email when enabled).
- **Single-Space and pauses**: Single-Space Deployments keep no credit balance and check Member limits alone on nonzero rates. Operators pause Deployment Models and Hosted Compute independently.
- **Space Member limits**: Space Owners set a default monthly limit and override any User (`custom`, `$0`, `unlimited`); Admins override Members only. Finite limits reset each UTC month across Space Providers, Deployment Models, and Hosted Compute.
- **Enforcement and privacy**: Checks run before Run start and every Model step, including retries; Board Tasks hitting a limit transition to `failed` without auto-retry. Personal Models and Local Computers consume neither limits nor credit; Owners/Admins read Space usage while Members read only their own.

## Admission

Billing evaluates every entrance before starting a Worker. Wake and Watch refuse immediately, `always_on` Computers stop identically, and Runs or Automation checks run textually until a Computer tool refuses.

- **Policy checks**: A paused Deployment refuses every entrance; a Free rate passes unless paused or suspended. Nonzero rates fail closed on suspended Space, reached Member limit, exhausted credit (including unsynced debits), or unreadable credit; single-Space Deployments check the Member limit alone.
- **Privacy-safe tool refusal**: A Computer tool refusal names the reached limit and whom to ask. It omits personal spend amounts and reset dates so Group and shared-Bot readers never see another User's budget.

## Draining

- **Triggers**: A running Hosted Computer drains on reached owner limit, exhausted Space credit, Deployment pause, or Space suspension. A Model charge exhausting credit or the owner's limit triggers draining immediately without waiting for the next slice.
- **Behavior**: Draining refuses new Computer Actions, Hosted Watcher checks, and Watch while purely textual Runs continue. The Computer stops immediately when idle or once an in-flight Action finishes within 60 seconds, preserving its Workspace and Files.
