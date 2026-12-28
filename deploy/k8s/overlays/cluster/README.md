# Cluster overlay

This overlay runs two stateless Gateway replicas, two root-domain Host replicas,
three Space replicas, and two active/standby Kubernetes Supervisor replicas. It
does not change the single-active Standalone `base`, `kind`, or `production`
overlays.

The overlay is a deployment template, not a running Kubernetes validation. Apply
it only after the following prerequisites are met:

1. Build and publish the `neha-app` binary with `--features postgres`. The Space
   image entrypoint already runs `neha serve`; each Deployment adds its role with
   `args`. Build the Kubernetes Supervisor separately from `crates/neha-supervisor-k8s`
   and publish it as `registry.example.com/neha/neha-supervisor-k8s:dev`, or
   change the Supervisor image in `kustomization.yaml`. From the repository root:

   ```bash
   docker build -f deploy/k8s/supervisor.Dockerfile \
     -t registry.example.com/neha/neha-supervisor-k8s:dev .
   ```
2. Create the `neha_gateway` PostgreSQL role before schema initialization. See
   [Gateway routing role](../../../../docs/storage.md#gateway-routing-role).
3. Create these Secrets in `neha-system`:

   | Secret | Keys |
   | --- | --- |
    | `neha-database` | `runtime-url`, `gateway-url`, `init-url` |
   | `neha-gateway-secret` | `secret` |
    | `neha-host-key` | `key` |
    | `neha-operator-token` | `token` |
   | `neha-kek` | `kek` |
   | `neha-storage` | `access-key-id`, `secret-access-key` |
   | `neha-supervisor-token` | `token` |

4. Replace the S3 bucket and endpoint in `configmap.yaml`. Replace the
   documentation CIDRs in `network.yaml` with the PostgreSQL and object-store
   endpoints, including both `allow-cluster-object-store` and
   `allow-cluster-transfer-object-store`. Keep port 443 open to the S3 endpoint
   and port 5432 open to PostgreSQL. The `neha-storage` credentials need object
   read, write, list, and delete access under the Space prefix.

   Both `neha-host` and `neha-space` mount this ConfigMap at
   `/data/config.toml`. A `[plugins]` section or `[[mcp.oauth_clients]]` entries
   in it are read by each Pod independently, so any variable named by
   `client_secret_env` must be present on **both** Deployments from one shared
   Secret. Alternatively save the plugin catalog and OAuth clients in Console:
   PostgreSQL then holds the single source of truth and Space Pods need neither
   the seed section nor its secret environment. See
   [Plugin and OAuth client seeds](../../../../docs/cluster.md#plugin-and-oauth-client-seeds).
5. Install cert-manager and the `neha-letsencrypt-dns01` ClusterIssuer, or replace
   the Certificate issuer. Replace the example registry and domain.
6. Provide a `neha-rwo` StorageClass with
   `volumeBindingMode: WaitForFirstConsumer`, or set
   `NEHA_WORKER_STORAGE_CLASS` to the name you use. The overlay does not create
   the StorageClass. `WaitForFirstConsumer` avoids binding before scheduling but
   does not make a zonal volume cross-AZ.
7. Install a sandboxed Worker RuntimeClass such as Kata Containers or gVisor.
   The baseline sets `NEHA_WORKER_RUNTIME_CLASS=kata`; change it to the installed
   RuntimeClass name.

`NEHA_POD_ADDR` receives the Pod IP and port. Only Space Pods register Cluster
node addresses; Host Pods do not join `cluster_nodes`. The Gateway trusts
forwarded headers only from `NEHA_GATEWAY_TRUSTED_PROXIES`; replace the example
`10.42.0.0/16` with the cluster's Pod CIDR. The Space and Host use the same CIDR
for Gateway and direct Owner traffic.

The overlay defaults to the single `default` compute pool. The Host and Gateway
set `NEHA_COMPUTE_POOLS` and `NEHA_LOCAL_COMPUTE_POOLS` to `default`, the Space
Deployment sets `NEHA_COMPUTE_POOL` and `NEHA_COMPUTE_POOLS` to `default`, and
the Gateway sets an empty `NEHA_COMPUTE_POOL_GATEWAYS` with
`NEHA_GATEWAY_POOL_ONLY=0`. A single cluster with several pools lists every
pool in the Host and Gateway local lists and adds one Space Deployment per
pool; a remote pool uses the optional
[`saas-compute-pools/`](saas-compute-pools/README.md) Edge Gateway and Pool
Gateway components. See
[Run more than one compute pool](../../../../docs/cluster.md#run-more-than-one-compute-pool).
For a cross-cluster pool, roll expand → Pool Gateway → Edge Gateway → remote
pool Space Pods → contract → Host. The Edge Gateway must be upgraded before a
remote-pool Space Pod registers in `cluster_nodes`, because an N-1 Gateway has
no compute-pool filter. The Host refuses non-default-pool creation while any
active old `cluster_nodes` entry remains or Space/Host are not contracted to
Space 46/46 and Host 15/15; finish the contract after the old Pods exit and
before adding the pool. The Pool Gateway's
`NEHA_GATEWAY_TRUSTED_PROXIES` includes both its own Pod CIDR and the Edge
source network; its ingress policy still admits only the Edge source network
on TCP 7337.

Workspace archiving stays off until a deployment sets
`NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` to `7` or `14` on the `neha-space`
Deployment; the base default is `0`. The Supervisor RBAC already covers the
archive and restore transfer Jobs and their one-shot Secrets, and the Supervisor
holds no S3 or PostgreSQL credentials. The base `allow-transfer-https-ipv4` and
`allow-transfer-https-ipv6` policies allow public TCP 443 only and exclude
private, CGNAT, link-local, metadata, loopback, unspecified, IPv4-mapped, and
NAT64 ranges. The Supervisor-created transfer Jobs match neither `allow-space`
nor the `neha-system` `allow-workers` ingress selector. See
[Archive silent working directories](../../../../docs/cluster.md#archive-silent-working-directories)
for the transfer Job contract, failure semantics, and the schema 45 and 46
rollout gates.

The expand and contract Jobs live in separate `jobs/expand/` and
`jobs/contract/` kustomizations. Each uses the same `images:` entry as the
Deployments; update all three tags when publishing a release. The main overlay
contains no Jobs. Space Pods serve HTTP `/healthz` and `/readyz` probes so
Kubernetes observes draining and watchdog self-fencing directly.

The Supervisor pair shares the static `neha-supervisor-leader` Lease in
`neha-system`. The overlay also creates its Role and RoleBinding (`get`,
`update`, and `patch` on the named Lease only), the Supervisor
`PodDisruptionBudget` (`minAvailable: 1`), and the
`allow-supervisor-to-supervisor` and `allow-supervisor-from-supervisor`
policies for TCP 8787. The Supervisor ServiceAccount gets `watch` on Pods,
Jobs, PersistentVolumeClaims, and ConfigMaps in `neha-workers` for its
Reflector cache. Supervisor Pods expose `/healthz` for startup and liveness and
`/readyz` for readiness; both replicas stay Ready while their Reflector cache is
synced and they are not draining, and a Standby forwards requests to the Leader.
Set `NEHA_SUPERVISOR_LEADER_ELECTION=true` only in a Cluster overlay; the
single-active overlays leave it off.

## First upgrade from a pre-election Supervisor

The first Cluster upgrade from a Supervisor build that predates leader election
is not a rolling update. Scale the old single replica to zero and wait for its
Pod to be deleted before applying the overlay:

```bash
kubectl -n neha-system scale deployment/neha-supervisor --replicas=0
kubectl -n neha-system wait --for=delete pod \
  -l app.kubernetes.io/name=neha-supervisor-k8s -n neha-system --timeout=90s
kubectl apply -k deploy/k8s/overlays/cluster
```

Otherwise the old Pod (whose `/healthz` readiness stays Ready and which does not
participate in the Lease) and a new election-enabled Pod write without mutual
fencing, and the Service selects both. The `maxUnavailable: 0` strategy and the
PDB do not block an explicit scale to zero. This applies only to that first
migration and to a rollback to a pre-election build; after both replicas run the
leader-election build, Supervisor updates use the rolling update and PDB. See
[Upgrading from a Supervisor without Leader Election](../../../../docs/cluster.md#upgrading-from-a-supervisor-without-leader-election)
for the full sequence and the Space-before-Supervisor rule.

`saas-addons/` holds optional Worker image-prepull and overprovision manifests.
It is not a resource of this overlay; apply it separately with
`kubectl apply -k deploy/k8s/overlays/cluster/saas-addons`, or compose it in a
deployment-owned kustomization. See
[Cold-start add-ons](../../../../docs/cluster.md#cold-start-add-ons-optional).
`saas-host-egress/` is an optional Component for public Host HTTPS; it is not
part of the default `cluster` or `cluster-single` render. See
[Optional SaaS Host egress](saas-host-egress/README.md) for composition, the
opt-in SMTP 465/587 example, and rollback.
`saas-compute-pools/` holds the optional Edge Gateway and remote Pool Gateway
components for cross-cluster compute pools. It is also not a resource of this
overlay; see
[Cross-cluster compute pools](saas-compute-pools/README.md).

On upgrade, apply the release's `network.yaml` before the expand Job so an
existing `default-deny` policy admits the Job labels. Applying the full overlay
first would start new Pods before the schema expand phase completes.

The public edge is two Ingresses: `neha-gateway` caps ordinary request bodies
at 110 MiB, and `neha-gateway-import` streams the exact Operator-only
`/api/host/admin/spaces/import` route without a body cap. When you replace or
patch the bundled Ingress, patch or delete both together; patching only
`neha-gateway` leaves root imports on 110 MiB, so they fail with 413. The
`cluster-single` overlay deletes `neha-gateway-import` because SingleOrigin
rejects every Space import.

The Gateway sends all root traffic to `neha-host`. Space subdomains and signed
internal requests go to the owner Pod selected from PostgreSQL. Worker channels
also enter through the Gateway because the Supervisor and Worker NetworkPolicies
point at `neha-gateway`.

For a Hosted single-Space Cluster, use the adjacent `../cluster-single/`
overlay. It keeps these NetworkPolicies, probes, rolling-update settings, and
stateless roles, needs no transitional role flag, and routes non-Control-Plane
root traffic to the default Space Owner on one domain.
The Space-to-Space NetworkPolicies admit direct `Owner::Remote` control to the
Owner Pod's `pod_addr:7337`; that path does not traverse the Gateway.

Host Pods mount no S3 Secret and receive no Supervisor token. When
`NEHA_MAIL_URL` is enabled on the Host, add a `neha-host` egress NetworkPolicy
for the mail provider's HTTPS destination on TCP 443; with `NEHA_SMTP_URL`,
allow the relay's submission port instead (TCP 465 for implicit TLS, TCP 587 for
STARTTLS). The default overlay does not add public egress for the Host; see the
[optional Host egress component](saas-host-egress/README.md) for a fail-closed
public TCP 443 policy and SMTP example, and the
[Cluster operations guide](../../../../docs/cluster.md#prerequisites) for the
StorageClass/RuntimeClass prerequisites.
