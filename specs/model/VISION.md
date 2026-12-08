# Model

## Why

A user signs up for an API key, pastes it, and their Bot works. A team shares Space keys and sets monthly spending limits per Member. A Deployment Operator supplies hosted Models with per-Space credit balances so new Spaces work immediately without pasting keys.

A Bot thinks with a Model, and Neha separates who supplies the Model from who uses it. Personal keys stay private, Space keys stay bounded, and Deployment keys never leave the Control Plane.

## What

A Provider supplies Models in one of three scopes: Personal for one User's private Bots, Space for every Member of a Space, or Deployment for Operator-hosted Models metered to Spaces by credit balance.

A Model states its capabilities and optional pricing: context and output limits, image input, tool calling, thinking levels, and per-million-token prices.

Every Model call records normalized Usage, cost, and cache savings attributed to the Run's Acting User.

## Why this way

Three Provider scopes match who pays for inference: the individual User, the Space team, or the Deployment Operator.

Keeping Deployment Provider credentials on the Control Plane prevents Space exports or Space Admins from extracting Operator keys.

Resolving pricing from the built-in Catalog with explicit overrides keeps standard Models zero-config while letting Admins and Operators price custom endpoints accurately.

Recording immutable usage snapshots at call time ensures price updates, Bot deletions, or Member departures never alter historical spend or quotas.

## Principles

- **Clear ownership of inference.** Every Provider is Personal, Space, or Deployment, and billing follows that owner.
- **One paste to connect.** Known vendors inherit Catalog capabilities and pricing; custom endpoints support discovery and explicit overrides.
- **Cost follows the Acting User.** Every Run, Subagent, Automation, Board Task, and compaction call bills the Acting User.
- **Progressive simplicity.** Single-User Spaces hide multi-Member quota controls, and single-Space Deployments hide Deployment credit distribution.

## What this enables

- A User paying with their own Personal API key on private Bots without consuming Space quota.
- A Space Admin bounding monthly Member spend on Space-provided Models.
- A Deployment Operator granting a Space a fixed dollar credit balance to use hosted Models out of the box.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
