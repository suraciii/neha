# Billing

## Authority

Owned by billing. [Model](../model/product.md) states what a Model call uses and its price, [Computer](../computer/product.md) states when a Hosted Computer is awake, and [design](design.md) states where the ledgers live.

## Laws

1. A charge is recorded once in an immutable ledger row and reads the same afterward.
2. Members' monthly limits cover Model usage and Hosted Compute, and a multi-Space Deployment's credit balance covers both.
3. Hosted Compute usage belongs to the Hosted Computer's owner.
4. An hourly rate prices Hosted Compute per second, and a zero rate is Free.
5. Billing admits a priced Hosted Compute only while the owner's monthly limit allows it and, on a multi-Space Deployment, the Space's credit allows it.
6. A stopped Hosted Computer keeps its Workspace and Files.

## What is metered

Billing meters Hosted Compute only for the runtime of a worker-backed Hosted Computer. A Local Computer, a process-local Hosted Computer, and a Worker that is not awake consume no Hosted Compute.

| Computer | Hosted Compute | Price |
| --- | --- | --- |
| Local Computer, any Deployment | None | Never charged |
| Process-local Hosted Computer | None | Never charged |
| Worker-backed Hosted Computer, Local Deployment | Runtime | Free |
| Worker-backed Hosted Computer, Hosted Deployment | Runtime | The Deployment's rate, Free by default |

Workspace storage is not metered. The Space governs it through its per-User and per-Space Hosted Computer counts.

## Metering

A Compute session opens when a worker-backed Hosted Computer registers its channel and becomes awake. It closes when the Worker stops or its channel ends, and the Space settles the remainder then.

| Awake time | Metered |
| --- | --- |
| Live Run Computer demand on the Computer: a Computer tool, a Hosted Watcher check, a Watch, or a Wake | Yes |
| A quiet Automation Watcher check, a Wake hold, or an idle countdown | Yes |
| A User who watches a Screen or holds control, including the reconnect grace | Yes |
| Image pulling, Worker scheduling, or a failed cold start | No |
| Asleep, or a reset in progress | No |

A session is settled in Compute slices of 60 seconds. A session shorter than one second writes no row, and a rate change applies from the next slice.

## Pricing

Hosted Compute has one hourly rate for the whole Deployment, stored as integer micro-USD per hour. A rate of zero is Free: the Space records runtime and charges nothing.

The Operator sets the rate and MAY pause Hosted Compute for the Deployment. A Local Deployment prices every Worker at zero.

A rate change never rewrites a recorded slice and applies from the next one.

## Credits and quotas

On a multi-Space Deployment, the Operator configures Deployment Providers, published Models with authoritative prices, and one dollar credit balance per Space, recorded as `granted`, `spent`, and `remaining`. The balance pays for Deployment Models and Hosted Compute, and the Operator funds, grants, or suspends it.

A single-Space Deployment keeps no credit balance. Its Hosted Compute rate and pause come from its Control Plane, and a nonzero rate is admitted on the Member limit alone.

The Operator MAY grant or revoke credit with an audit note, suspend a Space's hosted access, or grant an initial credit at most once per Account. When the Deployment delivers email, an Account receives that initial credit only after it verifies its email.

The Operator MAY pause all Deployment hosted Models, and MAY pause Hosted Compute on its own. Neither switch changes the other.

The Space Owner sets a default monthly limit for every Member and MAY override any User's limit with `custom`, `$0`, or `unlimited`; an Admin MAY override Members only. A Member with a finite limit spends up to it each UTC calendar month on Space Providers, Deployment Models, and Hosted Compute.

Neha checks the Member limit and, for a Deployment Model, the Deployment credit before a Run starts and before every Model step, including a retry. A Board Task that meets a Model or Compute limit is `failed` and is not retried on its own. A refusal names the limit and the reset time.

Personal Models never consume a Space Member limit or a Deployment credit. The Space Owner and Admins read Space usage; every Member reads their own.

## Who pays

A Hosted Computer's usage belongs to its owner, whatever Bot runs work there and whoever asked. A charge is never split across a Run's Acting User or a shared Bot's callers.

A User who calls a shared Bot pays nothing for that Bot's Computer. The Computer owner's monthly limit governs its Hosted Compute.

## Admission

Billing decides every entrance that can start Hosted Compute. A refusal stops the entrance before any Worker starts.

| Entrance | A refused entrance |
| --- | --- |
| A Wake or a Watch of a Hosted Computer | The Wake is refused, and the Computer panel or the command states the reason |
| A quiet Automation Watcher check | The check starts; its Computer action answers the refusal and the Run records a failure with the reason, and no Worker starts |
| A Run on a Hosted Computer | A purely textual turn is not refused; the first Computer tool answers the refusal and no Worker starts |
| A queued Run that would wake a Hosted Computer | The Run still starts its Model turn; only the Computer tool that needs the Worker answers the refusal |
| An `always_on` Hosted Computer | A refusal stops it as it stops any other Hosted Computer |

A paused Deployment refuses every entrance. A Free rate passes unless the Deployment is paused or the Space is suspended.

On a multi-Space Deployment, a Space with no remaining credit refuses a nonzero rate, a suspended Space refuses, and a reached Member limit refuses. A Space that cannot read its credit refuses. The Space counts its recorded debits that the Control Plane has not confirmed, so it never spends the same credit twice.

A single-Space Deployment has no credit to exhaust, so a nonzero rate passes on the Member limit alone.

A refusal names the amount spent, the limit, and the reset date to the Computer's owner. Another caller reads that the Computer reached its owner's monthly limit and whom to ask, with no amount.

## Draining

A running Hosted Computer drains when its owner's limit is reached, the Space's credit is spent, the Deployment is paused, or the Space is suspended.

A draining Computer refuses every new Computer Action, Hosted Watcher Computer action, and Watch. A purely textual Run, its Steps, and its Model calls are not refused. The Computer stops at once when no Action is in flight and otherwise when the current Action ends, within 60 seconds.

A stop keeps the Workspace and Files. The next Computer tool, Hosted Watcher check, Watch, or Wake starts it again, and the Bot works from the Workspace it kept.

A Model charge that spends the last credit or reaches the owner's limit drains the same way, without waiting for the next Compute slice.

## What a client reads

Billing reports the hourly rate, the Hosted Compute spend and runtime, the remaining Deployment credit where present, each Computer's runtime, and a drain reason. [Client](../client/product.md) and [CLI](../cli/product.md) state where each appears.

A rate of zero reads as Free, and a Space with no Worker capability reports no Hosted Compute usage.

## Acceptance

- A Hosted Computer under a nonzero rate records its slices and their cost, and a Free rate records the same runtime with no charge.
- A Member who reached the Hosted Compute limit keeps chatting; the next Computer tool is refused, and a running Computer stops within 60 seconds while its Files stay.
- A Local Computer and a Bot with its own model key keep working while the Space's credit is zero.
