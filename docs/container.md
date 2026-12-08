# Run a Space in containers

This guide deploys a **Hosted Space** with Docker Compose on one Linux host or one Apple Silicon Mac. Users reach it through Caddy on a public HTTPS domain; the Space and its Hosted Computers run in containers that publish no port.

A **Local Space** is different: the desktop app starts it on your computer and it keeps its Hosted Computers in its own process. Use this guide when you want a server that other people reach over the network.

The same `compose.yml` runs the stack on `linux/amd64` and `linux/arm64`; on macOS, add `deploy/compose.macos.yml` so the mutable data lives on named volumes in the Docker VM instead of a VirtioFS bind mount.

## What runs

| Service | What it does | Reachable from |
| --- | --- | --- |
| Init | Creates and owns the data, workspace, and Space directories once; exits | Nothing |
| Caddy | TLS and the public origin | The internet on ports 80 and 443 |
| Space | The record, API, browser client, Bot loop, notifications, worker lifecycle | Caddy and workers on private Docker networks |
| Supervisor | Manages Workspaces and creates, starts, stops, and removes worker containers through the Docker API | The Space on a private network; it publishes no port |
| Computer worker | One Hosted Computer's files, tools, and shell; connects out to the Space | No network listener |

The Space creates one worker container per Hosted Computer. A Computer's Bots share its worker and its Workspace, each in a directory of its own. The worker mounts only that Computer's Workspace root at `/workspace`.

The Space trusts the `caddy` service as its TLS proxy (`NEHA_TRUSTED_PROXIES=caddy` in `compose.yml`), so sign-in limits count each client's forwarded address. Caddy shares only the internal network with the Space and has a fixed address there, outside the dynamic range; a proxy container recreated on its own does not leave the Space naming a stale address. Restart the Space if you replace the proxy outside this stack.

## Requirements

- A Linux host (`amd64` or `arm64`) with Docker Engine and the Compose plugin, or an Apple Silicon Mac with OrbStack, Docker Desktop, or Colima. The macOS stack needs Compose 2.24.4 or newer for the `volumes: !override` merge in `deploy/compose.macos.yml`.
- A DNS name whose A or AAAA record points at the host. A multi-Space deployment
  also needs a wildcard `*.<domain>` record and a wildcard certificate.
- Ports 80 and 443 reachable from the internet for Caddy's certificate and traffic.
- Enough disk for the data directory. On Linux, SQLite and the Workspaces stay on the host filesystem; do not put them on NFS, SMB, or another network filesystem. On macOS they live in Docker named volumes inside the Linux VM.

## Build the images

From the repository root:

```bash
docker build -f deploy/space.Dockerfile -t neha-space:dev .
docker build -f deploy/worker.Dockerfile -t neha-worker:dev .
docker build -f deploy/supervisor/Dockerfile -t neha-supervisor:dev deploy/supervisor
```

The Space and worker images run as UID 10001. The build needs network access for the Rust and browser dependencies. The first build takes several minutes; later builds reuse the layer cache.

Both Dockerfiles build natively on `linux/amd64` and `linux/arm64`. `docker build` on an Apple Silicon Mac produces an arm64 image; publish a multi-architecture manifest with `docker buildx build --platform linux/amd64,linux/arm64` when one registry tag must serve both. The worker's `uv` download selects its architecture from BuildKit's `TARGETARCH`, falling back to `dpkg --print-architecture` when BuildKit does not set it, and refuses any architecture other than `amd64` or `arm64`.

The tags are local names. A release can publish the same images under registry names and change `NEHA_WORKER_IMAGE` and the `build:` entries in `deploy/compose.yml`; this guide uses local images.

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
| `NEHA_HOST_DATA_DIR` | The absolute path to `deploy/data` on the Docker host, such as `/srv/neha/data`; required for Linux bind mounts, not used by the macOS named-volume stack |
| `NEHA_SUPERVISOR_TOKEN` | A long random secret shared by the Space and Supervisor |
| `NEHA_WORKER_IMAGE` | The worker image tag you built, `neha-worker:dev` for a local build |
| `NEHA_DESKTOPS_PER_USER` | Default Hosted Computers per User, `3`; an Admin may override it |
| `NEHA_DESKTOPS_PER_SPACE` | Default Hosted Computers per Space, `10`; an Admin may override it |
| `NEHA_SINGLE_ORIGIN` | `1` when the bare `NEHA_DOMAIN` serves a single Space; `0` for a multi-Space subdomain deployment |
| `NEHA_WORKER_CPUS` | vCPUs per Worker; `2.0` by default, sized for the Screen a Worker runs |
| `NEHA_WORKER_MEMORY` | Memory per worker; `2g` by default |
| `NEHA_WORKER_PIDS` | Processes and threads per worker; `2048` by default, because Chromium alone holds about a hundred threads and the cgroup `pids` counter counts threads |
| `NEHA_WORKER_SHM_SIZE` | `/dev/shm` per worker; `256m` by default |
| `NEHA_WORKER_ALWAYS_ON` | `0` to wake a worker when it has work; `1` to keep every worker running |
| `NEHA_WORKER_IDLE_SECONDS` | How long a worker with no work stays running; the default is 600 seconds |
| `NEHA_WORKER_EGRESS` | `auto`, `restricted`, or `open`; [Worker egress](#worker-egress) explains the tradeoff |
| `NEHA_LOG` | The JSON diagnostics level; `info` by default, `debug` for more detail |
| `NEHA_LOG_FORMAT` | `json` by default; `text` for a person reading the container output |
| `NEHA_ENV` | The `deployment_environment` value on each line; `production` by default |
| `NEHA_METRICS_TOKEN` | A 32+ character token that enables `GET /metrics`; empty keeps it closed |

`NEHA_DESKTOPS_PER_USER` and `NEHA_DESKTOPS_PER_SPACE` set the deployment defaults; an Admin may override both in Settings → Space → Space Computers. `NEHA_WORKER_IMAGE` is the image the Space asks the Supervisor to run.

Change `deploy/Caddyfile` if the public host is not the `NEHA_DOMAIN` value; the file uses `{$NEHA_DOMAIN:localhost}`.

On Linux, create the bind-mounted data directory and give it to the Space and worker user:

```bash
mkdir -p data/workspaces data/spaces
sudo chown -R 10001:10001 data
```

The one-shot `init` service repeats the directory and ownership setup before the Space and Supervisor start. It repairs a fresh host where Docker created `data/workspaces` as root, and it is why a first `up` does not need a second one.

A single-Space deployment mounts only `data/workspaces` at `/workspaces`, read-write. A multi-Space deployment mounts `data/spaces` at `/spaces`, read-write, because each Workspace lives under its Space home. The Supervisor is trusted deployment infrastructure and manages that tree; it resolves and verifies one Computer's Workspace, then maps the verified path onto the host path in `NEHA_HOST_DATA_DIR` for Docker. It creates a missing Workspace root as UID/GID 10001 and clears or removes Workspaces for reset and deletion. It never passes another Space's home to a worker. It runs as root only because the Docker socket and Workspace management need that authority.

On macOS, do not create `deploy/data`; `NEHA_HOST_DATA_DIR` is ignored by the override. The Docker engine runs in a Linux VM, and a bind mount from the Mac reaches it through VirtioFS, where SQLite's WAL locking is unreliable and file ownership does not map to UID 10001. The override file moves the mutable trees to named volumes on the VM's native filesystem:

| Volume | Container path | Holds |
| --- | --- | --- |
| `neha-space-data` | `/data` | the SQLite record, Vault values, blobs, logs, and the Space HomeLock |
| `neha-workspaces` | `/workspaces` | single-Space Computer Workspaces |
| `neha-spaces` | `/spaces` | every hosted Space's Workspaces |

`init` creates those roots and gives them to UID 10001 once. Compose creates the volumes on the first `up`; they survive `docker compose down`.

The Supervisor checks for the named-volume mode at start: it asks Docker for its API version through `GET /version` and refuses to run below 1.45 (Docker Engine 26.0), where `VolumeOptions.Subpath` does not exist. In that mode it mounts only one Computer's verified subpath into a worker, never a shared volume root, so workers stay isolated across Computers and Spaces.

The Space container mounts only its own data tree at `/data` (a host directory on Linux, the `neha-space-data` volume on macOS); Worker mode does not read or write the Workspace paths under it. The Supervisor owns those paths. During a rolling upgrade, a batch delete without `keep_data` removes containers and preserves Workspace data; only `keep_data=false` purges it.

## Start the stack

On Linux:

```bash
docker compose up -d
docker compose logs -f space
```

On Apple Silicon macOS:

```bash
docker compose -f compose.yml -f compose.macos.yml up -d
docker compose -f compose.yml -f compose.macos.yml logs -f space
```

Both commands run in `deploy/`; the second one reads `compose.yml` for the image, network, and TLS settings and layers the volume overrides on top. Verify the merged configuration before the first start:

```bash
docker compose -f compose.yml -f compose.macos.yml config
```

The Space prints its Space invitation link when it has no User yet:

```text
Open in a browser: https://neha.example.com/invite#<secret>
```

Open it, create the Space Owner account, and connect a Provider. A Provider is needed before a Bot can answer. [Quick start](quickstart.md) covers the first Chat.

If the Space has a User already, the log prints the sign-in address instead. The first start can take a few seconds while SQLite and the browser client are prepared.

Check the public origin:

```bash
curl --fail https://neha.example.com/healthz
```

The answer is `ok`. Caddy obtains the certificate on the first request for the domain. Make sure DNS already points at the host and ports 80 and 443 are open.

## Hosted Computers

A new Bot starts on its owner's Default Computer, a shared Hosted Computer the Space creates on first use. The Space records the Computer and then asks the Supervisor to ensure its Workspace root and create a Worker. The Worker stays stopped until the Computer has work or `NEHA_WORKER_ALWAYS_ON=1` is set.

Send a Message to a Bot and the first run wakes the Computer:

1. The Space records the run as queued.
2. The lifecycle manager starts the worker.
3. The worker connects to the Space on its private network.
4. The queued run starts; its shell and file tools run in the worker.
5. After `NEHA_WORKER_IDLE_SECONDS` with no queued, running, or waiting run, the manager stops the worker again.

A worker that has stopped starts again on the next Message. A run already in flight when its Computer goes offline is recorded as failed or unknown, as the Computer contract says.

The Space asks the Supervisor to reconcile a worker before every wake. The Supervisor reuses a container whose image and resources match the current configuration, and replaces a stopped one whose image or resources differ in place, on the same Workspace, so a rebuilt image or a changed default above reaches an existing Computer without touching its files. A running worker is never replaced under a Bot; it is replaced on a later wake, after the idle stop.

The worker's shell starts in the Bot's own directory under `/workspace`, and the whole Computer Workspace is readable and writable, so Bots on one Computer share files. A worker's `/tmp` is temporary and disappears when the container stops.

Resetting a Hosted Computer clears every entry in its Workspace and keeps the root. Stop a running Worker before you reset it; the Supervisor rejects a reset while that container is running. The Supervisor accepts the reset with `202` and returns its generation. The Space waits until that generation reports complete. Deleting a Hosted Computer asks the Supervisor to remove both its worker and its Workspace.

A worker-backed Hosted Computer has a Screen and a browser of its own; [Screen](screen.md) covers what a Bot does on it and how its User watches and takes control. A Worker has no Vault credential yet.

On this deployment every Hosted Computer is a worker-backed Hosted Computer. The browser client's Settings → Personal → Personal Computers list creates one up to the quota, wakes or stops it, and deletes one that holds no Bot. [Computer](computer.md#while-the-machine-is-offline) covers the controls.

The env values above are defaults. An Admin can override the per-User and per-Space quotas in Settings → Space → Space Computers; the effective values govern every creation path. An Admin also reads every Hosted Computer there and can force-stop a worker that must go down; force stop changes no record.

## Container MCP servers over internal TLS

A containerized Hosted Space accepts no `stdio` MCP servers. The Space container has no supported local-process sandbox, and a process started beside the Space would not be the Worker that runs the Bot. Configure every MCP server as `streamable-http`.

An MCP endpoint must still be HTTPS, or HTTP on the Space container's own loopback. The standard pattern runs the MCP server in its own container on the private `internal` network and lets Caddy terminate an internal-TLS HTTPS origin in front of it. Keep the local override and Caddyfile outside version control (`deploy/*.mcp.yml` and `deploy/ca-bundle.pem` are local deployment files) so an upgrade of `deploy/` does not overwrite them.

Layer an override file after the stack file (and after `compose.macos.yml` on macOS):

```yaml
# deploy/compose.mcp.yml
services:
  mcp-files:
    image: example/mcp-files:1.2
    restart: unless-stopped
    networks:
      - internal

  # The Space resolves the MCP site through this network alias. Clients do not
  # need it: they reach the Space at NEHA_DOMAIN.
  caddy:
    networks:
      internal:
        aliases:
          - mcp.neha.local

  space:
    environment:
      # The Space trusts Caddy's local root CA through this bundle. The volume
      # below merges with the macOS named-volume override.
      SSL_CERT_FILE: /etc/neha/ca-bundle.pem
    volumes:
      - ./ca-bundle.pem:/etc/neha/ca-bundle.pem:ro
```

Add the MCP site to the Caddyfile (or point `NEHA_CADDYFILE` at a file that contains both sites):

```caddyfile
{$NEHA_DOMAIN:localhost} {
	encode zstd gzip
	reverse_proxy space:7337
}

mcp.neha.local {
	tls internal
	reverse_proxy mcp-files:8080
}
```

For a private or LAN deployment, give the Space itself an internal certificate too, and use that same host in `NEHA_DOMAIN`:

```caddyfile
neha.local {
	tls internal
	encode zstd gzip
	reverse_proxy space:7337
}
```

`tls internal` makes Caddy sign with its own root CA. The root is created on the first run inside the `caddy_data` volume. After adding the site to the Caddyfile, start Caddy first, export the root, and build a CA bundle that keeps the Space image's public roots and adds Caddy's:

```bash
# Start Caddy first so the root CA exists.
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d caddy
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml \
  cp caddy:/data/caddy/pki/authorities/local/root.crt ./caddy-root.crt

# SSL_CERT_FILE replaces the platform store, so keep the image's public roots.
# Regenerate this bundle after upgrading the Space image.
docker run --rm --entrypoint cat neha-space:dev \
  /etc/ssl/certs/ca-certificates.crt > ./ca-bundle.pem
cat ./caddy-root.crt >> ./ca-bundle.pem

docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d
```

Check the Caddy site, the network alias, and the CA before configuring the plugin (a 4xx HTTP answer is fine; a TLS error is not). The Space image has no HTTP client, so use a throwaway one on the same network:

```bash
docker run --rm --network neha-internal \
  -v "$PWD/ca-bundle.pem:/etc/neha/ca-bundle.pem:ro" \
  curlimages/curl -s -o /dev/null --cacert /etc/neha/ca-bundle.pem \
  https://mcp.neha.local/
```

Trust the same root CA on every client that opens the Space over `https://neha.local`:

```bash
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

In the Space, configure the MCP server's address as the exact streamable-http URL, such as `https://mcp.neha.local/mcp`. Never disable certificate verification (`NODE_TLS_REJECT_UNAUTHORIZED=0`, `curl -k`, or a Caddy site without TLS) to make a private deployment work: trust the deployment's CA on the machines that use it instead. If you remove the `caddy_data` volume, Caddy creates a new root; export and trust it again.

If the database host or another service also lives on the `internal` network, give each one its own Caddy site and its own network alias. `internal` has no route to the internet, so the MCP container still needs the `workers` network (or `NEHA_WORKER_EGRESS=auto`) only if it must reach the internet itself.

## Run a Local Computer beside the containers

The same machine that runs the container stack can also join its Space as the Owner's Local Computer. The Space and Worker containers never mount a host work directory: the Local Computer is a separate `neha computer` process that connects out through the Pairing code flow and the Computer Channel. Worker-backed Hosted Computers and the Local Computer then run side by side.

Use the CLI from the same release as the Space, then pair:

```bash
# Public HTTPS deployment
neha computer pair --space https://neha.example.com

# Local or LAN deployment using Caddy's internal CA
neha computer pair --space https://neha.local --pairing-code
```

`--pairing-code` forces the Pairing code flow for a loopback or local name. A containerized Space sees the request arrive through Caddy and the Docker bridge, never from the host's loopback address, so the Local ticket flow answers `403`.

Approve the code in the browser: sign in to the Space as the Owner, open **Settings → Personal → Personal Computers**, and add the computer with the code the CLI prints. A Local Computer belongs to the User who paired it; other members, including Admins, cannot list, wake, or schedule it.

Start the channel in the foreground, or under your process supervisor:

```bash
neha computer run
```

Without `--space`, `neha computer run` serves every saved pairing. With `--space <url>`, it serves only that one. In the Space, choose a Bot's Computer when the Bot needs this machine's files, GPU, screen, or Mac applications; keep untrusted work on Worker-backed Hosted Computers. Moving a Bot between the Local Computer and a Hosted Computer keeps its record and its files.

Three practical notes:

- macOS asks for Accessibility and Screen Recording permission the first time a Local Computer drives applications or its screen. Approve both in System Settings → Privacy & Security.
- If the router does not loop a public name back to this machine, add the name to the host's `/etc/hosts` pointing at `127.0.0.1` before pairing. The browser on another device still needs the public DNS record.
- The Local Computer's shell runs under the host's write fence with its own Workspace and Grantee roots. It is not a container, and the Space can see the host only through that outbound channel.

## Worker egress

`NEHA_WORKER_EGRESS` chooses the worker's Docker network:

| Value | What a worker can reach |
| --- | --- |
| `auto` | The Space and the internet through the host's normal bridge route. This is the default. |
| `restricted` | Only the Space and other containers on the internal network. No internet. |
| `open` | The same route as `auto`; use it when the operator wants the choice to be explicit. |

`auto` does not filter LAN, the Docker host, or cloud metadata destinations. A deployment that must refuse those destinations needs a stronger network design than this release provides; do not treat `auto` as that firewall. `restricted` gives the Bot no internet but still lets it reach the Space.

Changing the mode does not move an existing worker. Remove the `neha-worker-*` container for that Computer and let the lifecycle manager create it again, or recreate the stack.

## Data and backups

Every durable part of a Linux deployment is under `deploy/data`:

```text
data/
  db/                 the SQLite record, encrypted Vault values, push subscriptions, and sealed Provider, MCP, VAPID, and Worker secrets
  secrets/            the master key
  blobs/              local File bytes, when the Space uses local storage
  workspaces/<computer-id>/<bot-id>/   each Bot's files
  spaces/<space-id>/workspaces/<computer-id>/   a multi-Space deployment's Bot files
```

Stop the stack before copying the directory, or copy it while it is stopped; SQLite must not be copied while it is being written:

```bash
docker compose stop space supervisor
sudo tar -C data -czf /safe/neha-data.tgz .
docker compose start supervisor space
```

Restore by stopping the stack, replacing the contents of `data`, restoring ownership to UID 10001, and starting it again. Use `neha deployment backup` and `neha deployment restore` for a deployment-wide backup; they verify every digest and end old credentials. A manual directory copy keeps the sealed Worker tokens, so an existing worker container keeps its token. The deployment restore clears those tokens, so delete the old worker containers and let the Supervisor recreate them.

On macOS the same data lives in the named volumes. Stop the stack with both files, then archive each volume from a throwaway container:

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
for volume in neha-space-data neha-workspaces neha-spaces; do
  docker run --rm -v "$volume":/src -v "$PWD":/backup alpine \
    tar -C /src -czf "/backup/$volume.tgz" .
done
docker compose -f compose.yml -f compose.macos.yml start supervisor space
```

Restore by stopping the stack, unpacking each archive into its volume, and starting it again. The `init` service runs before the Space and repairs the root ownership:

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
docker run --rm -v neha-space-data:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-space-data.tgz
docker run --rm -v neha-workspaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-workspaces.tgz
docker run --rm -v neha-spaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-spaces.tgz
docker compose -f compose.yml -f compose.macos.yml up -d
```

Back up the Caddy volumes too if you want to keep certificates across a rebuild:

```bash
docker compose -f compose.yml -f compose.macos.yml stop caddy
docker run --rm -v neha_caddy_data:/data -v "$PWD":/backup alpine \
  tar -C /data -czf /backup/caddy-data.tgz .
docker compose -f compose.yml -f compose.macos.yml start caddy
```

The volume names above are the explicit `name:` values in `compose.macos.yml`, not Compose's project-prefixed names.

## Upgrade

Build the new images first:

```bash
docker build -f deploy/space.Dockerfile -t neha-space:dev .
docker build -f deploy/worker.Dockerfile -t neha-worker:dev .
docker build -f deploy/supervisor/Dockerfile -t neha-supervisor:dev deploy/supervisor
cd deploy
# The fixed services use the tags named in compose.yml. `up` alone does not
# rebuild an image from a changed Dockerfile; `build` does.
docker compose build space supervisor
```

On macOS, add `-f compose.macos.yml` to every `docker compose` command in this section and keep the same set of files for `up`, `down`, and `logs`.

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

A worker running an old channel version refuses to serve, so a mixed-version stack does not answer as if it worked. A worker that is still running keeps its old container even when it is idle; remove it so the next start uses the new image.

Back up the data directory before an upgrade. The schema migration runs when the Space starts; [Upgrade a Space](upgrading.md) covers the version check and rollback expectations.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The Space invitation link does not open | DNS points at the host, ports 80 and 443 are open, and `docker compose logs caddy` shows a certificate. On macOS, check that Docker Desktop or OrbStack publishes ports 80 and 443 on the Mac. |
| The Space exits at start | `data` must be writable by UID 10001; check its ownership (or the `init` service output for the named volumes). A `space.start.failed` line names the failing phase and the private report under `data/logs`; [Diagnostics](diagnostics.md) covers the report. |
| The Supervisor exits at start | In named-volume mode it needs Docker API 1.45 or newer (Engine 26.0); the log names the version it read. In bind mode it exits when `NEHA_HOST_DATA_DIR` is unset or relative. |
| A Hosted Computer stays offline | `docker compose logs supervisor` shows the Docker API error. A missing worker image, an unavailable Docker socket, an old Docker API, or a Workspace path that leaves `/workspaces` or `/spaces` appears there. A wrong `NEHA_HOST_DATA_DIR` lets Docker create the missing host directory, so look for worker permission errors and check that the value is the absolute `deploy/data` path. |
| A worker starts and immediately exits | `docker compose logs <worker container>`; check the Space URL and the public `Host` value the Supervisor injected. |
| macOS SQLite lock or `attempt to write a readonly database` errors | The bind-mounted `deploy/data` was used instead of the named volumes. Start with both `-f compose.yml -f compose.macos.yml` and confirm the merged `config` shows a volume for `/data`. |
| An MCP server URL is refused or TLS fails | The URL must be `https://` and the Space must trust the CA in `SSL_CERT_FILE`; check the bundle contains the public roots and Caddy's root, and that Caddy's internal network alias resolves. |
| `neha computer pair` answers 403 on a local name | Use `--pairing-code`: the containerized Space cannot accept the Local ticket flow through Caddy. |
| A Bot cannot install a system package | The worker root filesystem is read-only. The Workspace is writable; the operating system is not. |
| A Bot needs internet but `restricted` is set | Use `auto`, and accept that `auto` has the bridge's LAN and metadata reach. |

The Space, Supervisor, and worker logs are the primary evidence. All three are ordinary Docker logs.

## Clean up orphan workers

The Supervisor creates containers named `neha-worker-<computer-id>` and does not delete them when the record is lost. If you delete or replace `data` without removing workers, list and remove the leftovers:

```bash
docker ps -a --filter label=neha.worker=1 --format '{{.Names}}'
docker rm -f <name>
```

The lifecycle manager can then create a fresh worker for each recorded Computer.

## Security limits

- The Supervisor controls the host's Docker daemon and manages the Workspace trees. Anyone who can reach its token can create containers with host authority. Keep the token in `.env`, keep the Supervisor on the internal network, and do not publish port 8787.
- The named-volume mode mounts only one Computer's verified subpath into a Worker; the Supervisor refuses a Docker API below 1.45 rather than mount a volume root. The shared volume still holds every Computer's files, so back it up and restrict access to the Docker socket accordingly.
- Workers share the host kernel. The worker container is the isolation boundary this release provides; a stronger per-Computer boundary such as a VM or gVisor is not part of this release.
- The public origin is Caddy's; do not publish the Space's port 7337.
- Bots on one Computer share its Workspace and are not isolated from each other.
- A Local Computer paired to the Space belongs to its Owner and is invisible to other members, including Admins; the Space and Worker containers never mount a host work directory, and the Local Computer reaches the Space only through its outbound channel.
- Caddy's internal root CA is a deployment credential: keep the `caddy_data` volume private, and distribute only the root certificate to clients, never its private key.

## What this release does not do

- Removing the last Bot from a Hosted Computer does not remove its worker or Workspace root while another Bot uses them; deleting the Computer asks the Supervisor to remove both after its Bots move off.
- A worker has no Vault credential yet; its User can watch and take control of its screen ([screen](screen.md)).
- Worker egress has no per-destination firewall.
- Kubernetes and multi-host scheduling are out of scope. Pairing a Local Computer on another machine uses the CLI flow in [Computer](computer.md); this guide covers the same-machine case.
