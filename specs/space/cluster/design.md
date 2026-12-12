# Space Cluster

This page states the multi-node Cluster architecture for [Space](../design.md): PostgreSQL single-writer leasing, virtual-actor lifecycle, `neha-gateway` routing, graceful drain, expand-and-contract upgrades, and offline database migration.

## Authority

Owned by space. Depends on [Space design](../design.md) for Record, secrets, and `DeploymentPlan`/`SpacePlacement`, and on [Worker design](../../computer/worker/design.md) for epoch-fenced Worker cleanup.

## Laws

1. PostgreSQL enforces single-writer Space ownership in every PostgreSQL deployment; `<home>/space.lock` alone is never sufficient.
2. Every mutating Space transaction MUST hold `FOR SHARE` on its `space_leases` row matching the live `fencing_token`.
3. Every Worker lifecycle mutation MUST carry `X-Neha-Epoch: <fencing_token>`, and disable, delete, or purge MUST bump `fencing_token` before calling the Supervisor.
4. Space disable, delete, and departing-Member cleanup MUST NOT activate a cold or disabled Space.
5. Cluster Pods MUST NOT run destructive schema migrations on startup; upgrades run `--expand`, roll out Pods, then run `--contract`.
6. Offline `neha migrate-db` writes migrated business rows only through the restricted runtime role, never through the schema owner connection.

## Single-writer ownership and fencing

Cluster deployments coordinate Space Virtual Actors through three PostgreSQL tables, tracking liveness per Pod rather than per Space with PostgreSQL `now()` as the sole clock. Standalone PostgreSQL deployments share one `ClusterNode` registration across Spaces under `SpacePlacement::InProcess`.

| Table | Columns and purpose |
| --- | --- |
| `cluster_nodes` | One row per Space Pod (`pod_id`, `pod_addr`, `draining`, `last_heartbeat`) |
| `space_leases` | One row per Space (`space_id`, nullable `owner_pod_id`, monotonic `fencing_token`) |
| `space_next_wakeups` | Earliest due Automation or expiry timestamp per Space (`space_id`, `next_due_at`) |

- **Pod heartbeats**: each Space Pod updates its `cluster_nodes` row every 3 seconds; any Pod whose heartbeat is older than 15 seconds is expired.
- **Atomic claim**: claiming a cold or orphaned Space runs one transaction verifying `owner_pod_id IS NULL` or an expired owner in `cluster_nodes`, sets `owner_pod_id`, and increments `fencing_token`. A draining Pod keeps ownership until it releases the Space or expires.
- **Watchdog self-fencing**: each Pod timestamps heartbeat send start with a monotonic clock and unloads all owned Spaces after 8 seconds without renewal, before the 15-second expiry.
- **Transaction fencing**: every mutating Space transaction (`events`, `space_entities`, projections, `Identity`, `Vault`, `Secrets`, `Push`, `space_next_wakeups`, lease release) MUST assert `SELECT 1 FROM space_leases WHERE space_id = $1 AND fencing_token = $2 FOR SHARE`.
- **Supervisor epoch fencing**: every Worker mutation sends `X-Neha-Epoch: <fencing_token>`. Space disable, delete, or purge MUST atomically increment `space_leases.fencing_token` in PostgreSQL before calling the Supervisor ([Worker design](../../computer/worker/design.md#supervisor-contract)).

## Activation, passivation, and cold wakeups

```mermaid
stateDiagram-v2
    [*] --> Cold
    Cold --> Active: Atomic lease claim and hydration
    Active --> Cold: Idle passivation clears owner_pod_id
    Active --> Draining: Pod SIGTERM
    Draining --> Cold: Fenced checkpoint, lease release, 1012 close
```

- **Fast hydration**: when `projection_seq == last_seq` and the trust manifest matches, activation hydrates hot state from `space_entities` and authoritative projection tables (`proj_tasks`, `proj_pages`, `proj_approvals`, active `proj_runs`) in one snapshot. Otherwise, the owner rebuilds them from `events`.
- **Durable wakeups**: every transaction creating, updating, or firing an Automation, or setting an unattended expiry, updates `space_next_wakeups`. One elected scanner polls `next_due_at <= now()` every 5 seconds and sends an internal wake via the Gateway.
- **Idle passivation**: after the idle window with no connected clients, active or queued Runs, or online Computers, passivation verifies `projection_seq == last_seq` and `space_next_wakeups` under `fencing_token`. It then unloads runtime state and sets `owner_pod_id = NULL` under `fencing_token` without deleting the row.
- **Space drain window (`SIGTERM`)**: the Pod sets `cluster_nodes.draining = true` and drains up to 16 Spaces concurrently. Each Space waits up to 120 seconds for active Runs to finish their current single Model attempt or Action without starting a new Step, while still serving.
- **Space release order**: each draining Space commits checkpoint, due-now wakeup (if unfinished work remains), and `lease.release` in one fenced transaction, still settling wakeup and release if checkpointing fails. It then removes the Space from its owned map (answering bare `421`), closes WebSockets with `1012`, and sends a fire-and-forget Gateway wake if work remains before stopping HTTP.
- **Gateway and Host `SIGTERM`**: marks draining (`/readyz` answers `503`, `/healthz` stays `200`), stops accepting HTTP, and drains short requests. The Gateway closes upgraded WebSockets with `1012` at a frame boundary without duplicating a Space-sent close frame.

## Cluster routing

One `neha` binary selects roles (`all`, `host`, `space`, `gateway`). A stateless streaming reverse proxy (`neha-gateway`) fronts all HTTP and WebSocket traffic without buffering request bodies.

- **Origin routing**: multi-Space root-domain traffic load-balances across host handlers (`host` or `all`) while `<address>.<domain>` resolves `space_id`. Single-Space routes `/api/host/*` to host handlers and every other path to the `default` Space's owner Pod.
- **Subdomain cache**: uses a short-TTL cache, a short-lived negative cache invalidated on Space creation, and an edge rate limit for unknown subdomains. A miss triggers one immediate directory refresh before returning `404`.
- **Placement and wake**: known `space_id` routes to cached `owner_addr`; misses and cold Spaces pick a healthy non-draining Pod via HRW (`SHA1(space_id || NUL || pod_addr)`, tie-break `pod_addr`) and wake it. Membership refreshes every 1–2 seconds (or `LISTEN/NOTIFY`) with a 500ms–1s connect timeout.
- **`421` handling**: a non-owner returns `421` with `X-Neha-Owner-Addr` when known, or bare `421` when released or cold. The Gateway validates `X-Neha-Owner-Addr` against active `cluster_nodes` before caching.
- **Bare `421` refresh**: a bare or unknown-owner `421` clears cache and runs one single-flight, cooldown-limited directory refresh per `(space_id, pod)` (failed reads share a global cooldown). The Gateway then routes to the refreshed owner or falls back to HRW and wake.
- **Retry bounds**: `421` retries once only for replayable requests (WebSocket upgrades, bodyless requests, or `Expect: 100-continue` pre-body; streaming bodies return `421`). Pre-write connect failure refreshes once and retries replayable requests once (same owner `502`, changed owner routes, cold Space wakes; a later `421` MAY still retry once, max three sends).
- **Timeout bounds**: connect-failure and `421` refreshes each run at most once per request. Response-header timeouts return `504` without retry; active request-body streaming extends the deadline while response streams and WebSockets stay unbounded.
- **Cross-Pod control**: commits PostgreSQL state first, then sends signed `/internal/*` (Host direct to owner, or Gateway requiring signature plus trusted CIDR). Disable, delete, and Member cleanup return `204` on cold Spaces without activating.
- **Account and Session fan-out**: Account disable and root Session revocation fan out to every owned Space to close sockets and cancel Runs, returning `503` on failure for retry. Bumped `fencing_token` values, per-command checks, and retries converge failures.
- **Stateless `host` role**: `Role::Host` never opens Space runtimes, the File store, or the Supervisor. It reads cold projections offline and calls signed `stop-workers` or synchronous `unfreeze`, where failed resume restores `disabled`.
- **Durable Worker intents**: Disable, Delete, and Restore persist Worker cleanup intent with epoch in PostgreSQL so maintenance retries until the Supervisor confirms.
- **Explicit Worker mode**: every Cluster Space-owning process MUST set either `NEHA_WORKER_SUPERVISOR_URL` or `NEHA_WORKERS_DISABLED=true`; setting both or neither refuses startup. Stateless `host` is exempt.

## PostgreSQL expand and contract

Let `N` be the build's Space schema version and `H` be its Host schema version. `neha migrate-schema --expand` and `--contract` execute in separate transactions under a migration advisory lock using `NEHA_PG_INIT_DATABASE_URL` (or `NEHA_DATABASE_URL`) and `NEHA_PG_RUNTIME_ROLE`.

- **Fresh baseline**: initializes directly at Space `N`/`min=N` and Host `H`/`min=H` without replaying SQLite migrations or creating retired Space-local identity tables or `space_snapshots`. It also writes the durable event-ACL finalization marker.
- **Expand window**: `--expand` accepts supported pre-target baselines (`N-2..=N` for Space, `H-2..=H` for Host), adds backward-compatible objects only, and preserves physical versions and global/per-Space `min_reader_version`. It applies forced RLS and runtime grants to all Space tables (keeping retired tables until contract) and refuses older baselines without implicit rebaseline.
- **Rolling purge compatibility**: `--expand` installs owner-owned `SECURITY DEFINER` `neha_purge_space_events` granted to the runtime role. It MUST NOT revoke direct `UPDATE` or `DELETE` on `events` so `N-1` binaries keep purging expired Spaces during mixed rollouts.
- **Mixed-rollout startup gates**: an `N` binary accepts supported expanded baselines only when all required target objects and columns exist (else refuses naming `migrate-schema --expand`). An `N-1` binary stays able to restart on expanded pre-`N` baselines and refuses contracted `N`/`N` as too new.
- **Independent dimensions**: Space and Host versions and `min_reader_version` advance independently during `--contract` without requiring the other dimension below its target. Contract aligns each Space's `meta.min_reader_version` to the global Space minimum.
- **Contract pre-checks**: `--contract` refuses older baselines (naming found versions), missing expanded objects (naming `--expand`), missing `NEHA_PG_RUNTIME_ROLE`, or active `N-1` Space Pods heartbeating in `cluster_nodes`. Host Pods do not register in `cluster_nodes`, so Operators complete Host rollouts first.
- **Contract finalization**: once checks pass, `--contract` revokes runtime direct `UPDATE`/`DELETE` on `events` and sets the durable ACL-finalization marker (never inferred from physical version or guard existence). It then drops retired tables and advances expanded dimensions and `min_reader_version` to targets, succeeding idempotently when already at targets.

## Offline database migration

`neha migrate-db --data <root> [--dry-run] [--resume]` migrates a stopped SQLite Deployment (`host/` and `spaces/<space_id>/`) to PostgreSQL.

- **Prerequisites and locks**: requires the `postgres` build feature, refuses flat single-Space homes, and refuses any held `space.lock` naming the required stop action. `--dry-run` acquires the same source locks and writes zero database rows or key files.
- **Role separation**: reads `NEHA_PG_INIT_DATABASE_URL` (schema owner), `NEHA_DATABASE_URL` (`NEHA_PG_RUNTIME_ROLE`, sole writer of migrated rows), and `NEHA_PG_CATALOG_DATABASE_URL` (read-only target Space catalog).
- **Target matrix**: accepts only supported target Space (`N/min N` or expanded `N-1/min N-1` with target objects) and Host (`H/min H` or expanded `H-1`/`H-2` with target objects) matrices. It preserves accepted Host versions and aligns each Space's `meta.min_reader_version`.
- **Authenticator gate**: if the source Host holds any confirmed Authenticator, dry-run, migration, and resume MUST refuse any expanded pre-`H` target before any write. Older Host binaries therefore cannot bypass Authenticators with password-only sign-in.
- **Per-Space transaction and wakeups**: each Space migrates in one PostgreSQL transaction preserving `meta.space_scope`, event sequences, explicit row IDs, and ciphertext, writing single-Space identity to `state/postgres-space-id`. Replay rebuilds `space_next_wakeups` from projected Automations, queued Automation Runs, and expiries (no row when idle).
- **Master keys**: copies `space_master_keys` under the same KEK or reseals the unchanged master key under a target KEK with identical associated data. Without a target KEK, it writes the unchanged key to owner-only `secrets/master.key` and tightens permissions (unchanged on `--dry-run`), never generating a new key or storing plaintext.
- **Source schema and table filter**: requires Space `N-1..=N` and Host `H-1..=H`, skipping `space_snapshots`, `space_leases`, the seven retired identity tables, and `proj_messages_fts*` shadow tables while rejecting unknown tables. Missing newer auxiliary ledgers start empty.
- **Checksums and resume**: verifies sorted SHA-256 checksums under binary collation for `space_entities` and every projection table (including `proj_file_scopes` and `proj_message_cursors`) against source replay, exiting nonzero on mismatch. Non-empty targets fail unless `--resume` replaces Host tables and matching Spaces transactionally, clearing target events via the `SECURITY DEFINER` guard.
