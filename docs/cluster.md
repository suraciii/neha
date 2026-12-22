# Operate a Neha Cluster

This guide covers the multi-node Kubernetes deployment in
[`deploy/k8s/overlays/cluster/`](../deploy/k8s/overlays/cluster/). The Cluster
overlay runs stateless Gateway and Host replicas, three Space replicas, and a
two-replica active/standby Kubernetes Supervisor. For a Hosted single-Space
Cluster, use the adjacent `cluster-single` overlay: it keeps the
same stateless roles but sends `/api/host/*` to Host replicas and all other root
traffic to the default Space Owner, on one domain. PostgreSQL holds the Record and the Space leases. An
S3-compatible store holds File bytes. A deployment key-encryption key (KEK)
seals each Space master key.

The process chaos suite and the three-node Kind exercise validate failover,
rolling updates, and node drain on the tested Linux/Kind configuration. They do
not certify every production CNI, storage driver, RuntimeClass, or cloud
control plane. Measure those bounds in the target cluster before you rely on
them.

## Roles

| Role | Responsibility | Durable state |
| --- | --- | --- |
| Gateway | Stream HTTP, WebSocket, Computer, and Screen traffic to the Space Owner, locally or through a remote Pool Gateway | None; PostgreSQL routing reads only |
| Host | Serve the root domain, Accounts, Space membership, and cross-Pod control; place new Spaces in a compute pool | PostgreSQL Host tables |
| Space | Own one Space at a time, commit Events, run Bots, and serve clients | PostgreSQL and S3 |
| Supervisor | Create, reset, stop, purge, archive, and restore Worker Pods, Jobs, and PVCs | Kubernetes resources and epoch tombstones |
| Worker | Run one Hosted Computer's tools and screen | Its working directory PVC, or its archived working directory in the object store |

The Gateway buffers no request body. It retries a `421 Misdirected Request`
once only when the request is replayable. A client reconnects from its last
cursor after a connection ends.

Host Pods are stateless: they need no S3 credentials, KEK, or Supervisor token,
and they never open a Space runtime. Cold Worker cleanup is delegated to a live
Space Pod. Every Cluster Space-owning process declares the Worker subsystem
explicitly: set `NEHA_WORKER_SUPERVISOR_URL`, or set
`NEHA_WORKERS_DISABLED=true` when no Worker lifecycle is available. Setting both
or neither refuses startup. The Host role is exempt.

Only one Space process owns a Space. Each Pod renews one `cluster_nodes` row
every three seconds. A claim waits for the previous Owner's 15-second heartbeat
window to expire. A draining Pod keeps its Spaces until it releases them. The
Watchdog unloads local Spaces after eight seconds without a successful
heartbeat, before the database lease expires.

## Supervisor high availability

The Cluster overlay runs two `neha-supervisor` replicas with
`NEHA_SUPERVISOR_LEADER_ELECTION=true`. The base, Kind, and production overlays
keep one replica with `Recreate` and leave leader election off.

The pair shares the statically declared `neha-supervisor-leader` Lease in
`neha-system`. Because the Lease exists before the first start, the Supervisor
ServiceAccount needs only `get`, `update`, and `patch` scoped by
`resourceNames`; Kubernetes RBAC cannot scope `create` by `resourceNames` and
would answer `403`. The Lease lasts 15 seconds, the Leader renews every three
seconds, and a local Watchdog stops in-flight writes after eight seconds
without a successful renewal. The Leader records `<pod_id>@<pod-ip>:8787` as
the holder identity; the Downward API supplies `POD_IP` and
`NEHA_POD_ADDR=$(POD_IP):8787`.

Both replicas answer `/readyz` with `200` while their Reflector cache is synced
and they are not draining, so both stay Ready for the rolling update and the
PodDisruptionBudget. A Standby forwards API requests to the Leader's Pod address
with the `X-Neha-Supervisor-Forwarded: 1` loop guard, and answers `503` with
`Retry-After: 1` during an election or resync window. The
`allow-supervisor-to-supervisor` and `allow-supervisor-from-supervisor` policies
admit that forwarding on TCP 8787 only.

The Cluster overlay sets `replicas: 2` with `RollingUpdate` (`maxSurge: 1`,
`maxUnavailable: 0`) and a `PodDisruptionBudget` with `minAvailable: 1`. On
termination Kubernetes marks the Pod `Terminating` and removes it from the
Service `EndpointSlice`, runs the five-second `preStop` sleep, and then sends
`SIGTERM`. The process sets draining so `/readyz` answers `503`, waits up to
15 seconds for in-flight operations, releases the Lease so the Standby can take
over, and exits within the 45-second grace period.

The first Cluster upgrade from a Supervisor that does not participate in
leader election must not roll with the Deployment: scale the old Supervisor to
zero and wait for its Pods to be deleted before applying the overlay. See
[Upgrading from a Supervisor without Leader Election](#upgrading-from-a-supervisor-without-leader-election).
After both replicas run a leader-election build, later Supervisor updates use
the rolling update and PDB.

The Supervisor's `neha-workers` Role also grants `watch` on Pods, Jobs,
PersistentVolumeClaims, and ConfigMaps so its Reflector cache replaces
namespace-wide list calls. It creates and deletes archive and restore transfer
Jobs and their one-shot Secrets, so the same Role grants create and delete on
Jobs and Secrets, plus list on Secrets for label-based cleanup. Secrets are not
watched. The Supervisor holds no S3 or PostgreSQL credentials.

`NEHA_POD_ADDR=$(POD_IP):8787` assumes an IPv4 Pod CIDR. Both the Supervisor and
the Space Pod format addresses as `$(POD_IP):port` and parse them as socket
addresses, so an IPv6 Pod CIDR needs `[$(POD_IP)]:8787` and
`[$(POD_IP)]:7337` overrides in a deployment-owned patch.

## Prerequisites

- Kubernetes 1.33 or later.
- An IPv4 Pod CIDR for the default `$(POD_IP):port` Pod-address variables, or
  deployment-owned patches that rewrite them to `[$(POD_IP)]:port` for IPv6.
- PostgreSQL 17. Use a role that can create the schema for bootstrap and
  migration Jobs. Runtime Pods must use a different, non-owner role.
- If a later release adds Chinese trigram acceleration, use a UTF-8 database
  with a compatible `LC_CTYPE`.
- An S3-compatible bucket and endpoint reachable from Space Pods and from
  archive and restore transfer Jobs on TCP 443.
- A 32-byte KEK for Space Pods, stored as 64 hexadecimal characters or base64url.
- A 64-character hexadecimal Host key.
- For multi-Space, a wildcard TLS certificate and an Ingress or load balancer
  that preserves the `Host` header. The single-Space overlay needs only its one
  domain. WebSocket idle timeouts must be at least 300 seconds.
- The bundled Ingress caps ordinary request bodies at 36 MiB, while its exact
  `/api/host/admin/spaces/import` rule accepts an Operator Space archive without
  that cap. Keep that split if you replace the bundled Ingress, and patch both
  public Ingresses (`neha-gateway` and `neha-gateway-import`): patching only
  `neha-gateway` leaves the root import on 36 MiB, so a larger import fails
  with 413. Every newly uploaded File is still capped at 32 MiB by the Space
  itself. The `cluster-single` overlay deletes the import Ingress because
  SingleOrigin rejects every import.
- A CNI that enforces NetworkPolicy.
- A `neha-rwo` StorageClass with `volumeBindingMode: WaitForFirstConsumer` for
  Worker PVCs, or another StorageClass name set in `NEHA_WORKER_STORAGE_CLASS`.
- A sandboxed Worker `RuntimeClass` such as Kata Containers or gVisor. The
  baseline names it `kata`; set `NEHA_WORKER_RUNTIME_CLASS` to the installed name.
- Worker nodes whose kubelet sets `podPidsLimit: 2048`. See
  [Worker resource boundaries](#worker-resource-boundaries) for the production
  baseline and the Supervisor's resource knobs.

Create these PostgreSQL roles before the first migration Job. Replace every
password with a secret from your secret manager.

```sql
CREATE ROLE neha_runtime LOGIN PASSWORD 'replace-runtime-password';
CREATE ROLE neha_gateway LOGIN PASSWORD 'replace-gateway-password';
CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'replace-reader-password';
```

`neha_runtime` and `neha_gateway` must be `NOSUPERUSER` and `NOBYPASSRLS`.
`neha_migrate_reader` also needs `NOCREATEDB` and `NOCREATEROLE`. The schema
initializer grants the runtime and Gateway roles the minimum privileges they
need. Do not grant `BYPASSRLS` to work around a policy failure.

Create the Secrets after the namespaces exist:

| Secret | Keys |
| --- | --- |
| `neha-database` | `runtime-url`, `gateway-url`, `init-url` |
| `neha-gateway-secret` | `secret` |
| `neha-host-key` | `key` |
| `neha-operator-token` | `token` |
| `neha-kek` | `kek` |
| `neha-storage` | `access-key-id`, `secret-access-key` |
| `neha-supervisor-token` | `token` |

The three database URLs name the same database with different roles:

- `runtime-url` connects as `neha_runtime`.
- `gateway-url` connects as `neha_gateway`.
- `init-url` connects as the schema owner and belongs only in bootstrap or
  migration Jobs.

Set the S3 bucket, region, endpoint, and prefix in
`deploy/k8s/overlays/cluster/configmap.yaml`. Replace the example registry,
domain, and network CIDRs. Keep PostgreSQL port 5432 and the object-store port
open in the Cluster NetworkPolicies.

The overlay does not create the StorageClass or RuntimeClass. `WaitForFirstConsumer`
delays volume binding until the Worker is scheduled; it does not make a zonal
volume usable in another availability zone.

Host Pods receive no S3 credentials and no Supervisor token. Set
`NEHA_MAIL_URL` with its optional `NEHA_MAIL_TOKEN`, or `NEHA_SMTP_URL`, plus
`NEHA_MAIL_FROM`, `NEHA_REGISTRATION_MODE`, and `NEHA_DEFAULT_SPACE_QUOTA` on
the `neha-host` Deployment, the Pod that owns registration and email delivery; a
Space Pod serves neither registration nor email delivery. [Email](multi-space.md#email) shows
a Resend configuration, the SMTP URL shape, and the `neha operator mail test`
step. The default Cluster policies give the Host no internet egress. For public
OAuth discovery, model previews, or an HTTPS mail gateway, compose the optional
[`saas-host-egress`](../deploy/k8s/overlays/cluster/saas-host-egress/) component
in the deployment-owned kustomization. It is not part of the default `cluster`
or `cluster-single` render:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
components:
  - deploy/k8s/overlays/cluster/saas-host-egress
```

The component selects only `app.kubernetes.io/name: neha-host` and permits
public TCP 443 over IPv4 and IPv6. Its catch-all `ipBlock` peers exclude
private, loopback, link-local, CGNAT, metadata, and other non-public ranges.
For `NEHA_SMTP_URL`, the component README has a separate opt-in TCP 465/587
example; SMTP and TCP 25 stay closed by default. Narrow either policy to the
provider's stable address ranges when available. A plaintext `smtp://` URL is
accepted only for a loopback test relay, so a Hosted deployment never needs a
plaintext SMTP egress allowance.

## Worker resource boundaries

The Supervisor sets a hard resource boundary on every Worker and cleanup Job.
The values are environment variables on the `neha-supervisor` Deployment, so
they stay deployment configuration and never become Worker input.

| Variable | Default | Effect |
| --- | --- | --- |
| `NEHA_WORKER_STORAGE_SIZE` | `5Gi` | Capacity of each new Worker PVC |
| `NEHA_WORKER_CPU_REQUEST` | `250m` | Worker CPU request |
| `NEHA_WORKER_CPU_LIMIT` | `2` | Worker CPU limit |
| `NEHA_WORKER_MEMORY_REQUEST` | `512Mi` | Worker memory request |
| `NEHA_WORKER_MEMORY_LIMIT` | `2Gi` | Worker memory limit |
| `NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT` | `1Gi` | Worker ephemeral-storage limit |

The Supervisor refuses to start when a value is not a positive Kubernetes
quantity, when a request exceeds its own limit, or when a value is outside the
shared exact range. The Supervisor compares every quantity as an exact integer
count of nanounits (`10^-9` base units): decimal and binary suffixes are exact
shifts (no float rounding), a non-zero value finer than `10^-9` base units is
rejected, and the value may not exceed `i64::MAX` base units expressed in
`10^-9` steps, so `1Ei` is valid while `8Ei` is rejected (CPU cores, bytes, or
ephemeral bytes). A missing variable keeps the default, so a deployment that
sets none still starts. What it sees differ from the previous release: Worker
Pods now carry explicit requests and limits, cleanup Jobs a light quota, and
`neha-workers` a LimitRange; each new Worker PVC defaults to `5Gi` instead of
`10Gi`. The Supervisor never resizes an existing PVC. The production
StorageClass must allow volume expansion (`allowVolumeExpansion: true`) to grow
a workspace later.

Every managed Pod writes all three resources as explicit requests and limits,
so the namespace LimitRange defaults never fill one:

| Container | requests | limits |
| --- | --- | --- |
| Worker | cpu `NEHA_WORKER_CPU_REQUEST`, memory `NEHA_WORKER_MEMORY_REQUEST`, ephemeral-storage `NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT` | cpu `NEHA_WORKER_CPU_LIMIT`, memory `NEHA_WORKER_MEMORY_LIMIT`, ephemeral-storage `NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT` |
| reset cleanup Job | cpu 50m, memory 64Mi, ephemeral-storage 128Mi | cpu 200m, memory 128Mi, ephemeral-storage 128Mi |
| archive/restore transfer Job | cpu 100m, memory 128Mi, ephemeral-storage 128Mi | cpu `1`, memory `1Gi`, ephemeral-storage `1Gi` |

The Worker's ephemeral-storage request equals its limit, so any valid
`NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT` keeps request ≤ limit; CPU and memory
requests below their limits keep Worker Pods in the `Burstable` QoS class
instead of `BestEffort`. Limits cap CPU, memory, and ephemeral storage. The
memory-backed `/tmp` and `/dev/shm` emptyDir volumes (256Mi each) count inside
the Worker memory limit. The reset Job gets its own lightweight quota so it
does not reserve a Worker-sized scheduling slot. Archive and restore transfer
Jobs get the middle quota above and their own `activeDeadlineSeconds`: 1800 for
archive and 300 for restore. They do not reserve a Worker-sized slot either.

`deploy/k8s/base/limit-range.yaml` installs the `neha-worker-limits` LimitRange
in `neha-workers`. Its `Container` `default` (limits) matches the Worker table
above, its `defaultRequest` is cpu 250m, memory 512Mi, and ephemeral-storage
128Mi, and its `max` is the hard ceiling for one container. The Supervisor's
managed Pods always set requests and limits themselves; `default` and
`defaultRequest` apply only to external or temporary Pods an operator schedules
in `neha-workers`. An external Pod whose limit is below `defaultRequest` while
its matching request is omitted is rejected at admission, so set both
explicitly for such a Pod. Raising a `NEHA_WORKER_*_LIMIT` above `max` makes
Worker Pod creation fail, so raise the LimitRange in the same change. Set each
Worker node's kubelet `podPidsLimit` to `2048`: it bounds forks inside one
Worker while leaving room for a browser and a toolchain.

`deploy/k8s/tests/audit.py` checks that the Supervisor variables are valid
Kubernetes quantities and stay within the LimitRange ceiling, and simulates
LimitRanger admission for both the Worker Pod and the cleanup Job shapes.

These boundaries apply to Worker Pods created after the upgrade. A Worker that
is already running keeps its previous resource shape until it stops; the
Supervisor rebuilds a stopped Worker whose resources differ on its next wake,
so no existing working directory is lost and no running Worker is replaced under a
Bot. Stop a long-lived `always_on` Worker once after the upgrade if it must
pick up the new limits.

## Deploy

1. Build the Server image. The Cluster Dockerfile includes the PostgreSQL and
   Gateway features:

   ```bash
   docker build -f deploy/space.Dockerfile \
     -t registry.example.com/neha/neha-space:dev .
   ```

2. Apply the namespaces and create the Secrets.
3. Replace the image, domain, S3 endpoint, and CIDRs in the Cluster overlay.
4. Run the expand Job once to initialize a new database or prepare an upgrade:

   ```bash
   kubectl -n neha-system delete job neha-schema-expand --ignore-not-found
   kubectl apply -k deploy/k8s/overlays/cluster/jobs/expand
   kubectl -n neha-system wait --for=condition=complete job/neha-schema-expand --timeout=300s
   ```

5. Apply the overlay and wait for every Deployment:

   ```bash
   kubectl apply -k deploy/k8s/overlays/cluster
   kubectl -n neha-system rollout status deployment/neha-gateway --timeout=300s
   kubectl -n neha-system rollout status deployment/neha-host --timeout=300s
   kubectl -n neha-system rollout status deployment/neha-space --timeout=600s
   kubectl -n neha-system rollout status deployment/neha-supervisor --timeout=300s
   ```

   The overlay also creates the `neha-supervisor-leader` Lease and its
   `neha-system` Role and RoleBinding for leader election.

6. Complete setup at the root domain. A single-Space Cluster prints a one-time
   `Setup: <root>/setup#<token>` line and creates the Operator Account with its
   default Space in one step. The multi-Space overlay keeps the Operator-token
   flow: the token is in `/data/host/operator-token` inside a Host Pod and in its
   startup log.

Regular Gateway, Host, and Space Pods must not set
`NEHA_PG_INIT_DATABASE_URL`. A Cluster Pod performs no implicit destructive
migration.

## P1 production settings

The Cluster templates keep the existing self-hosted defaults. A small
invite-only production deployment should explicitly set the following values;
they are recommendations, not changes to the default render.

| Pod | Variable | P1 value | Effect |
| --- | --- | --- | --- |
| Host | `NEHA_REGISTRATION_MODE` | `invite_only` | New Accounts need an invitation |
| Host | `NEHA_MAX_SPACES` | `100` | Deployment-wide active Space cap, separate from each Account's quota; `0` or unset means no cap |
| Host | `NEHA_BILLING_SUPPORT_URL` | `https://support.example.com/credits` or `mailto:ops@example.com` | Optional support link for hosted quota errors; only `https://` without userinfo or `mailto:` is accepted |
| Space | `NEHA_DESKTOPS_PER_USER` | `2` | Default Hosted Computers per User |
| Space | `NEHA_DESKTOPS_PER_SPACE` | `5` | Default Hosted Computers per Space |
| Space | `NEHA_MAX_DESKTOPS_PER_USER` | `2` | Platform ceiling for per-User Hosted Computer quotas |
| Space | `NEHA_MAX_DESKTOPS_PER_SPACE` | `5` | Platform ceiling for per-Space Hosted Computer quotas |
| Space | `NEHA_MAX_SPACE_FILE_BYTES` | `10737418240` | Per-Space File safety limit in bytes (10 GiB); `0` or unset means unlimited |
| Space | `NEHA_WORKER_IDLE_SECONDS` | `300` | Stop a Worker after five minutes without demand |
| Space | `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` | `7` | Archive a silent Hosted Computer workspace to S3 and release its volume |

Set the Hosted Computer defaults no higher than their platform ceilings; a
larger default refuses startup. The optional file limit can also be set as
`max_space_file_bytes` in the shared `[limits]` table described below. Keep the
Worker image-prepull and overprovision add-ons in a P1 cluster when cold-start
latency matters; see [Cold-start add-ons](#cold-start-add-ons-optional).

## SaaS egress hardening (optional)

The default Cluster overlay gives Workers public IPv4 and IPv6 egress plus DNS
and the Gateway. A public SaaS that must stop abuse from Worker network traffic
has two supported designs; only Option A uses the
[`saas-egress-proxy`](../deploy/k8s/overlays/cluster/saas-egress-proxy/)
component and its TCP 3128 policy.

### Option A: explicit HTTP/HTTPS proxy

Roll out this design in two phases so no existing Worker loses egress. A
Worker Pod's environment is immutable: the Supervisor injects the proxy
variables only when it creates the Pod, so an existing Worker Pod is not
updated in place and keeps its old environment until it is stopped or rebuilt.

1. **Phase 1, configure the Supervisor:** set `NEHA_WORKER_EGRESS_PROXY` on the
   `neha-supervisor` Deployment to the proxy's `http://` or `https://` URL, for
   example `http://neha-egress.neha-egress.svc.cluster.local:3128`, and
   optionally set `NEHA_WORKER_NO_PROXY` to a comma-separated bypass list. Both
   settings ship with an empty default, which leaves Worker proxy injection
   off. Roll the Supervisor, then wait until every existing Worker Pod has been
   stopped or rebuilt and is running with the proxy environment.
2. **Phase 2, remove direct public egress:** only after Phase 1 is complete,
   compose the optional component:

   ```yaml
   apiVersion: kustomize.config.k8s.io/v1beta1
   kind: Kustomization
   resources:
     - deploy/k8s/overlays/cluster
   components:
     - deploy/k8s/overlays/cluster/saas-egress-proxy
   ```

   The component deletes `allow-public-ipv4` and `allow-public-ipv6` and adds
   `allow-egress-proxy`, leaving Workers with DNS (TCP/UDP 53), the Gateway
   (TCP 7337), and one Egress Proxy on TCP 3128. The proxy is
   operator-provided; the component ships only the NetworkPolicy. Do not apply
   the component before Phase 1 or in the same rollout as the Supervisor
   change: existing Worker Pods would lose direct internet egress before they
   receive the proxy environment.

The Supervisor injects `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`,
`https_proxy`, `NO_PROXY`, and `no_proxy` into regular Worker Pods and nowhere
else: the shell, managed processes, and Chromium in the Worker container use
the proxy, while `neha-archive-*` and `neha-restore-*` Transfer Jobs never
receive the proxy environment and keep their direct TCP 443 object-store path.

Roll back in the reverse order: first remove the `components:` entry and
re-apply the Cluster overlay so public egress is restored, then clear
`NEHA_WORKER_EGRESS_PROXY` on the Supervisor and roll it. Clearing the
Supervisor setting first would make newly created Worker Pods lack the proxy
environment while the NetworkPolicy still denies direct egress. Existing
Worker Pods still carry the old proxy environment until they are stopped or
rebuilt, so roll them again to drop it.

The Supervisor validates the proxy URL: it must be an `http://` or `https://`
URL with a valid host and optional port. Userinfo (`user:pass@host`) is
forbidden so credentials are never stored in plaintext in the Pod spec, as are
a query, a fragment, and a non-root path. `NEHA_WORKER_NO_PROXY` is a
comma-separated bypass list without whitespace or control characters; empty
items are ignored. The injected `NO_PROXY`/`no_proxy` always includes
`localhost`, `127.0.0.1`, `::1`, and the Gateway host, plus the
`NEHA_WORKER_NO_PROXY` entries.

A NetworkPolicy sees addresses and ports, never SMTP or HTTP, so in Option A
the Egress Proxy enforces the anti-abuse policy: block SMTP submission ports
TCP 25, 465, and 587; apply per-tenant connection-count and bandwidth limits;
give hosted Workers egress IP addresses distinct from the business main site;
and log each connection with the `neha.computer` Pod label.

### Option B: transparent L3 NAT or CNI egress gateway

Option B (transparent L3 NAT or CNI egress gateway) does not enable the TCP
3128 policy and does not use the `saas-egress-proxy` component. Do not set
`NEHA_WORKER_EGRESS_PROXY` for this design. Keep the default Cluster overlay's
public egress allowances (or your CNI's equivalent) and enforce the anti-abuse
policy below the Worker Pod, in the CNI or NAT layer: block SMTP submission
ports TCP 25, 465, and 587, apply per-tenant connection-count and bandwidth
limits, bind egress IP addresses distinct from the business main site, and log
the `neha.computer` Pod label. A proxy VM or load balancer can be named with
its specific `ipBlock` on TCP 3128 in `worker-egress-proxy-policy.yaml` only
for Option A; do not point that peer at a transparent NAT gateway.

The Worker egress allowlist in the component is fixed for Option A: DNS 53,
Gateway TCP 7337, and the Egress Proxy on TCP 3128. `deploy/k8s/tests/audit.py`
validates every Worker egress rule fail-closed: an empty or omitted destination
or port list, a wildcard selector, a non-TCP protocol (except DNS), a port
range or `endPort`, any other port, or any other destination rejects the
render. An `ipBlock` peer is accepted only as the Egress Proxy hop on TCP 3128
and must name a specific network; catch-all ranges fail. The audit also fails
closed on `neha-system` ingress rules, so the Gateway and Space allowances
(including `allow-workers`) cannot be widened.

Both `neha-workers` and `neha-system` must keep a `default-deny` NetworkPolicy
that selects every Pod (`podSelector: {}`), lists both `Ingress` and `Egress`
in `policyTypes`, and carries no allow rules. `NetworkPolicy` is additive
allow, so removing either policy or either direction would silently open
everything the allowlists do not mention, and the audit rejects that render.

`deploy/k8s/tests/audit.py` renders the composed overlay and asserts that
Workers keep only those three destinations and that no rule permits a direct
internet `ipBlock` or an SMTP port.

## Archive silent working directories

A Cluster deployment with an S3-compatible File store can archive the
working directory of a Hosted Computer that stays unused for a configured number of
days and release its PVC. The next wake restores the working directory into a new PVC
in any available availability zone before the Worker starts. The switch is
`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` on the `neha-space` Deployment: `0`, the
default, disables archiving, and a SaaS production deployment usually sets `7`
or `14`. All shipped overlays keep the switch at `0`; set it in a
deployment-owned patch to enable archiving. Values from 0 through 3650 are
accepted, and a malformed value refuses startup. `NEHA_WORKER_ALWAYS_ON=1`
disables archiving even when the day count is set. See
[Storage](storage.md#archive-working-directories) for the object layout and lifecycle.

Enable archiving in a deployment-owned patch over the Cluster overlay:

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: neha-space
  namespace: neha-system
spec:
  template:
    spec:
      containers:
        - name: space
          env:
            - name: NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS
              value: "7"
```

The Space owns the S3 credentials and signs one single-object request for each
archive upload or restore download, valid for 45 minutes. That lifetime covers
the archive Job's 30-minute deadline plus scheduling, compression, and upload
margin. The Supervisor holds no S3 or PostgreSQL credentials. It creates a
one-shot Secret and a transfer Job that mounts the PVC and the Secret, and it
reads the archive checksum and size from the Job's termination log. The request
URL and headers never appear in Pod arguments, environment variables, PVC
annotations, or logs.

### Transfer Jobs and network policies

Archive and restore Jobs carry `neha.worker=1`, `neha.role=transfer`,
`neha.computer`, and, for a hosted Computer, `neha.space_id`. Their names are
`neha-archive-{computer}-g{gen}` and `neha-restore-{computer}-g{gen}`, with the
generation also recorded in `neha.archive-generation` or
`neha.restore-generation`. The one-shot Secret is
`neha-xfer-tok-{computer}-g{gen}`, with `url` and `headers` files mounted at
`/run/neha-xfer`. Regular Worker Pods and reset cleanup Jobs carry
`neha.role=worker`; a pre-upgrade Pod without the label is treated as a regular
Worker.

Each Job runs one container named `transfer` from the same Worker image. Its
command is `/usr/local/bin/neha-worker --internal-archive-pack` for archive or
`--internal-archive-unpack` for restore. The PVC mounts at `/workspace`
(read-only for archive) and the Secret at `/run/neha-xfer` (read-only). The
container has `automountServiceAccountToken: false`, runs as UID/GID 10001 with
a read-only root filesystem and all capabilities dropped, uses the configured
Worker RuntimeClass, requests cpu `100m`, memory `128Mi`, and
ephemeral-storage `128Mi`, and limits cpu `1`, memory `1Gi`, and
ephemeral-storage `1Gi`. Jobs use `backoffLimit: 0`. Archive Jobs use
`activeDeadlineSeconds: 1800`; restore Jobs use `activeDeadlineSeconds: 300`,
matching the Space's five-minute `RESTORE_TIMEOUT`, so the Job is terminal when
the Space gives up and cleans it up. Archive Jobs run the Supervisor's current
`NEHA_WORKER_IMAGE` (never the stale image recorded on an old PVC, so a
pre-upgrade silent Worker can still be archived); restore Jobs use the image
the Space sends in the `/restore` request. PVCs that take part in a transfer carry `neha.transfer=1`, so the Supervisor's
reconcile pass lists only transfer-indexed PVCs instead of every Worker PVC;
the label is removed when the terminal transfer is reclaimed. Terminal Jobs
are removed by the Space or the Supervisor reconcile pass, and their Secrets
are deleted with them.

The `neha-workers` egress policies select regular Workers and transfer Jobs
separately:

- Regular Workers (`neha.worker=1` with `neha.role` not `transfer`) keep DNS,
  the Gateway or Space on TCP 7337, and public egress. Under the optional
  [egress hardening](#saas-egress-hardening-optional) component (Option A,
  explicit HTTP/HTTPS proxy), the Egress Proxy on TCP 3128 replaces direct
  public egress; Option B keeps the public egress allowances and enforces the
  anti-abuse policy in the CNI or NAT layer.
- Transfer Jobs (`neha.worker=1` with `neha.role=transfer`) get DNS and TCP 443
  only. The base `allow-transfer-https-ipv4` and `allow-transfer-https-ipv6`
  policies exclude private, CGNAT, link-local, metadata, loopback, unspecified,
  IPv4-mapped (`::ffff:0:0/96`), and NAT64 (`64:ff9b::/96` and `64:ff9b:1::/48`)
  ranges, including `0.0.0.0/8`, `127.0.0.0/8`, `::/128`, and `::1/128`.
  Replace the documentation CIDR in `allow-cluster-transfer-object-store` with
  the S3 endpoint alongside `allow-cluster-object-store`; that rule carries a
  private endpoint on TCP 443.
- `neha-workers` has no egress rule for transfer Jobs to the Gateway, the
  Space, the Egress Proxy, PostgreSQL, or any other port, and the `neha-system`
  `allow-workers` ingress rule also excludes `neha.role=transfer`. Both ends
  therefore deny transfer Jobs access to the Gateway on TCP 7337.

`deploy/k8s/tests/audit.py` renders the default Cluster overlay, the
Cluster-single overlay, the other overlays, and the hardened egress composition.
It asserts the exact role selectors, the transfer TCP 443 allowances, the
denial of TCP 7337 and other ports, the private and special-range exclusions,
and the `neha-system` ingress selector, with negative controls for each
regression. `deploy/k8s/validate.sh` and the Kind smoke test check the same
structural selectors and exclusions.

The S3 credentials in `neha-storage` need read, write, list, and delete access
under the Space prefix (`s3:GetObject`, `s3:PutObject`, `s3:ListBucket`, and
`s3:DeleteObject`, or the service's equivalent), plus the KMS permissions when
`sse_kms_key_id` is set: the signing identity needs `kms:GenerateDataKey`
(plus whatever the key policy requires to encrypt, commonly `kms:Encrypt`) for
uploads and `kms:Decrypt` for downloads and HEAD checks. The presigned upload
request carries the signed
`x-amz-server-side-encryption*` headers as a File write does, so a bucket that
requires SSE-KMS works without a separate transfer credential; the presigned
download request needs no SSE-KMS header.

### Archive, restore, and failures

A Hosted Computer with a Bot is eligible for archive after
`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` days without a wake or demand. Removing its
last Bot records the unassigned time and makes the Computer eligible on the next
archive scan, at the earlier of that time and the normal idle deadline. Only a
real wake or start, or assigning a Bot, clears the unassigned shortcut; a
Worker stop refreshes the Computer's activity time but keeps the shortcut, so
an idle stop after the last Bot leaves does not postpone the archive. A running
managed background process, active demand, a reset, or
`NEHA_WORKER_ALWAYS_ON=1` blocks archiving. When archiving is disabled at `0`,
the activity and unassignment writers record no archive row; once archiving is
enabled, the first wake or Bot activity creates one.

The Space records `archiving`, increments the archive generation, persists the
new generation's pending object key (a nonce key) in the ledger, signs the
45-minute upload request, and asks the Supervisor for an archive Job. Recording
the pending key before the Job starts leaves the exact key a crashed attempt
was writing to, so the orphan sweep treats it as referenced. When the Job
completes, the Space checks the returned SHA-256 and size, confirms the object
with an S3 `HEAD`, records `archived` with that same key, digest, and size, and
only then asks the Supervisor to delete the Worker and release the PVC.
Completion requires the recorded generation and pending key to match, so a late
completion for an older attempt or a different key is a no-op.

Any failure before that `archived` record keeps the PVC. A failed upload, a
failed S3 `HEAD`, a Job deadline over 30 minutes, a Space archive attempt over
40 minutes, or an archive larger than the 4,800,000,000-byte single-PUT safety
bound cleans up the Job and Secret, deletes the failed generation's object
best effort, and returns the Computer to `active`. A failure also resets the
persisted archive clock to the failure time and clears the unassigned
shortcut, so the next attempt runs after the full idle window
(`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS`); a pre-flight failure on an `active` row
records the same durable deferral, so neither a passivated Space nor a
restarted one retries immediately. An explicit Wake, start, or Bot assignment
refreshes the clock and lifts the deferral. The rollback clears the row's
pending object key, digest, and size; the failed generation's persisted key is
queued for deletion only after the ledger confirms the rollback, so a row that
reached `archived` is never left without bytes and the orphan sweep decides
from authoritative references otherwise. The orphan sweep only deletes objects
whose S3 `LastModified` is at least ten minutes older than the ledger snapshot
that established the reference set, so a stale owner cannot remove an object a
new owner just created. A durable deferral moves only an
`active` row's `last_awake_at` and clears `unassigned_since`; it leaves the
state, generation, and object metadata unchanged.

An archive object key is `workspaces/<computer-id>/gen-<generation>-<nonce>.tar.gz`:
the nonce makes each attempt unique even after a reset deletes the ledger row
and the generation restarts at one. Sparse files are refused with
`archive_sparse_unsupported` rather than silently densified, hard-link identity
is not preserved (hard-linked files are stored as regular files and hard-link
entries are refused on unpack), and an archive over 4,800,000,000 compressed
bytes fails with `archive_too_large`; every one of these failures keeps the
PVC. Sparse-file Workspaces cannot be archived until the sparse file is removed.
`DELETE /v1/workers/{id}` answers `409` while a transfer Job for that Computer
is active, so a concurrent delete cannot remove the source volume mid-transfer.

While a row is `archiving` or `restoring`, the Space adds a 60-second resume
deadline to `space_next_wakeups`, so a passivated or crashed Space wakes to
observe the Job's terminal state. That resume deadline is independent of the
archive switch: even when `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS=0` or
`NEHA_WORKER_ALWAYS_ON=1`, an in-flight transfer keeps its `now + 60s` wakeup
and is never abandoned; an `active` row produces no deadline while archiving is
off. Each wake recomputes the deadline from the wake time, so repeated wakes do
not form a hot loop. An `archived` row adds no wakeup and waits for a real wake
or operation. When the store opens with archiving enabled, the Space refreshes
the ledger deadline, restoring an active deadline that a migration into a target
older than schema 45 or a disabled period left unwritten; in-flight resume
deadlines are maintained by every ledger mutation, passivation and rebuild even
while archiving is off.

Waking an archived Computer creates a fresh PVC with
`volumeBindingMode: WaitForFirstConsumer`, so it can bind in any healthy
availability zone, and starts a restore Job that downloads and unpacks the
archive. The Space waits up to `RESTORE_TIMEOUT` (five minutes) for the restore,
after the normal Billing admission check. The restore Job's 300-second deadline
matches that timeout, so the Job is terminal when the Space gives up and cleans
it up. Unpacking verifies the archive SHA-256 and refuses
path traversal, escaping links, and special files, so an untrusted or damaged
object fails closed instead of producing a half-restored working directory. The Space
records `active` and starts the Worker only after the restore completes, then
deletes the obsolete archive object best effort. A failed restore returns the
Computer to `archived`, deletes the partial PVC, and starts the next restore
generation; after three consecutive failed restore attempts it pauses for five
minutes. An older Supervisor that returns `404` pauses restore attempts for one
hour. See [Storage](storage.md#archive-working-directories) for object cleanup and the
orphan sweep.

A wake demanded while the working directory is `archiving` waits for the archive to
reach a terminal state and for the restore or rollback that follows; that wake
budget is the 40-minute Space archive timeout plus the 5-minute restore budget.
A wake of an `archived` or `restoring` Computer uses the 5-minute restore
budget, and an ordinary active Computer keeps the 60-second attach window.

An older Supervisor does not implement the independent restore endpoint and
answers `404`. The Space keeps the Computer `archived` and the wake fails
closed; it never falls back to creating an empty PVC. During client display,
the wake still reports the existing starting state; a client that reads the
optional `restoring` field shows that the working directory is restoring, and an older
client keeps showing starting.

The state machine self-heals a Space or Supervisor crash in every intermediate
state. A Computer left in `archiving` checks the Supervisor's archive state and
either waits for completion or returns to `active` with its PVC intact. A
Computer left in `restoring` checks the restore state, then completes or
deletes the partial PVC and starts the next restore generation. An `archived`
Computer with a residual old PVC deletes that PVC first and restores from the
verified S3 object; it never trusts a half-deleted volume.

Resetting or deleting an `archived` Computer creates no PVC. An archived reset
deletes the ledger row, settles its reset command, and refreshes the wakeup in
one transaction, so a crash cannot leave a deleted ledger row with an unsettled
command; a missing command rolls the transaction back and keeps the ledger row,
and an already-settled command is idempotent. Deletion clears the ledger row
and deletes the S3 object best effort; a failed object delete is queued for
retry and removed by the orphan sweep or Space Purge. A reset first clears any
residual PVC and fails closed while the Supervisor cannot confirm it gone. A
Space Purge deletes `<prefix>/spaces/<space-id>/`, which includes every
Working directory archive under `workspaces/<computer-id>/`.

### Working directory archive schema gates and migration

The archive ledger (`computer_workspace_archives`) was introduced in Space
schema 45, compute-pool placement (`cluster_nodes.compute_pool`) in Space
schema 46, `host_spaces.compute_pool` in Host schema 15,
`host_plugin_settings` / `host_mcp_oauth_clients` in Host schema 16, and
`space_invitations.landing_kind` / `landing_id` in Host schema 17. Current
Cluster releases target Space schema 58 and Host schema 17; run
`neha migrate-schema --expand` before rolling out new Space Pods so N-1 Pods
keep serving, then run `neha migrate-schema --contract` after every N-1 Space
and Host Pod has exited (see
[PostgreSQL schema 58 and Host schema 17](#postgresql-schema-58-and-host-schema-17)).

The archive wakeup gate is fixed at Space schema 45 (`min_reader_version >= 45`),
not at the build's write version: both a contracted `58/58` target and an
expanded `57/57` target enable archive scheduling and preserve archive wakeups
during rolling upgrades. Only a historical target older than schema 45 needs
`--contract` before enabling archiving.

`neha migrate-db` accepts a stopped SQLite Space source at schema 57 or 58
(including pruned Spaces with `meta.floor_seq > 0`). Its PostgreSQL target must
be a schema `58/58` baseline or an expanded schema `57/57` baseline with the
schema 58 objects present. The migration copies `computer_workspace_archives`
with the other rows and verifies its sorted SHA-256 checksum. Both `58/58` and
expanded `57/57` targets accept working directory archiving enabled
(`NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` greater than 0 and `NEHA_WORKER_ALWAYS_ON`
not set to 1) and a source ledger containing `active`, `archiving`, or
`restoring` rows, writing active archive deadlines only while archiving is
enabled and keeping in-flight `archiving`/`restoring` resume deadlines even
when it is off; a source ledger containing only `archived` rows schedules no
wakeup and waits for demand. Certified schema 57 and 58 sources rebuild
`space_next_wakeups` via bounded wakeup hydration from Automations, queued
Automation Runs, pending expiries, and the archive ledger; the first Space open
refreshes that deadline from the ledger.

## Cold-start add-ons (optional)

The Cluster overlay can pre-pull the Worker image and keep warm placeholder
capacity on the Worker node pool. The manifests live in
[`deploy/k8s/overlays/cluster/saas-addons/`](../deploy/k8s/overlays/cluster/saas-addons/)
and are not part of the default Cluster render. Apply them after the Cluster
overlay:

```bash
kubectl apply -k deploy/k8s/overlays/cluster/saas-addons
```

Or add the directory to a deployment-owned kustomization together with the
Cluster overlay. The add-ons are:

| Object | Effect |
| --- | --- |
| `DaemonSet neha-worker-image-prepull` | Runs the Worker image as `/bin/sleep infinity` on each selected node, so kubelet pulls `NEHA_WORKER_IMAGE` on node join and `IfNotPresent` Worker Pods reuse it |
| `PriorityClass neha-worker-overprovision` (`-10`) and `Deployment neha-worker-overprovision` | Runs pause Pods that reserve the same requests as one Worker, so a real Worker can preempt a placeholder and take its reserved slot instead of waiting for a new node, when a placeholder is already scheduled on the Worker node pool |

Both Pods run in `neha-workers` and satisfy its `restricted` PodSecurity
profile: non-root with an explicit non-zero numeric `runAsUser`, no privilege
escalation, all capabilities dropped,
`RuntimeDefault` seccomp, a read-only root filesystem, and explicit
request/limit values for cpu, memory, and ephemeral-storage inside the
LimitRange. They carry no `neha.worker=1` label, so the Worker NetworkPolicies
and the Space ingress selector ignore them, and they need no network access.

Size the overprovision `replicas` to 10-20% of the Worker slot capacity of the
node pool. Each placeholder requests one Worker slot (`250m` CPU, `512Mi`
memory, `1Gi` ephemeral-storage, matching the Supervisor defaults), so update
the placeholder requests when the `NEHA_WORKER_*` requests change. Add the
Worker node pool's `nodeSelector` and taint tolerations to both templates, and
keep the prepull image equal to `NEHA_WORKER_IMAGE` in
`supervisor-patch.yaml` and `space-patch.yaml`. `deploy/k8s/tests/audit.py`
rejects a mismatched Worker image, a missing `restricted` field, a missing
explicit resource, an over-limit placeholder, and any add-on Pod that a Worker
allow policy would select.

Cold-start latency also depends on the Worker image size, the StorageClass, the
sandbox RuntimeClass, and the Model provider. Measure wake latency in the
target cluster before you rely on a bound; the add-ons can reduce image-pull
and node-scale waiting when the prepull DaemonSet has run and warm placeholders
are scheduled on the target node pool, and they do not change the other
components.

## External sign-in

A Cluster Deployment can sign Users in with external identity providers. The
`neha-host` Pod owns the flow and reads the `[auth]` table from the
`neha-space-config` ConfigMap, which mounts at `/data/config.toml`:

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: neha-space-config
  namespace: neha-system
data:
  config.toml: |
    [storage]
    backend = "s3"
    bucket = "replace-neha-spaces"
    region = "eu-central-1"
    endpoint = "https://s3.eu-central-1.amazonaws.com"
    prefix = "spaces"

    [auth]
    password_login = true

    [[auth.providers]]
    id = "corp-okta"
    kind = "oidc"
    display_name = "Acme SSO"
    issuer = "https://acme.okta.com/oauth2/default"
    client_id = "..."
    client_secret_env = "NEHA_AUTH_OKTA_SECRET"

    [limits]
    run_max_actions = 2000
    standing_work_concurrent = 3
```

Both roles mount this same ConfigMap at `/data/config.toml`. `neha-host` reads
the deployment-wide `[storage]`, `[auth]`, plugin, and OAuth-client sections and
ignores Space-level sections such as `[limits]`. When a Cluster Space opens,
the deployment copies the root `config.toml` into that Space's home before the
Space loads it, so the copied `[limits]` and other Space settings take effect
there. One file can therefore contain `[storage]`, `[auth]`, and `[limits]`
without breaking either role. The ConfigMap uses a `subPath` mount, so restart
the Pods after changing it; the next Space open copies the mounted content.

Add each client secret to the `neha-host` Deployment from a Secret:

```bash
kubectl -n neha-system create secret generic neha-auth \
  --from-literal=okta-client-secret='...'
```

```yaml
env:
  - name: NEHA_AUTH_OKTA_SECRET
    valueFrom:
      secretKeyRef:
        name: neha-auth
        key: okta-client-secret
```

Host Pods read `[auth]` at start, so restart them after the ConfigMap or Secret
changes. Register `https://<domain>/api/host/oauth/<id>/callback` at each
provider.

`neha-host` must reach every configured provider over HTTPS to read its
discovery document, signing keys, token endpoint, and user information. The
default Cluster policies give the Host no internet egress: it reaches only
DNS, PostgreSQL, the Gateway, and Space Pods. Compose the optional
[`saas-host-egress` component](../deploy/k8s/overlays/cluster/saas-host-egress/)
for public HTTPS, or add a narrower policy for the provider's stable public
address ranges; a NetworkPolicy names addresses, never host names. To run an
internal provider on a private address, add a separate narrow `ipBlock` rule
for that trusted endpoint and set
`NEHA_ALLOW_PRIVATE_ENDPOINTS=1` on the `neha-host` Deployment. Set that
variable only for a trusted internal network, because it lets a configured
address reach private ranges.

A Cluster Deployment can require SSO with `password_login = false` in the same
table. [Host many Spaces](multi-space.md#require-single-sign-on) covers the
setting and the offline recovery command. The single-Space Cluster overlay
reads the same ConfigMap and Host Deployment.

## Plugin and OAuth client seeds

A Deployment may seed its plugin catalog and official MCP OAuth clients in
`<root>/host/config.toml` (falling back to `<root>/config.toml`):

```toml
[plugins]
indexes = ["https://plugins.example.com/neha"]
sources = ["https://github.com/acme/"]

[[mcp.oauth_clients]]
url = "https://mcp.example.com/mcp"
client_id = "replace-with-the-issued-client-id"
client_secret_env = "NEHA_MCP_EXAMPLE_CLIENT_SECRET"
```

The `neha-host` Pod and every `neha-space` Pod read that seed independently at
start. Both roles mount the same `neha-space-config` ConfigMap at
`/data/config.toml` in the Cluster overlays; keep that mount on both
Deployments. Any environment variable named by `client_secret_env` must also be
present on both the `neha-host` and `neha-space` Deployments, from one shared
Secret, because a Space Pod resolves the seed from its own Pod environment. A
seed mounted only on the Host Pod leaves Space Pods with no OAuth clients even
though the Host lists them.

The Console is the other source of truth: saving plugin settings or OAuth
clients in Console stores them in PostgreSQL (`host_plugin_settings` and
`host_mcp_oauth_clients`) and seals client secrets with the Deployment key.
Every Pod reads that stored override live, without a restart or a local
`config.toml`. A Console save overrides the matching config seed for every
Space, so a Deployment whose Operator manages plugins in Console needs neither
the ConfigMap section nor the `client_secret_env` Secret on Space Pods.

Each Space Pod logs `event = "hosting.plugin_sources"` at start with
`plugins_source` and `oauth_clients_source` (`config` or `console`) and the
counts its local seed carried, never a client secret or address. The warning
`event = "hosting.plugin_sources.empty"` means the Pod read no seed and no
Console override; check that the `neha-space-config` ConfigMap and any
`client_secret_env` Secret are mounted on the Space Deployment.

## Single-Space Cluster

The same Host, Gateway, Space, and Supervisor images also run a Hosted
single-Space Deployment. Apply
[`deploy/k8s/overlays/cluster-single/`](../deploy/k8s/overlays/cluster-single/)
instead of the multi-Space Cluster overlay. It keeps the Cluster
NetworkPolicies, health probes, PodDisruptionBudgets, the two-replica
active/standby Supervisor with its leader Lease, and the Space rolling update
with a full-replica surge and zero unavailable replicas. It requires no
`NEHA_MASTER_KEY`. It also deletes the `neha-gateway-import` Ingress, because
SingleOrigin rejects every Space import; only the `neha-gateway` Ingress
remains, serving the one domain.

The overlay sets the default Space address to `default` and starts both Host
and Space roles without a mode flag. Do not set `NEHA_MULTI_SPACE=1` for this
overlay: SingleOrigin is the normal Hosted single-Space `neha serve` path.

Roll out in the same expand-then-apply order:

1. Apply the namespaces, Secrets, NetworkPolicies, and expand Job exactly as
   for the multi-Space overlay. The Host schema is unchanged by this mode.
2. Apply the single-Space overlay and wait for every Deployment:

   ```bash
   kubectl apply -k deploy/k8s/overlays/cluster-single
   kubectl -n neha-system rollout status deployment/neha-space --timeout=600s
   kubectl -n neha-system rollout status deployment/neha-supervisor --timeout=300s
   kubectl -n neha-system rollout status deployment/neha-host --timeout=300s
   kubectl -n neha-system rollout status deployment/neha-gateway --timeout=300s
   ```

   For later upgrades of an already running Single-Space Cluster, use the
   pause-and-resume order in [Roll out a release](#roll-out-a-release) (with
   `deploy/k8s/overlays/cluster-single`) so the Space rolls before the
   Supervisor, Host, and Gateway.

3. Read the one-time setup URL from a Host Pod's startup log, or read the
   `neha-operator-token` Secret and open `https://<domain>/setup#<token>`.
   Setup asks for an email, display name, and password, then creates the first
   Operator and the default Space together. Later visits use the same root
   sign-in and open the Space page directly; there is no Your Spaces step.
   The bundled browser UI uses the same root Setup, sign-in, and Space
   Settings surfaces as every other deployment; it no longer submits the
   legacy `/api/join` or `/api/login` paths. The equivalent direct requests
   through the Control Plane's `/api/host/setup` and `/api/host/login` routes
   are:

   ```bash
   curl -fsS -c cookies.txt https://<domain>/api/host/setup \
     -H 'Content-Type: application/json' \
     -d '{"token":"<setup-token>","email":"owner@example.com","display_name":"Owner","password":"<password>"}'
   curl -fsS -b cookies.txt https://<domain>/api/host/config
   curl -fsS -b cookies.txt https://<domain>/api/me
   ```

    Later sign-in uses `POST /api/host/login` with `identifier`, `password`,
   and an optional `client` object, and sets the same `__Host-neha_host`
   cookie for Host APIs, `/api/me`, and the root WebSocket.
   If invitation registration returns `503` with
   `code: "member_provision_pending"`, keep the returned cookie and retry
   `POST /api/host/space-invitations/accept` with the same token and requested
   Space display name after the Owner is reachable. A duplicate Space display
   name returns `409` with `code: "name_taken"`; retry acceptance with another
   name.
4. Verify the capability answer and the root Space entry:

   ```bash
   curl -fsS https://<domain>/api/host/config
   ```

    It reports `ux_mode: "single"`, `address_mode: "single_origin"`, and the
    `default_space_id`. While the default Space is absent, cold, or unplaced,
    the Host serves the SPA shell, static assets, and `/setup`, `/login`,
     `/invite`, `/space-invite`, `/reset`, `/device`, `/register`, and `/account`
     pages, so the published setup URL works before an Owner exists. `/invite`
     is the Control Plane's Account-invitation page; a Space has no local
     `/api/join`, `/api/login`, passkey, or device-login route. Once the
    default Space is placed, those pages and assets go to its Owner. `/api/host/*`,
    `/healthz`, `/readyz`, and public root `/metrics` stay on the stateless Host.
    Every other `/api/*` path and WebSocket upgrade goes to the Owner; `/api/me`
    answers `503` until that Owner is available. Scrape an Owner Pod directly
    with the metrics credential for Record and WebSocket gauges. `/internal/*`
    remains unavailable to public callers; the signed Gateway control route
    keeps its existing authentication and CIDR checks.

The Gateway reads the mode from its deployment configuration and resolves the
default Space id and Owner from the same PostgreSQL routing snapshot used for
every other Space. A move therefore uses the normal lease, drain, fencing,
`421 Misdirected Request`, validated `X-Neha-Owner-Addr`, and replayable-retry
path. An unplaced default Space answers `503` until an Owner is available.

The live seamless-release exercise requires the multi-Space Cluster overlay:
the single-origin overlay serves one Space, so it cannot host the client-free
Space that the Unattended Run gate needs. Validate the rendered SingleOrigin
manifests without Kind or Docker:

```bash
NEHA_CHAOS_DRY_RUN=1 NEHA_CHAOS_SINGLE_SPACE=1 deploy/k8s/chaos.sh
```

The PostgreSQL/S3 process suite from `just test-chaos` separately proves that
the real N-1 binary opens the database after expand.

## Public Pages

A Cluster deployment serves public read-only Page links on a dedicated origin
outside the deployment domain and its `<address>.<domain>` Space wildcard. Set
`NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` on every Gateway that may route a public
Page (the Edge Gateway and every Pool Gateway) and `NEHA_PUBLIC_PAGES_ORIGIN`
on every Host and Space process, or set the shared `NEHA_PUBLIC_PAGES_ORIGIN`
on all of them. The Gateway falls back to the shared variable when its own is
unset.

Every Cluster Page link is `/p/<space_id>/<token>`, and a public Bot template
link is `/t/<space_id>/<token>`, where `<space_id>` is the immutable Space id
from `host_spaces`; a Single-Space Cluster uses the same shape. The Gateway
resolves the id through the Cluster directory, answers `404` for a disabled,
deleted, or unknown Space, and forwards an active Space to its Owner Pod. The
ingress and TLS certificate for the public origin must point at the
`neha-gateway` Service; the public origin must not be the deployment domain or
any `<address>.<domain>` host, and startup refuses one that is. The public
origin serves only `/p/...` and `/t/...`, never the Console, a Space API, or
session cookies. [Pages](pages.md#public-read-only-link),
[Bot templates](bot-templates.md), and [Storage](storage.md#public-page-origin)
cover the links and configuration rules.

## Run more than one compute pool

A compute pool is an internal placement bucket for Spaces. Every deployment
starts with one pool called `default`. An operator can run several pools in one
Kubernetes cluster, or put a pool in another Kubernetes cluster that has its
own Space, Supervisor, Worker, and pool Gateway while keeping one PostgreSQL
database and one public origin. A Space stays in the pool it was created in.

### The client sees no pool

`compute_pool` is routing state, not product vocabulary. It is stored in
`host_spaces.compute_pool` for the Host and `cluster_nodes.compute_pool` for a
Space Pod. It never enters a public domain (a Space keeps
`<address>.<domain>`), an HTTP or WebSocket response, `SpaceView`,
`neha-wire`, the Web, Desktop, or Android source, the ordinary CLI, or the user
glossary in `CONTEXT.md`. Pool names match `[a-z0-9][a-z0-9-]{0,31}` and
default to `default`.

A client request never chooses a pool. The Host resolves a Space's pool from
PostgreSQL. The Gateway dials the local Owner Pod directly when the pool is in
`NEHA_LOCAL_COMPUTE_POOLS`; otherwise it forwards to the Pool Gateway entry in
`NEHA_COMPUTE_POOL_GATEWAYS`. A non-local pool without a mapping fails closed
with `503` instead of dialing a local Pod address.

### Configuration

| Variable | Process | Default | Meaning |
| --- | --- | --- | --- |
| `NEHA_COMPUTE_POOL` | Space, Host, Role::All | `default` | The compute pool this process or Space Pod belongs to. A SingleOrigin process fixes its only Space to `default`, so its pool must be `default`; a MultiSpace Role::All process may use one non-default pool while its list stays self-consistent. |
| `NEHA_COMPUTE_POOLS` | Host; Role::All equality check | `default` | Comma-separated pools new Spaces may be placed in. A Role::All process requires exactly `[NEHA_COMPUTE_POOL]`; a SingleOrigin process's default Space is always `default`. Removing a pool stops new placement; existing Spaces keep serving. |
| `NEHA_LOCAL_COMPUTE_POOLS` | Host, Gateway | `default` | Comma-separated pools whose Space Pod IPs this process dials directly. |
| `NEHA_COMPUTE_POOL_GATEWAYS` | Edge Gateway only | empty | Comma-separated `<pool>=<http(s)://url>` entries for remote pools. Repeating a pool rotates its URLs per request; a repeat of the same URL, a URL with a path, query, fragment, or userinfo, or a pool also listed as local refuses startup. |
| `NEHA_GATEWAY_POOL_ONLY` | Pool Gateway only | off | `1` or `true` enables a remote pure compute cluster Gateway: `NEHA_GATEWAY_ROOT_UPSTREAMS` may be empty, `NEHA_GATEWAY_SINGLE_SPACE_ADDRESS` must stay unset, and HostPlane and SingleOriginMetrics requests answer `404`. |

An unset variable uses the default, and the bundled manifests set the defaults
explicitly; do not put an empty value in a Deployment manifest. The Host
rejects an explicitly empty `NEHA_COMPUTE_POOL`, `NEHA_COMPUTE_POOLS`, or
`NEHA_LOCAL_COMPUTE_POOLS` value, a malformed pool name, or an empty list
item. A standalone Space treats an explicitly empty or blank
`NEHA_COMPUTE_POOL` as `default`; an invalid name still fails. The Gateway
treats a blank value as unset and ignores empty comma items, but refuses a
malformed pool name, a duplicate pool in
`NEHA_LOCAL_COMPUTE_POOLS`, a duplicate URL for one remote pool, or a pool
listed as both local and remote. Only the Edge Gateway holds
`NEHA_COMPUTE_POOL_GATEWAYS`: Host Pods receive no cross-cluster egress setting
and send remote-pool control through the local `NEHA_GATEWAY_URL`.

A SingleOrigin deployment fixes its only Space address to `default`, so it must
keep `NEHA_COMPUTE_POOL=default`; a MultiSpace Role::All process may use one
non-default pool as long as `NEHA_COMPUTE_POOLS` contains exactly that pool.

### One cluster, several pools

Several local pools need no cross-cluster route. They share the PostgreSQL
schema, the Host, the Gateway, and the Supervisor, while each pool runs its own
Space Deployment so its Spaces stay on its own Pods:

- Set the Host `NEHA_COMPUTE_POOLS` and `NEHA_LOCAL_COMPUTE_POOLS` to every
  local pool, for example `pool-a,pool-b`. The Host assigns new Spaces across
  those pools.
- Set the Gateway `NEHA_LOCAL_COMPUTE_POOLS` to the same list. Leave
  `NEHA_COMPUTE_POOL_GATEWAYS` empty and `NEHA_GATEWAY_POOL_ONLY` off.
- Run one Space Deployment per pool. Each sets `NEHA_COMPUTE_POOL=<pool>`,
  `NEHA_COMPUTE_POOLS=<pool>`, and `NEHA_LOCAL_COMPUTE_POOLS` to this cluster's
  local pools (the same list as the Host and Gateway), has its own Deployment
  name, and uses its own `app.kubernetes.io/name` selector label, for example
  `neha-space-pool-a` and `neha-space-pool-b`. The bundled Cluster overlay has
  one `neha-space` Deployment; a deployment-owned overlay adds the second one.
- Extend the `neha-system` Service selectors and the NetworkPolicies that
  currently name `app.kubernetes.io/name: neha-space` so they cover every
  pool's Space label. The `neha-workers`, Host, Gateway, and Supervisor
  selectors stay shared.

Each Space Deployment records its own Pods in `cluster_nodes.compute_pool`.
Maintenance, wake scanning, and channel polling filter by that pool, so a Pod
never opens, purges, or wakes another pool's Space. A Space Pod answers a
request for another pool with a bare `421`, and an owner address is returned
only for the same pool. Removing a pool from `NEHA_COMPUTE_POOLS` stops placing
new Spaces there; existing Spaces in that pool keep working.

Roll the release that understands compute pools to the Gateway before adding a
second local pool's Space Deployment. An N-1 Gateway reads every
`cluster_nodes` row without a compute-pool filter, so a cold Space's wake could
select a Pod from another pool. Since all pools are in this cluster the Pod is
reachable, but waking the wrong pool still answers `421`. Complete the Space
schema 46 contract before the Host starts assigning new Spaces to a
non-default pool. The Host itself refuses non-default-pool creation with `503`
while Space is below the fixed Space 46/46 baseline (minimum reader 46), Host
is below the fixed Host 15/15 baseline (minimum reader 15), or any active
`cluster_nodes` row reports a missing, unparseable, or schema-below-46
`app_version`. Same-schema patch Pods and later Space/Host schema rollouts
whose active nodes report schema 46 or newer are allowed. The user sees a
generic unavailable message and the Host logs the detailed reason; finish the
contract after the old Pods exit and before adding the pool.

### Several Kubernetes clusters

A remote compute pool runs in a second Kubernetes cluster with its own
`neha-space`, `neha-supervisor-k8s`, `neha-workers`, egress NAT, and pool-local
`neha-gateway`. The clusters share PostgreSQL and the same `NEHA_DOMAIN` and
`neha-gateway-secret`. They do not need a flat Pod network: Pod CIDRs may
overlap, because each Gateway loads `cluster_nodes` only for its
`NEHA_LOCAL_COMPUTE_POOLS` and reaches a remote pool through the URL map rather
than through a remote Pod IP.

| Setting | Edge cluster | Remote pool cluster |
| --- | --- | --- |
| Roles | Host, Edge Gateway, local Space Pods, Supervisor | Space Pods for one pool, Supervisor, Pool Gateway; no Host |
| Space `NEHA_COMPUTE_POOL` | `default` | `pool-b` |
| Host `NEHA_COMPUTE_POOLS` | `default,pool-b` | none |
| Host `NEHA_LOCAL_COMPUTE_POOLS` | `default` | none |
| Gateway `NEHA_LOCAL_COMPUTE_POOLS` | `default` | `pool-b` |
| Gateway `NEHA_COMPUTE_POOL_GATEWAYS` | `pool-b=https://pool-b.example.net` | empty; do not set it |
| Gateway `NEHA_GATEWAY_POOL_ONLY` | off | `1` |
| Gateway `NEHA_GATEWAY_ROOT_UPSTREAMS` | Host upstream | empty |
| Gateway `NEHA_GATEWAY_SINGLE_SPACE_ADDRESS` | as needed | unset |
| Gateway `NEHA_GATEWAY_TRUSTED_PROXIES` | this cluster's Pod CIDR and ingress range | must include the Edge source network and this pool cluster's Pod CIDR |
| NetworkPolicy | egress to the remote L4 endpoint on TCP 443 | ingress from the Edge source network on TCP 7337 |

The remote `https://` URL is the L4 endpoint, not a ClusterIP URL: terminate
TLS at that endpoint on port 443 and forward decrypted HTTP to the Gateway
Service on port 7337. The Gateway listens on plain HTTP 7337 and does not
terminate TLS.

The optional components in
[`deploy/k8s/overlays/cluster/saas-compute-pools/`](../deploy/k8s/overlays/cluster/saas-compute-pools/README.md)
show the exact patches for both sides. They are not part of the default
Cluster or cluster-single render.

1. Prepare the shared database with the release's expand Job before starting
   new Space Pods or a new Pool Gateway. A Gateway that reads the compute-pool
   columns before the expand fails closed instead of serving routes. See
   [PostgreSQL schema 58 and Host schema 17](#postgresql-schema-58-and-host-schema-17).
2. Give the remote pool cluster its PostgreSQL credentials, its own object
   store, Worker settings, and the same `neha-gateway-secret`. The Pool Gateway
   still needs `NEHA_DOMAIN`, `NEHA_DATABASE_URL`, the Gateway PostgreSQL role,
   and `NEHA_LOCAL_COMPUTE_POOLS=pool-b`.
3. Put the Pool Gateway behind an L4 TCP endpoint such as an NLB, PrivateLink,
   or a VPC private address that passes any `<space>.<domain>` `Host` header
   unchanged. Terminate TLS at the L4 endpoint (an NLB or PrivateLink TLS
   listener, or an L4 proxy) on port 443 and forward decrypted HTTP to the Pool
   Gateway Service on port 7337: the Gateway listens on plain HTTP 7337 and
   does not terminate TLS. Do not point an `https://` URL directly at a
   ClusterIP or Pod on port 7337. Do not use an L7 ingress that requires
   `SNI == Host` or rewrites the Host header. The Edge Gateway verifies the
   endpoint certificate against its OS trust store and never disables
   verification. Use `http://` only inside a private network you trust.
4. On the pool cluster, set `NEHA_GATEWAY_POOL_ONLY=1`, leave
   `NEHA_GATEWAY_ROOT_UPSTREAMS` empty, keep
   `NEHA_GATEWAY_SINGLE_SPACE_ADDRESS` unset, do not set
   `NEHA_COMPUTE_POOL_GATEWAYS`, and set the Space Pods to the remote pool.
   Remove the Host Deployment, Service, and PDB, the public Ingress and
   Certificate, and the ingress-controller allowance. Admit only the Edge
   source network to the Pool Gateway on TCP 7337; keep the in-cluster rules
   for local Space Pods, Supervisors, Workers, DNS, PostgreSQL, and the
   Supervisor's cluster API egress.
5. On the Edge cluster, set the Host `NEHA_COMPUTE_POOLS` to the local and
   remote pools, keep the Host and Gateway local pools to the local pool, map
   the remote pool in `NEHA_COMPUTE_POOL_GATEWAYS`, and allow Gateway egress
   only to the remote L4 endpoint on TCP 443.
6. Set the Pool Gateway `NEHA_GATEWAY_TRUSTED_PROXIES` to include both the
   source network that reaches it from the Edge Gateway and this pool
   cluster's Pod CIDR. Local Space Pods call `/internal/*` through the local
   Pool Gateway for wake, handoff, and control, so their Pod CIDR must stay
   trusted; the Edge source network is what makes forwarded
   `X-Forwarded-For`/`X-Forwarded-Proto` and `/internal/*` trustworthy. Use the
   Edge CIDR in the Pool Gateway ingress NetworkPolicy too. Add no public or
   unrelated range. When the L4 endpoint re-originates TCP, list the source
   CIDR the Pool Gateway Pod actually sees for the Edge path.
7. Roll out in this order: expand, Pool Gateway, Edge Gateway, remote pool
   Space Pods, contract, then the Host that adds the non-default pool to
   `NEHA_COMPUTE_POOLS`. The expand gives the new Gateways and Pods the
   compute-pool columns. The Pool Gateway must be ready before the Edge
   Gateway forwards to it. The Edge Gateway must be upgraded before any
   remote-pool Space Pod registers in `cluster_nodes`: an N-1 Gateway reads
   every `cluster_nodes` row without a compute-pool filter, so a cold Space's
   wake could select a remote Pod with an unreachable cross-cluster address,
   or with overlapping Pod CIDRs could dial a different pool's Pod at the same
   IP. The contract job refuses while any N-1 Cluster or Space Pod still
   registers in `cluster_nodes`; the operator must also make sure every N-1
   Host Pod has exited before running it. The contract advances Space to 58/58
   and Host to 17/17. After the old Pods exit, finish the contract and only
   then add the non-default pool to the new Host's `NEHA_COMPUTE_POOLS`. The
   Host enforces the fixed compute-pool baselines before creating any
   non-default-pool Space: it refuses with `503` while any active
   `cluster_nodes` row reports a missing, unparseable, or schema-below-46
   `app_version`, or while Space/Host are below Space 46/46 (minimum reader
   46) and Host 15/15 (minimum reader 15). Same-schema patch Pods and later
   schema rollouts whose active nodes report schema 46 or newer are allowed.
   The caller sees a generic unavailable message and the Host logs the detailed
   reason. Finishing the contract after the old Pods exit and before adding the
   pool keeps the rollout safe in both directions. A
   Space assigned to a remote pool without a reachable Pool Gateway also
   answers `503`; it does not fall back to a local Pod.

The common [Roll out a release](#roll-out-a-release) order is for a
single-pool release. A cross-cluster compute-pool deployment uses the order
above instead, because the Gateway must gain pool filtering before any remote
Pod registers, and the Host refuses non-default-pool creation while any active
Cluster Pod cannot prove schema 46 or Space/Host remain below the fixed 46/46
and 15/15 baselines; finish the contract after those Pods exit and before
adding the pool.

Each Gateway trusts its own cluster's Pod CIDR so local Host and Space Pods can
call `/internal/*` and send forwarded headers. On the remote Pool Gateway the
trusted list holds both this pool cluster's Pod CIDR and the Edge source range;
its ingress NetworkPolicy still admits only the Edge source range on TCP 7337,
because local Pods are already admitted by the Cluster overlay's in-cluster
rules. Do not add public or unrelated ranges. Do not trust a remote cluster's
Pod CIDR on the Edge Gateway: the clusters' Pod CIDRs may overlap, and Edge
forwards to the Pool Gateway by URL rather than by a remote Pod address.

Cross-pool control keeps the client contract:

- Fenced Owner control (`freeze` and `delete`) through `post_control` targets
  the exact owner Pod with `?target_pod=<pod_id>`, covered by the existing HMAC
  signature. If that Pod is gone, the target returns `503`; the Host falls
  back to a cold cleanup instead of treating the request as done.
- Wake, unfreeze, and cold `stop-workers` do not carry `?target_pod`: the
  Gateway routes them to the Space's current Owner, or for a cold
  `stop-workers` to a healthy Space Pod in the Space's own pool by rendezvous.
  A cold `stop-workers` answers `503` when that pool has none.
- A cold `member-provision` answers `503`. Other cold `freeze` and `delete`
  requests keep their `204` answer.
- The Gateway strips an external `X-Neha-Pool-Forwarded` header. It trusts the
  loop marker only from a trusted peer whose Gateway signature verifies, and
  answers `502` when a trusted forward would loop. A forged public header is
  ignored and stripped.
- A Space Pod answers a request for another pool with a bare `421`, and the
  owner address header is returned only when the node belongs to the Space's
  pool. Maintenance, wake scans, and Channel polling stay inside their pool.

### Troubleshoot compute pools

| Symptom | Check |
| --- | --- |
| A remote-pool Space answers `503` | Is the pool in `NEHA_COMPUTE_POOL_GATEWAYS`, is the Pool Gateway reachable, does the pool have a healthy Space Pod, and do the Edge egress and Pool Gateway ingress policies admit the endpoint and Edge source? |
| Pool Gateway answers `403` on `/internal/*` or forwarded headers look wrong | `NEHA_GATEWAY_TRUSTED_PROXIES` must include both the Edge source network and this pool cluster's Pod CIDR, or local Space wake/handoff calls are refused; the Edge CIDR also has to match the ingress policy. |
| WebSocket, Screen, or streaming works locally but drops across clusters | The endpoint is an L7 ingress requiring `SNI == Host` or rewriting the Host header, or it does not pass upgraded connections; use an L4 TCP endpoint. |
| A remote-pool request fails TLS or times out before reaching the Pool Gateway | The L4 endpoint must terminate TLS on 443 and forward decrypted HTTP to the Gateway Service on 7337. The Gateway itself listens on plain HTTP 7337 and does not terminate TLS; never point the `https://` URL directly at a ClusterIP or Pod on 7337. |
| A new Space lands in an unexpected pool | Read the Host `NEHA_COMPUTE_POOLS`. Removing a pool stops new placement; existing Spaces do not move. |
| Creating a Space in a non-default pool answers `503` | Check whether any active `cluster_nodes` row has a missing, unparseable, or schema-below-46 `app_version`, and whether Space is below 46/46 (minimum reader 46) or Host is below 15/15 (minimum reader 15). Same-schema patch Pods and later schema rollouts whose active nodes report schema 46 or newer are allowed. The caller gets a generic unavailable message; read the Host log for the detailed reason. |
| A Space answers `421` to every caller | The Space Pod's `NEHA_COMPUTE_POOL` does not match the Space row's `compute_pool`; only a Pod in the Space's pool may serve it. |
| Pool Gateway answers `404` at the root domain | Expected when `NEHA_GATEWAY_POOL_ONLY=1`: HostPlane and SingleOriginMetrics paths are unavailable there, while `/healthz`, `/readyz`, Space subdomains, and `/internal/*` remain. |
| A new Pod refuses the schema | Run the expand Job first; the new Gateways and Pods require the compute-pool columns from Space schema 46 and Host schema 15. |

## PostgreSQL schema 58 and Host schema 17

Space schema 39 retires and drops the 7 unused Space-local identity tables
(`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`,
`authenticators`, `passkeys`) and any lingering transitional `space_snapshots`
table from direct N-2 (`37 -> 39`) upgrades.

Space schema 40 adds the Hosted Compute ledger `compute_usage_records` and its
indexes. It is auxiliary: it never enters the record, and no projection
certifies it.

Space schema 41 records the target Computer of every projected action in
`run_actions.computer_id`, and schema 43 records the durable taint flag in
`runs.tainted` (formerly `proj_run_actions` and `proj_runs` before schema 54). Both are columns added idempotently on fresh and upgraded
databases. Space schema 42 adds the external channel tables
`channel_connections`, `channel_run_origins`, `channel_inbound_messages`, and
`channel_approval_tags`, plus their indexes. Space schema 44 adds
`background_processes`, the durable metadata of a Bot's background process that
outlives its Run. Space schema 45 adds the archive ledger
`computer_workspace_archives` with one row per Computer, its archive state,
generation, object key, SHA-256, and size. These tables are auxiliary: they
never enter the record, and no projection certifies them. Space schema 46 adds
`cluster_nodes.compute_pool` with the `cluster_nodes_compute_pool` index for
compute-pool placement; the SQLite Space schema bump records only the version
because `cluster_nodes` is PostgreSQL-only.

The expand Job installs any missing schema 37, schema 38, schema 40,
schema 42, schema 44, schema 45, schema 46, schema 54, schema 55, schema 56, schema 57, and schema 58 objects:
the 13 core business tables (`messages`,
`threads`, `files`, `runs`, `run_actions`, `approvals`,
`questions`, `pages`, `page_versions`, `compactions`,
`tasks`, `standing_firings`, `group_bot_activity`), the schema 38
auxiliary/billing tables (`run_reasoning`, `run_metadata`, `usage_records`,
`space_quota_policy`, `space_member_quotas`), the additive
`file_scopes` table, the schema 40
`compute_usage_records` ledger, the schema 42 external channel tables, the
schema 44 `background_processes` table, and the schema 45
`computer_workspace_archives` ledger, plus the schema 46
`cluster_nodes.compute_pool` column and its index. Schema 47 adds `events_at`
and the batched `SECURITY DEFINER` event-delete guards, schema 48 adds `commands.created_at` (`BIGINT NOT NULL DEFAULT 0`) plus its
concurrent `commands_created_at` index (`commands(space_id, created_at)`),
schema 49 adds `run_actions.screenshot_generation` (`BIGINT`),
`messages.bot_id` (`TEXT`, backfilled in bounded chunks for historical Bot
messages), and the concurrent partial index `standing_firings_admitted`
(`standing_firings(space_id, fired_at DESC) WHERE run_id IS NOT NULL`),
schema 50 adds the canonical `memories`, `vault_requests`, and `vault_uses`
tables plus the concurrent `tasks_group_thread`, `tasks_bound`,
and `tasks_assignee` indexes on `tasks`, schema 51 adds the 9
canonical core runtime entity tables (`bots`, `computers`, `computer_grants`,
`chats`, `groups`, `group_members`, `boards`, `board_grants`,
`standing_works`), schema 52 adds the remaining 18 canonical config,
consent, preference, and active-run entity tables (`space_settings`,
`space_users`, `providers`, `models`, `approval_rules`, `skills`, `mcps`,
`plugins`, `vault_entries`, `user_preferences`, `notification_mutes`,
`first_use_consents`, `script_run_consents`, `owner_computer_consents`,
`screen_generations`, `screen_moves`, `active_runs`, `active_run_entries`) plus
`questions.call_index`, `questions.answer_app_context_seq`,
`questions.answer_app_context_json`, and the concurrent
`questions_run` index (`questions(space_id, run_id)`), schema 53
retires the legacy `space_entities` KV table, schema 54 physically renames
all 14 remaining `proj_*` tables to their clean canonical names and drops the
legacy `runs.actions_json` column, schema 55 adds the nullable
`messages.files_json` column for a Message's ordered File list, schema 56 adds
the `page_public_links` projection table and its unique `page_public_links_token`
index, schema 57
adds the nullable `runs.finished_at` (`BIGINT`) column (backfilled from unpruned
`events` in bounded 5,000-row per-Space batches) plus three concurrent secondary
indexes (`messages_bot_chat`, `messages_handoff_chat`,
`file_scopes_author_chat`), and schema 58 adds the `library_pins` preference
table (`(space_id, user_id, scope_id, item_kind, item_id, pinned_at)`) storing
each User's pinned Files and Pages per Bot or Board Library scope.

When legacy `proj_*` tables are still present during `migrate-schema --expand`,
it runs a 4-phase zero-downtime rename protocol under the schema advisory lock: (1) creates
the 14 clean tables (PK-only, with forced RLS and runtime grants) plus forward
mirror triggers (`proj_* -> clean`) and an owner-only `_neha_v54_delete_log`
staging table with delete capture triggers, (2) keyset-backfills all existing
`proj_*` rows into the clean tables in bounded 5,000-row per-Space transactions
and replays `_neha_v54_delete_log` guarded by `AND NOT EXISTS`, (3) builds all
56 clean table indexes concurrently (`CONCURRENTLY`), and (4) attaches all 14
reverse mirror triggers (`clean -> proj_*`, supplying `'[]'` for
`proj_runs.actions_json`) and drops `_neha_v54_delete_log` and its capture
triggers.

The Job enables forced row-level security and restores the configured runtime
grants on every live Space table as well as any pre-contract retired Space
tables. It preserves existing Spaces, rows, and all pre-contract retired Space
tables (`space_snapshots`, the 7 Space-local identity tables,
`proj_message_cursors`, `space_entities`, and the 14 legacy `proj_*` tables)
plus the retired `proj_runs_standing_seq` index until contract.
It installs the owner-owned `neha_purge_space_events`, `neha_purge_space_events_batch`,
and `neha_prune_space_events` `SECURITY DEFINER` guards and keeps the
runtime role's direct `UPDATE` and `DELETE` on `events` so a live N-1 binary
can still purge an expired Space by direct `DELETE`.

After the expand Job, roll out the schema 58 Pods, wait for every N-1 Space Pod
to exit, and run the contract Job to finish any remaining `messages.bot_id` and
`runs.finished_at` backfills, tighten `neha_purge_space_events*` to draining
Spaces only (removing the legacy `neha.migration_resume` GUC bypass), drop the
schema 54 reverse mirror triggers on clean tables first, drop all retired Space
tables (the 7 Space-local identity tables, `proj_message_cursors`,
`space_entities`, all 14 legacy `proj_*` tables, and any lingering
`space_snapshots` table), drop all mirror trigger functions and the retired
`proj_runs_standing_seq` index, and advance the physical and minimum reader
versions to Space 58 / Host 17.

| Space state before expand | Space `version` after expand | Space `min_reader_version` after expand |
| --- | --- | --- |
| Schema 56 | 56 | 56 |
| Schema 57 | 57 | 57 |
| Schema 58 | 58 | 58 |
| Fresh database | 58 | 58 |

Run the schema 58 expand Job before you start schema 58 Pods. A Pod that starts without
the owner URL refuses admission when required schema 37, 38, 40, 42, 44, 45, 46,
48, 49, 50, 51, 52, 54, 55, 56, 57, or 58 objects (including bidirectional mirror triggers while
any `proj_*` table remains) or the three event-delete guard functions are
missing and names `migrate-schema --expand` as the repair.

The same expand Job prepares Host schema 17 without advancing an existing Host
baseline. Host schema 12 added `host_passkeys`, `host_authenticators`, and
`host_device_logins`, plus the Hosted Compute billing columns on
`host_deployment_config` and `host_space_credits` and the
`host_deployment_compute_usage` table. Host schema 13 adds
`host_account_identities`, the link table an external sign-in reads and writes.
Host schema 14 adds `space_invitations.recipient_identifier` and
`declined_at` with a partial recipient index, so a Space invitation may name
one Account as well as carry a reusable link; `neha migrate-db` copies those
three identity tables, the compute ledger, the identity links, and both new
invitation columns from the SQLite Host database to their PostgreSQL targets.
Host schema 15 adds `host_spaces.compute_pool`; `neha migrate-db` copies the
column when present and defaults it to `default` when an older SQLite source
lacks it. Host schema 16 adds `host_plugin_settings` for the Deployment plugin
directory and `host_mcp_oauth_clients` for Deployment OAuth clients;
`neha migrate-db` copies both tables when present and starts them empty when
an older SQLite source lacks them. Host schema 17 adds
`space_invitations.landing_kind` and `landing_id` so a Space invitation can
land a new Member on a Board or Group; `neha migrate-db` copies both columns
when present and leaves them `NULL` when an older SQLite source lacks them.

| Host state after expand | Host `version` | Host `min_reader_version` |
| --- | --- | --- |
| Fresh baseline | 17 | 17 |
| Existing Host schema 16 baseline | 16 | 16 |
| Existing Host schema 15 baseline with schema 16 and 17 objects | 15 | 15 |

Expand accepts Space versions 56 through 58 and Host versions 15 through 17.
Older Space (55 or earlier) and Host (14 or earlier) baselines are refused and
must first pass through an intermediate release. Expand changes no physical
version, global minimum reader version, or per-Space `meta.min_reader_version`.

A schema 58 Pod accepts only Space versions 56 through 58 with schema 37,
schema 38, schema 40, schema 42, schema 44, schema 45, schema 46, schema 48,
schema 49, schema 50, schema 51, schema 52, schema 54, schema 55, schema 56, schema 57, and schema 58 objects plus the
event-delete guard functions present.
Missing objects cause a refusal that names `migrate-schema --expand`.
Older baselines are refused without an implicit rebaseline to 58.

A schema 57 Pod can restart on 57/57 after expand (and a schema 56 Pod on
56/56). Both refuse 58/58 as too new.

Run the contract Job only after every N-1 Space and Host Pod has exited.
`neha migrate-schema --contract` verifies all expanded objects, valid clean
indexes, and event-delete guard functions are present and no active N-1 Space
Pod heartbeats, finishes any remaining `messages.bot_id` and `runs.finished_at`
backfills, drops reverse
mirror triggers on clean tables first, drops the 7 retired Space-local identity
tables, `proj_message_cursors`, `space_entities`, all 14 legacy `proj_*` tables,
any lingering `space_snapshots` table, all schema 54 mirror functions, and the
retired `proj_runs_standing_seq` index, advances `neha_schema` to 58/58,
`host_schema` to 17/17, and every Space's `meta.min_reader_version` to 58. It
also tightens `neha_purge_space_events*` to draining Spaces only (removing the
temporary `neha.migration_resume` GUC bypass retained during expand for N-1
tools) and revokes the runtime role's direct `UPDATE` and `DELETE` on `events`; from
then on the guards are the only runtime event-deletion paths. Background `events`
retention pruning activates once `neha_schema.min_reader_version >= 47`, and
`commands` receipt TTL pruning activates once `min_reader_version >= 48`.
Cold-Space purge commits a `draining = true` fencing tombstone on `space_leases`
first, then drains `events` (via `neha_purge_space_events_batch`) and all bulk
Space tables in bounded 5,000-row transactions while preserving the tombstone.
Both Jobs need `NEHA_PG_RUNTIME_ROLE` set to the runtime role whose grants they
adjust; the contract Job refuses to run without it instead of reporting a
finalized rollout whose runtime role can still mutate `events`.

An N Pod also refuses an unexpanded Host schema 16 database and a Host schema
15 database without its schema 16 and 17 objects. After expand, the Host
16/min16 or Host 15/min15 rows stay unchanged through repeated N Pod startups
until the contract Job advances them to 17/17.

The Host refuses to create a Space in a non-default compute pool while the
database is below the fixed compute-pool baselines — Space 46/46 (minimum
reader 46) or Host 15/15 (minimum reader 15) — or while any active
`cluster_nodes` row reports a missing, unparseable, or schema-below-46
`app_version`. The gate compares against those fixed lower bounds, not the
current release: same-schema patch Pods and a later Space/Host schema rollout
(for example Space 47/46 with a Host at 17/15) still allocate while their
active nodes report schema 46 or newer. A schema 45 or older Space binary has
no compute-pool guard and could otherwise serve a Space from another pool; the
Space 46 minimum reader baseline keeps it out. The Host fails closed with `503`
instead of silently placing the Space in `default`; the caller sees a generic
unavailable message and the detailed reason is in the Host log. After the old
Pods exit, complete the contract (Space 58/58 and Host 17/17 — a target below
Space 46/46 or Host 15/15 stays blocked) and then add the non-default pool to
`NEHA_COMPUTE_POOLS`.

Authenticator enrollment stays fenced during that expanded window. Start and
confirm return `schema_upgrade_required` until the physical Host baseline is
17/17, so an older Host binary cannot bypass a seed created by the new build.
A fresh Host 17 deployment, or a deployment whose contract has completed,
permits enrollment.

PostgreSQL has no `messages_fts` table. Instead, `migrate-schema --expand`
and fresh initialization ensure the `btree_gin` and `pg_trgm` extensions (resolving
each extension's installed schema via `pg_extension.extnamespace`, installing into
`public` only when absent) and build composite `(space_id, ...)` GIN trigram
indexes (`messages_text_trgm`, `files_name_trgm`, and
`file_scopes_name_trgm`) plus all 53 clean B-tree indexes (including
`standing_firings_admitted` and the schema 50 `tasks` lookup indexes
`tasks_group_thread`, `tasks_bound`, `tasks_assignee`), `events_at`
(`events(space_id, at)`), and `commands_created_at`
(`commands(space_id, created_at)`)
concurrently outside the migration transaction.
`LIKE ESCAPE '\'` search stays exact across both ASCII and CJK text.

Hot Space startup checks `events` boundaries in O(1) without scanning `events`,
replays lagging tails incrementally when `floor_seq <= projection_seq < last_seq`,
and fails closed if `meta.floor_seq > 0` requires a `seq=0` rebuild. Run
`neha db verify` offline to perform a full `events` window continuity check.

## Roll out a release

Treat the database change and the Deployment change as one release. Do not
start the new image before the expand Job commits.

1. Publish the new image and update the `images:` tag in
   `deploy/k8s/overlays/cluster/kustomization.yaml`,
   `deploy/k8s/overlays/cluster/jobs/expand/kustomization.yaml`, and
   `deploy/k8s/overlays/cluster/jobs/contract/kustomization.yaml`.
2. Apply the release's NetworkPolicies before the expand Job. An existing
   `default-deny` policy otherwise still omits the migration Job labels from
   the previous release:

    ```bash
    kubectl apply -f deploy/k8s/overlays/cluster/network.yaml
    ```

   That file holds the Cluster-only policies. The transfer-role policies in
   `deploy/k8s/base/network-policies.yaml` and the `neha-system`
   `allow-workers` role selector reach the cluster only when step 4 runs
   `kubectl apply -k deploy/k8s/overlays/cluster`.

3. Delete and recreate the expand Job, then wait for it:

   ```bash
   kubectl -n neha-system delete job neha-schema-expand --ignore-not-found
   kubectl apply -k deploy/k8s/overlays/cluster/jobs/expand
   kubectl -n neha-system wait --for=condition=complete job/neha-schema-expand --timeout=300s
   ```

4. Apply the overlay and roll the components in order. The Space must carry the
   new protocol and `NEHA_WORKER_IMAGE` before the Supervisor, and the Host
   shell follows the Space. Pause the Supervisor, Host, and Gateway, apply the
   overlay (which updates every template), let the Space finish, then resume
   the others:

   ```bash
   kubectl -n neha-system rollout pause deployment/neha-supervisor
   kubectl -n neha-system rollout pause deployment/neha-host
   kubectl -n neha-system rollout pause deployment/neha-gateway
   kubectl apply -k deploy/k8s/overlays/cluster
   kubectl -n neha-system rollout status deployment/neha-space --timeout=600s
   kubectl -n neha-system rollout resume deployment/neha-supervisor
   kubectl -n neha-system rollout status deployment/neha-supervisor --timeout=300s
   kubectl -n neha-system rollout resume deployment/neha-host
   kubectl -n neha-system rollout status deployment/neha-host --timeout=300s
   kubectl -n neha-system rollout resume deployment/neha-gateway
   kubectl -n neha-system rollout status deployment/neha-gateway --timeout=300s
   ```

   The Space, Host, and Gateway Deployments keep `maxUnavailable: 0` and surge
   a full replica set (`maxSurge: 100%`); the Supervisor rolls with
   `maxSurge: 1` and `maxUnavailable: 0`, so one replica stays Ready under the
   PDB. An old Space Pod keeps serving until its drain finishes. Measure the
   seamless-release gates below while clients stay connected and Runs are in
   flight.

   If the running Supervisor predates leader election, do not roll it this way:
   scale it to zero before applying the overlay as described in
   [Upgrading from a Supervisor without Leader Election](#upgrading-from-a-supervisor-without-leader-election).

   A cross-cluster compute-pool deployment overrides this single-pool
   pause-and-resume order. Use the order in
   [Several Kubernetes clusters](#several-kubernetes-clusters): expand → Pool
   Gateway → Edge Gateway → remote pool Space Pods → contract → Host. The Edge
   Gateway must be upgraded before any remote-pool Space Pod registers,
   because an N-1 Gateway has no compute-pool filter and could wake a cold
   Space onto a remote or wrong-pool Pod.

5. Once every N-1 Space and Host Pod has exited, run the contract Job to drop
   the retired Space tables (the 7 Space-local identity tables,
   `proj_message_cursors`, `space_entities`, the 14 legacy `proj_*` tables, and
   any lingering `space_snapshots` table) and advance the physical and minimum
   reader versions. Working directory archiving is gated on the fixed Space schema 45
   baseline, not on the contract; see
   [Archive silent working directories](#archive-silent-working-directories). Then clean up the
   completed migration Jobs:

   ```bash
   kubectl -n neha-system delete job neha-schema-contract --ignore-not-found
   kubectl apply -k deploy/k8s/overlays/cluster/jobs/contract
   kubectl -n neha-system wait --for=condition=complete job/neha-schema-contract --timeout=300s
   kubectl -n neha-system delete job neha-schema-expand neha-schema-contract --ignore-not-found
   ```

   Add a non-default pool to the Host `NEHA_COMPUTE_POOLS` only after this
   contract completes. The Host refuses to create a non-default-pool Space
   with `503 Unavailable` while any active `cluster_nodes` row reports a
   missing, unparseable, or schema-below-46 `app_version`, because an older
   Space binary has no compute-pool guard, or while Space/Host are below the
   fixed Space 46/46 (minimum reader 46) and Host 15/15 (minimum reader 15)
   baselines. Same-schema patch Pods and later schema rollouts whose active
   nodes report schema 46 or newer are allowed; any target below Space 46/46 or
   Host 15/15 stays blocked until the contract advances it to Space 58/58 and
   Host 17/17. The user sees a
   generic unavailable message and the Host logs the detailed reason; finish
   the contract after the old Pods exit and before adding the pool.

Let N be the new Space schema version and H be the new Host schema version. See
[Cluster](../specs/space/cluster.md) for expand-and-contract rollout principles
and run `neha migrate-schema --help` for CLI options.

The expand phase adds only backward-compatible objects. It leaves each physical
schema version unchanged. It also preserves every global and per-Space minimum
reader version.

Use the rollout order for the schemas in the release:

| Upgrade | Required order |
| --- | --- |
| Space-only | expand Job → Space rollout → contract Job |
| Host-only | expand Job → Host rollout → contract Job |
| Space and Host | expand Job → both rollouts → contract Job |

A Space-only upgrade keeps the Host at H. A Host-only upgrade keeps the Space at
N.

The contract Job accepts each dimension only in a supported expanded or
contracted state with all required objects present. It refuses any other gate
state and names `migrate-schema --expand` as the required phase.

Contract that advances either dimension refuses while an active N-1 Space Pod
heartbeats. Host Pods do not register in `cluster_nodes`, so finish the Host
rollout before contract.

After the checks pass, the contract Job drops reverse mirror triggers on clean
tables first, then drops the retired Space tables (the 7 Space-local identity
tables, `proj_message_cursors`, `space_entities`, the 14 legacy `proj_*`
tables, and any lingering `space_snapshots` table), mirror trigger functions,
and the retired `proj_runs_standing_seq` index, advances each expanded
dimension to its target (Space 58/58 and Host 17/17), and raises both minimum
reader versions. It also aligns each Space's `meta.min_reader_version` with the
global Space minimum. Schema 54 expand drops no live column or table (it only
removes its internal `_neha_v54_delete_log` staging table once bidirectional
mirror triggers are active).

A paused process can outlive its heartbeat. PostgreSQL fencing rejects its
writes after another Owner takes over. Confirm no old Pod remains scheduled
before running a destructive contract that drops a column or table.

### Upgrading from a Supervisor without Leader Election

The first Cluster upgrade from a Supervisor build that predates leader election
is not a rolling update. The old single-replica Supervisor does not read the
Lease, keeps its `/healthz` readiness probe `Ready` during a rollout, and clears
intent annotations without comparing the exact timestamp. With `RollingUpdate`
(`maxSurge: 1`), applying the Cluster overlay starts a new election-enabled Pod
before the old Pod terminates: the new Pod can acquire
`neha-supervisor-leader` and write while the old Pod also writes, and the
`neha-supervisor` Service selects both Pods. The two writers are not fenced
from each other, so concurrent creates, patches, deletes, and intent-annotation
clears can race on Worker Pods, PVCs, Jobs, and ConfigMaps.

Scale the old Supervisor to zero and wait for its Pod to disappear before
applying the new template:

```bash
kubectl -n neha-system scale deployment/neha-supervisor --replicas=0
kubectl -n neha-system wait --for=delete pod \
  -l app.kubernetes.io/name=neha-supervisor-k8s -n neha-system --timeout=90s
kubectl apply -k deploy/k8s/overlays/cluster
kubectl -n neha-system rollout status deployment/neha-supervisor --timeout=300s
```

`maxUnavailable: 0` and the `PodDisruptionBudget` govern rolling updates and
eviction; an explicit `scale --replicas=0` sets the Deployment replicas directly
and is not blocked by either. Wait for the Pod deletion rather than for the
Deployment, then apply the overlay so the static Lease, the `neha-system` Role
and RoleBinding, and the two-replica template exist before any new Pod starts.
The `cluster-single` overlay uses the same procedure.

If the same release also changes the Space protocol or `NEHA_WORKER_IMAGE`, roll
the Space to the new build and wait before applying the overlay that starts the
new Supervisor; the Space-before-Supervisor rule from step 4 still applies.

This step is needed only for the first upgrade from a pre-election Supervisor.
Once both replicas run a build that participates in the Lease, later Supervisor
updates use `RollingUpdate` and the PDB normally. The same scale-to-zero step is
required before rolling back to a pre-election build.
`deploy/k8s/chaos.sh` exercises only the PR-2-to-PR-2 Supervisor rolling update,
where both Pods participate in the Lease; it does not exercise this first
migration.

### Seamless release gates

A release is seamless when a client never sees it. The gates replace the former
budget of ten sampled 5xx responses; `deploy/k8s/chaos.sh` asserts them during
an upgrade, a rollback, and a node drain.

| Gate | Requirement |
| --- | --- |
| User-visible errors | `0` error prompts, forced reloads, "result uncertain" answers, or 5xx and 421 responses that outlive the client's own retry |
| Space handover | the old Pod's `1012` close to the new Pod's `hello` plus cursor resume takes at most 3 seconds, and no disconnect notice appears |
| Work | `0` Runs fail because of the release, the expected Model request and Action counts are exact, and no completed Model call or Action is repeated |
| Unattended Runs | `0` Runs stall; the old Owner releases the lease (its owner becomes NULL), a new Owner claims it, and the Run advances within 3 seconds of the release |

The old Pod keeps serving until its current single Model attempt or Action
finishes (at most 120 seconds), then releases the lease, removes the Space, and
only then sends `1012` to browser, Computer, and Viewer sockets. Browser clients
resume from their cursor, and a queued or resumed Run wakes on the new Owner.
The Kind exercise puts the Unattended Run in a second Space with no browser
subscription and no HTTP sampler; that client-free Space is what exercises the
fire-and-forget wake and the indexed wakeup fallback. Its Model harness records
every request, so the gate enforces exact foreground, edge-rollout, and
unattended Model request counts per round and rejects any repeated answered
request body.
The Space Pod template sets `terminationGracePeriodSeconds: 150` and a five
second `preStop` sleep for that handover. The `maxUnavailable: 0` rolling update
with `maxSurge: 100%` keeps a ready Owner throughout.

Gateway, Host, and Space Deployments surge a full replica set before they
remove one; the Supervisor surges one Pod (`maxSurge: 1`) with
`maxUnavailable: 0`. On a large cluster, lower `maxSurge` to `25%`-`50%` when
the surge would exceed PostgreSQL `max_connections`: every Space replica holds
a connection pool, so count the new Pods against the database limit. Keep
`maxUnavailable: 0`.

When Kubernetes terminates a Gateway or Host Pod, it marks the Pod `Terminating`
and removes it from Service `EndpointSlice`s before sending `SIGTERM`; the
five-second `preStop` sleep gives kube-proxy and ingress dataplanes time to
observe that removal before shutdown starts. Once `SIGTERM` arrives, `/readyz`
answers `503` while in-flight requests drain (polled every two seconds with one
allowed failure), while `/healthz` keeps answering `200`.

`cluster-single` serves the client shell from the Host and routes Space traffic
to the default Owner. Roll the Space first, then the Supervisor (with the new
`NEHA_WORKER_IMAGE`), then the Host, then the Gateway: the new shell never
reaches a Space that still runs the previous protocol, and the new Worker
channel never reaches a Space that still enforces the previous channel. The
Supervisor takes over a running Worker Pod that speaks the previous channel
version until the Worker idles out or resets; starting the new image first
would leave a Worker speaking a channel its Space does not accept.

A Compose deployment sets `stop_grace_period: 150s` for the Space service. A
systemd-managed Standalone Space needs `TimeoutStopSec=150`; the default
`TimeoutStopSec` kills the process before its drain finishes.

### Drain a node

The Cluster overlay includes PodDisruptionBudgets for Gateway, Host, Space, and
Supervisor. Keep one Gateway, one Host, at least two Space replicas, and one
Supervisor replica available during a planned drain. The Supervisor PDB keeps
the Standby Ready, so a drain can move one replica at a time while the surviving
Pod holds or acquires the Lease.

```bash
kubectl drain <node> --ignore-daemonsets --delete-emptydir-data --timeout=300s
# After maintenance:
kubectl uncordon <node>
```

From a killed Owner, expect the new Owner to serve after the 15-second lease
window, up to one second of Cluster polling, and activation time. The measured
process range is about 15–16 seconds. This is the separate killed-Owner
process (crash) gate, not a seamless-release gate: the 15–18 second figures
describe lease expiry and takeover, while the seamless-release gates above are
the 3-second handover and resume bounds.

A graceful drain can release the lease before expiry. Reviewed Kind drains took
about 0.8–2.0 seconds; a drain that cannot release the Owner still falls back
to the killed-Owner path above. Committed Events and Files survive. A client
replays from its last cursor. An interrupted Run resumes inside its Step at the
last completed tool index, not at the next Step.

Space Pods answer HTTP `/healthz` (liveness) and `/readyz` (readiness), so
Kubernetes stops routing to a Pod as soon as graceful drain starts or the
watchdog self-fences it. The probe reflects Pod liveness, draining, and fencing
state rather than per-Space availability.

A Pod that self-fences after missed heartbeats keeps answering `/healthz` while
it unloads its Spaces and re-registers under a fresh `pod_id`; its old
membership row stays until the 15-second heartbeat TTL expires, and `/readyz`
returns to `200` once the new identity is registered. `/healthz` answers `503`
only when an internal task has stopped or a fenced unload has wedged, so a
process supervisor restarts it instead of leaving a zombie Pod.

## Monitor

Scrape each Space process with `NEHA_METRICS_TOKEN` set. The Cluster counters
are:

- `neha_cluster_heartbeat_failures_total`
- `neha_cluster_watchdog_fences_total`
- `neha_cluster_lease_acquires_total`
- `neha_cluster_lease_releases_total`
- `neha_cluster_lease_fences_total`

Alert on heartbeat failures, Watchdog fences, repeated lease acquisition, and
fencing rejections. A fencing rejection on an old Owner is expected during a
takeover; the same rejection on the current Owner is not.

Read the Supervisor leader Lease to find the active replica:

```bash
kubectl -n neha-system get lease neha-supervisor-leader -o yaml
```

`spec.holderIdentity` names the current Leader. Alert when neither replica is
Ready, when the holder changes repeatedly, or when both replicas answer `/readyz`
with `503` because their Reflector cache is not synced. The Supervisor writes
structured `tracing` records for Reflector sync time and leader changes to its
Pod logs.

Use PostgreSQL for the current placement and expiry state:

```sql
SELECT pod_id, pod_addr, app_version, draining, last_heartbeat
FROM cluster_nodes
ORDER BY last_heartbeat DESC;

SELECT s.id, s.address, l.owner_pod_id, l.fencing_token, l.draining
FROM host_spaces s
JOIN space_leases l ON l.space_id::text = s.id
WHERE s.deleted_at IS NULL
ORDER BY s.address;
```

Also monitor pending Worker Pods and PVCs, reset Jobs, stale
`neha.start-intent` or `neha.reset-intent` annotations, and
`neha.purged=true` ConfigMaps. Monitor archive and restore transfer Jobs by
their `neha-archive-*` and `neha-restore-*` names and
`neha.archive-generation` or `neha.restore-generation` labels. The Space
metrics `neha_workspace_archive_bytes_total`,
`neha_worker_wake_duration_seconds`, and `neha_worker_wake_failures_total`
report archive volume and restore wakes.

## Troubleshoot

### The Supervisor does not become Ready

Check both Supervisor Pods and the Lease:

```bash
kubectl -n neha-system get pods -l app.kubernetes.io/name=neha-supervisor-k8s
kubectl -n neha-system get lease neha-supervisor-leader -o yaml
kubectl -n neha-system logs deployment/neha-supervisor --tail=100
```

A `403` on the Lease `get`, `update`, or `patch` means the
`neha-supervisor-leader` Role or RoleBinding is missing; re-apply the Cluster
overlay. A `403` on `watch` for Pods, Jobs, PersistentVolumeClaims, or
ConfigMaps means the `neha-workers` Role is stale. A `/readyz` answer of `503`
on both replicas while the Lease has a holder means the Reflector cache has not
finished its initial sync.

### The Supervisor Leader keeps moving

Read `spec.holderIdentity` from the Lease and the `tracing` leader-change lines
in both Supervisor Pod logs. Repeated changes point to API server latency,
clock skew between nodes, or a Watchdog that cannot renew within eight seconds.
Confirm the Supervisor can reach the API server through
`allow-supervisor-apiserver` and that the nodes run NTP.

### A Space returns 421 or a client cannot connect

Read the Owner from `space_leases`, then confirm that Pod appears in
`cluster_nodes` with a fresh heartbeat. A `421` names the current Owner in
`X-Neha-Owner-Addr` when another Pod already owns the Space, or omits that
header (a bare `421`) when the Space was just released or is still cold. The
Gateway validates a named address against active nodes before it caches or
retries it; on a bare or unknown-owner `421`, it clears its cached owner,
refreshes the routing directory once (cooldown-limited per Space and answering
Pod, single-flight), and routes to the refreshed Owner or wakes a non-draining
Pod via rendezvous hashing. Do not add Pod addresses to a static upstream list.

### A lease does not move

Check the old Pod's `last_heartbeat` and `draining` values. A draining Pod is
not preempted until it releases its Spaces. If the Pod is gone, wait for the
15-second window. If the row stays fresh, find the process or database session
that still renews it.

### The Watchdog unloads a Space

Look for failed heartbeats and database latency. The Watchdog fires after eight
seconds without a successful renewal, before the lease expires. Restore
PostgreSQL connectivity and let another Pod claim the Space. Do not disable
the Watchdog.

### An old Owner resumes after a pause

The database fencing token must reject its writes and Supervisor calls. A
resumed stale Owner should unload its local Spaces. If an old Owner can commit,
stop the rollout and inspect the lease token and the transaction fencing
assertion.

### A Pod refuses the schema

An N Pod accepts the N-1 physical baseline or the previous release's expanded
N-2 baseline only when all required objects exist. Otherwise it needs
`migrate-schema --expand`. An N-1 Pod after contract is too new and needs a
rollback or a restored backup. A physical contract is deliberately irreversible
without operator action.
Read both versions in the refusal and do not lower the gate by hand while old
Pods run.

### An archived working directory does not restore

A wake that fails with a missing restore route means the Supervisor is older
than the Space build; roll the Supervisor to the release build. The Computer
stays `archived` and can be woken again. A restore that fails its deadline or
checksum leaves a partial PVC; the Space deletes it and starts the next restore
generation on a later wake, pausing five minutes after three consecutive failed
attempts; an older Supervisor's `404` pauses attempts for one hour. A failed
archive leaves the original PVC intact and resets the persisted archive clock,
so the next attempt waits the idle window. Every
presigned upload or download URL is valid for 45 minutes; a failed or retried
transfer signs a fresh request on its next attempt.
Check the `neha-archive-*` and `neha-restore-*` Jobs, their one-shot Secrets,
and the Space logs for S3 authorization or checksum errors. If a transfer Job
cannot connect, confirm the S3 endpoint is allowed by `allow-transfer-https-*`
or `allow-cluster-transfer-object-store` and that the Job Pod carries
`neha.role=transfer`.

## Back up and restore

A Cluster backup has three required parts:

1. A consistent PostgreSQL snapshot or `pg_dump` of the Host and Space tables.
2. The S3 objects, including installed Plugin archives under `plugins/` and
   archived Workspaces under `workspaces/`.
3. The deployment KEK, stored separately from the database and object store.

Use native PostgreSQL and S3 snapshots when the platform supports them. A
logical backup can use `pg_dump` against a quiesced or replicated database. The
KEK is not in either data store. Losing it makes sealed Space master keys and
Vault values unreadable.

```bash
pg_dump --format=custom --file=neha.dump "$NEHA_PG_INIT_DATABASE_URL"
```

Restore in this order: create the empty database and bucket, restore the KEK to
the Secret, restore PostgreSQL, restore S3 objects, run the expand Job, then
start the Cluster. Verify a Space, a File, a Vault entry, and a Worker working directory
before you route traffic.

`neha migrate-db --data <path>` moves a stopped SQLite Home or deployment to
PostgreSQL. It is an offline logical migration, not the Cluster rolling-upgrade
command. Stop the source Space first and keep the source backup until the
target passes verification.

The target must be a fresh/current Space 58/min58 baseline with Host 17/min17,
or an expanded Space 57/min57 baseline that already has the schema 37, schema
38, schema 40, schema 42, schema 44, schema 45, schema 46, schema 47, schema
48, schema 49, schema 50, schema 51, schema 52, schema 54, schema 55, schema 56, schema 57, and schema 58 objects.
An expanded Host 16/min16 baseline, or an expanded Host 15/min15 baseline that
already has the Host schema 12, 13, 14, 15, 16, and 17 objects, is also accepted.
Other version matrices are refused before any row moves. The per-Space
`meta.min_reader_version` follows the target Space matrix. Because the archive
wakeup gate is fixed at Space schema 45, both the 58/58 and expanded 57/57
targets accept working directory archiving enabled and source ledger rows in `active`,
`archiving`, or `restoring` state during the v57 to v58 rolling upgrade. Both
write active archive deadlines only while archiving is enabled and keep
in-flight `archiving`/`restoring` resume deadlines even when it is off; a
source ledger holding only `archived` rows schedules no wakeup. Only a
historical target older than schema 45 is refused with
`migrate-schema --contract` first. The first Space open refreshes the deadline
from the ledger.

A source Host with a confirmed Authenticator requires a fresh Host 17/17
target. Dry-run, migration, and resume refuse expanded Host 15/15 or 16/16
before any target write; otherwise an older Host binary could serve the copied
seed with password-only sign-in.

`neha migrate-db` accepts a Space source at schema 57 or 58 and refuses schema
56 or older. It skips transitional `space_snapshots`, ephemeral `space_leases`,
ephemeral `space_worker_cleanups`, retired `proj_message_cursors`, retired
`space_entities`, and the 7 retired Space-local
identity tables (`tokens`, `sessions`, `device_logins`, `invitations`,
`invitation_notices`, `authenticators`, `passkeys`). Fresh Space migrations and large `--resume` runs (> 25,000 source rows)
copy rows in bounded chunked transactions (up to 500 rows per transaction) to
avoid long locks, WAL spikes, and `statement_timeout` failures on large Spaces,
and purge any partially committed chunks in bounded 5,000-row batches through
the owner connection if a copy, rebuild, or checksum verification fails. Small
`--resume` runs execute in a single atomic owner-connection transaction (under
`FORCE ROW LEVEL SECURITY` scoped to the Space) so a failed resume preserves
prior target rows without needing any runtime-role `events` delete bypass. A certified schema 57 or 58
source — including a pruned source (`meta.floor_seq > 0`) — on a 58/58 or expanded 57/57 target copies its rows, verifies sorted SHA-256 checksums
for `events` and every business table (including `file_scopes`),
the schema 38 auxiliary/billing tables, the schema 40 Hosted Compute ledger,
the schema 42 external channel tables, the schema 44 `background_processes`
table, the schema 45 `computer_workspace_archives` table, the schema 50
`memories`/`vault_requests`/`vault_uses` tables, the schema 51 Batch 1 core
runtime entity tables (`bots`, `computers`, `computer_grants`, `chats`,
`groups`, `group_members`, `boards`, `board_grants`, `standing_works`), the
schema 52 Batch 2 canonical entity tables (`space_settings`, `space_users`,
`providers`, `models`, `approval_rules`, `skills`, `mcps`, `plugins`,
`vault_entries`, `user_preferences`, `notification_mutes`,
`first_use_consents`, `script_run_consents`, `owner_computer_consents`,
`screen_generations`, `screen_moves`, `active_runs`, `active_run_entries`),
the schema 56 `page_public_links` table, and the schema 58 `library_pins`
table (starting `library_pins` empty when migrating a schema 57 source), and
rebuilds `space_next_wakeups` via bounded wakeup hydration without full genesis
replay. A
source missing any additive table/column rebuilds projections cleanly
on target; a pruned source (`meta.floor_seq > 0`) whose tables are not
certified must be upgraded to schema 58 before migrating. A Host schema 15, 16, or 17
source copies `host_spaces.compute_pool` values after validation; a source
without the Host schema 16 plugin tables starts them empty, and a source
without the Host schema 17 invitation landing columns leaves them `NULL`. FTS tables are skipped.

## Worker epoch tombstones

A purge leaves one `neha-space-epoch-<space_id>` ConfigMap with
`neha.purged=true`. The Supervisor rejects create, start, and reset for that
Space. Keep the tombstone.

Deleting the ConfigMap only from Kubernetes is unsafe. A delayed old-epoch
request could then create Worker resources after the purge. Safe reclamation
requires the Supervisor to compare the tombstone with the PostgreSQL
`space_leases.fencing_token` high-water mark and to prove that no old request
can arrive. This release does not perform that reclamation.

## Verify a change

Run the process suite against a disposable PostgreSQL 17 database:

```bash
eng/s3.sh up
curl -fsS -X PUT http://127.0.0.1:8333/chaos
NEHA_TEST_DATABASE_URL=postgres://postgres:neha@127.0.0.1:54370/postgres \
  just test-chaos
```

Run the three-node Kind rollout and drain exercise:

```bash
pnpm --dir ui run build
deploy/k8s/chaos.sh
```

The exercise builds `neha`, `neha-worker`, and `neha-supervisor-k8s` from the
current checkout and requires the built browser client (`ui/dist`) because it
samples the real `/assets/*` files; without `ui/dist` the script stops before
the cluster work.
The Kind script writes command output, a Pod timeline, WebSocket and HTTP
samples, lease and Model-request evidence, and the measured takeover interval
to the evidence directory. It filters session headers and other credentials
before it saves evidence.

The killed-Owner process gate requires ten takeover samples at or below
18 seconds. It allows an Automation to fire up to 18 seconds after its
scheduled time. The multi-Space Kind exercise holds the seamless-release gates:
no user-visible HTTP or protocol error, a Space handover of at most three
seconds, no failed or duplicated Run work, no stalled Unattended Run, and a
running Worker Pod that survives the Space and Supervisor rollouts. It creates
a second client-free Space for the Unattended Run, so the single-origin
overlay is dry-run validated only. An `undo` to a build without the drain and
`1012` behavior cannot meet the handover gate; the process suite is the N-1
binary compatibility gate.
