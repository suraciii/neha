# Model

## Why

A single User wants to paste an API key and start chatting immediately. A team wants shared Space keys with per-Member monthly limits, and a Deployment Operator wants hosted Models funded by per-Space credit so new Spaces work with zero setup.

Separating who supplies a Model from who uses it keeps Personal keys private, Space spend bounded, and Deployment keys safely on the Control Plane.

## Why this way

Three Provider scopes—Personal, Space, and Deployment—align directly with who pays for inference.

Keeping Deployment Provider credentials exclusively on the Control Plane prevents Space exports or Space Admins from extracting Operator keys.

Resolving capabilities and pricing from the built-in Catalog with explicit overrides keeps known vendors zero-config while supporting custom endpoints accurately. Recording immutable usage snapshots at call time ensures price edits, Bot deletions, and Member departures never alter historical spend.

## Principles

- **Clear ownership of inference.** Every Provider is Personal, Space, or Deployment, and billing follows its owner.
- **One paste to connect.** Known vendors inherit Catalog capabilities and pricing; custom endpoints support live discovery and explicit overrides.
- **Cost follows the Acting User.** Every Run, Subagent, Automation, Board Task, and compaction call attributes spend to the Acting User.
- **Progressive simplicity.** Single-User Spaces hide multi-Member quota controls, and single-Space Deployments hide Deployment credit distribution.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
