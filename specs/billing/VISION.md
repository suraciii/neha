# Billing

## Why

A Bot consumes two paid resources: Models and Hosted Computers. Local Users pay for neither through Neha, while a Hosted Deployment supplies both and meters, bounds, and attributes that use cleanly.

## Why this way

One Deployment credit balance and one Member limit cover both Models and Hosted Compute, giving Users a single budget to track. Attributing Hosted Compute to the Computer's owner keeps shared-Bot costs predictable instead of splitting one machine across callers.

Immutable charges keep history stable across price changes, Bot deletions, and Member departures. Pricing a zero rate as Free lets Local and Hosted Deployments share one Computer model without billing friction.

## Principles

- **One shared budget.** Model usage and Hosted Compute draw from the same credit balance and Member limit.
- **The owner pays.** Hosted Compute belongs to the Computer's owner regardless of caller.
- **Refuse before waking.** Admission runs before a Worker starts; draining preserves Workspace and Files.
- **Free is a price.** Zero is an explicit published rate, not an unpriced gap.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
