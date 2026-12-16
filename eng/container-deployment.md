# Container deployment

This page states how a containerized **Hosted Space** runs. It is an engineering design; [Computer](../specs/computer/README.md) and [Hosted Worker](../specs/computer/worker.md) own the Computer boundaries and [Space](../specs/space/README.md) owns deployment positioning. The operator guide is [Container deployment](../docs/container.md).

## Scope

- A **Standalone Hosted Space** runs in one Space container behind a TLS proxy on a single Linux host. Its Hosted Computers run in Docker worker containers on the same host.
- A **Local Space** remains the desktop app's native, non-containerized deployment. It keeps its process-local Hosted Computer runtime and needs `bubblewrap`.
- A **Local Computer** remains a process on a machine its User controls. Remote Local Computers are a separate capability.
- A Standalone deployment uses PostgreSQL (bundled in `deploy/compose.yml` via `postgres:17-alpine`) and supports local or S3 File storage ([Storage](../docs/storage.md)); SQLite is reserved for Local (single-machine) mode. Multi-node Kubernetes high availability is covered by [Architecture](architecture.md), [Cluster](../specs/space/cluster.md), and [Hosted Worker](../specs/computer/worker.md) rather than in this Docker Compose guide.

Compose sets `NEHA_DEPLOYMENT_MODE=standalone` by default. Standalone keeps the model catalog cache in memory; only Local uses a catalog cache file under the Space home.

## Topology

```text
Internet
   │ 443
┌──▼──────────── Host ───────────────────────────────────────────┐
│ Caddy (only published ports; edge network)                     │
│   │ http://space:7337                                          │
│ ┌─▼────────────────────┐                                       │
│ │ Space container      │──► Model providers, push services     │
│ │ record, API, UI      │                                       │
│ │ Bot loop, push       │                                       │
│ │ no bwrap, no Docker  │                                       │
│ └─┬──────────────────▲─┘                                       │
│   │ internal HTTP     │ wss, worker connects out                 │
│ ┌─▼──────────────┐    │                                        │
│ │ Supervisor     │    │                                        │
│ │ Docker API     │    │                                        │
│ └─┬──────────────┘    │                                        │
│   │ creates           │                                        │
│ ┌─▼──────────────┐    │                                        │
│ │ Computer worker│────┘                                        │
│ │ container      │                                             │
│ │ /workspace     │                                             │
│ └────────────────┘                                             │
└────────────────────────────────────────────────────────────────┘
```

Only Caddy publishes host ports. The Space binds `0.0.0.0:7337` on a Docker network that is not published to the host; Caddy and workers reach it there. Each Computer worker has no public port; it opens an outbound Computer channel to the Space on its private network and presents the public `Host` the Space's request guard expects.

## Processes

| Process | Responsibility | Must not have |
| --- | --- | --- |
| Space | Record, command surface, UI, Bot loop, Model calls, approvals, notifications, worker lifecycle | bwrap, Docker socket, direct Worker Workspace writes, a public port |
| Caddy | TLS and the public origin | Computer access |
| Supervisor | Ensure, reset, and remove Workspaces; create, start, stop, and remove worker containers; inject the Computer token and Workspace mount | Record, Vault, or provider keys; a public port |
| Computer worker | Run one Hosted Computer's tools, files, and shell; answer the Computer channel | The record, the Vault, the Space home, another Computer's Workspace, or a network listener |

The Supervisor is a control-plane process, not a Computer. A worker is a Computer: it connects out to the Space over the Computer channel and listens on no network port.

The Space creates a worker from the record, not the other way round. A Hosted Computer exists in the record before its worker; a provision failure leaves the Computer recorded and offline, and the lifecycle manager retries.

## Storage

The Space home stays one directory on a host bind mount, while the Record, Vault values, push subscriptions, leases, and sealed database state live in PostgreSQL (`postgres_data` volume):

```text
data/
  secrets/             master key (when no KEK is configured)
  blobs/               local File store, when used
  state/               transient Space state
  workspaces/<computer-id>/        a Hosted Computer's Workspace root
    <bot-id>/                      one Bot's directory
```

Each worker mounts only `workspaces/<computer-id>` at `/workspace`. It mounts no other part of the Space home. The Bots assigned to one Hosted Computer share that mount, each working in its own `<bot-id>` directory, so several Bots can share one Computer and its worker. A backup of the data directory therefore contains the record, the secrets, and every Hosted Computer's Workspace root with each Bot's directory.

Installed Plugin archives live in the File store under `plugins/<digest>.tar.gz`, in `blobs` for local storage or in the configured S3 prefix. The Space creates no installed-plugin directory under its home. A containerized Standalone or Cluster Space refuses `stdio` MCP installation and launch; only a Local or non-containerized Standalone Space can extract and run one.

The Supervisor receives the Workspace path relative to the deployment data directory. A single-Space deployment mounts `data/workspaces` read-write at `/workspaces`; a multi-Space deployment mounts `data/spaces` read-write at `/spaces`. It resolves the real directory there (so a symlink cannot leave the Workspace tree), and maps the verified relative path onto its `NEHA_HOST_DATA_DIR` to produce the Docker bind source. It creates a missing Workspace root as UID/GID 10001, clears reset Workspaces, and removes purged Workspaces through these mounts. It never receives an arbitrary host path from the Space and never passes another Space's home to a worker. The Supervisor is trusted deployment infrastructure; its mounts can see and manage the Space homes it must resolve.

The Compose Space service keeps its existing `./data:/data` bind mount. Worker mode does not use the Workspace paths under that mount; the Supervisor is the only owner of Worker Workspace lifecycle writes. The Worker still writes business files through its writable bind mount. A batch delete without `keep_data` preserves Workspace data for compatibility with older Space versions. Only explicit `keep_data=false` purges it.

Keep PostgreSQL data and Worker Workspaces on a local filesystem or Docker named volume. Do not place them on NFS, SMB, or a network filesystem.

## Worker security

A worker container runs with:

- a non-root user;
- a read-only root filesystem;
- its own `/tmp` as a tmpfs;
- no Linux capabilities and no privilege escalation;
- CPU, memory, and process limits;
- no public port and no host mounts outside the Computer's Workspace root;
- the Computer token, which admits only its channel.

In Standalone `auto` egress mode the start has one exception: the Worker image's entry point installs the network policy described under [Network](#network), then drops to UID/GID 10001 and empties its capability sets before the daemon runs. The container is created as `0:0` with `cap-drop=ALL` and the guard's four capabilities (`NET_ADMIN` to write the rules, `SETUID` and `SETGID` to become the Worker user, and `SETPCAP` to clear the capability sets), so the guard is the only privileged step; the process serving Bots is the same unprivileged one as in every other mode.

The Worker container runs with Docker's `init` (`Init: true`), so PID 1 is the small `docker-init` reaper running as root; the Worker daemon is its child and is the process that drops to `10001:10001`. The capability check and the guard both apply to the daemon process, not to the reaper. The image carries `org.neha.egress-guard=1`; the Supervisor refuses an `auto` Worker image without that label, so a Supervisor upgraded ahead of its Worker image fails the create or start with a readable `502` instead of starting an image that would ignore the guard.

A worker also carries the desktop each Bot sees: a headless X server, a window
manager, one browser, and CJK fonts. The X server serves pixels only — it
accepts no keyboard, pointer, or clipboard input — so a client watching a screen
can see a Bot's desktop but cannot move it. The browser keeps its profile in the
Bot's Workspace directory, so a sign-in survives a restart of the container.

The container is the Computer's isolation boundary. The worker starts no nested sandbox. A compromised Bot can reach its Computer's Workspace and its short-lived Bot credential, but not the Space's record, Vault, File store, or another Computer. The Supervisor container itself can read the mounted deployment tree; it is trusted infrastructure and is not a Bot boundary. Bots assigned to one Computer share its worker and are not isolated from each other.

Workers share the host kernel. A deployment that serves untrusted Users on the same host needs a stronger boundary, such as a VM-per-worker or a gVisor/Kata sandbox, and is outside this design.

## Supervisor trust

The Supervisor needs the Docker API and therefore has host-root authority. It runs on an internal network, accepts only a token-protected internal API, and publishes no port. The Space never mounts the Docker socket.

The Supervisor can create containers with host authority, so the host's Docker daemon is its trust boundary. This deployment provides no separation from other workloads on the same host.

## Network

- Caddy publishes ports 80 and 443 and joins the edge and internal networks.
- The Space joins the internal and worker networks and publishes no port.
- The Supervisor joins the internal network only and publishes no port. It manages Workers through the Docker socket and never connects to one.
- A worker joins one network: the internal network when egress is `restricted`, or the worker bridge when egress is `auto` or `open`.
- Caddy reaches the Space at `space:7337`; a worker reaches it at the same address over its private network and sends the public `Host` header.
- The Space keeps no HTTP proxy setting for its own outbound calls; model providers and push services are reached directly.

Worker egress is one of three modes:

| Mode | Network | What the worker can reach |
| --- | --- | --- |
| `auto` (default) | worker bridge | The Space, Docker's DNS, and the internet. The Worker's own nftables `OUTPUT` policy drops link-local and metadata destinations, the container's default gateway, and the RFC 1918, CGNAT, and ULA ranges. |
| `restricted` | internal network | Only the Space and other containers on the internal network; no internet. |
| `open` | worker bridge | The unfiltered bridge route, including the host, its LAN, and cloud metadata; named separately and warned at startup for an operator who needs it. |

The `auto` policy is the Docker equivalent of [the Cluster NetworkPolicies](../deploy/k8s/base/network-policies.yaml): loopback, established flows, Docker's embedded DNS at `127.0.0.11:53`, and the Space's resolved address are accepted, then `169.254.0.0/16`, `fd00:ec2::254/128`, `fe80::/10`, the bridge's default gateway, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, and `fc00::/7` are dropped. The Space's address is allowed before the private-range drops because a Compose Space sits on a private bridge. The guard fails closed: an unresolvable Space, an `nft` failure, or an incomplete privilege drop exits the container, and the Supervisor removes it and reports the failed start.

The `neha-workers` bridge keeps inter-container communication at its default because the Space is attached to the same bridge as the Workers. Docker's `enable_icc=false` would drop the Worker-to-Space channel along with Worker-to-Worker traffic; the `auto` guard is what refuses the other Workers and the Supervisor while keeping the Space reachable.

The bridge-level guard cannot distinguish the host from a public address if the host's bridge uses a public range, and it does not replace a VM or gVisor boundary between mutually hostile users. It refuses the destinations an ordinary Bot must not reach.

## Lifecycle

A Hosted Computer is provisioned the first time work needs it, in this order:

1. The Space records the Computer and any Bot it was created for.
2. The lifecycle manager reads or creates one sealed Computer token in `space_secrets` and records it in identity with `INSERT OR IGNORE`.
3. Work that needs the Computer — a Run using it, a wake, a screen watch or control, an active managed background process, or `NEHA_WORKER_ALWAYS_ON` — makes the manager ask the Supervisor to ensure a worker container with the relative Workspace path and the token. The Supervisor ensures the Workspace root exists and creates the container stopped.
4. The manager starts the worker.
5. The worker connects out, greets with its Computer id, and the Space marks the Computer online. A wake-up already waiting then starts.

A Computer that was never provisioned and has no demand is never sent to the Supervisor: creating a workspace and starting a worker both wait for work that needs them, so an idle Space does not pay for a container or a disk it never used. A Space restart or failover adopts a worker that is already online instead of provisioning a second one, and an adopted worker follows the normal idle stop.

The manager polls the record and the run queue once a second. A run on a worker-backed Hosted Computer waits while the Computer is offline, exactly as a run waits for an offline Local Computer. Starting a worker does not block the run queue: the queued run starts when the channel connects and the normal pump wake-up runs.

A worker that no Run holds demand on, no screen watches or holds, no managed background process keeps, and no Wake holds is stopped after the configured `NEHA_WORKER_IDLE_SECONDS` (default 600). A worker that only silent Watcher checks woke is stopped after `NEHA_WORKER_WATCHER_IDLE_SECONDS` (default 60) instead; interactive work — a Run, a screen watch or control, or a registered background process — gives it the configured idle window counted from that work. A manual Wake holds the Worker for its window but does not count as work, so a Wake with nothing else on the Computer stops when the hold ends. `NEHA_WORKER_ALWAYS_ON=1` keeps it running. Work that arrives after a stop starts it again. An active managed background process counts as work while it runs, so a dev server or a long build keeps the Worker up; the process's maximum lifetime and its unwatched idle limit bound that, so a forgotten process cannot bill without bound.

A failure before step 3 leaves an offline Computer that the manager retries. A failure after step 3 leaves an offline Computer with a token and a stopped or unreachable container; the manager retries the start when work arrives. A space restart reuses the sealed token and asks the Supervisor to ensure the same container, so an existing worker is adopted rather than duplicated.

Reset clears every entry in the Computer's Workspace and keeps the root, and only when the Computer has no queued, running, or waiting run. The Space reads the reset generation and sends a reset request. The Supervisor returns `202 Accepted` with the generation it runs. The Space polls until that generation reports `complete`. The Docker Supervisor rejects a reset while the Worker container is running with `409`; the operator stops the Worker first. Removing a Bot removes its directory when that removal is implemented; the worker and Workspace root stay while another Bot uses them. Only the owner can delete an empty Hosted Computer other than the Default Computer. Deletion asks the Supervisor to remove the worker and its Workspace root.

The Supervisor does not delete orphan containers on its own. An operator who deletes the Space's data directory must remove `neha-worker-*` containers explicitly; the guide says how.

Space, Supervisor, and worker images ship as one version, and a worker with a mismatched channel version refuses to serve. A rolling Supervisor upgrade keeps the Worker lifecycle calls N-1 compatible: a Space treats an unprovisioned Worker's `404` on stop or reset as the state it asked for, while the Supervisor checks the tombstone and the Space epoch before answering. In `auto` egress mode the Supervisor additionally refuses a Worker image without the `org.neha.egress-guard=1` label, because an older image would ignore the guard request and serve without the network policy; the create or start fails with a readable `502` and starts nothing. A running Worker created under `open` carries no `NEHA_WORKER_EGRESS_GUARD=1`, so switching the deployment to `auto` stops and rebuilds it instead of reusing an unguarded container; the start then samples the container for a full second, so a guard that fails slow is removed rather than left behind.

## Images and Compose

The deployment is one Docker host with fixed Compose services and dynamic workers:

```text
caddy        published 80/443; TLS certificates in a volume; edge + internal
space        no published port; internal + workers; data bind mount
supervisor   no published port; internal only; Docker socket; data bind mount
workers      created by the Supervisor, not fixed Compose services
```

The images are built from one checkout in `deploy/space.Dockerfile`. Four target build stages share the same BuildKit Cargo cache mounts (`neha-cargo-registry-${TARGETARCH}`, `neha-cargo-git-${TARGETARCH}`, `neha-target-${TARGETARCH}`), so a `docker buildx bake` reuses compatible Cargo artifacts across targets (a target whose feature set differs recompiles only the units that differ), while a single-target build skips the images it does not need:

- `deploy/space.Dockerfile` (`--target space`, the default stage) builds `neha-app` with the `postgres` feature, packages `/usr/local/bin/neha`, and adds the browser client; the Space image runs as UID 10001.
- `deploy/space.Dockerfile` (`--target supervisor`) builds `neha-supervisor-docker` with the `bin` feature, packages `/usr/local/bin/neha-supervisor-docker`, and starts `neha-supervisor-docker --mode standalone`. It links the Supervisor and the shared kernel, not the Space, the database, or the browser client; it runs as `root` for Docker socket and Workspace management.
- `deploy/space.Dockerfile` (`--target worker`) builds `neha-computer` with the `daemon` feature, packages `/usr/local/bin/neha-worker`, links `/usr/local/bin/neha` to it, and adds the worker's shell tools and the desktop programs a screen needs (`Xvnc`, `openbox`, `chromium`, CJK fonts). The Worker binary is a multicall: with no command (the image's entry point) it runs the Computer daemon, and as `neha` it serves a Bot's `file get`, `chat send --file`, and `page save` commands. The worker image runs as UID 10001.
- `deploy/space.Dockerfile` (`--target relay`) builds `neha-relay` with the `server` feature, packages `/usr/local/bin/neha-relay`, and runs as UID 10001 with port 8080 exposed. It links neither the Space, the database, nor the browser client; the self-hosted Compose template lives under `deploy/relay` ([Run a Neha Relay](../docs/relay.md)).
- `deploy/docker-bake.hcl` defines a `default` group (`space`, `supervisor`, `worker`) and a `k8s` group (`space`, `worker`, `supervisor-k8s`) so one BuildKit graph shares the Cargo caches; local `:dev` tags default to `release-fast`, while direct `docker build` defaults to `release`.

Images are built locally for the first deployment. Publishing them to a registry is a release step; the names in `deploy/.env.example` are local tags.

The Supervisor (`neha-supervisor-docker --mode standalone` in the container; the desktop app's `neha supervisor` command parses the same settings and runs the same stop path) uses `/var/run/docker.sock` with API version `v1.43` for host bind mounts and `v1.45` for shared named-volume `Subpath` mounts. It validates Computer ids, requires a Workspace path under the deployment data directory, and returns only after Docker accepted the operation. Docker reset clears the Workspace synchronously: `POST /v1/workers/{id}/reset` returns `202` with the reset generation after the clear, and `GET /v1/workers/{id}/reset` reports `complete`.

## Non-goals

- Multi-node Kubernetes scheduling in Docker Compose (covered by the Cluster topology in [Architecture](architecture.md) and [Hosted Worker](../specs/computer/worker.md)).
- Remote Local Computers.
- Provider-backed Hosted Computers.
- Treating a Docker worker container on a shared host kernel as a trusted boundary between mutually hostile Users.
- A configurable per-destination worker egress policy on Docker bridge networks beyond the fixed `auto` set.

## References

- [Rakazo self-hosting](https://rakazo.com/docs/self-host.md): API, worker, Postgres, web, and a sandbox supervisor with per-Bot computer containers.
- [OpenHands Docker Compose architecture](https://docs.openhands.dev/enterprise/docker-compose/architecture): Caddy as the only published workload, dynamic unprivileged sandbox containers, and a Docker socket confined to the application and worker.
