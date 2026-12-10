# Usage, billing, and quotas

Neha records normalized token Usage, cost, and cache savings for every Model call, attributed to each Run's Acting User.

## Three Provider scopes

Every Provider belongs to one of three scopes:

- **Personal**: configured by a User under Settings → Personal → Models for their own private Bots. Paid by that User, invisible to other Members and Admins, and exempt from Space quotas.
- **Space**: configured by an Admin under Settings → Space → Models for everyone in the Space. Subject to Space monthly Member quotas.
- **Deployment**: configured by a multi-Space Deployment Operator in `/admin` and funded per Space through a dollar credit balance. Subject to both the Space's Deployment credit balance and Space monthly Member quotas.

## See your Usage and cost

Open **Settings → Personal → Usage** to inspect your own spend, cache savings, token totals, Run count, daily trend, and breakdowns by Model, Bot, and call kind. You can also run `neha usage me` in the CLI.

Expanding a Run's Activity row, opening Run details, or opening **Bot Details → Activity** shows your own cost and token counters for those Runs.

Costs for Personal and Space Providers are estimates derived from the built-in Catalog price table, explicit Model overrides, or native cost values reported by compatible gateways. Deployment hosted Model charges are authoritative debits against the Space's credit balance.

Models without a Catalog price or manual override are marked unpriced: their tokens are still counted, while their monetary amount is reported separately rather than treated as `$0.00`.

A total that only covers unpriced calls shows Unknown. A total that mixes priced and unpriced calls shows the recorded amount with a plus suffix and keeps the unpriced call count beside it.

## Space Member quotas

In multi-Member Spaces, the Space Owner and Admins manage team spend in **Settings → Space → Usage & Limits** (or with `neha quota`).

- **Default monthly limit**: set by the Space Owner and inherited by every Member on a UTC calendar month cycle.
- **Per-Member overrides**: the Space Owner may customize any User's monthly limit (`custom`, `$0`, or `unlimited`); an Admin may customize Members.
- **Scope**: Member limits govern all Space-provided Models (Space and Deployment) and never block Personal Models.
- **Enforcement**: Neha checks quotas before a Run starts and before every subsequent Model step. Automations skip due Firings with `quota_exceeded` instead of triggering failure auto-pause, and Board Tasks mark `failed` instead of looping.

If the Space has unpriced Space Models while a Member quota is active, Settings → Space → Usage & Limits warns Admins so they can configure prices or mark those Models free (`$0`).

## Deployment hosted credits

In a multi-Space Deployment, the Operator configures Deployment Providers, published Models, and authoritative prices in `/admin` (or with `neha operator`).

Each Space has a single dollar credit balance (`granted`, `spent`, `remaining`). The Operator can grant or revoke credits with an audit note, suspend a Space's hosted access, set a one-time default initial credit per Account, or pause all Deployment hosted Models globally.

## Run limits

Every Run stops before its next Action when it reaches its wall-clock or Action limit. The source Chat or Group states which limit applied, the observed value, and the configured limit.

| Limit | Every Run default | Automation default |
| --- | --- | --- |
| Wall-clock time | 24 hours | 1 hour |
| Actions | 2,000 | 200 |

Automations use tighter defaults. The Operator sets all values in the [limits configuration](deploying.md#work-limits).

An Admin can pause all Automations in Settings. Due Firings are skipped while paused, and resuming schedules from the resume time without replaying missed Firings.
