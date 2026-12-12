# Space

A Space is the private circle of trust holding its Members, Bots, memory, Conversations, and Record. This page states observable behavior; [design.md](design.md) and [cluster/design.md](cluster/design.md) state technical boundaries.

## Authority

Owned by space. Every topic depends on a Space for its Record; [Identity](../identity/product.md) owns Accounts, Sessions, and invitations, and [Billing](../billing/product.md) owns usage ledgers, credits, and quotas.

## Laws

1. Every User belongs to a Space, and the Record lives in the Space and nowhere else.
2. Each Space keeps its own isolated Record, master key, Files, Bots, and running state; no process-wide master key exists.
3. An Admin configures a Space's Providers, Plugins, and Settings; only the Space Owner changes Admin roles or transfers ownership.
4. A Space runs in at most one active writer process at a time.
5. Tenant outbound requests enforce the Deployment's resolved egress policy and fail closed without exposing resolved private IP addresses to Users.

## Deployment modes

Every Deployment runs one Control Plane and one or more Spaces; single-Space Deployments use address `default`.

| Deployment | Account ID | Origin mode | Bootstrap | `stdio` MCP | Private endpoints |
| --- | --- | --- | --- | --- | --- |
| Local | Username | `SingleOrigin` loopback + optional HTTPS | One-step Account + `default` | Allowed | Allowed |
| Hosted single-Space | Email | `SingleOrigin` Hosted origin | One-step Account + `default` | Host-native only | Allowed by default |
| Hosted multi-Space | Email | `Subdomain` (`<address>.<domain>`) | Operator token | Refused | Refused by default |

- **Clients, dual origins, and locks**: Web, desktop, Android, and [CLI](../cli/product.md) share one Space model; Local Spaces MAY serve one external HTTPS origin with separate cookies and passkeys ([design.md](design.md#dual-origin), [Identity](../identity/product.md#browser-connect)). Flat single-Space homes refuse startup; Cluster failover reconnects from cursors and resumes Runs from the last completed Step without losing Events or Files.
- **Lazy Workers and egress**: Worker-backed Computers MAY sleep between Runs; only the first Computer tool wakes them. Tenant Provider, MCP, and Plugin-index requests (including redirects) fail closed without retry (Deployment Providers stay exempt); `NEHA_OUTBOUND_PROXY`, `NEHA_OUTBOUND_ALLOWLIST`, or `NEHA_ALLOW_PRIVATE_ENDPOINTS=1` govern egress.
- **Multi-Space lifecycle**: Accounts create Spaces up to quota (bounded by `max_spaces`) with immutable addresses and mutable names. Deleting stops service, releases quota, freezes credit without refund, seals the address, and keeps cold data seven days; restoring revokes old credentials.

## Who can read the record

Whoever runs a Space can read its Record and Computer traffic: the first User locally, the Operator on a Hosted Space, or Neha on a Neha-run Space.

## Settings

The Space Owner or an Admin changes Space Settings; every Member reads them.

- **Space controls**: First Bot defaults on (even without a default Model; [Bot](../bot/product.md#creating-a-bot)), unattended expiry defaults to 30 minutes ([Approvals](../bot/approvals/product.md#expiry-and-cancellation)), Personal Providers default on, and Owners/Admins set Hosted Computer quotas. Active Member quotas alongside runnable unpriced Space Models MUST warn Admins and block those Models for quota-limited Members.

## Runaway controls

Every Run enforces wall-clock and Action limits configured under `[limits]`.

| Control | Applies to | Default |
| --- | --- | --- |
| Concurrent Automation Runs / hourly Firings | Space Automation | 3 / 60 |
| Wall-clock / Actions (Every / Automation / Subagent Run) | Run | 24h/2,000 · 1h/200 · 30m/100 |
| Concurrent Subagent Runs / `max_subagent_depth` | Subagent | 4 per Bot / 1 |
| Automatic Subagent wake-ups / consecutive Handoffs | Run / Thread | 8 / 8 |

- **Enforcement**: Reaching a limit stops the Run before its next Action reporting kind, observed value, and limit; Subagents use the stricter of global and Subagent limits ([Subagents](../bot/subagent/product.md)). Concurrency or hourly caps record `skipped` without moving due time, pausing never bursts on resume ([Automations](../bot/automation/product.md)), quiet Watchers check [Hosted Compute admission](../billing/product.md#admission), and [Group](../messaging/group/product.md#who-answers) owns Handoff resets.

## Leaving and removing Members

- **Eligibility and confirmation**: Members MAY leave; the Space Owner removes anyone else, Admins remove Members only, and the Space Owner cannot leave or be removed. Confirmation shows counts of Bots, shared Bots, other Members' Automations, Pages, and Groups needing successors, never titles or private content.
- **Disposal**: Departure ends access and Sessions immediately, cancels Runs, preserves history, and disposes of the Member's Bots, Automations, Vault, personal MCP credentials, and Computers. Rejoining requires a new Space invitation.
- **Shared assets and notices**: Shared Pages transfer `read_only` to the Space Owner, foreign Pages on deleted shared Bots archive read-only, and owned Groups pick a successor. Deleted Automations notify creators without titles.
- **Async cleanup**: Unfinished cleanup succeeds asynchronously and retries in background while blocking new Space invitations until done; disabled Spaces never open solely for cleanup.

## Backup and restore

- **Snapshots and restore**: Offline Local and Standalone backups verify a SHA-256 manifest of Control Plane state, Space homes, and configs; external stores, Workers, and Cluster use native snapshots or rebuilds. Restore validates every digest before replacing an empty or `--force` target, never revives Deleted Spaces, keeps Accounts/passkeys/Space data, and invalidates all Sessions, invitations, handoffs, tokens, codes, and pairings.

## Gaps

- Departure does not yet reassign or close the departing Member's Tasks, Threads, or Board cards.
