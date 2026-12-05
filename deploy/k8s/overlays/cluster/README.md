# Cluster overlay

This overlay runs two stateless Gateway replicas, two root-domain Host replicas,
three Space replicas, and the single Kubernetes Supervisor. It does not change
the SQLite single-active `base`, `kind`, or `production` overlays.

The overlay is a deployment template, not a running Kubernetes validation. Apply
it only after the following prerequisites are met:

1. Build and publish the `neha-app` binary with `--features postgres`. The Space
   image entrypoint already runs `neha serve`; each Deployment adds its role with
   `args`. Build the Kubernetes Supervisor separately from `crates/neha-supervisor-k8s`
   and publish it as `registry.example.com/neha/neha-supervisor-k8s:0.1.0`, or
   change the Supervisor image in `kustomization.yaml`. From the repository root:

   ```bash
   docker build -f deploy/k8s/supervisor.Dockerfile \
     -t registry.example.com/neha/neha-supervisor-k8s:0.1.0 .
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
   endpoints. Keep port 443 open to the S3 endpoint and port 5432 open to PostgreSQL.
5. Install cert-manager and the `neha-letsencrypt-dns01` ClusterIssuer, or replace
   the Certificate issuer. Replace the example registry and domain.

`NEHA_POD_ADDR` receives the Pod IP and port. Only Space Pods register Cluster
node addresses; Host Pods do not join `cluster_nodes`. The Gateway trusts
forwarded headers only from `NEHA_GATEWAY_TRUSTED_PROXIES`; replace the example
`10.42.0.0/16` with the cluster's Pod CIDR. The Space and Host use the same CIDR
for Gateway and direct Owner traffic.

The expand and contract Jobs live in separate `jobs/expand/` and
`jobs/contract/` kustomizations. Each uses the same `images:` entry as the
Deployments; update all three tags when publishing a release. The main overlay
contains no Jobs. Space readiness is a TCP probe, so it proves listener
availability rather than PostgreSQL, S3, or per-Space readiness.

The Gateway sends all root traffic to `neha-host`. Space subdomains and signed
internal requests go to the owner Pod selected from PostgreSQL. Worker channels
also enter through the Gateway because the Supervisor and Worker NetworkPolicies
point at `neha-gateway`.
