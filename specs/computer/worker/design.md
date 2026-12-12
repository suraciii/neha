# Hosted Computer Workers

This page states Supervisor contracts, Billing gates, Kubernetes Supervisor fencing, and Docker Worker controls for [worker-backed Hosted Computers](../product.md#worker-backed-hosted-computers).

## Authority

Owned by computer. Depends on [Computer design](../design.md) for channel and Workspace rules, [Space Cluster](../../space/cluster/design.md#single-writer-ownership-and-fencing) for `fencing_token` epochs, and [Billing](../../billing/design.md#admission) for Hosted Compute admission and draining.

## Laws

1. Creating a Worker consumes no compute; a Worker starts only when Billing admits Hosted Compute and live demand requires it.
2. In worker-backed deployments, the Space MUST NOT touch Worker disks directly; every Workspace create, reset, and delete flows through the Supervisor.
3. Every mutating Supervisor request in Cluster deployments MUST carry `X-Neha-Epoch`, and the Supervisor MUST reject any epoch lower than its persisted high-water mark.
4. A Worker MUST NOT start while a current-generation reset Job is incomplete or any active, terminating, or unowned Pod occupies its PVC.
5. Purging a Space MUST retain a durable tombstone that rejects delayed creates, starts, resets, and `keep_data=true` deletes with `409`.
6. Worker egress guards MUST fail closed: a Worker unable to install its network rules MUST NOT start serving.

## Supervisor contract

```mermaid
stateDiagram-v2
    [*] --> Asleep: Create worker (no compute)
    Asleep --> Starting: Tool, Watcher, Watch, Wake, or always_on
    Starting --> Awake: Worker channel greeting
    Awake --> Asleep: Idle timeout, Admin stop, or Billing drain
    Starting --> Asleep: Start failure or Billing refusal
```

- **Demand and reset**: Wake holds 10 minutes; textual or waiting Runs hold no demand, and stops end process sessions. Resets require zero active, queued, or waiting Runs, read status before posting (`202` + `generation`; `503` + `Retry-After` on timeout), and accept terminal states only from matching or newer generations.
- **Delete safety and upgrades**: Omitting `keep_data` MUST behave as `keep_data=true` (only explicit `false` purges; invalid values return `400`). `public_host` accepts ASCII host/port/address characters only; rolling upgrades accept `N`/`N-1` channels and pass target image tags on start.

## Billing gates

Every start and reconnect checks [Billing admission](../../billing/design.md#admission) first; refusal starts no Worker while textual Runs continue. [Billing](../../billing/design.md#worker-draining) owns drain marks, stop timing, and preserved Workspaces; draining stops managed process sessions.

## Kubernetes supervisor

Core services run in `neha-system` and Workers in `neha-workers`. One Supervisor replica holds a namespace-scoped `Role`, serializing per Space with create-only creation, `resourceVersion` CAS updates, and `uid`/`resourceVersion` deletes while verifying `X-Neha-Epoch` against persisted high-water `neha.epoch`.

| Operation | Kubernetes action and fencing |
| --- | --- |
| Create / Start / Stop | Create RWO PVC + Secret (no Pod) / adopt matching Pod (block during reset) / delete Pod keeping PVC |
| Reset / Read reset | Require zero Pod or active Job attachments (reject `Terminating`), launch Job (`202`) / read-only |
| Delete worker | Permanently delete Pod, PVC, and token Secret |
| Delete Space (`keep_data=true`) | Persist reset terminal states first, delete Pods and Secrets, keep 7-day PVCs |
| Purge Space (`keep_data=false`) | Delete Pods, PVCs, Secrets; keep `neha-space-epoch-<space_id>` tombstone (`neha.purged=true`) |

- **Isolation and storage**: Untrusted multi-User Clusters MUST use a sandboxed `RuntimeClass` (Kata or gVisor), UID 10001, RO rootfs, and tmpfs `/tmp`. Default-deny `NetworkPolicy` allows only DNS, Gateway, and public internet (blocking RFC 1918, CGNAT, link-local/ULA, and metadata); StorageClass MUST use `WaitForFirstConsumer`.
- **Epochs and reset Jobs**: High-water `neha.epoch` persists on PVCs and ConfigMaps via CAS; stop, delete, and repeat purge stay idempotent against tombstones. Reset Jobs carry no TTL, PVC annotations `neha.reset-state` and `neha.reset-generation` are authoritative alongside deterministic Job names, and terminal child Pods clean lazily.
- **Budget and PVC intents**: Mutating handlers enforce a request budget (`503` + `Retry-After`) while detached work holds the Space lock. Pre-POST CAS writes `neha.start-intent`/`neha.reset-intent` (cleared on success); conflicts return `503` within `NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS` (60s) and clear past it, renewing monotonically or failing `503` pre-POST (post-window POSTs remain residual risk).
- **Reconciliation and capacity**: Reconciliation validates canonical `neha-space-epoch-<space_id>`, locks the Space, verifies labels/names before deleting, and preserves foreign objects. Full `NEHA_SUPERVISOR_MAX_INFLIGHT` returns `429`; shutdown drains up to 25 seconds.

## Docker workers

- **Pulls and egress**: `NEHA_WORKER_PULL_MISSING` pulls asynchronously (`503` `image_pulling` / `502` `image_pull_failed`). `auto` egress installs the same allow/drop rules in the Worker's network namespace before start (`open` warns) and requires `org.neha.egress-guard`; Local Spaces MAY pair an explicit `neha supervisor` mounting `/workspace` only.

## Gaps

- Purged-Space epoch ConfigMap tombstones are retained indefinitely; safe reclamation requires verifying PostgreSQL `space_leases.fencing_token` and proving no delayed old-epoch request can arrive.
