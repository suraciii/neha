# Remote Pool Gateway component

This Kustomize component turns the Cluster overlay into a pure compute cluster
for one remote pool. It is not part of the default `cluster` or
`cluster-single` render.

- `gateway-patch.yaml` sets `NEHA_GATEWAY_POOL_ONLY=1`, clears
  `NEHA_GATEWAY_ROOT_UPSTREAMS`, sets `NEHA_LOCAL_COMPUTE_POOLS=pool-b`, and
  keeps no remote-pool map. Its `NEHA_GATEWAY_TRUSTED_PROXIES` contains both
  this pool cluster's Pod CIDR and the Edge source network.
- `space-patch.yaml` puts the Space Pods in `pool-b`.
- `pool-ingress-policy.yaml` admits only the Edge source network on TCP 7337.
  In-cluster Space, Supervisor, and Worker ingress stays on the Cluster
  overlay's existing rules.
- The delete patches remove the Host Deployment, Service, and PDB, the public
  Ingress and Certificate, and the ingress-controller allowance.

Replace the example pool name `pool-b`, the Edge source CIDR
`198.51.100.0/24`, and the pool Pod CIDR `10.244.0.0/16` with the real values.
The Gateway listens on plain HTTP 7337 and does not terminate TLS: expose it
only through an L4 endpoint that terminates TLS on 443 and forwards to the
Gateway Service on 7337.
The Pool Gateway must trust its own Pod CIDR because local Space Pods call
`/internal/*` through it for wake, handoff, and control; it must trust the Edge
source network for forwarded requests and Edge-side `/internal/*`. Add no
public or unrelated range. Keep the in-cluster rules for local Space Pods,
Supervisors, Workers, DNS, PostgreSQL, and the Supervisor's cluster API egress.

The Edge Gateway must be upgraded before any remote-pool Space Pod registers in
`cluster_nodes`. The Host refuses non-default-pool creation with `503` while
any active old `cluster_nodes` entry (a previous release's Cluster/Space Pod)
remains, or while Space/Host are not contracted to Space 46/46 (minimum reader
46) and Host 15/15 (minimum reader 15); the detailed reason is in the Host log.
After the old Pods exit, finish the Space 46 / Host 15 contract and only then
add the non-default pool. Use the rollout order in the parent README: expand →
Pool Gateway → Edge Gateway → remote pool Space Pods → contract → Host.

See [the cross-cluster guide](../README.md) and
[Run more than one compute pool](../../../../../../docs/cluster.md#run-more-than-one-compute-pool).
