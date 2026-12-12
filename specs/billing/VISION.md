# Billing

## Why

A Bot's work consumes two paid resources: the Models it thinks with and the Hosted Computers it acts on. A self-hosted Local user pays for neither through Neha, while a Hosted Deployment supplies both and meters, bounds, and attributes that use cleanly.

Billing lets a Deployment offer Hosted Computers without an unbounded bill. Every charge records once, draws from one credit balance or Member limit, and stops new work when exhausted.

## Why this way

One Deployment credit balance and one Member limit cover both Models and Hosted Compute, giving Users a single budget to track and raise.

Attributing Hosted Compute to the Computer's owner keeps shared-Bot costs predictable instead of splitting one machine across callers.

Recording immutable charges when work occurs keeps history stable across price changes, Bot deletions, and Member departures. Pricing a zero rate as Free lets Local and Hosted Deployments share one Computer model without billing friction.

## Principles

- **One shared budget.** Model usage and Hosted Compute draw from the same Deployment credit balance and Space Member monthly limit.
- **The owner pays.** A Hosted Computer's runtime belongs to its owner regardless of which Bot or caller triggered work.
- **Recorded once.** Every Model call and Compute slice writes one immutable ledger row.
- **Refuse before waking.** Admission runs before a Worker starts, never after runtime begins.
- **Keep the work.** Exhausting a limit stops a Worker while preserving its Workspace and Files.
- **Free is a price.** A zero rate is an explicit published price, not an unpriced gap.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
