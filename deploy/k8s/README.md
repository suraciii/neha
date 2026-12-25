# Kubernetes baseline

This directory contains Kustomize bases for Neha deployments. The `base`,
`kind`, and `production` overlays run one Space process and one Kubernetes
Supervisor. The `cluster` overlay runs stateless Gateway and Host replicas,
three PostgreSQL-backed Space replicas, and two active/standby Kubernetes
Supervisor replicas.
The `cluster-single` overlay keeps that Cluster topology and serves one default
Space at the root origin.
The operator guide is [Cluster operations](../../docs/cluster.md).

The base, Kind, and production overlays run the unified single-Space runtime on
one domain backed by PostgreSQL (`neha-database` Secret; `overlays/kind` includes
a disposable PostgreSQL Deployment). Local blobs and Space files live on one
ReadWriteOnce PVC. The `cluster` overlay opts into multi-Space subdomains;
`cluster-single` keeps the stateless Cluster roles on one root origin. Worker
Pods run in a separate namespace and receive one PVC per Computer from the
Supervisor. The Supervisor also runs short-lived `neha.role=transfer` Jobs to
archive a silent Workspace to S3 or restore it on wake. The default
`NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` is `0`; [Cluster operations](../../docs/cluster.md#archive-silent-working-directories)
covers the switch, schema rollout, storage layout, and network policies.
The Cluster overlays default to the single `default` compute pool; the
`NEHA_COMPUTE_POOL`, `NEHA_COMPUTE_POOLS`, and `NEHA_LOCAL_COMPUTE_POOLS`
settings keep that default explicit, and
[Run more than one compute pool](../../docs/cluster.md#run-more-than-one-compute-pool)
covers local pools and the optional cross-cluster components.
For a cross-cluster pool, roll in this order: expand → Pool Gateway → Edge
Gateway → remote pool Space Pods → contract → Host. The Edge Gateway must gain
its compute-pool filter before any remote-pool Space Pod registers in
`cluster_nodes`. The Host refuses non-default-pool creation with `503` while
any active old `cluster_nodes` entry (a previous release's Cluster/Space Pod)
remains, or while Space/Host are not contracted to Space 46/46 (minimum reader
46) and Host 15/15 (minimum reader 15); the Host logs the detailed reason.
Finish the Space 46 / Host 15 contract after the old Pods exit and before
adding the pool. Each Gateway trusts its own cluster's Pod CIDR; the Pool
Gateway must also trust the Edge source network, while its ingress policy
admits only the Edge source network on TCP 7337.

## Layout

| Path | Purpose |
| --- | --- |
| `base/` | Namespaces, RBAC, Deployments, Services, Space PVC, and NetworkPolicies |
| `overlays/kind/` | Local images, the Kind StorageClass, and a disposable token |
| `overlays/production/` | Registry images, Kata, an EBS StorageClass, NGINX Ingress, and cert-manager DNS-01 |
| `overlays/cluster/` | PostgreSQL/S3/KEK Gateway, Host, and multi-Space overlay |
| `overlays/cluster/saas-egress-proxy/` | Optional component that narrows regular Worker egress to DNS, the Gateway, and one Egress Proxy; transfer Jobs keep direct S3 HTTPS |
| `overlays/cluster/saas-addons/` | Optional Worker image prepull and overprovision add-ons; never part of the default render |
| `overlays/cluster/saas-compute-pools/` | Optional Edge Gateway and remote Pool Gateway components for cross-cluster compute pools; never part of the default render |
| `overlays/cluster-single/` | The same Cluster roles with one root origin and default Space |
| `overlays/cluster/jobs/` | Explicit pre-upgrade expand and post-rollout contract Jobs |
| `chaos.sh` | Three-node Kind rolling-update and node-drain exercise |
| `supervisor.Dockerfile` | Non-root Kubernetes Supervisor image |
| `validate.sh` | Render, client dry-run, strict schema, and structural checks |
| `configure-production.sh` | Generate a production overlay with one consistent domain and cluster endpoints |
| `smoke.sh` | Kind cluster, image build, Supervisor contract, NetworkPolicy probes, and product-path smoke |
| `smoke-model/` | Deterministic OpenAI-compatible Model used only by the product-path smoke |
| `smoke/build-product-space-image.sh` | Build a preview Space image with the auditable smoke-only egress allowance |
| `smoke/cleanup.sh` | Shared parent/child resource manifest and idempotent cleanup helpers |
| `smoke/control-plane.sh` | Validate the single-IPv4 control plane and generate its narrowly scoped policy |

## Deployment prerequisites

The production overlay assumes Kubernetes 1.33 or later, NGINX Ingress,
cert-manager, the Kata RuntimeClass, and the EBS CSI driver. It uses one domain;
only the multi-Space overlays need a wildcard certificate. Replace the example
registry, domain, email, and DNS solver for another platform.

Before the first Space start, the PostgreSQL DBA must run `catalog-reader.sql`.
It creates the `neha_migrate_reader` role used by `migrate-db` through
`NEHA_PG_CATALOG_DATABASE_URL`. The role has no `BYPASSRLS`; Neha grants it
read-only catalog access with an explicit SELECT policy. The Neha schema owner
does not need `CREATEROLE`. The generated production overlay includes this SQL
file.

In `base`, `kind`, and `production`, the Space and Supervisor Deployments each
use one replica and `Recreate`. The Cluster overlay instead runs three Space
replicas and two active/standby Supervisor replicas with leader election,
`RollingUpdate` (`maxSurge: 1`, `maxUnavailable: 0`), a
`PodDisruptionBudget` (`minAvailable: 1`), and the static
`neha-supervisor-leader` Lease plus its `neha-system` Role and RoleBinding.
Keep the single-replica overlays on `Recreate`; a multi-replica Supervisor
requires the Cluster overlay's Lease and leader-election configuration. The
Supervisor's 45-second termination grace period covers its five-second
`preStop` sleep and 15-second in-flight operation drain with margin.

The Supervisor's write-intent safety depends on two deployment properties:

| Property | Required bound |
| --- | --- |
| Apiserver accepted-write visibility | At most 50 seconds from acceptance to a visible committed object |
| Node clock skew | At most 5 seconds, normally supplied by NTP |

The 50-second bound is a deployment prerequisite, not an upstream Kubernetes
guarantee. The apiserver `--request-timeout` default of one minute bounds a
request handler; it does not prove that an accepted write became visible within
50 seconds. Measure the target control plane and keep the bound under alerting.

The default intent window is 60 seconds: 5 seconds of preparation, a 50-second
apiserver submission bound, and a 5-second clock margin. The Supervisor refuses
a smaller window. A deployment that cannot meet the bound must stop writes and
repair the control plane; increasing the window only delays conflict detection.

Worker PVCs use `volumeBindingMode: WaitForFirstConsumer`. EBS volumes are
zonal and can attach only in their original AZ. `WaitForFirstConsumer` avoids
binding before scheduling but does not make EBS cross-AZ. Use zone-aware
per-AZ node groups, or replicate and restore the volume in the target AZ. The baseline's public
egress policies implement the `auto` and `open` modes. A `restricted` deployment
must remove `allow-public-ipv4` and `allow-public-ipv6` from `neha-workers`; the
current Supervisor protocol has no per-Worker egress-mode selector. Compose the
optional
[`overlays/cluster/saas-egress-proxy/`](overlays/cluster/saas-egress-proxy/README.md)
component to remove both policies and route regular Worker egress through one
Egress Proxy on TCP 3128 instead; [Cluster operations](../../docs/cluster.md#saas-egress-hardening-optional)
describes the proxy and NAT gateway requirements, and `tests/audit.py` validates
the result fail-closed. Transfer Jobs are not selected by the component: they
keep DNS and direct TCP 443 to the object store, with no Gateway or proxy path.

The cluster CNI must enforce `NetworkPolicy`. A successful apply validates the
API objects, not packet filtering.
The Space accepts Worker channels only from regular Worker Pods in
`neha-workers` (`neha.worker=1` with `neha.role` not `transfer`); the Worker
egress policy alone cannot admit that ingress. Transfer Jobs carry
`neha.worker=1` and `neha.role=transfer`; they reach only DNS and the object
store on TCP 443, with no Gateway or Space TCP 7337 path and no Egress Proxy.
The `neha-system` `allow-workers` ingress rule excludes them at the target too.
The Supervisor's apiserver egress is limited to the configured API Service CIDR
and control-plane endpoint. Replace the production documentation CIDRs before
apply.

## Production configuration

1. Generate a configured overlay outside the repository:

   ```bash
   deploy/k8s/configure-production.sh neha.example.net registry.example.net/neha \
     10.42.0.0/16 ops@example.net /tmp/neha-k8s-production \
     10.96.0.1/32 192.0.2.11/32
   ```

   The script asserts that the Ingress, Certificate, Space environment, probe
   Host, and Supervisor domain all match. The Cluster configuration accepts
   Ingress Controller IPs and CIDRs, not hostnames.
2. Install cert-manager and create `neha-route53-credentials` with
   `access-key-id` and `secret-access-key`, or configure the solver for IRSA.
3. Create the shared Supervisor token and PostgreSQL credentials after the namespaces exist:

   ```bash
   kubectl apply -f base/namespaces.yaml
   kubectl -n neha-system create secret generic neha-supervisor-token \
     --from-literal=token="$(openssl rand -hex 32)"
   kubectl -n neha-system create secret generic neha-database \
     --from-literal=runtime-url="postgres://neha_runtime:<password>@<pg-host>:5432/neha" \
     --from-literal=init-url="postgres://neha_owner:<password>@<pg-host>:5432/neha"
   ```

   Update `allow-space-postgres` in `base/network-policies.yaml` to match your
   PostgreSQL endpoint CIDR, and run initial schema setup before starting the
   Space (or supply `NEHA_PG_INIT_DATABASE_URL` once on first start).

4. Build and publish the Space, Worker, and Supervisor images from one checkout.
   Reset Jobs reuse the Worker image, which provides `/bin/sh` and GNU `find`;
   archive and restore transfer Jobs reuse the same Worker image for
   `--internal-archive-pack` and `--internal-archive-unpack`. Every node must be
   able to pull the Worker image.
5. Apply the generated overlay and wait:

   ```bash
   kubectl apply -k /tmp/neha-k8s-production/overlays/production
   kubectl -n neha-system rollout status deployment/neha-supervisor
   kubectl -n neha-system rollout status deployment/neha-space
   ```

On first start, open the printed `Setup: https://<domain>/setup#<token>` link.
The first Account becomes Space Owner and Operator, and setup creates the
default Space in one step. The old flat Space home is refused; archive it and
start with an empty data root.

The Space image must implement the Supervisor protocol in
`crates/neha-supervisor-k8s` (including `X-Neha-Epoch`, reset polling, and
`keep_data`; see [`specs/computer/worker.md`](../../specs/computer/worker.md)
for the Worker lifecycle boundaries).

## Kind

The Kind overlay uses local `neha-space:dev`, `neha-worker:dev`, and
`neha-supervisor-k8s:dev` images. Its token is public and disposable.
Reset Jobs reuse the Worker image, which provides `/bin/sh` and GNU `find`.

```bash
deploy/k8s/smoke.sh
```

The script creates or reuses a cluster named `neha-t3-2`. Every `kubectl` call
uses the run's explicit kubeconfig and Kind context. The EXIT trap deletes only
resources recorded as created by that run. Set `KIND_CLUSTER_NAME` or
`EVIDENCE_DIR` to override the evidence root. Set `SKIP_BUILD=1` to reuse images
already built locally.

The Kind overlay grants the Kubernetes API Service. The smoke discovers the
control-plane address and port from the locked context's EndpointSlice and
validates the single-IPv4 topology before the first apply. It then patches the
Supervisor policy with `/32` rules for this run. Created resources
are appended to a run-local manifest shared by parent and child shells. The
product stage explicitly deletes its session-bearing CLI Pod and Service on
both success and failure.
The smoke baseline supports exactly one ready IPv4 control-plane endpoint.
IPv6 or multiple ready endpoints fail before the policy is generated or applied.

Each run writes a unique evidence directory with the Git SHA, image digests,
resource IDs, and exit code. Session headers and handoff codes stay in a 0700
temporary directory and are filtered before evidence. Generic logs are filtered
at exit. Directories are set to 0700 and files to 0600.

### How the product smoke works

The product stage uses the real CLI to create a Bot, send a Message, allow the
shell action when asked, and read the shell result from the Run. The Space wakes
and stops the Worker, resets it, soft-deletes and restores the Space, and wakes
the Worker again. The restored Workspace must still contain the proof file. Purge is an
explicit `keep_data=false` Supervisor call after the second soft delete; it is
not the seven-day timer.

The fake Model Provider runs inside the cluster. Product multi-Space egress
rejects private provider addresses, so the smoke builds a dedicated Space image
with one narrow hostname allowance for
`neha-smoke-model-*.neha-system.svc.cluster.local`. The complete harness diff is
written to the evidence directory. This patch never enters product code. The
same method applies to the final main rebuild after T1-3 lands.

```bash
deploy/k8s/smoke/build-product-space-image.sh <commit> neha-space:product-smoke \
  /tmp/neha-product-harness.diff
SPACE_IMAGE=neha-space:product-smoke deploy/k8s/smoke.sh
```

## Validation

```bash
deploy/k8s/validate.sh
```

The script needs `kubectl` and Python 3 with PyYAML. When `kubeconform` is on
`PATH`, it also validates every rendered resource against strict Kubernetes
1.33 schemas and the cert-manager CRD schemas. `KUBECTL`, `KUBECONFORM`, and
`PYTHON` override tool paths.

`just test-deploy` also runs the rendered Cluster audit in `tests/audit.py`.
That audit needs `kubectl` (for `kubectl kustomize`) or `kustomize`, plus PyYAML.
Standalone `just test-deploy` prints an explicit skip when those optional local
tools are absent; CI installs them and enforces the audit. The rendered-directory
mode that `validate.sh` invokes remains mandatory.
The audit also checks the Supervisor readiness/drain fields, leader-election
RBAC, the leader Lease, the Supervisor PDB and forwarding policy, and the
optional `saas-addons` directory, including that the default overlays never
render those add-ons. It checks the compute-pool defaults and pool-name
validation, renders both `saas-compute-pools` components to verify the Edge
egress and Pool Gateway ingress contract, and verifies the default overlays
never include those components.

When a cluster is reachable, the script also runs
`kubectl apply --dry-run=client --validate=false` for every overlay. The
production dry-run needs the cert-manager CRDs installed in that cluster.
Without a cluster, the script reports that step as skipped and still runs the
strict schema and structural checks.

## Operations

The scale-to-zero upgrade below applies to the single-active `base`, `kind`,
and `production` overlays. The `cluster` overlay uses the expand, rolling
update, and contract procedure in [Cluster operations](../../docs/cluster.md).
For the Cluster overlay's first upgrade from a Supervisor without leader
election, scale `deployment/neha-supervisor` to zero and wait for its Pods to
be deleted before applying the overlay; see
[Upgrading from a Supervisor without Leader Election](../../docs/cluster.md#upgrading-from-a-supervisor-without-leader-election).
Otherwise the old and new writers run together without mutual fencing.

Monitor these signals:

- PVCs with `neha.start-intent` or `neha.reset-intent` annotations older than the
  intent window.
- ConfigMaps with `neha.purged=true`; each purged Space retains one tombstone.
- Reset Jobs and PVC reset annotations in `running` or `failed` state.
- Pending Worker Pods and PVCs that cannot bind in the scheduled zone.
- Active archive and restore transfer Jobs (`neha-archive-*`, `neha-restore-*`),
  their one-shot `neha-xfer-tok-*` Secrets, and Jobs past their archive
  30-minute or restore 300-second deadline.
- Archived Workspaces that cannot restore because the Supervisor is older than
  the Space build or the S3 endpoint is not allowed on TCP 443.
- Apiserver accepted-write visibility and node clock skew against the bounds
  above.

For an upgrade, stop new writes and wait for active Runs and Supervisor intents
to finish. Scale the Space to zero and wait for its Pod to disappear. Scale the
Supervisor to zero and wait for its Pod to disappear. Apply the new manifests,
then restore one Space replica and one Supervisor replica. A cluster that ran an
unreleased build must complete this drain before it upgrades; do not rely on a
rolling overlap.
