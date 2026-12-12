# Model

## Why

A single User wants to paste an API key and start chatting. Teams need shared Space keys with per-Member limits, and Operators need hosted Models funded by per-Space credit.

Separating who supplies a Model from who uses it keeps Personal keys private, Space spend bounded, and Deployment keys on the Control Plane.

## Why this way

Three Provider scopes—Personal, Space, and Deployment—match who pays for inference. Keeping Deployment credentials on the Control Plane prevents Space exports or Admins from extracting Operator keys.

Built-in Catalog defaults with explicit overrides keep known vendors zero-config while supporting custom endpoints. Immutable usage snapshots keep historical spend stable across edits, deletions, and departures.

## Principles

- **Ownership sets billing.** Every Provider is Personal, Space, or Deployment.
- **One paste to connect.** Known vendors inherit Catalog metadata; custom endpoints use discovery and overrides.
- **Cost follows the Acting User.** Every Run, Subagent, Automation, Board Task, and compaction bills the Acting User.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
