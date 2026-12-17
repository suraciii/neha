# Space

## Why

A User installs the desktop app and starts working immediately. When Bots need to run while a laptop sleeps, the same product runs on a server reachable from any client.

A Space holds everything a User or trusted circle shares: Users, Bots, Memory, Conversations, Boards, Files, and the Record. It starts with zero setup and stays ownable end to end.

## Why this way

- **One model everywhere**: Local and Hosted Spaces share the same Record, Bots, Groups, and Boards. Moving changes where the Space runs and how Accounts sign in, never what a Space is.
- **Control Plane vs Space split**: The Control Plane owns Accounts, Sessions, Deployment Providers, Deployment plugin settings, Deployment OAuth clients, and multi-Space Hosting. Each Space owns its Record and Files and keeps its local Membership records so it stays self-contained and portable.
- **Trust and Record boundary, not domain owner**: A Space scopes Membership, isolation, the Record, and Files. Bots, Computers, Messaging, Boards, Vault, Plugins, and Billing are peer domains scoped to a Space rather than children of Space.
- **A private circle of trust**: Members of one Space trust one another, keeping Groups, Boards, and cross-Board routing low-friction while Chats, Personal Providers, and Vault entries stay private.
- **Authoritative Record state with a bounded Event stream**: Each Space's Record stores authoritative relational state directly, avoiding full genesis replay and unbounded log growth. An ordered, prunable Event stream carries committed changes for real-time delivery and short-window reconnects; clients never hold a competing source of truth.
- **SQLite for Local, PostgreSQL for servers**: Single-machine Local Spaces stay zero-setup on embedded SQLite, while Standalone and Cluster server deployments require PostgreSQL so concurrent service workloads avoid single-writer SQLite contention.

## Principles

- **Ownable and offline-recoverable**: Every Space runs on Operator-controlled infrastructure with verified offline backup, restore, and Account recovery; restored deployments invalidate copied credentials by default.
- **Single-origin and multi-Space parity**: A single-Space Deployment runs on one origin with zero extra routing; multi-Space Hosting isolates Spaces on subdomains under one Control Plane without leaking sibling Space metadata.
- **Strict isolation of secrets and files**: Space secrets seal under the Space's master key, and Control Plane credentials never enter Space databases or backups.
- **One Command surface for all clients**: The Web client, Desktop shell, Android shell, and CLI all speak the same typed Record and Command surface.

## Gaps

- Member departure does not yet reassign or close the departing Member's open Board Tasks, Threads, or Cards.
- Protocol version negotiation admits only a fixed compatibility window rather than forward negotiation.
- Space storage still derives rebuildable projections from an unpruned event log; authoritative state tables, independent command receipts, and Event pruning are not yet implemented.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
