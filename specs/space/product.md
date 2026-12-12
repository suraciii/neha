# Space

## Authority

Owned by space. Every other topic depends on a Space to hold its record.

## Laws

1. Every User belongs to a Space.
2. The record lives in the Space and nowhere else.
3. An Admin configures the model providers a Space offers.

## Distribution

| Form | Platforms | Role |
| --- | --- | --- |
| Desktop app | Windows first | Client; starts a Local Space or connects to a Space |
| Android app | Android first, iOS later | A full client; connects to a Space |
| Web | Any browser | A full client, with everything the desktop app does |
| Server | Linux, Windows | Runs a Hosted Space; no interface of its own |
| Hosted Space (Neha-run) | Run by Neha | The same Space, operated by Neha for a User who does not want to run a server |
| CLI | Linux headless and every other platform | Everything the GUI does, for a user or an agent; see [cli](../cli/product.md) |

## Deployment modes

Every Deployment has one Control Plane and one or more Spaces. A single-Space Deployment is a Deployment whose only Space has address `default`.

Hosted single-Space and Hosted multi-Space Deployments share every Account, Session, and invitation rule; only their network egress policy differs. Local differs from Hosted in how an Account is identified.

| Deployment | Account identifier | UX and address | Bootstrap |
| --- | --- | --- | --- |
| Local | Username | Single; `SingleOrigin` on the loopback origin, plus one external origin when remote access is on | One-step setup creates the first Account and default Space |
| Hosted single-Space | Email | Single; `SingleOrigin` on one Hosted origin | One-step setup creates the first Account and default Space |
| Hosted multi-Space | Email | Multi; `Subdomain` with a root domain and Space subdomains | Operator token creates the first Operator Account |

A Local Deployment runs on the computer where the desktop app or `neha serve` starts it. Another client, including a phone, reaches it only through an origin that computer exposes and that the other client can reach.

A Hosted Deployment runs on a server or cluster. Its Operator supplies the infrastructure and origin; a Neha-run Deployment keeps the same contract with Neha as Operator. Its Users reach it over the network.

A Hosted Deployment MAY run in a Standalone single-host deployment or a Cluster multi-node deployment. A containerized or Cluster Deployment puts only its TLS edge on a public port; the Control Plane, Spaces, Supervisor, and Workers run on private deployment networks.

`SingleOrigin` serves `/api/host/*` and the default Space from one origin and shares one Host Session cookie. `Subdomain` serves the Control Plane at the root domain and each Space at `<address>.<domain>`, with `/__auth` handing a Host Session to a Space.

In a Cluster deployment, losing a Space node drops live connections for that node's Spaces until another node claims them. Reconnecting clients and Workers resume from their last cursor and interrupted Runs recover from their last completed Step without losing committed Record Events or Files.

The deployment mode changes where a Hosted Computer runs, not what a User sees: the Record, Bots, Chats, Files, and Computer channel keep the same contract.

A worker-backed Hosted Computer MAY be offline between runs while its Worker is asleep. A Message still starts, and the first Computer tool wakes the Worker; only that tool waits for the channel.

A client shows one Space at a time. The desktop app saves several Spaces on this computer and shows the one the User chooses. A multi-Space Deployment also offers Your Spaces; [Client](../client/product.md#the-desktop-entry) covers that choice.

### Dual origins

A Local Space in `SingleOrigin` mode MAY serve exactly one external HTTPS origin through a TLS proxy its User runs. A `Subdomain` deployment serves its configured origin alone.

The loopback origin MUST stay served. The external origin MUST differ from it and MUST NOT displace or redirect it: `Local Computer` pairing and the desktop app keep working on the loopback origin while the computer is offline.

Both origins serve pages and APIs, and a browser request from another site is refused. Each origin keeps its own sign-in: a cookie from one origin MUST NOT authenticate the other. Each origin also keeps its own passkeys.

Ordinary sign-out ends the Session of the browser that asked. Sign-out everywhere ends every Session of the Account, and a password change ends every other Session.

[Space design](design.md#dual-origin) owns the resolved origins, cookie names, redirects, and the passkey host rule. [Identity](../identity/product.md#browser-connect) states the browser connect ceremony that signs a phone in from the external origin. [Client](../client/product.md#account) states the Settings entry that opens it.

### A multi-Space deployment

A multi-Space Deployment runs many Spaces for one Operator. The root domain serves the Control Plane and Your Spaces; each Space answers on its own address, `<address>.<domain>`.

Each Space keeps its own isolated Record, keys, Files, Bots, and running state. Another Space's data never appears in it. [Identity](../identity/product.md#multi-space-deployments) states the shared Account and per-Space Membership rules.

Each Space uses its own master key. No process-wide master key exists.

The deployment's resolved security policy decides which endpoint classes its Spaces MAY use.

| Security policy | Local | Hosted single-Space | Hosted multi-Space |
| --- | --- | --- | --- |
| Email required | No | Yes | Yes |
| `stdio` MCP | Allowed | Allowed only outside containers and Cluster | Refused |
| Private endpoints | Allowed | Allowed (configurable via `NEHA_ALLOW_PRIVATE_ENDPOINTS`, `NEHA_OUTBOUND_ALLOWLIST`, or `NEHA_OUTBOUND_PROXY`) | Refused by default for Space endpoints (configurable via `NEHA_ALLOW_PRIVATE_ENDPOINTS`, `NEHA_OUTBOUND_ALLOWLIST`, or `NEHA_OUTBOUND_PROXY`) |
| Process master key | Refused | Refused | Refused |

Where private endpoints are allowed, an Operator MAY tighten that policy. A Space MUST enforce the resolved policy for tenant-configured Provider, MCP, and Plugin-index requests, including redirects. Operator-configured Deployment Providers are infrastructure endpoints and MUST NOT be blocked by the tenant private-endpoint restriction.

When `NEHA_OUTBOUND_PROXY` is set, tenant outbound requests MUST route through that HTTP(S) proxy and delegate egress filtering to it. System-internal traffic MUST NOT route through `NEHA_OUTBOUND_PROXY`.

When `NEHA_OUTBOUND_ALLOWLIST` is set without `NEHA_OUTBOUND_PROXY`, matching CIDRs, IPs, exact hostnames, and `*.suffix` hostnames MUST be permitted while other non-public addresses stay refused unless `NEHA_ALLOW_PRIVATE_ENDPOINTS=1` explicitly overrides private-endpoint filtering.

A policy refusal MUST fail immediately without retry and MUST NOT expose resolved private IP addresses to Space Users.

The Supervisor MUST bind each Worker to its Space's identifier and mount only that Space's Workspace.

An Account creates a Space from the deployment page and becomes its Space Owner. The Space's address is immutable; its name MAY change.

A **Deleted Space** is a Space its Space Owner removed. It stops serving at once, leaves every Space listing, releases its Space Owner's Space quota, and keeps its data for seven cold days. Its Space address stays sealed until an Operator releases it.

A **Space restore** brings a Deleted Space back to service within its seven-day retention. Its Space address stays sealed, old credentials end, and Members sign in again.

One multi-Space Deployment has one root domain and one Account directory. Its Operator MAY set a maximum Space count in the deployment policy.

## Starting

[Client](../client/product.md#the-desktop-entry) states how the desktop app starts a Local Space or connects to a Space.

A single-Space Deployment starts with one step: the first Account signs up through setup, and setup atomically creates the default Space with that Account as Space Owner and Operator. It then opens Provider setup and Chat.

A multi-Space Deployment starts from its Operator token. The first Operator Account creates Spaces from Your Spaces.

A Space runs in at most one process at a time. A second process that opens the same Space home is refused while the first runs.

A Deployment that keeps its state on disk uses `$NEHA_HOME/host/` for the Control Plane and `$NEHA_HOME/spaces/<space_id>/` for each Space. An old flat single-Space home is refused at start with an error that names the layout; the desktop shell archives its old alpha data instead.

A new Space has no Provider. Connecting one is the first thing its Admin does, before any Bot can work; see [Model](../model/product.md).

The phone app connects to a Space. A Hosted Space is reachable over the network; a Local Space is reachable from another device when it serves an external HTTPS origin.

## Closing the desktop app

Closing the desktop app's window keeps its Local Space running in the background. A User can set the app to exit when its window closes.

## Connecting

A User joins a Space with a Space invitation. [Identity](../identity/product.md) covers Space invitations, Accounts, and sign-in; [Client](../client/product.md#settings) owns their Settings placement.

A connected client shows the User's Bots, Chats, Groups, and Boards, the same on every client.

## Who can read the record

Whoever runs a Space can read its record and what passes through it from a Computer. A Local Space is run by its first User; a Hosted Space is run by its Operator. A Neha-run Hosted Space is run by Neha.

## Users

Users join a Space as [Identity](../identity/product.md) describes.

## Settings

The Space Owner or an Admin changes the Space's settings. Every User reads the settings.

First Bot decides whether a User receives the initial Bot `Neha`; it is on by default. It covers a join, an existing User's next connection, and any later Provider write when no prior offer ran, even before the Space has a default Model. [Bot](../bot/product.md#creating-a-bot) covers each offer, and [Primary Bot](../bot/product.md#primary-bot) the slot it fills.

The Operator sets the unattended request period in the Space's configuration. It defaults to 30 minutes. [Bot](../bot/product.md#asking-before-an-action) owns which requests use it and what expiry does.

The Space Owner or an Admin sets the Space's Hosted Computer quotas, per User and per Space. The Operator's defaults apply until one does.

An Admin MAY enable or disable Personal Providers for the Space; Personal Providers are enabled by default.

## Model providers

An Admin connects the Space's model providers. [Model](../model/product.md) covers connecting one, what a Model can do, and how a Bot chooses.

## Storage

The Space's Operator chooses where it keeps the bytes of its Files, through the Space's configuration.

## Runaway controls

Every Run has a wall-clock limit and an Action limit. The Space's `[limits]` configuration sets them, with the defaults below. Automations use the same two limits with tighter defaults.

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
| Nested Subagents | Subagent | 1 |
| Automatic Subagent wake-ups | Each User Message (or Board Task Run) | 8 |
| Consecutive automatic Handoffs | Each Group or Board Thread | 8 |

At either per-Run limit, the Run stops before its next Action. The source Conversation states which limit applied, the observed value, and the configured limit. Other Runs continue.

The Operator sets the Thread Handoff budget through `[limits].max_thread_handoffs`. [Group](../messaging/group/product.md#who-answers) owns its reset and refusal rules.

A quiet Watcher check stays silent: it records the same explanation on the Run and writes no Message. It makes no Model call and meets no Model limit, and on a worker-backed Hosted Computer it passes [Hosted Compute admission](../billing/product.md#admission) before its command runs.

At the Automation concurrency or hourly limit, the Firing is `skipped` with the reason, starts no Run, and leaves the next run time unchanged.

An Admin can pause all Automations in [Settings → General](../client/product.md#general). While the pause applies, due Firings are `skipped` with the pause as the reason. Resuming schedules future Firings from the resume time and starts no missed Firings in a burst.

[Bot](../bot/product.md#automations) owns the Firing outcomes and the per-Automation protections.

A Subagent Run uses the stricter of the global Run limit and its own. The Operator sets the Subagent limits through `[limits].max_concurrent_subagents`, `[limits].max_subagent_depth` (only `1`), `[limits].max_subagent_deliveries`, `[limits].subagent_wall_clock`, and `[limits].subagent_max_actions`. [Bot](../bot/product.md#subagents) owns when a Bot spawns one.

## Usage, billing, and quotas

[Billing](../billing/product.md) owns the immutable usage ledgers, the Space Member monthly limit, and the Deployment credit balance. Every Model call and every Compute slice is recorded there, attributed to a User, and a historical row stays intact when a Bot, Provider, or Member is removed.

[Model](../model/product.md#pricing) owns when a Model has no price and which calls it refuses. [Billing](../billing/product.md#credits-and-quotas) states how the limit and the credit settle Model and Hosted Compute usage.

When a Space enforces Member quotas while runnable unpriced Space Models exist, Space Settings MUST warn Admins that those Models are blocked for Members with a monthly limit and link to price configuration.

A deleted Space freezes its remaining Deployment credit during the seven-day retention and never refunds it on recreation.

## Notifications

A Space decides whether to deliver each Notification. It applies the User's mutes and evaluates Active leases reported by desktop clients.

[Notification](../messaging/notification/product.md) covers what starts one and how a User controls it.

## Acceptance

- A Local User completes setup with a username and password, reaches Chat without creating a Space, and invites a colleague who joins with a username and password.
- A Hosted single-Space setup uses email on one origin and shares its Host Session between the Control Plane and the default Space without `/__auth`.
- A multi-Space CLI signs in once, lists Spaces, and switches the selected Space without a second password; each Space keeps its own Record, Files, and master key.

## Gaps

- **Member leave**: a Member MAY leave a Space from Your Spaces or `neha space leave`. The Space Owner cannot leave.

   Leaving ends the Member's access and sessions at once, keeps authored history, cancels active and queued Runs before cleanup, and disposes of the Member's Bots, Automations, Vault entries, personal MCP credentials, and Computers. Shared Pages move to the Space Owner as read-only; Groups choose an in-Group successor. Rejoining requires a new Space invitation.

- A shared Page keeps its People, Space, Group, or Board audience after it moves to the Space Owner; only `read_only` changes. A Page another User owns through a shared Bot is archived read-only instead of being deleted with that Bot.
- Space-side cleanup is idempotent. If it cannot finish, the Host answers `503 cleanup_pending`; clients treat that as a successful leave.

  Cleanup retries when the Space opens and in the background. A new Space invitation returns `409 membership_cleanup_pending` until the previous cleanup finishes.
- A disabled Space is never opened just to clean up a departing Member.
- Before Leave or Remove, the confirmation shows counts of the departing Member's Bots, shared Bots, other Members' Automations on those Bots, shared and private Pages, and Groups that need a successor. It never shows a title or other private content.
- When a Bot deletion removes another Member's Automation, that creator gets a Notification; the notice names no Bot, Page, or Automation title. A surviving Group also receives a Bot Message; a private Chat receives only the Notification.
- **Member removal**: a Space Owner MAY remove another Member from the Space. An Admin MAY remove a Member, never another Admin or the Space Owner.

  Removal ends that Member's access and sessions at once, keeps authored history, and disposes of their personal Space resources like leaving; it leaves their Account and other Spaces untouched. Returning requires a new Space invitation. The Space Owner cannot be removed.

- A **Deployment backup** is a verified offline directory snapshot of a Local or Standalone Deployment's Control Plane database, every Space home and its `config.toml`, and a manifest of file sizes, modes, and SHA-256 digests. Deployment environment variables, compose files, and TLS configuration are saved separately.

  External File-store bytes are covered by the store's own snapshot; Workers are rebuilt, not copied. Cluster deployments back up PostgreSQL and the File store with native tooling instead.
- A restore verifies the manifest and every digest before replacing the target. It requires an empty target or `--force`, which moves the old tree aside.

  Restore ends every Host session, Space session, Account invitation, Space invitation, handoff, Operator token, Email code, Worker credential, and Local Computer pairing; Accounts, passwords, passkeys, and Space data remain. Every Local Computer MUST pair again. It does not restore a Deleted Space during its retention.
- Departure does not yet reassign or close the Member's Tasks, Threads, or Board cards.
