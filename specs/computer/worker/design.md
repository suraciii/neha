# Hosted Computer Workers

This page states the Supervisor HTTP contract, lazy Worker start and Billing gates, Kubernetes Supervisor durability and fencing, and Docker Worker controls for [worker-backed Hosted Computers](../product.md#worker-backed-hosted-computers).

## Authority

Owned by computer. Depends on [Computer design](../design.md) for channel and Workspace rules, on [Space Cluster](../../space/cluster/design.md#single-writer-ownership-and-fencing) for `fencing_token` epochs, and on [Billing](../../billing/design.md#admission) for Hosted Compute admission and draining.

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
    [*] --> Asleep: POST /v1/workers (no compute)
    Asleep --> Starting: Tool, Watcher, Watch, Wake, or always_on
    Starting --> Awake: Worker channel greeting
    Awake --> Asleep: Idle timeout, Admin stop, or Billing drain
    Starting --> Asleep: Start failure or Billing refusal
```

- **Lazy start**: Workers start only for live Run Computer demand, Hosted Watcher checks, Watch, Wake (holding 10 minutes before idle reaping), active managed process sessions, or `always_on`. Purely textual or waiting-for-answer Runs hold no demand.
- **Stop semantics**: idle stop, Admin stop, or Billing drain ends active process sessions, and background processes never keep a Worker awake beyond their Run. Channel loss marks in-flight Actions `unknown`.
- **Reset generation protocol**: resets require zero queued, running, or waiting Runs and block new Runs until finished. Space reads `GET /v1/workers/{id}/reset` before `POST` (`202` + `generation`; `400`/`409` refused; `503` + `Retry-After` on budget timeout) and accepts `complete`/`failed` only from matching or newer generations.
- **Batch delete `keep_data`**: omitting `keep_data` MUST behave as `keep_data=true` (retaining Workspace data). Only explicit `keep_data=false` purges storage, and empty, repeated, or ambiguous values MUST return `400`.
- **Host validation and rolling upgrades**: Hosted `public_host` derives its domain from portless `NEHA_PUBLIC_HOST` and accepts only ASCII letters and digits for port and Space address (rejecting Unicode digits). During Cluster rolling upgrades, Spaces accept `N` and `N-1` Worker channel versions and pass the target Worker image tag when starting a Worker.

## Billing gates

- **Admission check**: every Worker start (Computer tool, Hosted Watcher check, Watch, Wake) and reconnect checks [Billing admission](../../billing/design.md#admission) first. Refusal starts no Worker and answers the Computer tool with the reason while purely textual Runs continue.
- **Phases and draining**: `WorkerPhase` tracks `Asleep`, `Starting`, and `Awake`, and `ComputerView` carries optional `awake_since` and `draining_reason`. [Billing](../../billing/design.md#worker-draining) owns drain marks, refused entrances, stop timing, and preserved Workspaces; draining stops active managed process sessions.

## Kubernetes supervisor

Core services run in `neha-system` and Workers run in `neha-workers`. The Kubernetes Supervisor runs as one replica with a namespace-scoped `Role` (`configmaps`, `pods`, `persistentvolumeclaims`, `secrets`, `jobs` in `neha-workers`), serializing per Space with create-only creation, `resourceVersion` updates, and `uid`/`resourceVersion` deletes.

| Supervisor operation | Kubernetes action | Durability and fencing |
| --- | --- | --- |
| `POST /v1/workers` | Verify `X-Neha-Epoch`; create absent RWO PVC and token Secret, or CAS-update | Persists high-water `neha.epoch`; no Pod runs |
| `POST /v1/workers/{id}/start` | Verify `X-Neha-Epoch`; create or adopt Worker Pod mounting PVC | Adopts matching image or recreates; blocks during reset |
| `POST /v1/workers/{id}/stop` | Verify `X-Neha-Epoch`; delete Worker Pod | Releases CPU and memory; keeps PVC and `neha.epoch` |
| `POST /v1/workers/{id}/reset` | Verify `X-Neha-Epoch` and zero Pod/active Job PVC attachments; create cleanup Job | Returns `202` on acceptance; rejects `Terminating` attachments |
| `GET /v1/workers/{id}/reset` | Verify owner; compute `none`, `running`, `complete`, or `failed` | Strictly read-only; never writes Kubernetes resources |
| `DELETE /v1/spaces/{id}/workers?keep_data=true` | Verify `X-Neha-Epoch`; delete Space Pods and token Secrets; keep PVCs | Persists reset terminal states first; keeps 7-day data |
| `DELETE /v1/workers/{id}` | Verify `X-Neha-Epoch`; delete Worker Pod, PVC, and Secret | Permanently removes one Computer's storage |
| `DELETE /v1/spaces/{id}/workers?keep_data=false` | Verify `X-Neha-Epoch`; delete Space Pods, PVCs, and Secrets | Keeps ~1 KB epoch ConfigMap tombstone (`neha.purged=true`) |

- **Pod isolation**: untrusted multi-User Clusters MUST isolate Worker Pods with a sandboxed `RuntimeClass` (Kata Containers or gVisor), non-root UID 10001, read-only rootfs, and tmpfs `/tmp`.
- **`NetworkPolicy`**: default-deny policy in `neha-workers` MUST permit only cluster DNS, internal `neha-gateway`, and (`auto`/`open`) public internet. It MUST block RFC 1918, CGNAT (`100.64.0.0/10`), link-local/ULA (`169.254.0.0/16`, `fc00::/7`, `fe80::/10`), and cloud metadata (`169.254.169.254`, `fd00:ec2::254/128`).
- **StorageClass and Multi-AZ**: the Worker StorageClass MUST use `volumeBindingMode: WaitForFirstConsumer`. Multi-AZ clusters SHOULD use cross-AZ replicated block storage or per-AZ autoscaling node groups so waking Workers are not stranded.
- **Epoch and purge tombstones**: high-water `neha.epoch` persists on durable PVCs and per-Space ConfigMaps via `resourceVersion` CAS. Purge retains canonical `neha-space-epoch-<space_id>` (`neha.purged=true`), rejecting create, start, reset, and `keep_data=true` with `409` while stop, delete, and repeated purge stay idempotent.
- **Reset Job records**: reset Jobs MUST NOT use TTL; PVC annotations `neha.reset-state` and `neha.reset-generation` are authoritative alongside deterministic Job `neha-clean-<computer>-g<generation>` (`neha.reset-generation` label; retries reuse identity). New resets write `running` pre-Job, and `start`/`reset` persist observed terminal states (`failed` persists until explicit retry).
- **Reset Job cleanup**: `keep_data=true` persists verified terminal state (or `failed` if active/unknown) before deleting Jobs. Terminal child Pods of terminal Jobs do not occupy PVCs and clean up lazily on `start` or the next reset.
- **Request budget and intents**: mutating handlers enforce a request budget returning `503` + `Retry-After` (`request budget exhausted; the operation continues`) while detached operations finish holding the Space lock. Immediately pre-POST, CAS-write `neha.start-intent` or `neha.reset-intent=<unix>:<generation>` on the PVC and clear on POST success.
- **Intent window**: missing-resource conflicts return `503` (`Retry-After: 5`) while `age <= window` and clear only when `age > window` (default `NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS=60`: 50s apiserver, 5s NTP, 5s prep). Capacity stays `429`, and epoch, purge, and occupancy stay `409`.
- **Intent preparation**: preparation tracks monotonic elapsed time from timestamp capture, renewing CAS if remaining window cannot cover apiserver bound plus margin and returning `503` without POSTing if retries exhaust. A POST landing after the window expires remains a documented residual risk.
- **Reconciliation**: startup and periodic reconciliation accept only canonical `neha-space-epoch-<space_id>`, lock the Space, and validate Worker labels and canonical names before deletion. Invalid or foreign objects are preserved with warnings, and DELETE revalidates identity.
- **Capacity and shutdown**: full `NEHA_SUPERVISOR_MAX_INFLIGHT` returns `429` without spawning. Shutdown drains accepted operations up to 25 seconds (logging abandoned count) and logs or returns operation panics.

## Docker workers

- **Async image pulls**: with `NEHA_WORKER_PULL_MISSING`, missing images pull in the background while `POST /v1/workers` returns `503` (`Retry-After: 2`, `code: image_pulling`, shown as a screen phase). Already-running Workers skip image resolution, and failed pulls return `502` (`code: image_pull_failed`).
- **Standalone egress guard**: `auto` egress enforces the same allow/drop set inside the Worker's network namespace before the daemon starts, blocking link-local, metadata, gateway, RFC 1918, CGNAT, and ULA destinations. Loopback, established flows, Docker DNS, and the Space origin remain allowed; rule install is time-bounded and fails closed, while `open` skips the guard with a startup warning.
- **Image marker and Local Supervisor**: Worker images MUST carry `org.neha.egress-guard`, and the Supervisor MUST refuse creating or starting an `auto` Worker without it. Local Spaces MAY pair with a local Docker Supervisor (`neha supervisor`), mounting only `/workspace` and connecting via the local bridge.

## Gaps

- Purged-Space epoch ConfigMap tombstones are retained indefinitely; safe reclamation requires verifying PostgreSQL `space_leases.fencing_token` and proving no delayed old-epoch request can arrive.
