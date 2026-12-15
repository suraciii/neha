# Edge Gateway component

This Kustomize component adds cross-cluster compute-pool routing to the Edge
cluster that serves the public domain and runs the Host. It is not part of the
default `cluster` or `cluster-single` render.

- `gateway-patch.yaml` keeps this cluster's Pod CIDR in
  `NEHA_GATEWAY_TRUSTED_PROXIES`, sets `NEHA_LOCAL_COMPUTE_POOLS=default`, and
  maps remote pool `pool-b` in `NEHA_COMPUTE_POOL_GATEWAYS`.
- `host-patch.yaml` lets the Host place new Spaces in `default` or `pool-b`.
  The Host keeps `NEHA_LOCAL_COMPUTE_POOLS=default`, so it never dials the
  remote pool across the cluster.
- `edge-egress-policy.yaml` allows Gateway egress only to the remote L4
  endpoint on TCP 443.

Replace `https://pool-b.neha.example.com` and `203.0.113.10/32` with the real
L4 endpoint. That endpoint terminates TLS on 443 and forwards decrypted HTTP
to the Pool Gateway Service on 7337; the Pool Gateway itself listens on plain
HTTP 7337 and does not terminate TLS, so never point the `https://` URL at a
ClusterIP or Pod on 7337. The endpoint must pass any `<space>.<domain>` Host
header unchanged and must not be an L7 ingress that requires `SNI == Host`.

The Edge Gateway must be upgraded before any remote-pool Space Pod registers in
`cluster_nodes`. An N-1 Gateway reads every node row without a compute-pool
filter, so a cold Space's wake can select a remote Pod with an unreachable
cross-cluster address, or with overlapping Pod CIDRs a different pool's Pod at
the same IP. The Host refuses non-default-pool creation while any active old
`cluster_nodes` entry remains or Space/Host are not contracted to Space 46/46
and Host 15/15, so finish the Space 46 / Host 15 contract after the old Pods
exit and before adding the pool. Use the rollout order in the parent README:
expand → Pool Gateway → Edge Gateway → remote pool Space Pods → contract →
Host.

See [the cross-cluster guide](../README.md) and
[Run more than one compute pool](../../../../../../docs/cluster.md#run-more-than-one-compute-pool).
