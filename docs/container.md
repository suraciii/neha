# Run a Space in containers

[English](container.md) | [简体中文](zh-CN/container.md)

This guide deploys a **Hosted Space** with Docker Compose on one Linux host or one Apple Silicon Mac. Users reach it through Caddy on a public HTTPS domain; the Space and its Hosted Computers run in containers that publish no port.

A **Local Space** is different: the desktop app starts it on your computer and it keeps its Hosted Computers in its own process. Use this guide when you want a server that other people reach over the network.

The same `compose.yml` runs the stack on `linux/amd64` and `linux/arm64`, pulling the published `ghcr.io/suraciii/neha-*` images by default. On macOS, add `deploy/compose.macos.yml` so the mutable data lives on named volumes in the Docker VM instead of a VirtioFS bind mount. `deploy/compose.dev.yml` adds source builds for development.

## What runs

| Service | What it does | Reachable from |
| --- | --- | --- |
| Init | Creates and owns the data, workspace, and Space directories once; exits | Nothing |
| Postgres | PostgreSQL 17 database (`neha_owner` schema owner + `neha_runtime` RLS role) | Only the Space on the private `database` network; Workers cannot reach it |
| Caddy | TLS and the public origin | The internet on ports 80 and 443 |
| Space | The record, API, browser client, Bot loop, notifications, worker lifecycle | Caddy and workers on private Docker networks |
| Supervisor | Manages Workspaces and creates, starts, stops, and removes Workers through the Docker API | The Space on a private network; it publishes no port |
| Computer worker | One Hosted Computer's files, tools, and shell; connects out to the Space | No network listener |

The Space creates one Worker per Hosted Computer. A Computer's Bots share its Worker and its working directory, each in a folder of its own. The Worker mounts only that Computer's working directory root at `/workspace`.

The Space trusts the `caddy` service as its TLS proxy (`NEHA_TRUSTED_PROXIES=caddy` in `compose.yml`), so sign-in limits count each client's forwarded address. Caddy shares only the internal network with the Space and has a fixed address there, outside the dynamic range; a proxy container recreated on its own does not leave the Space naming a stale address. Restart the Space if you replace the proxy outside this stack.

## Requirements

- A Linux host (`amd64` or `arm64`) with Docker Engine and the Compose plugin, or an Apple Silicon Mac with OrbStack, Docker Desktop, or Colima. The macOS stack needs Compose 2.24.4 or newer for the `volumes: !override` merge in `deploy/compose.macos.yml`.
- A DNS name whose A or AAAA record points at the host. A multi-Space deployment
  also needs a wildcard `*.<domain>` record and a wildcard certificate.
- Ports 80 and 443 reachable from the internet for Caddy's certificate and traffic.
- Enough disk for PostgreSQL and the data directory. On Linux, keep the Docker volume and the Workspaces on the host filesystem; do not put them on NFS, SMB, or another network filesystem. On macOS they live in Docker named volumes inside the Linux VM.

## Pull the released images

`compose.yml` pulls `ghcr.io/suraciii/neha-space`, `neha-supervisor`, and
`neha-worker` at `NEHA_IMAGE_TAG`. Set it in `deploy/.env`:

| Channel | Tags | Architectures | Retention |
| --- | --- | --- | --- |
| Release | Immutable `:<version>` such as `2026.12.3`, plus rolling `:latest` | `linux/amd64` and `linux/arm64` | Kept permanently |
| Nightly | Immutable `:nightly-YYYYMMDD-g<sha7>`, plus rolling `:nightly` | `linux/amd64` only | Snapshots kept for 14 days and at least the newest 3 versions |

Use `latest` for the current Release, pin an exact Release tag such as
`2026.12.3` for production, or use `nightly` for daily builds from `main`.
Nightly images run on `linux/amd64`; use a Release image on `linux/arm64`
hosts. `deploy/.env.example` defaults `NEHA_IMAGE_TAG` to `latest`. Keep every
image in the stack on the same tag, including `neha-worker`.

```bash
cd deploy
docker compose pull
docker compose up -d
```

`NEHA_IMAGE_REGISTRY` defaults to `ghcr.io/suraciii`; override it only for a
mirror. Pin an exact version when a deployment must not change until an
Operator upgrades it.

The release publishes `neha-space`, `neha-supervisor`, `neha-worker`,
`neha-worker-bin` for optional binary injection, `neha-supervisor-k8s` for the Kubernetes Supervisor, and
`neha-relay` for the self-hosted relay ([Run a Neha Relay](relay.md)). This
Compose stack runs the Space and the Supervisor as services. The Supervisor
pulls `neha-worker` in the background on demand when a Hosted Computer first
wakes, so `docker compose pull` does not fetch the Worker image. The base stack
sets `NEHA_WORKER_PULL_MISSING=true` for that pull.

## Build the images

Source builds are for development and release trials. From the repository root:

```bash
REGISTRY= TAG=dev PLATFORMS="linux/$(uname -m)" \
  docker buildx bake -f deploy/docker-bake.hcl --load
```

The default bake builds `neha-space:dev`, `neha-supervisor:dev`, `neha-worker:dev`, and `neha-worker-bin:dev` in parallel with `release-fast`. `REGISTRY` defaults to `ghcr.io/suraciii`; set it empty for those local names, which `deploy/compose.dev.yml` uses. `TAG` selects the immutable version tag, `EXTRA_TAGS` adds comma-separated channel tags such as `latest` or `nightly`, and `PLATFORMS` defaults to `linux/amd64,linux/arm64`. `PLATFORMS="linux/$(uname -m)"` with `--load` builds for this machine and loads the images into the local Docker daemon. Pass `CARGO_PROFILE=release` for full ThinLTO optimization, or build each target separately with `docker build`:

```bash
docker build -f deploy/space.Dockerfile -t neha-space:dev .
docker build -f deploy/space.Dockerfile --target worker -t neha-worker:dev .
docker build -f deploy/space.Dockerfile --target worker-bin -t neha-worker-bin:dev .
docker build -f deploy/space.Dockerfile --target supervisor -t neha-supervisor:dev .
```

The Space and worker images run as UID 10001. The `supervisor`, `worker`, and default `space` targets of `deploy/space.Dockerfile` each compile only their own binary (`neha-supervisor-docker`, `neha-worker`, and `neha`) in a target stage backed by the same BuildKit Cargo cache mounts. Direct `docker build` defaults to `CARGO_PROFILE=release`.

The `supervisor` target skips the browser client build and runs `neha-supervisor-docker --mode standalone` as `root` for Docker socket and working directory management. The build needs network access for the Rust and browser dependencies. The first build takes a few minutes; later builds reuse the BuildKit layer and Cargo caches.

Every target builds for `linux/amd64` and `linux/arm64`; the bake file requests both by default and the release workflow pushes them under one manifest. `docker build` on an Apple Silicon Mac produces an arm64 image. The worker's `uv` download selects its architecture from BuildKit's `TARGETARCH`, falling back to `dpkg --print-architecture` when BuildKit does not set it, and refuses any architecture other than `amd64` or `arm64`.

The default `REGISTRY` is the release registry, so a plain bake tags `ghcr.io/suraciii/neha-*`; set `REGISTRY=` to use the local `neha-space:dev` names. Start the source-built stack with the dev override:

```bash
cd deploy
docker compose -f compose.yml -f compose.dev.yml up -d
```

On macOS, add `compose.macos.yml` after those two files. The dev override
builds the Space and Supervisor and uses the locally tagged worker; the base
file keeps pulling the published images without it.

## Configure the deployment

```bash
cd deploy
cp .env.example .env
```

Edit `.env`:

| Setting | What to set |
| --- | --- |
| `NEHA_DOMAIN` | The public DNS name, such as `neha.example.com`, with no scheme or path |
| `NEHA_DEPLOYMENT_MODE` | `standalone` by default in Compose; Standalone keeps the model catalog cache in memory |
| `NEHA_COMPUTE_POOL` | Must be `default` in this Compose stack: it serves one SingleOrigin Space, whose address is fixed to `default`, so a non-default pool is refused at startup. Pool names match `[a-z0-9][a-z0-9-]{0,31}` |
| `NEHA_COMPUTE_POOLS` | Keep it equal to `NEHA_COMPUTE_POOL`; this SingleOrigin stack uses `default` |
| `NEHA_HOST_DATA_DIR` | The absolute path to this `deploy/data` directory on the Docker host, for example `$(pwd)/data` while you are in `deploy/`; required for Linux bind mounts, not used by the macOS named-volume stack. A different tree silently makes Docker create an empty directory |
| `NEHA_SUPERVISOR_TOKEN` | A long random secret shared by the Space and Supervisor |
| `NEHA_POSTGRES_PASSWORD` | A long URL-safe random password for the bundled PostgreSQL 17 service (e.g. `openssl rand -hex 24`) |
| `NEHA_DATABASE_URL` | Optional external PostgreSQL runtime URL (`NOSUPERUSER NOBYPASSRLS`); defaults to the bundled `postgres` service |
| `NEHA_PG_INIT_DATABASE_URL` | Optional external PostgreSQL schema-owner URL; defaults to the bundled `postgres` service, or set empty (`=`) to skip owner-side initialization when schema setup runs out of band |
| `NEHA_IMAGE_REGISTRY` | The image registry, `ghcr.io/suraciii` by default; change it only for a mirror |
| `NEHA_IMAGE_TAG` | `latest` for Release, `nightly` for daily `main` builds, or one exact Release (`2026.12.3`) or Nightly (`nightly-YYYYMMDD-g<sha7>`) snapshot tag |
| `NEHA_WORKER_IMAGE` | Optional worker image override; it defaults to the registry, tag, and `neha-worker`, or `neha-worker:dev` in the dev override |
| `NEHA_WORKER_PULL_MISSING` | `true` by default in `compose.yml`: the Supervisor pulls a missing Worker image when a Hosted Computer wakes. Set `false` only when every Worker image is pre-pulled |
| `NEHA_HOSTED_COMPUTERS_PER_USER` | Default Hosted Computers per User, `3`; an Admin may override it |
| `NEHA_HOSTED_COMPUTERS_PER_SPACE` | Default Hosted Computers per Space, `10`; an Admin may override it |
| `NEHA_WORKER_CPUS` | vCPUs per Worker; `2.0` by default, sized for the Screen a Worker runs |
| `NEHA_WORKER_MEMORY` | Memory per worker; `2g` by default |
| `NEHA_WORKER_PIDS` | Processes and threads per worker; `2048` by default, because Chromium alone holds about a hundred threads and the cgroup `pids` counter counts threads |
| `NEHA_WORKER_SHM_SIZE` | `/dev/shm` per worker; `256m` by default |
| `NEHA_WORKER_ALWAYS_ON` | `0` to wake a worker when it has work; `1` to keep every worker running and disable working directory archiving |
| `NEHA_WORKER_IDLE_SECONDS` | How long a worker with no work stays running; the default is 600 seconds |
| `NEHA_WORKER_WATCHER_IDLE_SECONDS` | How long a worker stays up after a silent Watcher check woke it with no other work; the default is 60 seconds, clamped to `NEHA_WORKER_IDLE_SECONDS` |
| `NEHA_MAX_ACTIVE_WORKERS` | Optional cap on concurrently active workers; a Standalone Supervisor without a value estimates one from the host's memory (at least 2), while a Local Supervisor leaves it unlimited. Full capacity queues a wake instead of overloading the host, and pressure first sleeps hot-idle workers |
| `NEHA_MAX_QUEUE_SIZE` | Optional cap on workers waiting for an active slot; defaults to twice `NEHA_MAX_ACTIVE_WORKERS` with a floor of 16. A wake that finds the queue full reports the Hosted Computer as busy |
| `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` | Archive a Hosted Computer's working directory to S3 and release its volume after this many days without use; `0` (the default) disables it, and `0` through `3650` is accepted. Only a Cluster deployment with S3 storage and the Kubernetes Supervisor archives; the Docker and Compose Supervisor has no archive or restore route, and an enabled start without S3 storage or a Supervisor is refused |
| `NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS` | How long a Worker that cannot reach any Space waits before exiting for the Supervisor to replace it; the default is 1800 seconds |
| `NEHA_CATALOG_CREDITS_PER_USD` | The default Catalog Credit scale (Credits per `$1` of built-in USD Catalog reference price, `1..=100000`; default `1000`, e.g. `720` for roughly `¥1 = 100` Credits) on multi-Space Deployments when the Control Plane names no scale. `neha operator credit scale` sets it on the Control Plane |
| `NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR` | The default Hosted Compute hourly rate in Credits per hour on multi-Space Deployments when the Control Plane names no rate; `0` is Free. `neha operator compute price` sets the rate on the Control Plane |
| `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` | The default hourly rate in USD per hour on single-Space Hosted Deployments (and fallback on multi-Space Deployments scaled by the Deployment's Catalog Credit scale) when the Control Plane names no rate; `0` is Free |
| `NEHA_WORKER_EGRESS` | `auto`, `restricted`, or `open`; [Worker egress](#worker-egress) explains the tradeoff |
| `NEHA_LOG` | The JSON diagnostics level; `info` by default, `debug` for more detail |
| `NEHA_LOG_FORMAT` | `json` by default; `text` for a person reading the container output |
| `NEHA_ENV` | The `deployment_environment` value on each line; `production` by default |
| `NEHA_METRICS_TOKEN` | A 32+ character token that enables `GET /metrics`; empty keeps it closed |

`NEHA_HOSTED_COMPUTERS_PER_USER` and `NEHA_HOSTED_COMPUTERS_PER_SPACE` set the deployment defaults; an Admin may override both in Settings → Computers → Hosted Computers. `NEHA_WORKER_IMAGE` is the image the Space asks the Supervisor to run.

The Supervisor's `GET /metrics` serves Prometheus text to an Operator holding its Bearer token: `neha_supervisor_workers_active`, `neha_supervisor_workers_limit` (0 means unlimited), `neha_supervisor_queue_depth{priority}`, `neha_supervisor_queue_wait_seconds`, and `neha_supervisor_queue_rejections_total`. The Space's own `GET /metrics` (enabled by `NEHA_METRICS_TOKEN`) reports `neha_space_worker_pressure_evictions_total` for hot-idle Workers it stopped under capacity pressure.

This Compose stack is a SingleOrigin deployment and its one compute pool must
be `default`. The Host and Gateway pool settings (`NEHA_LOCAL_COMPUTE_POOLS`,
`NEHA_COMPUTE_POOL_GATEWAYS`, and `NEHA_GATEWAY_POOL_ONLY`) belong to the
Kubernetes Cluster overlays; see
[Run more than one compute pool](cluster.md#run-more-than-one-compute-pool).

Change `deploy/Caddyfile` if the public host is not the `NEHA_DOMAIN` value; the file uses `{$NEHA_DOMAIN:localhost}`.

On Linux, create the bind-mounted data directory and give it to the Space and worker user:

```bash
mkdir -p data/workspaces data/spaces
sudo chown -R 10001:10001 data
```

The one-shot `init` service repeats the directory and ownership setup before the Space and Supervisor start. It repairs a fresh host where Docker created `data/workspaces` as root, and it is why a first `up` does not need a second one.

Both modes use the unified layout: each working directory lives under `data/spaces/<space_id>/workspaces`, mounted at `/spaces` read-write for the Supervisor. The Supervisor is trusted deployment infrastructure and manages that tree; it resolves and verifies one Computer's working directory, then maps the verified path onto the host path in `NEHA_HOST_DATA_DIR` for Docker. It creates a missing working directory root as UID/GID 10001 and clears or removes working directories for reset and deletion. It never passes another Space's home to a worker. It runs as root only because the Docker socket and working directory management need that authority.

On macOS, do not create `deploy/data`; `NEHA_HOST_DATA_DIR` is ignored by the override. The Docker engine runs in a Linux VM, and a bind mount from the Mac reaches it through VirtioFS, where file ownership does not map to UID 10001 and file locking degrades on large trees. The override file moves the mutable Space and working directory trees to named volumes on the VM's native filesystem (PostgreSQL already uses the `postgres_data` named volume):

| Volume | Container path | Holds |
| --- | --- | --- |
| `neha-space-data` | `/data` | local blobs, logs, config, and file keys |
| `neha-workspaces` | `/workspaces` | single-Space Computer Workspaces |
| `neha-spaces` | `/spaces` | every hosted Space's Workspaces |

`init` creates those roots and gives them to UID 10001 once. Compose creates the volumes on the first `up`; they survive `docker compose down`.

The Supervisor checks for the named-volume mode at start: it asks Docker for its API version through `GET /version` and refuses to run below 1.45 (Docker Engine 26.0), where `VolumeOptions.Subpath` does not exist. In that mode it mounts only one Computer's verified subpath into a worker, never a shared volume root, so workers stay isolated across Computers and Spaces.

The Space container mounts only its own data tree at `/data` (a host directory on Linux, the `neha-space-data` volume on macOS); Worker mode does not read or write the working directory paths under it. The Supervisor owns those paths. During a rolling upgrade, a batch delete without `keep_data` removes containers and preserves working directory data; only `keep_data=false` purges it.

## Start the stack

On Linux:

```bash
docker compose pull
docker compose up -d
docker compose logs -f space
```

The default Compose stack is single-Space Unified. The Space prints a one-time setup link when it has no Account yet.

On Apple Silicon macOS:

```bash
docker compose -f compose.yml -f compose.macos.yml pull
docker compose -f compose.yml -f compose.macos.yml up -d
docker compose -f compose.yml -f compose.macos.yml logs -f space
```

Both commands run in `deploy/`; the second one reads `compose.yml` for the image, network, and TLS settings and layers the volume overrides on top. A source-built stack adds `compose.dev.yml` before `compose.macos.yml`. Verify the merged configuration before the first start:

```bash
docker compose -f compose.yml -f compose.macos.yml config
```

From the repository root the same pair is `docker compose -f deploy/compose.yml -f deploy/compose.macos.yml ...`. `compose.macos.yml` alone is never a valid stack: it omits the base services and the `init` image, so it fails `config` and `up`.


```text
Setup: https://neha.example.com/setup#<secret>
Open in a browser: https://neha.example.com
```

Open it, create the Space Owner account with email, display name, and password, and connect a Provider. Setup creates the default Space in the same step. A Provider is needed before a Bot can answer. [Quick start](quickstart.md) covers the first Chat.

For multi-Space, set `NEHA_MULTI_SPACE=1` and `NEHA_CADDYFILE=./Caddyfile.multi` in `.env`, and provide the wildcard DNS record and certificate. The multi-Space root keeps the Operator-token setup flow.

If the Space has a User already, the log prints the sign-in address instead. The first start can take a few seconds while PostgreSQL initializes its schema and the browser client is prepared.

Check the public origin and deployment state:

```bash
docker compose exec space neha deployment doctor --json
```

Pass `--public-url https://neha.example.com` to verify DNS, TLS, reverse-proxy
forwarding, and `/api/*` routing end to end. Before initial Owner setup
completes, `doctor` reports `phase: "awaiting_setup"` with `healthy: true`, and
Space `/api/*` routes return `503` with `{"error": "setup_required"}`. That
response is expected rather than a proxy or load-balancer fault.

Retrieve the active one-time Setup URL without scraping container logs:

```bash
docker compose exec space neha deployment setup-url
```

The setup token stays valid across container restarts until it expires or setup
completes; pass `--rotate` only when you want to invalidate the previous link
and issue a fresh one. After creating the Owner account in the browser, run
`neha deployment doctor --json --public-url https://neha.example.com` again to
confirm `phase: "ready"`.

## Behind an existing reverse proxy or load balancer

When another Caddy, Nginx, or upstream load balancer already owns ports 80 and
443 on the host, layer `deploy/compose.external-proxy.yml` instead of editing
`deploy/compose.yml`:

1. Inspect the host read-only first (ports 80 and 443, existing proxy sites,
   free disk space, and running services) and leave unrelated services
   untouched.
2. In `deploy/.env`, set `NEHA_DOMAIN`, `NEHA_HOST_DATA_DIR`,
   `NEHA_SUPERVISOR_TOKEN`, `NEHA_POSTGRES_PASSWORD`, and
   `NEHA_TRUSTED_PROXIES` (for example the Docker host bridge gateway CIDR such
   as `172.16.0.0/12`, or the exact reverse-proxy IP). Optionally set
   `NEHA_LISTEN_PORT` if `7337` is already in use.
3. Optionally pre-pull the Worker image so the first Hosted Computer wakes
   without waiting for a cold download:

   ```bash
   docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}"
   ```

4. Start the stack without the bundled Caddy service:

   ```bash
   docker compose -f compose.yml -f compose.external-proxy.yml pull
   docker compose -f compose.yml -f compose.external-proxy.yml up -d
   ```

5. Point your existing host proxy at `127.0.0.1:${NEHA_LISTEN_PORT:-7337}` and
   forward the original `Host`, `X-Forwarded-For`, and
   `X-Forwarded-Proto: https` headers (including WebSocket upgrades). If TLS
   terminates at an upstream load balancer and reaches the host over HTTP on
   port 80, set `X-Forwarded-Proto: https` explicitly on the host proxy.
6. Verify local and public routing, then hand the Setup URL to the Owner:

   ```bash
   docker compose -f compose.yml -f compose.external-proxy.yml exec space \
     neha deployment doctor --json --public-url https://neha.example.com
   docker compose -f compose.yml -f compose.external-proxy.yml exec space \
     neha deployment setup-url
   ```

7. Stop and wait for the Owner to finish `/setup` in a browser once `doctor`
   reports `phase: "awaiting_setup"` and `next_actions` contains only the human
   setup handoff. After setup completes, run `doctor --json --public-url` again
   to confirm `phase: "ready"`, then verify sign-in, WebSocket connectivity, and
   Hosted Computer wake.

## Hosted Computers

A new Bot starts on its owner's Default Computer, a shared Hosted Computer the Space creates on first use. Creating the Computer records it only: the Space asks the Supervisor to ensure its working directory root and create a Worker the first time work needs it — a Run using the Computer, a Wake, a watched screen, a managed background process, or `NEHA_WORKER_ALWAYS_ON=1`. A Computer that never had work costs no container and no working directory disk.

Send a Message to a Bot and the Model turn starts without a Worker:

1. The Space runs the Model; a purely textual turn never needs the Computer.
2. The first Computer tool records Run demand and the lifecycle manager starts the worker.
3. The worker connects to the Space on its private network.
4. The tool and the rest of the turn run through the worker; the demand lasts until the turn ends.
5. After `NEHA_WORKER_IDLE_SECONDS` (default 600) with no Run demand, watched or controlled screen, managed background process, or Wake hold, the manager stops the worker again. A worker that only silent Watcher checks woke stops after `NEHA_WORKER_WATCHER_IDLE_SECONDS` (default 60) instead; any interactive work gives it the full `NEHA_WORKER_IDLE_SECONDS` window.

A worker that has stopped starts again when the next Computer tool needs it. An Action already sent when the Computer's channel drops is recorded as failed or unknown, as the Computer contract says; a disconnect between two Actions rebinds the channel and the Run continues.

The Space asks the Supervisor to reconcile a worker before every wake. The Supervisor reuses a container whose image and resources match the current configuration, and replaces a stopped one whose image or resources differ in place, on the same working directory, so a rebuilt image or a changed default above reaches an existing Computer without touching its files. A running worker is never replaced under a Bot; it is replaced on a later wake, after the idle stop.

The worker's shell starts in the Bot's own folder under `/workspace`, and the whole Computer working directory is readable and writable, so Bots on one Computer share files. A worker's `/tmp` is temporary and disappears when the container stops.

Resetting a Hosted Computer clears every entry in its working directory and keeps the root. Stop a running Worker before you reset it; the Supervisor rejects a reset while that container is running. The Supervisor accepts the reset with `202` and returns its generation. The Space waits until that generation reports complete. Deleting a Hosted Computer asks the Supervisor to remove both its worker and its working directory.

A worker-backed Hosted Computer has a Screen and a browser of its own; [Screen](screen.md) covers what a Bot does on it and how its User watches and takes control. A Vault entry reaches a Bot's shell and skill scripts on a worker-backed Hosted Computer, and the file tools receive no Vault value.

On this deployment every Hosted Computer is a worker-backed Hosted Computer. The browser client's Settings → Computers list creates one up to the quota, wakes or stops it, and deletes one that holds no Bot. [Computer](computer.md#while-the-machine-is-offline) covers the controls.

The env values above are defaults. An Admin can override the per-User and per-Space quotas in Settings → Computers → Hosted Computers; the effective values govern every creation path. An Admin also reads every Hosted Computer there and can force-stop a worker that must go down. A force stop first ends the Runs working on that Computer (recording them cancelled), releases its screens and reconnect grace, then clears its background processes and stops the Worker, so the stop is not undone by demand. A Worker that reconnects after a Space restart is adopted rather than replaced, and follows the same idle stop.

## Container MCP servers over internal TLS

Space runs no `stdio` MCP servers in any deployment, including a containerized Hosted Space. A process started beside the Space would not be the Worker that runs the Bot, and Space itself no longer keeps a local-process sandbox. Configure every MCP server as `streamable-http`; [MCP](mcp.md#plugin-servers) names the other supported paths for script and machine-local tools.

An MCP endpoint must still be HTTPS, or HTTP on the Space container's own loopback. The standard pattern runs the MCP server in its own container behind a **dedicated TLS proxy with no published ports**, and attaches that proxy only to private Docker networks. Do not add the MCP site to the public Caddy from `compose.yml`: that Caddy publishes ports 80 and 443 on every host interface, and `tls internal` chooses a signing CA — it authenticates no client and does not hide a listener. A site added there is reachable from the internet even though its certificate is private.

This pattern uses two private networks:

| Network | Connects | Purpose |
| --- | --- | --- |
| `mcp-edge` | Space and TLS proxy | The Space resolves the MCP hostname and reaches only the proxy |
| `mcp-internal` | TLS proxy and MCP server | The proxy reaches the MCP server; the Space and Workers cannot |

The proxy publishes no `ports`, so nothing on the host or the internet listens for it. Keep the local override and its Caddyfile outside version control (`deploy/compose.mcp.yml`, `deploy/Caddyfile.mcp`, and `deploy/ca-bundle.pem` are local deployment files) so an upgrade of `deploy/` does not overwrite them.

> **Deployment scope.** This private-network pattern works in a **Standalone** deployment, which permits private endpoints. A **multi-Space** deployment sets `allow_private_endpoints = false`: its DNS resolver and destination check reject a private Docker alias such as `mcp.neha.local`, so its MCP servers must be reached at a public HTTPS origin. Only the Space's own public entry belongs on the public Caddy.

Layer an override file after the stack file (and after `compose.macos.yml` on macOS):

```yaml
# deploy/compose.mcp.yml
services:
  mcp-files:
    image: example/mcp-files:1.2
    restart: unless-stopped
    networks:
      - mcp-internal
      - mcp-egress

  mcp-proxy:
    image: caddy:2.10-alpine
    restart: unless-stopped
    # No `ports`: nothing outside the private networks can reach this proxy.
    volumes:
      - ./Caddyfile.mcp:/etc/caddy/Caddyfile:ro
      - mcp_proxy_data:/data
      - mcp_proxy_config:/config
    networks:
      mcp-edge:
        aliases:
          - mcp.neha.local
      mcp-internal:

  space:
    environment:
      # The Space trusts the MCP proxy's local root CA through this bundle.
      SSL_CERT_FILE: /etc/neha/ca-bundle.pem
    volumes:
      - ./ca-bundle.pem:/etc/neha/ca-bundle.pem:ro
    networks:
      - mcp-edge

networks:
  mcp-edge:
    name: neha-mcp-edge
    internal: true
  mcp-internal:
    name: neha-mcp-internal
    internal: true
  # A dedicated outbound network for the MCP server, if it needs the
  # internet. No Worker, the Space, or Caddy joins it.
  mcp-egress:
    name: neha-mcp-egress

volumes:
  mcp_proxy_data:
  mcp_proxy_config:
```

The commands below run from `deploy/` and show the macOS file set; on Linux omit `-f compose.macos.yml`.

The proxy's own Caddyfile contains only the MCP site:

```caddyfile
# deploy/Caddyfile.mcp
mcp.neha.local {
	tls internal
	reverse_proxy mcp-files:8080
}
```

`internal: true` leaves `mcp-edge` and `mcp-internal` without a default route. The TLS proxy has no published port, so only the Space on `mcp-edge` reaches its 443 listener, and only the proxy reaches the MCP server on `mcp-internal`. Workers are on none of these networks.

If the MCP server itself needs the internet, it joins `mcp-egress` (a separate bridge network with outbound NAT) in addition to `mcp-internal`. Do **not** attach it to any network the Workers, the Space, or the public Caddy join: that would put a plaintext MCP backend beside ordinary Workers and bypass the TLS proxy. `mcp-egress` gives the MCP server a route off the host but no ingress; nothing else joins it.

The proxy's root CA is created on its first run inside the `mcp_proxy_data` volume. Start it first, export the root, and build a bundle that keeps the Space image's public roots and adds the proxy's:

```bash
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d mcp-proxy
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml \
  cp mcp-proxy:/data/caddy/pki/authorities/local/root.crt ./mcp-proxy-root.crt

# SSL_CERT_FILE replaces the platform store, so keep the image's public roots.
# Regenerate this bundle after upgrading the Space image.
docker run --rm --entrypoint cat neha-space:dev \
  /etc/ssl/certs/ca-certificates.crt > ./ca-bundle.pem
cat ./mcp-proxy-root.crt >> ./ca-bundle.pem

docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d
```

Verify that the Space's network reaches the proxy, the CA is trusted, and the proxy reaches the MCP server. The check prints the HTTP status: a 2xx, 3xx, or 4xx answer means TLS and routing worked, while a 5xx or no status at all is a failure. The Space image has no HTTP client, so use a throwaway one on `mcp-edge`:

```bash
status=$(docker run --rm --network neha-mcp-edge \
  -v "$PWD/ca-bundle.pem:/etc/neha/ca-bundle.pem:ro" \
  curlimages/curl -s -o /dev/null -w '%{http_code}' \
  --cacert /etc/neha/ca-bundle.pem https://mcp.neha.local/)
echo "MCP proxy HTTP $status"
case "$status" in
  2??|3??|4??) ;;
  5??) echo "the MCP backend failed with HTTP $status" >&2; exit 1 ;;
  *) echo "TLS or connection failure (no HTTP status)" >&2; exit 1 ;;
esac
```

Verify that the proxy has **no external ingress**. Its port bindings must be empty, and only Caddy's 80 and 443 may be published on the host:

```bash
for service in mcp-proxy mcp-files; do
  docker inspect -f '{{.Name}} {{json .HostConfig.PortBindings}}' \
    "$(docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml ps -q "$service")"
done
# both print null or {} — no host port maps to either MCP service

docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml \
  ps --format 'table {{.Service}}\t{{.Ports}}'
# caddy      ... 0.0.0.0:80->80/tcp, 0.0.0.0:443->443/tcp ...
# mcp-proxy  ... 443/tcp          (no host mapping)
# mcp-files  ... 8080/tcp         (no host mapping)

# The MCP backend is only on its two private networks and its egress network.
docker inspect -f '{{json .NetworkSettings.Networks}}' \
  "$(docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml ps -q mcp-files)"
# {"neha-mcp-egress": {...}, "neha-mcp-internal": {...}}

docker network inspect neha-mcp-egress \
  --format '{{range .Containers}}{{.Name}} {{end}}'
# only this deployment's mcp-files container

# A normal Worker cannot resolve or reach the MCP backend directly.
docker run --rm --network neha-workers --entrypoint sh neha-worker:dev \
  -c 'getent hosts mcp-files || echo "not visible from a Worker"'
# not visible from a Worker
```

From another machine, request the MCP hostname at the deployment host's public address, with the address pinned and a known CA bundle supplied, so a DNS failure or a missing trust store is not mistaken for isolation:

```bash
# Replace with the deployment host's public IPv4 address and the CA that signs
# its public certificate (the OS bundle for a public name).
PUBLIC_IP=<deployment-host-public-ip>
curl -sS --max-time 3 \
  --resolve "mcp.neha.local:443:$PUBLIC_IP" \
  --cacert /etc/ssl/certs/ca-certificates.crt \
  -o /dev/null -w '%{http_code}\n' https://mcp.neha.local/
```

The expected result is a Caddy 4xx (often `421`) or a TLS handshake error because the public Caddy has no MCP site; the request must never reach the MCP server. A DNS or generic connection failure at this point is not evidence either way—the authoritative check is the empty `HostConfig.PortBindings` above.

In the Space, configure the MCP server's address as the exact streamable-http URL, such as `https://mcp.neha.local/mcp`. Never disable certificate verification (`NODE_TLS_REJECT_UNAUTHORIZED=0`, `curl -k`, or a Caddy site without TLS) to make a private deployment work: trust the deployment's CA on the machines that use it instead. If you remove the `mcp_proxy_data` volume, the proxy creates a new root; export and trust it again.

### A private or LAN Space entry

The MCP proxy above is separate from the Space's own public entry. If that entry itself uses Caddy's internal CA for a private or LAN name, give the Space site `tls internal` on the **public** Caddy and use the same host in `NEHA_DOMAIN`:

```caddyfile
neha.local {
	tls internal
	encode zstd gzip
	reverse_proxy space:7337
}
```

That Caddy's root CA is created inside the `caddy_data` volume. Export it and trust it on every client that opens the Space over `https://neha.local`:

```bash
docker compose -f compose.yml cp \
  caddy:/data/caddy/pki/authorities/local/root.crt ./caddy-root.crt

# macOS
sudo security add-trusted-cert -d -r trustRoot \
  -k /Library/Keychains/System.keychain ./caddy-root.crt

# Debian or Ubuntu
sudo cp ./caddy-root.crt /usr/local/share/ca-certificates/neha-caddy-local.crt
sudo update-ca-certificates

# Fedora or RHEL
sudo cp ./caddy-root.crt /etc/pki/ca-trust/source/anchors/neha-caddy-local.crt
sudo update-ca-trust
```

The Space's public entry is intentionally published on ports 80 and 443; clients trust its CA through the OS store. The MCP proxy's CA is separate and is trusted only inside the Space container. In a multi-Space deployment the Space must not use a private MCP alias at all; see the deployment-scope note above.

## Run a Local Computer beside the containers

The same machine that runs the container stack can also join its Space as the Owner's Local Computer. The Space and its Workers never mount a host work directory: the Local Computer is a separate `neha computer` process that connects out through the Pairing code flow and the Computer Channel. Worker-backed Hosted Computers and the Local Computer then run side by side.

Use the CLI from the same release as the Space, then pair:

```bash
# Public HTTPS deployment
neha computer pair --space https://neha.example.com

# Local or LAN deployment using Caddy's internal CA
neha computer pair --space https://neha.local --pairing-code
```

`--pairing-code` forces the Pairing code flow for a loopback or local name. A containerized Space sees the request arrive through Caddy and the Docker bridge, never from the host's loopback address, so the Local ticket flow answers `403`.

Sign in to the Space as the Owner and open **Settings → Computers** (if the page offers **My computers** and **Hosted Computers**, choose **My computers**). Choose **Add your own computer** (or **+** on a wide screen), then **Pair via command line**. Enter the code the CLI prints and choose **Add computer**. Use **Choose a Bot** in the Computer's details to grant access. A Local Computer belongs to the User who paired it; other members, including Admins, cannot list, wake, or schedule it.

Start the channel in the foreground, or under your process supervisor:

```bash
neha computer run
```

Without `--space`, `neha computer run` serves every saved pairing; with `--space <url>` it serves only that one. In the Space, choose a Bot's Computer when the Bot needs this machine's files, GPU, screen, or Mac applications; keep untrusted work on Worker-backed Hosted Computers. Moving a Bot keeps its record and its Computer choice changes, but its working files do not migrate: the old Computer keeps them, and the new one gives the Bot a fresh directory in its own working directory ([Computer](../specs/computer/README.md)).

Three practical notes:

- macOS asks for Accessibility and Screen Recording permission the first time a Local Computer drives applications or its screen. Approve both in System Settings → Privacy & Security.
- If the router does not loop a public name back to this machine, add the name to the host's `/etc/hosts` pointing at `127.0.0.1` before pairing. The browser on another device still needs the public DNS record.
- The Local Computer's shell runs natively as the machine's user under its execution policy. It is not a container, and the Space can see the host only through that outbound channel.

## Use your own tools image

Keep `NEHA_WORKER_BIN_IMAGE` unset for the all-in-one Worker. To supply the
tools independently, set `NEHA_WORKER_IMAGE` to your tools image and set
`NEHA_WORKER_BIN_IMAGE` to a trusted `ghcr.io/suraciii/neha-worker-bin` from
the same release as the Space. Pin its digest: this image supplies the program
that installs network rules before dropping privileges. Recreate the Supervisor
and Space, then replace existing Workers as they drain.

The Supervisor installs the static Worker, its `neha` link, `tini`, and `nft`
into a Docker volume named `neha-worker-bin-<digest>`. Workers mount it read-only
at `/opt/neha/bin`. The tools image must support UID/GID 10001, include a shell
and trusted CA roots, and provide the programs your Bots need. It does not
need a Neha entrypoint. A Worker reports which display, browser and office
tools it found. Archive, restore and reset use the trusted binary image, not
the tools image.

**Before upgrading**, check for Spaces requesting a different Worker image.
Both Supervisors now accept only `NEHA_WORKER_IMAGE` by default. To authorize
additional images, set `NEHA_WORKER_IMAGE_ALLOWLIST` on the Supervisor to
comma-separated image prefixes, for example `registry.example.com/team/`.
Matching stops at a repository, tag, or digest boundary; use a trailing slash
to authorize a namespace. Image references with empty path segments or `.`/`..`
segments are refused. Do not grant a prefix that other tenants can publish
under: these images supply the programs Bots run. A prefix without a slash only
matches local names without a slash. The allowlist never selects the binary
image.

## Worker egress

`NEHA_WORKER_EGRESS` chooses how a worker reaches the network:

| Value | What a worker can reach |
| --- | --- |
| `auto` | The Space, Docker's DNS, and the public internet. Link-local and cloud metadata addresses, the host gateway, and the RFC 1918, CGNAT, and ULA ranges are refused. This is the default. |
| `restricted` | Only the Space and other containers on the internal network. No internet. |
| `open` | The unfiltered Docker bridge route: the Space, the internet, the host, its LAN, and cloud metadata. Use it only when a worker must reach the LAN; the Supervisor logs a warning at start. |

In `auto`, the Supervisor starts the worker as root with only the capabilities its guard needs (`NET_ADMIN`, `SETUID`, `SETGID`, and `SETPCAP`), and the worker's first step is an nftables `OUTPUT` policy inside its own network namespace: loopback, established flows, Docker's embedded DNS at `127.0.0.11:53`, and the Space's resolved address stay reachable, while `169.254.0.0/16`, `fd00:ec2::254/128`, `fe80::/10`, the container's default gateway, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, and `fc00::/7` are dropped. The set mirrors the Cluster NetworkPolicies. The nft step is bounded, so a hung `nft` is killed and the container exits. The worker then drops to UID 10001 with an empty capability set before the daemon starts. The guard fails closed: if it cannot resolve the Space, install the rules, or drop privileges, the container exits, the Supervisor removes it and reports the failed start, and no unguarded worker serves. The `auto` set covers ordinary Bots; it is not a substitute for a VM or gVisor boundary between mutually hostile users.

In single-image mode the Supervisor requires `org.neha.egress-guard=1` for `auto`: an older Worker would ignore the guard request. With injection the Supervisor does not trust a label on the tools image. The Worker runs the bundled `nft` by absolute path from the read-only mount, never from the image's `PATH`. A missing or writable bundle stops startup.

Changing the mode does not move an existing worker. Remove the `neha-worker-*` container for that Computer and let the lifecycle manager create it again, or recreate the stack.

## Data and backups

Every durable part of a Linux deployment is PostgreSQL (`postgres_data` volume) plus `deploy/data`:

```text
data/
  secrets/            the master key (when no KEK is configured)
  blobs/              local File bytes, when the Space uses local storage
  workspaces/<computer-id>/<bot-folder>/   each Bot's files
  spaces/<space-id>/workspaces/<computer-id>/   a multi-Space deployment's Bot files
```

Workers are not Compose services, so `docker compose stop` does **not** stop them. Stop the Space and Supervisor first (so the lifecycle manager cannot wake or create a Worker), then stop every Worker, and take a consistent PostgreSQL dump alongside the data directory copy:

```bash
docker compose stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker stop
docker compose exec -T postgres pg_dump -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -Fc "${NEHA_POSTGRES_DB:-neha}" > /safe/neha-db.dump
sudo tar -C data -czf /safe/neha-data.tgz .
docker compose start supervisor space
```

The Worker filter covers every Worker on this Docker host. If one host serves more than one deployment, filter by the `neha.space_id` labels of the Spaces this deployment owns instead.

Restore into an empty data directory and fresh PostgreSQL database, never over the existing one. Stop the stack and every Worker, move the current directory aside, unpack into a fresh directory, restore ownership to UID 10001, restore the database dump, and start again:

```bash
docker compose stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker rm -f
mv data data.before-restore
mkdir -p data/workspaces data/spaces
sudo tar -C data -xzf /safe/neha-data.tgz
sudo chown -R 10001:10001 data
docker compose up -d --wait postgres
docker compose exec -T postgres psql -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d postgres \
  -c "DROP DATABASE IF EXISTS \"${NEHA_POSTGRES_DB:-neha}\";" \
  -c "CREATE DATABASE \"${NEHA_POSTGRES_DB:-neha}\" OWNER \"${NEHA_POSTGRES_OWNER_USER:-neha_owner}\";"
docker compose exec -T postgres pg_restore --no-owner -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" \
  -d "${NEHA_POSTGRES_DB:-neha}" < /safe/neha-db.dump
docker compose up -d
```

Keep `data.before-restore` until the restored Space answers `healthz`, then remove it. A Worker is recreated on its next wake; deleting the old Workers makes that replacement immediate and drops their old sealed tokens.

Use `neha deployment backup` and `neha deployment restore` for a deployment-wide backup; they verify every digest and end old credentials. A manual directory copy keeps the sealed Worker tokens, so an existing Worker keeps its token. The deployment restore clears those tokens, so delete the old Workers and let the Supervisor recreate them.

On macOS the non-database data lives in the named volumes while the database lives in the `postgres_data` volume. Stop the Space and Supervisor and every Worker, dump PostgreSQL, and archive each volume from a throwaway container:

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker stop
docker compose -f compose.yml -f compose.macos.yml exec -T postgres \
  pg_dump -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -Fc "${NEHA_POSTGRES_DB:-neha}" > "$PWD/neha-db.dump"
for volume in neha-space-data neha-workspaces neha-spaces; do
  docker run --rm -v "$volume":/src -v "$PWD":/backup alpine \
    tar -C /src -czf "/backup/$volume.tgz" .
done
docker compose -f compose.yml -f compose.macos.yml start supervisor space
```

Restore into **empty new volumes** and a fresh PostgreSQL database, not over the old ones. Stop and remove the stack and every Worker, remove the three old volumes after confirming both the dump and the archives, recreate them empty, unpack each archive, restore the database dump, and start the stack again. `init` repairs the root ownership before the Space starts:

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker rm -f
docker compose -f compose.yml -f compose.macos.yml down
docker volume rm neha-space-data neha-workspaces neha-spaces
docker volume create neha-space-data
docker volume create neha-workspaces
docker volume create neha-spaces
docker run --rm -v neha-space-data:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-space-data.tgz
docker run --rm -v neha-workspaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-workspaces.tgz
docker run --rm -v neha-spaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-spaces.tgz
docker compose -f compose.yml -f compose.macos.yml up -d --wait postgres
docker compose -f compose.yml -f compose.macos.yml exec -T postgres psql -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d postgres \
  -c "DROP DATABASE IF EXISTS \"${NEHA_POSTGRES_DB:-neha}\";" \
  -c "CREATE DATABASE \"${NEHA_POSTGRES_DB:-neha}\" OWNER \"${NEHA_POSTGRES_OWNER_USER:-neha_owner}\";"
docker compose -f compose.yml -f compose.macos.yml exec -T postgres pg_restore --no-owner \
  -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d "${NEHA_POSTGRES_DB:-neha}" < "$PWD/neha-db.dump"
docker compose -f compose.yml -f compose.macos.yml up -d
```

Do not `docker volume rm` or drop the database before both the PostgreSQL dump and the volume archives exist elsewhere; together they hold the only copy of the Space record, Vault values, local blobs, and Workspaces.

Back up the Caddy volumes too if you want to keep certificates across a rebuild:

```bash
docker compose -f compose.yml -f compose.macos.yml stop caddy
docker run --rm -v neha_caddy_data:/data -v "$PWD":/backup alpine \
  tar -C /data -czf /backup/caddy-data.tgz .
docker compose -f compose.yml -f compose.macos.yml start caddy
```

The volume names above are the explicit `name:` values in `compose.macos.yml`, not Compose's project-prefixed names.

## Upgrade

Pull the release the deployment should run, then recreate the services:

```bash
cd deploy
docker compose pull
(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}")
docker compose up -d
```

With the default Standalone PostgreSQL setup (`NEHA_DEPLOYMENT_MODE=standalone`,
`NEHA_PG_INIT_DATABASE_URL`, and `NEHA_PG_RUNTIME_ROLE` configured), the new
Space container upgrades and contracts the database schema automatically on
startup across multiple schema versions (waiting briefly for the previous
container's heartbeat to expire if needed). If you leave
`NEHA_PG_INIT_DATABASE_URL` empty to manage migrations out of band, stop the
Space container and run `neha deployment migrate-schema --offline` with the owner
connection and `NEHA_PG_RUNTIME_ROLE` before starting the new image.

`docker compose pull` fetches the Space, Supervisor, and Caddy images but not
`neha-worker`, which is not a Compose service. Pull the Worker image explicitly
as above so an upgrade does not depend on the Supervisor's on-demand pull, and
remove the old Workers described under [Every upgrade](#every-upgrade)
so the next wake starts from the new image.

Containers never update themselves. Do not run Watchtower or another automatic
updater against `:latest` in production:

- Watchtower replaces the Space without stopping the stack for `pg_dump` or `neha deployment backup`.
- Watchtower does not see `neha-worker`, which is not a Compose service, so the Worker can stay on an older image.
- If the new Space migrates the database, changing the image tag back does not revert the schema; restore the backup instead.

For Kubernetes, pin every image in the Kustomize overlays to an immutable
Release tag such as `2026.12.3`; the shipped overlays use `:dev` placeholders.
Follow [Expand-and-contract schema rollouts](cluster.md#expand-and-contract-schema-rollouts)
and [Roll out a release](cluster.md#roll-out-a-release): run the expand Job,
roll out the new Pods, then run the contract Job. After contract completes,
changing the image tag back does not restore the old schema; restore the
backup instead.

Set `NEHA_IMAGE_TAG` before pulling when the deployment follows a channel
(`latest` or `nightly`) or when it must stay on one exact version. A stack on
`latest` follows Release; a stack on `nightly` follows daily builds from `main`
on `linux/amd64`. Pin an exact Release version for production.

For a source-built stack, rebuild with the dev override instead. From the
repository root:

```bash
REGISTRY= TAG=dev PLATFORMS="linux/$(uname -m)" \
  docker buildx bake -f deploy/docker-bake.hcl --load
cd deploy
docker compose -f compose.yml -f compose.dev.yml up -d
```

`docker compose -f compose.yml -f compose.dev.yml build space supervisor`
rebuilds only the two fixed services; build the worker target with
`docker build` separately. `up` alone does not rebuild an image from a changed
Dockerfile.

On macOS, run every `docker compose` command in this section as the full pair `docker compose -f compose.yml -f compose.macos.yml ...`, or the triple with `compose.dev.yml` for a source-built stack. `compose.macos.yml` alone is not a stack: it has no `init` image and omits the base services, so a command that names only that file fails during `config` and `up`.

### A stack created before the fixed proxy address

This release changes the internal network and the proxy's address. Migrate before the first `up`: a running worker holds the old network, and a stopped old worker must not be left to start against it.

```bash
# 1. Stop the Compose services. Host data and named Caddy volumes are kept.
docker compose down
# 2. Remove this deployment's workers, including stopped ones.
docker ps -aq --filter label=neha.worker=1 --filter name=neha-worker- | xargs -r docker rm -f
# 3. Remove the network the old workers held.
docker network rm neha-internal
# 4. Start the new stack.
docker compose up -d
```

If Compose reports that `neha-internal` is still in use, list the containers on it (`docker ps -a --filter network=neha-internal`) and remove the remaining `neha-worker-*` container before repeating the network removal. If `172.28.0.0/24` collides with a network on your Docker host, change the subnet and Caddy's address in `compose.yml` before the first start; keep Caddy's address outside the `ip_range`.

### Every upgrade

```bash
docker compose up -d --force-recreate space supervisor caddy
```

Workers are not Compose services, so `up` does not replace them. Remove the workers that still use the old image; the lifecycle manager creates new ones from the new image for Computers that need them:

```bash
docker ps -aq --filter label=neha.worker=1 --filter name=neha-worker- | xargs -r docker rm -f
```

A Worker image should run the same release as the Space and Supervisor; do not rely on cross-version negotiation. Local Computer daemons use the supported compatibility window instead ([Computers](computer.md#pair-the-machine)). A worker that is still running keeps its old container even when it is idle; remove it so the next start uses the new image, and pull the new image if the stack relies on an earlier pull.

Back up the data directory before an upgrade. The schema migration runs when the Space starts; [Upgrade a Space](upgrading.md) covers the version check and rollback expectations.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The setup or invitation link does not open | DNS points at the host, ports 80 and 443 are open, and `docker compose logs caddy` shows a certificate. On macOS, check that Docker Desktop or OrbStack publishes ports 80 and 443 on the Mac. |
| The deployment exits at start | `data` must be writable by UID 10001; check its ownership (or the `init` service output for the named volumes). A `space.start.failed` line names the failing phase and the private report under `data/logs`; [Diagnostics](diagnostics.md) covers the report. |
| The Supervisor exits at start | In named-volume mode it needs Docker API 1.45 or newer (Engine 26.0); the log names the version it read. In bind mode it exits when `NEHA_HOST_DATA_DIR` is unset or relative. |
| A Hosted Computer stays offline | `docker compose logs supervisor` shows the Docker API error. A missing worker image, an unavailable Docker socket, an old Docker API, or a working directory path that leaves `/workspaces` or `/spaces` appears there. A wrong `NEHA_HOST_DATA_DIR` lets Docker create the missing host directory, so look for worker permission errors and check that the value is the absolute `deploy/data` path. |
| A worker starts and immediately exits | `docker compose logs <worker container>`. The log names a failed `auto` egress guard (`nft`, Space DNS, or privilege drop) or the Space URL and public `Host` value the Supervisor injected. |
| The Supervisor answers `502` and names a missing egress-guard label | The `NEHA_WORKER_IMAGE` is older than the Supervisor. Rebuild or pull the Worker image from the same version as the Space and Supervisor; `auto` refuses an image without `org.neha.egress-guard=1`. |
| macOS permission or volume-mount errors on `/data` | The bind-mounted `deploy/data` was used instead of the named volumes. Start with both `-f compose.yml -f compose.macos.yml` and confirm the merged `config` shows a volume for `/data`. |
| An MCP server URL is refused or TLS fails | The URL must be `https://` and the Space must trust the CA in `SSL_CERT_FILE`; check the bundle contains the public roots and Caddy's root, and that Caddy's internal network alias resolves. |
| `neha computer pair` answers 403 on a local name | Use `--pairing-code`: the containerized Space cannot accept the Local ticket flow through Caddy. |
| A Bot cannot install a system package | The worker root filesystem is read-only. The working directory is writable; the operating system is not. |
| A Bot needs internet but `restricted` is set | Use `auto` (the default), which reaches the internet but refuses the LAN and metadata addresses. Use `open` only if the Bot must reach the LAN. |

The Space, Supervisor, and worker logs are the primary evidence. All three are ordinary Docker logs.

## Clean up orphan workers

The Supervisor creates containers named `neha-worker-<computer-id>` and does not delete them when the record is lost. If you delete or replace `data` without removing workers, list and remove the leftovers:

```bash
docker ps -a --filter label=neha.worker=1 --format '{{.Names}}'
docker rm -f <name>
```

The lifecycle manager can then create a fresh worker for each recorded Computer.

## Security limits

- The Supervisor controls the host's Docker daemon and manages the working directory trees. Anyone who can reach its token can create containers with host authority. Keep the token in `.env`, keep the Supervisor on the internal network, and do not publish port 8787.
- The named-volume mode mounts only one Computer's verified subpath into a Worker; the Supervisor refuses a Docker API below 1.45 rather than mount a volume root. The shared volume still holds every Computer's files, so back it up and restrict access to the Docker socket accordingly.
- Workers share the host kernel. The Worker is the isolation boundary this release provides; a stronger per-Computer boundary such as a VM or gVisor is not part of this release.
- The public origin is Caddy's; do not publish the Space's port 7337.
- Bots on one Computer share its working directory and are not isolated from each other.
- A Local Computer paired to the Space belongs to its Owner and is invisible to other members, including Admins; the Space and its Workers never mount a host work directory, and the Local Computer reaches the Space only through its outbound channel.
- Caddy's internal root CA is a deployment credential: keep the `caddy_data` volume private, and distribute only the root certificate to clients, never its private key.

## What this deployment does not do

- Removing the last Bot from a Hosted Computer does not remove its worker or working directory root while another Bot uses them; deleting the Computer asks the Supervisor to remove both after its Bots move off.
- A Vault entry reaches a Bot's shell and skill scripts on a worker-backed Hosted Computer; the file tools receive no Vault value. The Computer's User can watch and take control of its screen ([screen](screen.md)).
- Worker egress in `auto` mode is a fixed allow/drop set, not a configurable per-destination policy; `open` does no filtering. Neither replaces a VM or gVisor boundary between mutually hostile users.
- Kubernetes and multi-host scheduling are out of scope. Pairing a Local Computer on another machine uses the CLI flow in [Computer](computer.md); this guide covers the same-machine case.
