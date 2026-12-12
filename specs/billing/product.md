# Billing

## Authority

Owned by billing. [Model](../model/product.md) owns Model usage and pricing, [Computer](../computer/product.md) owns Hosted Computer wakefulness, and [design.md](design.md) owns the ledgers and settlement mechanics.

## Laws

1. Every charge writes one immutable ledger row once and reads identically afterward.
2. Space Member monthly limits cover Model usage and Hosted Compute, and a multi-Space Deployment's credit balance covers both.
3. Hosted Compute usage belongs exclusively to the Hosted Computer's owner.
4. One Deployment hourly rate prices Hosted Compute per second, and a rate of zero is Free.
5. Priced Hosted Compute is admitted only while the owner's monthly limit allows it and, on multi-Space Deployments, Space credit allows it.
6. Stopping or draining a Hosted Computer preserves its Workspace and Files.

## What is metered

Billing meters Hosted Compute only for the awake runtime of a worker-backed Hosted Computer. Local Computers, process-local Hosted Computers, and asleep Workers consume none.

| Computer | Hosted Compute | Price |
| --- | --- | --- |
| Local Computer, any Deployment | None | Never charged |
| Process-local Hosted Computer | None | Never charged |
| Worker-backed Hosted Computer, Local Deployment | Runtime | Free |
| Worker-backed Hosted Computer, Hosted Deployment | Runtime | Deployment hourly rate (Free by default) |

Workspace storage is not metered; per-User and per-Space Hosted Computer counts govern it.

## Metering

A Compute session opens when a worker-backed Hosted Computer registers its channel as awake and closes on stop or disconnect, settling any remainder.

| State | Metered |
| --- | --- |
| Live Run Computer demand: Computer tool, Hosted Watcher check, Watch, or Wake | Yes |
| Quiet Automation Watcher check, Wake hold, or idle countdown | Yes |
| User watching a Screen or holding control, including reconnect grace | Yes |
| Image pulling, Worker scheduling, or failed cold start | No |
| Asleep, or reset in progress | No |

Sessions settle in 60-second Compute slices. Sessions shorter than one second write no row, and rate changes apply from the next slice.

## Pricing

- **Single hourly rate**: One Deployment-wide hourly rate (integer micro-USD per hour) prices Hosted Compute. A zero rate is Free: runtime records with zero charge.
- **Operator controls**: The Operator sets the rate and MAY pause Hosted Compute for the Deployment. Local Deployments always price every Worker at zero.
- **No retroactive changes**: Changing the hourly rate never rewrites recorded slices and takes effect on the next slice.

## Credits and quotas

- **Multi-Space credit balance**: The Operator configures Deployment Providers, published Models with authoritative prices, and one per-Space credit balance (`granted`, `spent`, `remaining`). The balance pays for Deployment Models and Hosted Compute.
- **Operator credit actions**: The Operator MAY grant or revoke credit with an audit note, suspend hosted access, or grant a one-time initial credit per Account. When email delivery is enabled, initial credit requires verified email.
- **Single-Space Deployment**: Single-Space Deployments hold no credit balance. Their Hosted Compute rate and pause come from the Control Plane, and nonzero rates check the Member limit alone.
- **Independent pause switches**: The Operator MAY pause all Deployment hosted Models and MAY pause Hosted Compute separately. Neither switch affects the other.
- **Space Member limits**: The Space Owner sets a default monthly limit and MAY override any User (`custom`, `$0`, `unlimited`); Admins MAY override Members only. Finite limits reset each UTC calendar month and cover Space Providers, Deployment Models, and Hosted Compute.
- **Enforcement**: Neha checks Member limits and, for Deployment Models, Space credit before Run start and before every Model step, including retries. A Board Task hitting a limit transitions to `failed` without automatic retry; refusals name the limit and reset time.
- **Personal independence**: Personal Models and Local Computers never consume Space Member limits or Deployment credit and keep working when credit is zero. Space Owners and Admins read Space usage; Members read their own.

## Who pays

- **Owner attribution**: Hosted Computer usage belongs solely to the Computer's owner regardless of which Bot or caller triggered work. Charges are never split across Acting Users or shared-Bot callers.
- **Shared Bots**: Calling another User's shared Bot incurs no Hosted Compute charge for the caller. The Computer owner's monthly limit governs its runtime.

## Admission

Billing evaluates every entrance that can start Hosted Compute and blocks refused entrances before any Worker starts.

| Entrance | Refusal behavior |
| --- | --- |
| Wake or Watch of a Hosted Computer | Refused immediately; panel or CLI states the reason |
| Quiet Automation Watcher check | Check starts; its Computer action returns the refusal, the Run records failure, and no Worker starts |
| Run on a Hosted Computer | Purely textual turns continue; the first Computer tool returns the refusal and no Worker starts |
| Queued Run that would wake a Hosted Computer | Model turn starts normally; only the Computer tool needing the Worker returns the refusal |
| `always_on` Hosted Computer | Stopped identically to any other Hosted Computer |

- **Pause and Free**: A paused Deployment refuses every entrance. A Free rate passes unless the Deployment is paused or the Space is suspended.
- **Multi-Space checks**: Nonzero rates refuse on exhausted credit, suspended Space, reached Member limit, or unreadable credit. Admission counts unsynced local debits so a Space never spends the same credit twice.
- **Single-Space checks**: Single-Space Deployments hold no credit balance, so nonzero rates pass on the Member limit alone.
- **Privacy-safe tool refusal**: A Computer tool refusal is safe for every reader, including the owner. It names the reached limit and whom to ask, omitting exact amounts and reset dates.

## Draining

- **Drain triggers**: A running Hosted Computer drains when its owner's limit is reached, Space credit runs out, the Deployment pauses, or the Space suspends. A Model charge exhausting credit or the owner's limit triggers the same drain immediately without waiting for the next slice.
- **Refused entrances**: A draining Computer refuses every new Computer Action, Hosted Watcher Computer action, and Watch. Purely textual Runs, Steps, and Model calls continue unaffected.
- **Stop and preservation**: The Computer stops immediately when no Action is in flight, or once the in-flight Action finishes within 60 seconds. Stopping preserves Workspace and Files; the next Computer demand starts it again from that Workspace.

## What a client reads

Billing exposes the hourly rate (`0` displays as Free), Hosted Compute spend and runtime, remaining Deployment credit where present, per-Computer runtime, and drain reasons. Spaces without Worker capability report no Hosted Compute usage; [Client](../client/product.md) and [CLI](../cli/product.md) define where each appears.
