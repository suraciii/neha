# Optional cross-cluster compute pools

These Kustomize components attach an Edge Gateway cluster and a remote Pool
Gateway cluster to the same PostgreSQL deployment. They are not part of the
default `cluster` or `cluster-single` render. A compute pool is internal
routing state: it never enters a public domain, an HTTP or WebSocket response,
`SpaceView`, `neha-wire`, the browser or desktop UI, the ordinary CLI, or the
user glossary. See
[Run more than one compute pool](../../../../../docs/cluster.md#run-more-than-one-compute-pool)
for the full contract and rollout order.

## Contents

| Component | Applied to | What it does |
| --- | --- | --- |
| `edge-gateway/` | The Edge cluster that serves the public domain and runs the Host | Maps remote pool `pool-b` in `NEHA_COMPUTE_POOL_GATEWAYS`, lets the Host assign new Spaces to `pool-b`, adds the Gateway egress NetworkPolicy to the remote L4 endpoint on TCP 443 |
| `pool-gateway/` | A remote pure compute cluster with no Host | Sets `NEHA_GATEWAY_POOL_ONLY=1` and `NEHA_LOCAL_COMPUTE_POOLS=pool-b`, clears `NEHA_GATEWAY_ROOT_UPSTREAMS`, removes the Host and public Ingress, sets the Space Pods to `pool-b`, and admits only the Edge source network to the Gateway on TCP 7337 |

Neither component ships a tunnel, NLB, or PrivateLink. They ship the
deployment configuration and the NetworkPolicies; provide the L4 endpoint and
the network route yourself.

## Compose and apply

Each component includes the Cluster overlay in a deployment-owned
kustomization. `kubectl apply -k deploy/k8s/overlays/cluster/saas-compute-pools/edge-gateway`
does not work on a component by itself.

Edge cluster:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
components:
  - deploy/k8s/overlays/cluster/saas-compute-pools/edge-gateway
```

Remote pool cluster:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
components:
  - deploy/k8s/overlays/cluster/saas-compute-pools/pool-gateway
```

```bash
kubectl apply -k <edge-deployment-overlay>
kubectl apply -k <pool-deployment-overlay>
```

Do not compose the pool component with `cluster-single`: pool-only mode forbids
`NEHA_GATEWAY_SINGLE_SPACE_ADDRESS`. The Edge cluster may serve a single Space
or many; the remote pool always speaks the multi-Space protocol.

## Replace before applying

| Setting | Example | Requirement |
| --- | --- | --- |
| Remote pool name | `pool-b` | Matches `[a-z0-9][a-z0-9-]{0,31}`; the same name appears in the Edge Host `NEHA_COMPUTE_POOLS`, the Edge Gateway `NEHA_COMPUTE_POOL_GATEWAYS`, and the Pool Space `NEHA_COMPUTE_POOL` |
| Remote pool endpoint | `https://pool-b.neha.example.com` | L4 TCP endpoint (NLB, PrivateLink, or VPC private address). It must pass any `<space>.<domain>` `Host` header unchanged. Do not use an L7 ingress that requires SNI == Host |
| Endpoint address | `203.0.113.10/32` in `edge-egress-policy.yaml` | The IP or CIDR of that L4 endpoint; Edge Gateway egress allows only this destination on TCP 443 |
| Edge source network | `198.51.100.0/24` | The source network the Pool Gateway sees for Edge Gateway traffic (Edge egress NAT range, VPC peering range, or the L4 endpoint's source when it re-originates TCP). It must be the same CIDR in `pool-ingress-policy.yaml` and `NEHA_GATEWAY_TRUSTED_PROXIES` |
| Edge Host pools | `NEHA_COMPUTE_POOLS=default,pool-b` | Every non-local pool must have a Gateway mapping, and the Host's `NEHA_LOCAL_COMPUTE_POOLS` stays `default` so the Host never dials across the cluster |
| Gateway secret | `neha-gateway-secret` | Both Gateways share the same HMAC secret, database, and domain; Edge re-signs forwarded requests for the Pool Gateway |
| Database, S3, domain, images | Cluster overlay placeholders | Both clusters share PostgreSQL; configure each cluster's object store, domain, and image tags as for the Cluster overlay |

Keep Pod CIDRs out of `NEHA_GATEWAY_TRUSTED_PROXIES` and the NetworkPolicy
source when the two clusters use overlapping Pod CIDRs. They are allowed to
overlap because each Gateway only loads `cluster_nodes` rows for its
`NEHA_LOCAL_COMPUTE_POOLS` and forwards remote pools by configured URL; a Pod
CIDR in a trusted-proxy list or policy would defeat that isolation.

## NetworkPolicy contract

The Edge cluster gets only one new egress rule:
`allow-gateway-to-remote-compute-pools` in `neha-system` selects the Gateway and
allows TCP 443 to the configured L4 endpoint ipBlock. The default Gateway
policies still admit only DNS, PostgreSQL, the local Space and Host, and
Supervisor traffic; there is no catch-all egress.

The Pool cluster's Gateway keeps its in-cluster rules because it still reaches
local Space Pods, the Supervisor, Workers, DNS, and PostgreSQL, and the
Supervisor keeps its cluster API egress. The component removes the Host
Deployment, Service, and PDB, the public Ingress and Certificate, and the
ingress-controller allowance. It adds `allow-pool-gateway-from-edge`, which
admits only the Edge source network on TCP 7337, with no namespace selector, no
pod selector, and no public catch-all range. Every other Gateway ingress rule
still selects the in-cluster Worker namespace or `neha-system` Pods. Keep those
rules when customizing the component; dropping `allow-gateway-to-system`,
`allow-supervisor-to-gateway`, or `allow-cluster-postgres` breaks the remote
pool.

## Verification

`deploy/k8s/tests/audit.py` composes both components and asserts the defaults,
pool-only mode, remote-pool map, trusted proxies, Edge egress on TCP 443, the
Pool Gateway ingress limited to the Edge source network, the absence of a Host
and public ingress on the pool side, the preserved in-cluster rules, and the
negative controls that reject widened ranges or relocated env variables. It
also proves the default `cluster` and `cluster-single` renders never include
either component. `deploy/k8s/validate.sh` renders both components with
`kubeconform` and runs the same structural checks.

## Rollout and rollback

Run the release expand Job before starting schema change Pods; the compute-pool
columns are `host_spaces.compute_pool` (Host schema 15) and
`cluster_nodes.compute_pool` (Space schema 46, with index
`cluster_nodes_compute_pool`). Then roll the Pool Gateway and its Space Pods,
the Edge Gateway, and finally the Host that assigns new Spaces to the remote
pool. The Pool Gateway must be reachable before the Edge Gateway starts
forwarding to it; a Space assigned to `pool-b` without a reachable Pool Gateway
answers `503` instead of falling back to a local Pod. After every N-1 Space and
Host Pod has exited, run the contract Job as described in
[Roll out a release](../../../../../docs/cluster.md#roll-out-a-release).
For rollback, remove the remote pool from the Edge Host `NEHA_COMPUTE_POOLS`
first so no new Space lands there, restore the Edge Gateway map and egress
policy, and only then scale down the remote pool.
