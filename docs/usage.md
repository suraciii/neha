# Usage, billing, and quotas

Neha records normalized token Usage, cost, and cache savings for every Model call, attributed to each Run's Acting User. It records the awake time and charge of every worker-backed Hosted Computer, attributed to the Computer's owner.

## Three Provider scopes

Every Provider belongs to one of three scopes:

- **Personal**: configured by a User under Settings → Personal → Models for their own private Bots. Paid by that User, invisible to other Members and Admins, and exempt from Space quotas.
- **Space**: configured by an Admin under Settings → Space → Models for everyone in the Space. Subject to Space monthly Member quotas.
- **Deployment**: configured by a multi-Space Deployment Operator in `/admin` and funded per Space through a dollar credit balance. Subject to both the Space's Deployment credit balance and Space monthly Member quotas.

## See your Usage and cost

Open **Settings → Personal → Usage** to inspect your own spend, cache savings, token totals, Run count, daily trend, and breakdowns by Model, Bot, call kind, and Computer. The total splits Models and Computers, and a Hosted Compute metric shows runtime and sessions when the Space runs Workers. You can also run `neha usage me` in the CLI.

Expanding a Run's Activity row, opening Run details, or opening **Bot Details → Activity** shows your own cost and token counters for those Runs.

Costs for Personal and Space Providers are estimates derived from the built-in Catalog price table, explicit Model overrides, or native cost values reported by compatible gateways. Deployment hosted Model charges are authoritative debits against the Space's credit balance.

Models without a Catalog price or manual override are marked unpriced: their tokens are still counted, while their monetary amount is reported separately rather than treated as `$0.00`.

A total that only covers unpriced calls shows Unknown. A total that mixes priced and unpriced calls shows the recorded amount with a plus suffix and keeps the unpriced call count beside it.

## Run activity

While a Run works, the Chat shows one live activity row. A finished Run that made at least one external call keeps one folded activity line under its reply, or under its last Bot Message when the page does not hold the reply, `3 actions · Shell command ×2, report.md` for example. The folded line is the resting view of the finished Run and is always visible, even while **Run details** is off.

The line's count covers every external call the Run made. It names up to three kinds of call, with file paths where the call names one, and adds `+K more` when the Run made more kinds. Choosing the line opens the list of calls the Message carries; that list is a bounded sample, and its last line says how many calls it left out, such as `+76 calls`.

The live activity row and the **Run details** reader keep their own states. Reasoning text and each call's input and output stay behind the **Run details** preference, so the folded line never turns them on by itself.

The folded line counts actions, not tokens; the token counters and cost stay in the Activity expansion and Run details.

## Space Member quotas

In multi-Member Spaces, the Space Owner and Admins manage team spend in **Settings → Space → Usage & Limits** (or with `neha quota`).

- **Default monthly limit**: set by the Space Owner and inherited by every Member on a UTC calendar month cycle.
- **Per-Member overrides**: the Space Owner may customize any User's monthly limit (`custom`, `$0`, or `unlimited`); an Admin may customize Members.
- **Scope**: Member limits govern all Space-provided Models (Space and Deployment) and the Hosted Compute their own Computers consume, and never block Personal Models.
- **Enforcement**: Neha checks quotas before a Run starts, before every subsequent Model step, and before a Hosted Computer wakes. Automations skip due Firings with `quota_exceeded` instead of triggering failure auto-pause, and Board Tasks mark `failed` instead of looping.

If the Space has unpriced Space Models while a Member quota is active, Settings → Space → Usage & Limits warns Admins so they can configure prices or mark those Models free (`$0`).

## Deployment hosted credits

In a multi-Space Deployment, the Operator configures Deployment Providers, published Models, and authoritative prices in `/admin` (or with `neha operator`).

Each Space has a single dollar credit balance (`granted`, `spent`, `remaining`) for Deployment Models and Hosted Compute. The Operator can grant or revoke credits with an audit note, suspend a Space's hosted access, set a one-time default initial credit per Account, pause all Deployment hosted Models globally, or pause Hosted Compute.

## Hosted Compute

A worker-backed Hosted Computer runs on the deployment's infrastructure and is billed for the time it is awake. A Local Computer and a process-local Hosted Computer are never billed.

On a Hosted deployment, the Operator sets one hourly rate for every Space, and a rate of `$0` means Free. A single-Space deployment sets it with `neha operator compute price`; a multi-Space deployment sets it in `/admin → Credits` or with the same command. `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` supplies the default when the Control Plane names no rate.

The effective rate appears in **Settings → Space → Computers**, in **Settings → Personal → Computers**, and in the Chat's Computer panel. A Local Deployment shows runtime without a rate.

Billing starts when the Computer wakes and stops when it sleeps. Awake time includes Runs, Automations, Watch, Take control, and the idle countdown; image downloads and cold-start failures are not billed. Usage settles every minute at the rate in force.

Open **Settings → Personal → Computers** or the Chat's Computer panel and choose **Stop** to stop paying for a Computer you are not using. A Space Owner or Admin can also stop any Hosted Computer in **Settings → Space → Computers**.

On a multi-Space deployment, one Deployment credit balance per Space and one monthly limit per Member cover Models and Hosted Computers together. A single-Space Hosted deployment keeps no credit balance, so the Member limit alone bounds it. When either runs out, the Computer refuses new work and stops within 60 seconds, and its Workspace and files stay. Add credit or raise the limit, then send a Message to wake it again.

Pausing Hosted Compute stops every Hosted Computer the same way. Pausing Deployment hosted Models is a separate switch: it refuses Model calls and leaves Computers running. When the Space has no credit, a Local Computer and a Bot with its own model key still work.

## Run limits

Every Run stops before its next Action when it reaches its wall-clock or Action limit. The source Chat or Group states which limit applied, the observed value, and the configured limit.

| Limit | Every Run default | Automation default |
| --- | --- | --- |
| Wall-clock time | 24 hours | 1 hour |
| Actions | 2,000 | 200 |

Automations use tighter defaults. The Operator sets all values in the [limits configuration](deploying.md#work-limits).

An Admin can pause all Automations in Settings → Space → General. Due Firings are skipped while paused, and resuming schedules from the resume time without replaying missed Firings.
