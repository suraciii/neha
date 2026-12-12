# Space Cluster

This page states multi-node Cluster architecture for [Space](../design.md): single-writer leasing, virtual-actor lifecycle, `neha-gateway` routing, graceful drain, expand-and-contract upgrades, and offline migration.

## Authority

Owned by space. Depends on [Space design](../design.md) for Record, secrets, and `DeploymentPlan`/`SpacePlacement`, and [Worker design](../../computer/worker/design.md) for epoch-fenced Worker cleanup.

## Laws

1. PostgreSQL enforces single-writer Space ownership in every PostgreSQL deployment; `<home>/space.lock` alone is never sufficient.
2. Every mutating Space transaction MUST hold `FOR SHARE` on its `space_leases` row matching the live `fencing_token`.
3. Every Worker lifecycle mutation MUST carry `X-Neha-Epoch: <fencing_token>`, and disable, delete, or purge MUST bump `fencing_token` before calling the Supervisor.
4. Space disable, delete, and departing-Member cleanup MUST NOT activate a cold or disabled Space.
5. Cluster Pods MUST NOT run destructive schema migrations on startup; upgrades run `--expand`, roll out Pods, then run `--contract`.
6. Offline `neha migrate-db` writes migrated business rows only through the restricted runtime role, never through the schema owner connection.

## Single-writer ownership and fencing

Cluster deployments track Pod liveness (`cluster_nodes`), leases (`space_leases`), and wakeups (`space_next_wakeups`) in PostgreSQL using `now()` as sole clock; Standalone PostgreSQL shares one `ClusterNode` under `SpacePlacement::InProcess`.

- **Heartbeats and self-fencing**: Pods heartbeat every 3 seconds and expire after 15 seconds. Watchdogs track send start monotonically and unload all owned Spaces after 8 seconds without renewal, strictly before expiry.
- **Atomic claim**: Claiming verifies unowned or expired ownership, sets `owner_pod_id`, and increments `fencing_token` in one transaction. Draining Pods keep ownership until release or expiry ([Worker design](../../computer/worker/design.md#supervisor-contract)).

## Activation, passivation, and cold wakeups

```mermaid
stateDiagram-v2
    [*] --> Cold
    Cold --> Active: Atomic lease claim and hydration
    Active --> Cold: Idle passivation clears owner_pod_id
    Active --> Draining: Pod SIGTERM
    Draining --> Cold: Fenced checkpoint, lease release, 1012 close
```

- **Hydration and wakeups**: Activation hydrates snapshots and projections when `projection_seq == last_seq` and trust manifest match, else replays `events`. Automation and expiry writes update `space_next_wakeups` atomically; one elected scanner polls every 5 seconds and wakes via Gateway.
- **Passivation and drain (`SIGTERM`)**: Idle passivation (zero clients, Runs, or online Computers) verifies `projection_seq == last_seq` and wakeups under `fencing_token`, unloads state, and clears `owner_pod_id` keeping the row. On `SIGTERM`, Space Pods mark draining and drain up to 16 Spaces concurrently for up to 120 seconds, finishing active Steps while serving.
- **Release order**: Draining Spaces commit checkpoint, due-now wakeup, and lease release in one fenced transaction (settling wakeup and release even if checkpoint fails). They then unmap (bare `421`), close WebSockets (`1012`), and wake via Gateway if work remains.
- **Edge drain**: Gateway/Host `SIGTERM` sets `/readyz` `503` (`/healthz` `200`), drains short requests, and closes upgraded WebSockets (`1012`) cleanly.

## Cluster routing

One `neha` binary selects roles (`all`, `host`, `space`, `gateway`); stateless streaming `neha-gateway` proxies HTTP and WebSockets without buffering bodies.

- **Origins and placement**: Root traffic balances host handlers; `<address>.<domain>` uses short-TTL and negative caches plus rate limits (Single-Space routes Control Plane paths to hosts). Cold Spaces select a healthy non-draining Pod via HRW (`SHA1(space_id || NUL || pod_addr)`) and wake it.
- **`421`, retries, and timeouts**: Validated `X-Neha-Owner-Addr` caches and retries replayable requests once; bare `421` clears cache for one single-flight cooldown-limited refresh. Pre-write connect failure refreshes and retries replayable requests once (max three sends); streaming bodies never retry, header timeouts return `504`, and streams stay unbounded.
- **Cross-Pod control**: Mutations commit PostgreSQL first, then call signed internal routes (signature + trusted CIDR); cold disable, delete, and cleanup return `204` without activating. Account/Session revocations fan out (`503` on failure), and Worker cleanup intents persist with epoch.
- **Role isolation**: Stateless `Role::Host` opens no Space runtimes, File store, or Supervisor (failed unfreeze restores `disabled`). Space-owning Pods MUST set `NEHA_WORKER_SUPERVISOR_URL` or `NEHA_WORKERS_DISABLED=true`, never both or neither.

## PostgreSQL expand and contract

Let `N` be Space schema version and `H` be Host schema version. `neha migrate-schema --expand` and `--contract` run in separate transactions under a migration advisory lock using schema-owner credentials and `NEHA_PG_RUNTIME_ROLE`.

- **Fresh and expand**: Fresh installs start at `N`/`H` with the durable event-ACL marker, skipping SQLite migrations and retired tables. `--expand` accepts `N-2..=N`/`H-2..=H`, adds compatible objects, forced RLS, and `SECURITY DEFINER` `neha_purge_space_events`, preserves versions, and retains direct event deletes for `N-1` purges.
- **Rollout and contract**: `N` requires target objects on expanded baselines, `N-1` runs on expanded pre-`N` and refuses contracted `N`/`N`, and Space/Host advance independently. `--contract` refuses older baselines, missing objects, missing runtime role, or active `N-1` Space Pods (roll Host first), revokes direct event deletes, marks ACL finalized, drops retired tables, and advances versions.

## Offline database migration

`neha migrate-db --data <root> [--dry-run] [--resume]` migrates a stopped SQLite Deployment (`host/` and `spaces/<space_id>/`) to PostgreSQL.

- **Locks and roles**: Refuses flat homes or held `space.lock` (`--dry-run` acquires locks with zero writes). Schema owner initializes, `NEHA_PG_RUNTIME_ROLE` writes business rows, and a read-only catalog URL inspects Spaces.
- **Matrix and Authenticator gate**: Accepts SQLite `N-1..=N`/`H-1..=H` into target or expanded `N-1..=N`/`H-2..=H`. If source Host holds any confirmed Authenticator, migration MUST refuse expanded pre-`H` targets before writing.
- **Transfer, keys, and checksums**: Each Space migrates atomically preserving `space_scope`, sequences, IDs, ciphertext, wakeups, and unchanged master keys (copied, resealed under identical AAD, or written `0600`). Migration rejects unknown tables, verifies sorted binary-collation SHA-256 checksums across entity and projection tables, and requires `--resume` to replace non-empty targets via the purge guard.
