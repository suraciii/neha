# Space

A Space is the private circle of trust holding its Members, Bots, memory, Conversations, and Record. This page states observable Space behavior; [design.md](design.md) and [cluster/design.md](cluster/design.md) state technical boundaries.

## Authority

Owned by space. Every other topic depends on a Space for its Record; [Identity](../identity/product.md) owns Accounts, Sessions, and invitations, and [Billing](../billing/product.md) owns usage ledgers, credits, and quotas.

## Laws

1. Every User belongs to a Space, and the Record lives in the Space and nowhere else.
2. Each Space keeps its own isolated Record, master key, Files, Bots, and running state; no process-wide master key exists.
3. An Admin configures a Space's Providers, Plugins, and Settings; only the Space Owner changes Admin roles or transfers ownership.
4. A Space runs in at most one active writer process at a time.
5. Tenant outbound requests enforce the Deployment's resolved egress policy and fail closed without exposing resolved private IP addresses to Users.

## Deployment modes

Every Deployment runs one Control Plane and one or more Spaces. A single-Space Deployment has one Space with address `default`.

| Deployment | Account ID | Origin mode | Bootstrap | `stdio` MCP | Private endpoints |
| --- | --- | --- | --- | --- | --- |
| Local | Username | `SingleOrigin` loopback + optional HTTPS origin | One-step setup creates Account and `default` Space | Allowed | Allowed |
| Hosted single-Space | Email | `SingleOrigin` on one Hosted origin | One-step setup creates Account and `default` Space | Host-native only | Allowed by default |
| Hosted multi-Space | Email | `Subdomain` (`<address>.<domain>`) | Operator token creates first Operator Account | Refused | Refused by default |

- **Clients and reachability**: Web, desktop, Android, and [CLI](../cli/product.md) share the same Space model. Closing the desktop window keeps its Local Space running unless configured to exit; other devices reach it only via an external HTTPS origin.
- **Origin and session boundary**: `SingleOrigin` serves `/api/host/*` and `default` from one origin with one Host Session cookie. `Subdomain` serves the Control Plane at the root domain and Spaces at `<address>.<domain>`, using `/__auth` handoffs.
- **Dual origins**: a Local `SingleOrigin` Space MAY serve one external HTTPS origin via a User TLS proxy without displacing or redirecting loopback. Each origin keeps separate cookies and passkeys; sign-out ends one browser Session, while sign-out everywhere or password change ends others ([design.md](design.md#dual-origin), [Identity](../identity/product.md#browser-connect)).
- **Disk layout and lock**: on-disk Deployments store Control Plane state under `$NEHA_HOME/host/` and Spaces under `$NEHA_HOME/spaces/<space_id>/`. A flat single-Space home refuses startup (desktop archives old alpha data), and a second process opening the same Space home is refused.
- **Standalone vs Cluster**: Hosted Deployments run Standalone or Cluster; containerized and Cluster Deployments expose only their TLS edge publicly. Cluster failover reconnects clients and Workers from cursors and resumes Runs from the last completed Step without losing committed Events or Files.
- **Lazy Workers**: a worker-backed Hosted Computer MAY sleep between runs. Messages still start immediately; the first Computer tool wakes the Worker and only that tool waits for its channel.
- **Outbound egress policy**: Spaces enforce the resolved policy on tenant Provider, MCP, and Plugin-index requests including redirects, while Operator Deployment Providers stay exempt. Policy refusals fail immediately without retry and MUST NOT expose resolved private IPs to Users.
- **Proxy and allowlist controls**: `NEHA_OUTBOUND_PROXY` routes tenant outbound HTTP(S) through that proxy and delegates filtering while system-internal traffic stays direct. Without a proxy, `NEHA_OUTBOUND_ALLOWLIST` admits matching CIDRs, IPs, exact hostnames, and `*.suffix` hosts; other non-public addresses fail unless `NEHA_ALLOW_PRIVATE_ENDPOINTS=1`.
- **Multi-Space creation**: Accounts create Spaces from Your Spaces up to their Space quota, bounded by any Operator `max_spaces`. A Space's address is immutable while its name MAY change; Supervisors bind each Worker solely to its Space identifier and Workspace.
- **Deleted Space**: deleting a Space stops service immediately, removes listings, releases Space quota, freezes Deployment credit without refund, and retains data for seven cold days. Its Space address stays sealed until an Operator releases it.
- **Space restore**: restoring a Deleted Space within seven days brings it back while keeping its Space address sealed. Restore ends all old credentials so Members sign in again.

## Who can read the record

Whoever runs a Space can read its Record and Computer traffic. That party is the first User for a Local Space, the Operator for a Hosted Space, and Neha for a Neha-run Hosted Space.

## Settings

The Space Owner or an Admin changes Space Settings; every Member reads them.

- **First Bot**: enabled by default, offering `Neha` on join, an existing Member's next connect, or a later Provider write if no prior offer ran. That offer runs even before a default Model exists ([Bot](../bot/product.md#creating-a-bot), [Primary Bot](../bot/product.md#primary-bot)).
- **Unattended request expiry**: Operator-configured in Space configuration, defaulting to 30 minutes ([Approvals](../bot/approvals/product.md#expiry-and-cancellation)).
- **Hosted Computer quotas**: Space Owner or Admin sets per-User and per-Space quotas; Operator defaults apply until changed.
- **Personal Providers**: enabled by default; an Admin MAY disable or re-enable Personal Providers for the Space.
- **Providers, storage, and notifications**: an Admin connects [Model Providers](../model/product.md) before Bots can run, and the Operator chooses File storage in Space configuration. The Space delivers [Notifications](../messaging/notification/product.md) after applying User Mutes and desktop Active leases.
- **Quota pricing warning**: when Member quotas are active alongside runnable unpriced Space Models, Space Settings MUST warn Admins and link to price configuration. Those unpriced Space Models are blocked for quota-limited Members.

## Runaway controls

Every Run enforces wall-clock and Action limits configured under `[limits]`.

| Control | Applies to | Default |
| --- | --- | --- |
| Concurrent Automation Runs per Space | Automation | 3 |
| Firings per Space per hour | Automation | 60 |
| Wall-clock time | Every Run | 24 hours |
| Actions | Every Run | 2,000 |
| Wall-clock time | Automation Run | 1 hour |
| Actions | Automation Run | 200 |
| Concurrent Subagent Runs per Bot | Subagent | 4 |
| Wall-clock time | Subagent Run | 30 minutes |
| Actions | Subagent Run | 100 |
| Nested Subagents (`max_subagent_depth`) | Subagent | 1 |
| Automatic Subagent wake-ups | User Message or Board Task Run | 8 |
| Consecutive automatic Handoffs | Group or Board Thread | 8 |

- **Per-Run stop**: reaching either limit stops the Run before its next Action while other Runs continue. The source Conversation reports the limit kind, observed value, and configured limit.
- **Subagent bounds**: a Subagent Run uses the stricter of the global Run limit and its own. `max_subagent_depth` allows only `1` ([Subagents](../bot/subagent/product.md)).
- **Automation caps and pause**: hitting the concurrency or hourly cap records a `skipped` Firing with the reason and leaves the next due time unchanged. Pausing Automations skips due Firings; resuming schedules from resume time with no catch-up burst ([Automations](../bot/automation/product.md)).
- **Quiet Watcher checks**: a quiet check writes no Message, makes no Model call, and records any limit explanation on the Run. On a worker-backed Hosted Computer, it passes [Hosted Compute admission](../billing/product.md#admission) before executing.
- **Thread Handoffs**: the Operator sets `[limits].max_thread_handoffs`; [Group](../messaging/group/product.md#who-answers) owns its reset and refusal rules.

## Leaving and removing Members

- **Eligibility**: a Member MAY leave via Your Spaces or `neha space leave`. The Space Owner MAY remove any other Member, an Admin MAY remove a Member (never an Admin or Space Owner), and the Space Owner cannot leave or be removed.
- **Confirmation counts**: before Leave or Remove, confirmation shows counts of Bots, shared Bots, other Members' Automations on those Bots, shared and private Pages, and Groups needing a successor. It MUST NOT show titles or private content.
- **Immediate revocation**: departure ends Space access and Sessions immediately while leaving the Account and other Spaces intact, preserving authored history and canceling active and queued Runs first. Rejoining requires a new Space invitation.
- **Resource disposal**: cleanup disposes of the departing Member's Bots, Automations, Vault entries, personal MCP credentials, and Computers. Shared Pages transfer to the Space Owner as `read_only` keeping their People, Space, Group, or Board audience.
- **Shared Bots and Groups**: a Page another User owns on a deleted shared Bot is archived read-only instead of deleted. Owned Groups choose an in-Group successor.
- **Automation removal notice**: when Bot deletion removes another Member's Automation, that creator receives a Notification naming no Bot, Page, or Automation title. A surviving Group also receives a Bot Message; a Chat receives only the Notification.
- **Idempotent cleanup**: if Space-side cleanup cannot finish synchronously, the Control Plane returns `503 cleanup_pending` (clients treat this as a successful leave) and retries on open and in background. New Space invitations return `409 membership_cleanup_pending` until cleanup finishes, and disabled Spaces are never opened solely for cleanup.

## Backup and restore

- **Offline snapshot**: a Local or Standalone Deployment backup is a verified offline directory snapshot of the Control Plane database, every Space home and its `config.toml`, and a checksum manifest. The manifest records file sizes, modes, and SHA-256 digests; environment variables, Compose files, and TLS configuration are backed up separately.
- **External stores and Cluster**: external File-store bytes rely on the store's own snapshot, and Workers are rebuilt rather than copied. Cluster Deployments back up PostgreSQL and the File store with native tooling.
- **Verified restore**: restore validates the manifest and every digest before replacing the target and requires an empty target or `--force` (moving the old tree aside). Restore does not revive a Deleted Space during its retention window.
- **Session and pairing reset**: restore keeps Accounts, passwords, passkeys, and Space data while invalidating all Sessions, invitations, handoffs, Operator tokens, email codes, Worker credentials, and Local Computer pairings. Every Local Computer MUST pair again.

## Gaps

- Departure does not yet reassign or close the departing Member's Tasks, Threads, or Board cards.
